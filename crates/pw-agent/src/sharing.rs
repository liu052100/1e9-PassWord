//! 共享状态只在解锁期持有，外部数据库按连接隔离。
use crate::agent::{lock, meta, Agent, Caller};
use crate::error::{AgentError, AgentResult};
use crate::remote::{Remote, RemoteError};
use crate::store::{Store, VersionRow};
use crate::vault::Unlocked;
use pw_core::chrono::{DateTime, Duration, Utc};
use pw_core::encoding::{decode_b64, encode_b64, Base64Url};
use pw_core::keys::GroupKey;
use pw_core::model::{new_id, Item, SecretString, Sensitivity};
use pw_core::record::{key_record_id, next_version, RecordKind as Kind};
use pw_core::share::*;
use pw_core::uuid::Uuid;
use pw_proto::api::{
    self, ErrorCode, InviteState, MemberStatus, OwnedShare, PendingClaim, PutVersionRequest,
    ShareClaim,
};
use pw_proto::local::*;
use reqwest::Method;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
mod join;
mod member;
mod movement;
pub(crate) mod owner;

#[derive(Default)]
pub(crate) struct Shares {
    pub owned: Vec<OwnedShare>,
    pub claim_rollback: bool,
    pub devices: HashMap<Uuid, String>,
    pub known: HashMap<Uuid, bool>,
    pub links: HashMap<Uuid, member::Cache>,
    pub unavailable: HashMap<Uuid, SharedGroupStatus>,
    previews: HashMap<Uuid, join::Preview>,
    retry: HashMap<Uuid, (u8, DateTime<Utc>)>,
}
pub(crate) fn rollback() -> AgentError {
    AgentError::new(
        LocalErrorCode::RollbackDetected,
        "共享记录校验失败，可能被替换或回滚",
    )
}
fn conflict() -> AgentError {
    AgentError::new(LocalErrorCode::Conflict, "共享状态已变化，请刷新后重试")
}
pub(crate) fn reunlock() -> AgentError {
    AgentError::new(LocalErrorCode::ReunlockRequired, "钥匙包已更新，请重新解锁")
}
pub(crate) fn keyset_error(e: RemoteError) -> AgentError {
    if matches!(
        e,
        RemoteError::VersionConflict(_) | RemoteError::Api { status: 409, .. }
    ) {
        reunlock()
    } else {
        e.into()
    }
}
fn rotating() -> AgentError {
    AgentError::new(
        LocalErrorCode::GroupRotating,
        "正在换钥匙，本组暂时不能写入",
    )
}
pub(crate) fn owner_required() -> AgentError {
    AgentError::denied(DeniedReason::OwnerRequired, "该操作仅限分组主人")
}
fn read_only() -> AgentError {
    AgentError::denied(DeniedReason::ShareReadOnly, "共享分组只读")
}
fn invalid_mode() -> AgentError {
    AgentError::wrong_mode("请先用 pw server connect 连接支持共享的服务器")
}
fn latest(db: &Store, id: Uuid) -> AgentResult<VersionRow> {
    db.latest(id)?.ok_or_else(rollback)
}
fn member_path(g: Uuid, m: Uuid) -> String {
    format!("/v1/shares/{g}/members/{m}")
}
fn invite_path(inv: Uuid) -> String {
    format!("/v1/shares/invites/{inv}")
}
fn owner(u: &Unlocked) -> AgentResult<&OwnerSign> {
    u.owner.as_ref().ok_or_else(reunlock)
}
fn shared(g: &OwnedShare) -> bool {
    g.rotation_id.is_some()
        || g.has_invite
        || !g.invites.is_empty()
        || !g.pending.is_empty()
        || g.members.iter().any(|m| m.status == MemberStatus::Active)
}
impl Shares {
    pub fn waiting(&self, g: Uuid, now: DateTime<Utc>) -> bool {
        self.retry.get(&g).is_some_and(|(_, at)| *at > now)
    }
    pub fn retry_later(&mut self, g: Uuid, now: DateTime<Utc>) {
        let step = self.retry.get(&g).map_or(0, |(n, _)| (*n + 1).min(6));
        self.retry
            .insert(g, (step, now + Duration::seconds(5 << step)));
    }
    pub fn reset_retry(&mut self, g: Uuid) {
        self.retry.remove(&g);
    }
}
impl Unlocked {
    pub fn remember_shares(&mut self, db: &Store, groups: Vec<OwnedShare>) -> AgentResult<()> {
        let known = groups
            .iter()
            .filter(|g| shared(g))
            .map(|g| (g.group_id, g.rotation_id.is_some()))
            .collect::<HashMap<_, _>>();
        if known != self.shares.known {
            db.meta_set_json("owned_shared", &known)?;
            self.shares.known = known;
        }
        self.shares.owned = groups;
        Ok(())
    }
    pub fn shared(&self, g: Uuid) -> bool {
        self.shares.links.contains_key(&g)
            || self.shares.known.contains_key(&g)
            || self
                .shares
                .owned
                .iter()
                .any(|s| s.group_id == g && shared(s))
    }
    pub fn source(&self, g: Uuid) -> Option<SharedFrom> {
        self.shares.links.get(&g).map(|l| SharedFrom {
            link_id: l.status.link_id,
            owner_name: l.link.owner_name.clone(),
            role: l.status.role,
            rotating: l.status.rotating,
        })
    }
    pub fn database<'a>(&'a self, db: &'a Store, g: Uuid) -> &'a Store {
        self.shares.links.get(&g).map_or(db, |l| &l.db)
    }
    pub fn account_for(&self, g: Uuid) -> Uuid {
        self.shares
            .links
            .get(&g)
            .map_or(self.account_id(), |l| l.link.account_id)
    }
    pub fn check_write(&self, g: Uuid) -> AgentResult<()> {
        if let Some(l) = self.shares.links.get(&g) {
            if l.status.role == Role::Read {
                return Err(read_only());
            }
            if l.status.rotating {
                return Err(rotating());
            }
            if l.leaving {
                return Err(conflict());
            }
        }
        if self.shares.known.get(&g) == Some(&true)
            || self
                .shares
                .owned
                .iter()
                .any(|s| s.group_id == g && s.rotation_id.is_some())
        {
            return Err(rotating());
        }
        Ok(())
    }
    pub fn check_item(&self, g: Uuid, prev: Option<&Item>, it: &Item) -> AgentResult<()> {
        self.check_write(g)?;
        if self.shares.links.contains_key(&g) {
            let high = prev.map_or(self.group(g)?.group.default_sensitivity, |p| p.sensitivity)
                == Sensitivity::High;
            if it.purged
                || high && it.sensitivity != Sensitivity::High
                || it.ai_readable && !prev.is_some_and(|p| p.ai_readable)
            {
                return Err(owner_required());
            }
        }
        Ok(())
    }
    pub fn require_owner(&self, g: Uuid) -> AgentResult<()> {
        if self.shares.links.contains_key(&g) {
            return Err(owner_required());
        }
        self.group(g).map(drop)
    }
}
impl Agent {
    pub(crate) async fn sharing_request(
        &self,
        caller: &Caller,
        r: Request,
    ) -> AgentResult<Response> {
        let epoch = self.epoch();
        let action = r.name();
        let _guard = self.share_gate.lock().await;
        self.check_epoch(epoch)?;
        let result = match r {
            Request::ShareJoin(r) => self.join_share(r).await.map(Response::ShareJoinState),
            Request::ShareJoinStatus(r) => self
                .poll_join(r.join_id, false, false)
                .await
                .map(Response::ShareJoinState),
            Request::ShareJoins => self
                .joins()
                .await
                .map(|joins| Response::ShareJoins { joins }),
            Request::ShareLeave(r) => self.leave(caller, r).await.map(|_| Response::Ok),
            _ => {
                let _sync = self.sync_gate.lock().await;
                self.check_epoch(epoch)?;
                self.owner_request(caller, r).await
            }
        };
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            if result.is_ok() {
                LogOutcome::Allowed
            } else {
                LogOutcome::Failed
            },
            Some(action.into()),
        );
        self.check_epoch(epoch)?;
        result
    }
}

pub(crate) fn validate_record(
    u: &Unlocked,
    db: &Store,
    c: &api::Change,
    groups: &[OwnedShare],
) -> AgentResult<()> {
    if c.purged {
        return Ok(());
    }
    match c.kind {
        Kind::GroupShare | Kind::ShareInvite | Kind::ShareLink
            if c.trashed || !c.blob_ids.is_empty() =>
        {
            return Err(rollback())
        }
        Kind::ShareInvite => {
            let v = open_invite(&u.amk, u.account_id(), c.record_id, c.ciphertext.as_bytes())
                .map_err(|_| rollback())?;
            if c.version != 1 || c.group_id != v.group_id {
                return Err(rollback());
            }
        }
        Kind::ShareLink => {
            if c.group_id != c.record_id {
                return Err(rollback());
            }
            if c.version == 2 && db.meta_get(&format!("forced:{}", c.record_id))?.is_some() {
                let local = latest(db, c.record_id)?;
                open_link(&u.amk, u.account_id(), c.record_id, 2, &local.ciphertext)
                    .map_err(|_| rollback())?;
            }
            open_link(
                &u.amk,
                u.account_id(),
                c.record_id,
                c.version,
                c.ciphertext.as_bytes(),
            )
            .map_err(|_| rollback())?;
        }
        _ => {}
    }
    if groups
        .iter()
        .any(|g| g.members.iter().any(|m| m.member_id == c.device_id))
    {
        if !matches!(c.kind, Kind::Item | Kind::ItemKey) {
            return Err(rollback());
        }
        if c.kind == Kind::Item {
            let keys = u.group_keys(db, c.group_id)?;
            protect(db, u.account_id(), &keys, c, false)?;
        }
    }
    Ok(())
}
fn protect(
    db: &Store,
    account: Uuid,
    keys: &[GroupKey],
    c: &api::Change,
    snapshot: bool,
) -> AgentResult<()> {
    if c.purged {
        return Ok(());
    }
    let row = crate::sync::row_from_change(c);
    let item = crate::vault::open_with_history(db, account, keys, &row)?;
    if item.purged {
        return Err(rollback());
    }
    let (high, private) = if let Some(prev) = db.version(c.record_id, c.version - 1)? {
        let it = crate::vault::restrict(
            db,
            &prev,
            crate::vault::open_with_history(db, account, keys, &prev)?,
        )?;
        (it.sensitivity == Sensitivity::High, !it.ai_readable)
    } else if snapshot && c.version > 1 {
        (true, true)
    } else {
        let r = latest(db, c.group_id)?;
        let group = keys
            .iter()
            .rev()
            .find_map(|k| {
                pw_core::keys::open_group(k, account, c.group_id, r.version, &r.ciphertext).ok()
            })
            .ok_or_else(rollback)?;
        (group.default_sensitivity == Sensitivity::High, true)
    };
    if high && item.sensitivity != Sensitivity::High || private && item.ai_readable {
        tracing::warn!("共享条目 {} 的安全设置被放宽，已保留限制", c.record_id);
        db.meta_set_json(
            &format!("restrict:{}:{}", c.record_id, c.version),
            &(high, private),
        )?;
    }
    Ok(())
}
