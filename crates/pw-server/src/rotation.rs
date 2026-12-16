use super::*;
use pw_core::record::key_record_id;
use std::collections::BTreeSet;
use ShareKind::*;

pub(super) fn routes() -> Router<Server> {
    Router::new().nest(
        "/v1/shares/{group}/rotations/{task}/batches/{batch}",
        Router::new()
            .route("/", delete(discard))
            .route("/records/{id}", put(stage))
            .route("/commit", post(commit)),
    )
}

pub(super) fn reset(tx: &Transaction, g: Uuid, next: Option<Uuid>) -> Result<()> {
    tx.execute("DELETE FROM rotation_records WHERE rotation_id=(SELECT rotation_id FROM share_groups WHERE group_id=?)", [g])?;
    tx.execute("DELETE FROM discarded_batches WHERE rotation_id=(SELECT rotation_id FROM share_groups WHERE group_id=?)", [g])?;
    tx.execute(
        "UPDATE share_groups SET rotation_id=? WHERE group_id=?",
        params![next, g],
    )?;
    Ok(())
}

fn current_task(tx: &Transaction, g: Uuid, t: Uuid, b: Uuid) -> Result<u64> {
    if !sharing::v4(b) {
        return Err(BadRequest.into());
    }
    tx.query_row(
        "SELECT gk_version FROM share_groups WHERE group_id=? AND rotation_id=?",
        params![g, t],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(RotationConflict.into())
}

fn active_batch(tx: &Transaction, g: Uuid, t: Uuid, b: Uuid) -> Result<u64> {
    let k = current_task(tx, g, t, b)?;
    if tx
        .prepare("SELECT 1 FROM discarded_batches WHERE rotation_id=? AND batch_id=?")?
        .exists(params![t, b])?
    {
        return Err(RotationConflict.into());
    }
    Ok(k)
}

// 同组每条存活条目（含回收站）必须恰有一把同状态的钥匙，不能把旧端半次移动带进冻结点。
pub(super) fn check_pairs(tx: &Transaction, g: Uuid) -> Result<Vec<Uuid>> {
    let mut stmt = tx.prepare(
        "SELECT record_id,json_extract(payload,'$.kind'),coalesce(json_extract(payload,'$.trashed'),0)
        FROM events e WHERE json_extract(payload,'$.group_id')=? AND json_extract(payload,'$.kind') IN ('item','item_key')
        AND NOT coalesce(json_extract(payload,'$.purged'),0)
        AND seq=(SELECT max(seq) FROM events p WHERE p.record_id=e.record_id) ORDER BY record_id",
    )?;
    let mut rows = stmt.query([g.to_string()])?;
    let mut items = vec![];
    let mut keys = BTreeSet::new();
    while let Some(r) = rows.next()? {
        let pair = (r.get::<_, Uuid>(0)?, r.get::<_, bool>(2)?);
        if r.get::<_, String>(1)? == "item" {
            items.push(pair);
        } else {
            keys.insert(pair);
        }
    }
    if items.len() != keys.len()
        || items
            .iter()
            .any(|&(id, trash)| !keys.contains(&(key_record_id(id), trash)))
    {
        return Err(RotationConflict.into());
    }
    Ok(items.into_iter().map(|(id, _)| id).collect())
}

fn order(tx: &Transaction, g: Uuid) -> Result<Vec<Uuid>> {
    let mut ids = vec![];
    let mut active = vec![];
    let mut stmt = tx.prepare("SELECT member_id,state FROM memberships JOIN members USING(member_id) WHERE group_id=? ORDER BY member_id")?;
    let mut rows = stmt.query([g])?;
    while let Some(row) = rows.next()? {
        let m = row.get(0)?;
        let last = records::latest(tx, m)?.ok_or(RotationConflict)?;
        let revoked = sharing::revoked(&last)?;
        if row.get::<_, String>(1)? == "active" {
            if revoked {
                return Err(RotationConflict.into());
            }
            active.push(m);
        } else if !revoked {
            ids.push(m);
        }
    }
    ids.push(key_record_id(g));
    ids.extend(active);
    ids.push(g);
    for item in check_pairs(tx, g)? {
        ids.extend([key_record_id(item), item]);
    }
    Ok(ids)
}

fn validate(tx: &Transaction, g: Uuid, k: u64, id: Uuid, r: &PutVersionRequest) -> Result<()> {
    let prev = records::latest(tx, id)?.ok_or(RotationConflict)?;
    if r.group_id != g
        || prev.group_id != g
        || prev.kind != r.kind
        || prev.purged
        || r.purged
        || prev.trashed != r.trashed
        || prev.blob_ids != r.blob_ids
        || prev.version != r.base_version
        || r.version != prev.version + 1
    {
        return Err(RotationConflict.into());
    }
    match r.kind {
        GroupKey if id == key_record_id(g) && r.base_version == k => (),
        Group if id == g => (),
        Item | ItemKey => {
            for blob in &r.blob_ids {
                if !tx
                    .prepare("SELECT 1 FROM blobs WHERE id=? AND removed=0")?
                    .exists([blob])?
                {
                    return Err(RotationConflict.into());
                }
            }
        }
        GroupShare => {
            let (active, permission, v) = tx
                .query_row(
                    "SELECT state='active',role,share_version FROM memberships JOIN members USING(member_id)
                WHERE member_id=? AND group_id=?",
                    params![id, g],
                    |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?, row.get::<_, u64>(2)?)),
                )
                .optional()?
                .ok_or(RotationConflict)?;
            if v != r.base_version || sharing::revoked(&prev)? {
                return Err(RotationConflict.into());
            }
            sharing::validate_envelope(
                tx,
                id,
                r,
                if active { k + 1 } else { k },
                if active { &permission } else { "revoked" },
            )
            .map_err(|_| RotationConflict)?;
        }
        _ => return Err(RotationConflict.into()),
    }
    Ok(())
}

async fn stage(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, t, b, id)): Path<(Uuid, Uuid, Uuid, Uuid)>,
    Json(r): Json<PutVersionRequest>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        let k = active_batch(tx, g, t, b)?;
        records::valid_record(&r)?;
        validate(tx, g, k, id, &r)?;
        let changed = tx.execute(
            "INSERT INTO rotation_records(rotation_id,batch_id,record_id,payload,created_at) VALUES(?,?,?,?,?)
            ON CONFLICT(rotation_id,batch_id,record_id) DO UPDATE SET created_at=excluded.created_at WHERE payload=excluded.payload",
            params![t, b, id, serde_json::to_string(&r)?, now],
        )?;
        if changed != 1 {
            return Err(RotationConflict.into());
        }
        Ok(Json(Ack::OK))
    })
    .await
}
async fn discard(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, t, b)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, _, _| {
        current_task(tx, g, t, b)?;
        tx.execute(
            "DELETE FROM rotation_records WHERE rotation_id=? AND batch_id=?",
            params![t, b],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO discarded_batches VALUES(?,?)",
            params![t, b],
        )?;
        Ok(Json(Ack::OK))
    })
    .await
}

async fn commit(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, t, b)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        let k = active_batch(tx, g, t, b)?;
        let expected = order(tx, g)?;
        let count: usize = tx.query_row("SELECT count(*) FROM rotation_records WHERE rotation_id=? AND batch_id=?", params![t, b], |r| r.get(0))?;
        if count != expected.len() {
            return Err(RotationConflict.into());
        }
        // 按冻结点顺序逐条校验和写入，避免把一整组密文装入内存。任一条失败，事务整体回滚。
        for id in expected {
            let data: String = tx
                .query_row("SELECT payload FROM rotation_records WHERE rotation_id=? AND batch_id=? AND record_id=?", params![t, b, id], |r| r.get(0))
                .optional()?
                .ok_or(RotationConflict)?;
            let r: PutVersionRequest = serde_json::from_str(&data)?;
            records::valid_record(&r)?;
            validate(tx, g, k, id, &r)?;
            let trash = if r.trashed {
                tx.query_row("SELECT trashed_at FROM events WHERE record_id=? AND version=?", params![id, r.base_version], |r| r.get(0))?
            } else {
                None
            };
            records::insert(tx, id, &r, actor.id(), now, trash)?;
            if r.kind == GroupShare {
                tx.execute("UPDATE memberships SET share_version=? WHERE member_id=?", params![r.version, id])?;
            }
        }
        reset(tx, g, None)?;
        tx.execute("UPDATE share_groups SET gk_version=? WHERE group_id=?", params![k + 1, g])?;
        tx.execute("UPDATE invites SET state='open' WHERE group_id=? AND state='preparing'", [g])?;
        Ok(Json(Ack::OK))
    })
    .await
}
