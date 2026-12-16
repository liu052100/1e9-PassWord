use super::*;
use ShareJoinStatus as Status;
pub(super) struct Preview {
    ctx: InviteContext,
    card: Card,
    name: String,
    secret: InviteSecret,
}
fn state(id: Uuid, ctx: &InviteContext, card: &Card, status: Status) -> ShareJoinState {
    ShareJoinState {
        join_id: id,
        owner_name: card.owner_name.clone(),
        group_name: card.group_name.clone(),
        role: ctx.role,
        expires_at: ctx.expires_at,
        status,
    }
}
fn busy() -> AgentError {
    AgentError::new(LocalErrorCode::Conflict, "请让主人拒绝待批准申请并重发邀请")
}
fn bad_url() -> AgentError {
    AgentError::invalid("邀请链接无效")
}
fn parse(raw: &str) -> AgentResult<(String, Uuid, InviteSecret, [u8; 32])> {
    let (base, fragment) = raw.split_once("/s#i=").ok_or_else(bad_url)?;
    let url = url::Url::parse(base).map_err(|_| bad_url())?;
    if url.scheme() != "https" || url.origin().ascii_serialization() != base {
        return Err(bad_url());
    }
    let (id, rest) = fragment.split_once("&k=").ok_or_else(bad_url)?;
    let (k, c) = rest.split_once("&c=").ok_or_else(bad_url)?;
    let bytes = |s: &str| -> AgentResult<[u8; 32]> {
        if s.len() != 43 {
            return Err(bad_url());
        }
        decode_b64(s)
            .map_err(|_| bad_url())?
            .try_into()
            .map_err(|_| bad_url())
    };
    Ok((
        base.into(),
        Uuid::parse_str(id).map_err(|_| bad_url())?,
        InviteSecret::from_bytes(bytes(k)?),
        bytes(c)?,
    ))
}
fn signed(p: &Pending) -> AgentResult<(InviteKeys, Claim)> {
    let keys = derive_invite(&p.secret, p.context.inv)?;
    let c = sign_claim(
        &keys,
        &p.context,
        &p.keys,
        p.member_id,
        &p.member_name,
        &p.token,
    )?;
    Ok((keys, c))
}
fn progress(p: &Pending, now: DateTime<Utc>) -> AgentResult<Status> {
    if !p.claimed || p.context.expires_at <= now {
        return Ok(Status::Submitting {});
    }
    let Some(r) = &p.reveal else {
        return Ok(Status::WaitingOwner {});
    };
    let (_, claim) = signed(p)?;
    let code =
        verification_code(&p.secret, &p.context, &p.card, &claim, r).map_err(|_| rollback())?;
    Ok(Status::Pending { code })
}
async fn claim(remote: &dyn Remote, p: &Pending) -> Result<(), RemoteError> {
    let (keys, c) = signed(p).map_err(|_| RemoteError::Unreachable("无法核验申请".into()))?;
    let recipient = c.recipient;
    let request = api::ClaimInviteRequest {
        auth: SecretString::new(encode_b64(keys.auth())),
        claim: ShareClaim {
            member_id: recipient.member_id,
            member_name: recipient.member_name,
            member_enc: recipient.member_enc,
            member_sign: recipient.member_sign,
            token_hash: c.token_hash,
            signature: c.signature,
            mac: c.mac,
        },
    };
    remote
        .http()?
        .ack(
            Method::POST,
            &format!("{}/claim", invite_path(p.context.inv)),
            Some(&request),
        )
        .await
}
fn pending_key(id: Uuid) -> String {
    format!("pending:{id}")
}
fn ids(db: &Store) -> AgentResult<Vec<Uuid>> {
    Ok(db.meta_json("joins")?.unwrap_or_default())
}
pub(super) fn clear(db: &Store, id: Uuid) -> AgentResult<()> {
    db.atomic(|| {
        let mut list = ids(db)?;
        list.retain(|i| *i != id);
        db.meta_set_json("joins", &list)?;
        db.meta_del(&pending_key(id))?;
        db.meta_del(&format!("poll:{id}"))?;
        db.meta_del(&format!("cancel:{id}"))
    })
}
impl Agent {
    pub(super) fn member_remote(&self, origin: &str, token: &SecretString) -> Arc<dyn Remote> {
        self.cfg
            .remote
            .connect(origin, Some(api::DeviceToken(token.expose().to_owned())))
    }
    fn persist(&self, id: Uuid, p: &Pending) -> AgentResult<()> {
        self.with_state(|u| {
            let db = lock(&self.store);
            let data = seal_pending(&u.amk, u.account_id(), id, p, &mut *lock(&self.rng))?;
            db.atomic(|| {
                let mut list = ids(&db)?;
                if !list.contains(&id) {
                    list.push(id);
                    db.meta_set_json("joins", &list)?;
                }
                db.meta_set(&pending_key(id), &encode_b64(&data))
            })
        })
    }
    pub(super) async fn join_share(&self, r: ShareJoinRequest) -> AgentResult<ShareJoinState> {
        let epoch = self.epoch();
        match r {
            ShareJoinRequest::Preview { url, member_name } => {
                let (origin, inv, secret, hash) = parse(url.expose())?;
                let remote = self.cfg.remote.connect(&origin, None);
                if !remote.http()?.supports_sharing().await? {
                    return Err(invalid_mode());
                }
                let v: api::InviteCard =
                    remote.http()?.get(&invite_path(inv)).await.map_err(|e| {
                        if e.code() == Some(ErrorCode::MemberState) {
                            busy()
                        } else {
                            e.into()
                        }
                    })?;
                if v.inv != inv
                    || v.expires_at <= self.now()
                    || card_hash(v.owner_card.as_bytes()) != hash
                {
                    return Err(bad_url());
                }
                let ctx = InviteContext {
                    inv,
                    account_id: v.account_id,
                    group_id: v.group_id,
                    role: v.role,
                    expires_at: v.expires_at,
                };
                let keys = derive_invite(&secret, inv)?;
                let card = open_card(&keys, &ctx, &origin, v.owner_card.as_bytes())
                    .map_err(|_| bad_url())?;
                let mut st = lock(&self.state);
                self.check_epoch(epoch)?;
                let u = st.as_mut().ok_or_else(AgentError::locked)?;
                let id = new_id(&mut *lock(&self.rng));
                let result = state(id, &ctx, &card, Status::Preview {});
                u.shares
                    .previews
                    .retain(|_, v| v.ctx.expires_at > self.now());
                u.shares.previews.insert(
                    id,
                    Preview {
                        ctx,
                        card,
                        name: member_name,
                        secret,
                    },
                );
                Ok(result)
            }
            ShareJoinRequest::Accept { join_id } => {
                let v = lock(&self.state)
                    .as_mut()
                    .ok_or_else(AgentError::locked)?
                    .shares
                    .previews
                    .remove(&join_id)
                    .ok_or_else(conflict)?;
                if v.ctx.expires_at <= self.now() {
                    return Err(bad_url());
                }
                let p = {
                    let mut rng = lock(&self.rng);
                    Pending {
                        context: v.ctx,
                        card: v.card,
                        member_id: new_id(&mut *rng),
                        member_name: v.name,
                        keys: MemberKeys::generate(&mut *rng),
                        token: SecretString::new(encode_b64(&invite_nonce(&mut *rng))),
                        secret: v.secret,
                        claimed: false,
                        reveal: None,
                    }
                };
                self.persist(join_id, &p)?;
                self.poll_join(join_id, false, true).await
            }
            ShareJoinRequest::Cancel { join_id } => {
                let v = lock(&self.state)
                    .as_mut()
                    .ok_or_else(AgentError::locked)?
                    .shares
                    .previews
                    .remove(&join_id);
                if let Some(v) = v {
                    return Ok(state(join_id, &v.ctx, &v.card, Status::Cancelled {}));
                }
                self.poll_join(join_id, true, false).await
            }
        }
    }
    fn read_pending(&self, id: Uuid) -> AgentResult<Pending> {
        self.with_state(|u| {
            let db = lock(&self.store);
            let data = db
                .meta_get(&pending_key(id))?
                .ok_or_else(|| AgentError::not_found("找不到加入申请"))?;
            Ok(open_pending(
                &u.amk,
                u.account_id(),
                id,
                &decode_b64(&data)?,
            )?)
        })
    }
    pub(crate) async fn joins(&self) -> AgentResult<Vec<ShareJoinState>> {
        let list = ids(&lock(&self.store))?;
        let mut out = vec![];
        for id in list {
            let v = match self.poll_join(id, false, false).await {
                Ok(v) => v,
                Err(e) if e.code() == Some(&LocalErrorCode::Locked) => return Err(e),
                Err(_) => {
                    tracing::warn!("加入申请 {id} 无法核验，已保留待办");
                    let failed = match self.read_pending(id) {
                        Ok(p) => state(id, &p.context, &p.card, Status::Failed {}),
                        Err(_) => ShareJoinState {
                            join_id: id,
                            status: Status::Failed {},
                            owner_name: String::new(),
                            group_name: "无法读取申请".into(),
                            role: Role::Read,
                            expires_at: DateTime::UNIX_EPOCH,
                        },
                    };
                    out.push(failed);
                    continue;
                }
            };
            if matches!(
                v.status,
                Status::Submitting {} | Status::WaitingOwner {} | Status::Pending { .. }
            ) {
                out.push(v)
            }
        }
        Ok(out)
    }
    pub(super) async fn poll_join(
        &self,
        id: Uuid,
        cancel: bool,
        initial: bool,
    ) -> AgentResult<ShareJoinState> {
        let epoch = self.epoch();
        // 后台轮询可能先完成批准，窗口仍会用原申请编号查询。
        if let Some(approved) = self.with_state(|u| {
            let Some(c) = u.shares.links.values().find(|c| c.status.link_id == id) else {
                return Ok(None);
            };
            let Some(expires_at) = c.db.meta_time("invite_expires")? else {
                return Ok(None);
            };
            Ok(Some(ShareJoinState {
                join_id: id,
                status: Status::Approved { link_id: id },
                owner_name: c.link.owner_name.clone(),
                group_name: u.group(c.link.group_id)?.group.name.clone(),
                role: c.link.initial_role,
                expires_at,
            }))
        })? {
            return Ok(approved);
        }
        let mut p = self.read_pending(id)?;
        let poll = format!("poll:{id}");
        let stop = format!("cancel:{id}");
        let path = format!("/v1/shares/claims/{}", p.context.inv);
        let remote = self.member_remote(&p.card.origin, &p.token);
        let cancelling = {
            let db = lock(&self.store);
            if cancel {
                db.meta_set(&stop, "1")?;
            }
            db.meta_get(&stop)?.is_some()
        };
        let now = self.now();
        let cached = || Ok(state(id, &p.context, &p.card, progress(&p, now)?));
        let last = lock(&self.store).meta_time(&poll)?;
        let can_poll = last.is_none_or(|v| now - v >= Duration::seconds(2));
        let expired = now >= p.context.expires_at;
        let mut outcome = None;
        if cancelling && p.claimed {
            match remote.http()?.ack::<()>(Method::DELETE, &path, None).await {
                Ok(()) => outcome = Some(Status::Cancelled {}),
                Err(e) if e.code() == Some(ErrorCode::MemberState) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if !initial && outcome.is_none() {
            if !can_poll {
                return cached();
            }
            lock(&self.store).meta_set_time(&poll, now)?;
            let answer = match remote.http() {
                Ok(h) => h.get::<api::ClaimStatus>(&path).await,
                Err(e) => Err(e),
            };
            self.check_epoch(epoch)?;
            match answer {
                Ok(api::ClaimStatus::Approved { member_id }) => {
                    if member_id != p.member_id || p.reveal.is_none() {
                        return Err(rollback());
                    }
                    let link_id = self.activate(id, &p).await?;
                    return Ok(state(id, &p.context, &p.card, Status::Approved { link_id }));
                }
                Ok(api::ClaimStatus::Pending {
                    nonce,
                    owner_signature,
                }) => {
                    let reveal = Reveal {
                        nonce,
                        owner_signature,
                    };
                    let (_, c) = signed(&p)?;
                    verification_code(&p.secret, &p.context, &p.card, &c, &reveal)
                        .map_err(|_| rollback())?;
                    p.reveal = Some(reveal);
                    p.claimed = true;
                }
                Ok(api::ClaimStatus::WaitingOwner) => {
                    if p.reveal.is_some() {
                        return Err(rollback());
                    }
                    p.claimed = true;
                }
                Ok(api::ClaimStatus::Rejected) => outcome = Some(Status::Rejected {}),
                Ok(api::ClaimStatus::Cancelled) => outcome = Some(Status::Cancelled {}),
                Ok(api::ClaimStatus::Expired) => outcome = Some(Status::Expired {}),
                Err(RemoteError::Unauthorized)
                    if now >= p.context.expires_at + Duration::hours(24) =>
                {
                    outcome = Some(Status::Expired {})
                }
                Err(RemoteError::Unauthorized) if !p.claimed && !expired => {
                    if cancelling {
                        outcome = Some(Status::Cancelled {})
                    } else {
                        let public = self.cfg.remote.connect(&p.card.origin, None);
                        match public
                            .http()?
                            .get::<api::InviteCard>(&invite_path(p.context.inv))
                            .await
                        {
                            Ok(v) if v.inv == p.context.inv => {}
                            Err(e) if e.code() == Some(ErrorCode::MemberState) => {
                                outcome = Some(Status::Failed {})
                            }
                            _ => return cached(),
                        }
                    }
                }
                Err(_) => return cached(),
            }
        }
        if outcome.is_none() && cancelling && p.claimed {
            remote
                .http()?
                .ack::<()>(Method::DELETE, &path, None)
                .await?;
            outcome = Some(Status::Cancelled {});
        }
        if outcome.is_none() && !p.claimed && !expired && !cancelling {
            let public = self.cfg.remote.connect(&p.card.origin, None);
            match claim(public.as_ref(), &p).await {
                Ok(()) => p.claimed = true,
                Err(e) if e.code() == Some(ErrorCode::MemberState) && initial => {
                    lock(&self.store).meta_set_time(&poll, now)?;
                    if matches!(
                        remote.http()?.get::<api::ClaimStatus>(&path).await,
                        Err(RemoteError::Unauthorized)
                    ) {
                        outcome = Some(Status::Failed {})
                    }
                }
                Err(_) => {}
            }
        }
        self.check_epoch(epoch)?;
        let status = if let Some(s) = outcome {
            clear(&lock(&self.store), id)?;
            s
        } else {
            self.persist(id, &p)?;
            progress(&p, now)?
        };
        Ok(state(id, &p.context, &p.card, status))
    }
}
