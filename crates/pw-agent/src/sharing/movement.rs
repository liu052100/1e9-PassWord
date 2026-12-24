use super::*;
use pw_core::keys::{open_attachment, seal_attachment, AttachmentKey};

fn incomplete() -> AgentError {
    AgentError::new(LocalErrorCode::MoveIncomplete, "两份都在，请检查原条目")
}
impl Agent {
    async fn commit_group(&self, g: Uuid) -> AgentResult<()> {
        if self.with_state(|u| Ok(u.shares.links.contains_key(&g)))? {
            self.sync_link(g).await?;
        } else if self.mode() == Some(Mode::Sync) {
            self.sync_guarded(false).await?;
        }
        Ok(())
    }
    pub(crate) fn pending_move(&self, id: Uuid) -> AgentResult<Option<(u64, ItemSaved)>> {
        self.with_state(|u| {
            let marker = format!("move:{id}");
            let main = lock(&self.store);
            for db in std::iter::once(&*main).chain(u.shares.links.values().map(|c| &c.db)) {
                if let Some(saved) = db.meta_json(&marker)? {
                    return Ok(Some(saved));
                }
            }
            Ok(None)
        })
    }
    pub(crate) fn resume_move(
        &self,
        r: &UpdateItemRequest,
    ) -> AgentResult<Option<(u64, ItemSaved)>> {
        let prior = self.pending_move(r.item_id)?;
        if prior.is_some() && !r.patch.is_empty() {
            return Err(AgentError::new(
                LocalErrorCode::MoveIncomplete,
                "先完成移动再修改",
            ));
        }
        Ok(prior)
    }
    fn clear_move(&self, id: Uuid, dest: Uuid) -> AgentResult<()> {
        self.with_state(|u| {
            let marker = format!("move:{id}");
            let main = lock(&self.store);
            if let Some(cache) = u.shares.links.get(&dest) {
                cache.db.meta_del(&marker)?;
            }
            main.meta_del(&marker)
        })
    }
    /// 清掉其实已经做完的移动标记：副本已存到目标库，原条目的回收也已生效（例如用户自己把它放进了回收站）。
    /// 这时没有要用户决定的事，而回收站里的条目在界面上也没有继续移动的入口。只删标记，不改任何条目。
    pub(crate) fn settle_moves(&self) -> AgentResult<()> {
        self.with_state(|u| {
            let main = lock(&self.store);
            let dbs: Vec<&Store> = std::iter::once(&*main)
                .chain(u.shares.links.values().map(|c| &c.db))
                .collect();
            for db in &dbs {
                for id in db.pending_move_ids()? {
                    let marker = format!("move:{id}");
                    let Some((_, copy)) = db.meta_json::<(u64, ItemSaved)>(&marker)? else {
                        continue;
                    };
                    let target = u.database(&main, copy.group_id);
                    if target.record(copy.item_id)?.is_none()
                        || target.is_pending(copy.item_id, copy.version)?
                    {
                        continue;
                    }
                    let mut recycled = false;
                    for source in &dbs {
                        if let Some(r) = source.record(id)? {
                            recycled = r.purged || r.trashed_at.is_some() && r.latest == r.seen_max;
                            break;
                        }
                    }
                    if recycled {
                        db.meta_del(&marker)?;
                    }
                }
            }
            Ok(())
        })
    }
    pub(crate) async fn copy_move(
        &self,
        caller: &Caller,
        r: &UpdateItemRequest,
        dest: Uuid,
        revision: &Arc<()>,
    ) -> AgentResult<Option<ItemSaved>> {
        let id = r.item_id;
        let (src, version, moving) = self.with_state(|u| {
            u.check_revision(revision)?;
            let s = u.item(id)?;
            u.group(dest)?;
            u.check_write(s.group_id)?;
            u.check_write(dest)?;
            Ok((
                s.group_id,
                s.version,
                s.group_id != dest && (u.shared(s.group_id) || u.shared(dest)),
            ))
        })?;
        let epoch = self.epoch();
        let _gate = self.sync_gate.lock().await;
        self.check_epoch(epoch)?;
        let prior = self.resume_move(r)?;
        if !moving && prior.is_none() {
            return Ok(None);
        }
        if caller.channel == Channel::Mcp {
            return Err(AgentError::channel_not_allowed("此移动需要回收原条目"));
        }
        let recovering = prior.is_some();
        self.commit_group(src)
            .await
            .map_err(|e| if recovering { incomplete() } else { e })?;
        self.check_epoch(epoch)?;
        let saved = if let Some((original, saved)) = prior {
            if src == dest
                && r.base_version == Some(version)
                && matches!(caller.channel, Channel::Desktop | Channel::Cli)
            {
                self.commit_group(saved.group_id)
                    .await
                    .map_err(|_| incomplete())?;
                self.check_epoch(epoch)?;
                self.with_state(|u| {
                    let source = u.item(id)?;
                    if source.version != version || source.item.trashed || source.group_id != src {
                        return Err(incomplete());
                    }
                    Ok(())
                })?;
                self.clear_move(id, saved.group_id)?;
                return Ok(Some(ItemSaved {
                    item_id: id,
                    group_id: src,
                    version,
                }));
            }
            if saved.group_id != dest {
                return Err(incomplete());
            }
            let changed = self.with_state(|u| {
                Ok(u.items
                    .get(&id)
                    .is_some_and(|s| !s.item.trashed && s.version != original))
            })?;
            if changed {
                if r.base_version != Some(version)
                    || !matches!(caller.channel, Channel::Desktop | Channel::Cli)
                {
                    return Err(incomplete());
                }
                let prompt = format!(
                    "原条目 {id} 已更新到第 {version} 版，副本 {} 不含后续修改。确认仅回收原条目？",
                    saved.item_id
                );
                self.confirm(caller, prompt).await?;
                self.check_epoch(epoch)?;
            }
            saved
        } else {
            self.commit_group(dest).await?;
            self.check_epoch(epoch)?;
            self.write(|u, main, rng, now, pending| {
                let s = u.item(id)?;
                if s.version != version || s.group_id != src {
                    return Err(conflict());
                }
                u.check_write(src)?;
                u.check_write(dest)?;
                let mut it = s.item.clone();
                it.apply_patch(&r.patch, now, u.device_id, rng)?;
                it.touch(now, u.device_id);
                if s.item.sensitivity == Sensitivity::High {
                    it.sensitivity = Sensitivity::High
                }
                it.ai_readable &= s.item.ai_readable;
                u.check_item(dest, None, &it)?;
                reencrypt(u, main, rng, src, dest, &mut it)?;
                crate::ssh::fill_ssh_public_fields(&mut it, rng);
                u.create_item(main, pending, dest, it, now, rng, Some((id, version)))
            })?
        };
        if let Err(e) = self.commit_group(dest).await {
            self.check_epoch(epoch)?;
            if !matches!(
                e.code(),
                Some(LocalErrorCode::ServerUnreachable | LocalErrorCode::ServerError)
            ) {
                return Err(incomplete());
            }
            // 下一轮先拉取并按原编号核对，已提交的副本会直接确认出箱。
            self.commit_group(dest).await.map_err(|_| incomplete())?;
        }
        self.check_epoch(epoch)?;
        let done = self.with_state(|u| {
            let main = lock(&self.store);
            let db = u.database(&main, dest);
            let target = u.items.get(&saved.item_id).ok_or_else(incomplete)?;
            if db.is_pending(saved.item_id, saved.version)?
                || target.group_id != dest
                || target.item.trashed
            {
                return Err(incomplete());
            }
            let source = u.database(&main, src).record(id)?.ok_or_else(incomplete)?;
            Ok(source.purged || source.trashed_at.is_some() && source.latest == source.seen_max)
        })?;
        if done {
            self.clear_move(id, dest)?;
            return Ok(Some(saved));
        }
        self.write(|u, db, rng, now, pending| {
            let s = u.item(id)?;
            if s.version != version || s.group_id != src || s.item.trashed {
                return Err(incomplete());
            }
            let mut item = s.item.clone();
            item.trashed = true;
            item.touch(now, u.device_id);
            u.write_item(db, pending, id, item, src, now, rng)
        })
        .map_err(|_| incomplete())?;
        if self.commit_group(src).await.is_err() {
            self.check_epoch(epoch)?;
            self.with_state(|u| {
                let main = lock(&self.store);
                let db = u.database(&main, src);
                if db.is_pending(id, version + 1)? && latest(db, id)?.version == version + 1 {
                    db.atomic(|| {
                        db.drain_pending(id)?;
                        db.drain_pending(key_record_id(id))?;
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            if let Some(u) = lock(&self.state).as_mut() {
                u.reload(&lock(&self.store))?;
                self.reload_shared(u, src)?;
            }
            // 回收请求可能已提交但响应丢失。先拉实际结果，避免重复回收。
            self.commit_group(src).await.map_err(|_| incomplete())?;
        }
        self.check_epoch(epoch)?;
        self.with_state(|u| {
            let main = lock(&self.store);
            let source = u.database(&main, src).record(id)?.ok_or_else(incomplete)?;
            if !source.purged && (source.trashed_at.is_none() || source.latest != source.seen_max) {
                return Err(incomplete());
            }
            Ok(())
        })?;
        self.clear_move(id, dest)?;
        Ok(Some(saved))
    }
}

fn reencrypt(
    u: &Unlocked,
    main: &Store,
    rng: &mut crate::vault::AgentRng,
    src: Uuid,
    dest: Uuid,
    it: &mut Item,
) -> AgentResult<()> {
    for a in &mut it.attachments {
        let data = u
            .database(main, src)
            .blob(a.blob_id)?
            .ok_or_else(|| AgentError::not_found("原附件尚未同步"))?;
        let plain = open_attachment(&a.key, u.account_for(src), a.blob_id, &data)?;
        a.key = AttachmentKey::generate(rng);
        a.blob_id = new_id(rng);
        let ct = seal_attachment(&a.key, u.account_for(dest), a.blob_id, &plain, rng)?;
        u.database(main, dest).put_blob(a.blob_id, &ct, false)?;
    }

    Ok(())
}

impl Agent {
    // 原地移动尚未发出时，两端可能已经由其他设备开启共享。
    pub(crate) fn convert_moves(&self) -> AgentResult<()> {
        let mut st = lock(&self.state);
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        if !u.shares.owned.iter().any(shared) {
            return Ok(());
        }
        let db = lock(&self.store);
        let mut rng = lock(&self.rng);
        let now = self.now();
        let result = db.atomic(|| {
            let mut moves = db
                .meta_json::<BTreeMap<Uuid, (u64, Uuid)>>("converted")?
                .unwrap_or_default();
            let mut by_item: BTreeMap<Uuid, Vec<VersionRow>> = BTreeMap::new();
            for row in db.pending()?.into_iter().filter(|r| r.kind == Kind::Item) {
                by_item.entry(row.record_id).or_default().push(row);
            }
            for (id, rows) in by_item {
                let first = &rows[0];
                let src = db
                    .version(id, first.version - 1)?
                    .map_or(first.group_id, |r| r.group_id);
                let Some(split) = rows.iter().position(|r| r.group_id != src) else {
                    continue;
                };
                if !u.shared(src) && !rows.iter().any(|r| u.shared(r.group_id)) {
                    continue;
                }
                let dest = rows.last().ok_or_else(conflict)?.group_id;
                if u.check_write(src).is_err() || u.check_write(dest).is_err() {
                    continue;
                }
                // 中途经过的组不能收到离线版本，只保留到达最终目标后的修改。
                let start = rows[split..]
                    .iter()
                    .rposition(|r| r.group_id != dest)
                    .map_or(split, |i| split + i + 1);
                let mut item = u.open_item_row(&db, &rows[start])?;
                let tail = db.drain_pending(id)?;
                let wraps = db.drain_pending(key_record_id(id))?;
                let moved = wraps
                    .iter()
                    .position(|w| w.group_id != src)
                    .ok_or_else(conflict)?;
                db.add_rows(&wraps[..moved], true)?;
                db.add_rows(&tail[..split], true)?;
                u.reload(&db)?;
                if src == dest || !u.shared(src) && !u.shared(dest) {
                    for row in &rows[start..] {
                        let item = u.open_item_row(&db, row)?;
                        u.write_item(&db, true, id, item, dest, now, &mut rng)?;
                    }
                    continue;
                }
                let before = u.item(id)?;
                let version = before.version;
                if before.item.sensitivity == Sensitivity::High {
                    item.sensitivity = Sensitivity::High
                }
                item.ai_readable &= before.item.ai_readable;
                reencrypt(u, &db, &mut rng, src, dest, &mut item)?;
                let saved = u.create_item(&db, true, dest, item.clone(), now, &mut rng, None)?;
                let mut blobs: HashMap<_, _> = u
                    .open_item_row(&db, &rows[start])?
                    .attachments
                    .into_iter()
                    .map(|a| a.blob_id)
                    .zip(item.attachments)
                    .collect();
                for later in &rows[start + 1..] {
                    let mut next = u.open_item_row(&db, later)?;
                    for a in &mut next.attachments {
                        if let Some(copy) = blobs.get(&a.blob_id) {
                            *a = copy.clone();
                            continue;
                        }
                        let old = a.blob_id;
                        let data = db.blob(old)?.ok_or_else(rollback)?;
                        let plain = open_attachment(&a.key, u.account_id(), old, &data)?;
                        a.key = AttachmentKey::generate(&mut *rng);
                        a.blob_id = new_id(&mut *rng);
                        db.put_blob(
                            a.blob_id,
                            &seal_attachment(&a.key, u.account_id(), a.blob_id, &plain, &mut *rng)?,
                            false,
                        )?;
                        blobs.insert(old, a.clone());
                    }
                    u.write_item(&db, true, saved.item_id, next, dest, now, &mut rng)?;
                }
                moves.insert(id, (version, saved.item_id));
            }
            if !moves.is_empty() {
                db.meta_set_json("converted", &moves)?
            }
            Ok(())
        });
        if result.is_err() {
            u.reload(&db)?
        }
        result
    }
    pub(crate) fn finish_converted(&self) -> AgentResult<(bool, Vec<Uuid>)> {
        let Some(mut moves) =
            lock(&self.store).meta_json::<BTreeMap<Uuid, (u64, Uuid)>>("converted")?
        else {
            return Ok((false, vec![]));
        };
        self.write(|u, db, rng, now, _| {
            let mut changed = false;
            let mut issues = Vec::new();
            for (&id, &(version, target)) in &moves.clone() {
                if db.record(id)?.is_some_and(|r| r.purged)
                    || u.items.get(&id).is_some_and(|s| s.item.trashed)
                {
                    moves.remove(&id);
                    continue;
                }
                let Some(target) = db.latest(target)?.filter(|v| !v.trashed) else {
                    moves.remove(&id);
                    issues.push(id);
                    continue;
                };
                if db.is_pending(target.record_id, target.version)? {
                    continue;
                }
                let Some(source) = u.items.get(&id) else {
                    moves.remove(&id);
                    issues.push(id);
                    continue;
                };
                if source.version != version {
                    let saved = ItemSaved {
                        item_id: target.record_id,
                        group_id: target.group_id,
                        version: target.version,
                    };
                    db.meta_set_json(&format!("move:{id}"), &(version, saved))?;
                    moves.remove(&id);
                    continue;
                }
                if u.check_write(source.group_id).is_err() {
                    continue;
                }
                let mut item = source.item.clone();
                item.trashed = true;
                item.touch(now, u.device_id);
                u.write_item(db, true, id, item, source.group_id, now, rng)?;
                moves.remove(&id);
                changed = true;
            }
            if moves.is_empty() {
                db.meta_del("converted")?
            } else {
                db.meta_set_json("converted", &moves)?
            }
            Ok((changed, issues))
        })
    }
}
