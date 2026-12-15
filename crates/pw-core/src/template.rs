//! 模板：新建条目时的默认字段。条目本身可以随意加减字段。
//!
//! # 内置模板
//!
//! | 编号 | 名称 | 字段 |
//! |---|---|---|
//! | `login` | 登录 | 用户名(text)、密码(password)、网址(url)、一次性验证码(totp) |
//! | `api_key` | API 密钥 | 密钥(password)、所属平台(text)、到期日(date) |
//! | `database` | 数据库 | 主机、端口、库名、用户名(text)、密码(password) |
//! | `server` | 服务器 | 主机、端口、用户名(text)、密码(password)、备注(multiline) |
//! | `ssh_key` | SSH 密钥 | 私钥(ssh_private_key)、公钥(text)、指纹(text)、备注(multiline) |
//! | `secure_note` | 安全笔记 | 正文(multiline) |
//!
//! # 用户模板文件 `templates.toml`
//!
//! 放在用户配置目录里（路径由 `pw-agent` 决定）。格式：
//!
//! ```toml
//! version = 1            # 可省略；目前只有 1
//!
//! # 新模板
//! [[template]]
//! id = "wifi"            # 小写字母、数字、_、-，最长 64
//! name = "Wi-Fi"
//! sensitivity = "normal" # 可省略；省略时新条目用所在分组的默认敏感度
//! fields = [
//!   { label = "网络名", kind = "text" },
//!   { label = "密码", kind = "password" },
//! ]
//!
//! # 和内置模板同编号 = 整个替换内置模板（位置不变）
//! [[template]]
//! id = "server"
//! name = "服务器"
//! [[template.fields]]
//! label = "主机"
//! kind = "text"
//! [[template.fields]]
//! label = "root 密码"
//! kind = "password"
//! ```
//!
//! 规则：不认识的键报错（防止拼错）；`kind` 必须是 8 种已知类型之一；同一模板里字段显示名
//! 不能重复；文件里模板编号不能重复。

use crate::model::{Field, FieldKind, Item, Sensitivity};
use crate::rng::CryptoRng;
use crate::{Error, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 模板。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    /// 编号（条目里的 `template` 字段存它）
    pub id: String,
    /// 显示名
    pub name: String,
    /// 默认敏感度；`None` 表示用所在分组的默认值
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<Sensitivity>,
    /// 默认字段
    pub fields: Vec<TemplateField>,
    /// 是否内置（用户文件里同编号覆盖后为 `false`）
    #[serde(default)]
    pub builtin: bool,
}

/// 模板里的一个字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateField {
    /// 显示名
    pub label: String,
    /// 类型
    pub kind: FieldKind,
}

impl Template {
    /// 用模板新建条目：字段按模板顺序生成，值为空，编号随机。
    ///
    /// 敏感度：模板指定了就用模板的，否则用 `group_default`。
    pub fn instantiate<R: CryptoRng + ?Sized>(
        &self,
        title: impl Into<String>,
        group_default: Sensitivity,
        now: DateTime<Utc>,
        device_id: Uuid,
        rng: &mut R,
    ) -> Item {
        let mut item = Item::new(
            self.id.clone(),
            title,
            self.sensitivity.unwrap_or(group_default),
            now,
            device_id,
        );
        for tf in &self.fields {
            let mut f = Field::new(tf.label.clone(), tf.kind.clone(), "", rng);
            while item.field(&f.id).is_some() {
                f.id = crate::model::new_field_id(rng);
            }
            item.fields.push(f);
        }
        item
    }
}

fn tf(label: &str, kind: FieldKind) -> TemplateField {
    TemplateField {
        label: label.to_string(),
        kind,
    }
}

fn builtin(id: &str, name: &str, fields: Vec<TemplateField>) -> Template {
    Template {
        id: id.to_string(),
        name: name.to_string(),
        sensitivity: None,
        fields,
        builtin: true,
    }
}

/// 6 个内置模板。
pub fn builtin_templates() -> Vec<Template> {
    use FieldKind::*;
    vec![
        builtin(
            "login",
            "登录",
            vec![
                tf("用户名", Text),
                tf("密码", Password),
                tf("网址", Url),
                tf("一次性验证码", Totp),
            ],
        ),
        builtin(
            "api_key",
            "API 密钥",
            vec![
                tf("密钥", Password),
                tf("所属平台", Text),
                tf("到期日", Date),
            ],
        ),
        builtin(
            "database",
            "数据库",
            vec![
                tf("主机", Text),
                tf("端口", Text),
                tf("库名", Text),
                tf("用户名", Text),
                tf("密码", Password),
            ],
        ),
        builtin(
            "server",
            "服务器",
            vec![
                tf("主机", Text),
                tf("端口", Text),
                tf("用户名", Text),
                tf("密码", Password),
                tf("备注", Multiline),
            ],
        ),
        builtin(
            "ssh_key",
            "SSH 密钥",
            vec![
                tf("私钥", SshPrivateKey),
                tf("公钥", Text),
                tf("指纹", Text),
                tf("备注", Multiline),
            ],
        ),
        builtin("secure_note", "安全笔记", vec![tf("正文", Multiline)]),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplatesFile {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    template: Vec<UserTemplate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserTemplate {
    id: String,
    name: String,
    #[serde(default)]
    sensitivity: Option<Sensitivity>,
    #[serde(default)]
    fields: Vec<TemplateField>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// 解析用户的 `templates.toml`，只返回文件里写的模板（不含内置）。
pub fn parse_user_templates(toml_text: &str) -> Result<Vec<Template>> {
    let file: TemplatesFile = toml::from_str(toml_text).map_err(|e| {
        let mut msg = "TOML 格式或字段不正确".to_string();
        if let Some(span) = e.span() {
            msg.push_str(&format!("（字节偏移 {}）", span.start));
        }
        Error::Template(msg)
    })?;
    if let Some(v) = file.version {
        if v != 1 {
            return Err(Error::Template(format!("不支持的版本 {v}（只支持 1）")));
        }
    }
    let mut out: Vec<Template> = Vec::with_capacity(file.template.len());
    for t in file.template {
        if !valid_id(&t.id) {
            return Err(Error::Template(format!(
                "模板编号“{}”不合法（只能用小写字母、数字、_、-，最长 64）",
                t.id
            )));
        }
        if out.iter().any(|x| x.id == t.id) {
            return Err(Error::Template(format!("模板编号“{}”重复", t.id)));
        }
        if t.name.trim().is_empty() {
            return Err(Error::Template(format!("模板“{}”缺少名称", t.id)));
        }
        for (i, f) in t.fields.iter().enumerate() {
            if f.label.trim().is_empty() {
                return Err(Error::Template(format!("模板“{}”有字段缺少显示名", t.id)));
            }
            if !f.kind.is_known() {
                return Err(Error::Template(format!(
                    "模板“{}”的字段“{}”类型“{}”不认识",
                    t.id, f.label, f.kind
                )));
            }
            if t.fields[..i].iter().any(|x| x.label == f.label) {
                return Err(Error::Template(format!(
                    "模板“{}”的字段显示名“{}”重复",
                    t.id, f.label
                )));
            }
        }
        out.push(Template {
            id: t.id,
            name: t.name,
            sensitivity: t.sensitivity,
            fields: t.fields,
            builtin: false,
        });
    }
    Ok(out)
}

/// 合并：用户模板和内置同编号的替换内置（位置不变），其余追加在后面。
pub fn merge_templates(builtin: Vec<Template>, user: Vec<Template>) -> Vec<Template> {
    let mut out = builtin;
    for u in user {
        match out.iter_mut().find(|t| t.id == u.id) {
            Some(slot) => *slot = u,
            None => out.push(u),
        }
    }
    out
}

/// 内置模板 + 用户文件（没有文件传 `None`）。
pub fn load_templates(user_toml: Option<&str>) -> Result<Vec<Template>> {
    let user = match user_toml {
        Some(s) => parse_user_templates(s)?,
        None => Vec::new(),
    };
    Ok(merge_templates(builtin_templates(), user))
}

/// 按编号找模板。
pub fn find_template<'a>(templates: &'a [Template], id: &str) -> Option<&'a Template> {
    templates.iter().find(|t| t.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;

    #[test]
    fn invalid_template_does_not_echo_field_value() {
        let e = parse_user_templates("value = 'PRIVATE'").unwrap_err();
        assert!(!format!("{e:?} {e}").contains("PRIVATE"));
    }

    #[test]
    fn builtins_match_spec() {
        let b = builtin_templates();
        let ids: Vec<&str> = b.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "login",
                "api_key",
                "database",
                "server",
                "ssh_key",
                "secure_note"
            ]
        );
        let login = &b[0];
        assert_eq!(
            login
                .fields
                .iter()
                .map(|f| f.label.as_str())
                .collect::<Vec<_>>(),
            ["用户名", "密码", "网址", "一次性验证码"]
        );
        assert_eq!(b[4].fields[0].kind, FieldKind::SshPrivateKey);
        assert!(b.iter().all(|t| t.builtin));
    }

    #[test]
    fn parse_and_merge() {
        let text = r#"
version = 1

[[template]]
id = "wifi"
name = "Wi-Fi"
sensitivity = "normal"
fields = [
  { label = "网络名", kind = "text" },
  { label = "密码", kind = "password" },
]

[[template]]
id = "server"
name = "服务器"
[[template.fields]]
label = "主机"
kind = "text"
[[template.fields]]
label = "root 密码"
kind = "password"
"#;
        let user = parse_user_templates(text).unwrap();
        assert_eq!(user.len(), 2);
        assert_eq!(user[0].sensitivity, Some(Sensitivity::Normal));
        let all = load_templates(Some(text)).unwrap();
        assert_eq!(all.len(), 7);
        assert_eq!(all[3].id, "server");
        assert!(!all[3].builtin);
        assert_eq!(all[3].fields[1].label, "root 密码");
        assert_eq!(all[6].id, "wifi");
        assert_eq!(load_templates(None).unwrap(), builtin_templates());
        assert!(parse_user_templates("").unwrap().is_empty());
    }

    #[test]
    fn parse_errors() {
        let bad = [
            // 未知键
            "[[template]]\nid='a'\nname='A'\ncolor='red'\n",
            // 字段类型不认识
            "[[template]]\nid='a'\nname='A'\nfields=[{label='x', kind='credit_card'}]\n",
            // 编号不合法
            "[[template]]\nid='A B'\nname='A'\n",
            // 编号重复
            "[[template]]\nid='a'\nname='A'\n[[template]]\nid='a'\nname='B'\n",
            // 字段显示名重复
            "[[template]]\nid='a'\nname='A'\nfields=[{label='x', kind='text'},{label='x', kind='text'}]\n",
            // 版本
            "version = 2\n",
            // 语法错
            "[[template]\n",
        ];
        for b in bad {
            assert!(
                matches!(parse_user_templates(b), Err(Error::Template(_))),
                "应该报错：{b}"
            );
        }
    }

    #[test]
    fn instantiate() {
        let mut rng = DeterministicRng::from_seed_u64(40);
        let t = &builtin_templates()[2];
        let now = "2026-12-14T08:00:00Z".parse().unwrap();
        let item = t.instantiate("测试库", Sensitivity::High, now, Uuid::nil(), &mut rng);
        assert_eq!(item.template, "database");
        assert_eq!(item.sensitivity, Sensitivity::High);
        assert_eq!(item.fields.len(), 5);
        assert!(item.fields.iter().all(|f| f.value.is_empty()));
        let mut ids: Vec<&str> = item.fields.iter().map(|f| f.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5);
    }
}
