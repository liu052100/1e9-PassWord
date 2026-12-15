//! `pw://` 引用。
//!
//! 两种写法，三段可以各自选用：
//!
//! - 按名称：`pw://分组名/条目标题/字段显示名`
//! - 按编号：`pw://id:<分组编号>/id:<条目编号>/<字段编号>`
//!
//! 规则：
//!
//! - 名称匹配**区分大小写**，不去空白；名称里不能有 `/`（有的话请用编号）。
//! - 名称匹配到多个时报 [`Error::Ambiguous`]（有歧义）。
//! - 字段段：写 `id:<字段编号>` 只按编号找；不写前缀时先按显示名找，显示名都对不上再按编号找
//!   （所以 `pw://id:…/id:…/f_ab12cd34` 这种全编号写法也能用）。
//! - 在回收站里的条目不参与匹配。

use crate::model::{Field, Item};
use crate::{Error, RefPart, Result};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// 引用前缀。
pub const SCHEME: &str = "pw://";
/// 编号前缀。
pub const ID_PREFIX: &str = "id:";

/// 分组 / 条目的选择方式。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Selector {
    /// 按名称（分组名 / 条目标题）
    Name(String),
    /// 按编号
    Id(Uuid),
}

/// 字段的选择方式。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldSelector {
    /// 先按显示名，找不到再按编号
    Name(String),
    /// 只按编号（写法 `id:<字段编号>`）
    Id(String),
}

/// 一条引用。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Reference {
    /// 分组
    pub group: Selector,
    /// 条目
    pub item: Selector,
    /// 字段
    pub field: FieldSelector,
}

/// 文本是不是一个 `pw://` 引用（只看前缀）。
pub fn is_reference(s: &str) -> bool {
    s.starts_with(SCHEME)
}

fn check_name(what: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::InvalidReference(format!("{what}不能为空")));
    }
    if name.contains('/') {
        return Err(Error::InvalidReference(format!(
            "{what}“{name}”含有 /，请改用编号引用"
        )));
    }
    if name.starts_with(ID_PREFIX) {
        return Err(Error::InvalidReference(format!(
            "{what}“{name}”以 id: 开头，请改用编号引用"
        )));
    }
    Ok(())
}

impl Reference {
    /// 全部按编号的引用：`pw://id:<g>/id:<i>/<field_id>`。
    pub fn by_ids(group_id: Uuid, item_id: Uuid, field_id: impl Into<String>) -> Self {
        Self {
            group: Selector::Id(group_id),
            item: Selector::Id(item_id),
            field: FieldSelector::Name(field_id.into()),
        }
    }

    /// 全部按名称的引用；名称不合法（空、含 `/`、以 `id:` 开头）时报错。
    pub fn by_names(group: &str, item: &str, field: &str) -> Result<Self> {
        check_name("分组名", group)?;
        check_name("条目标题", item)?;
        check_name("字段名", field)?;
        Ok(Self {
            group: Selector::Name(group.into()),
            item: Selector::Name(item.into()),
            field: FieldSelector::Name(field.into()),
        })
    }

    /// 给一个已找到的字段生成最合适的引用：名称都能用且不重名时用名称，否则用编号。
    ///
    /// 调用方负责判断是否重名（传入 `names_unique`）。
    pub fn for_field(
        group_id: Uuid,
        group_name: &str,
        item_id: Uuid,
        item: &Item,
        field: &Field,
        names_unique: bool,
    ) -> Self {
        if names_unique {
            if let Ok(r) = Self::by_names(group_name, &item.title, &field.label) {
                return r;
            }
        }
        Self::by_ids(group_id, item_id, field.id.clone())
    }

    /// 解析。
    pub fn parse(s: &str) -> Result<Self> {
        let rest = s
            .strip_prefix(SCHEME)
            .ok_or_else(|| Error::InvalidReference("应以 pw:// 开头".into()))?;
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != 3 {
            return Err(Error::InvalidReference(
                "应为 pw://分组/条目/字段 三段".into(),
            ));
        }
        let sel = |what: &str, p: &str| -> Result<Selector> {
            if p.is_empty() {
                return Err(Error::InvalidReference(format!("{what}不能为空")));
            }
            match p.strip_prefix(ID_PREFIX) {
                Some(id) => Uuid::parse_str(id)
                    .map(Selector::Id)
                    .map_err(|_| Error::InvalidReference(format!("{what}编号“{id}”不是 UUID"))),
                None => Ok(Selector::Name(p.to_string())),
            }
        };
        let group = sel("分组", parts[0])?;
        let item = sel("条目", parts[1])?;
        let field = match parts[2] {
            "" => return Err(Error::InvalidReference("字段不能为空".into())),
            p => match p.strip_prefix(ID_PREFIX) {
                Some("") => return Err(Error::InvalidReference("字段编号不能为空".into())),
                Some(id) => FieldSelector::Id(id.to_string()),
                None => FieldSelector::Name(p.to_string()),
            },
        };
        Ok(Self { group, item, field })
    }

    /// 在给定的分组和条目里查找。
    pub fn resolve<'a>(
        &self,
        groups: &[GroupEntry<'_>],
        items: &[ItemEntry<'a>],
    ) -> Result<Resolved<'a>> {
        // 分组
        let group_id = match &self.group {
            Selector::Id(id) => groups
                .iter()
                .find(|g| g.id == *id)
                .map(|g| g.id)
                .ok_or_else(|| not_found(RefPart::Group, id.to_string()))?,
            Selector::Name(n) => {
                let hits: Vec<_> = groups.iter().filter(|g| g.name == n).collect();
                one(RefPart::Group, n, &hits)?.id
            }
        };
        // 条目
        let in_group = items
            .iter()
            .filter(|e| e.group_id == group_id && !e.item.trashed);
        let entry = match &self.item {
            Selector::Id(id) => in_group
                .clone()
                .find(|e| e.id == *id)
                .ok_or_else(|| not_found(RefPart::Item, id.to_string()))?,
            Selector::Name(n) => {
                let hits: Vec<_> = in_group.filter(|e| &e.item.title == n).collect();
                *one(RefPart::Item, n, &hits)?
            }
        };
        // 字段
        let item: &'a Item = entry.item;
        let field: &'a Field = match &self.field {
            FieldSelector::Id(id) => item
                .field(id)
                .ok_or_else(|| not_found(RefPart::Field, id.clone()))?,
            FieldSelector::Name(n) => {
                let hits: Vec<&'a Field> = item.fields.iter().filter(|f| &f.label == n).collect();
                if hits.is_empty() {
                    item.field(n)
                        .ok_or_else(|| not_found(RefPart::Field, n.clone()))?
                } else {
                    one(RefPart::Field, n, &hits)?
                }
            }
        };
        Ok(Resolved {
            group_id,
            item_id: entry.id,
            item,
            field,
        })
    }
}

fn not_found(what: RefPart, name: String) -> Error {
    Error::NotFound { what, name }
}

fn one<'h, T>(what: RefPart, name: &str, hits: &'h [T]) -> Result<&'h T> {
    match hits.len() {
        0 => Err(not_found(what, name.to_string())),
        1 => Ok(&hits[0]),
        count => Err(Error::Ambiguous {
            what,
            name: name.to_string(),
            count,
        }),
    }
}

impl FromStr for Reference {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(SCHEME)?;
        for sel in [&self.group, &self.item] {
            match sel {
                Selector::Name(n) => write!(f, "{n}/")?,
                Selector::Id(id) => write!(f, "{ID_PREFIX}{id}/")?,
            }
        }
        match &self.field {
            FieldSelector::Name(n) => f.write_str(n),
            FieldSelector::Id(id) => write!(f, "{ID_PREFIX}{id}"),
        }
    }
}

/// 查找用的分组视图。
#[derive(Debug, Clone, Copy)]
pub struct GroupEntry<'a> {
    /// 分组编号
    pub id: Uuid,
    /// 分组名
    pub name: &'a str,
}

/// 查找用的条目视图。
#[derive(Debug, Clone, Copy)]
pub struct ItemEntry<'a> {
    /// 条目编号
    pub id: Uuid,
    /// 所属分组
    pub group_id: Uuid,
    /// 条目内容
    pub item: &'a Item,
}

/// 查找结果。
#[derive(Debug, Clone, Copy)]
pub struct Resolved<'a> {
    /// 分组编号
    pub group_id: Uuid,
    /// 条目编号
    pub item_id: Uuid,
    /// 条目
    pub item: &'a Item,
    /// 字段
    pub field: &'a Field,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FieldKind, Sensitivity};
    use crate::rng::DeterministicRng;

    #[test]
    fn parse_and_format() {
        let r = Reference::parse("pw://项目-ycc/测试库/连接串").unwrap();
        assert_eq!(r.group, Selector::Name("项目-ycc".into()));
        assert_eq!(r.field, FieldSelector::Name("连接串".into()));
        assert_eq!(r.to_string(), "pw://项目-ycc/测试库/连接串");

        let s = "pw://id:11111111-1111-4111-8111-111111111111/id:22222222-2222-4222-8222-222222222222/f_ab12cd34";
        let r = Reference::parse(s).unwrap();
        assert!(matches!(r.group, Selector::Id(_)));
        assert_eq!(r.field, FieldSelector::Name("f_ab12cd34".into()));
        assert_eq!(r.to_string(), s);
        assert_eq!(
            r,
            Reference::by_ids(
                Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap(),
                Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap(),
                "f_ab12cd34"
            )
        );

        let r = Reference::parse("pw://个人/OpenAI/id:f_x").unwrap();
        assert_eq!(r.field, FieldSelector::Id("f_x".into()));
        assert_eq!(r.to_string(), "pw://个人/OpenAI/id:f_x");
        // 空白保留
        let r = Reference::parse("pw:// a / b / c ").unwrap();
        assert_eq!(r.group, Selector::Name(" a ".into()));
    }

    #[test]
    fn parse_errors() {
        for s in [
            "pw:/a/b/c",
            "op://a/b/c",
            "pw://a/b",
            "pw://a/b/c/d",
            "pw:///b/c",
            "pw://a//c",
            "pw://a/b/",
            "pw://id:not-a-uuid/b/c",
            "pw://a/b/id:",
        ] {
            assert!(
                matches!(Reference::parse(s), Err(Error::InvalidReference(_))),
                "{s}"
            );
        }
        assert!(Reference::by_names("a/b", "x", "y").is_err());
        assert!(Reference::by_names("id:x", "x", "y").is_err());
        assert!(is_reference("pw://x"));
        assert!(!is_reference("PW://x"));
    }

    struct Fixture {
        items: Vec<(Uuid, Uuid, Item)>,
    }

    fn fixture() -> (Vec<(Uuid, String)>, Fixture) {
        let mut rng = DeterministicRng::from_seed_u64(50);
        let g1 = Uuid::from_u128(1);
        let g2 = Uuid::from_u128(2);
        let g3 = Uuid::from_u128(3);
        let groups = vec![
            (g1, "个人".to_string()),
            (g2, "公司".to_string()),
            (g3, "公司".to_string()),
        ];
        let now = "2026-12-14T08:00:00Z".parse().unwrap();
        let mk = |title: &str, rng: &mut DeterministicRng| {
            let mut it = Item::new("api_key", title, Sensitivity::Normal, now, Uuid::nil());
            it.fields.push(crate::model::Field {
                id: "f_key00001".into(),
                label: "密钥".into(),
                kind: FieldKind::Password,
                value: "fake-1".into(),
                extra: Default::default(),
            });
            it.fields
                .push(crate::model::Field::new("备注", FieldKind::Text, "a", rng));
            it.fields
                .push(crate::model::Field::new("备注", FieldKind::Text, "b", rng));
            it
        };
        let mut items = vec![
            (Uuid::from_u128(10), g1, mk("OpenAI", &mut rng)),
            (Uuid::from_u128(11), g1, mk("openai", &mut rng)),
            (Uuid::from_u128(12), g1, mk("重名", &mut rng)),
            (Uuid::from_u128(13), g1, mk("重名", &mut rng)),
            (Uuid::from_u128(14), g1, mk("已删除", &mut rng)),
        ];
        items[4].2.trashed = true;
        (groups, Fixture { items })
    }

    #[test]
    fn resolve_rules() {
        let (groups, fx) = fixture();
        let ge: Vec<GroupEntry> = groups
            .iter()
            .map(|(id, n)| GroupEntry { id: *id, name: n })
            .collect();
        let ie: Vec<ItemEntry> = fx
            .items
            .iter()
            .map(|(id, g, it)| ItemEntry {
                id: *id,
                group_id: *g,
                item: it,
            })
            .collect();
        let res = |s: &str| Reference::parse(s).unwrap().resolve(&ge, &ie);

        let r = res("pw://个人/OpenAI/密钥").unwrap();
        assert_eq!(r.item_id, Uuid::from_u128(10));
        assert_eq!(r.field.value.expose(), "fake-1");
        // 区分大小写
        assert_eq!(
            res("pw://个人/openai/密钥").unwrap().item_id,
            Uuid::from_u128(11)
        );
        assert!(matches!(
            res("pw://个人/OPENAI/密钥"),
            Err(Error::NotFound {
                what: RefPart::Item,
                ..
            })
        ));
        // 重名
        assert!(matches!(
            res("pw://公司/x/y"),
            Err(Error::Ambiguous {
                what: RefPart::Group,
                count: 2,
                ..
            })
        ));
        assert!(matches!(
            res("pw://个人/重名/密钥"),
            Err(Error::Ambiguous {
                what: RefPart::Item,
                count: 2,
                ..
            })
        ));
        assert!(matches!(
            res("pw://个人/OpenAI/备注"),
            Err(Error::Ambiguous {
                what: RefPart::Field,
                count: 2,
                ..
            })
        ));
        let msg = res("pw://个人/重名/密钥").unwrap_err().to_string();
        assert!(msg.contains("歧义"));
        // 回收站里的不算
        assert!(matches!(
            res("pw://个人/已删除/密钥"),
            Err(Error::NotFound { .. })
        ));
        // 编号写法
        let s = format!(
            "pw://id:{}/id:{}/f_key00001",
            Uuid::from_u128(1),
            Uuid::from_u128(13)
        );
        assert_eq!(res(&s).unwrap().item_id, Uuid::from_u128(13));
        let s = "pw://个人/OpenAI/id:f_key00001".to_string();
        assert_eq!(res(&s).unwrap().field.label, "密钥");
        // 编号写法可以解决重名分组
        let s = format!("pw://id:{}/x/y", Uuid::from_u128(3));
        assert!(matches!(
            res(&s),
            Err(Error::NotFound {
                what: RefPart::Item,
                ..
            })
        ));
        assert!(matches!(
            res("pw://不存在/x/y"),
            Err(Error::NotFound {
                what: RefPart::Group,
                ..
            })
        ));
        assert!(matches!(
            res("pw://个人/OpenAI/没有"),
            Err(Error::NotFound {
                what: RefPart::Field,
                ..
            })
        ));
    }
}
