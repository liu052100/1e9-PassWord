//! # pw-ssh — ssh-agent 协议实现
//!
//! 由“④ SSH 代理”这一路实现（需求见 `docs/需求与设计.md` §8，接口见 `docs/接口说明.md` 第 4 节）：
//!
//! - 协议：draft-miller-ssh-agent。支持 `REQUEST_IDENTITIES`、`SIGN_REQUEST`（RSA 按 flags 选
//!   rsa-sha2-256 / rsa-sha2-512，默认拒绝 ssh-rsa/SHA-1）；增删钥匙、锁定、智能卡、扩展
//!   一律回 `SSH_AGENT_FAILURE`（钥匙只来自密码库）。
//! - 钥匙：ed25519、RSA、ECDSA P-256 / P-384 / P-521；私钥文本支持 OpenSSH、PKCS#8、PKCS#1、SEC1（无口令）。
//! - 监听：Windows 命名管道（默认 `\\.\pipe\openssh-ssh-agent`，只允许当前用户）；
//!   Linux Unix socket（默认 `$XDG_RUNTIME_DIR/1e9pw/ssh.sock`，0600）。
//! - 钥匙从哪来、要不要确认：由 pw-agent 实现 [`SshKeySource`] 注入。
//!
//! ```no_run
//! # async fn demo(source: std::sync::Arc<dyn pw_ssh::SshKeySource>) -> Result<(), pw_ssh::Error> {
//! let config = pw_ssh::SshAgentConfig::platform_default()?;
//! pw_ssh::serve(config, source).await
//! # }
//! ```

// 平台 API（取调用方进程号、设置管道权限）需要 FFI，只在 `sys` 模块里放开。
#![deny(unsafe_code)]
#![warn(missing_docs)]

mod config;
mod error;
pub mod keys;
pub mod proto;
mod server;
mod source;
mod sys;

use std::sync::Arc;

pub use config::{ListenAddr, SshAgentConfig, DEFAULT_WINDOWS_PIPE, LINUX_SOCKET_RELATIVE};
pub use error::{Error, KeyError, PIPE_IN_USE_HINT, SOCKET_IN_USE_HINT};
pub use server::SshAgent;
pub use source::{
    BoxFuture, Caller, SignFlags, SignPurpose, SignRequest, SourceError, SshIdentity, SshKeySource,
};

/// 本库版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 本库依赖的核心库版本，确保依赖关系能编译。
pub const CORE_VERSION: &str = pw_core::VERSION;

/// 入口：监听 `config.listen`，一直服务到返回的 future 被丢弃（或监听出错）。
///
/// 地址被占用时立即返回 [`Error::AddressInUse`]，不会去停别的服务。
/// 需要先知道“监听成功没有”再放到后台跑的，用 [`SshAgent::bind`] + [`SshAgent::run`]。
/// 必须在启用 IO 和时间驱动的 tokio 运行时里调用。
pub async fn serve(config: SshAgentConfig, source: Arc<dyn SshKeySource>) -> Result<(), Error> {
    SshAgent::bind(&config)?.run(source).await
}
