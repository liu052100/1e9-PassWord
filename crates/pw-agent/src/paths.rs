//! 本机路径：数据目录、额外密钥文件、数据库、本机通道地址、默认备份目录、模板文件。
//!
//! | 东西 | Windows | Linux |
//! |---|---|---|
//! | 数据目录 | `%APPDATA%\1e9pw` | `~/.local/share/1e9pw` |
//! | 额外密钥 | `<数据目录>\secret-key.bin`（DPAPI 加密） | `<数据目录>/secret-key`（0600） |
//! | 本地库 / 访问日志 | `<数据目录>\vault.db` / `access-log.db` | 同左 |
//! | 模板文件 | `<数据目录>\templates.toml` | `~/.config/1e9pw/templates.toml` |
//! | 启动配置 | `<数据目录>\config.toml` | `~/.config/1e9pw/config.toml` |
//! | 本机通道 | `\\.\pipe\1e9pw-agent` | `$XDG_RUNTIME_DIR/1e9pw/agent.sock` |
//! | 默认备份目录 | `%USERPROFILE%\Documents\1e9-PassWord 备份` | `~/Documents/1e9-PassWord-backups` |
//!
//! 环境变量 `PW_HOME` 覆盖数据目录（模板文件也放进去），`PW_PIPE_NAME` 覆盖本机通道地址
//! （Windows 是管道名，Linux 是 socket 路径），都是给测试用的。

use std::path::PathBuf;

/// 覆盖数据目录的环境变量。
pub const ENV_HOME: &str = "PW_HOME";
/// 覆盖本机通道地址的环境变量。
pub const ENV_PIPE: &str = "PW_PIPE_NAME";
/// 覆盖 SSH 代理地址的环境变量（`off` = 不启动 SSH 代理）。
pub const ENV_SSH: &str = "PW_SSH_AGENT";

/// 本机数据目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// 数据目录
    pub home: PathBuf,
    /// 启动配置和模板文件所在目录
    pub config_dir: PathBuf,
}

impl Paths {
    /// 所有文件都放在 `home` 下（测试用，或 `PW_HOME`）。
    pub fn in_dir(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            config_dir: home.clone(),
            home,
        }
    }

    /// 按环境变量和平台默认值决定。
    pub fn from_env() -> Self {
        if let Some(h) = std::env::var_os(ENV_HOME).filter(|v| !v.is_empty()) {
            return Self::in_dir(PathBuf::from(h));
        }
        #[cfg(windows)]
        {
            let appdata = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
            Self::in_dir(appdata.join("1e9pw"))
        }
        #[cfg(not(windows))]
        {
            let data = std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".local").join("share"));
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".config"));
            Self {
                home: data.join("1e9pw"),
                config_dir: config.join("1e9pw"),
            }
        }
    }

    /// 额外密钥文件。
    pub fn secret_key_file(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.home.join("secret-key.bin")
        }
        #[cfg(not(windows))]
        {
            self.home.join("secret-key")
        }
    }

    /// 本地库。
    pub fn vault_db(&self) -> PathBuf {
        self.home.join("vault.db")
    }

    /// 访问日志库。
    pub fn access_log_db(&self) -> PathBuf {
        self.home.join("access-log.db")
    }

    /// 用户模板文件。
    pub fn templates_file(&self) -> PathBuf {
        self.config_dir.join("templates.toml")
    }
}

/// 当前用户的主目录。
pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    let v = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let v = std::env::var_os("HOME");
    v.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// 默认备份目录（文档 §13.3）。
pub fn default_backup_dir() -> PathBuf {
    #[cfg(windows)]
    {
        home_dir().join("Documents").join("1e9-PassWord 备份")
    }
    #[cfg(not(windows))]
    {
        home_dir().join("Documents").join("1e9-PassWord-backups")
    }
}

/// 本机通道地址：Windows 管道名 / Linux socket 路径。`PW_PIPE_NAME` 可覆盖。
pub fn channel_address() -> String {
    if let Some(v) = std::env::var_os(ENV_PIPE).filter(|v| !v.is_empty()) {
        return v.to_string_lossy().into_owned();
    }
    default_channel_address()
}

/// 平台默认的本机通道地址。
pub fn default_channel_address() -> String {
    #[cfg(windows)]
    {
        pw_proto::local::WINDOWS_PIPE_NAME.to_string()
    }
    #[cfg(not(windows))]
    {
        runtime_dir()
            .join(pw_proto::local::LINUX_SOCKET_RELATIVE)
            .to_string_lossy()
            .into_owned()
    }
}

/// Linux `$XDG_RUNTIME_DIR`（没有时退回 `/tmp/1e9pw-<uid>`）。
#[cfg(not(windows))]
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // 没有 XDG_RUNTIME_DIR 时用 /tmp 下按用户名区分的目录（建目录时设 0700）
            let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
            PathBuf::from(format!("/tmp/1e9pw-{user}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_dir_layout() {
        let p = Paths::in_dir("/x/y");
        assert!(p.vault_db().ends_with("vault.db"));
        assert!(p.access_log_db().ends_with("access-log.db"));
        assert!(p.templates_file().starts_with("/x/y"));
        #[cfg(windows)]
        assert!(p.secret_key_file().ends_with("secret-key.bin"));
        #[cfg(not(windows))]
        assert!(p.secret_key_file().ends_with("secret-key"));
    }

    #[test]
    fn default_backup_dir_name() {
        let d = default_backup_dir();
        let name = d.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("1e9-PassWord"));
    }
}
