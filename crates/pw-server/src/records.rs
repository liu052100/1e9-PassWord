use super::*;
use axum::{body::Body, http::HeaderMap};
use http_body_util::BodyExt;
use pw_core::record::{key_record_id, RecordKind, TRASH_RETENTION_DAYS};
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

pub(super) async fn write(
    State(s): State<Server>,
    Extension(device): Extension<Uuid>,
    Path(id): Path<Uuid>,
    Json(req): Json<PutVersionRequest>,
) -> Result<Json<PutVersionResponse>> {
    let purging = req.purged;
    let seq = s
        .run(move |tx, now, _| {
            let latest = tx
            .query_row(
                "SELECT version,payload FROM events WHERE record_id=? ORDER BY seq DESC LIMIT 1",
                [id],
                |r| Ok((r.get::<_, Option<u64>>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
            let (current, in_trash) = match latest {
                Some((Some(version), Some(payload))) => {
                    let prev: PutVersionRequest = serde_json::from_str(&payload)?;
                    // 墓碑之后不再接受任何写入。
                    if prev.purged {
                        return Err(Forbidden.into());
                    }
                    if prev.kind != req.kind {
                        return Err(BadRequest.into());
                    }
                    (version, prev.trashed)
                }
                // 旧版本服务端留下的删除事件。
                Some(_) => return Err(Forbidden.into()),
                None => (0, false),
            };
            check_version(current, req.base_version, req.version)?;
            if req.ciphertext.0.is_empty()
                || (matches!(req.kind, RecordKind::Group | RecordKind::GroupKey) && req.trashed)
            {
                return Err(BadRequest.into());
            }
            if req.purged {
                if req.kind != RecordKind::Item || !req.trashed || !req.blob_ids.is_empty() {
                    return Err(BadRequest.into());
                }
                if !in_trash {
                    return Err(NotInTrash.into());
                }
            }
            for blob in &req.blob_ids {
                if !active_blob(tx, *blob)? {
                    return Err(NotFound.into());
                }
                tx.execute("INSERT OR IGNORE INTO refs VALUES(?,?)", params![id, blob])?;
            }
            tx.execute(
                "INSERT INTO events(record_id,payload,version,device_id,created,trashed_at)
             VALUES(?,?,?,?,?,?)",
                params![
                    id,
                    serde_json::to_string(&req)?,
                    req.version,
                    device,
                    now,
                    (req.trashed && !req.purged).then_some(now)
                ],
            )?;
            let mut seq = tx.last_insert_rowid() as u64;
            if req.purged {
                seq = bury(tx, id)?.unwrap_or(seq);
                bury(tx, key_record_id(id))?;
            }
            synced(tx, now)?;
            Ok(seq)
        })
        .await?;
    // 墓碑已经提交；删文件失败只推迟到下一轮清理。
    if purging && s.remove_files().await.is_err() {
        eprintln!("附件文件删除失败，下一轮清理重试");
    }
    Ok(Json(PutVersionResponse { seq }))
}

pub(super) async fn changes(
    State(s): State<Server>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<ChangesResponse>> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_CHANGES_LIMIT)
        .min(MAX_CHANGES_LIMIT);
    if limit == 0 || query.since > i64::MAX as u64 {
        return Err(BadRequest.into());
    }
    s.run(move |tx, now, _| {
        let mut stmt = tx.prepare(
            "SELECT seq,record_id,payload,device_id,created FROM events
             WHERE seq>? ORDER BY seq LIMIT ?",
        )?;
        // 多取两条：一条判断还有没有，一条给跟在页尾条目墓碑后面的钥匙墓碑。
        let mut rows = stmt.query(params![query.since, limit + 2])?;
        let mut page = ChangesResponse {
            changes: vec![],
            purged: vec![],
            next_seq: query.since,
            more: false,
        };
        let mut bytes = 0;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let seq = row.get(0)?;
            let record_id: Uuid = row.get(1)?;
            // 条目墓碑后面紧跟它的钥匙墓碑（bury 的顺序），两者必须同页：客户端要用钥匙验证条目墓碑。
            let pairs = page.changes.last().is_some_and(|c| {
                c.purged
                    && c.kind == RecordKind::Item
                    && c.seq == page.next_seq
                    && key_record_id(c.record_id) == record_id
            });
            // 也限制整页内存，避免大量大记录挤满服务端。
            if (count >= limit as usize || bytes >= 16 * 1024 * 1024) && !pairs {
                page.more = true;
                break;
            }
            count += 1;
            match row.get::<_, Option<String>>(2)? {
                // 旧版本服务端留下的删除事件：没有墓碑，客户端不会据此删除数据。
                None => page.purged.push(record_id),
                Some(data) => {
                    bytes += data.len();
                    let req: PutVersionRequest = serde_json::from_str(&data)?;
                    if req.purged {
                        page.purged.push(record_id);
                    }
                    page.changes.push(Change {
                        seq,
                        record_id,
                        kind: req.kind,
                        group_id: req.group_id,
                        version: req.version,
                        ciphertext: req.ciphertext,
                        trashed: req.trashed,
                        device_id: row.get(3)?,
                        created_at: row.get(4)?,
                        blob_ids: req.blob_ids,
                        purged: req.purged,
                    });
                }
            }
            page.next_seq = seq;
        }
        synced(tx, now)?;
        Ok(Json(page))
    })
    .await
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
                tx.execute("DELETE FROM blobs WHERE id=?", [id])?;
            }
            Ok(failed)
        })
        .await
        .and_then(|failed| if failed { Err(Internal.into()) } else { Ok(()) })
    }

    pub async fn cleanup(&self) -> Result<()> {
        self.run(|tx, now, _| {
            // 条目钥匙跟着条目一起变墓碑（先条目、后钥匙），分组从不进回收站。
            let mut stmt = tx.prepare(
                "SELECT record_id,payload FROM events e WHERE trashed_at<=?
                AND version=(SELECT max(version) FROM events WHERE record_id=e.record_id)",
            )?;
            let due = stmt
                .query_map(
                    [now - Duration::days(TRASH_RETENTION_DAYS + PURGE_GRACE_DAYS)],
                    |r| Ok((r.get::<_, Uuid>(0)?, r.get::<_, String>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, payload) in due {
                let req: PutVersionRequest = serde_json::from_str(&payload)?;
                if req.kind == RecordKind::Item && !req.purged {
                    bury(tx, id)?;
                    bury(tx, key_record_id(id))?;
                }
            }
            tx.execute(
                "UPDATE blobs SET removed=1 WHERE uploaded<?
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

pub(super) async fn upload(
    State(s): State<Server>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    mut body: Body,
) -> Result<Json<Ack>> {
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
    // 先按已用量粗查一次，免得收完 100 MB 才发现放不下；最终以写库时的检查为准。
    let used = s.run(|tx, _, _| stored_bytes(tx)).await?;
    let fits = |size: u64| used.checked_add(size).is_some_and(|total| total <= quota);
    if !fits(declared.unwrap_or(1)) {
        return Err(InsufficientStorage.into());
    }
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
            if !fits(size) {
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
    s.run(move |tx, now, _| {
        if tx.prepare("SELECT 1 FROM blobs WHERE id=?")?.exists([id])? {
            return Err(BlobExists.into());
        }
        // 并发上传都过了粗查时，这里在写锁内再查一次，保证总量不超。
        if stored_bytes(tx)?
            .checked_add(size)
            .is_none_or(|total| total > quota)
        {
            return Err(InsufficientStorage.into());
        }
        tx.execute(
            "INSERT INTO blobs(id,uploaded,size) VALUES(?,?,?)",
            params![id, now, size],
        )?;
        temp.persist_noclobber(&path)
            .map_err(|e| match e.error.kind() {
                std::io::ErrorKind::AlreadyExists => BlobExists,
                _ => Internal,
            })?;
        Ok(Json(Ack::OK))
    })
    .await
}

pub(super) async fn download(State(s): State<Server>, Path(id): Path<Uuid>) -> Result<Response> {
    let path = s.blobs.join(id.to_string());
    let file = s
        .run(move |tx, _, _| {
            if !active_blob(tx, id)? {
                return Err(NotFound.into());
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
