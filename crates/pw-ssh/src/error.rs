//! 错误类型。报错信息里不出现私钥内容。

/// 启动 / 监听时的错误。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// 地址被别的程序占着（Windows：1Password 的 SSH 代理或 Windows 自带 `ssh-agent` 服务还在跑；
    /// Linux：已有另一个代理在这个 socket 上监听）。pw-ssh 不会去停别的服务。
    #[error("{addr} 已被占用：{hint}")]
    AddressInUse {
        /// 地址。
        addr: String,
        /// 给用户的提示。
        hint: &'static str,
    },
    /// 本平台不支持这种地址（比如在 Linux 上用命名管道）。
    #[error("本平台不支持这种监听地址：{0}")]
    Unsupported(String),
    /// Linux 上没设 `XDG_RUNTIME_DIR`，没法确定默认 socket 位置。
    #[error("没有设置 XDG_RUNTIME_DIR，请在配置里写明 SSH 代理的 socket 路径")]
    NoRuntimeDir,
    /// 其他 IO 错误。
    #[error("SSH 代理 IO 错误：{0}")]
    Io(#[from] std::io::Error),
}

/// Windows 上管道被占时的提示。
pub const PIPE_IN_USE_HINT: &str =
    "请先关掉 1Password 的 SSH 代理，并停掉 Windows 自带的 ssh-agent 服务\
（管理员 PowerShell：Stop-Service ssh-agent; Set-Service ssh-agent -StartupType Disabled），\
或在配置里换一个管道名";

/// Linux 上 socket 被占时的提示。
pub const SOCKET_IN_USE_HINT: &str =
    "已有另一个 SSH 代理在这个 socket 上监听，请先停掉它或换一个路径";

/// 解析私钥 / 公钥时的错误（不含钥匙内容）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// 认不出的格式。
    #[error("认不出的私钥格式（支持 OpenSSH、PKCS#8、PKCS#1、SEC1 的 PEM 文本）")]
    UnknownFormat,
    /// 私钥带口令（应在导入时解开）。
    #[error("私钥带口令，请在导入时先解开")]
    Encrypted,
    /// 不支持的钥匙类型。
    #[error("不支持的钥匙类型：{0}（支持 ed25519、RSA、ECDSA P-256/P-384/P-521）")]
    UnsupportedAlgorithm(String),
    /// 内容损坏。
    #[error("钥匙内容无效")]
    Invalid,
    /// 私钥与请求的公钥不一致。
    #[error("私钥和请求的公钥不一致")]
    Mismatch,
    /// 签名失败。
    #[error("签名失败")]
    Sign,
}
