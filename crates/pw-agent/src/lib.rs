//! # pw-agent — 后台代理
//!
//! 唯一拿着钥匙的进程：本地存储（本地模式 / 同步模式）、同步、本地自动备份、
//! 权限与确认、访问日志、本机通道、SSH 代理的钥匙来源。接口类型见 `pw-proto`，加密与数据模型见 `pw-core`。
//!
//! 入口：[`run_agent`]（`pw agent` 子命令调用）。其他程序（命令行、MCP、浏览器桥、桌面程序）
//! 只通过本机通道协议和它交互。
//!
//! 公开给其他路复用的模块：[`clipboard`]（复制后 30 秒清除）、[`autostart`]（开机自启）、
//! [`paths`]（数据目录与通道地址）。

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod access_log;
pub mod agent;
pub mod autostart;
pub mod backup;
mod checkup;
pub mod clipboard;
pub mod config;
pub mod confirm;
mod desktop;
pub mod error;
pub mod ipc;
mod mcp_http;
pub mod memlock;
pub mod paths;
pub mod policy;
pub mod remote;
pub mod secret_store;
mod sharing;
pub mod ssh;
pub mod store;
mod sync;
mod sys;
mod tasks;
mod vault;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod tests;

pub use agent::{Agent, Caller};
pub use config::AgentConfig;
pub use error::{AgentError, AgentResult};

/// 本库版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 本机通道协议版本（来自 pw-proto）。
pub const PROTOCOL_VERSION: u32 = pw_proto::local::PROTOCOL_VERSION;

/// 运行 agent：打开本地库、启动本机通道、SSH 代理和后台例行任务，直到收到 Ctrl+C / SIGTERM。
///
/// 退出时锁定（擦除内存里的钥匙）。
pub async fn run_agent(config: AgentConfig) -> AgentResult<()> {
    let agent = Agent::open(config.clone())?;
    let listener = ipc::Listener::bind(&config.channel_address)?;
    tracing::info!("pw agent 已启动，本机通道 {}", config.channel_address);
    let bg = agent.clone().spawn_background();
    let ssh = ssh::start(agent.clone(), &config.ssh);
    let start = agent.clone();
    let http = tokio::spawn(async move { start.http.start(&start).await });
    let serve = ipc::serve(listener, agent.clone());
    let result = tokio::select! {
        r = serve => r,
        _ = shutdown_signal() => { tracing::info!("收到退出信号"); Ok(()) }
    };
    http.abort();
    agent.http.stop().await;
    bg.abort();
    if let Some(h) = ssh {
        h.abort();
    }
    agent.lock_now();
    result
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
