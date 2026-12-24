use super::*;
use crate::memlock::Locked;
use crate::sync::{acknowledge, check_page, package, row_from_change, same_content};
use crate::vault::{copy_gk, open_with_history, restrict, GroupState, ItemState};
use pw_core::keys::{open_attachment, open_group, open_item, unwrap_item_key};
use pw_core::merge::{pick_winner, Side};

pub(crate) struct Cache {
    pub db: Store,
    pub link: ActiveLink,
    pub status: SharedGroupStatus,
    pub keys: Vec<GroupKey>,
    pub leaving: bool,
    gate: Arc<tokio::sync::Mutex<()>>,
}
struct View {
    keys: Vec<GroupKey>,
    grant: Grant,
    group: GroupState,
    items: HashMap<Uuid, ItemState>,
}
fn history(db: &Store, l: &ActiveLink) -> AgentResult<(Grant, Vec<GroupKey>)> {
    let (member_enc, member_sign) = l.keys.public();
    let expected = Recipient {
        member_id: l.member_id,
        member_name: l.member_name.clone(),
        member_enc,
        member_sign,
    };
    let mut keys = vec![];
    let mut last: Option<Grant> = None;
    for row in db.versions(l.member_id)? {
        if row.group_id != l.group_id
            || row.kind != Kind::GroupShare
            || row.trashed
            || !row.blob_ids.is_empty()
        {
            return Err(rollback());
        }
        let ctx = GrantContext {
            account_id: l.account_id,
            group_id: l.group_id,
            member_id: l.member_id,
            version: row.version,
        };
        let grant =
            verify_group_share(&l.owner_sign_pub, &ctx, &row.ciphertext).map_err(|_| rollback())?;
        check_grant_change(last.as_ref(), &grant).map_err(|_| rollback())?;
        if grant.recipient != expected {
            return Err(rollback());
        }
        if grant.role != GrantRole::Revoked {
            let (_, key) = open_group_share(
                &l.owner_sign_pub,
                &l.keys,
                &ctx,
                &expected,
                last.is_none().then_some(l.initial_role),
                &row.ciphertext,
            )
            .map_err(|_| rollback())?;
            if let Some(prev) = &last {
                check_group_key_change(prev, &keys, &grant, &key).map_err(|_| rollback())?;
            }
            if last
                .as_ref()
                .is_none_or(|v| v.gk_version != grant.gk_version)
            {
                keys.push(key)
            }
        }
        last = Some(grant);
    }
    Ok((last.ok_or_else(rollback)?, keys))
}
fn view(db: &Store, l: &ActiveLink, keys: Vec<GroupKey>, grant: Grant) -> AgentResult<View> {
    let key = keys.last().ok_or_else(rollback)?;
    let g = latest(db, l.group_id)?;
    if g.kind != Kind::Group || g.group_id != l.group_id {
        return Err(rollback());
    }
    let group = GroupState {
        gk: Locked::new(copy_gk(key)),
        group: open_group(key, l.account_id, l.group_id, g.version, &g.ciphertext)
            .map_err(|_| rollback())?,
        version: g.version,
    };
    let mut items = HashMap::new();
    for rec in db
        .records_of_kind(Kind::Item)?
        .into_iter()
        .filter(|v| !v.purged)
    {
        let r = latest(db, rec.record_id)?;
        let wrap = latest(db, key_record_id(r.record_id))?;
        if r.group_id != l.group_id
            || wrap.group_id != l.group_id
            || wrap.kind != Kind::ItemKey
            || wrap.trashed != r.trashed
        {
            return Err(rollback());
        }
        let ik = unwrap_item_key(key, l.account_id, l.group_id, r.record_id, &wrap.ciphertext)
            .map_err(|_| rollback())?;
        let it = open_item(
            &ik,
            l.account_id,
            l.group_id,
            r.record_id,
            r.version,
            &r.ciphertext,
        )
        .map_err(|_| rollback())?;
        if it.trashed != r.trashed || it.purged || it.blob_ids() != r.blob_ids {
            return Err(rollback());
        }
        items.insert(
            r.record_id,
            ItemState {
                ik: Locked::new(ik),
                item: restrict(db, &r, it)?,
                version: r.version,
                group_id: l.group_id,
            }
            .pin(),
        );
    }
    Ok(View {
        keys,
        grant,
        group,
        items,
    })
}
fn publish(u: &mut Unlocked, g: Uuid, v: View) -> AgentResult<()> {
    let cache = u.shares.links.get_mut(&g).ok_or_else(conflict)?;
    let GrantRole::Active(role) = v.grant.role else {
        return Err(rollback());
    };
    cache.status.role = role;
    cache.status.rotating = cache.db.meta_json("rotating")?.unwrap_or(false);
    cache.status.last_sync_at = cache.db.meta_time(meta::LAST_SYNC)?;
    cache.status.error = None;
    cache.keys = v.keys;
    u.items.retain(|_, i| i.group_id != g);
    u.items.extend(v.items);
    u.groups.insert(g, v.group);
    u.revision = Arc::new(());
    Ok(())
}
fn save_link(
    u: &Unlocked,
    db: &Store,
    id: Uuid,
    link: &ShareLink,
    agent: &Agent,
    force: bool,
) -> AgentResult<()> {
    let version = if matches!(link, ShareLink::Left) {
        2
    } else {
        1
    };
    let ciphertext = seal_link(
        &u.amk,
        u.account_id(),
        id,
        version,
        link,
        &mut *lock(&agent.rng),
    )?;
    let sync = db.meta_get(meta::MODE)?.as_deref() == Some("sync");
    let supported = db.meta_get("share_v1")?.is_some();
    let row = VersionRow {
        record_id: id,
        version,
        kind: Kind::ShareLink,
        group_id: id,
        ciphertext,
        trashed: false,
        device_id: Some(u.device_id),
        created_at: agent.now(),
        blob_ids: vec![],
    };
    db.atomic(|| {
        if force {
            db.mark_pushed(id, 1)?;
            db.meta_set(&format!("forced:{id}"), "1")?;
        }
        if sync && !supported && version == 1 {
            db.meta_set(&format!("local:{id}"), "1")?;
        }
        db.add_rows(&[row], sync && supported && !force)?;
        db.meta_set_time(meta::CHANGED, agent.now())
    })
}
fn cache_path(a: &Agent, id: Uuid) -> std::path::PathBuf {
    a.cfg.paths.home.join("shares").join(format!("{id}.db"))
}
fn erase(a: &Agent, id: Uuid) -> AgentResult<()> {
    let path = cache_path(a, id);
    let dir = path.parent().ok_or_else(conflict)?;
    if !dir.exists() {
        return Ok(());
    }
    if dir
        .symlink_metadata()
        .map_err(|e| AgentError::io("检查共享缓存", e))?
        .is_symlink()
    {
        return Err(conflict());
    }
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::symlink_metadata(&name) {
            Ok(m) if m.is_file() => {
                std::fs::remove_file(&name).map_err(|e| AgentError::io("清除共享缓存", e))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(conflict()),
        }
    }
    Ok(())
}
fn remove(u: &mut Unlocked, g: Uuid) {
    u.shares.reset_retry(g);
    u.shares.links.remove(&g);
    u.groups.remove(&g);
    u.items.retain(|_, s| s.group_id != g);
    u.revision = Arc::new(());
}
fn check_ids(u: &Unlocked, main: &Store, g: Uuid, db: &Store) -> AgentResult<()> {
    for r in db.all_records()? {
        if main.record(r.record_id)?.is_some()
            || u.shares
                .links
                .iter()
                .any(|(other, v)| *other != g && v.db.record(r.record_id).ok().flatten().is_some())
        {
            return Err(conflict());
        }
    }
    Ok(())
}
fn apply(
    a: &Agent,
    u: &Unlocked,
    cache: &Cache,
    resp: &api::SharedChangesResponse,
    files: Vec<(Uuid, Vec<u8>)>,
) -> AgentResult<Option<View>> {
    let db = &cache.db;
    let l = &cache.link;
    let g = l.group_id;
    let acct = l.account_id;
    let page = &resp.page;
    db.atomic(|| {
        check_page(db, &page.changes, &page.purged, l.joined_seq)?;
        for (id, file) in files {
            db.put_blob(id, &file, true)?;
        }
        let mut stash: BTreeMap<Uuid, Vec<Item>> = BTreeMap::new();
        for c in &page.changes {
            if c.group_id != g
                || !matches!(
                    c.kind,
                    Kind::Group | Kind::Item | Kind::ItemKey | Kind::GroupShare
                )
                || c.kind == Kind::GroupShare
                    && (c.record_id != l.member_id || (c.version == 1) != (c.seq == l.joined_seq))
                || c.kind == Kind::Group && c.record_id != g
                || !c.purged
                    && resp.member_seqs.contains(&c.seq)
                    && !matches!(c.kind, Kind::Item | Kind::ItemKey)
            {
                return Err(rollback());
            }
            if let Some(local) = db.version(c.record_id, c.version)? {
                if same_content(&local, c) {
                    db.mark_pushed(c.record_id, c.version)?;
                    continue;
                }
                if !db.is_pending(c.record_id, c.version)? {
                    return Err(rollback());
                }
                let pending = db.drain_pending(c.record_id)?;
                if c.kind == Kind::Item {
                    for row in &pending {
                        stash
                            .entry(c.record_id)
                            .or_default()
                            .push(u.open_item_row(db, row)?);
                    }
                }
            }
            db.add_rows(&[row_from_change(c)], false)?;
        }
        check_ids(u, &lock(&a.store), g, db)?;
        let (grant, keys) = history(db, l)?;
        if grant.role == GrantRole::Revoked {
            return Ok(None);
        }
        if grant.gk_version != resp.gk_version {
            return Err(rollback());
        }
        for c in &page.changes {
            let r = row_from_change(c);
            match c.kind {
                Kind::Group => {
                    if c.trashed
                        || !c.blob_ids.is_empty()
                        || !keys
                            .iter()
                            .any(|k| open_group(k, acct, g, r.version, &r.ciphertext).is_ok())
                    {
                        return Err(rollback());
                    }
                }
                Kind::Item => {
                    if c.purged {
                        let key = key_record_id(c.record_id);
                        let pair = page
                            .changes
                            .iter()
                            .find(|p| p.purged && p.record_id == key && p.kind == Kind::ItemKey)
                            .ok_or_else(rollback)?;
                        let tomb = keys
                            .iter()
                            .rev()
                            .find_map(|gk| {
                                let ik = unwrap_item_key(
                                    gk,
                                    acct,
                                    g,
                                    c.record_id,
                                    pair.ciphertext.as_bytes(),
                                )
                                .ok()?;
                                open_item(&ik, acct, g, c.record_id, r.version, &r.ciphertext).ok()
                            })
                            .ok_or_else(rollback)?;
                        if !tomb.permits_purge(a.now()) || !pair.trashed || !c.trashed {
                            return Err(rollback());
                        }
                        db.drain_pending(c.record_id)?;
                        db.drain_pending(key)?;
                        db.purge_record(c.record_id, c.version)?;
                        db.purge_record(key, pair.version)?;
                        stash.remove(&c.record_id);
                        continue;
                    }
                    let it = open_with_history(db, acct, &keys, &r)?;
                    if it.trashed != r.trashed || it.blob_ids() != r.blob_ids || it.purged {
                        return Err(rollback());
                    }
                    for att in &it.attachments {
                        let ct = db.blob(att.blob_id)?.ok_or_else(rollback)?;
                        if open_attachment(&att.key, acct, att.blob_id, &ct)
                            .map_err(|_| rollback())?
                            .len() as u64
                            != att.size
                        {
                            return Err(rollback());
                        }
                    }
                    if resp.member_seqs.contains(&c.seq) {
                        protect(db, acct, &keys, c, c.seq <= l.joined_seq)?;
                    }
                    if it.updated_at > c.created_at + Duration::minutes(5) {
                        tracing::warn!("共享条目 {} 修改时间异常", c.record_id);
                    }
                }
                _ => {}
            }
        }
        let current = keys.last().ok_or_else(rollback)?;
        if !cache.keys.is_empty() && cache.keys.len() != keys.len() {
            for row in db
                .pending()?
                .iter()
                .filter(|r| r.kind == Kind::Item && r.version == 1)
            {
                let st = u.item(row.record_id)?;
                let key = key_record_id(row.record_id);
                let mut wrappers = db.drain_pending(key)?;
                let data = pw_core::keys::wrap_item_key(
                    current,
                    acct,
                    g,
                    row.record_id,
                    &st.ik,
                    &mut *lock(&a.rng),
                );
                for w in &mut wrappers {
                    w.ciphertext = data.clone();
                }
                db.add_rows(&wrappers, true)?;
            }
        }
        for (id, mut items) in stash {
            let server = latest(db, id)?;
            let key = key_record_id(id);
            db.drain_pending(key)?;
            let wrap = latest(db, key)?;
            let ik = unwrap_item_key(current, acct, g, id, &wrap.ciphertext)?;
            let mut previous = restrict(
                db,
                &server,
                open_item(&ik, acct, g, id, server.version, &server.ciphertext)?,
            )?;
            let local = items.last().ok_or_else(conflict)?;
            let time = if previous.updated_at > server.created_at + Duration::minutes(5) {
                server.created_at
            } else {
                previous.updated_at
            };
            if pick_winner(
                (local.updated_at, l.member_id),
                (time, previous.updated_by_device),
            ) == Side::Remote
            {
                items.push(previous.clone())
            }
            for mut it in items {
                if previous.sensitivity == Sensitivity::High {
                    it.sensitivity = Sensitivity::High;
                }
                it.ai_readable &= previous.ai_readable;
                if it.trashed != previous.trashed {
                    let mut w = latest(db, key)?;
                    w.version = next_version(w.version)?;
                    w.trashed = it.trashed;
                    w.device_id = Some(l.member_id);
                    db.add_rows(&[w], true)?;
                }
                let version = next_version(latest(db, id)?.version)?;
                let ciphertext =
                    pw_core::keys::seal_item(&ik, acct, g, id, version, &it, &mut *lock(&a.rng))?;
                db.add_rows(
                    &[VersionRow {
                        record_id: id,
                        version,
                        group_id: g,
                        kind: Kind::Item,
                        device_id: Some(l.member_id),
                        created_at: a.now(),
                        ciphertext,
                        trashed: it.trashed,
                        blob_ids: it.blob_ids(),
                    }],
                    true,
                )?;
                previous = it;
            }
        }
        let v = view(db, l, keys, grant)?;
        db.meta_set_json(meta::CURSOR, &page.next_seq)?;
        db.meta_set_json("rotating", &resp.rotating)?;
        db.meta_set_time(meta::LAST_SYNC, a.now())?;
        Ok(Some(v))
    })
}

async fn pages(remote: &dyn Remote, mut since: u64) -> AgentResult<api::SharedChangesResponse> {
    let mut result: Option<api::SharedChangesResponse> = None;
    loop {
        let r: api::SharedChangesResponse = remote
            .http()?
            .get(&format!("/v1/shared/changes?since={since}&limit=500"))
            .await?;
        if r.joined_seq == 0 || r.page.more && r.page.changes.is_empty() {
            return Err(rollback());
        }
        for c in &r.page.changes {
            if c.seq <= since {
                return Err(rollback());
            }
            since = c.seq;
        }
        if since != r.page.next_seq {
            return Err(rollback());
        }
        let more = r.page.more;
        if let Some(all) = &mut result {
            if r.joined_seq != all.joined_seq || r.gk_version != all.gk_version {
                return Err(rollback());
            }
            all.rotating = r.rotating;
            all.member_seqs.extend(r.member_seqs);
            all.page.changes.extend(r.page.changes);
            all.page.purged.extend(r.page.purged);
            all.page.next_seq = since;
            all.page.more = more;
        } else {
            result = Some(r)
        }
        if !more {
            return result.ok_or_else(rollback);
        }
    }
}

impl Agent {
    pub(crate) fn has_links(&self) -> AgentResult<bool> {
        self.with_state(|u| Ok(!u.shares.links.is_empty() || !u.shares.unavailable.is_empty()))
    }
    pub(crate) fn load_links(&self) -> AgentResult<Vec<Uuid>> {
        let mut st = lock(&self.state);
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        let main = lock(&self.store);
        u.shares.unavailable.clear();
        for record in main.records_of_kind(Kind::ShareLink)? {
            let id = record.record_id;
            let row = latest(&main, id)?;
            let Ok(link) = open_link(&u.amk, u.account_id(), id, row.version, &row.ciphertext)
            else {
                tracing::warn!("共享连接 {id} 校验失败");
                continue;
            };
            let ShareLink::Active(l) = link else {
                if let Some(g) = u
                    .shares
                    .links
                    .iter()
                    .find_map(|(g, c)| (c.status.link_id == id).then_some(*g))
                {
                    remove(u, g);
                }
                if erase(self, id).is_err() {
                    tracing::warn!("共享连接 {id} 的缓存清理失败，下次重试");
                }
                continue;
            };
            let g = l.group_id;
            if let Some(c) = u.shares.links.values_mut().find(|c| c.status.link_id == id) {
                c.status.local_only = main.meta_get(&format!("local:{id}"))?.is_some();
                continue;
            }
            let status = SharedGroupStatus {
                group_id: g,
                link_id: id,
                role: l.initial_role,
                rotating: false,
                local_only: main.meta_get(&format!("local:{id}"))?.is_some(),
                last_sync_at: None,
                error: None,
            };
            let load = || -> AgentResult<_> {
                if u.groups.contains_key(&g)
                    || u.shares.links.contains_key(&g)
                    || main.record(g)?.is_some()
                {
                    return Err(conflict());
                }
                let db = Store::open(&cache_path(self, id))?;
                check_ids(u, &main, g, &db)?;
                let cached = if db.meta_get(meta::CURSOR)?.is_some()
                    && main.meta_get(&format!("recheck:{id}"))?.is_none()
                {
                    let (grant, keys) = history(&db, &l)?;
                    Some(view(&db, &l, keys, grant)?)
                } else {
                    None
                };
                Ok((db, cached))
            };
            let (db, cached) = match load() {
                Ok(v) => v,
                Err(e) => {
                    u.shares.unavailable.insert(
                        id,
                        SharedGroupStatus {
                            error: Some(e.code().cloned().unwrap_or(LocalErrorCode::Conflict)),
                            ..status
                        },
                    );
                    continue;
                }
            };
            u.shares.links.insert(
                g,
                Cache {
                    db,
                    link: l,
                    status,
                    keys: vec![],
                    leaving: false,
                    gate: Default::default(),
                },
            );
            if let Some(v) = cached {
                publish(u, g, v)?;
            }
        }
        Ok(u.shares.links.keys().copied().collect())
    }
    pub(super) async fn activate(&self, id: Uuid, p: &Pending) -> AgentResult<Uuid> {
        let epoch = self.epoch();
        let remote = self.member_remote(&p.card.origin, &p.token);
        let resp = pages(remote.as_ref(), 0).await?;
        let g = p.context.group_id;
        let link = ActiveLink {
            origin: p.card.origin.clone(),
            account_id: p.context.account_id,
            group_id: g,
            member_id: p.member_id,
            member_name: p.member_name.clone(),
            owner_name: p.card.owner_name.clone(),
            owner_sign_pub: p.card.owner_sign_pub,
            initial_role: p.context.role,
            joined_seq: resp.joined_seq,
            token: p.token.clone(),
            keys: p.keys.clone(),
        };
        let mut files = vec![];
        for b in resp
            .page
            .changes
            .iter()
            .flat_map(|c| &c.blob_ids)
            .copied()
            .collect::<HashSet<_>>()
        {
            files.push((b, remote.http()?.member_blob(b).await?));
        }
        let mut st = lock(&self.state);
        self.check_epoch(epoch)?;
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        if u.groups.contains_key(&g) || u.shares.links.contains_key(&g) {
            return Err(conflict());
        }
        let db = Store::open(&cache_path(self, id))?;
        let main = lock(&self.store);
        let local_only = main.meta_get(meta::MODE)?.as_deref() == Some("sync")
            && main.meta_get("share_v1")?.is_none();
        drop(main);
        let status = SharedGroupStatus {
            group_id: g,
            link_id: id,
            role: link.initial_role,
            rotating: false,
            local_only,
            last_sync_at: None,
            error: None,
        };
        let cache = Cache {
            db,
            link: link.clone(),
            status,
            keys: vec![],
            leaving: false,
            gate: Default::default(),
        };
        let v = apply(self, u, &cache, &resp, files)?.ok_or_else(rollback)?;
        cache
            .db
            .meta_set_time("invite_expires", p.context.expires_at)?;
        let db = lock(&self.store);
        db.atomic(|| {
            save_link(u, &db, id, &ShareLink::Active(link), self, false)?;
            join::clear(&db, id)
        })?;
        u.shares.links.insert(g, cache);
        publish(u, g, v)?;
        self.notify.notify_one();
        Ok(id)
    }
    fn finish_leave(&self, g: Uuid, force: bool) -> AgentResult<()> {
        let mut st = lock(&self.state);
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        let id = u.shares.links.get(&g).ok_or_else(conflict)?.status.link_id;
        let db = lock(&self.store);
        if latest(&db, id)?.version == 1 {
            save_link(u, &db, id, &ShareLink::Left, self, force)?;
        }
        remove(u, g);
        erase(self, id)?;
        self.notify.notify_one();
        Ok(())
    }
    pub(super) async fn leave(&self, caller: &Caller, r: ShareLeaveRequest) -> AgentResult<()> {
        let epoch = self.epoch();
        if r.force_local
            && self.with_state(|u| Ok(u.shares.unavailable.contains_key(&r.link_id)))?
        {
            self.confirm(
                caller,
                "仅本机强制退出，未发修改会丢失，主人端令牌仍可能有效，其他设备不退出".into(),
            )
            .await?;
            let mut st = lock(&self.state);
            self.check_epoch(epoch)?;
            let u = st.as_mut().ok_or_else(AgentError::locked)?;
            let db = lock(&self.store);
            if !u.shares.unavailable.contains_key(&r.link_id)
                || latest(&db, r.link_id)?.version != 1
            {
                return Err(conflict());
            }
            save_link(u, &db, r.link_id, &ShareLink::Left, self, true)?;
            u.shares.unavailable.remove(&r.link_id);
            return erase(self, r.link_id);
        }
        let (g, gate) = self.with_state(|u| {
            u.shares
                .links
                .iter()
                .find(|(_, c)| c.status.link_id == r.link_id)
                .map(|(g, c)| (*g, c.gate.clone()))
                .ok_or_else(conflict)
        })?;
        let _guard = gate.lock().await;
        if r.force_local {
            self.confirm(
                caller,
                "仅本机强制退出，未发修改会丢失，主人端令牌仍可能有效，其他设备不退出".into(),
            )
            .await?;
            self.check_epoch(epoch)?;
            return self.finish_leave(g, true);
        }
        let remote = {
            let mut st = lock(&self.state);
            let c = st
                .as_mut()
                .and_then(|u| u.shares.links.get_mut(&g))
                .ok_or_else(conflict)?;
            if c.db.pending_count()? > 0 {
                return Err(AgentError::new(
                    LocalErrorCode::Conflict,
                    "还有未发送的修改，请先同步",
                ));
            }
            c.leaving = true;
            self.member_remote(&c.link.origin, &c.link.token)
        };
        let result = async {
            remote
                .http()?
                .ack::<()>(Method::DELETE, &format!("/v1/shares/me/{g}"), None)
                .await
        }
        .await;
        self.check_epoch(epoch)?;
        if let Err(e) = result {
            if let Some(c) = lock(&self.state)
                .as_mut()
                .and_then(|u| u.shares.links.get_mut(&g))
            {
                c.leaving = false;
            }
            return Err(e.into());
        }
        self.finish_leave(g, false)
    }
    pub(crate) async fn sync_members(&self, background: bool) {
        let Ok(groups) = self.load_links() else {
            return;
        };
        let mut jobs = tokio::task::JoinSet::new();
        for g in groups {
            if background
                && self
                    .with_state(|u| Ok(u.shares.waiting(g, self.now())))
                    .unwrap_or(true)
            {
                continue;
            }
            if let Some(agent) = self.weak.upgrade() {
                jobs.spawn(async move {
                    let _ = agent.sync_link(g).await;
                });
            }
        }
        while jobs.join_next().await.is_some() {}
        // 主库和各共享连接都同步过了，才看得出跨库移动的两头是否都已落定
        if self.is_unlocked() {
            if let Err(e) = self.settle_moves() {
                tracing::warn!("核对未完成的移动失败：{e}");
            }
        }
    }
    pub(super) async fn sync_link(&self, g: Uuid) -> AgentResult<()> {
        let epoch = self.epoch();
        let gate =
            self.with_state(|u| Ok(u.shares.links.get(&g).ok_or_else(conflict)?.gate.clone()))?;
        let _guard = gate.lock().await;
        let mut cancelled = self.cancel.subscribe();
        self.check_epoch(epoch)?;
        let result = tokio::select! {
            _ = cancelled.changed() => return Err(AgentError::locked()),
            // HttpRemote 已逐请求限制超时，整轮可能有多页和多个附件。
            r = self.sync_cache(g, epoch) => r,
        };
        if let Some(u) = lock(&self.state).as_mut() {
            if let Some(c) = u.shares.links.get_mut(&g) {
                if let Err(e) = &result {
                    c.status.error = Some(e.code().cloned().unwrap_or(LocalErrorCode::Conflict));
                    if e.code() != Some(&LocalErrorCode::TokenRevoked) {
                        u.shares.retry_later(g, self.now());
                    }
                } else {
                    u.shares.reset_retry(g);
                }
            }
        }
        result
    }
    async fn pull_cache(
        &self,
        g: Uuid,
        epoch: u64,
        remote: &dyn Remote,
    ) -> AgentResult<Option<(Vec<VersionRow>, u64)>> {
        let cursor = self.with_state(|u| {
            let c = u.shares.links.get(&g).ok_or_else(conflict)?;
            if let Some((_, at)) = c.db.meta_json::<(u8, DateTime<Utc>)>("unauthorized")? {
                if self.now() - at < Duration::seconds(30) {
                    return Err(AgentError::new(
                        LocalErrorCode::TokenRevoked,
                        "正在核实共享权限",
                    ));
                }
            }
            Ok(c.db.meta_json(meta::CURSOR)?.unwrap_or(0))
        })?;
        let response = pages(remote, cursor).await;
        self.check_epoch(epoch)?;
        let revoked = self.with_state(|u| {
            let c = u.shares.links.get(&g).ok_or_else(conflict)?;
            if response
                .as_ref()
                .is_err_and(|e| e.code() == Some(&LocalErrorCode::TokenRevoked))
            {
                let count =
                    c.db.meta_json::<(u8, DateTime<Utc>)>("unauthorized")?
                        .map_or(1, |(n, _)| n.saturating_add(1));
                c.db.meta_set_json("unauthorized", &(count, self.now()))?;
                Ok(count >= 3)
            } else {
                c.db.meta_del("unauthorized")?;
                Ok(false)
            }
        })?;
        if revoked {
            return self.finish_leave(g, false).map(|_| None);
        }
        let resp = response?;
        let missing = self.with_state(|u| {
            let c = u.shares.links.get(&g).ok_or_else(conflict)?;
            if resp.joined_seq != c.link.joined_seq {
                return Err(rollback());
            }
            let mut set = HashSet::new();
            for id in resp.page.changes.iter().flat_map(|r| &r.blob_ids) {
                if !c.db.has_blob(*id)? {
                    set.insert(*id);
                }
            }
            Ok(set)
        })?;
        let mut files = vec![];
        for b in missing {
            files.push((b, remote.http()?.member_blob(b).await?));
        }
        let rows = {
            let mut st = lock(&self.state);
            self.check_epoch(epoch)?;
            let u = st.as_mut().ok_or_else(AgentError::locked)?;
            let c = u.shares.links.get(&g).ok_or_else(conflict)?;
            let Some(v) = apply(self, u, c, &resp, files)? else {
                drop(st);
                return self.finish_leave(g, false).map(|_| None);
            };
            lock(&self.store).meta_del(&format!("recheck:{}", c.status.link_id))?;
            publish(u, g, v)?;
            let c = &u.shares.links[&g];
            let rows = c.db.pending()?;
            if !rows.is_empty() {
                u.check_write(g)?;
            }
            rows
        };
        Ok(Some((rows, resp.gk_version)))
    }

    async fn sync_cache(&self, g: Uuid, epoch: u64) -> AgentResult<()> {
        let remote = self.with_state(|u| {
            let c = u.shares.links.get(&g).ok_or_else(conflict)?;
            Ok(self.member_remote(&c.link.origin, &c.link.token))
        })?;
        'refresh: for round in 0..=1 {
            let Some((rows, generation)) = self.pull_cache(g, epoch, remote.as_ref()).await? else {
                return Ok(());
            };
            for r in rows.iter().filter(|r| r.kind == Kind::Item) {
                self.check_epoch(epoch)?;
                let req = self.with_state(|u| {
                    package(
                        u,
                        &u.shares.links.get(&g).ok_or_else(conflict)?.db,
                        r,
                        generation,
                        true,
                    )
                })?;
                for b in &r.blob_ids {
                    let blob = self.with_state(|u| {
                        let db = &u.shares.links.get(&g).ok_or_else(conflict)?.db;
                        if db.blob_uploaded(*b)? {
                            Ok(None)
                        } else {
                            db.blob(*b)
                        }
                    })?;
                    if let Some(data) = blob {
                        remote.http()?.upload_member_blob(*b, data).await?;
                        self.with_state(|u| {
                            u.shares
                                .links
                                .get(&g)
                                .ok_or_else(conflict)?
                                .db
                                .mark_blob_uploaded(*b)
                        })?;
                    }
                }
                self.check_epoch(epoch)?;
                if let Err(e) = remote.http()?.member_write(r.record_id, &req).await {
                    match e {
                        RemoteError::Api { status: 403, .. } => {
                            self.pull_cache(g, epoch, remote.as_ref()).await?;
                        }
                        RemoteError::VersionConflict(_)
                        | RemoteError::Api {
                            code:
                                ErrorCode::ShareStateChanged
                                | ErrorCode::GkStale
                                | ErrorCode::GroupRotating,
                            ..
                        } if round == 0 => continue 'refresh,
                        _ => {}
                    }
                    return Err(e.into());
                }
                self.with_state(|u| {
                    acknowledge(&u.shares.links.get(&g).ok_or_else(conflict)?.db, r, &req)
                })?;
            }
            break;
        }
        Ok(())
    }
}

impl Agent {
    pub(super) fn reload_shared(&self, u: &mut Unlocked, g: Uuid) -> AgentResult<()> {
        if let Some(c) = u.shares.links.get(&g) {
            let (grant, keys) = history(&c.db, &c.link)?;
            let v = view(&c.db, &c.link, keys, grant)?;
            publish(u, g, v)?;
        }
        Ok(())
    }
}
