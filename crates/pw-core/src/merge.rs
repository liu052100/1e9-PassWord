//! 冲突合并：两台设备同时改了同一条，挑出胜者。
//!
//! 规则：`updated_at` 较晚的胜出；相同时 `updated_by_device` 按 UUID 小写字符串字典序**较大**的胜出；
//! 两者都相同（其实是同一次修改）时选远端（不用再写一次）。结果和参数顺序无关，两台设备算出来一样。
//!
//! 胜出的内容作为新版本，以最新版本号为基础重新写入；落败的那份本来就在历史里。

use crate::model::{Group, Item};
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// 哪一边胜出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// 本地
    Local,
    /// 远端（服务端上的最新版本）
    Remote,
}

/// 按 (修改时间, 设备编号) 挑胜者。
pub fn pick_winner(local: (DateTime<Utc>, Uuid), remote: (DateTime<Utc>, Uuid)) -> Side {
    // Uuid 的 Ord 是按字节比较，和小写十六进制字符串的字典序一致。
    if local > remote {
        Side::Local
    } else {
        Side::Remote
    }
}

/// 两份条目挑胜者。
pub fn pick_item_winner(local: &Item, remote: &Item) -> Side {
    pick_winner(
        (local.updated_at, local.updated_by_device),
        (remote.updated_at, remote.updated_by_device),
    )
}

/// 两份分组挑胜者（旧数据没有时间的当作最早）。
pub fn pick_group_winner(local: &Group, remote: &Group) -> Side {
    let key = |g: &Group| {
        (
            g.updated_at.unwrap_or(DateTime::<Utc>::MIN_UTC),
            g.updated_by_device.unwrap_or(Uuid::nil()),
        )
    };
    pick_winner(key(local), key(remote))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Sensitivity;

    fn item(ts: &str, dev: u128) -> Item {
        Item::new(
            "login",
            "x",
            Sensitivity::Normal,
            ts.parse().unwrap(),
            Uuid::from_u128(dev),
        )
    }

    #[test]
    fn later_wins_then_device_order() {
        let a = item("2026-12-14T08:00:00Z", 1);
        let b = item("2026-12-14T08:00:01Z", 0);
        assert_eq!(pick_item_winner(&a, &b), Side::Remote);
        assert_eq!(pick_item_winner(&b, &a), Side::Local);

        let c = item("2026-12-14T08:00:00Z", 2);
        assert_eq!(pick_item_winner(&a, &c), Side::Remote);
        assert_eq!(pick_item_winner(&c, &a), Side::Local);
        // 完全相同选远端
        assert_eq!(pick_item_winner(&a, &a.clone()), Side::Remote);

        // UUID 比较和小写字符串字典序一致
        let x = Uuid::parse_str("0fffffff-ffff-4fff-bfff-ffffffffffff").unwrap();
        let y = Uuid::parse_str("a0000000-0000-4000-8000-000000000000").unwrap();
        assert!(x.to_string() < y.to_string() && x < y);
    }

    #[test]
    fn groups() {
        let mut g1 = Group::new("a", Sensitivity::Normal);
        let mut g2 = Group::new("b", Sensitivity::Normal);
        assert_eq!(pick_group_winner(&g1, &g2), Side::Remote);
        g1.updated_at = Some("2026-01-01T00:00:00Z".parse().unwrap());
        assert_eq!(pick_group_winner(&g1, &g2), Side::Local);
        g2.updated_at = Some("2026-01-02T00:00:00Z".parse().unwrap());
        assert_eq!(pick_group_winner(&g1, &g2), Side::Remote);
    }
}
