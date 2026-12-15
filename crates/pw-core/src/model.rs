//! 数据模型：加密前的明文 JSON 结构，见 `docs/加密与数据格式.md` §5。
//!
//! - 所有结构都**保留未知字段**（`extra`），新版本客户端写进去的键，旧版本读写一遍也不会丢。
//! - 分组、条目的编号不在明文里，是记录编号（见 [`crate::record`]）。
//! - 字段值是 [`SecretString`]：`Debug` 不打印、丢弃时擦除。

use crate::crypto::AttachmentKey;
use crate::encoding::{decode_b64, encode_b64};
use crate::rng::{uniform_below, CryptoRng};
use crate::{Error, Result};
use chrono::{DateTime, Utc};
use ctutils::CtEq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// 未知字段的容器。
pub type Extra = serde_json::Map<String, serde_json::Value>;

/// 单个附件的大小上限（明文）：100 MB。
pub const MAX_ATTACHMENT_SIZE: u64 = 100 * 1024 * 1024;

/// 生成随机 UUIDv4（分组、条目、附件编号都用它）。
pub fn new_id<R: CryptoRng + ?Sized>(rng: &mut R) -> Uuid {
    let mut b = [0u8; 16];
    rng.fill_bytes(&mut b);
    uuid::Builder::from_random_bytes(b).into_uuid()
}

/// 生成字段编号：`f_` 加 8 位小写字母和数字。
pub fn new_field_id<R: CryptoRng + ?Sized>(rng: &mut R) -> String {
    const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut s = String::with_capacity(10);
    s.push_str("f_");
    for _ in 0..8 {
        s.push(ALPHABET[uniform_below(rng, 36) as usize] as char);
    }
    s
}

// ---------------------------------------------------------------------------

/// 敏感度。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    /// 普通：解锁后直接读。
    #[default]
    Normal,
    /// 高敏感：每次读取都要本机确认。
    High,
}

/// 字段类型。
///
/// 不认识的类型（新版本客户端写的）保存在 [`FieldKind::Unknown`] 里原样写回，
/// 并且按“机密”对待。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldKind {
    /// `text`
    Text,
    /// `password`（默认隐藏）
    Password,
    /// `totp`（`otpauth://` 或 base32 密钥）
    Totp,
    /// `url`
    Url,
    /// `email`
    Email,
    /// `multiline`
    Multiline,
    /// `date`（建议 `YYYY-MM-DD`）
    Date,
    /// `ssh_private_key`（OpenSSH 私钥文本）
    SshPrivateKey,
    /// 不认识的类型，原样保留
    Unknown(String),
}

impl FieldKind {
    /// 全部已知类型。
    pub const KNOWN: [FieldKind; 8] = [
        FieldKind::Text,
        FieldKind::Password,
        FieldKind::Totp,
        FieldKind::Url,
        FieldKind::Email,
        FieldKind::Multiline,
        FieldKind::Date,
        FieldKind::SshPrivateKey,
    ];

    /// JSON 里的写法。
    pub fn as_str(&self) -> &str {
        match self {
            FieldKind::Text => "text",
            FieldKind::Password => "password",
            FieldKind::Totp => "totp",
            FieldKind::Url => "url",
            FieldKind::Email => "email",
            FieldKind::Multiline => "multiline",
            FieldKind::Date => "date",
            FieldKind::SshPrivateKey => "ssh_private_key",
            FieldKind::Unknown(s) => s,
        }
    }

    /// 由字符串解析；不认识的返回 `Unknown`。
    pub fn parse(s: &str) -> Self {
        match s {
            "text" => FieldKind::Text,
            "password" => FieldKind::Password,
            "totp" => FieldKind::Totp,
            "url" => FieldKind::Url,
            "email" => FieldKind::Email,
            "multiline" => FieldKind::Multiline,
            "date" => FieldKind::Date,
            "ssh_private_key" => FieldKind::SshPrivateKey,
            other => FieldKind::Unknown(other.to_string()),
        }
    }

    /// 是否机密（界面默认隐藏、日志不记值）：`password`、`totp`、`ssh_private_key` 和不认识的类型。
    pub fn is_secret(&self) -> bool {
        matches!(
            self,
            FieldKind::Password
                | FieldKind::Totp
                | FieldKind::SshPrivateKey
                | FieldKind::Unknown(_)
        )
    }

    /// 是否已知类型。
    pub fn is_known(&self) -> bool {
        !matches!(self, FieldKind::Unknown(_))
    }
}

impl fmt::Display for FieldKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for FieldKind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FieldKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(FieldKind::parse(&s))
    }
}

// ---------------------------------------------------------------------------

/// 机密字符串：`Debug` 打印成 `***`，丢弃时擦除。JSON 里就是普通字符串。
#[derive(Clone, Default, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SecretString(String);

impl PartialEq for SecretString {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

impl SecretString {
    /// 包装。
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    /// 取明文。小心使用：不要打印、不要写日志。
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// 长度（字节）。
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<&str> for SecretString {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for SecretString {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self)
    }
}

// 附件钥匙在条目 JSON 里是 base64url 字符串。
impl Serialize for AttachmentKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let enc = Zeroizing::new(encode_b64(self.as_bytes()));
        s.serialize_str(&enc)
    }
}

impl<'de> Deserialize<'de> for AttachmentKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = AttachmentKey;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("base64url 编码的 32 字节钥匙")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<AttachmentKey, E> {
                let bytes = Zeroizing::new(
                    decode_b64(v).map_err(|_| E::custom("附件钥匙 base64url 不正确"))?,
                );
                AttachmentKey::from_slice(&bytes).map_err(|_| E::custom("附件钥匙长度应为 32 字节"))
            }
        }
        d.deserialize_str(V)
    }
}

// ---------------------------------------------------------------------------

// 备注、网址和未知字段也可能含有机密，调试输出统一只保留类型名。
macro_rules! redacted_debug {
    ($($ty:ident),+) => {$(
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($ty), "(***)"))
            }
        }
    )+};
}

redacted_debug!(Field, Attachment, Group, Item, ItemPatch, FieldChange);

/// 字段。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    /// 条目内唯一，新建时 `f_` + 8 位随机小写字母数字
    pub id: String,
    /// 显示名（引用按它匹配，区分大小写）
    pub label: String,
    /// 类型
    pub kind: FieldKind,
    /// 值
    #[serde(default)]
    pub value: SecretString,
    /// 未知字段
    #[serde(flatten)]
    pub extra: Extra,
}

impl Field {
    /// 新字段，编号随机生成。
    pub fn new<R: CryptoRng + ?Sized>(
        label: impl Into<String>,
        kind: FieldKind,
        value: impl Into<SecretString>,
        rng: &mut R,
    ) -> Self {
        Self {
            id: new_field_id(rng),
            label: label.into(),
            kind,
            value: value.into(),
            extra: Extra::new(),
        }
    }
}

/// 附件引用（附件密文单独存，钥匙在这里）。
#[derive(Clone, Serialize, Deserialize)]
pub struct Attachment {
    /// 附件编号
    pub blob_id: Uuid,
    /// 文件名
    pub name: String,
    /// 明文大小（字节）
    pub size: u64,
    /// 附件钥匙
    pub key: AttachmentKey,
    /// 未知字段
    #[serde(flatten)]
    pub extra: Extra,
}

impl PartialEq for Attachment {
    fn eq(&self, o: &Self) -> bool {
        self.blob_id == o.blob_id
            && self.name == o.name
            && self.size == o.size
            && bool::from(self.key.as_bytes().ct_eq(o.key.as_bytes()))
            && self.extra == o.extra
    }
}

/// 分组（相当于 1Password 的保险库）。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// 名称
    pub name: String,
    /// 图标名
    #[serde(default)]
    pub icon: String,
    /// 新条目默认敏感度
    #[serde(default)]
    pub default_sensitivity: Sensitivity,
    /// 最后修改时间（冲突合并用；旧数据可能没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    /// 最后修改的设备（冲突合并用；旧数据可能没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_device: Option<Uuid>,
    /// 未知字段
    #[serde(flatten)]
    pub extra: Extra,
}

impl Group {
    /// 新分组。
    pub fn new(name: impl Into<String>, default_sensitivity: Sensitivity) -> Self {
        Self {
            name: name.into(),
            icon: String::new(),
            default_sensitivity,
            updated_at: None,
            updated_by_device: None,
            extra: Extra::new(),
        }
    }
}

/// 条目。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// 模板编号（如 `login`、`database`）
    pub template: String,
    /// 标题（引用按它匹配，区分大小写）
    pub title: String,
    /// 网址列表（浏览器填充按它匹配）
    #[serde(default)]
    pub urls: Vec<String>,
    /// 字段
    #[serde(default)]
    pub fields: Vec<Field>,
    /// 备注
    #[serde(default)]
    pub notes: String,
    /// 标签
    #[serde(default)]
    pub tags: Vec<String>,
    /// 附件
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// 敏感度（必填，缺了宁可解析失败，也不能悄悄降成普通）
    pub sensitivity: Sensitivity,
    /// AI 可读
    #[serde(default)]
    pub ai_readable: bool,
    /// 创建时间
    pub created_at: DateTime<Utc>,
    /// 最后修改时间（冲突时较晚的胜出）
    pub updated_at: DateTime<Utc>,
    /// 最后修改的设备（本地模式下是本机生成的设备编号）
    #[serde(default)]
    pub updated_by_device: Uuid,
    /// 是否在回收站
    #[serde(default)]
    pub trashed: bool,
    /// 墓碑：这条条目已被彻底删除（[`Item::tombstone`]）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub purged: bool,
    /// 彻底删除的时间（只在墓碑里有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<DateTime<Utc>>,
    /// 执行彻底删除的设备（只在墓碑里有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purged_by_device: Option<Uuid>,
    /// 未知字段
    #[serde(flatten)]
    pub extra: Extra,
}

impl Item {
    /// 新的空条目。
    pub fn new(
        template: impl Into<String>,
        title: impl Into<String>,
        sensitivity: Sensitivity,
        now: DateTime<Utc>,
        device_id: Uuid,
    ) -> Self {
        Self {
            template: template.into(),
            title: title.into(),
            urls: Vec::new(),
            fields: Vec::new(),
            notes: String::new(),
            tags: Vec::new(),
            attachments: Vec::new(),
            sensitivity,
            ai_readable: false,
            created_at: now,
            updated_at: now,
            updated_by_device: device_id,
            trashed: false,
            purged: false,
            purged_at: None,
            purged_by_device: None,
            extra: Extra::new(),
        }
    }

    /// 彻底删除时写的墓碑：只留模板、敏感度和创建时间，标题、网址、字段、备注、标签、附件和未知字段全部丢掉。
    /// 墓碑用条目钥匙加密，服务端伪造不出来。
    pub fn tombstone(&self, now: DateTime<Utc>, device_id: Uuid) -> Self {
        let mut t = Self::new(self.template.clone(), "", self.sensitivity, now, device_id);
        t.created_at = self.created_at;
        t.trashed = true;
        t.purged = true;
        t.purged_at = Some(now);
        t.purged_by_device = Some(device_id);
        t
    }

    /// 客户端能否凭这一版（已用条目钥匙解密认证）删掉本机数据：
    /// 要么是 [`tombstone`](Self::tombstone) 写的墓碑，要么在回收站里、加密的 `updated_at` 距今满 30 天。
    pub fn permits_purge(&self, now: DateTime<Utc>) -> bool {
        self.trashed
            && ((self.purged && self.purged_at.is_some())
                || crate::record::purge_due(self.updated_at, now))
    }

    /// 按编号找字段。
    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// 按编号找字段（可改）。
    pub fn field_mut(&mut self, id: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|f| f.id == id)
    }

    /// 按显示名找字段（区分大小写，可能多个）。
    pub fn fields_by_label<'a>(&'a self, label: &'a str) -> impl Iterator<Item = &'a Field> + 'a {
        self.fields.iter().filter(move |f| f.label == label)
    }

    /// 第一个某类型的字段。
    pub fn first_of_kind(&self, kind: &FieldKind) -> Option<&Field> {
        self.fields.iter().find(|f| &f.kind == kind)
    }

    /// 一次性验证码字段（第一个 `totp`）。
    pub fn totp_field(&self) -> Option<&Field> {
        self.first_of_kind(&FieldKind::Totp)
    }

    /// 全部网址：`urls` 加上 `url` 类型字段的值（去重，保持顺序）。
    pub fn all_urls(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let from_fields = self
            .fields
            .iter()
            .filter(|f| f.kind == FieldKind::Url && !f.value.is_empty())
            .map(|f| f.value.expose());
        for u in self.urls.iter().map(String::as_str).chain(from_fields) {
            if !out.contains(&u) {
                out.push(u);
            }
        }
        out
    }

    /// 登录用的用户名字段：显示名是常见的“用户名”写法的第一个 `text`/`email` 字段，
    /// 没有的话取第一个 `email` 字段。
    pub fn username_field(&self) -> Option<&Field> {
        const NAMES: [&str; 8] = [
            "用户名",
            "账号",
            "帐号",
            "username",
            "Username",
            "user",
            "login",
            "邮箱",
        ];
        self.fields
            .iter()
            .find(|f| {
                matches!(f.kind, FieldKind::Text | FieldKind::Email)
                    && NAMES.contains(&f.label.as_str())
            })
            .or_else(|| self.first_of_kind(&FieldKind::Email))
    }

    /// 登录用的密码字段（第一个 `password`）。
    pub fn password_field(&self) -> Option<&Field> {
        self.first_of_kind(&FieldKind::Password)
    }

    /// 这个版本引用的附件编号（写入服务端时填 `blob_ids`）。
    pub fn blob_ids(&self) -> Vec<Uuid> {
        self.attachments.iter().map(|a| a.blob_id).collect()
    }

    /// 记下修改时间和设备。
    pub fn touch(&mut self, now: DateTime<Utc>, device_id: Uuid) {
        self.updated_at = now;
        self.updated_by_device = device_id;
    }

    /// 应用一次修改（见 [`ItemPatch`]），成功后自动 [`touch`](Self::touch)。
    ///
    /// 失败时条目保持原样。
    pub fn apply_patch<R: CryptoRng + ?Sized>(
        &mut self,
        patch: &ItemPatch,
        now: DateTime<Utc>,
        device_id: Uuid,
        rng: &mut R,
    ) -> Result<()> {
        let mut next = self.clone();
        patch.apply_to(&mut next, rng)?;
        next.touch(now, device_id);
        *self = next;
        Ok(())
    }
}

// ---------------------------------------------------------------------------

/// 对条目的一次修改。所有客户端（含 MCP——它看不到原值）都用它改条目：
/// 只写要改的部分，没写的保持不变。
///
/// JSON 例子：
///
/// ```json
/// { "title": "新标题",
///   "fields": [
///     { "op": "add", "label": "密钥", "kind": "password", "value": "sk-..." },
///     { "op": "set", "id": "f_ab12cd34", "value": "新值" },
///     { "op": "remove", "id": "f_zz99yy88" } ] }
/// ```
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemPatch {
    /// 改模板编号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// 改标题
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 整体替换网址列表
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urls: Option<Vec<String>>,
    /// 改备注
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// 整体替换标签
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// 改敏感度（MCP 渠道不允许）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<Sensitivity>,
    /// 改“AI 可读”（MCP 渠道不允许）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_readable: Option<bool>,
    /// 字段改动，按顺序执行
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldChange>,
    /// 字段新顺序（必须正好是改动后全部字段编号的一个排列）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_order: Option<Vec<String>>,
    /// 新增附件（附件密文要先上传好）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_attachments: Vec<Attachment>,
    /// 删除附件
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_attachments: Vec<Uuid>,
}

/// 单个字段的改动。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FieldChange {
    /// 新增字段。`id` 不填就随机生成；填了不能和已有的重复。
    Add {
        /// 指定编号（可选）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// 显示名
        label: String,
        /// 类型
        kind: FieldKind,
        /// 值
        #[serde(default)]
        value: SecretString,
    },
    /// 修改已有字段，没写的部分不变。
    Set {
        /// 字段编号
        id: String,
        /// 新显示名
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// 新类型
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<FieldKind>,
        /// 新值
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<SecretString>,
    },
    /// 删除字段。
    Remove {
        /// 字段编号
        id: String,
    },
}

impl ItemPatch {
    /// 是否改了敏感度或“AI 可读”（MCP 渠道不允许）。
    pub fn touches_protected(&self) -> bool {
        self.sensitivity.is_some() || self.ai_readable.is_some()
    }

    /// 是否什么都没改。
    pub fn is_empty(&self) -> bool {
        self == &ItemPatch::default()
    }

    fn apply_to<R: CryptoRng + ?Sized>(&self, item: &mut Item, rng: &mut R) -> Result<()> {
        if let Some(v) = &self.template {
            item.template.clone_from(v);
        }
        if let Some(v) = &self.title {
            item.title.clone_from(v);
        }
        if let Some(v) = &self.urls {
            item.urls.clone_from(v);
        }
        if let Some(v) = &self.notes {
            item.notes.clone_from(v);
        }
        if let Some(v) = &self.tags {
            item.tags.clone_from(v);
        }
        if let Some(v) = self.sensitivity {
            item.sensitivity = v;
        }
        if let Some(v) = self.ai_readable {
            item.ai_readable = v;
        }
        for change in &self.fields {
            match change {
                FieldChange::Add {
                    id,
                    label,
                    kind,
                    value,
                } => {
                    let id = match id {
                        Some(id) if item.field(id).is_some() => {
                            return Err(Error::Patch(format!("字段编号 {id} 已存在")))
                        }
                        Some(id) if id.is_empty() => {
                            return Err(Error::Patch("字段编号不能为空".into()))
                        }
                        Some(id) => id.clone(),
                        None => loop {
                            let id = new_field_id(rng);
                            if item.field(&id).is_none() {
                                break id;
                            }
                        },
                    };
                    item.fields.push(Field {
                        id,
                        label: label.clone(),
                        kind: kind.clone(),
                        value: value.clone(),
                        extra: Extra::new(),
                    });
                }
                FieldChange::Set {
                    id,
                    label,
                    kind,
                    value,
                } => {
                    let f = item
                        .field_mut(id)
                        .ok_or_else(|| Error::Patch(format!("没有字段 {id}")))?;
                    if let Some(l) = label {
                        f.label.clone_from(l);
                    }
                    if let Some(k) = kind {
                        f.kind = k.clone();
                    }
                    if let Some(v) = value {
                        f.value = v.clone();
                    }
                }
                FieldChange::Remove { id } => {
                    let before = item.fields.len();
                    item.fields.retain(|f| &f.id != id);
                    if item.fields.len() == before {
                        return Err(Error::Patch(format!("没有字段 {id}")));
                    }
                }
            }
        }
        if let Some(order) = &self.field_order {
            let mut sorted_new: Vec<&str> = order.iter().map(String::as_str).collect();
            let mut sorted_old: Vec<&str> = item.fields.iter().map(|f| f.id.as_str()).collect();
            sorted_new.sort_unstable();
            sorted_old.sort_unstable();
            if sorted_new != sorted_old {
                return Err(Error::Patch(
                    "field_order 必须正好包含全部字段编号各一次".into(),
                ));
            }
            let mut old = std::mem::take(&mut item.fields);
            for id in order {
                let pos = old.iter().position(|f| &f.id == id).expect("已检查");
                item.fields.push(old.remove(pos));
            }
        }
        for id in &self.remove_attachments {
            let before = item.attachments.len();
            item.attachments.retain(|a| &a.blob_id != id);
            if item.attachments.len() == before {
                return Err(Error::Patch(format!("没有附件 {id}")));
            }
        }
        for a in &self.add_attachments {
            if a.size > MAX_ATTACHMENT_SIZE {
                return Err(Error::AttachmentTooLarge);
            }
            if item.attachments.iter().any(|x| x.blob_id == a.blob_id) {
                return Err(Error::Patch(format!("附件 {} 已存在", a.blob_id)));
            }
            item.attachments.push(a.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;

    fn t(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    const DOC_ITEM: &str = r#"{
      "template": "database",
      "title": "测试库",
      "urls": ["https://example.com"],
      "fields": [
        { "id": "f_host", "label": "主机", "kind": "text", "value": "10.0.0.1" },
        { "id": "f_pass", "label": "密码", "kind": "password", "value": "fake-pass" }
      ],
      "notes": "",
      "tags": ["ycc"],
      "attachments": [
        { "blob_id": "44444444-4444-4444-8444-444444444444", "name": "证书.pem", "size": 1234,
          "key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" }
      ],
      "sensitivity": "normal",
      "ai_readable": false,
      "created_at": "2026-12-14T08:00:00Z",
      "updated_at": "2026-12-14T08:00:00Z",
      "updated_by_device": "55555555-5555-4555-8555-555555555555",
      "trashed": false
    }"#;

    #[test]
    fn parses_doc_example() {
        let item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        assert_eq!(item.title, "测试库");
        assert_eq!(item.fields[1].kind, FieldKind::Password);
        assert_eq!(item.fields[1].value.expose(), "fake-pass");
        assert_eq!(item.attachments[0].size, 1234);
        assert_eq!(item.created_at, t("2026-12-14T08:00:00Z"));
        let back = serde_json::to_value(&item).unwrap();
        assert_eq!(back["created_at"], "2026-12-14T08:00:00Z");
        assert_eq!(
            back["attachments"][0]["key"],
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        );
    }

    #[test]
    fn tombstone_drops_content_and_permits_purge() {
        let mut item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        item.extra
            .insert("future_top".into(), serde_json::json!("fake-secret"));
        let dev = Uuid::from_u128(9);
        let now = t("2026-12-20T00:00:00Z");
        let tomb = item.tombstone(now, dev);
        assert!(tomb.purged && tomb.trashed);
        assert_eq!(tomb.purged_at, Some(now));
        assert_eq!(tomb.purged_by_device, Some(dev));
        assert_eq!(tomb.updated_by_device, dev);
        assert_eq!(tomb.created_at, item.created_at);
        let json = serde_json::to_string(&tomb).unwrap();
        for leak in [
            "测试库",
            "fake-pass",
            "example.com",
            "证书",
            "ycc",
            "fake-secret",
        ] {
            assert!(!json.contains(leak), "墓碑不能带 {leak}");
        }
        assert!(tomb.permits_purge(now));
        // 普通条目的 JSON 不多出墓碑字段。
        let plain = serde_json::to_value(&item).unwrap();
        assert!(plain.get("purged").is_none() && plain.get("purged_at").is_none());

        // 回收站里满 30 天才行；不在回收站、只自称 purged 却没有删除时间，都不行。
        item.trashed = true;
        item.updated_at = t("2026-12-01T00:00:00Z");
        assert!(!item.permits_purge(t("2026-12-30T23:59:59Z")));
        assert!(item.permits_purge(t("2026-12-31T00:00:00Z")));
        item.trashed = false;
        assert!(!item.permits_purge(t("2027-06-01T00:00:00Z")));
        let mut fake = tomb.clone();
        fake.purged_at = None;
        fake.updated_at = now;
        assert!(!fake.permits_purge(now));
        let mut untrashed = tomb;
        untrashed.trashed = false;
        assert!(!untrashed.permits_purge(now));
    }

    #[test]
    fn unknown_fields_are_preserved() {
        let mut v: serde_json::Value = serde_json::from_str(DOC_ITEM).unwrap();
        v["future_top"] = serde_json::json!({"a": [1, 2]});
        v["fields"][0]["future_field"] = serde_json::json!("x");
        v["fields"][1]["kind"] = serde_json::json!("credit_card");
        v["attachments"][0]["mime"] = serde_json::json!("text/plain");
        let item: Item = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(
            item.fields[1].kind,
            FieldKind::Unknown("credit_card".into())
        );
        assert!(item.fields[1].kind.is_secret());
        let back = serde_json::to_value(&item).unwrap();
        assert_eq!(back, v);

        let g: Group = serde_json::from_str(
            r#"{"name":"公司","icon":"building","default_sensitivity":"high","color":"red"}"#,
        )
        .unwrap();
        assert_eq!(g.default_sensitivity, Sensitivity::High);
        let gj = serde_json::to_value(&g).unwrap();
        assert_eq!(gj["color"], "red");
        assert!(gj.get("updated_at").is_none());
    }

    #[test]
    fn missing_sensitivity_is_an_error() {
        let mut v: serde_json::Value = serde_json::from_str(DOC_ITEM).unwrap();
        v.as_object_mut().unwrap().remove("sensitivity");
        assert!(serde_json::from_value::<Item>(v).is_err());
    }

    #[test]
    fn debug_redacts_plaintext_and_unknown_fields() {
        let mut item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        let mut group = Group::new("private", Sensitivity::High);
        let patch = ItemPatch {
            notes: Some("private".into()),
            ..Default::default()
        };
        item.notes = "private".into();
        item.urls.push("private".into());
        for extra in [
            &mut item.extra,
            &mut item.fields[0].extra,
            &mut item.attachments[0].extra,
            &mut group.extra,
        ] {
            extra.insert("future".into(), "private".into());
        }
        let field = &item.fields[0];
        let attachment = &item.attachments[0];
        let dbg = format!("{item:?} {group:?} {field:?} {attachment:?} {patch:?}");
        assert!(!dbg.contains("private"));
    }

    #[test]
    fn secret_equality_checks_every_byte_and_length() {
        let s = SecretString::new("abc");
        assert_eq!(s, s.clone());
        for other in ["xbc", "abx", "ab", "abc\0"] {
            assert_ne!(s, SecretString::new(other));
        }
        let item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        let mut other = item.clone();
        let mut bytes = [0; 32];
        bytes[31] = 1;
        other.attachments[0].key = AttachmentKey::from_bytes(bytes);
        assert_ne!(item, other);
    }

    #[test]
    fn debug_hides_values() {
        let item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        let dbg = format!("{item:?}");
        assert!(!dbg.contains("fake-pass"));
        assert!(!dbg.contains("10.0.0.1"));
        assert!(!dbg.contains("AAAAAAAA"));
    }

    #[test]
    fn ids() {
        let mut rng = DeterministicRng::from_seed_u64(9);
        let f = new_field_id(&mut rng);
        assert_eq!(f.len(), 10);
        assert!(f.starts_with("f_"));
        assert!(f[2..]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        let id = new_id(&mut rng);
        assert_eq!(id.get_version_num(), 4);
    }

    #[test]
    fn patch_apply() {
        let mut rng = DeterministicRng::from_seed_u64(10);
        let mut item: Item = serde_json::from_str(DOC_ITEM).unwrap();
        let dev = Uuid::from_u128(9);
        let patch: ItemPatch = serde_json::from_str(
            r#"{ "title": "新标题",
                 "fields": [
                   { "op": "add", "label": "端口", "kind": "text", "value": "5432" },
                   { "op": "set", "id": "f_pass", "value": "new-pass" },
                   { "op": "remove", "id": "f_host" } ] }"#,
        )
        .unwrap();
        assert!(!patch.touches_protected());
        item.apply_patch(&patch, t("2026-12-15T00:00:00Z"), dev, &mut rng)
            .unwrap();
        assert_eq!(item.title, "新标题");
        assert_eq!(item.fields.len(), 2);
        assert_eq!(item.field("f_pass").unwrap().value.expose(), "new-pass");
        assert_eq!(item.fields[1].label, "端口");
        assert_eq!(item.updated_at, t("2026-12-15T00:00:00Z"));
        assert_eq!(item.updated_by_device, dev);

        // 重排
        let order = vec![item.fields[1].id.clone(), "f_pass".to_string()];
        let p2 = ItemPatch {
            field_order: Some(order.clone()),
            ..Default::default()
        };
        item.apply_patch(&p2, t("2026-12-15T00:00:01Z"), dev, &mut rng)
            .unwrap();
        assert_eq!(item.fields[0].id, order[0]);

        // 失败时原样不动
        let before = item.clone();
        let bad = ItemPatch {
            title: Some("不该生效".into()),
            fields: vec![FieldChange::Remove {
                id: "f_nope".into(),
            }],
            ..Default::default()
        };
        assert!(item
            .apply_patch(&bad, t("2026-12-16T00:00:00Z"), dev, &mut rng)
            .is_err());
        assert_eq!(item, before);

        let prot = ItemPatch {
            ai_readable: Some(true),
            ..Default::default()
        };
        assert!(prot.touches_protected());
        assert!(ItemPatch::default().is_empty());
    }

    #[test]
    fn helpers() {
        let mut rng = DeterministicRng::from_seed_u64(11);
        let mut item = Item::new(
            "login",
            "GitHub",
            Sensitivity::Normal,
            t("2026-01-01T00:00:00Z"),
            Uuid::nil(),
        );
        item.urls.push("https://github.com".into());
        item.fields
            .push(Field::new("用户名", FieldKind::Text, "octo", &mut rng));
        item.fields
            .push(Field::new("密码", FieldKind::Password, "pw", &mut rng));
        item.fields.push(Field::new(
            "网址",
            FieldKind::Url,
            "https://github.com",
            &mut rng,
        ));
        item.fields.push(Field::new(
            "网址2",
            FieldKind::Url,
            "https://gist.github.com",
            &mut rng,
        ));
        assert_eq!(
            item.all_urls(),
            vec!["https://github.com", "https://gist.github.com"]
        );
        assert_eq!(item.username_field().unwrap().value.expose(), "octo");
        assert_eq!(item.password_field().unwrap().value.expose(), "pw");
        assert!(item.totp_field().is_none());
    }
}
