//! 同步引擎（只同步模式）：拉取 changes、推送发件箱、409 按 `updated_at` 合并、防回滚报警、
//! 墓碑处理、附件上传下载。规则见《加密与数据格式》§6 和 `docs/接口说明.md` 第 22–23、67 条。
//!
//! 一轮同步：
//! 1. 取服务端钥匙包（别的设备改了主密码时更新本地；版本比见过的小 → 报回滚）。
//! 2. 拉取：按 `next_seq` 翻页到 `more = false`；每页先**整页检查**（同版本号密文不同、或版本号不超过本地
//!    见过的最大版本却没有这一版 → 回滚报警，整页不写），再写库、验证墓碑后删本机数据、下载附件、处理冲突。
//!    只有用条目钥匙解得开、且是彻底删除墓碑或在回收站满 30 天的墓碑，才删本机数据；`purged` 列表只作提示，
//!    不带墓碑的删除要求一律按篡改报警，本机数据不动。
//! 3. 冲突（本机还没推上去的版本和服务端的同版本号撞了）：解密两边最新内容，`updated_at` 晚的胜；
//!    本机胜 → 把本机内容写成服务端最新版本 +1；服务端胜 → 先把本机内容写成 +1（留在历史里），
//!    再把服务端内容写成 +2。条目钥匙记录随条目的分组 / 回收站状态对齐。
//! 4. 推送：先传附件，再按顺序写版本；遇到 409 回到第 2 步（最多几轮）。

use std::collections::{BTreeMap, HashSet};

use pw_core::encoding::Base64Url;
use pw_core::merge::{pick_group_winner, pick_item_winner, Side};
use pw_core::record::{key_record_id, RecordKind};
use pw_core::uuid::Uuid;
use pw_proto::api::{Change, ErrorCode, PutVersionRequest};
use pw_proto::local::{LocalErrorCode, Mode, SyncResult};

use crate::agent::{lock, meta, Agent};
use crate::error::{AgentError, AgentResult};
use crate::remote::{Remote, RemoteError};
use crate::store::{Store, VersionRow};
use crate::vault::Unlocked;

/// 每页拉多少条。
const PAGE: u32 = pw_proto::api::limits::DEFAULT_CHANGES_LIMIT;
/// 一次同步里最多来回几轮（推送遇到 409 再拉）。
const MAX_ROUNDS: usize = 5;

fn rollback(msg: String) -> AgentError {
    AgentError::new(LocalErrorCode::RollbackDetected, msg)
}

pub(crate) fn row_from_change(c: &Change) -> VersionRow {
    VersionRow {
        record_id: c.record_id,
        version: c.version,
        kind: c.kind,
        group_id: c.group_id,
        ciphertext: c.ciphertext.as_bytes().to_vec(),
        trashed: c.trashed,
        device_id: Some(c.device_id),
        created_at: c.created_at,
        blob_ids: c.blob_ids.clone(),
    }
}

fn tamper(id: Uuid, why: &str) -> AgentError {
    rollback(format!(
        "服务端说记录 {id} 已彻底删除，但{why}；本机数据已保留，可能是服务端被篡改"
    ))
}

impl Agent {
    /// 立即同步一轮。
    pub async fn sync_now(&self) -> AgentResult<SyncResult> {
        if !self.is_unlocked() {
            return Err(AgentError::locked());
        }
        if self.mode() != Some(Mode::Sync) {
            if !self.has_links()? {
                return Err(AgentError::wrong_mode("本地模式不需要同步"));
            }
            self.sync_members(false).await;
            return Ok(SyncResult {
                pulled: 0,
                pushed: 0,
                at: self.now(),
            });
        }
        let result = {
            let _g = self.sync_gate.lock().await;
            self.sync_guarded(false).await
        };
        self.sync_members(false).await;
        result
    }
    pub(crate) async fn sync_guarded(&self, background: bool) -> AgentResult<SyncResult> {
        let mut missing = Vec::new();
        let res = self.sync_inner(background, &mut missing).await;
        lock(&self.runtime).sync_error = res.as_ref().err().map(|e| e.to_string()).or_else(|| {
            (!missing.is_empty()).then(|| {
                let ids = missing
                    .iter()
                    .map(Uuid::to_string)
                    .collect::<Vec<_>>()
                    .join("、");
                format!("move_incomplete：找不到原条目或副本，请核对原条目 {ids}")
            })
        });
        if let Err(e) = &res {
            tracing::warn!("同步失败：{e}");
        }
        res
    }

    async fn sync_inner(
        &self,
        background: bool,
        missing: &mut Vec<Uuid>,
    ) -> AgentResult<SyncResult> {
        let remote = self.remote()?;
        let modern = self.negotiate(remote.as_ref()).await?;
        self.refresh_keyset(remote.as_ref()).await?;
        let mut pulled = 0;
        let mut pushed = 0;
        for round in 1..=MAX_ROUNDS {
            let (count, groups) = self.pull(remote.as_ref(), modern).await?;
            pulled += count;
            if modern {
                lock(&self.state)
                    .as_mut()
                    .ok_or_else(AgentError::locked)?
                    .remember_shares(&lock(&self.store), groups)?;
                self.convert_moves()?;
            }
            let (n, conflict) = self
                .push(remote.as_ref(), modern, background && round == 1)
                .await?;
            pushed += n;
            let (changed, incomplete) = self.finish_converted()?;
            missing.extend(incomplete);
            if !changed && !conflict {
                break;
            }
            if round == MAX_ROUNDS {
                return Err(AgentError::new(
                    LocalErrorCode::Conflict,
                    "服务端版本持续冲突，请稍后重试",
                ));
            }
        }
        if modern && self.with_state(|u| Ok(!u.shares.owned.is_empty()))? {
            self.service_owner(remote.as_ref()).await?;
        }
        let at = self.now();
        lock(&self.store).meta_set_time(meta::LAST_SYNC, at)?;
        Ok(SyncResult { pulled, pushed, at })
    }

    pub(crate) async fn refresh_keyset(&self, remote: &dyn Remote) -> AgentResult<()> {
        let fresh = remote.account().await?;
        let local = self.with_state(|u| Ok(u.account.clone()))?;
        if fresh.account_id != local.account_id {
            return Err(AgentError::new(
                LocalErrorCode::ServerError,
                "服务端上的账户和本机不是同一个",
            ));
        }
        if fresh.keyset.version == local.keyset.version && fresh != local {
            return Err(rollback("同版钥匙包内容变化，可能被回滚".into()));
        }
        if fresh.keyset.version < local.keyset.version {
            return Err(rollback(format!(
                "服务端的钥匙包是第 {} 版，但本机见过第 {} 版：可能被回滚",
                fresh.keyset.version, local.keyset.version
            )));
        }
        if fresh.keyset.version > local.keyset.version {
            // 别的设备改了主密码：钥匙包换了，AMK 不变。新钥匙包要用新主密码才解得开，
            // 这里只保存（防回滚已检查），下次解锁时用新主密码。
            self.accept_keyset(&fresh)?;
            if self.with_state(|u| Ok(u.owner.is_none()))?
                && self.owned(remote).await.is_ok_and(|v| !v.is_empty())
            {
                return Err(crate::sharing::reunlock());
            }
        }
        Ok(())
    }

    /// 用变化页前后两次名单确定授权版本，名单变化时不提交游标。
    pub(crate) async fn pull(
        &self,
        remote: &dyn Remote,
        modern: bool,
    ) -> AgentResult<(u64, Vec<pw_proto::api::OwnedShare>)> {
        let cursor: u64 = lock(&self.store)
            .meta_get(meta::CURSOR)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut previous = if modern {
            self.owned(remote).await?
        } else {
            vec![]
        };
        for round in 1..=MAX_ROUNDS {
            let mut pulled = 0u64;
            let mut resp = remote.changes(cursor, PAGE).await?;
            while resp.more {
                if resp.next_seq <= cursor {
                    return Err(rollback("同步游标未前进".into()));
                }
                let next = remote.changes(resp.next_seq, PAGE).await?;
                if next.next_seq <= resp.next_seq {
                    return Err(rollback("同步游标未前进".into()));
                }
                resp.changes.extend(next.changes);
                resp.purged.extend(next.purged);
                resp.next_seq = next.next_seq;
                resp.more = next.more;
            }
            if resp.next_seq < cursor
                || (resp.next_seq == cursor
                    && (resp.more || !resp.changes.is_empty() || !resp.purged.is_empty()))
            {
                return Err(rollback("同步游标未前进".into()));
            }
            check_page(&lock(&self.store), &resp.changes, &resp.purged, 0)?;
            let current = if modern {
                self.owned(remote).await?
            } else {
                vec![]
            };
            if !crate::sharing::owner::same_roster(&previous, &current) {
                let store = lock(&self.store);
                crate::sharing::owner::check_roster_floor(&store, &previous)?;
                crate::sharing::owner::check_roster_floor(&store, &current)?;
                previous = current;
                continue;
            }
            let groups = modern.then_some(current.as_slice());
            if !current.is_empty() && !resp.changes.is_empty() {
                if let Ok(devices) = remote.list_devices().await {
                    let mut st = lock(&self.state);
                    let u = st.as_mut().ok_or_else(AgentError::locked)?;
                    u.shares.devices = devices.into_iter().map(|d| (d.id, d.name)).collect();
                }
            }
            let missing = {
                let store = lock(&self.store);
                let mut missing = HashSet::new();
                for b in resp.changes.iter().flat_map(|c| &c.blob_ids) {
                    if !store.has_blob(*b)? {
                        missing.insert(*b);
                    }
                }
                missing
            };
            // 不在网络等待期间占用数据库事务。临时文件只含密文，一次只装入一个附件。
            let mut files = Vec::new();
            let mut downloaded = HashSet::new();
            for b in missing {
                use std::io::{Seek, Write};
                let ct = remote.get_blob(b).await?;
                let mut f = tempfile::tempfile().map_err(|e| AgentError::io("暂存附件", e))?;
                f.write_all(&ct)
                    .and_then(|_| f.rewind())
                    .map_err(|e| AgentError::io("暂存附件", e))?;
                files.push((b, f));
                downloaded.insert(b);
            }
            {
                let mut st = lock(&self.state);
                let u = st.as_mut().ok_or_else(AgentError::locked)?;
                let store = lock(&self.store);
                let mut dropped = 0usize;
                let result = store.atomic(|| {
                    check_page(&store, &resp.changes, &resp.purged, 0)?;
                    let mut changed = false;
                    let mut stash: BTreeMap<Uuid, Vec<VersionRow>> = BTreeMap::new();
                    for (b, mut f) in files {
                        use std::io::Read;
                        let mut ct = Vec::new();
                        f.read_to_end(&mut ct)
                            .map_err(|e| AgentError::io("读取暂存附件", e))?;
                        store.put_blob(b, &ct, true)?;
                    }
                    let mut same_tombs = HashSet::new();
                    for c in &resp.changes {
                        let row = row_from_change(c);
                        if store.record(c.record_id)?.is_some_and(|r| r.purged)
                            && store.version(c.record_id, c.version)?.is_some()
                        {
                            same_tombs.insert((c.record_id, c.version));
                            continue;
                        }
                        if let Some(local) = store.version(c.record_id, c.version)? {
                            if !store.is_pending(c.record_id, c.version)? {
                                continue;
                            }
                            if same_content(&local, c) {
                                store.mark_pushed(c.record_id, c.version)?;
                                continue;
                            }
                            let taken = store.drain_pending(c.record_id)?;
                            stash.insert(c.record_id, taken);
                        }
                        store.add_rows(&[row], false)?;
                        pulled += 1;
                        changed = true;
                    }
                    // 墓碑：先条目后钥匙（服务端保证同一页里按这个顺序）。验证要用本页刚写入的分组钥匙。
                    if let Some(groups) = groups {
                        crate::sharing::owner::validate_owner(u, &store, groups)?;
                        for c in &resp.changes {
                            crate::sharing::validate_record(u, &store, c, groups)?;
                        }
                    }
                    if changed {
                        for change in resp
                            .changes
                            .iter()
                            .filter(|c| c.kind == RecordKind::GroupKey && c.version > 1)
                        {
                            let g = change.group_id;
                            let keys = u.group_keys(&store, g)?;
                            for row in store
                                .pending()?
                                .into_iter()
                                .filter(|r| r.group_id == g && r.kind == RecordKind::Item)
                            {
                                let key = key_record_id(row.record_id);
                                let mut wrappers = store.drain_pending(key)?;
                                if wrappers.is_empty() {
                                    continue;
                                }
                                let mut rng = lock(&self.rng);
                                let data = pw_core::keys::wrap_item_key(
                                    keys.last().ok_or_else(crate::sharing::rollback)?,
                                    u.account_id(),
                                    g,
                                    row.record_id,
                                    &u.item(row.record_id)?.ik,
                                    &mut *rng,
                                );
                                for w in &mut wrappers {
                                    if w.group_id == g {
                                        w.ciphertext = data.clone();
                                    }
                                }
                                store.add_rows(&wrappers, true)?;
                            }
                        }
                    }
                    let now = self.now();
                    if resp.changes.iter().any(|c| c.purged) {
                        u.reload(&store)?;
                    }
                    let mut verified_keys = HashSet::new();
                    for c in resp.changes.iter().filter(|c| c.purged) {
                        let id = c.record_id;
                        if c.kind == RecordKind::ItemKey {
                            // 钥匙记录只跟着同页已验证通过的条目墓碑一起删（原样重发的除外）。
                            let already_same = same_tombs.contains(&(id, c.version));
                            if !verified_keys.contains(&id) && !already_same {
                                return Err(tamper(id, "对应的条目没有可验证的墓碑"));
                            }
                            if !already_same {
                                store.purge_record(id, c.version)?;
                                changed = true;
                            }
                            continue;
                        }
                        let item = u
                            .open_tombstone(&store, &row_from_change(c))
                            .map_err(|_| tamper(id, "墓碑用条目钥匙解不开"))?;
                        if !item.permits_purge(now) {
                            return Err(tamper(id, "墓碑既不是彻底删除，也没在回收站里满 30 天"));
                        }
                        verified_keys.insert(key_record_id(id));
                        if !store.record(id)?.is_some_and(|r| r.purged) {
                            dropped += u.bury_local(&store, id, c.version)?;
                            changed = true;
                        }
                        stash.remove(&id);
                        stash.remove(&key_record_id(id));
                    }
                    if !stash.is_empty() {
                        // 远端可能在本页新建分组后马上把条目移进来。
                        u.reload(&store)?;
                        if !u.broken.is_empty() {
                            return Err(rollback("服务端记录缺少钥匙或无法解密".into()));
                        }
                        resolve_conflicts(self, u, &store, stash)?;
                    }
                    if changed {
                        u.reload(&store)?;
                        if !u.broken.is_empty() {
                            return Err(rollback("服务端记录缺少钥匙或无法解密".into()));
                        }
                        for c in &resp.changes {
                            if c.purged || store.record(c.record_id)?.is_some_and(|r| r.purged) {
                                continue;
                            }
                            match c.kind {
                                RecordKind::Item => {
                                    let it = u.open_item_row(&store, &row_from_change(c)).map_err(
                                        |_| rollback("服务端条目缺少钥匙或无法解密".into()),
                                    )?;
                                    if it.trashed != c.trashed || it.blob_ids() != c.blob_ids {
                                        return Err(rollback("条目元数据和密文不符".into()));
                                    }
                                    for a in &it.attachments {
                                        if downloaded.remove(&a.blob_id) {
                                            let data = store
                                                .blob(a.blob_id)?
                                                .ok_or_else(|| AgentError::internal("附件缺失"))?;
                                            let clear = pw_core::keys::open_attachment(
                                                &a.key,
                                                u.account_id(),
                                                a.blob_id,
                                                &data,
                                            )
                                            .map_err(|_| rollback("服务端附件无法解密".into()))?;
                                            if clear.len() as u64 != a.size {
                                                return Err(rollback("附件大小不符".into()));
                                            }
                                        }
                                    }
                                }
                                RecordKind::Group => {
                                    u.open_group_row(&store, &row_from_change(c)).map_err(
                                        |_| rollback("服务端分组缺少钥匙或无法解密".into()),
                                    )?;
                                }
                                _ => {}
                            }
                        }
                        if !downloaded.is_empty() {
                            return Err(rollback("附件引用不符".into()));
                        }
                        store.meta_set_time(meta::CHANGED, self.now())?;
                    }
                    store.meta_set(meta::CURSOR, &resp.next_seq.to_string())
                });
                if let Err(e) = result {
                    if u.reload(&store).is_err() {
                        *st = None;
                    } else if modern
                        && round < MAX_ROUNDS
                        && e.code() == Some(&LocalErrorCode::Conflict)
                    {
                        previous = current;
                        continue;
                    }
                    return Err(e);
                }
                if dropped > 0 {
                    tracing::warn!(
                        "有条目已在别的设备上彻底删除，本机 {dropped} 个还没推上去的修改随之丢弃"
                    );
                }
            }
            return Ok((pulled, current));
        }
        Err(AgentError::new(
            LocalErrorCode::Conflict,
            "成员名单持续变化，请稍后重试",
        ))
    }

    /// 推送发件箱。返回 (推上去的版本数, 是否遇到冲突)。
    async fn push(
        &self,
        remote: &dyn Remote,
        modern: bool,
        background: bool,
    ) -> AgentResult<(u64, bool)> {
        let rows = lock(&self.store).pending()?;
        let mut pushed = 0;
        let mut uploaded: HashSet<Uuid> = HashSet::new();
        let mut blocked = HashSet::new();
        let mut error = None;
        let mut retry = false;
        for row in rows {
            if !modern && row.kind == RecordKind::ShareLink {
                let db = lock(&self.store);
                db.atomic(|| {
                    db.meta_set(&format!("local:{}", row.record_id), "1")?;
                    db.mark_pushed(row.record_id, row.version)
                })?;
                continue;
            }
            if modern && row.kind == RecordKind::ItemKey
                || blocked.contains(&row.group_id)
                || background
                    && self.with_state(|u| Ok(u.shares.waiting(row.group_id, self.now())))?
            {
                continue;
            }
            if modern
                && self.with_state(|u| {
                    Ok(u.shares
                        .owned
                        .iter()
                        .any(|g| g.group_id == row.group_id && g.rotation_id.is_some()))
                })?
            {
                continue;
            }
            if modern && row.kind == RecordKind::Item && row.version > 1 {
                let prev = lock(&self.store).version(row.record_id, row.version - 1)?;
                if let Some(prev) = prev.filter(|p| p.group_id != row.group_id) {
                    if self.with_state(|u| Ok(u.shared(prev.group_id) || u.shared(row.group_id)))? {
                        blocked.insert(row.group_id);
                        continue;
                    }
                }
            }
            for b in &row.blob_ids {
                if uploaded.contains(b) || lock(&self.store).blob_uploaded(*b)? {
                    continue;
                }
                let ct = lock(&self.store)
                    .blob(*b)?
                    .ok_or_else(|| AgentError::internal(format!("本机缺少附件 {b}")))?;
                match remote.put_blob(*b, ct).await {
                    Ok(()) => {}
                    Err(RemoteError::Api {
                        code: ErrorCode::BlobExists,
                        ..
                    }) => {
                        let got = remote.get_blob(*b).await?;
                        if lock(&self.store).blob(*b)?.as_ref() != Some(&got) {
                            return Err(rollback("同编号附件内容不符".into()));
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
                lock(&self.store).mark_blob_uploaded(*b)?;
                uploaded.insert(*b);
            }
            let req = self.with_state(|u| {
                let db = lock(&self.store);
                let k = match row.kind {
                    RecordKind::ShareLink => 0,
                    RecordKind::GroupKey => row.version,
                    _ => db
                        .record(key_record_id(row.group_id))?
                        .map_or(0, |s| s.latest),
                };
                package(u, &db, &row, k, modern)
            })?;
            match remote.put_version(row.record_id, &req).await {
                Ok(_) => {
                    acknowledge(&lock(&self.store), &row, &req)?;
                    if let Some(u) = lock(&self.state).as_mut() {
                        u.shares.reset_retry(row.group_id);
                    }
                    if row.kind == RecordKind::ShareLink {
                        lock(&self.store).meta_del(&format!("local:{}", row.record_id))?;
                    }
                    pushed += 1;
                }
                Err(RemoteError::VersionConflict(cur)) => {
                    let seen = lock(&self.store)
                        .record(row.record_id)?
                        .map(|r| r.seen_max)
                        .unwrap_or(0);
                    if let Some(c) = cur.filter(|_| req.item_key.is_none()) {
                        if c < seen {
                            return Err(rollback(format!(
                                "服务端说记录 {} 最新是第 {c} 版，但本机见过第 {seen} 版：可能被回滚",
                                row.record_id
                            )));
                        }
                    }
                    retry = true;
                    blocked.insert(row.group_id);
                    continue;
                }
                Err(RemoteError::Api {
                    code:
                        ErrorCode::ShareStateChanged | ErrorCode::GkStale | ErrorCode::GroupRotating,
                    ..
                }) => {
                    blocked.insert(row.group_id);
                    retry = true;
                }
                Err(
                    e @ RemoteError::Api {
                        code: ErrorCode::NotFound,
                        ..
                    },
                ) => {
                    for b in &row.blob_ids {
                        lock(&self.store).retry_blob(*b)?;
                    }
                    blocked.insert(row.group_id);
                    error = Some(e);
                }
                Err(e @ RemoteError::Api { .. }) => {
                    blocked.insert(row.group_id);
                    error = Some(e);
                }
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(e) = error {
            if let Some(u) = lock(&self.state).as_mut() {
                for g in blocked {
                    u.shares.retry_later(g, self.now());
                }
            }
            return Err(e.into());
        }
        Ok((pushed, retry))
    }
}

/// 墓碑不引用附件：服务端把墓碑改写成 `blob_ids` 为空，本机墓碑也清空，所以墓碑不比较附件。
pub(crate) fn same_content(row: &VersionRow, c: &Change) -> bool {
    row.ciphertext == c.ciphertext.as_bytes()
        && row.kind == c.kind
        && row.group_id == c.group_id
        && row.trashed == c.trashed
        && (c.purged || row.blob_ids == c.blob_ids)
}
/// 整页检查防回滚：不写库。
pub(crate) fn check_page(
    store: &Store,
    changes: &[Change],
    purged: &[Uuid],
    snapshot: u64,
) -> AgentResult<()> {
    let mut highest: BTreeMap<Uuid, (Option<u64>, RecordKind, bool)> = BTreeMap::new();
    let mut purged_item_keys: HashSet<Uuid> = HashSet::new();
    for c in changes {
        let r = store.record(c.record_id)?;
        let seen = r.as_ref().map_or(0, |r| r.seen_max);
        let prev = highest.entry(c.record_id).or_insert((None, c.kind, false));
        // 墓碑的旧版本已被服务端删掉，版本号可以跳；但墓碑之后不能再有版本。
        if prev.1 != c.kind
            || prev.2
            || r.as_ref().is_some_and(|r| r.kind != c.kind)
            || c.version > i64::MAX as u64
            || prev
                .0
                .is_some_and(|v| c.version != v + 1 && !(c.purged && c.version > v))
            || (prev.0.is_none()
                && c.version > seen.saturating_add(1)
                && !c.purged
                && c.seq > snapshot)
        {
            return Err(rollback("版本缺失、重复或记录类型变化".into()));
        }
        prev.0 = Some(c.version);
        prev.2 = c.purged;
        if c.version == 0 {
            return Err(rollback(format!("记录 {} 的版本号为 0", c.record_id)));
        }
        let same_existing_tomb = r.as_ref().is_some_and(|r| r.purged)
            && store
                .version(c.record_id, c.version)?
                .is_some_and(|local| same_content(&local, c));
        if c.purged {
            if !matches!(c.kind, RecordKind::Item | RecordKind::ItemKey) {
                return Err(tamper(c.record_id, "分组不会被彻底删除"));
            }
            if c.kind == RecordKind::Item && !c.trashed {
                return Err(tamper(c.record_id, "墓碑不在回收站状态"));
            }
            if !c.blob_ids.is_empty() {
                return Err(tamper(c.record_id, "墓碑还引用附件"));
            }
            // 墓碑必须是本机见过的最新一版或更新的版本，不能拿回收站里的旧版本冒充。
            if c.version < seen {
                return Err(tamper(c.record_id, "墓碑比本机见过的版本旧"));
            }
            match c.kind {
                RecordKind::Item => {
                    purged_item_keys.insert(key_record_id(c.record_id));
                }
                RecordKind::ItemKey
                    if !same_existing_tomb && !purged_item_keys.contains(&c.record_id) =>
                {
                    return Err(tamper(c.record_id, "对应的条目没有可验证的墓碑"));
                }
                _ => {}
            }
        }
        if let Some(r) = r.as_ref().filter(|r| r.purged) {
            // 已彻底删除的记录：同一版墓碑可以重发；同页带对应条目墓碑时，钥匙记录可以换成更新的墓碑。
            if !same_existing_tomb
                && !(c.purged
                    && c.kind == RecordKind::ItemKey
                    && c.version > r.latest
                    && purged_item_keys.contains(&c.record_id))
            {
                return Err(rollback(format!(
                    "记录 {} 已彻底删除，服务端却又给了第 {} 版",
                    c.record_id, c.version
                )));
            }
            continue;
        }
        match store.version(c.record_id, c.version)? {
            Some(local) => {
                let pending = store.is_pending(c.record_id, c.version)?;
                // 强退和其他设备正常退出各自随机封装，第二版必须都能解成 left。
                if c.kind == RecordKind::ShareLink
                    && c.version == 2
                    && store
                        .meta_get(&format!("forced:{}", c.record_id))?
                        .is_some()
                {
                    continue;
                }
                if !pending && !same_content(&local, c) {
                    return Err(rollback(format!(
                        "服务端给的记录 {} 第 {} 版和本机已确认的内容不同：可能被调包或回滚",
                        c.record_id, c.version
                    )));
                }
            }
            None => {
                let seen = store.record(c.record_id)?.map(|r| r.seen_max).unwrap_or(0);
                if c.version <= seen {
                    return Err(rollback(format!(
                        "服务端给的记录 {} 是第 {} 版，但本机见过第 {seen} 版：可能被回滚",
                        c.record_id, c.version
                    )));
                }
            }
        }
    }
    // `purged` 只是提示：本机有、或本页刚收到非墓碑版本、本页又没有墓碑的，按篡改报警。
    for id in purged {
        if changes.iter().any(|c| c.purged && c.record_id == *id) {
            continue;
        }
        if store.record(*id)?.is_some_and(|r| !r.purged)
            || highest.get(id).is_some_and(|&(_, _, is_purged)| !is_purged)
        {
            return Err(tamper(*id, "没有给出可验证的墓碑"));
        }
    }
    Ok(())
}

/// 处理冲突：`stash` 是被服务端版本顶掉的本机待推送版本（按记录）。
fn resolve_conflicts(
    agent: &Agent,
    u: &mut Unlocked,
    store: &Store,
    stash: BTreeMap<Uuid, Vec<VersionRow>>,
) -> AgentResult<()> {
    let now = agent.now();
    let mut rng = lock(&agent.rng);
    for (id, rows) in stash {
        let Some(last) = rows.last() else { continue };
        let Some(server) = store.latest(id)? else {
            continue;
        };
        match last.kind {
            RecordKind::Item => {
                let remote = u
                    .open_item_row(store, &server)
                    .map_err(|_| rollback("服务端条目缺少钥匙或无法解密".into()))?;
                let local = u.open_item_row(store, last)?;
                store.drain_pending(key_record_id(id))?;
                for row in &rows {
                    let item = u.open_item_row(store, row)?;
                    u.reconcile_item_key(
                        store,
                        true,
                        id,
                        row.group_id,
                        item.trashed,
                        now,
                        &mut rng,
                    )?;
                    u.put_item_raw(store, true, id, &item, row.group_id, now, &mut rng)?;
                }
                let mut order = remote.clone();
                if order.updated_at > server.created_at + pw_core::chrono::Duration::minutes(5) {
                    tracing::warn!("条目 {id} 修改时间异常，按服务端时间比较");
                    order.updated_at = server.created_at;
                }
                if pick_item_winner(&local, &order) == Side::Remote {
                    u.reconcile_item_key(
                        store,
                        true,
                        id,
                        server.group_id,
                        remote.trashed,
                        now,
                        &mut rng,
                    )?;
                    u.put_item_raw(store, true, id, &remote, server.group_id, now, &mut rng)?;
                }
            }
            RecordKind::Group => {
                let remote = u
                    .open_group_row(store, &server)
                    .map_err(|_| rollback("服务端分组缺少钥匙或无法解密".into()))?;
                let local = u.open_group_row(store, last)?;
                for row in &rows {
                    u.put_group_raw(
                        store,
                        true,
                        id,
                        &u.open_group_row(store, row)?,
                        now,
                        &mut rng,
                    )?;
                }
                if pick_group_winner(&local, &remote) == Side::Remote {
                    u.put_group_raw(store, true, id, &remote, now, &mut rng)?;
                }
            }
            RecordKind::GroupKey | RecordKind::ItemKey => {}
            RecordKind::ShareLink if last.version == 2 && server.version == 2 => {
                for row in [last, &server] {
                    if !matches!(
                        pw_core::share::open_link(&u.amk, u.account_id(), id, 2, &row.ciphertext)?,
                        pw_core::share::ShareLink::Left
                    ) {
                        return Err(crate::sharing::rollback());
                    }
                }
            }
            RecordKind::GroupShare | RecordKind::ShareInvite | RecordKind::ShareLink => {
                return Err(crate::sharing::rollback())
            }
        }
    }
    Ok(())
}

pub(crate) fn package(
    u: &Unlocked,
    db: &Store,
    row: &VersionRow,
    k: u64,
    modern: bool,
) -> AgentResult<pw_proto::api::SharedWriteRequest> {
    use pw_proto::api::{SharedItemKey, SharedWriteRequest};
    let mut item_key = None;
    let mut updated_at = None;
    if modern && row.kind == RecordKind::Item {
        let it = u.open_item_row(db, row)?;
        updated_at = Some(it.updated_at);
        let prev = db.version(row.record_id, row.version - 1)?;
        if prev.is_none_or(|p| p.group_id != row.group_id || p.trashed != row.trashed) {
            let key = key_record_id(row.record_id);
            let base_version = db
                .record(key)?
                .ok_or_else(crate::sharing::rollback)?
                .seen_max;
            let wrap = db
                .version(key, base_version + 1)?
                .ok_or_else(crate::sharing::rollback)?;
            if wrap.group_id != row.group_id || wrap.trashed != row.trashed {
                return Err(crate::sharing::rollback());
            }
            item_key = Some(SharedItemKey {
                base_version,
                ciphertext: Base64Url::new(wrap.ciphertext),
            });
        }
    }
    Ok(SharedWriteRequest {
        record: PutVersionRequest {
            kind: row.kind,
            group_id: row.group_id,
            base_version: row.version - 1,
            version: row.version,
            ciphertext: Base64Url::new(row.ciphertext.clone()),
            trashed: row.trashed,
            blob_ids: row.blob_ids.clone(),
            purged: false,
        },
        gk_version: k,
        updated_at,
        item_key,
    })
}
pub(crate) fn acknowledge(
    db: &Store,
    row: &VersionRow,
    req: &pw_proto::api::SharedWriteRequest,
) -> AgentResult<()> {
    db.atomic(|| {
        if let Some(k) = &req.item_key {
            db.mark_pushed(key_record_id(row.record_id), k.base_version + 1)?;
        }
        db.mark_pushed(row.record_id, row.version)
    })
}
