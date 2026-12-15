//! # pw-proto — 1e9-PassWord 接口类型
//!
//! **接口已定（2026-12-14）**。公开 API 一览见仓库 `docs/接口说明.md`。
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`api`] | 服务端 HTTP API（v1）全部请求 / 响应类型、错误格式、路径、限额 |
//! | [`local`] | 本机通道协议：`hello`、全部请求与响应、`denied`、错误、渠道、模式 |
//! | [`codec`] | 本机通道帧编解码（4 字节大端长度 + JSON），可选 `tokio` 异步读写 |
//! | [`b64`] | base64url（无填充）serde 辅助（重新导出自 `pw_core::encoding`） |
//!
//! 依赖 `pw-core`（数据模型、钥匙包、KDF 参数等类型直接复用），不依赖 tokio（除非打开 `tokio` feature）。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod api;
pub mod codec;
pub mod local;

/// base64url（无填充）serde 辅助：`Base64Url` 新类型，以及 `#[serde(with = "pw_proto::b64::base64url")]`。
pub mod b64 {
    pub use pw_core::encoding::{base64url, base64url_array, decode_b64, encode_b64, Base64Url};
}

/// 重新导出 pw-core，保证各方用同一个版本。
pub use pw_core;

/// 本库版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
