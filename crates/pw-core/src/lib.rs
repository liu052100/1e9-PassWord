//! # pw-core — 1e9-PassWord 核心库
//!
//! **接口已定（2026-12-14）**。公开 API 一览见仓库 `docs/接口说明.md`。
//!
//! 纯逻辑：不碰网络、不依赖任何桌面平台 API、不依赖 tokio（以后移动端要复用）。
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`crypto`] | 底层算法：Argon2id、HKDF-SHA256、XChaCha20-Poly1305 信封、AAD |
//! | [`keys`] | 钥匙类型（AMK / GK / IK / 附件钥匙）与逐层包装、内容加解密 |
//! | [`account`] | 新建账户、解锁、改主密码 |
//! | [`share`] | 共享身份、邀请、授权和换钥匙 |
//! | [`secret_key`] | 额外密钥 `A1-...` 的生成、解析、显示 |
//! | [`model`] | 分组、条目、字段、附件、敏感度、条目修改（patch） |
//! | [`template`] | 内置模板与用户 `templates.toml` |
//! | [`reference`](mod@reference) | `pw://` 引用的解析、格式化、查找 |
//! | [`totp`] | 一次性验证码（RFC 6238） |
//! | [`password`] | 密码生成器 |
//! | [`merge`] | 冲突时挑胜者 |
//! | [`record`] | 记录种类、版本号规则、防回滚检查 |
//! | [`export`] | 加密导出 / 本地自动备份文件格式 |
//! | [`encoding`] | base64url（无填充）及其 serde 辅助 |
//! | [`rng`] | 随机数（系统随机源 + 测试用确定性随机源） |
//! | [`clock`] | 可注入的时钟 |
//!
//! 所有需要随机数的函数都接收 `&mut impl CryptoRng`，需要时间的函数都接收时间参数或
//! [`clock::Clock`]，方便测试注入。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod account;
pub mod clock;
pub mod crypto;
pub mod encoding;
mod error;
pub mod export;
pub mod keys;
pub mod merge;
pub mod model;
pub mod password;
pub mod record;
pub mod reference;
pub mod rng;
pub mod secret_key;
pub mod share;
pub mod template;
pub mod totp;

pub use error::{Error, RefPart, Result};

/// 重新导出，保证各 crate 用同一个版本。
pub use chrono;
/// 重新导出，保证各 crate 用同一个版本。
pub use rand_core;
/// 重新导出，保证各 crate 用同一个版本。
pub use uuid;
/// 重新导出，保证各 crate 用同一个版本。
pub use zeroize;

/// 本库版本号（来自 Cargo.toml）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
