//! agent 的启动配置。生产用 [`AgentConfig::from_env`]；测试可以注入时钟、确认器、服务端、随机数。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use pw_core::clock::{Clock, SystemClock};
use pw_core::crypto::KdfParams;

use crate::confirm::{system_confirmer, Confirmer};
use crate::paths::{self, Paths};
use crate::remote::{HttpRemoteFactory, RemoteFactory};

/// 随机数来源。生产只能用系统随机源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RngSource {
    /// 操作系统随机源
    #[default]
    Os,
    /// 确定性随机源（只给测试）
    #[cfg(any(test, feature = "testing"))]
    Seeded(u64),
}

/// SSH 代理设置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfig {
    /// 是否启动 SSH 代理
    pub enabled: bool,
    /// 监听地址（Windows 管道名 / Linux socket 路径）；空 = 平台默认
    pub address: Option<String>,
    /// 是否允许 RSA 使用 SHA-1 签名。默认关闭。
    pub allow_rsa_sha1: bool,
}

#[derive(serde::Deserialize, Default)]
struct FileConfig {
    desktop_path: Option<PathBuf>,
    #[serde(default)]
    ssh: FileSshConfig,
}

#[derive(serde::Deserialize, Default)]
struct FileSshConfig {
    #[serde(default)]
    allow_rsa_sha1: bool,
}

fn load_config(paths: &Paths) -> FileConfig {
    match std::fs::read_to_string(paths.config_dir.join("config.toml")) {
        Ok(text) => toml::from_str(&text).unwrap_or_else(|_| {
            // TOML 的原始错误可能带配置文件内容。
            tracing::warn!("config.toml 格式错误，使用默认配置");
            FileConfig::default()
        }),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("无法读取 config.toml，使用默认配置");
            }
            FileConfig::default()
        }
    }
}

/// agent 配置。
#[derive(Clone)]
pub struct AgentConfig {
    /// 优先启动的桌面程序绝对路径。
    pub desktop_path: Option<PathBuf>,
    /// 测试可指定托管程序，默认取 agent 同目录的 pw。
    pub mcp_http_exe: Option<PathBuf>,
    /// 数据目录
    pub paths: Paths,
    /// 本机通道地址（Windows 管道名 / Linux socket 路径）
    pub channel_address: String,
    /// 时钟
    pub clock: Arc<dyn Clock>,
    /// 高敏感确认器
    pub confirmer: Arc<dyn Confirmer>,
    /// 服务端客户端
    pub remote: Arc<dyn RemoteFactory>,
    /// 确认超时（文档定 60 秒）
    pub confirm_timeout: Duration,
    /// 默认备份目录
    pub default_backup_dir: PathBuf,
    /// 后台例行检查间隔（回收站清理、备份、同步）
    pub tick_interval: Duration,
    /// 同步模式下两次自动同步的最长间隔
    pub sync_interval: Duration,
    /// SSH 代理
    pub ssh: SshConfig,
    /// 本设备默认名
    pub device_name: String,
    pub(crate) kdf: KdfParams,
    pub(crate) rng: RngSource,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConfig")
            .field("paths", &self.paths)
            .field("channel_address", &self.channel_address)
            .field("confirm_timeout", &self.confirm_timeout)
            .field("default_backup_dir", &self.default_backup_dir)
            .finish_non_exhaustive()
    }
}

/// 本机主机名（设备默认名）。
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "pw-device".into())
}

impl AgentConfig {
    /// 生产配置：路径按环境变量和平台默认值，系统确认器，HTTP 服务端。
    pub fn from_env() -> Self {
        let mut cfg = Self::with_paths(Paths::from_env(), paths::channel_address());
        if let Some(v) = std::env::var_os(paths::ENV_SSH).filter(|v| !v.is_empty()) {
            let v = v.to_string_lossy().into_owned();
            if v.eq_ignore_ascii_case("off") || v == "0" {
                cfg.ssh.enabled = false;
            } else {
                cfg.ssh.address = Some(v);
            }
        }
        cfg
    }

    /// 指定数据目录和本机通道地址，读取配置目录下可选的 config.toml。
    pub fn with_paths(paths: Paths, channel_address: String) -> Self {
        let config = load_config(&paths);
        Self {
            desktop_path: config.desktop_path,
            mcp_http_exe: None,
            paths,
            channel_address,
            clock: Arc::new(SystemClock),
            confirmer: system_confirmer(),
            remote: Arc::new(HttpRemoteFactory),
            confirm_timeout: Duration::from_secs(pw_proto::local::CONFIRM_TIMEOUT_SECS),
            default_backup_dir: paths::default_backup_dir(),
            tick_interval: Duration::from_secs(60),
            sync_interval: Duration::from_secs(30),
            ssh: SshConfig {
                enabled: true,
                address: None,
                allow_rsa_sha1: config.ssh.allow_rsa_sha1,
            },
            device_name: host_name(),
            kdf: KdfParams::PRODUCTION,
            rng: RngSource::Os,
        }
    }

    /// 测试用：快速 KDF 参数 + 确定性随机数（只在测试和 `testing` 特性下存在）。
    #[cfg(any(test, feature = "testing"))]
    pub fn insecure_for_tests(mut self, seed: u64) -> Self {
        self.kdf = KdfParams::INSECURE_FAST_FOR_TESTS;
        self.rng = RngSource::Seeded(seed);
        self
    }
}
