use super::*;
use crate::remote::HttpRemote;
use pw_core::chrono::Timelike;
use serde::{Deserialize, Serialize};

fn origin(db: &Store) -> AgentResult<String> {
    let raw = db.meta_get(meta::SERVER_URL)?.ok_or_else(invalid_mode)?;
    let url = url::Url::parse(&raw).map_err(|_| invalid_mode())?;
    let value = url.origin().ascii_serialization();
    #[cfg(test)]
    if value.starts_with("http://127.0.0.1:") {
        return Ok(value.replacen("http:", "https:", 1));
    }
    if url.scheme() != "https" || raw.trim_end_matches('/') != value {
        return Err(invalid_mode());
    }
    Ok(value)
}

fn grant_history(u: &Unlocked, db: &Store, g: &OwnedShare) -> AgentResult<Vec<Grant>> {
    let mut out = Vec::new();
    let mut behind = false;
    let mut ids = HashSet::new();
    let pubkey = owner(u)?.public();
    for m in &g.members {
        if !ids.insert(m.member_id) {
            return Err(rollback());
        }
        let start = out.len();
        for row in db.versions(m.member_id)? {
            if row.group_id != g.group_id || row.kind != Kind::GroupShare {
                return Err(rollback());
            }
            let ctx = GrantContext {
                account_id: u.account_id(),
                group_id: g.group_id,
                member_id: m.member_id,
                version: row.version,
            };
            let v = verify_group_share(&pubkey, &ctx, &row.ciphertext).map_err(|_| rollback())?;
            check_grant_change(out[start..].last(), &v).map_err(|_| rollback())?;
            out.push(v);
        }
        let Some(last) = out[start..].last() else {
            behind = true;
            continue;
        };
        if last.context.version > m.share_version || last.recipient.member_name != m.member_name {
            return Err(rollback());
        }
        if last.context.version < m.share_version {
            behind = true;
            continue;
        }
        match last.role {
            GrantRole::Active(role)
                if role == m.role
                    && (m.status == MemberStatus::Active || g.rotation_id.is_some()) =>
            {
                if last.gk_version != g.gk_version {
                    if last.gk_version > g.gk_version
                        || db
                            .record(key_record_id(g.group_id))?
                            .is_some_and(|r| r.seen_max >= g.gk_version)
                    {
                        return Err(rollback());
                    }
                    behind = true;
                }
            }
            GrantRole::Revoked if m.status != MemberStatus::Active => {}
            _ => return Err(rollback()),
        }
    }
    if behind {
        return Err(conflict());
    }
    Ok(out)
}
fn current_grant(u: &Unlocked, db: &Store, g: &OwnedShare, id: Uuid) -> AgentResult<Grant> {
    grant_history(u, db, g)?
        .into_iter()
        .rev()
        .find(|v| v.context.member_id == id)
        .ok_or_else(conflict)
}
// 只比较会改变授权校验依据的字段，成员轮询更新 last_sync_at 不应导致重拉。
pub(crate) fn same_roster(before: &[OwnedShare], after: &[OwnedShare]) -> bool {
    before.len() == after.len()
        && before.iter().all(|b| {
            after.iter().any(|a| {
                a.group_id == b.group_id
                    && a.gk_version == b.gk_version
                    && a.rotation_id == b.rotation_id
                    && a.members.len() == b.members.len()
                    && a.members.iter().all(|m| {
                        b.members.iter().any(|n| {
                            m.member_id == n.member_id
                                && m.share_version == n.share_version
                                && m.status == n.status
                                && m.role == n.role
                                && m.member_name == n.member_name
                        })
                    })
            })
        })
}
// 即使名单在变化，两份名单都不能低于拉取前已验证的版本。
pub(crate) fn check_roster_floor(db: &Store, groups: &[OwnedShare]) -> AgentResult<()> {
    for row in db.records_of_kind(Kind::GroupShare)? {
        if !groups.iter().any(|g| {
            g.group_id == row.group_id
                && g.members
                    .iter()
                    .any(|m| m.member_id == row.record_id && m.share_version >= row.seen_max)
        }) {
            return Err(rollback());
        }
    }
    for g in groups {
        if db
            .record(key_record_id(g.group_id))?
            .is_some_and(|r| r.seen_max > g.gk_version)
        {
            return Err(rollback());
        }
    }
    Ok(())
}
pub(crate) fn validate_owner(u: &Unlocked, db: &Store, groups: &[OwnedShare]) -> AgentResult<()> {
    check_roster_floor(db, groups)?;
    let mut behind = false;
    for g in groups {
        if shared(g)
            && db
                .record(key_record_id(g.group_id))?
                .is_none_or(|r| r.latest != g.gk_version)
        {
            behind = true;
        }
        if !g.members.is_empty() {
            if let Err(e) = grant_history(u, db, g) {
                if e.code() != Some(&LocalErrorCode::Conflict) {
                    return Err(e);
                }
                behind = true;
            }
        }
    }
    if behind {
        return Err(conflict());
    }
    Ok(())
}
struct Verified {
    request: api::RevealClaimRequest,
    code: SecretString,
    recipient: Recipient,
    failures: u8,
}
fn verify_pending(
    u: &Unlocked,
    db: &Store,
    g: Uuid,
    p: &PendingClaim,
) -> AgentResult<Option<Verified>> {
    let pin = format!("claim:{}", p.inv);
    let Some(row) = db.latest(p.inv)? else {
        if db.meta_get(&pin)?.is_some() {
            return Err(rollback());
        }
        return Ok(None);
    };
    if row.kind != Kind::ShareInvite || row.version != 1 || row.group_id != g {
        return Err(rollback());
    }
    let inv =
        open_invite(&u.amk, u.account_id(), p.inv, &row.ciphertext).map_err(|_| rollback())?;
    if inv.group_id != g
        || inv.role != p.role
        || inv.expires_at != p.expires_at
        || inv.card_hash != card_hash(p.owner_card.as_bytes())
    {
        return Err(rollback());
    }
    let keys = derive_invite(&inv.secret, p.inv)?;
    let ctx = InviteContext {
        account_id: u.account_id(),
        inv: p.inv,
        group_id: g,
        expires_at: inv.expires_at,
        role: inv.role,
    };
    let card =
        open_card(&keys, &ctx, &origin(db)?, p.owner_card.as_bytes()).map_err(|_| rollback())?;
    let c = &p.claim;
    let claim = Claim {
        recipient: Recipient {
            member_id: c.member_id,
            member_name: c.member_name.clone(),
            member_sign: c.member_sign,
            member_enc: c.member_enc,
        },
        token_hash: c.token_hash,
        signature: c.signature,
        mac: c.mac,
    };
    if db
        .meta_json::<ShareClaim>(&pin)?
        .is_some_and(|old| old != *c)
    {
        return Err(rollback());
    }
    // 首次遇到无效申请只能拒绝，已固定的申请被换则必须报警。
    verify_claim(&keys, &ctx, &claim).map_err(|_| AgentError::invalid("申请校验失败"))?;
    let reveal =
        reveal_claim(owner(u)?, &keys, &ctx, &card, &claim, &inv.nonce).map_err(|_| rollback())?;
    let request = api::RevealClaimRequest {
        member_id: c.member_id,
        signature: c.signature,
        nonce: reveal.nonce,
        owner_signature: reveal.owner_signature,
    };
    if p.reveal.as_ref().is_some_and(|r| r != &request) {
        return Err(rollback());
    }
    let code = verification_code(&inv.secret, &ctx, &card, &claim, &reveal)?;
    let key = format!("failures:{}", p.inv);
    let failures = db
        .meta_json::<u8>(&key)?
        .unwrap_or_default()
        .max(p.failed_attempts);
    db.atomic(|| {
        db.meta_set_json(&pin, c)?;
        db.meta_set_json(&key, &failures)
    })?;
    Ok(Some(Verified {
        request,
        code,
        recipient: claim.recipient,
        failures,
    }))
}

fn recipients(g: &OwnedShare) -> Vec<api::ShareMember> {
    let mut v: Vec<_> = g
        .members
        .iter()
        .filter(|m| m.status == MemberStatus::Active)
        .cloned()
        .collect();
    v.sort_by_key(|m| m.member_id);
    for m in &mut v {
        m.last_sync_at = None;
    }
    v
}
fn needs_confirmation(db: &Store, g: &OwnedShare) -> AgentResult<bool> {
    Ok(g.rotation_id.is_some() && db.meta_get(&format!("known:{}", g.group_id))?.is_none())
}
fn group(l: &[OwnedShare], id: Uuid) -> AgentResult<&OwnedShare> {
    l.iter().find(|g| g.group_id == id).ok_or_else(conflict)
}
fn pending(g: &OwnedShare, m: Uuid) -> AgentResult<&PendingClaim> {
    g.pending
        .iter()
        .find(|p| p.claim.member_id == m)
        .ok_or_else(conflict)
}
fn grant_body(
    u: &Unlocked,
    g: &OwnedShare,
    recipient: Recipient,
    base_version: u64,
    role: Role,
    rng: &mut crate::vault::AgentRng,
) -> AgentResult<api::ShareGrant> {
    let ctx = GrantContext {
        account_id: u.account_id(),
        group_id: g.group_id,
        member_id: recipient.member_id,
        version: next_version(base_version)?,
    };
    let grant = Grant {
        context: ctx,
        recipient,
        role: GrantRole::Active(role),
        gk_version: g.gk_version,
    };
    let ciphertext = Base64Url::new(seal_group_share(
        owner(u)?,
        &grant,
        &u.group(g.group_id)?.gk,
        rng,
    )?);
    Ok(api::ShareGrant {
        role,
        gk_version: g.gk_version,
        base_version,
        ciphertext,
    })
}
fn equal_code(a: &str, b: &str) -> bool {
    // 六位 ASCII 一次整数比较，避免按首个不同字符提前返回。
    fn word(s: &str) -> u64 {
        let mut bytes = [0; 8];
        bytes[..6].copy_from_slice(s.as_bytes());
        u64::from_le_bytes(bytes)
    }
    a.len() == 6 && b.len() == 6 && a.bytes().all(|c| c.is_ascii_digit()) && word(a) == word(b)
}

impl Agent {
    pub(crate) async fn negotiate(&self, remote: &dyn Remote) -> AgentResult<bool> {
        let enabled = remote.http()?.supports_sharing().await?;
        let db = lock(&self.store);
        if enabled && db.meta_get("share_v1")?.is_none() {
            db.atomic(|| {
                db.meta_set(meta::CURSOR, "0")?;
                db.enqueue_local_links()?;
                db.meta_set("share_v1", "1")
            })?;
        } else if !enabled && db.meta_get("share_v1")?.is_some() {
            return Err(AgentError::new(
                LocalErrorCode::ServerError,
                "服务端不再支持共享，已暂停写入，请检查版本",
            ));
        }
        Ok(enabled)
    }
    pub(crate) async fn owned(&self, remote: &dyn Remote) -> AgentResult<Vec<OwnedShare>> {
        Ok(remote
            .http()?
            .get::<api::ListSharesResponse>("/v1/shares")
            .await?
            .groups)
    }
    async fn frozen(&self, remote: &dyn Remote) -> AgentResult<Vec<OwnedShare>> {
        let (_, after) = self.pull(remote, true).await?;
        let mut st = lock(&self.state);
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        let db = lock(&self.store);
        u.remember_shares(&db, after.clone())?;
        for g in &after {
            if g.rotation_id.is_none() && g.members.iter().any(|m| m.status == MemberStatus::Active)
            {
                db.meta_set(&format!("known:{}", g.group_id), "1")?;
            }
        }
        Ok(after)
    }
    async fn enable(
        &self,
        http: &HttpRemote,
        password: Option<&SecretString>,
        epoch: u64,
    ) -> AgentResult<()> {
        let Some(password) = password else {
            return Err(AgentError::invalid("首次共享需要当前主密码"));
        };
        let (info, sk) = self.with_state(|u| Ok((u.account.clone(), u.secret_key.clone())))?;
        let base_version = info.keyset.version;
        let password = password.clone();
        let rng = self.rng.clone();
        let (fresh, identity) = tokio::task::spawn_blocking(move || {
            enable_sharing(&info, password.expose(), &sk, &mut *lock(&rng))
        })
        .await
        .map_err(|_| AgentError::internal("启用共享线程异常"))??;
        if fresh.keyset.version == base_version {
            return Err(reunlock());
        }
        self.check_epoch(epoch)?;
        http.update_keyset(
            &api::UpdateKeysetRequest {
                base_version,
                kdf: fresh.kdf,
                salt: fresh.salt,
                keyset: fresh.keyset.clone(),
            },
            true,
        )
        .await
        .map_err(keyset_error)?;
        self.accept_keyset(&fresh)?;
        let mut st = lock(&self.state);
        self.check_epoch(epoch)?;
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        u.owner = identity.owner_sign;
        lock(&self.store).meta_set("owner_pub", &encode_b64(&owner(u)?.public()))?;
        Ok(())
    }
    async fn invite(
        &self,
        caller: &Caller,
        remote: &dyn Remote,
        r: ShareInviteRequest,
    ) -> AgentResult<Response> {
        let epoch = self.epoch();
        let g = r.group_id;
        let (name, first) = self.with_state(|u| {
            u.require_owner(g)?;
            Ok((u.group(g)?.group.name.clone(), u.owner.is_none()))
        })?;
        if first && r.current_password.is_none() {
            return Err(AgentError::invalid("首次共享需要当前主密码"));
        }
        self.confirm(caller, format!("共享分组「{name}」 {g}，权限 {:?}", r.role))
            .await?;
        self.check_epoch(epoch)?;
        if first {
            self.enable(remote.http()?, r.current_password.as_ref(), epoch)
                .await?;
        }
        self.sync_guarded(false).await?;
        let (req, url, k, private) = self.with_state(|u| {
            let db = lock(&self.store);
            let mut rng = lock(&self.rng);
            let inv = new_id(&mut *rng);
            let secret = InviteSecret::generate(&mut *rng);
            let keys = derive_invite(&secret, inv)?;
            let nonce = invite_nonce(&mut *rng);
            let ctx = InviteContext {
                inv,
                account_id: u.account_id(),
                group_id: g,
                role: r.role,
                expires_at: self.now().with_nanosecond(0).ok_or_else(conflict)?
                    + Duration::hours(24),
            };
            let card = Card {
                origin: origin(&db)?,
                owner_name: r.owner_name,
                group_name: u.group(g)?.group.name.clone(),
                owner_sign_pub: owner(u)?.public(),
                commitment: commitment(inv, &nonce),
            };
            let data = seal_card(&keys, &ctx, &card, &mut *rng)?;
            let hash = card_hash(&data);
            let url = SecretString::new(format!(
                "{}/s#i={inv}&k={}&c={}",
                card.origin,
                encode_b64(secret.as_bytes()),
                encode_b64(&hash)
            ));
            let record = ShareInvite {
                inv,
                group_id: g,
                role: r.role,
                expires_at: ctx.expires_at,
                secret,
                nonce,
                card_hash: hash,
            };
            let req = api::CreateInviteRequest {
                card: api::InviteCard {
                    inv,
                    account_id: ctx.account_id,
                    group_id: g,
                    role: r.role,
                    expires_at: ctx.expires_at,
                    owner_card: Base64Url::new(data),
                },
                auth_hash: keys.auth_hash(),
                share_invite: Base64Url::new(seal_invite(
                    &u.amk,
                    ctx.account_id,
                    &record,
                    &mut *rng,
                )?),
            };
            Ok((
                req,
                url,
                latest(&db, key_record_id(g))?.version,
                !u.shared(g),
            ))
        })?;
        self.check_epoch(epoch)?;
        remote
            .http()?
            .ack(Method::POST, "/v1/shares/invites", Some(&req))
            .await?;
        if private {
            lock(&self.store).meta_set(&format!("known:{g}"), "1")?;
        }
        let groups = self.frozen(remote).await?;
        let current = group(&groups, g)?;
        if current.rotation_id.is_some() {
            self.rotate(remote, current).await?;
        }
        let groups = self.frozen(remote).await?;
        let current = group(&groups, g)?;
        if (private && current.gk_version <= k)
            || !current.invites.iter().any(|i| {
                i.inv == req.card.inv
                    && i.state == InviteState::Open
                    && i.expires_at == req.card.expires_at
                    && i.expires_at > self.now()
            })
        {
            return Err(conflict());
        }
        Ok(Response::ShareInvited(ShareInvited {
            url,
            expires_at: req.card.expires_at,
        }))
    }
    fn checked_claim(&self, group_id: Uuid, p: &PendingClaim) -> AgentResult<Option<Verified>> {
        let mut state = lock(&self.state);
        let u = state.as_mut().ok_or_else(AgentError::locked)?;
        let result = verify_pending(u, &lock(&self.store), group_id, p);
        if matches!(&result, Err(e) if e.code() == Some(&LocalErrorCode::RollbackDetected)) {
            u.shares.claim_rollback = true;
        }
        result
    }
    async fn describe(&self, remote: &dyn Remote, groups: &[OwnedShare]) -> AgentResult<ShareList> {
        let epoch = self.epoch();
        let mut claim_rollback = false;
        let mut out = vec![];
        for g in groups {
            let mut s = ShareGroup {
                group_id: g.group_id,
                rotation_id: g.rotation_id,
                blocked_item_id: None,
                invites: g.invites.clone(),
                awaiting_invites: vec![],
                confirm_recipients: None,
                members: g.members.clone(),
                pending: vec![],
            };
            if let Some(id) = g.rotation_id {
                let db = lock(&self.store);
                s.blocked_item_id = db.meta_json(&format!("blocked:{id}"))?;
                if needs_confirmation(&db, g)? {
                    s.confirm_recipients = Some(recipients(g));
                }
            }
            for p in &g.pending {
                let v = match self.checked_claim(g.group_id, p) {
                    Ok(Some(v)) => v,
                    Ok(None) => {
                        s.awaiting_invites.push(p.inv);
                        continue;
                    }
                    Err(e)
                        if matches!(
                            e.code(),
                            Some(LocalErrorCode::Locked | LocalErrorCode::ReunlockRequired)
                        ) =>
                    {
                        return Err(e)
                    }
                    Err(e) => {
                        claim_rollback |= e.code() == Some(&LocalErrorCode::RollbackDetected);
                        tracing::warn!("申请 {} 校验失败，只允许拒绝", p.claim.member_id);
                        s.pending.push(SharePending {
                            member_id: p.claim.member_id,
                            member_name: "申请校验失败".into(),
                            role: p.role,
                            expires_at: p.expires_at,
                            status: PendingStatus::RejectOnly,
                        });
                        continue;
                    }
                };
                let status = if v.failures >= 5 {
                    PendingStatus::RejectOnly
                } else if p.reveal.is_some() {
                    PendingStatus::Ready
                } else {
                    let reveal = async {
                        remote
                            .http()?
                            .ack(
                                Method::PUT,
                                &format!("{}/reveal", invite_path(p.inv)),
                                Some(&v.request),
                            )
                            .await
                    }
                    .await;
                    match reveal {
                        Ok(()) => PendingStatus::Ready,
                        Err(_) => {
                            tracing::warn!("申请 {} 尚未公布，稍后重试", p.claim.member_id);
                            PendingStatus::WaitingReveal
                        }
                    }
                };
                s.pending.push(SharePending {
                    member_id: p.claim.member_id,
                    member_name: p.claim.member_name.clone(),
                    role: p.role,
                    expires_at: p.expires_at,
                    status,
                });
            }
            out.push(s);
        }
        let mut state = lock(&self.state);
        self.check_epoch(epoch)?;
        let u = state.as_mut().ok_or_else(AgentError::locked)?;
        u.shares.claim_rollback = claim_rollback;
        Ok(ShareList {
            groups: out,
            sharing_enabled: u.owner.is_some(),
        })
    }
    async fn approve(
        &self,
        caller: &Caller,
        remote: &dyn Remote,
        g: &OwnedShare,
        r: ShareApproveRequest,
    ) -> AgentResult<()> {
        let epoch = self.epoch();
        let p = pending(g, r.member_id)?;
        let v = self.checked_claim(g.group_id, p)?.ok_or_else(conflict)?;
        if v.failures >= 5 {
            return Err(AgentError::invalid("核对码已错五次，只能拒绝并重新邀请"));
        }
        if p.reveal.is_none() || p.expires_at <= self.now() || g.rotation_id.is_some() {
            return Err(conflict());
        }
        let path = member_path(g.group_id, r.member_id);
        if !equal_code(r.code.expose(), v.code.expose()) {
            lock(&self.store).meta_set_json(&format!("failures:{}", p.inv), &(v.failures + 1))?;
            remote
                .http()?
                .ack::<()>(Method::POST, &format!("{path}/wrong-code"), None)
                .await?;
            return Err(AgentError::invalid(if v.failures == 4 {
                "核对码已错五次，只能拒绝并重新邀请"
            } else {
                "核对码错误"
            }));
        }
        self.confirm(
            caller,
            format!(
                "批准 {}（{}）加入分组 {}，权限 {:?}",
                v.recipient.member_name, r.member_id, g.group_id, p.role
            ),
        )
        .await?;
        self.check_epoch(epoch)?;
        let fresh = self.frozen(remote).await?;
        let current = group(&fresh, g.group_id)?;
        let fresh_claim = pending(current, r.member_id)?;
        let checked = self
            .checked_claim(g.group_id, fresh_claim)?
            .ok_or_else(conflict)?;
        if fresh_claim != p
            || checked.failures != v.failures
            || checked.request != v.request
            || current.gk_version != g.gk_version
            || current.rotation_id.is_some()
            || self.now() >= p.expires_at
        {
            return Err(conflict());
        }
        let body = self.with_state(|u| {
            grant_body(
                u,
                current,
                checked.recipient,
                0,
                p.role,
                &mut lock(&self.rng),
            )
        })?;
        remote
            .http()?
            .ack(Method::POST, &format!("{path}/approve"), Some(&body))
            .await?;
        self.frozen(remote).await?;
        Ok(())
    }
    pub(super) async fn owner_request(&self, caller: &Caller, r: Request) -> AgentResult<Response> {
        let epoch = self.epoch();
        let gid = match &r {
            Request::ShareInvite(r) => Some(r.group_id),
            Request::ShareInviteCancel(r) => Some(r.group_id),
            Request::ShareApprove(r) => Some(r.group_id),
            Request::ShareSetRole(r) => Some(r.group_id),
            Request::ShareReject(r) | Request::ShareRemove(r) => Some(r.group_id),
            Request::ShareRotation(r) => Some(r.group_id),
            _ => None,
        };
        if let Some(g) = gid {
            self.with_state(|u| u.require_owner(g))?;
        }
        if self.mode() != Some(Mode::Sync) {
            return Err(invalid_mode());
        }
        let remote = self.remote()?;
        let remote = remote.as_ref();
        if !self.negotiate(remote).await? {
            return Err(invalid_mode());
        }
        self.refresh_keyset(remote).await?;
        if let Request::ShareInvite(r) = r {
            return self.invite(caller, remote, r).await;
        }
        let groups = self.frozen(remote).await?;
        let http = remote.http()?;
        if matches!(r, Request::ShareList) {
            return self
                .describe(remote, &groups)
                .await
                .map(Response::ShareList);
        }
        let g = group(&groups, gid.ok_or_else(conflict)?)?;
        let id = g.group_id;
        match r {
            Request::ShareInviteCancel(r) => {
                let Some(invite) = g.invites.iter().find(|i| i.inv == r.inv) else {
                    return Err(AgentError::new(
                        LocalErrorCode::Conflict,
                        "邀请已领取或过期，请改为拒绝申请",
                    ));
                };
                http.ack::<()>(Method::DELETE, &invite_path(r.inv), None)
                    .await?;
                if let (InviteState::Preparing, Some(task)) = (invite.state, g.rotation_id) {
                    clear_batch(&lock(&self.store), task)?;
                }
            }
            Request::ShareApprove(r) => self.approve(caller, remote, g, r).await?,
            Request::ShareReject(r) => {
                pending(g, r.member_id)?;
                http.ack::<()>(
                    Method::POST,
                    &format!("{}/reject", member_path(id, r.member_id)),
                    None,
                )
                .await?;
            }
            Request::ShareSetRole(ShareSetRoleRequest { member_id, .. })
            | Request::ShareRemove(ShareMemberRequest { member_id, .. }) => {
                let next = if let Request::ShareSetRole(s) = r {
                    Some(s.role)
                } else {
                    None
                };
                let mut grant =
                    self.with_state(|u| current_grant(u, &lock(&self.store), g, member_id))?;
                if !g
                    .members
                    .iter()
                    .any(|m| m.member_id == member_id && m.status == MemberStatus::Active)
                    || next.is_some_and(|role| grant.role == GrantRole::Active(role))
                {
                    return Err(conflict());
                }
                if next != Some(Role::Read) {
                    let action = if next.is_none() {
                        "移除"
                    } else {
                        "授予编辑权限"
                    };
                    self.confirm(
                        caller,
                        format!(
                            "分组 {id} {action} {}（{member_id}）",
                            grant.recipient.member_name
                        ),
                    )
                    .await?;
                    self.check_epoch(epoch)?;
                    let fresh = self.frozen(remote).await?;
                    let current = group(&fresh, id)?;
                    if current.rotation_id != g.rotation_id
                        || self.with_state(|u| {
                            current_grant(u, &lock(&self.store), current, member_id)
                        })? != grant
                    {
                        return Err(conflict());
                    }
                }
                let path = member_path(id, member_id);
                let base_version = grant.context.version;
                if let Some(role) = next {
                    let body = self.with_state(|u| {
                        grant_body(
                            u,
                            g,
                            grant.recipient,
                            base_version,
                            role,
                            &mut lock(&self.rng),
                        )
                    })?;
                    http.ack(Method::PUT, &format!("{path}/role"), Some(&body))
                        .await?;
                } else {
                    grant.context.version = next_version(base_version)?;
                    grant.role = GrantRole::Revoked;
                    let data = self.with_state(|u| Ok(sign_revocation(owner(u)?, &grant)?))?;
                    http.ack(
                        Method::DELETE,
                        &path,
                        Some(&api::ShareRevocation {
                            base_version,
                            gk_version: g.gk_version,
                            ciphertext: Base64Url::new(data),
                        }),
                    )
                    .await?;
                    self.notify.notify_one();
                }
            }
            Request::ShareRotation(r) => self.rotation_action(caller, remote, g, r).await?,
            _ => return Err(conflict()),
        }
        self.frozen(remote).await?;
        Ok(Response::Ok)
    }
}

#[derive(Serialize, Deserialize)]
struct Batch {
    id: Uuid,
    records: Vec<(Uuid, PutVersionRequest)>,
}
fn batch_path(g: Uuid, task: Uuid, id: Uuid) -> String {
    format!("/v1/shares/{g}/rotations/{task}/batches/{id}")
}
fn clear_batch(db: &Store, id: Uuid) -> AgentResult<()> {
    for key in ["batch", "blocked", "abort"] {
        db.meta_del(&format!("{key}:{id}"))?;
    }
    Ok(())
}
// 冻结点只包含已提交的版本。离线修改由拉取提交结果时的冲突处理重封。
fn confirmed(db: &Store, id: Uuid) -> AgentResult<VersionRow> {
    let v = db.record(id)?.ok_or_else(rollback)?.seen_max;
    db.version(id, v)?.ok_or_else(rollback)
}
fn prepare(
    u: &Unlocked,
    db: &Store,
    g: &OwnedShare,
    task: Uuid,
    rng: &mut crate::vault::AgentRng,
) -> AgentResult<Batch> {
    let id = g.group_id;
    let account = u.account_id();
    let mut batch = Batch {
        id: new_id(rng),
        records: Vec::new(),
    };
    let mut add = |rid: Uuid, kind: Kind, data: Vec<u8>| -> AgentResult<()> {
        let row = confirmed(db, rid)?;
        if row.kind != kind || row.group_id != id {
            return Err(conflict());
        }
        batch.records.push((
            rid,
            PutVersionRequest {
                kind,
                group_id: id,
                base_version: row.version,
                version: next_version(row.version)?,
                ciphertext: Base64Url::new(data),
                trashed: row.trashed,
                blob_ids: row.blob_ids,
                purged: false,
            },
        ));
        Ok(())
    };
    let mut history = grant_history(u, db, g)?;
    let mut roster = Vec::new();
    for m in &g.members {
        let mid = m.member_id;
        if m.status == MemberStatus::Active {
            roster.push((mid, m.role));
            continue;
        }
        let mut v = history
            .iter()
            .rev()
            .find(|v| v.context.member_id == mid)
            .ok_or_else(rollback)?
            .clone();
        if v.role == GrantRole::Revoked {
            continue;
        }
        v.context.version = next_version(v.context.version)?;
        v.role = GrantRole::Revoked;
        let data = sign_revocation(owner(u)?, &v)?;
        if verify_group_share(&owner(u)?.public(), &v.context, &data)? != v {
            return Err(rollback());
        }
        add(mid, Kind::GroupShare, data)?;
        history.push(v);
    }
    let active = rotation_recipients(account, id, g.gk_version, &history, &roster)
        .map_err(|_| rollback())?;
    let row = confirmed(db, id)?;
    let plain = u.open_group_row(db, &row)?;
    let (gk, wrap, data) = rotate_group(&u.amk, account, id, row.version, &plain, rng)?;
    add(key_record_id(id), Kind::GroupKey, wrap)?;
    for mut grant in active.into_iter().cloned() {
        grant.context.version = next_version(grant.context.version)?;
        grant.gk_version = next_version(g.gk_version)?;
        add(
            grant.context.member_id,
            Kind::GroupShare,
            seal_group_share(owner(u)?, &grant, &gk, rng)?,
        )?;
    }
    add(id, Kind::Group, data)?;
    let mut items = db.records_of_kind(Kind::Item)?;
    items.sort_by_key(|r| r.record_id);
    for rec in items.into_iter().filter(|r| r.seen_max > 0 && !r.purged) {
        let rid = rec.record_id;
        let row = confirmed(db, rid)?;
        if row.group_id != id {
            continue;
        }
        let open = || -> AgentResult<Item> {
            let wrap = confirmed(db, key_record_id(rid))?;
            if wrap.group_id != id || wrap.trashed != row.trashed || wrap.kind != Kind::ItemKey {
                return Err(rollback());
            }
            let ik = pw_core::keys::unwrap_item_key(
                &u.group(id)?.gk,
                account,
                id,
                rid,
                &wrap.ciphertext,
            )?;
            let item =
                pw_core::keys::open_item(&ik, account, id, rid, row.version, &row.ciphertext)?;
            crate::vault::restrict(db, &row, item)
        };
        let item = match open() {
            Ok(item) if item.trashed == row.trashed && item.blob_ids() == row.blob_ids => item,
            _ => {
                db.meta_set_json(&format!("blocked:{task}"), &rid)?;
                return Err(AgentError::new(
                    LocalErrorCode::RotationBlocked,
                    format!("条目 {rid} 无法解密，换钥匙暂停，请修复后重试或换设备接手"),
                ));
            }
        };
        let (wrap, data) = rotate_item(&gk, account, id, rid, row.version, &item, rng)?;
        add(key_record_id(rid), Kind::ItemKey, wrap)?;
        add(rid, Kind::Item, data)?;
    }
    Ok(batch)
}
impl Agent {
    async fn rotate(&self, remote: &dyn Remote, g: &OwnedShare) -> AgentResult<()> {
        let epoch = self.epoch();
        let id = g.rotation_id.ok_or_else(conflict)?;
        let key = format!("batch:{id}");
        let batch = self.with_state(|u| {
            let db = lock(&self.store);
            if needs_confirmation(&db, g)? {
                return Err(conflict());
            }
            if let Some(batch) = db.meta_json::<Batch>(&key)? {
                return Ok(batch);
            }
            let batch = prepare(u, &db, g, id, &mut lock(&self.rng))?;
            db.meta_set_json(&key, &batch)?;
            Ok(batch)
        })?;
        let path = batch_path(g.group_id, id, batch.id);
        for (rid, req) in &batch.records {
            self.check_epoch(epoch)?;
            remote
                .http()?
                .ack(Method::PUT, &format!("{path}/records/{rid}"), Some(req))
                .await?;
        }
        self.check_epoch(epoch)?;
        let result = remote
            .http()?
            .ack::<()>(Method::POST, &format!("{path}/commit"), None)
            .await;
        let groups = self.frozen(remote).await?;
        let current = group(&groups, g.group_id)?;
        if current.gk_version <= g.gk_version || current.rotation_id == Some(id) {
            result?;
            return Err(conflict());
        }
        let db = lock(&self.store);
        if result.is_ok() {
            for (rid, r) in batch.records {
                if db
                    .version(rid, r.version)?
                    .is_none_or(|v| v.ciphertext != r.ciphertext.as_bytes())
                {
                    return Err(rollback());
                }
            }
        }
        clear_batch(&db, id)
    }
    async fn rotation_action(
        &self,
        caller: &Caller,
        remote: &dyn Remote,
        g: &OwnedShare,
        r: ShareRotationRequest,
    ) -> AgentResult<()> {
        let epoch = self.epoch();
        let task = r.rotation_id;
        if Some(task) != g.rotation_id {
            return Err(conflict());
        }
        let key = format!("batch:{task}");
        let old = lock(&self.store).meta_json::<Batch>(&key)?;
        lock(&self.store).meta_set(&format!("abort:{task}"), "1")?;
        if let Some(batch) = old {
            remote
                .http()?
                .ack::<()>(
                    Method::DELETE,
                    &batch_path(g.group_id, task, batch.id),
                    None,
                )
                .await?;
            lock(&self.store).meta_del(&key)?;
        }
        if r.action == RotationAction::Abort {
            return Ok(());
        }
        if needs_confirmation(&lock(&self.store), g)? {
            let roster = recipients(g);
            let names = roster
                .iter()
                .map(|m| format!("{} {} {:?}", m.member_id, m.member_name, m.role))
                .collect::<Vec<_>>()
                .join("\n");
            let names = if names.is_empty() { "无人" } else { &names };
            self.confirm(
                caller,
                format!("任务 {task}，将收到新组钥匙的成员名单\n{names}"),
            )
            .await?;
            self.check_epoch(epoch)?;
            let fresh = self.frozen(remote).await?;
            let current = group(&fresh, g.group_id)?;
            if current.rotation_id != Some(task)
                || recipients(current) != roster
                || current.gk_version != g.gk_version
            {
                return Err(conflict());
            }
            lock(&self.store).meta_set(&format!("known:{}", g.group_id), "1")?;
        }
        clear_batch(&lock(&self.store), task)?;
        self.rotate(remote, g).await
    }
    pub(crate) async fn service_owner(&self, remote: &dyn Remote) -> AgentResult<()> {
        let groups = self.frozen(remote).await?;
        let mut error = self.describe(remote, &groups).await.err();
        for g in &groups {
            if let Some(id) = g.rotation_id {
                {
                    let db = lock(&self.store);
                    if needs_confirmation(&db, g)?
                        || db.meta_get(&format!("abort:{id}"))?.is_some()
                        || db.meta_get(&format!("blocked:{id}"))?.is_some()
                    {
                        continue;
                    }
                }
                if let Err(e) = self.rotate(remote, g).await {
                    error = Some(e);
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
#[tokio::test]
async fn review_rotation_rejects_zero_generation_without_recipients() {
    use crate::tests::{init_with_server, Dev, TestServer};
    let srv = TestServer::start().await;
    let a = Dev::new(519);
    init_with_server(&a, &srv).await;
    let g = a.default_group().await;
    assert!(matches!(
        a.call(Request::ShareInvite(ShareInviteRequest {
            group_id: g,
            role: Role::Read,
            owner_name: "甲".into(),
            current_password: Some(crate::tests::PASSWORD.into())
        }))
        .await,
        Response::ShareInvited(_)
    ));
    let mut state = a
        .agent
        .owned(a.agent.remote().unwrap().as_ref())
        .await
        .unwrap()
        .remove(0);
    state.gk_version = 0;
    a.agent
        .with_state(|u| {
            let result = prepare(u, &lock(&a.agent.store), &state, g, &mut lock(&a.agent.rng));
            assert!(matches!(result, Err(e) if e.code()==Some(&LocalErrorCode::RollbackDetected)));
            Ok(())
        })
        .unwrap();
}
