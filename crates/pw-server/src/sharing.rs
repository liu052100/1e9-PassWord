use super::*;
use ctutils::CtEq;
use ed25519_dalek::{Signature, VerifyingKey};
use pw_core::encoding::{base64url_array, decode_b64, Base64Url};
use sha2::{Digest, Sha256};
use ShareKind::*;

pub(super) fn owner_routes() -> Router<Server> {
    Router::new()
        .route("/v1/shares", get(list))
        .route("/v1/shares/invites", post(create))
        .route("/v1/shares/invites/{inv}", delete(withdraw))
        .route("/v1/shares/invites/{inv}/reveal", put(reveal))
        .route(
            "/v1/shares/{group}/members/{member}/wrong-code",
            post(wrong_code),
        )
        .route("/v1/shares/{group}/members/{member}/approve", post(approve))
        .route("/v1/shares/{group}/members/{member}/reject", post(reject))
        .route("/v1/shares/{group}/members/{member}/role", put(change_role))
        .route("/v1/shares/{group}/members/{member}", delete(remove))
}

pub(super) fn role(r: ShareRole) -> &'static str {
    match r {
        ShareRole::Read => "read",
        ShareRole::Edit => "edit",
    }
}
fn read_role(r: &rusqlite::Row, i: usize) -> rusqlite::Result<ShareRole> {
    Ok(if r.get::<_, String>(i)? == "read" {
        ShareRole::Read
    } else {
        ShareRole::Edit
    })
}

pub(super) fn reserved(tx: &Transaction, id: Uuid) -> Result<bool> {
    Ok(tx
        .prepare(
            "SELECT 1 FROM events WHERE record_id=?1 UNION ALL SELECT 1 FROM devices WHERE id=?1
        UNION ALL SELECT 1 FROM retired_devices WHERE id=?1 UNION ALL SELECT 1 FROM members WHERE member_id=?1
        UNION ALL SELECT 1 FROM share_groups WHERE group_id=?1",
        )?
        .exists([id])?)
}

pub(super) fn shared(tx: &Transaction, g: Uuid) -> Result<bool> {
    Ok(tx
        .prepare(
            "SELECT 1 FROM share_groups WHERE group_id=?1 AND (rotation_id IS NOT NULL
        OR EXISTS(SELECT 1 FROM invites WHERE group_id=?1 AND state IN ('preparing','open','pending'))
        OR EXISTS(SELECT 1 FROM memberships JOIN members USING(member_id) WHERE group_id=?1 AND state='active'))",
        )?
        .exists([g])?)
}

pub(super) fn rotating(tx: &Transaction, g: Uuid) -> Result<bool> {
    Ok(tx
        .prepare("SELECT 1 FROM share_groups WHERE group_id=? AND rotation_id IS NOT NULL")?
        .exists([g])?)
}
pub(super) fn unfrozen(tx: &Transaction, g: Uuid) -> Result<()> {
    if rotating(tx, g)? {
        return Err(GroupRotating.into());
    }
    Ok(())
}
pub(super) fn generation(k: u64, current: u64) -> Result<()> {
    if k > i64::MAX as u64 {
        return Err(BadRequest.into());
    }
    if k != current {
        let mut err = Failure::from(GkStale);
        err.0.current_gk_version = Some(current);
        return Err(err);
    }
    Ok(())
}

pub(super) fn expire(tx: &Transaction, now: Time) -> Result<()> {
    let preparing = tx
        .prepare("SELECT group_id FROM invites WHERE state='preparing' AND expires_at<=?")?
        .query_map([now], |r| r.get::<_, Uuid>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for g in preparing {
        rotation::reset(tx, g, None)?;
    }
    tx.execute(
        "UPDATE members SET state='expired' WHERE member_id IN
        (SELECT member_id FROM invites WHERE state='pending' AND expires_at<=?)",
        [now],
    )?;
    // 过期决定以截止时间为准，不能因服务器离线延长查询期。
    let due = tx
        .prepare("SELECT inv,expires_at FROM invites WHERE state='pending' AND expires_at<=?")?
        .query_map([now], |r| Ok((r.get::<_, Uuid>(0)?, r.get::<_, Time>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (inv, deadline) in due {
        tx.execute(
            "UPDATE invites SET status_until=? WHERE inv=?",
            params![deadline + Duration::days(1), inv],
        )?;
    }
    tx.execute("UPDATE invites SET state='expired' WHERE expires_at<=? AND state IN ('preparing','open','pending')", [now])?;
    tx.execute(
        "UPDATE invites SET auth_hash=NULL WHERE expires_at<=? AND auth_hash IS NOT NULL",
        [now],
    )?;
    tx.execute(
        "UPDATE members SET token_hash=NULL WHERE token_hash IS NOT NULL AND member_id IN
        (SELECT member_id FROM invites WHERE status_until<=?)",
        [now],
    )?;
    Ok(())
}

pub(super) fn special(
    kind: ShareKind,
    g: Uuid,
    base: u64,
    ciphertext: Base64Url,
) -> PutVersionRequest {
    PutVersionRequest {
        kind,
        group_id: g,
        base_version: base,
        version: base + 1,
        ciphertext,
        trashed: false,
        purged: false,
        blob_ids: vec![],
    }
}

async fn create(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    headers: axum::http::HeaderMap,
    Json(req): Json<CreateInviteRequest>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, rng| {
        let c = req.card;
        let g = c.group_id;
        // 读取请求体期间同一设备可能又发起请求，建邀请以本次声明为准。
        tx.execute("UPDATE devices SET features=? WHERE id=?", params![devices::features(&headers),actor.id()])?;
        let devices = devices::summaries(tx, Some(actor.id()), true)?;
        if !devices.is_empty() {
            let mut e = Failure::from(DevicesOutdated);
            e.0.devices = devices;
            return Err(e);
        }
        if !devices::signed(tx)? || devices::account_info(tx)?.account_id != c.account_id {
            return Err(Forbidden.into());
        }
        unfrozen(tx, g)?;
        if !v4(c.inv) || !v4(g) || c.owner_card.0.is_empty() || req.share_invite.0.is_empty() || c.expires_at.timestamp_subsec_nanos() != 0 || c.expires_at <= now || c.expires_at > now + Duration::days(1) {
            return Err(BadRequest.into());
        }
        if reserved(tx, c.inv)? {
            return Err(MemberState.into());
        }
        if tx.query_row("SELECT count(*) FROM invites WHERE state IN ('preparing','open','pending')", [], |r| r.get::<_, u32>(0))? >= 20 {
            return Err(RateLimited.into());
        }
        let k = records::group_version(tx, g)?;
        if !records::latest(tx, g)?.is_some_and(|r| r.kind == Group && r.group_id == g && !r.purged) {
            return Err(NotFound.into());
        }
        let first = !shared(tx, g)?;
        if first {
            rotation::check_pairs(tx, g)?;
        }
        let task = first.then(|| pw_core::model::new_id(rng));
        tx.execute(
            "INSERT INTO share_groups(group_id,gk_version,rotation_id) VALUES(?,?,?)
            ON CONFLICT(group_id) DO UPDATE SET gk_version=excluded.gk_version,rotation_id=excluded.rotation_id",
            params![g, k, task],
        )?;
        tx.execute(
            "INSERT INTO invites(inv,group_id,role,auth_hash,owner_card,expires_at,state) VALUES(?,?,?,?,?,?,?)",
            params![c.inv, g, role(c.role), req.auth_hash, c.owner_card.0, c.expires_at, if first { "preparing" } else { "open" }],
        )?;
        records::insert(tx, c.inv, &special(ShareInvite, g, 0, req.share_invite), actor.id(), now, None)?;
        Ok(Json(Ack::OK))
    })
    .await
}

pub(super) fn v4(id: Uuid) -> bool {
    id.get_version_num() == 4 && id.get_variant() == pw_core::uuid::Variant::RFC4122
}

pub(super) async fn card(
    State(s): State<Server>,
    Path(inv): Path<Uuid>,
) -> Result<Json<InviteCard>> {
    s.run(move |tx, now, _| {
        let (state, group_id, role, expires_at, owner_card) = tx
            .query_row("SELECT state,group_id,role,expires_at,owner_card FROM invites WHERE inv=? AND expires_at>?", params![inv, now], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, read_role(r, 2)?, r.get(3)?, r.get::<_, Vec<u8>>(4)?))
            })
            .optional()?
            .ok_or(NotFound)?;
        match state.as_str() {
            "open" => Ok(Json(InviteCard {
                inv,
                account_id: devices::account_info(tx)?.account_id,
                group_id,
                role,
                expires_at,
                owner_card: owner_card.into(),
            })),
            "pending" | "approved" | "rejected" => Err(MemberState.into()),
            "cancelled" if tx.prepare("SELECT 1 FROM invites WHERE inv=? AND member_id IS NOT NULL")?.exists([inv])? => Err(MemberState.into()),
            _ => Err(NotFound.into()),
        }
    })
    .await
}

async fn withdraw(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(inv): Path<Uuid>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, _, _| {
        let (g, state, taken) = tx
            .query_row(
                "SELECT group_id,state,member_id IS NOT NULL FROM invites WHERE inv=?",
                [inv],
                |r| {
                    Ok((
                        r.get::<_, Uuid>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or(NotFound)?;
        if taken {
            return Err(MemberState.into());
        }
        match state.as_str() {
            "preparing" => rotation::reset(tx, g, None)?,
            "open" | "cancelled" => (),
            _ => return Err(NotFound.into()),
        }
        tx.execute(
            "UPDATE invites SET state='cancelled',auth_hash=NULL WHERE inv=?",
            [inv],
        )?;
        Ok(Json(Ack::OK))
    })
    .await
}

fn verify_claim(
    inv: Uuid,
    a: Uuid,
    g: Uuid,
    permission: ShareRole,
    expires: Time,
    c: &ShareClaim,
) -> Result<()> {
    let name = &c.member_name;
    if !v4(c.member_id)
        || name.is_empty()
        || name.len() > 128
        || name.trim() != name
        || name.contains(char::is_control)
    {
        return Err(BadRequest.into());
    }
    let role_byte = match permission {
        ShareRole::Read => 1,
        ShareRole::Edit => 2,
    };
    let message = [
        b"1e9pw/v1/share-claim".as_slice(),
        inv.as_bytes(),
        a.as_bytes(),
        g.as_bytes(),
        &[role_byte],
        &expires.timestamp().to_be_bytes(),
        c.member_id.as_bytes(),
        &c.member_enc,
        &c.member_sign,
        &(name.len() as u32).to_be_bytes(),
        name.as_bytes(),
        &c.token_hash,
        &c.mac,
    ]
    .concat();
    VerifyingKey::from_bytes(&c.member_sign)
        .and_then(|key| key.verify_strict(&message, &Signature::from_bytes(&c.signature)))
        .map_err(|_| NotFound)?;
    Ok(())
}

pub(super) async fn claim(
    State(s): State<Server>,
    Path(inv): Path<Uuid>,
    Json(req): Json<ClaimInviteRequest>,
) -> Result<Json<Ack>> {
    s.run(move |tx, now, _| {
        let (g, permission, expires, expected, state) = tx
            .query_row(
                "SELECT group_id,role,expires_at,auth_hash,state FROM invites WHERE inv=? AND expires_at>? AND auth_hash IS NOT NULL AND state!='preparing'",
                params![inv, now],
                |r| Ok((r.get(0)?, read_role(r, 1)?, r.get(2)?, r.get::<_, [u8; 32]>(3)?, r.get::<_, String>(4)?)),
            )
            .optional()?
            .ok_or(NotFound)?;
        let auth = decode_b64(req.auth.expose()).map_err(|_| BadRequest)?;
        if auth.len() != 32 {
            return Err(BadRequest.into());
        }
        let digest: [u8; 32] = Sha256::digest(auth).into();
        if !bool::from(expected.ct_eq(&digest)) {
            return Err(NotFound.into());
        }
        let c = req.claim;
        verify_claim(inv, devices::account_info(tx)?.account_id, g, permission, expires, &c)?;
        if state != "open" || reserved(tx, c.member_id)? || tx.prepare("SELECT 1 FROM members WHERE token_hash=?")?.exists([c.token_hash])? {
            return Err(MemberState.into());
        }
        tx.execute(
            "INSERT INTO members(member_id,member_name,member_enc,member_sign,mac,signature,token_hash,state)
            VALUES(?,?,?,?,?,?,?,'pending')",
            params![c.member_id, c.member_name, c.member_enc, c.member_sign, c.mac, c.signature, c.token_hash],
        )?;
        tx.execute("UPDATE invites SET state='pending',member_id=? WHERE inv=?", params![c.member_id, inv])?;
        Ok(Json(Ack::OK))
    })
    .await
}

async fn reveal(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(inv): Path<Uuid>,
    Json(r): Json<RevealClaimRequest>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, _, _| {
        let changed = tx.execute(
            "UPDATE invites SET nonce=?1,owner_signature=?2 WHERE inv=?3 AND state='pending'
            AND member_id=?4 AND EXISTS(SELECT 1 FROM members WHERE member_id=?4 AND signature=?5)
            AND (nonce IS NULL OR (nonce=?1 AND owner_signature=?2))",
            params![r.nonce, r.owner_signature, inv, r.member_id, r.signature],
        )?;
        if changed != 1 {
            return Err(MemberState.into());
        }
        Ok(Json(Ack::OK))
    })
    .await
}

pub(super) async fn poll(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(inv): Path<Uuid>,
) -> Result<Json<ClaimStatus>> {
    s.authorized(actor, move |tx, now, _| {
        let m = actor.id();
        let (state, nonce, sig) = tx
            .query_row(
                "SELECT state,nonce,owner_signature FROM invites WHERE inv=? AND member_id=?",
                params![inv, m],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<[u8; 32]>>(1)?,
                        r.get::<_, Option<[u8; 64]>>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Unauthorized)?;
        devices::rate(tx, format!("poll:{m}"), now, Duration::seconds(2), 1)?;
        Ok(Json(match state.as_str() {
            "pending" => match (nonce, sig) {
                (Some(nonce), Some(owner_signature)) => ClaimStatus::Pending {
                    nonce,
                    owner_signature,
                },
                _ => ClaimStatus::WaitingOwner,
            },
            "approved" => ClaimStatus::Approved { member_id: m },
            "cancelled" => ClaimStatus::Cancelled,
            "rejected" => ClaimStatus::Rejected,
            "expired" => ClaimStatus::Expired,
            _ => return Err(Unauthorized.into()),
        }))
    })
    .await
}

fn finish(tx: &Transaction, m: Uuid, state: &str, now: Time) -> Result<Json<Ack>> {
    if tx.execute(
        "UPDATE invites SET state=?,status_until=? WHERE member_id=? AND state='pending'",
        params![state, now + Duration::days(1), m],
    )? != 1
    {
        return Err(MemberState.into());
    }
    tx.execute(
        "UPDATE members SET state=? WHERE member_id=?",
        params![state, m],
    )?;
    Ok(Json(Ack::OK))
}

pub(super) async fn cancel(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(inv): Path<Uuid>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        if !tx
            .prepare("SELECT 1 FROM invites WHERE inv=? AND member_id=?")?
            .exists(params![inv, actor.id()])?
        {
            return Err(Unauthorized.into());
        }
        finish(tx, actor.id(), "cancelled", now)
    })
    .await
}

async fn reject(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, m)): Path<(Uuid, Uuid)>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        if !tx
            .prepare("SELECT 1 FROM invites WHERE group_id=? AND member_id=?")?
            .exists(params![g, m])?
        {
            return Err(MemberState.into());
        }
        finish(tx, m, "rejected", now)
    })
    .await
}

async fn wrong_code(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, m)): Path<(Uuid, Uuid)>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, _, _| {
        if tx.execute(
            "UPDATE invites SET failed_attempts=failed_attempts+1 WHERE group_id=? AND member_id=?
            AND state='pending' AND nonce IS NOT NULL AND failed_attempts<5",
            params![g, m],
        )? != 1
        {
            return Err(MemberState.into());
        }
        Ok(Json(Ack::OK))
    })
    .await
}

fn pending(r: &rusqlite::Row) -> rusqlite::Result<PendingClaim> {
    let claim = ShareClaim {
        member_id: r.get(0)?,
        member_name: r.get(1)?,
        member_enc: r.get(2)?,
        member_sign: r.get(3)?,
        token_hash: r.get(4)?,
        mac: r.get(5)?,
        signature: r.get(6)?,
    };
    let reveal = match r.get(7)? {
        Some(nonce) => Some(RevealClaimRequest {
            member_id: claim.member_id,
            signature: claim.signature,
            nonce,
            owner_signature: r.get(8)?,
        }),
        None => None,
    };
    Ok(PendingClaim {
        inv: r.get(9)?,
        role: read_role(r, 10)?,
        expires_at: r.get(11)?,
        owner_card: r.get::<_, Vec<u8>>(12)?.into(),
        failed_attempts: r.get(13)?,
        claim,
        reveal,
    })
}

async fn list(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
) -> Result<Json<ListSharesResponse>> {
    s.authorized(actor, move |tx, _, _| {
        let mut groups = vec![];
        let mut stmt = tx.prepare("SELECT group_id,gk_version,rotation_id FROM share_groups ORDER BY group_id")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let g: Uuid = r.get(0)?;
            let invites = tx
                .prepare("SELECT inv,role,expires_at,state FROM invites WHERE group_id=? AND state IN ('preparing','open') ORDER BY inv")?
                .query_map([g], |r| {
                    Ok(UnclaimedInvite {
                        inv: r.get(0)?,
                        role: read_role(r, 1)?,
                        expires_at: r.get(2)?,
                        state: if r.get::<_, String>(3)? == "open" { InviteState::Open } else { InviteState::Preparing },
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let pending = tx
                .prepare(
                    "SELECT member_id,member_name,member_enc,member_sign,token_hash,mac,signature,nonce,owner_signature,inv,role,expires_at,owner_card,failed_attempts
                FROM invites i JOIN members USING(member_id) WHERE group_id=? AND i.state='pending' ORDER BY inv",
                )?
                .query_map([g], pending)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let members = tx
                .prepare(
                    "SELECT member_id,member_name,role,state,joined_at,last_sync_at,share_version
                FROM memberships JOIN members USING(member_id) WHERE group_id=? ORDER BY member_id",
                )?
                .query_map([g], |r| {
                    Ok(ShareMember {
                        member_id: r.get(0)?,
                        member_name: r.get(1)?,
                        role: read_role(r, 2)?,
                        status: match r.get::<_, String>(3)?.as_str() {
                            "active" => MemberStatus::Active,
                            "left" => MemberStatus::Left,
                            _ => MemberStatus::Removed,
                        },
                        joined_at: r.get(4)?,
                        last_sync_at: r.get(5)?,
                        share_version: r.get(6)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            groups.push(OwnedShare {
                group_id: g,
                gk_version: r.get(1)?,
                rotation_id: r.get(2)?,
                has_invite: !invites.is_empty() || !pending.is_empty(),
                invites,
                pending,
                members,
            });
        }
        Ok(Json(ListSharesResponse { groups }))
    })
    .await
}

// 只解析签名覆盖的公开字段，主人签名由掌握固定公钥的客户端验证。
// 缺失 enc/ct 表示撤销，显式 null 不是合法的二进制字段。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    account_id: Uuid,
    group_id: Uuid,
    member_id: Uuid,
    member_name: String,
    #[serde(with = "base64url_array")]
    member_enc: [u8; 32],
    #[serde(with = "base64url_array")]
    member_sign: [u8; 32],
    role: String,
    gk_version: u64,
    version: u64,
    #[serde(default, deserialize_with = "present")]
    enc: Option<Base64Url>,
    #[serde(default, deserialize_with = "present")]
    ct: Option<Base64Url>,
    #[serde(rename = "signature", with = "base64url_array")]
    _signature: [u8; 64],
}
fn present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Base64Url>, D::Error> {
    serde::Deserialize::deserialize(d).map(Some)
}
fn envelope(r: &PutVersionRequest) -> Result<Envelope> {
    serde_json::from_slice(&r.ciphertext.0).map_err(|_| BadRequest.into())
}
pub(super) fn revoked(r: &PutVersionRequest) -> Result<bool> {
    Ok(envelope(r)?.role == "revoked")
}

pub(super) fn validate_envelope(
    tx: &Transaction,
    m: Uuid,
    r: &PutVersionRequest,
    k: u64,
    permission: &str,
) -> Result<()> {
    let h = envelope(r)?;
    if h.account_id != devices::account_info(tx)?.account_id
        || h.group_id != r.group_id
        || h.member_id != m
        || h.version != r.version
        || h.gk_version != k
        || h.role != permission
        || !tx
            .prepare("SELECT 1 FROM members WHERE member_id=? AND member_name=? AND member_enc=? AND member_sign=?")?
            .exists(params![m, h.member_name, h.member_enc, h.member_sign])?
    {
        return Err(BadRequest.into());
    }
    match (&h.enc, &h.ct, permission) {
        (None, None, "revoked") => (),
        (Some(enc), Some(ct), "read" | "edit") if enc.0.len() == 32 && ct.0.len() > 16 => (),
        _ => return Err(BadRequest.into()),
    }
    if r.base_version > 0 {
        let prev = records::latest(tx, m)?.ok_or(MemberState)?;
        let old = envelope(&prev)?;
        if prev.group_id != r.group_id
            || prev.kind != GroupShare
            || prev.version != r.base_version
            || old.role == "revoked"
            || old.member_id != m
            || old.member_enc != h.member_enc
            || old.member_sign != h.member_sign
            || old.member_name != h.member_name
            || old.group_id != h.group_id
            || old.account_id != h.account_id
            || old.version != prev.version
            || (h.enc.is_some() && h.enc == old.enc)
        {
            return Err(MemberState.into());
        }
    }
    Ok(())
}

fn current_k(tx: &Transaction, g: Uuid) -> Result<u64> {
    tx.query_row(
        "SELECT gk_version FROM share_groups WHERE group_id=?",
        [g],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(MemberState.into())
}

async fn approve(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, m)): Path<(Uuid, Uuid)>,
    Json(req): Json<ShareGrant>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        unfrozen(tx, g)?;
        let permission = role(req.role);
        if !tx
            .prepare("SELECT 1 FROM invites WHERE group_id=? AND member_id=? AND role=? AND state='pending' AND nonce IS NOT NULL AND failed_attempts<5")?
            .exists(params![g, m, permission])?
        {
            return Err(MemberState.into());
        }
        generation(req.gk_version, current_k(tx, g)?)?;
        check_version(0, req.base_version, 1)?;
        let r = special(GroupShare, g, 0, req.ciphertext);
        validate_envelope(tx, m, &r, req.gk_version, permission)?;
        let seq = records::insert(tx, m, &r, actor.id(), now, None)?;
        tx.execute("INSERT INTO memberships(member_id,group_id,role,joined_seq,share_version) VALUES(?,?,?,?,1)", params![m, g, permission, seq])?;
        tx.execute("UPDATE members SET state='active',joined_at=? WHERE member_id=?", params![now, m])?;
        tx.execute("UPDATE invites SET state='approved' WHERE member_id=?", [m])?;
        Ok(Json(Ack::OK))
    })
    .await
}

async fn change_role(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, m)): Path<(Uuid, Uuid)>,
    Json(req): Json<ShareGrant>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, _| {
        unfrozen(tx, g)?;
        update(
            tx,
            actor,
            (g, m),
            now,
            Some(req.role),
            ShareRevocation {
                gk_version: req.gk_version,
                base_version: req.base_version,
                ciphertext: req.ciphertext,
            },
        )?;
        Ok(Json(Ack::OK))
    })
    .await
}

fn update(
    tx: &Transaction,
    actor: Actor,
    (g, m): (Uuid, Uuid),
    now: Time,
    new: Option<ShareRole>,
    req: ShareRevocation,
) -> Result<()> {
    let (v, old) = tx
        .query_row(
            "SELECT share_version,role FROM memberships JOIN members USING(member_id)
        WHERE member_id=? AND group_id=? AND state='active'",
            params![m, g],
            |r| Ok((r.get::<_, u64>(0)?, read_role(r, 1)?)),
        )
        .optional()?
        .ok_or(MemberState)?;
    if Some(old) == new {
        return Err(MemberState.into());
    }
    generation(req.gk_version, current_k(tx, g)?)?;
    check_version(v, req.base_version, v + 1)?;
    let r = special(GroupShare, g, v, req.ciphertext);
    validate_envelope(tx, m, &r, req.gk_version, new.map_or("revoked", role))?;
    records::insert(tx, m, &r, actor.id(), now, None)?;
    tx.execute(
        "UPDATE memberships SET share_version=?,role=? WHERE member_id=?",
        params![v + 1, role(new.unwrap_or(old)), m],
    )?;
    Ok(())
}

fn depart(tx: &Transaction, rng: &mut Random, g: Uuid, m: Uuid, state: &str) -> Result<Json<Ack>> {
    if tx.execute(
        "UPDATE members SET state=?,token_hash=NULL WHERE member_id=? AND state='active'
        AND EXISTS(SELECT 1 FROM memberships WHERE member_id=? AND group_id=?)",
        params![state, m, m, g],
    )? != 1
    {
        return Err(MemberState.into());
    }
    rotation::reset(tx, g, Some(pw_core::model::new_id(rng)))?;
    Ok(Json(Ack::OK))
}
async fn remove(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path((g, m)): Path<(Uuid, Uuid)>,
    Json(req): Json<ShareRevocation>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, now, rng| {
        update(tx, actor, (g, m), now, None, req)?;
        depart(tx, rng, g, m, "removed")
    })
    .await
}

pub(super) async fn leave(
    State(s): State<Server>,
    Extension(actor): Extension<Actor>,
    Path(g): Path<Uuid>,
) -> Result<Json<Ack>> {
    s.authorized(actor, move |tx, _, rng| {
        if access(tx, actor.id(), false)?.group != g {
            return Err(Forbidden.into());
        }
        depart(tx, rng, g, actor.id(), "left")
    })
    .await
}

impl Server {
    pub async fn share_list(&self) -> Result<Vec<String>> {
        self.run(|tx, _, _| {
            let mut stmt = tx.prepare("SELECT member_id,group_id,member_name,role,state FROM memberships JOIN members USING(member_id) ORDER BY group_id,member_id")?;
            let rows = stmt.query_map([], |r| {
                Ok(format!(
                    "{}\t{}\t{}\t{}\t{}",
                    r.get::<_, Uuid>(0)?,
                    r.get::<_, Uuid>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }
    pub async fn share_revoke(&self, m: Uuid) -> Result<()> {
        self.run(move |tx, _, rng| {
            let g = access(tx, m, false)?.group;
            depart(tx, rng, g, m, "removed").map(|_| ())
        })
        .await
    }
}

#[derive(Clone, Copy)]
pub(super) struct Access {
    pub member: Uuid,
    pub group: Uuid,
    pub joined: u64,
    pub k: u64,
    pub rotating: bool,
}
pub(super) fn access(tx: &Transaction, m: Uuid, write: bool) -> Result<Access> {
    let (a, edit) = tx
        .query_row(
            "SELECT group_id,joined_seq,gk_version,rotation_id IS NOT NULL,role='edit'
        FROM memberships JOIN members USING(member_id) JOIN share_groups USING(group_id) WHERE member_id=? AND state='active' AND token_hash IS NOT NULL",
            [m],
            |r| {
                Ok((
                    Access {
                        member: m,
                        group: r.get(0)?,
                        joined: r.get(1)?,
                        k: r.get(2)?,
                        rotating: r.get(3)?,
                    },
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()?
        .ok_or(Unauthorized)?;
    if write && !edit {
        return Err(ShareReadOnly.into());
    }
    if write && a.rotating {
        return Err(GroupRotating.into());
    }
    Ok(a)
}
