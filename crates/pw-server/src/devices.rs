use super::*;
use axum::{
    extract::{ConnectInfo, Request},
    middleware::Next,
};
use ctutils::CtEq;
use pw_core::{encoding::encode_b64, model::new_id};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

fn hash(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn secret(rng: &mut Random) -> String {
    let mut bytes = [0; 32];
    rng.fill_bytes(&mut bytes);
    encode_b64(&bytes)
}

fn rate(tx: &Transaction, subject: String, now: Time, window: Duration, max: u32) -> Result<()> {
    tx.execute(
        "DELETE FROM requests WHERE subject=? AND expires<=?",
        params![subject, now],
    )?;
    let count: u32 = tx.query_row(
        "SELECT count(*) FROM requests WHERE subject=?",
        [&subject],
        |r| r.get(0),
    )?;
    if count >= max {
        return Err(RateLimited.into());
    }
    tx.execute(
        "INSERT INTO requests VALUES (?,?)",
        params![subject, now + window],
    )?;
    Ok(())
}

pub(super) async fn authenticate(
    State(server): State<Server>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    let anonymous = anonymous_subject(peer, req.headers());
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
        .ok_or(Unauthorized)?
        .1;
    let digest = hash(bearer);
    let device = server
        .run(move |tx, now, _| {
            let mut stmt = tx.prepare("SELECT id,digest FROM devices")?;
            let mut rows = stmt.query([])?;
            let mut matched = None;
            while let Some(row) = rows.next()? {
                let stored: [u8; 32] = row.get(1)?;
                if bool::from(stored.ct_eq(&digest)) {
                    matched = Some(row.get::<_, Uuid>(0)?);
                }
            }
            let Some(id) = matched else {
                // 令牌不对的请求算作未认证请求，计入该 IP 的额度；要提交这条计数，所以返回 Ok。
                anonymous_rate(tx, anonymous, now)?;
                return Ok(None);
            };
            rate(
                tx,
                id.to_string(),
                now,
                Duration::minutes(1),
                DEVICE_REQUESTS_PER_MINUTE,
            )?;
            tx.execute(
                "UPDATE devices SET last_seen=? WHERE id=?",
                params![now, id],
            )?;
            Ok(Some(id))
        })
        .await?
        .ok_or(Unauthorized)?;
    req.extensions_mut().insert(device);
    Ok(next.run(req).await)
}

fn client_ip(source: IpAddr, headers: &axum::http::HeaderMap) -> IpAddr {
    if source == Ipv4Addr::LOCALHOST {
        // 只信任紧邻本服务的反代追加的最后一跳。
        if let Some(ip) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit(',').next())
            .and_then(|s| s.trim().parse::<IpAddr>().ok())
        {
            return ip.to_canonical();
        }
    }
    source.to_canonical()
}

/// 频率限制的计数对象。IPv6 按 /64 合并：一个用户通常分到整段 /64，
/// 逐个地址计数等于没有限制。
fn rate_subject(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

fn anonymous_subject(peer: SocketAddr, headers: &axum::http::HeaderMap) -> String {
    format!("anon:{}", rate_subject(client_ip(peer.ip(), headers)))
}

fn anonymous_rate(tx: &Transaction, subject: String, now: Time) -> Result<()> {
    rate(
        tx,
        subject,
        now,
        Duration::minutes(1),
        UNAUTHENTICATED_REQUESTS_PER_IP_PER_MINUTE,
    )
}

/// 不需要令牌的接口（初始化、发起和轮询加入、健康检查）按 IP 限频。
pub(super) async fn limit_anonymous(
    State(s): State<Server>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Result<Response> {
    let subject = anonymous_subject(peer, req.headers());
    s.run(move |tx, now, _| anonymous_rate(tx, subject, now))
        .await?;
    Ok(next.run(req).await)
}

/// 同时待批准的加入请求上限。单人使用，正常不会超过个位数；
/// 封顶后待批准列表、库大小和配对码碰撞都有界。
pub const MAX_PENDING_ENROLLMENTS: u32 = 20;

pub(super) async fn limit_join(
    State(s): State<Server>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Result<Response> {
    let subject = rate_subject(client_ip(peer.ip(), req.headers()));
    s.run(move |tx, now, _| {
        rate(
            tx,
            subject,
            now,
            Duration::minutes(10),
            ENROLLMENTS_PER_IP_PER_10_MIN,
        )
    })
    .await?;
    Ok(next.run(req).await)
}

fn device_info(d: &DeviceInfo) -> Result<String> {
    if [d.name.as_str(), d.platform.as_str()]
        .iter()
        .any(|v| v.trim().is_empty() || v.len() > 256 || v.contains(char::is_control))
    {
        return Err(BadRequest.into());
    }
    Ok(serde_json::to_string(d)?)
}

fn issue(tx: &Transaction, now: Time, rng: &mut Random, info: String) -> Result<TokenGrant> {
    let device_id = new_id(rng);
    let token = DeviceToken(secret(rng));
    tx.execute(
        "INSERT INTO devices(id,info,digest,created) VALUES(?,?,?,?)",
        params![device_id, info, hash(token.expose()), now],
    )?;
    Ok(TokenGrant { device_id, token })
}

fn uninitialized(tx: &Transaction) -> Result<()> {
    if tx.prepare("SELECT 1 FROM account")?.exists([])? {
        return Err(AccountExists.into());
    }
    Ok(())
}

fn account_info(tx: &Transaction) -> Result<AccountResponse> {
    let data: String = tx
        .query_row("SELECT info FROM account", [], |r| r.get(0))
        .optional()?
        .ok_or(NotFound)?;
    Ok(serde_json::from_str(&data)?)
}

impl Server {
    pub async fn init(&self) -> Result<String> {
        self.run(|tx, now, rng| {
            uninitialized(tx)?;
            let code = secret(rng);
            tx.execute(
                "INSERT OR REPLACE INTO setup VALUES(1,?,?)",
                params![hash(&code), now + Duration::seconds(SETUP_CODE_TTL_SECS)],
            )?;
            Ok(code)
        })
        .await
    }

    pub async fn devices(&self, current: Option<Uuid>) -> Result<ListDevicesResponse> {
        self.run(move |tx, _, _| {
            let mut stmt =
                tx.prepare("SELECT id,info,created,last_seen FROM devices ORDER BY created")?;
            let mut rows = stmt.query([])?;
            let mut devices = Vec::new();
            while let Some(row) = rows.next()? {
                let id = row.get(0)?;
                let info: DeviceInfo = serde_json::from_str(&row.get::<_, String>(1)?)?;
                devices.push(DeviceSummary {
                    id,
                    name: info.name,
                    platform: info.platform,
                    created_at: row.get(2)?,
                    last_seen_at: row.get(3)?,
                    is_current: Some(id) == current,
                });
            }
            Ok(ListDevicesResponse { devices })
        })
        .await
    }

    pub async fn revoke(&self, id: Uuid) -> Result<()> {
        self.run(move |tx, _, _| {
            if tx.execute("DELETE FROM devices WHERE id=?", [id])? == 0 {
                return Err(NotFound.into());
            }
            Ok(())
        })
        .await
    }

    pub async fn approve(&self, enrollment: Option<Uuid>, code: String) -> Result<()> {
        self.run(move |tx, now, _| {
            let digest = hash(&code);
            let id = match enrollment {
                Some(id) => id,
                None => tx
                    .query_row(
                        "SELECT id FROM enrollments
                     WHERE pairing=? AND status='pending' AND expires>?",
                        params![digest, now],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(NotFound)?,
            };
            decide(tx, id, now, Some(digest))
        })
        .await
    }
}

pub(super) async fn setup(
    State(s): State<Server>,
    Json(req): Json<SetupRequest>,
) -> Result<Json<SetupResponse>> {
    s.run(move |tx, now, rng| {
        uninitialized(tx)?;
        let digest: [u8; 32] = tx
            .query_row("SELECT digest FROM setup WHERE expires>?", [now], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(InvalidSetupCode)?;
        if !bool::from(digest.ct_eq(&hash(&req.setup_code))) {
            return Err(InvalidSetupCode.into());
        }
        req.kdf.validate().map_err(|_| BadRequest)?;
        if req.keyset.version == 0 || req.keyset.ciphertext.is_empty() {
            return Err(BadRequest.into());
        }
        let info = AccountResponse {
            account_id: req.account_id,
            kdf: req.kdf,
            salt: req.salt,
            keyset: req.keyset,
        };
        tx.execute(
            "INSERT INTO account(id,info) VALUES(1,?)",
            [serde_json::to_string(&info)?],
        )?;
        tx.execute("DELETE FROM setup", [])?;
        Ok(Json(issue(tx, now, rng, device_info(&req.device)?)?))
    })
    .await
}

pub(super) async fn account(State(s): State<Server>) -> Result<Json<AccountResponse>> {
    s.run(|tx, _, _| Ok(Json(account_info(tx)?))).await
}

pub(super) async fn update_keyset(
    State(s): State<Server>,
    Json(req): Json<UpdateKeysetRequest>,
) -> Result<Json<Ack>> {
    s.run(move |tx, now, _| {
        let mut info = account_info(tx)?;
        check_version(info.keyset.version, req.base_version, req.keyset.version)?;
        req.kdf.validate().map_err(|_| BadRequest)?;
        if req.keyset.ciphertext.is_empty() {
            return Err(BadRequest.into());
        }
        info.keyset = req.keyset;
        info.kdf = req.kdf;
        info.salt = req.salt;
        tx.execute(
            "UPDATE account SET info=?,last_sync=?",
            params![serde_json::to_string(&info)?, now],
        )?;
        Ok(Json(Ack::OK))
    })
    .await
}

pub(super) async fn enroll(
    State(s): State<Server>,
    Json(req): Json<CreateEnrollmentRequest>,
) -> Result<Json<CreateEnrollmentResponse>> {
    let info = device_info(&req)?;
    s.run(move |tx, now, rng| {
        if !tx.prepare("SELECT 1 FROM account")?.exists([])? {
            return Err(NotFound.into());
        }
        tx.execute("DELETE FROM enrollments WHERE expires<=?", [now])?;
        let pending: u32 = tx.query_row(
            "SELECT count(*) FROM enrollments WHERE status='pending'",
            [],
            |r| r.get(0),
        )?;
        if pending >= MAX_PENDING_ENROLLMENTS {
            return Err(RateLimited.into());
        }
        let enrollment_id = new_id(rng);
        let poll_secret = secret(rng);
        let expires = now + Duration::seconds(ENROLLMENT_TTL_SECS);
        for _ in 0..64 {
            let n = rng.next_u32();
            if n >= 4_294_000_000 {
                continue;
            }
            let pairing_code = format!("{:06}", n % 1_000_000);
            if tx.execute(
                "INSERT INTO enrollments(id,info,pairing,poll,created,expires) VALUES(?,?,?,?,?,?)
                ON CONFLICT(pairing) WHERE status='pending' DO NOTHING",
                params![
                    enrollment_id,
                    info,
                    hash(&pairing_code),
                    hash(&poll_secret),
                    now,
                    expires
                ],
            )? == 1
            {
                return Ok(Json(CreateEnrollmentResponse {
                    enrollment_id,
                    pairing_code,
                    poll_secret,
                    expires_at: Some(expires),
                }));
            }
        }
        Err(Internal.into())
    })
    .await
}

pub(super) async fn poll(
    State(s): State<Server>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> Result<Json<EnrollmentStatus>> {
    // 凭据只从请求头读：放在查询串里会被反代和访问日志记下来。
    let secret = headers
        .get(pw_proto::api::headers::POLL_SECRET)
        .and_then(|v| v.to_str().ok())
        .ok_or(BadRequest)?;
    let digest = hash(secret);
    s.run(move |tx, now, rng| {
        let (expected, status, info, device): ([u8; 32], String, String, Option<Uuid>) = tx
            .query_row(
                "SELECT poll,status,info,device_id FROM enrollments WHERE id=? AND expires>?",
                params![id, now],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(NotFound)?;
        if !bool::from(expected.ct_eq(&digest)) {
            return Err(NotFound.into());
        }
        Ok(Json(match status.as_str() {
            "pending" => EnrollmentStatus::Pending,
            "rejected" => EnrollmentStatus::Rejected,
            "approved" => match device {
                Some(device_id) => EnrollmentStatus::Approved {
                    device_id,
                    token: None,
                },
                None => {
                    // 首次轮询才生成令牌，批准和轮询之间不保存明文。
                    let grant = issue(tx, now, rng, info)?;
                    tx.execute(
                        "UPDATE enrollments SET device_id=? WHERE id=?",
                        params![grant.device_id, id],
                    )?;
                    EnrollmentStatus::Approved {
                        device_id: grant.device_id,
                        token: Some(grant.token),
                    }
                }
            },
            _ => return Err(Internal.into()),
        }))
    })
    .await
}

pub(super) async fn pending(State(s): State<Server>) -> Result<Json<ListEnrollmentsResponse>> {
    s.run(|tx, now, _| {
        let mut stmt = tx.prepare(
            "SELECT id,info,created,expires FROM enrollments
             WHERE status='pending' AND expires>? ORDER BY created",
        )?;
        let mut rows = stmt.query([now])?;
        let mut enrollments = Vec::new();
        while let Some(row) = rows.next()? {
            let info: DeviceInfo = serde_json::from_str(&row.get::<_, String>(1)?)?;
            enrollments.push(PendingEnrollment {
                id: row.get(0)?,
                name: info.name,
                platform: info.platform,
                created_at: row.get(2)?,
                expires_at: row.get(3)?,
            });
        }
        Ok(Json(ListEnrollmentsResponse { enrollments }))
    })
    .await
}

fn decide(tx: &Transaction, id: Uuid, now: Time, approval: Option<[u8; 32]>) -> Result<()> {
    let (pending, expected): (bool, [u8; 32]) = tx
        .query_row(
            "SELECT status='pending',pairing FROM enrollments WHERE id=? AND expires>?",
            params![id, now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(NotFound)?;
    if !pending {
        return Err(Forbidden.into());
    }
    let status = if let Some(code) = approval {
        if !bool::from(expected.ct_eq(&code)) {
            return Err(PairingCodeMismatch.into());
        }
        "approved"
    } else {
        "rejected"
    };
    tx.execute(
        "UPDATE enrollments SET status=? WHERE id=?",
        params![status, id],
    )?;
    Ok(())
}

pub(super) async fn approve(
    State(s): State<Server>,
    Path(id): Path<Uuid>,
    Json(req): Json<ApproveEnrollmentRequest>,
) -> Result<Json<Ack>> {
    s.approve(Some(id), req.pairing_code).await?;
    Ok(Json(Ack::OK))
}

pub(super) async fn reject(State(s): State<Server>, Path(id): Path<Uuid>) -> Result<Json<Ack>> {
    s.run(move |tx, now, _| decide(tx, id, now, None)).await?;
    Ok(Json(Ack::OK))
}

pub(super) async fn list(
    State(s): State<Server>,
    Extension(id): Extension<Uuid>,
) -> Result<Json<ListDevicesResponse>> {
    Ok(Json(s.devices(Some(id)).await?))
}

pub(super) async fn revoke(State(s): State<Server>, Path(id): Path<Uuid>) -> Result<Json<Ack>> {
    s.revoke(id).await?;
    Ok(Json(Ack::OK))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trust_local_proxy() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "192.0.2.3, 192.0.2.5".parse().unwrap());
        let other = IpAddr::from([127, 0, 0, 2]);
        assert_eq!(client_ip(other, &headers), other);
        assert_eq!(
            client_ip(Ipv4Addr::LOCALHOST.into(), &headers),
            IpAddr::from([192, 0, 2, 5])
        );
    }

    #[test]
    fn ipv6_counts_per_64() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(rate_subject(a), rate_subject(b));
        assert_ne!(rate_subject(a), rate_subject(c));
        let mapped: IpAddr = "::ffff:192.0.2.7".parse().unwrap();
        assert_eq!(rate_subject(mapped.to_canonical()), "192.0.2.7");
    }
}
