//! 记录：服务端（或本地模式下的本机存储）里的一条带版本的密文。
//!
//! 普通记录和分组共享记录共用下列编号约定。
//!
//! # 记录编号
//!
//! | 种类 | record_id | group_id |
//! |---|---|---|
//! | `group` | 分组编号 | 分组编号（就是它自己） |
//! | `group_key` | [`key_record_id`]`(分组编号)` | 分组编号 |
//! | `item` | 条目编号 | 所属分组编号 |
//! | `item_key` | [`key_record_id`]`(条目编号)` | 所属分组编号 |
//! | `group_share` | 成员编号 | 共享分组编号 |
//! | `share_invite` | 邀请编号 | 共享分组编号 |
//! | `share_link` | 连接编号 | 连接编号 |
//!
//! 钥匙记录的编号由主人的编号确定性地算出来，这样拿到条目编号就能找到它的钥匙记录。
//!
//! # 版本号
//!
//! 每条记录的版本号从 1 开始，每次写入 +1。同步模式下由服务端检查；本地模式下由本机按同样的规则分配
//! （新版本 = 当前最新 + 1）。客户端记下每条记录见过的最大版本号，收到更小的就拒绝（防回滚）。
//!
//! # 回收站
//!
//! 放进回收站 = 给 `item` **和**它的 `item_key` 各写一个 `trashed: true` 的新版本（钥匙记录的密文原样
//! 重写即可），这样满 30 天清理时两条一起删，不会留下孤儿钥匙。恢复时两条都写回 `trashed: false`。

use crate::{Error, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// 记录种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    /// 分组内容
    Group,
    /// 分组钥匙（用 AMK 包装）
    GroupKey,
    /// 条目内容
    Item,
    /// 条目钥匙（用 GK 包装）
    ItemKey,
    /// 给成员的签名信封
    GroupShare,
    /// 主人的邀请
    ShareInvite,
    /// 成员的共享连接
    ShareLink,
}

impl RecordKind {
    /// JSON 里的写法。
    pub fn as_str(self) -> &'static str {
        match self {
            RecordKind::Group => "group",
            RecordKind::GroupKey => "group_key",
            RecordKind::Item => "item",
            RecordKind::ItemKey => "item_key",
            RecordKind::GroupShare => "group_share",
            RecordKind::ShareInvite => "share_invite",
            RecordKind::ShareLink => "share_link",
        }
    }
}

impl std::fmt::Display for RecordKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 第一个版本号。
pub const FIRST_VERSION: u64 = 1;

/// 回收站保留天数。
pub const TRASH_RETENTION_DAYS: i64 = 30;

/// 钥匙记录的编号：`SHA-256("1e9pw/v1/key-record|{owner_id}")` 前 16 字节，按 UUIDv4 设好版本位。
pub fn key_record_id(owner_id: Uuid) -> Uuid {
    let h = Sha256::digest(format!("1e9pw/v1/key-record|{owner_id}").as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h[..16]);
    uuid::Builder::from_random_bytes(b).into_uuid()
}

/// 下一个版本号（当前最新 + 1；新记录传 0 得到 1）。
pub fn next_version(current: u64) -> Result<u64> {
    current
        .checked_add(1)
        .ok_or_else(|| Error::Version("版本号溢出".into()))
}

/// 防回滚：收到的版本比见过的最大版本小，就报错。
pub fn check_not_rollback(seen_max: u64, incoming: u64) -> Result<()> {
    if incoming < FIRST_VERSION {
        return Err(Error::Version("版本号从 1 开始".into()));
    }
    if incoming < seen_max {
        return Err(Error::Version(format!(
            "收到第 {incoming} 版，但本地见过第 {seen_max} 版：可能被回滚"
        )));
    }
    Ok(())
}

/// 放进回收站的记录是否已满 30 天、该彻底删除。
pub fn purge_due(trashed_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - trashed_at >= Duration::days(TRASH_RETENTION_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_record_ids() {
        let a = Uuid::from_u128(1);
        let k = key_record_id(a);
        assert_eq!(k, key_record_id(a));
        assert_ne!(k, key_record_id(Uuid::from_u128(2)));
        assert_ne!(k, a);
        assert_eq!(k.get_version_num(), 4);
    }

    #[test]
    fn versions() {
        assert_eq!(next_version(0).unwrap(), FIRST_VERSION);
        assert_eq!(next_version(4).unwrap(), 5);
        assert!(next_version(u64::MAX).is_err());
        assert!(check_not_rollback(0, 0).is_err());
        assert!(check_not_rollback(0, 1).is_ok());
        assert!(check_not_rollback(5, 5).is_ok());
        assert!(check_not_rollback(5, 6).is_ok());
        assert!(matches!(check_not_rollback(5, 4), Err(Error::Version(_))));
    }

    #[test]
    fn trash_purge() {
        let t: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        assert!(!purge_due(t, t + Duration::days(29)));
        assert!(purge_due(t, t + Duration::days(30)));
        assert_eq!(
            serde_json::to_string(&RecordKind::GroupKey).unwrap(),
            "\"group_key\""
        );
    }
}
