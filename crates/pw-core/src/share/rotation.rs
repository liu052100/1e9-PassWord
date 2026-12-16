use super::*;
use crate::keys::{self, GroupKey, ItemKey};
use crate::model::{Group, Item};
use crate::record::next_version;
use ctutils::CtEq;
use std::collections::BTreeMap;

fn rollback() -> Error {
    Error::Version("共享授权历史不连续或已被替换".into())
}

/// 对同一连接、同一记录判断是否是新版本。相同字节重试返回 false。
/// 快照可从任意正版本开始，授权首版另验，自动墓碑须单独核实。
pub fn check_share_version(seen: Option<(u64, &[u8])>, version: u64, data: &[u8]) -> Result<bool> {
    crate::record::check_not_rollback(0, version)?;
    if let Some((last, bytes)) = seen {
        if version == last && data == bytes {
            return Ok(false);
        }
        if version != next_version(last)? {
            return Err(rollback());
        }
    }
    Ok(true)
}

/// 逐条检查已验签的授权。调用前只可跳过与已保存历史逐字节相同的重放。
pub fn check_grant_change(previous: Option<&Grant>, next: &Grant) -> Result<()> {
    next.validate()?;
    let Some(prev) = previous else {
        return if next.context.version == 1 {
            Ok(())
        } else {
            Err(rollback())
        };
    };
    prev.validate()?;
    if prev.role == GrantRole::Revoked
        || prev.recipient != next.recipient
        || prev.context.account_id != next.context.account_id
        || prev.context.group_id != next.context.group_id
        || next_version(prev.context.version)? != next.context.version
    {
        return Err(rollback());
    }
    // 只可原代改权/撤销，或原权限升一代。
    if next.role != prev.role {
        if next.gk_version != prev.gk_version {
            return Err(rollback());
        }
    } else if next.gk_version != next_version(prev.gk_version)? {
        return Err(rollback());
    }
    Ok(())
}

/// history 按代升序包含该连接首次加入至上一版的全部已验 GK，每代一把。
/// 同代必须保留当前钥匙，换代不得复用任何历史钥匙。
pub fn check_group_key_change(
    previous: &Grant,
    history: &[GroupKey],
    next: &Grant,
    new: &GroupKey,
) -> Result<()> {
    check_grant_change(Some(previous), next)?;
    let current = history.last().ok_or_else(rollback)?;
    if next.role == GrantRole::Revoked {
        return Err(rollback());
    }
    if next.gk_version == previous.gk_version {
        if !bool::from(current.as_bytes().ct_eq(new.as_bytes())) {
            return Err(rollback());
        }
    } else {
        let mut reused = false;
        for key in history {
            reused |= bool::from(key.as_bytes().ct_eq(new.as_bytes()));
        }
        if reused {
            return Err(rollback());
        }
    }
    Ok(())
}

/// 输入为每位成员从首版开始的已验历史，含本批补签的撤销。输出按成员编号排序。
pub(super) fn remaining_grants(
    account: Uuid,
    group: Uuid,
    history: &[Grant],
) -> Result<Vec<&Grant>> {
    let mut latest = BTreeMap::new();
    for grant in history {
        let c = grant.context;
        if c.account_id != account || c.group_id != group {
            return Err(rollback());
        }
        check_grant_change(latest.get(&c.member_id).copied(), grant)?;
        latest.insert(c.member_id, grant);
    }
    Ok(latest
        .into_values()
        .filter(|g| g.role != GrantRole::Revoked)
        .collect())
}

/// 以本地已验历史推出收件人，要求冻结点的代号及服务端活跃名单完全相符。
/// 返回值只取签名中的身份。新设备接手仍需在封装前请人核对。
pub fn rotation_recipients<'a>(
    account: Uuid,
    group: Uuid,
    current_k: u64,
    history: &'a [Grant],
    active: &[(Uuid, Role)],
) -> Result<Vec<&'a Grant>> {
    crate::record::check_not_rollback(0, current_k)?;
    let recipients = remaining_grants(account, group, history)?;
    let roster: BTreeMap<_, _> = active.iter().copied().collect();
    if roster.len() != active.len()
        || roster.len() != recipients.len()
        || recipients.iter().any(|g| {
            g.gk_version != current_k
                || roster
                    .get(&g.context.member_id)
                    .copied()
                    .map(GrantRole::Active)
                    != Some(g.role)
        })
    {
        return Err(rollback());
    }
    Ok(recipients)
}

/// 生成新 GK，返回 GK、AMK 包装和下一版分组密文。current 只指内容版本。
pub fn rotate_group<R: CryptoRng + ?Sized>(
    amk: &AccountMasterKey,
    account: Uuid,
    group: Uuid,
    current: u64,
    plain: &Group,
    rng: &mut R,
) -> Result<(GroupKey, Vec<u8>, Vec<u8>)> {
    let version = next_version(current)?;
    let gk = GroupKey::generate(rng);
    let wrapped = keys::wrap_group_key(amk, account, group, &gk, rng);
    let data = keys::seal_group(&gk, account, group, version, plain, rng)?;
    Ok((gk, wrapped, data))
}

/// 用新 GK 包装独立生成的 IK，再封下一版原始条目（含回收站）。
pub fn rotate_item<R: CryptoRng + ?Sized>(
    gk: &GroupKey,
    account: Uuid,
    group: Uuid,
    item: Uuid,
    current: u64,
    plain: &Item,
    rng: &mut R,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if plain.purged {
        return Err(invalid());
    }
    let version = next_version(current)?;
    let ik = ItemKey::generate(rng);
    let wrapped = keys::wrap_item_key(gk, account, group, item, &ik, rng);
    let data = keys::seal_item(&ik, account, group, item, version, plain, rng)?;
    Ok((wrapped, data))
}
