use super::*;
use axum::{body::Body, http::HeaderMap};
use http_body_util::BodyExt;
use pw_core::record::{key_record_id, RecordKind, TRASH_RETENTION_DAYS};
use sharing::Access;
use std::collections::HashMap;
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

fn synced(tx: &Transaction, now: Time) -> Result<()> {
    tx.execute("UPDATE account SET last_sync=?", [now])?;
    Ok(())
}

/// 附件占用的字节数。已标记待删、文件还没删掉的也算，它们仍在占磁盘。
fn stored_bytes(tx: &Transaction) -> Result<u64> {
    Ok(tx.query_row("SELECT coalesce(sum(size),0) FROM blobs", [], |r| r.get(0))?)
}

/// 自动清理比客户端的 30 天多等一天，容忍放进回收站那台设备的时钟偏差：
/// 客户端按条目内加密的 `updated_at` 判断满没满 30 天，早清会被当成篡改。
const PURGE_GRACE_DAYS: i64 = 1;

fn active_blob(tx: &Transaction, id: Uuid) -> rusqlite::Result<bool> {
    tx.prepare("SELECT 1 FROM blobs WHERE id=? AND removed=0")?
        .exists([id])
}

pub(super) fn latest(tx: &Transaction, id: Uuid) -> Result<Option<PutVersionRequest>> {
    let data = tx
        .query_row(
            "SELECT payload FROM events WHERE record_id=? ORDER BY seq DESC LIMIT 1",
            [id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    match data {
        None => Ok(None),
        Some(None) => Err(Forbidden.into()),
        Some(Some(p)) => Ok(Some(serde_json::from_str(&p)?)),
    }
}
pub(super) fn group_version(tx: &Transaction, g: Uuid) -> Result<u64> {
    latest(tx, key_record_id(g))?
        .filter(|r| r.kind == RecordKind::GroupKey && r.group_id == g && !r.purged)
        .map(|r| r.version)
        .ok_or(NotFound.into())
}

pub(super) fn insert(
    tx: &Transaction,
    id: Uuid,
    r: &PutVersionRequest,
    writer: Uuid,
    now: Time,
    trashed_at: Option<Time>,
) -> Result<u64> {
    for blob in &r.blob_ids {
        tx.execute("INSERT OR IGNORE INTO refs VALUES(?,?)", params![id, blob])?;
        tx.execute("DELETE FROM shared_uploads WHERE blob_id=?", [blob])?;
    }
    tx.execute(
        "INSERT INTO events(record_id,payload,version,device_id,created,trashed_at) VALUES(?,?,?,?,?,?)",
        params![id, serde_json::to_string(r)?, r.version, writer, now, trashed_at],
    )?;
    let seq = tx.last_insert_rowid() as u64;
    for blob in &r.blob_ids {
        tx.execute(
            "INSERT OR IGNORE INTO event_blobs(blob_id,seq) VALUES(?,?)",
            params![blob, seq],
        )?;
    }
    synced(tx, now)?;
    Ok(seq)
}

// 先取每个编号在 J 的全库末版，再按该版本所属组过滤。下载也必须走相同的版本边界。
const VISIBLE: &str = "e.payload IS NOT NULL AND json_extract(e.payload,'$.group_id')=?1 AND (
    (json_extract(e.payload,'$.kind') IN ('item','item_key','group') AND
        (e.seq>?2 OR (NOT coalesce(json_extract(e.payload,'$.purged'),0) AND
            e.seq=(SELECT max(seq) FROM events p WHERE p.record_id=e.record_id AND p.seq<=?2))))
    OR (e.record_id=?3 AND e.seq>=?2 AND json_extract(e.payload,'$.kind')='group_share'))";

fn member_page_sql() -> String {
    format!(
        "SELECT seq,record_id,payload,device_id,created FROM events e INDEXED BY group_history
             WHERE seq>?4 AND {VISIBLE} ORDER BY seq"
    )
}

fn visible_blob_sql() -> String {
    // 固定从附件编号查候选版本，不能由优化器改成遍历整个组的历史。
    format!(
        "SELECT 1 FROM event_blobs b CROSS JOIN events e ON e.seq=b.seq
             WHERE b.blob_id=?4 AND {VISIBLE}"
    )
}

fn visible_blob(tx: &Transaction, a: Access, id: Uuid) -> Result<bool> {
    Ok(tx.prepare_cached(&visible_blob_sql())?.exists(params![
        a.group.to_string(),
        a.joined,
        a.member,
        id
    ])?)
}

fn check_blobs(tx: &Transaction, access: Option<Access>, r: &PutVersionRequest) -> Result<()> {
    for &id in &r.blob_ids {
        if !active_blob(tx, id)? {
            return Err(NotFound.into());
        }
        let staging = tx
            .query_row(
                "SELECT member_id FROM shared_uploads WHERE blob_id=?",
                [id],
                |r| r.get::<_, Uuid>(0),
            )
            .optional()?;
        match access {
            None if staging.is_some() => return Err(Forbidden.into()),
            Some(a) if staging != Some(a.member) && !visible_blob(tx, a, id)? => {
                return Err(NotFound.into())
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) fn valid_record(r: &PutVersionRequest) -> Result<()> {
    if r.version > i64::MAX as u64
        || r.base_version > i64::MAX as u64
        || r.ciphertext.0.is_empty()
        || (r.kind != RecordKind::Item && (!r.blob_ids.is_empty() || r.purged))
        || (r.trashed && !matches!(r.kind, RecordKind::Item | RecordKind::ItemKey))
        || (r.purged && (!r.trashed || !r.blob_ids.is_empty()))
    {
        return Err(BadRequest.into());
    }
    Ok(())
}

pub(super) async fn write(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<PutVersionResponse>> {
    let modern =
        matches!(actor, Actor::Member(_)) || devices::supports(&devices::features(&headers));
    let r: PutVersionRequest = serde_json::from_value(body.clone()).map_err(|_| BadRequest)?;
    let purging = r.purged;
    let seq = s
        .authorized(actor, move |tx, now, _| {
            use RecordKind::*;
            let g = r.group_id;
            let member = match actor {
                Actor::Member(m) => {
                    let a = sharing::access(tx, m, true)?;
                    if a.group != g || r.kind != Item || r.purged {
                        return Err(Forbidden.into());
                    }
                    Some(a)
                }
                Actor::Owner(_) => None,
            };
            let prev = latest(tx, id)?;
            let original = prev.as_ref().map_or(g, |p| p.group_id);
            let shared = sharing::shared(tx, g)?;
            let moving = original != g;
            if (shared && (!modern || moving))
                || (moving && sharing::shared(tx, original)?)
                || matches!(r.kind, GroupShare | ShareInvite)
            {
                return Err(Forbidden.into());
            }
            if shared {
                sharing::unfrozen(tx, g)?;
            }
            if prev.as_ref().is_some_and(|p| p.purged)
                || (prev.is_none() && sharing::reserved(tx, id)?)
            {
                return Err(Forbidden.into());
            }
            if prev.as_ref().is_some_and(|p| p.kind != r.kind) {
                return Err(if member.is_some() || r.kind == ShareLink {
                    Forbidden
                } else {
                    BadRequest
                }
                .into());
            }
            if r.kind == ShareLink
                && (!modern || id != g || r.version > 2 || latest(tx, key_record_id(g))?.is_some())
            {
                return Err(Forbidden.into());
            }
            if r.kind != ShareLink && latest(tx, g)?.is_some_and(|group| group.kind == ShareLink) {
                return Err(Forbidden.into());
            }
            valid_record(&r)?;
            let fields = body.as_object().ok_or(BadRequest)?;
            if fields.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "kind"
                        | "group_id"
                        | "base_version"
                        | "version"
                        | "ciphertext"
                        | "trashed"
                        | "purged"
                        | "blob_ids"
                        | "gk_version"
                        | "updated_at"
                        | "item_key"
                )
            }) || body
                .get("item_key")
                .and_then(|v| v.as_object())
                .is_some_and(|obj| {
                    obj.keys()
                        .any(|k| !matches!(k.as_str(), "base_version" | "ciphertext"))
                })
            {
                return Err(if member.is_some() {
                    Forbidden
                } else {
                    BadRequest
                }
                .into());
            }
            if modern
                && (!fields.contains_key("gk_version")
                    || r.kind == ItemKey
                    || (r.kind == GroupKey && shared))
            {
                return Err(ShareStateChanged.into());
            }
            if !modern
                && ["gk_version", "item_key", "updated_at"]
                    .iter()
                    .any(|k| fields.contains_key(*k))
            {
                return Err(ShareStateChanged.into());
            }
            if (r.kind == Group && id != g) || (r.kind == GroupKey && id != key_record_id(g)) {
                return Err(BadRequest.into());
            }
            let in_trash = prev.as_ref().is_some_and(|p| p.trashed);
            let key_id = key_record_id(id);
            let key = if r.kind == Item {
                let key = latest(tx, key_id)?;
                if let Some(k) = &key {
                    if k.kind != ItemKey
                        || k.purged
                        || (k.group_id != original
                            && (modern || r.purged || sharing::shared(tx, k.group_id)?))
                    {
                        return Err(Forbidden.into());
                    }
                } else if sharing::reserved(tx, key_id)? {
                    return Err(Forbidden.into());
                }
                key
            } else {
                None
            };
            let current = prev.as_ref().map_or(0, |p| p.version);
            if modern {
                if !sharing::v4(id)
                    || !sharing::v4(g)
                    || r.blob_ids.iter().any(|b| !sharing::v4(*b))
                {
                    return Err(BadRequest.into());
                }
                let req: SharedWriteRequest =
                    serde_json::from_value(body).map_err(|_| BadRequest)?;
                let k = match r.kind {
                    ShareLink => 0,
                    GroupKey => r.version,
                    _ => group_version(tx, g)?,
                };
                sharing::generation(req.gk_version, k)?;
                check_version(current, r.base_version, r.version)?;
                if r.kind == Item && !purging {
                    if req
                        .updated_at
                        .is_none_or(|t| t > now + Duration::minutes(5))
                    {
                        return Err(BadRequest.into());
                    }
                } else if req.updated_at.is_some() {
                    return Err(BadRequest.into());
                }
                let combined = r.kind == Item
                    && !purging
                    && (prev.is_none() || moving || in_trash != r.trashed);
                if combined != req.item_key.is_some() {
                    return Err(ShareStateChanged.into());
                }
                if r.kind == Item {
                    if prev.is_some() != key.is_some() {
                        return Err(ShareStateChanged.into());
                    }
                    if let Some(k) = req.item_key {
                        if k.ciphertext.0.is_empty() || k.base_version >= i64::MAX as u64 {
                            return Err(BadRequest.into());
                        }
                        check_version(
                            key.as_ref().map_or(0, |p| p.version),
                            k.base_version,
                            k.base_version + 1,
                        )?;
                        if !moving && key.is_some_and(|p| p.ciphertext != k.ciphertext) {
                            return Err(Forbidden.into());
                        }
                        let mut paired = sharing::special(ItemKey, g, k.base_version, k.ciphertext);
                        paired.trashed = r.trashed;
                        insert(
                            tx,
                            key_id,
                            &paired,
                            actor.id(),
                            now,
                            r.trashed.then_some(now),
                        )?;
                    }
                }
            } else {
                check_version(current, r.base_version, r.version)?;
            }
            if purging && !in_trash {
                return Err(NotInTrash.into());
            }
            check_blobs(tx, member, &r)?;
            let mut seq = insert(
                tx,
                id,
                &r,
                actor.id(),
                now,
                (r.trashed && !purging).then_some(now),
            )?;
            if purging {
                seq = bury(tx, id)?.unwrap_or(seq);
                bury(tx, key_id)?;
            }
            Ok(seq)
        })
        .await?;
    if purging && s.remove_files().await.is_err() {
        eprintln!("附件文件删除失败，下一轮清理重试");
    }
    Ok(Json(PutVersionResponse { seq }))
}

pub(super) async fn changes(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    headers: HeaderMap,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<ChangesResponse>> {
    let modern = devices::supports(&devices::features(&headers));
    s.authorized(actor, move |tx, now, _| {
        let (page, _) = page(tx, query, None, modern)?;
        synced(tx, now)?;
        Ok(Json(page))
    })
    .await
}

pub(super) async fn shared_changes(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<SharedChangesResponse>> {
    s.authorized(actor, move |tx, now, _| {
        let a = sharing::access(tx, actor.id(), false)?;
        let (page, member_seqs) = page(tx, query, Some(a), true)?;
        tx.execute(
            "UPDATE members SET last_sync_at=? WHERE member_id=?",
            params![now, a.member],
        )?;
        Ok(Json(SharedChangesResponse {
            joined_seq: a.joined,
            gk_version: a.k,
            rotating: a.rotating,
            member_seqs,
            page,
        }))
    })
    .await
}

fn page(
    tx: &Transaction,
    query: ChangesQuery,
    access: Option<Access>,
    modern: bool,
) -> Result<(ChangesResponse, Vec<u64>)> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_CHANGES_LIMIT)
        .min(MAX_CHANGES_LIMIT);
    if limit == 0 || query.since > i64::MAX as u64 {
        return Err(BadRequest.into());
    }
    let mut stmt = tx.prepare(&match access {
        Some(_) => member_page_sql(),
        None => {
            "SELECT seq,record_id,payload,device_id,created FROM events WHERE seq>? ORDER BY seq"
                .into()
        }
    })?;
    let mut rows = if let Some(a) = access {
        stmt.query(params![
            a.group.to_string(),
            a.joined,
            a.member,
            query.since
        ])?
    } else {
        stmt.query([query.since])?
    };
    let mut page = ChangesResponse {
        changes: vec![],
        purged: vec![],
        next_seq: query.since,
        more: false,
    };
    let mut member_seqs = vec![];
    let mut bytes = 0;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let seq = row.get(0)?;
        let record_id: Uuid = row.get(1)?;
        let data = row.get::<_, Option<String>>(2)?;
        let req: Option<PutVersionRequest> =
            data.as_deref().map(serde_json::from_str).transpose()?;
        if !modern
            && req.as_ref().is_some_and(|r| {
                matches!(
                    r.kind,
                    RecordKind::ShareLink | RecordKind::ShareInvite | RecordKind::GroupShare
                )
            })
        {
            page.next_seq = seq;
            continue;
        }
        let pairs = page.changes.last().is_some_and(|c| {
            c.purged && c.kind == RecordKind::Item && key_record_id(c.record_id) == record_id
        });
        if (count >= limit || bytes >= 16 * 1024 * 1024) && !pairs {
            page.more = true;
            break;
        }
        count += 1;
        if let Some(req) = req {
            bytes += data.as_ref().map_or(0, String::len);
            if req.purged {
                page.purged.push(record_id);
            }
            let device_id: Uuid = row.get(3)?;
            if access.is_some()
                && tx
                    .prepare_cached("SELECT 1 FROM members WHERE member_id=?")?
                    .exists([device_id])?
            {
                member_seqs.push(seq);
            }
            page.changes.push(Change {
                seq,
                record_id,
                kind: req.kind,
                group_id: req.group_id,
                version: req.version,
                ciphertext: req.ciphertext,
                trashed: req.trashed,
                device_id,
                created_at: row.get(4)?,
                blob_ids: req.blob_ids,
                purged: req.purged,
            });
        } else {
            page.purged.push(record_id);
        }
        page.next_seq = seq;
    }
    Ok((page, member_seqs))
}

/// 把记录变成墓碑：删掉它的全部旧版本和只被它引用的附件，最新一版改成墓碑（`purged`、不引用附件、
/// 不再计回收站时间）后以新序号重新写入，让各设备在拉取时收到。返回新序号，记录不存在时返回 `None`。
fn bury(tx: &Transaction, id: Uuid) -> Result<Option<u64>> {
    let Some((payload, version, device, created)) = tx
        .query_row(
            "SELECT payload,version,device_id,created FROM events
             WHERE record_id=? AND payload IS NOT NULL ORDER BY version DESC LIMIT 1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, Option<Uuid>>(2)?,
                    r.get::<_, Time>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut tomb: PutVersionRequest = serde_json::from_str(&payload)?;
    tomb.purged = true;
    tomb.blob_ids.clear();
    tx.execute(
        "UPDATE blobs SET removed=1 WHERE id IN (SELECT blob_id FROM refs WHERE record_id=?1)
        AND NOT EXISTS (SELECT 1 FROM refs WHERE blob_id=blobs.id AND record_id<>?1)",
        [id],
    )?;
    tx.execute("DELETE FROM refs WHERE record_id=?", [id])?;
    tx.execute("DELETE FROM events WHERE record_id=?", [id])?;
    tx.execute(
        "INSERT INTO events(record_id,payload,version,device_id,created) VALUES(?,?,?,?,?)",
        params![id, serde_json::to_string(&tomb)?, version, device, created],
    )?;
    Ok(Some(tx.last_insert_rowid() as u64))
}

impl Server {
    // 事务提交后再删文件。删不掉的保留 removed 标记，下一轮重试，不影响其他文件。
    async fn remove_files(&self) -> Result<()> {
        let dir = self.blobs.clone();
        self.run(move |tx, _, _| {
            let ids = tx
                .prepare("SELECT id FROM blobs WHERE removed=1")?
                .query_map([], |r| r.get::<_, Uuid>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut failed = false;
            for id in ids {
                match fs::remove_file(dir.join(id.to_string())) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => {
                        failed = true;
                        continue;
                    }
                }
                tx.execute("DELETE FROM shared_uploads WHERE blob_id=?", [id])?;
                tx.execute("DELETE FROM blobs WHERE id=?", [id])?;
            }
            Ok(failed)
        })
        .await
        .and_then(|failed| if failed { Err(Internal.into()) } else { Ok(()) })
    }

    pub async fn cleanup(&self) -> Result<()> {
        self.run(|tx, now, _| {
            sharing::expire(tx, now)?;
            tx.execute(
                "DELETE FROM rotation_records WHERE (rotation_id,batch_id) IN
                (SELECT rotation_id,batch_id FROM rotation_records GROUP BY rotation_id,batch_id HAVING max(created_at)<=?)",
                [now - Duration::days(1)],
            )?;
            // 条目钥匙跟着条目一起变墓碑（先条目、后钥匙），分组从不进回收站。
            let mut stmt = tx.prepare(
                "SELECT record_id,payload FROM events e WHERE trashed_at<=?
                AND version=(SELECT max(version) FROM events WHERE record_id=e.record_id)",
            )?;
            let due = stmt
                .query_map([now - Duration::days(TRASH_RETENTION_DAYS + PURGE_GRACE_DAYS)], |r| {
                    Ok((r.get::<_, Uuid>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, payload) in due {
                let req: PutVersionRequest = serde_json::from_str(&payload)?;
                if req.kind != RecordKind::Item || req.purged || sharing::rotating(tx, req.group_id)? {
                    continue;
                }
                let key = key_record_id(id);
                // 旧端可能只完成了移动的一半，不能顺带删除别组的记录。
                if latest(tx, key)?.is_some_and(|k| k.kind != RecordKind::ItemKey || k.group_id != req.group_id) {
                    continue;
                }
                bury(tx, id)?;
                bury(tx, key)?;
            }
            tx.execute(
                "UPDATE blobs SET removed=1 WHERE uploaded<=?
                 AND NOT EXISTS (SELECT 1 FROM refs WHERE blob_id=blobs.id)",
                [now - Duration::seconds(ORPHAN_BLOB_TTL_SECS)],
            )?;
            tx.execute("DELETE FROM enrollments WHERE expires<=?", [now])?;
            tx.execute("DELETE FROM setup WHERE expires<=?", [now])?;
            tx.execute("DELETE FROM requests WHERE expires<=?", [now])?;
            Ok(())
        })
        .await?;
        self.remove_files().await
    }
}

// HTTP 超时、断流和数据库回滚时由 Drop 释放；没有 Content-Length 时预留可用额度内的单文件上限。
pub(super) type Reservations = Arc<Mutex<HashMap<Uuid, u64>>>;
struct Reservation {
    all: Reservations,
    writer: Uuid,
    size: u64,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut map = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bytes) = map.get_mut(&self.writer) {
            *bytes -= self.size;
            if *bytes == 0 {
                map.remove(&self.writer);
            }
        }
    }
}
fn reserve(
    tx: &Transaction,
    actor: Actor,
    all: Reservations,
    quota: u64,
    declared: Option<u64>,
) -> Result<Reservation> {
    let mut remaining = quota.saturating_sub(stored_bytes(tx)?);
    let mut map = all.lock().unwrap_or_else(PoisonError::into_inner);
    remaining = remaining.saturating_sub(map.values().sum());
    if let Actor::Member(m) = actor {
        sharing::access(tx, m, true)?;
        let staged: u64 = tx.query_row("SELECT coalesce(sum(size),0) FROM shared_uploads JOIN blobs ON id=blob_id WHERE member_id=?", [m], |r| {
            r.get(0)
        })?;
        remaining = remaining.min(
            MEMBER_STAGING_QUOTA
                .saturating_sub(staged)
                .saturating_sub(*map.get(&m).unwrap_or(&0)),
        );
    }
    if declared.unwrap_or(1) > remaining {
        return Err(InsufficientStorage.into());
    }
    let size = declared.unwrap_or(remaining.min(MAX_BLOB_UPLOAD));
    *map.entry(actor.id()).or_default() += size;
    drop(map);
    Ok(Reservation {
        all,
        writer: actor.id(),
        size,
    })
}

pub(super) async fn upload(
    Extension(actor): Extension<Actor>,
    State(s): State<Server>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    mut body: Body,
) -> Result<Json<Ack>> {
    if matches!(actor, Actor::Member(_)) && !sharing::v4(id) {
        return Err(BadRequest.into());
    }
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|h| h != "application/octet-stream")
    {
        return Err(BadRequest.into());
    }
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|h| h.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_BLOB_UPLOAD) {
        return Err(PayloadTooLarge.into());
    }
    let quota = s.config.blob_quota;
    let all = s.reservations.clone();
    let reservation = s
        .authorized(actor, move |tx, _, _| {
            reserve(tx, actor, all, quota, declared)
        })
        .await?;
    let (file, temp) = NamedTempFile::new_in(&s.blobs)?.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut size = 0;
    let idle = s.config.body_idle_timeout;
    while let Some(frame) = tokio::time::timeout(idle, body.frame())
        .await
        .map_err(|_| RequestTimeout)?
    {
        if let Ok(data) = frame.map_err(|_| BadRequest)?.into_data() {
            size += data.len() as u64;
            if size > MAX_BLOB_UPLOAD {
                return Err(PayloadTooLarge.into());
            }
            if size > reservation.size {
                return Err(InsufficientStorage.into());
            }
            file.write_all(&data).await?;
        }
    }
    if size == 0 {
        return Err(BadRequest.into());
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let path = s.blobs.join(id.to_string());
    // 提交和公布文件在同一阻塞任务内完成，避免超时取消或其他请求读到尚未改名的附件。
    s.with_database(move |db, clock| {
        let _hold = reservation;
        let tx = db
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = clock.now();
        sharing::expire(&tx, now)?;
        actor.check(&tx)?;
        if let Actor::Member(m) = actor {
            sharing::access(&tx, m, true)?;
        }
        if tx.prepare("SELECT 1 FROM blobs WHERE id=?")?.exists([id])? {
            return Err(BlobExists.into());
        }
        // 并发上传都过了粗查时，这里在写锁内再查一次，保证总量不超。
        if stored_bytes(&tx)?
            .checked_add(size)
            .is_none_or(|total| total > quota)
        {
            return Err(InsufficientStorage.into());
        }
        tx.execute(
            "INSERT INTO blobs(id,uploaded,size) VALUES(?,?,?)",
            params![id, now, size],
        )?;
        if let Actor::Member(m) = actor {
            tx.execute(
                "INSERT INTO shared_uploads(blob_id,member_id) VALUES(?,?)",
                params![id, m],
            )?;
        }
        tx.commit()?;
        if let Err(e) = temp.persist_noclobber(&path) {
            // TempPath 随错误释放，绝不删除引起重名的已有文件。
            let undo = db
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            undo.execute("DELETE FROM shared_uploads WHERE blob_id=?", [id])?;
            undo.execute("DELETE FROM blobs WHERE id=?", [id])?;
            undo.commit()?;
            return Err(match e.error.kind() {
                std::io::ErrorKind::AlreadyExists => BlobExists,
                _ => Internal,
            }
            .into());
        }
        Ok(Json(Ack::OK))
    })
    .await
}

pub(super) async fn download(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Result<Response> {
    if matches!(actor, Actor::Member(_)) && !sharing::v4(id) {
        return Err(BadRequest.into());
    }
    let path = s.blobs.join(id.to_string());
    let file = s
        .authorized(actor, move |tx, _, _| {
            if !active_blob(tx, id)? {
                return Err(NotFound.into());
            }
            if let Actor::Member(m) = actor {
                if !visible_blob(tx, sharing::access(tx, m, false)?, id)? {
                    return Err(NotFound.into());
                }
            }
            Ok(fs::File::open(path)?)
        })
        .await?;
    let stream = ReaderStream::new(tokio::fs::File::from_std(file));
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream")],
        Body::from_stream(stream),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::{clock::ManualClock, rng::DeterministicRng};

    #[test]
    fn member_queries_use_indexes_after_upgrading_large_history() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("vault.db")).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "DROP INDEX IF EXISTS group_history;
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<5000)
            INSERT INTO events(record_id,payload,version,created)
            SELECT zeroblob(16),json_object('group_id','other','kind','item'),i,'fake' FROM n;",
        )
        .unwrap();
        let group = Uuid::from_u128(1);
        let blob = Uuid::from_u128(2);
        let payload =
            serde_json::json!({"group_id":group,"kind":"item","blob_ids":[blob]}).to_string();
        db.execute(
            "INSERT INTO events(record_id,payload,version,created) VALUES(?,?,1,'fake')",
            params![group, payload],
        )
        .unwrap();
        let seq = db.last_insert_rowid();
        let _server = Server::open(
            dir.path(),
            Arc::new(ManualClock::from_unix(2_000_000_000)),
            DeterministicRng::from_seed_u64(7),
        )
        .unwrap();
        let plan = |sql: String| {
            db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params![group.to_string(), seq, group, seq], |row| {
                    row.get::<_, String>(3)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n")
        };
        let page = plan(member_page_sql());
        assert!(
            page.contains("SEARCH e USING INDEX group_history")
                && page.contains("seq>?")
                && page.contains("record_history"),
            "{page}"
        );
        let download = plan(visible_blob_sql());
        assert!(
            download.contains("SEARCH b USING PRIMARY KEY")
                && download.contains("SEARCH e USING INTEGER PRIMARY KEY"),
            "{download}"
        );
        let mut visible = db.prepare(&visible_blob_sql()).unwrap();
        assert!(visible
            .exists(params![group.to_string(), seq, group, blob])
            .unwrap());
        db.execute("DELETE FROM events WHERE seq=?", [seq]).unwrap();
        assert!(!db
            .prepare("SELECT 1 FROM event_blobs WHERE blob_id=?")
            .unwrap()
            .exists([blob])
            .unwrap());
    }
}
