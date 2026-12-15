//! 监听地址与配置。

use std::path::PathBuf;

/// Windows 默认管道名（和 Windows 自带 OpenSSH 客户端约定的一致，`ssh` 不用任何配置就能找到）。
pub const DEFAULT_WINDOWS_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Linux 默认 socket：`$XDG_RUNTIME_DIR` 下的相对路径。
pub const LINUX_SOCKET_RELATIVE: &str = "1e9pw/ssh.sock";

/// 监听在哪里。两种变体在所有平台上都能构造（方便配置文件跨平台），
/// 但只有本平台支持的那种能 [`bind`](crate::SshAgent::bind)，另一种返回 [`crate::Error::Unsupported`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenAddr {
    /// Windows 命名管道，完整名字（`\\.\pipe\xxx`）。
    NamedPipe(String),
    /// Unix socket 路径。父目录须归当前用户所有、非符号链接且其他用户不可写。
    /// 目录不存在时自动创建（0700），socket 本身 0600。
    UnixSocket(PathBuf),
}

impl std::fmt::Display for ListenAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NamedPipe(name) => f.write_str(name),
            Self::UnixSocket(path) => write!(f, "{}", path.display()),
        }
    }
}

impl ListenAddr {
    /// 本平台默认地址：Windows `\\.\pipe\openssh-ssh-agent`；Linux `$XDG_RUNTIME_DIR/1e9pw/ssh.sock`
    /// （没设 `XDG_RUNTIME_DIR` 时返回 [`crate::Error::NoRuntimeDir`]）。
    pub fn platform_default() -> Result<Self, crate::Error> {
        #[cfg(windows)]
        {
            Ok(Self::NamedPipe(DEFAULT_WINDOWS_PIPE.to_owned()))
        }
        #[cfg(not(windows))]
        {
            let dir = std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|v| !v.is_empty())
                .ok_or(crate::Error::NoRuntimeDir)?;
            Ok(Self::UnixSocket(
                PathBuf::from(dir).join(LINUX_SOCKET_RELATIVE),
            ))
        }
    }

    /// 给 `SSH_AUTH_SOCK` 用的值（管道名或 socket 路径）。
    pub fn auth_sock_value(&self) -> String {
        self.to_string()
    }
}

/// SSH 代理配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshAgentConfig {
    /// 监听地址。
    pub listen: ListenAddr,
    /// 同时服务的最大连接数，超过的新连接等着。默认 64。
    pub max_connections: usize,
    /// 兼容没有请求 SHA-2 的旧 RSA 客户端。默认拒绝 SHA-1。
    pub allow_rsa_sha1: bool,
}

impl SshAgentConfig {
    /// 默认连接上限。
    pub const DEFAULT_MAX_CONNECTIONS: usize = 64;

    /// 指定地址，其余默认。
    pub fn new(listen: ListenAddr) -> Self {
        Self {
            listen,
            max_connections: Self::DEFAULT_MAX_CONNECTIONS,
            allow_rsa_sha1: false,
        }
    }

    /// 本平台默认配置，见 [`ListenAddr::platform_default`]。
    pub fn platform_default() -> Result<Self, crate::Error> {
        Ok(Self::new(ListenAddr::platform_default()?))
    }
}
