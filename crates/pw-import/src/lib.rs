//! # pw-import — 从 1Password `.1pux` 导入
//!
//! `.1pux` 是一个 zip：`export.data`（JSON：账户 → 保险库 → 条目）加 `files/` 目录（附件原文件，
//! 文件名是 `<documentId>__<原文件名>`）。本库只做**纯解析**：把它转成 [`ImportBundle`]（分组 + 条目 +
//! 待上传的附件原文件）和一份 [`ImportReport`]；加密、写库、上传附件由 pw-agent 的 `import_1pux` 请求处理。
//!
//! 映射规则（详见 `docs/接口说明.md` 的 “pw-import” 一节）：
//!
//! - 保险库 → 分组（同名保险库加 “ (2)” 区分；名字是“公司”的分组默认高敏感）。
//! - 类别 → 模板：登录、密码 → `login`；安全笔记 → `secure_note`；API 凭据 → `api_key`；
//!   数据库 → `database`；服务器 → `server`；SSH 密钥 → `ssh_key`。其余类别（信用卡、身份、文档……以及
//!   不认识的类别）一律转成 `secure_note`，所有字段保留为自定义字段，并记进报告。
//! - 字段类型：隐藏字段 → `password`；TOTP / otpauth → `totp`；网址 → `url`；邮箱 → `email`；
//!   日期 → `date`（`YYYY-MM-DD`）；多行 → `multiline`；SSH 私钥 → `ssh_private_key`；其余 → `text`。
//! - 网址列表、标签、备注、附件都保留；归档 / 回收站里的条目导入后放进回收站（`Item::trashed = true`）。
//! - 跳过的内容（1Password 的旧密码历史、条目间引用、找不到的附件、超过 100 MB 的附件）写进报告并注明原因。
//!
//! 报告和错误信息里只有保险库名、条目标题、类别名这类元数据，**不含任何字段值**。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use pw_core::chrono::{DateTime, TimeZone, Utc};
use pw_core::model::{
    Field, FieldKind, Group, Item, SecretString, Sensitivity, MAX_ATTACHMENT_SIZE,
};
use pw_core::rng::CryptoRng;
use pw_core::template::{builtin_templates, find_template, Template};
use pw_core::uuid::Uuid;
use pw_core::zeroize::Zeroizing;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Seek};
use std::path::Path;

/// `export.data` 的大小上限（防止压缩炸弹）：512 MiB。
pub const MAX_EXPORT_DATA: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_ATTACHMENTS_TOTAL: u64 = 512 * 1024 * 1024;

fn limit() -> ImportError {
    ImportError::Format("导出文件内容过多，请分批导入".into())
}

fn zip_error(e: zip::result::ZipError) -> ImportError {
    match e {
        zip::result::ZipError::Io(e) => ImportError::Io(e.kind().into()),
        _ => ImportError::Zip("压缩包结构不正确".into()),
    }
}

/// 导入出错。消息里不含任何字段值。
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// 读文件出错
    #[error("读取导出文件失败：{0}")]
    Io(#[from] std::io::Error),
    /// 不是合法的 zip
    #[error("不是有效的 .1pux 文件（zip 格式不对）：{0}")]
    Zip(String),
    /// zip 里没有 `export.data`
    #[error("不是有效的 .1pux 文件：缺少 export.data")]
    MissingExportData,
    /// `export.data` 太大
    #[error("export.data 超过 {} MiB，拒绝读取", MAX_EXPORT_DATA / 1024 / 1024)]
    TooLarge,
    /// `export.data` 不是预期的 JSON 结构（只报类别和位置，不含内容）
    #[error("export.data 格式不对：{0}")]
    Format(String),
}

/// 本库的结果类型。
pub type Result<T> = std::result::Result<T, ImportError>;

// ---------------------------------------------------------------------------
// 输出类型
// ---------------------------------------------------------------------------

/// 解析出来的全部内容，按保险库分组。
#[derive(Debug, Clone, Default)]
pub struct ImportBundle {
    /// 分组（顺序同导出文件里保险库的顺序，和 [`ImportReport::vaults`] 一一对应）
    pub groups: Vec<ImportGroup>,
}

impl ImportBundle {
    /// 条目总数（含回收站）。
    pub fn item_count(&self) -> usize {
        self.groups.iter().map(|g| g.items.len()).sum()
    }

    /// 附件总数。
    pub fn attachment_count(&self) -> usize {
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .map(|i| i.attachments.len())
            .sum()
    }
}

/// 一个保险库 → 一个分组。
#[derive(Debug, Clone)]
pub struct ImportGroup {
    /// 1Password 保险库编号（只作参考）
    pub source_id: String,
    /// 分组内容（名称、默认敏感度）
    pub group: Group,
    /// 条目
    pub items: Vec<ImportItem>,
}

/// 一个条目。
#[derive(Debug, Clone)]
pub struct ImportItem {
    /// 1Password 条目编号（只作参考）
    pub source_id: String,
    /// 1Password 类别名（中文，如“信用卡”）
    pub category: String,
    /// 条目内容。`attachments` 为空（附件见下面）；`updated_by_device` 是全零编号，agent 保存时应换成本机设备；
    /// `sensitivity` 是分组默认值；`trashed = true` 表示来自归档 / 回收站。
    pub item: Item,
    /// 待加密上传的附件原文件
    pub attachments: Vec<PendingAttachment>,
}

/// 一个附件原文件（明文，丢弃时擦除）。
#[derive(Clone)]
pub struct PendingAttachment {
    /// 文件名
    pub name: String,
    /// 文件内容
    pub data: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for PendingAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAttachment")
            .field("name", &self.name)
            .field("len", &self.data.len())
            .finish()
    }
}

/// 导入报告（只有元数据，不含任何值）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// 每个保险库的情况（顺序同 [`ImportBundle::groups`]）
    pub vaults: Vec<VaultReport>,
    /// 附件总数
    pub attachments: u32,
    /// 没有对应模板、转成安全笔记的条目
    pub converted_to_note: Vec<ConvertedItem>,
    /// 跳过的内容及原因
    pub skipped: Vec<SkippedContent>,
}

/// 一个保险库的导入情况。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultReport {
    /// 保险库名（同名时已加 “ (2)”）
    pub name: String,
    /// 导入的条目数（含放进回收站的）
    pub items: u32,
    /// 其中来自归档 / 回收站、放进回收站的条目数
    pub trashed: u32,
    /// 附件数
    pub attachments: u32,
}

/// 转成安全笔记的条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertedItem {
    /// 保险库名
    pub vault: String,
    /// 条目标题
    pub title: String,
    /// 原来的类别（中文名，不认识的写“未知类别（编号）”）
    pub category: String,
}

/// 跳过的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedContent {
    /// 保险库名
    pub vault: String,
    /// 条目标题（整条跳过或保险库级别的问题时为空）
    #[serde(default)]
    pub title: Option<String>,
    /// 跳过了什么
    pub what: String,
    /// 原因
    pub reason: String,
}

impl ImportReport {
    /// 条目总数。
    pub fn total_items(&self) -> u32 {
        self.vaults.iter().map(|v| v.items).sum()
    }

    /// 转成本机通道的 `import_report`。`group_ids` 是 agent 给每个保险库实际用的分组编号
    /// （顺序同 [`ImportReport::vaults`]，缺的填全零编号）。转成安全笔记和跳过的明细写进 `warnings`。
    pub fn to_proto(&self, group_ids: &[Uuid]) -> pw_proto::local::ImportReport {
        let vaults = self
            .vaults
            .iter()
            .enumerate()
            .map(|(i, v)| pw_proto::local::ImportedVault {
                name: v.name.clone(),
                group_id: group_ids.get(i).copied().unwrap_or(Uuid::nil()),
                items: v.items,
            })
            .collect();
        let mut warnings = Vec::new();
        for c in &self.converted_to_note {
            warnings.push(format!(
                "「{}」里的「{}」（{}）没有对应模板，已转成安全笔记，字段都保留为自定义字段",
                c.vault, c.title, c.category
            ));
        }
        for s in &self.skipped {
            match &s.title {
                Some(t) => warnings.push(format!(
                    "「{}」里的「{}」跳过了{}：{}",
                    s.vault, t, s.what, s.reason
                )),
                None => warnings.push(format!("「{}」跳过了{}：{}", s.vault, s.what, s.reason)),
            }
        }
        pw_proto::local::ImportReport {
            vaults,
            attachments: self.attachments,
            converted_to_note: self.converted_to_note.len() as u32,
            warnings,
        }
    }
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 解析选项（测试时注入时间和设备编号）。
#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    /// 条目没有创建 / 修改时间时用它
    pub now: DateTime<Utc>,
    /// 写进条目 `updated_by_device`
    pub device_id: Uuid,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            now: Utc::now(),
            device_id: Uuid::nil(),
        }
    }
}

/// 解析一个 `.1pux` 文件（给 pw-agent 的 `import_1pux` 用）。字段编号用系统随机数生成。
pub fn parse_1pux(path: impl AsRef<Path>) -> Result<(ImportBundle, ImportReport)> {
    let file = std::fs::File::open(path.as_ref())?;
    let mut rng = pw_core::rng::os_rng();
    parse_1pux_reader(
        std::io::BufReader::new(file),
        ImportOptions::default(),
        &mut rng,
    )
}

/// 从任意 `Read + Seek` 解析（测试用，时间和随机数可注入）。
pub fn parse_1pux_reader<R, G>(
    mut reader: R,
    opts: ImportOptions,
    rng: &mut G,
) -> Result<(ImportBundle, ImportReport)>
where
    R: Read + Seek,
    G: CryptoRng + ?Sized,
{
    // 先查目录条数和尾部元数据大小，避免 ZipArchive 为整个超大目录分配索引。
    let end = reader.seek(std::io::SeekFrom::End(0))?;
    let mut directory = zip::unstable::read::ZipIterable::try_new(&mut reader, Default::default())
        .map_err(zip_error)?;
    if directory.len() > MAX_ENTRIES {
        return Err(limit());
    }
    let first = directory
        .files()
        .map_err(zip_error)?
        .next()
        .ok_or(ImportError::MissingExportData)?
        .map_err(zip_error)?;
    if end.saturating_sub(first.central_header_start()) > 16 * 1024 * 1024 {
        return Err(limit());
    }
    let mut zip = zip::ZipArchive::new(reader).map_err(zip_error)?;
    if zip.has_duplicate_names() {
        return Err(ImportError::Zip("压缩包存在同名文件".into()));
    }
    let data = read_export_data(&mut zip)?;
    // 小标量组成的大数组展开为 Value 后远大于原文件，先限制结构复杂度。
    let mut quoted = false;
    let mut escape = false;
    let mut nodes = 0;
    for &byte in data.iter() {
        match byte {
            _ if escape => escape = false,
            b'\\' if quoted => escape = true,
            b'"' => quoted = !quoted,
            b',' | b'[' | b'{' if !quoted => {
                nodes += 1;
                if nodes > 2_000_000 {
                    return Err(limit());
                }
            }
            _ => {}
        }
    }
    let root: Value = serde_json::from_slice(&data).map_err(json_err)?;
    drop(data);
    let mut files = ZipFiles::new(zip);
    let mut p = Parser {
        opts,
        rng,
        templates: builtin_templates(),
        files: &mut files,
        bundle: ImportBundle::default(),
        report: ImportReport::default(),
        used_names: HashMap::new(),
        assigned: HashSet::new(),
        remaining_items: 100_000,
        report_budget: pw_proto::codec::MAX_FRAME_LEN,
    };
    p.parse_root(&root)?;
    let Parser { bundle, report, .. } = p;
    Ok((bundle, report))
}

fn json_err(e: serde_json::Error) -> ImportError {
    // serde_json 的 Display 可能带出值的片段，只报类别和位置
    ImportError::Format(format!(
        "{:?} 错误，第 {} 行第 {} 列",
        e.classify(),
        e.line(),
        e.column()
    ))
}

fn read_export_data<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Result<Zeroizing<Vec<u8>>> {
    let mut entry = match zip.by_name("export.data") {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Err(ImportError::MissingExportData),
        Err(e) => return Err(zip_error(e)),
    };
    if entry.size() > MAX_EXPORT_DATA {
        return Err(ImportError::TooLarge);
    }
    let mut buf = Zeroizing::new(Vec::new());
    (&mut entry)
        .take(MAX_EXPORT_DATA + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ImportError::Io(e.kind().into()))?;
    if buf.len() as u64 > MAX_EXPORT_DATA {
        return Err(ImportError::TooLarge);
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------
// 附件
// ---------------------------------------------------------------------------

struct ZipFiles<R> {
    zip: zip::ZipArchive<R>,
    names: HashMap<String, String>,
    remaining: u64,
}

enum FileLookup {
    Found(Zeroizing<Vec<u8>>),
    Missing,
    TooLarge,
}

impl<R: Read + Seek> ZipFiles<R> {
    fn new(zip: zip::ZipArchive<R>) -> Self {
        let mut names = HashMap::new();
        for name in zip.file_names().flatten() {
            if let Some(file) = name.strip_prefix("files/") {
                if file.contains(['/', '\\']) {
                    continue;
                }
                let id = file.split_once("__").map_or(file, |(id, _)| id);
                // 同一编号对应多个文件时不能猜测哪个是正确的附件。
                if !id.is_empty() {
                    names
                        .entry(id.to_string())
                        .and_modify(String::clear)
                        .or_insert_with(|| name.into_owned());
                }
            }
        }
        Self {
            zip,
            names,
            remaining: MAX_ATTACHMENTS_TOTAL,
        }
    }

    fn read(&mut self, document_id: &str) -> Result<FileLookup> {
        let Some(name) = self.names.get(document_id) else {
            return Ok(FileLookup::Missing);
        };
        if name.is_empty() {
            return Err(ImportError::Format("附件编号重复".into()));
        }
        let mut entry = self.zip.by_name(name).map_err(zip_error)?;
        if entry.size() > MAX_ATTACHMENT_SIZE {
            return Ok(FileLookup::TooLarge);
        }
        if entry.size() > self.remaining {
            return Err(limit());
        }
        let mut buf = Zeroizing::new(Vec::new());
        (&mut entry)
            .take(MAX_ATTACHMENT_SIZE.min(self.remaining) + 1)
            .read_to_end(&mut buf)
            .map_err(|e| ImportError::Io(e.kind().into()))?;
        self.remaining = self
            .remaining
            .checked_sub(buf.len() as u64)
            .ok_or_else(limit)?;
        if buf.len() as u64 > MAX_ATTACHMENT_SIZE {
            return Ok(FileLookup::TooLarge);
        }
        Ok(FileLookup::Found(buf))
    }
}

// ---------------------------------------------------------------------------
// 类别
// ---------------------------------------------------------------------------

/// 1Password 类别编号 → (模板编号, 中文名)。模板为 `None` 的转成安全笔记。
pub fn category_info(uuid: &str) -> (Option<&'static str>, String) {
    let (t, name) = match uuid {
        "001" => (Some("login"), "登录"),
        "002" => (None, "信用卡"),
        "003" => (Some("secure_note"), "安全笔记"),
        "004" => (None, "身份"),
        "005" => (Some("login"), "密码"),
        "006" => (None, "文档"),
        "100" => (None, "软件许可证"),
        "101" => (None, "银行账户"),
        "102" => (Some("database"), "数据库"),
        "103" => (None, "驾照"),
        "104" => (None, "户外执照"),
        "105" => (None, "会员"),
        "106" => (None, "护照"),
        "107" => (None, "奖励计划"),
        "108" => (None, "社会保障号"),
        "109" => (None, "无线路由器"),
        "110" => (Some("server"), "服务器"),
        "111" => (None, "电子邮件账户"),
        "112" => (Some("api_key"), "API 凭据"),
        "113" => (None, "医疗记录"),
        "114" => (Some("ssh_key"), "SSH 密钥"),
        "115" => (None, "加密钱包"),
        other => return (None, format!("未知类别（{other}）")),
    };
    (t, name.to_string())
}

/// 1Password 字段编号 → 模板字段显示名（按模板）。
fn template_slot(template: &str, field_id: &str) -> Option<&'static str> {
    let id = field_id.to_ascii_lowercase();
    match (template, id.as_str()) {
        ("api_key", "credential") => Some("密钥"),
        ("api_key", "type") => Some("所属平台"),
        ("api_key", "expires") => Some("到期日"),
        ("database", "hostname") => Some("主机"),
        ("database", "port") => Some("端口"),
        ("database", "database") => Some("库名"),
        ("database", "username") => Some("用户名"),
        ("database", "password") => Some("密码"),
        ("server", "url") => Some("主机"),
        ("server", "username") => Some("用户名"),
        ("server", "password") => Some("密码"),
        ("login", "username") => Some("用户名"),
        ("login", "password") => Some("密码"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 字段值转换
// ---------------------------------------------------------------------------

enum Converted {
    /// 普通字段
    Field(FieldKind, String),
    /// SSH 密钥
    SshKey {
        private: String,
        public: String,
        fingerprint: String,
    },
    /// 附件
    File { document_id: String, name: String },
    /// 跳过（原因）
    Skip(&'static str, &'static str),
    /// 空值，什么都不做
    Empty,
}

fn str_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn text_kind(s: &str, multiline: bool) -> FieldKind {
    if multiline || s.contains('\n') {
        FieldKind::Multiline
    } else {
        FieldKind::Text
    }
}

fn unix_to_date(secs: i64) -> Option<String> {
    Utc.timestamp_opt(secs, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d").to_string())
}

fn convert_value(value: &Value, multiline: bool) -> Converted {
    if value.is_array() || value.as_object().is_some_and(|obj| obj.len() > 1) {
        return Converted::Field(FieldKind::Password, value.to_string());
    }
    let Some(obj) = value.as_object() else {
        return match str_of(value) {
            Some(s) if !s.is_empty() => Converted::Field(text_kind(&s, multiline), s),
            _ => Converted::Empty,
        };
    };
    let Some((key, v)) = obj.iter().next() else {
        return Converted::Empty;
    };
    if v.is_null() {
        return Converted::Empty;
    }
    let simple = |kind: FieldKind| match str_of(v) {
        Some(s) if !s.is_empty() => Converted::Field(kind, s),
        _ => Converted::Empty,
    };
    match key.as_str() {
        "concealed" | "creditCardNumber" => simple(FieldKind::Password),
        "totp" => simple(FieldKind::Totp),
        "url" => simple(FieldKind::Url),
        "email" => match v {
            Value::Object(o) => match o.get("email_address").and_then(str_of) {
                Some(s) if !s.is_empty() => Converted::Field(FieldKind::Email, s),
                _ => Converted::Empty,
            },
            _ => simple(FieldKind::Email),
        },
        "date" => match v.as_i64() {
            Some(secs) => match unix_to_date(secs) {
                Some(d) => Converted::Field(FieldKind::Date, d),
                None => Converted::Field(FieldKind::Text, secs.to_string()),
            },
            None => simple(FieldKind::Date),
        },
        "monthYear" => match v.as_i64() {
            Some(n) if n > 0 => {
                Converted::Field(FieldKind::Text, format!("{:04}-{:02}", n / 100, n % 100))
            }
            _ => simple(FieldKind::Text),
        },
        "address" => match v {
            Value::Object(o) => {
                let parts: Vec<String> = ["street", "city", "state", "zip", "country"]
                    .iter()
                    .filter_map(|k| o.get(*k).and_then(str_of))
                    .filter(|s| !s.is_empty())
                    .collect();
                if parts.is_empty() {
                    Converted::Empty
                } else {
                    Converted::Field(FieldKind::Multiline, parts.join("\n"))
                }
            }
            _ => simple(FieldKind::Multiline),
        },
        "sshKey" => match v {
            Value::Object(o) => {
                let private = o.get("privateKey").and_then(str_of).unwrap_or_default();
                let meta = o.get("metadata");
                let get = |k: &str| {
                    meta.and_then(|m| m.get(k))
                        .and_then(str_of)
                        .unwrap_or_default()
                };
                if private.is_empty() {
                    Converted::Empty
                } else {
                    Converted::SshKey {
                        private,
                        public: get("publicKey"),
                        fingerprint: get("fingerprint"),
                    }
                }
            }
            _ => simple(FieldKind::SshPrivateKey),
        },
        "file" => match v {
            Value::Object(o) => Converted::File {
                document_id: o.get("documentId").and_then(str_of).unwrap_or_default(),
                name: o
                    .get("fileName")
                    .and_then(str_of)
                    .unwrap_or_else(|| "附件".into()),
            },
            _ => Converted::Empty,
        },
        "reference" => Converted::Skip(
            "一个指向其他条目的引用字段",
            "1e9-PassWord 没有条目间引用，请导入后手动关联",
        ),
        // string / phone / menu / gender / creditCardType 以及不认识的类型：保留成文本
        _ => match v {
            Value::String(s) if s.is_empty() => Converted::Empty,
            Value::String(s) => Converted::Field(text_kind(s, multiline), s.clone()),
            Value::Number(_) | Value::Bool(_) => simple(FieldKind::Text),
            other => {
                let s = other.to_string();
                Converted::Field(text_kind(&s, multiline), s)
            }
        },
    }
}

// ---------------------------------------------------------------------------
// 解析器
// ---------------------------------------------------------------------------

struct Parser<'a, G: ?Sized, R> {
    opts: ImportOptions,
    rng: &'a mut G,
    templates: Vec<Template>,
    files: &'a mut ZipFiles<R>,
    bundle: ImportBundle,
    report: ImportReport,
    used_names: HashMap<String, u32>,
    assigned: HashSet<String>,
    remaining_items: usize,
    report_budget: usize,
}

/// 正在组装的条目。
struct Draft {
    item: Item,
    attachments: Vec<PendingAttachment>,
}

impl<G: CryptoRng + ?Sized, R: Read + Seek> Parser<'_, G, R> {
    fn parse_root(&mut self, root: &Value) -> Result<()> {
        let accounts = root
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or_else(|| ImportError::Format("缺少 accounts 列表".into()))?;
        for account in accounts {
            let vaults = account
                .get("vaults")
                .and_then(Value::as_array)
                .ok_or_else(|| ImportError::Format("缺少 vaults 列表".into()))?;
            for vault in vaults {
                self.parse_vault(vault)?;
            }
        }
        Ok(())
    }

    fn unique_vault_name(&mut self, name: &str) -> String {
        let n = self.used_names.entry(name.to_string()).or_insert(0);
        loop {
            *n += 1;
            let candidate = if *n == 1 {
                name.to_owned()
            } else {
                format!("{name} ({n})")
            };
            if self.assigned.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn parse_vault(&mut self, vault: &Value) -> Result<()> {
        let attrs = vault.get("attrs");
        let raw_name = attrs
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("未命名保险库")
            .trim()
            .to_string();
        let name = self.unique_vault_name(&raw_name);
        let source_id = attrs
            .and_then(|a| a.get("uuid"))
            .and_then(str_of)
            .unwrap_or_default();
        let sensitivity = if raw_name == "公司" {
            Sensitivity::High
        } else {
            Sensitivity::Normal
        };
        let mut group = Group::new(name.clone(), sensitivity);
        group.updated_at = Some(self.opts.now);
        group.updated_by_device = Some(self.opts.device_id);

        let mut vr = VaultReport {
            name: name.clone(),
            items: 0,
            trashed: 0,
            attachments: 0,
        };
        let mut items = Vec::new();
        let raw_items = vault
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| ImportError::Format("缺少 items 列表".into()))?;
        if self.bundle.groups.len() >= MAX_ENTRIES || raw_name.len() > 1024 {
            return Err(limit());
        }
        self.remaining_items = self
            .remaining_items
            .checked_sub(raw_items.len())
            .ok_or_else(limit)?;
        for raw in raw_items {
            // 有的导出版本把条目包在 {"item": {...}} 里
            let raw = raw.get("item").filter(|v| v.is_object()).unwrap_or(raw);
            let imported = self.parse_item(&name, raw, sensitivity)?;
            vr.items += 1;
            if imported.item.trashed {
                vr.trashed += 1;
            }
            vr.attachments += imported.attachments.len() as u32;
            items.push(imported);
        }
        self.report.attachments += vr.attachments;
        self.report.vaults.push(vr);
        self.bundle.groups.push(ImportGroup {
            source_id,
            group,
            items,
        });
        Ok(())
    }

    fn time(&self, v: Option<&Value>) -> DateTime<Utc> {
        v.and_then(Value::as_i64)
            .and_then(|s| Utc.timestamp_opt(s, 0).single())
            .unwrap_or(self.opts.now)
    }

    fn skip(
        &mut self,
        vault: &str,
        title: &str,
        what: impl Into<String>,
        reason: impl Into<String>,
    ) -> Result<()> {
        let what = what.into();
        let reason = reason.into();
        self.report_budget = self
            .report_budget
            .checked_sub(vault.len() + title.len() + what.len() + reason.len())
            .ok_or_else(limit)?;
        self.report.skipped.push(SkippedContent {
            vault: vault.to_string(),
            title: Some(title.to_string()),
            what,
            reason,
        });
        Ok(())
    }

    fn parse_item(
        &mut self,
        vault: &str,
        raw: &Value,
        group_default: Sensitivity,
    ) -> Result<ImportItem> {
        if !raw.is_object() || raw.get("item").is_some() {
            return Err(ImportError::Format("条目格式不正确".into()));
        }
        let overview = raw.get("overview").unwrap_or(&Value::Null);
        let details = raw.get("details").unwrap_or(&Value::Null);
        if (!overview.is_null() && !overview.is_object())
            || (!details.is_null() && !details.is_object())
            || ["sections", "loginFields"].iter().any(|k| {
                details
                    .get(k)
                    .is_some_and(|v| !v.is_null() && !v.is_array())
            })
        {
            return Err(ImportError::Format("条目内容格式不正确".into()));
        }
        let title = overview
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("（无标题）")
            .to_string();
        if title.len() > 4096 {
            return Err(limit());
        }
        let category_uuid = raw.get("categoryUuid").and_then(str_of).unwrap_or_default();
        let (template_id, category) = category_info(&category_uuid);
        let converted = template_id.is_none();
        let template_id = template_id.unwrap_or("secure_note");
        if converted {
            self.report_budget = self
                .report_budget
                .checked_sub(vault.len() + title.len() + category.len())
                .ok_or_else(limit)?;
            self.report.converted_to_note.push(ConvertedItem {
                vault: vault.to_string(),
                title: title.clone(),
                category: category.clone(),
            });
        }
        let created = self.time(raw.get("createdAt"));
        let updated = self.time(raw.get("updatedAt"));
        let template = find_template(&self.templates, template_id)
            .expect("内置模板一定存在")
            .clone();
        let mut item = template.instantiate(
            title.clone(),
            group_default,
            created,
            self.opts.device_id,
            self.rng,
        );
        item.updated_at = updated.max(created);
        let state = raw.get("state").and_then(Value::as_str).unwrap_or("active");
        item.trashed = matches!(state, "archived" | "deleted" | "trashed")
            || raw.get("trashed").and_then(Value::as_bool).unwrap_or(false);

        // 标签
        if let Some(tags) = overview.get("tags").and_then(Value::as_array) {
            item.tags = tags
                .iter()
                .filter_map(str_of)
                .filter(|t| !t.is_empty())
                .collect();
        }

        let mut d = Draft {
            item,
            attachments: Vec::new(),
        };

        // 网址：登录模板的“网址”字段放主网址，其余放网址列表
        let mut urls: Vec<String> = Vec::new();
        if let Some(u) = overview.get("url").and_then(Value::as_str) {
            if !u.is_empty() {
                urls.push(u.to_string());
            }
        }
        if let Some(list) = overview.get("urls").and_then(Value::as_array) {
            if list.len() > 4096 {
                return Err(limit());
            }
            for u in list {
                if let Some(s) = u.get("url").and_then(Value::as_str) {
                    if !s.is_empty() && !urls.iter().any(|x| x == s) {
                        urls.push(s.to_string());
                    }
                }
            }
        }
        if template_id == "login" && !urls.is_empty() {
            let primary = urls.remove(0);
            self.put(&mut d, Some("网址"), "网址", FieldKind::Url, primary);
        }
        d.item.urls = urls;

        // 备注
        let notes = details
            .get("notesPlain")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if template_id == "secure_note" {
            if !notes.is_empty() {
                self.put(&mut d, Some("正文"), "正文", FieldKind::Multiline, notes);
            }
        } else {
            d.item.notes = notes;
        }

        // 登录表单字段
        if let Some(lf) = details.get("loginFields").and_then(Value::as_array) {
            if lf.len() > 4096 {
                return Err(limit());
            }
            for f in lf {
                let value = f.get("value").and_then(str_of).unwrap_or_default();
                if value.is_empty() {
                    continue;
                }
                let designation = f.get("designation").and_then(Value::as_str).unwrap_or("");
                let field_type = f.get("fieldType").and_then(Value::as_str).unwrap_or("T");
                let name = f
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("表单字段");
                let (slot, kind, label) = match designation {
                    "username" => (Some("用户名"), FieldKind::Text, "用户名"),
                    "password" => (Some("密码"), FieldKind::Password, "密码"),
                    _ => (
                        None,
                        match field_type {
                            "P" => FieldKind::Password,
                            "E" => FieldKind::Email,
                            "U" => FieldKind::Url,
                            _ => FieldKind::Text,
                        },
                        name,
                    ),
                };
                let slot = slot.filter(|_| template_id == "login");
                self.put(&mut d, slot, label, kind, value);
            }
        }

        // “密码”类别的密码
        if let Some(pw) = details.get("password").and_then(Value::as_str) {
            if !pw.is_empty() {
                let slot = (template_id == "login").then_some("密码");
                self.put(&mut d, slot, "密码", FieldKind::Password, pw.to_string());
            }
        }

        // 文档类别的主文件
        if let Some(doc) = details.get("documentAttributes").filter(|v| v.is_object()) {
            let document_id = doc.get("documentId").and_then(str_of).unwrap_or_default();
            let name = doc
                .get("fileName")
                .and_then(str_of)
                .unwrap_or_else(|| "文档".into());
            self.attach(vault, &title, &mut d, &document_id, name)?;
        }

        // 分区字段
        if let Some(sections) = details.get("sections").and_then(Value::as_array) {
            for section in sections {
                let fields = section
                    .get("fields")
                    .and_then(Value::as_array)
                    .ok_or_else(|| ImportError::Format("分区字段列表格式不正确".into()))?;
                if fields.len() + d.item.fields.len() > 4096 {
                    return Err(limit());
                }
                for f in fields {
                    self.section_field(vault, &title, template_id, &mut d, f)?;
                }
            }
        }

        // 1Password 的旧密码历史：不导入
        if let Some(h) = details.get("passwordHistory").and_then(Value::as_array) {
            if !h.is_empty() {
                self.skip(
                    vault,
                    &title,
                    format!("{} 条旧密码（1Password 密码历史）", h.len()),
                    "1e9-PassWord 只保留在本程序里产生的历史版本，1Password 的旧密码历史不导入",
                )?;
            }
        }

        let source_id = raw.get("uuid").and_then(str_of).unwrap_or_default();
        Ok(ImportItem {
            source_id,
            category,
            item: d.item,
            attachments: d.attachments,
        })
    }

    fn section_field(
        &mut self,
        vault: &str,
        title: &str,
        template_id: &str,
        d: &mut Draft,
        f: &Value,
    ) -> Result<()> {
        let id = f.get("id").and_then(Value::as_str).unwrap_or("");
        let label = f
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or(Some(id).filter(|s| !s.is_empty()))
            .unwrap_or("字段")
            .to_string();
        let multiline = f.get("multiline").and_then(Value::as_bool).unwrap_or(false);
        let value = f
            .get("value")
            .ok_or_else(|| ImportError::Format("缺少字段内容".into()))?;
        match convert_value(value, multiline) {
            Converted::Empty => {}
            Converted::Skip(what, reason) => {
                self.skip(vault, title, format!("{what}「{label}」"), reason)?;
            }
            Converted::Field(kind, v) => {
                let slot = if kind == FieldKind::Totp && template_id == "login" {
                    Some("一次性验证码")
                } else {
                    template_slot(template_id, id)
                };
                self.put(d, slot, &label, kind, v);
            }
            Converted::SshKey {
                private,
                public,
                fingerprint,
            } => {
                let ssh = template_id == "ssh_key";
                self.put(
                    d,
                    ssh.then_some("私钥"),
                    &label,
                    FieldKind::SshPrivateKey,
                    private,
                );
                if !public.is_empty() {
                    self.put(d, ssh.then_some("公钥"), "公钥", FieldKind::Text, public);
                }
                if !fingerprint.is_empty() {
                    self.put(
                        d,
                        ssh.then_some("指纹"),
                        "指纹",
                        FieldKind::Text,
                        fingerprint,
                    );
                }
            }
            Converted::File { document_id, name } => {
                self.attach(vault, title, d, &document_id, name)?;
            }
        }
        Ok(())
    }

    fn attach(
        &mut self,
        vault: &str,
        title: &str,
        d: &mut Draft,
        document_id: &str,
        name: String,
    ) -> Result<()> {
        let name = name
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !matches!(*s, "" | "." | "..") && !s.contains([':', '\0']))
            .unwrap_or("附件")
            .to_owned();
        match self.files.read(document_id)? {
            FileLookup::Found(data) => d.attachments.push(PendingAttachment { name, data }),
            FileLookup::Missing => self.skip(
                vault,
                title,
                format!("附件「{name}」"),
                "导出文件的 files/ 目录里找不到它",
            )?,
            FileLookup::TooLarge => self.skip(
                vault,
                title,
                format!("附件「{name}」"),
                "超过 100 MB 的附件上限",
            )?,
        }
        Ok(())
    }

    /// 放一个值：模板里有对应的空字段（`slot`）就填进去，否则新增一个自定义字段。
    fn put(
        &mut self,
        d: &mut Draft,
        slot: Option<&str>,
        label: &str,
        kind: FieldKind,
        value: String,
    ) {
        if let Some(slot) = slot {
            if let Some(f) = d
                .item
                .fields
                .iter_mut()
                .find(|f| f.label == slot && f.value.is_empty())
            {
                f.value = SecretString::new(value);
                // 模板是 text 而 1Password 标成隐藏 / 日期等时，保留更严格的类型
                if f.kind == FieldKind::Text && kind.is_secret() {
                    f.kind = kind;
                }
                return;
            }
        }
        let mut field = Field::new(label, kind, value, self.rng);
        while d.item.field(&field.id).is_some() {
            field.id = pw_core::model::new_field_id(self.rng);
        }
        d.item.fields.push(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_conversion() {
        use serde_json::json;
        let k = |v: Value| match convert_value(&v, false) {
            Converted::Field(k, s) => (k, s),
            _ => panic!("不是字段"),
        };
        assert_eq!(k(json!({"concealed":"x1"})).0, FieldKind::Password);
        assert_eq!(
            k(json!({"totp":"otpauth://totp/a?secret=AA"})).0,
            FieldKind::Totp
        );
        assert_eq!(k(json!({"url":"https://a"})).0, FieldKind::Url);
        assert_eq!(k(json!({"email":{"email_address":"a@b.c"}})).1, "a@b.c");
        assert_eq!(k(json!({"email":"a@b.c"})).0, FieldKind::Email);
        assert_eq!(
            k(json!({"date": 1_700_000_000})),
            (FieldKind::Date, "2023-11-14".into())
        );
        assert_eq!(k(json!({"monthYear": 202_712})).1, "2027-12");
        assert_eq!(k(json!({"string":"a\nb"})).0, FieldKind::Multiline);
        assert_eq!(k(json!({"phone":"123"})).0, FieldKind::Text);
        assert_eq!(k(json!({"creditCardNumber":"4111"})).0, FieldKind::Password);
        assert!(matches!(
            convert_value(&json!({"string":""}), false),
            Converted::Empty
        ));
        assert!(matches!(
            convert_value(&json!({"reference":"abc"}), false),
            Converted::Skip(..)
        ));
    }

    #[test]
    fn json_error_has_no_content() {
        let e = serde_json::from_slice::<Value>(b"{\"a\": \"fake-secret-value").unwrap_err();
        let msg = json_err(e).to_string();
        assert!(!msg.contains("fake-secret-value"));
    }

    #[test]
    fn repeated_attachments_consume_total_budget() {
        use std::io::{Cursor, Write};
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("files/D1__one", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"1234").unwrap();
        let zip = zip::ZipArchive::new(writer.finish().unwrap()).unwrap();
        let mut files = ZipFiles::new(zip);
        files.remaining = 7;
        assert!(matches!(files.read("D1"), Ok(FileLookup::Found(_))));
        assert!(files.read("D1").is_err());
    }

    #[test]
    fn excessive_json_structure_is_rejected_without_inflating_a_value_tree() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(&mut buf);
            z.start_file("export.data", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(br#"{"accounts":[],"unused":["#).unwrap();
            z.write_all(&b"0,".repeat(2_000_000)).unwrap();
            z.write_all(b"0]}").unwrap();
            z.finish().unwrap();
        }
        let opts = ImportOptions {
            now: DateTime::UNIX_EPOCH,
            device_id: Uuid::nil(),
        };
        assert!(parse_1pux_reader(
            buf,
            opts,
            &mut pw_core::rng::DeterministicRng::from_seed_u64(9)
        )
        .is_err());
    }

    #[test]
    fn categories() {
        assert_eq!(category_info("001").0, Some("login"));
        assert_eq!(category_info("114").0, Some("ssh_key"));
        assert_eq!(category_info("002").0, None);
        assert!(category_info("999").1.contains("999"));
    }
}
