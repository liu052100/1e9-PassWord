use std::fmt;

/// pw-core 统一错误类型。
///
/// 报错信息里**不会**出现任何密钥值或字段值（JSON 解析错误只报类别和位置）。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// 解锁失败。故意不区分是主密码错还是额外密钥错。
    #[error("解锁失败：主密码或额外密钥不正确")]
    UnlockFailed,
    /// 解密失败：钥匙不对、密文被改动或被调包（AAD 不符）。
    #[error("解密失败：密文已损坏、被调包或钥匙不对")]
    Decrypt,
    /// 密文信封格式不对（太短、版本号不认识）。
    #[error("密文格式不正确：{0}")]
    Envelope(&'static str),
    /// 密钥派生参数不合法。
    #[error("密钥派生参数不正确：{0}")]
    Kdf(String),
    /// 额外密钥的文本格式不对。
    #[error("额外密钥格式不正确：{0}")]
    SecretKeyFormat(&'static str),
    /// 钥匙长度不对等。
    #[error("钥匙格式不正确：{0}")]
    KeyFormat(&'static str),
    /// JSON / base64 等数据格式不对。
    #[error("数据格式不正确：{0}")]
    Format(String),
    /// 引用文本格式不对。
    #[error("引用格式不正确：{0}")]
    InvalidReference(String),
    /// 引用找不到目标。
    #[error("找不到{what}：{name}")]
    NotFound {
        /// 哪一段找不到。
        what: RefPart,
        /// 引用里写的名称或编号。
        name: String,
    },
    /// 引用按名称匹配到多个目标。
    #[error("{what}“{name}”有歧义：匹配到 {count} 个，请改用编号引用（pw://id:…）")]
    Ambiguous {
        /// 哪一段有歧义。
        what: RefPart,
        /// 引用里写的名称。
        name: String,
        /// 匹配到的个数。
        count: usize,
    },
    /// 模板文件不正确。
    #[error("模板文件不正确：{0}")]
    Template(String),
    /// 一次性验证码设置不正确。
    #[error("一次性验证码设置不正确：{0}")]
    Totp(String),
    /// 密码生成参数不正确。
    #[error("密码生成参数不正确：{0}")]
    PasswordPolicy(String),
    /// 条目修改（patch）不合法。
    #[error("条目修改不正确：{0}")]
    Patch(String),
    /// 附件超过大小上限。
    #[error("附件超过 100 MB 上限")]
    AttachmentTooLarge,
    /// 版本号不对（例如服务端给的版本比本地见过的旧——可能被回滚）。
    #[error("版本号不正确：{0}")]
    Version(String),
    /// 加密导出 / 备份文件不正确。
    #[error("备份文件不正确：{0}")]
    Export(String),
}

/// pw-core 的 `Result`。
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// 引用的三段：分组 / 条目 / 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefPart {
    /// 分组
    Group,
    /// 条目
    Item,
    /// 字段
    Field,
}

impl fmt::Display for RefPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RefPart::Group => "分组",
            RefPart::Item => "条目",
            RefPart::Field => "字段",
        })
    }
}

/// 把 serde_json 错误转成不含任何值的错误（serde_json 的原始信息可能带上字段值）。
pub(crate) fn json_error(e: &serde_json::Error) -> Error {
    let kind = match e.classify() {
        serde_json::error::Category::Io => "读写",
        serde_json::error::Category::Syntax => "语法",
        serde_json::error::Category::Data => "数据类型",
        serde_json::error::Category::Eof => "意外结束",
    };
    Error::Format(format!(
        "JSON {kind}错误（第 {} 行第 {} 列）",
        e.line(),
        e.column()
    ))
}
