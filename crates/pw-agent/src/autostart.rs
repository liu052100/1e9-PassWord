//! 开机自启（只提供函数，由命令行 / 桌面程序在用户同意后调用）。
//!
//! - Windows：当前用户的 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下写一个值
//!   `1e9pw-agent = "<pw.exe>" agent --detach`。
//! - Linux：systemd 用户单元 `~/.config/systemd/user/1e9pw-agent.service`，然后
//!   `systemctl --user daemon-reload` + `enable --now`。

use std::path::{Path, PathBuf};

use crate::error::{AgentError, AgentResult};

/// Windows Run 键下的值名 / Linux 单元名（不含 `.service`）。
pub const AUTOSTART_NAME: &str = "1e9pw-agent";

/// Windows Run 键路径（HKCU 下）。
pub const WINDOWS_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Windows Run 键里的命令行。
pub fn windows_run_command(exe: &Path) -> String {
    format!("\"{}\" agent --detach", exe.display())
}

/// systemd 用户单元内容。
pub fn systemd_unit(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=1e9-PassWord agent\n\
         After=graphical-session.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart=\"{}\" agent\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        exe.display()
    )
}

/// systemd 用户单元文件路径（`$XDG_CONFIG_HOME/systemd/user/1e9pw-agent.service`）。
pub fn systemd_unit_path(config_home: &Path) -> PathBuf {
    config_home
        .join("systemd")
        .join("user")
        .join(format!("{AUTOSTART_NAME}.service"))
}

fn current_exe() -> AgentResult<PathBuf> {
    std::env::current_exe().map_err(|e| AgentError::io("取程序路径", e))
}

/// 装开机自启（用当前程序路径）。
pub fn install_autostart() -> AgentResult<()> {
    let exe = current_exe()?;
    imp::install(&exe)
}

/// 卸开机自启。
pub fn uninstall_autostart() -> AgentResult<()> {
    imp::uninstall()
}

/// 是否已装。
pub fn autostart_installed() -> AgentResult<bool> {
    imp::installed()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::*;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn open_run() -> AgentResult<HKEY> {
        let mut key = HKEY::default();
        let path = wide(WINDOWS_RUN_KEY);
        // SAFETY: 路径以 0 结尾；key 由 RegCloseKey 关闭。
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };
        if rc.is_err() {
            return Err(AgentError::internal(format!("打开 Run 键失败：{rc:?}")));
        }
        Ok(key)
    }

    pub fn install(exe: &Path) -> AgentResult<()> {
        let key = open_run()?;
        let name = wide(AUTOSTART_NAME);
        let value = wide(&windows_run_command(exe));
        let bytes: Vec<u8> = value.iter().flat_map(|c| c.to_le_bytes()).collect();
        // SAFETY: 数据缓冲有效；key 用完关闭。
        let rc = unsafe {
            let rc = RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&bytes));
            let _ = RegCloseKey(key);
            rc
        };
        if rc.is_err() {
            return Err(AgentError::internal(format!("写 Run 键失败：{rc:?}")));
        }
        Ok(())
    }

    pub fn uninstall() -> AgentResult<()> {
        let key = open_run()?;
        let name = wide(AUTOSTART_NAME);
        // SAFETY: 同上。
        let rc = unsafe {
            let rc = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            let _ = RegCloseKey(key);
            rc
        };
        if rc.is_err() && rc != ERROR_FILE_NOT_FOUND {
            return Err(AgentError::internal(format!("删 Run 键失败：{rc:?}")));
        }
        Ok(())
    }

    pub fn installed() -> AgentResult<bool> {
        let key = open_run()?;
        let name = wide(AUTOSTART_NAME);
        // SAFETY: 只查询是否存在。
        let rc = unsafe {
            let rc = RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, None, None, None);
            let _ = RegCloseKey(key);
            rc
        };
        Ok(rc.is_ok())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    fn config_home() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::paths::home_dir().join(".config"))
    }

    fn systemctl(args: &[&str]) -> AgentResult<()> {
        let st = std::process::Command::new("systemctl")
            .arg("--user")
            .args(args)
            .status()
            .map_err(|e| AgentError::io("运行 systemctl", e))?;
        if !st.success() {
            return Err(AgentError::internal(format!(
                "systemctl --user {} 失败",
                args.join(" ")
            )));
        }
        Ok(())
    }

    pub fn install(exe: &Path) -> AgentResult<()> {
        let path = systemd_unit_path(&config_home());
        write_unit(&path, exe)?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", &format!("{AUTOSTART_NAME}.service")])
    }

    pub fn uninstall() -> AgentResult<()> {
        let path = systemd_unit_path(&config_home());
        let _ = systemctl(&["disable", "--now", &format!("{AUTOSTART_NAME}.service")]);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AgentError::io("删 systemd 单元", e)),
        }
        let _ = systemctl(&["daemon-reload"]);
        Ok(())
    }

    pub fn installed() -> AgentResult<bool> {
        Ok(systemd_unit_path(&config_home()).exists())
    }
}

/// 写 systemd 单元文件（不调 systemctl，测试可直接用）。
pub fn write_unit(path: &Path, exe: &Path) -> AgentResult<()> {
    if let Some(dir) = path.parent() {
        crate::sys::make_dirs(dir).map_err(|e| AgentError::io("建 systemd 目录", e))?;
    }
    crate::sys::write_private_file(path, systemd_unit(exe).as_bytes())
        .map_err(|e| AgentError::io("写 systemd 单元", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_and_unit_text() {
        let exe = Path::new("/opt/pw/bin/pw");
        assert_eq!(
            windows_run_command(exe),
            "\"/opt/pw/bin/pw\" agent --detach"
        );
        let unit = systemd_unit(exe);
        assert!(unit.contains("ExecStart=\"/opt/pw/bin/pw\" agent"));
        assert!(unit.contains("WantedBy=default.target"));
        let dir = tempfile::tempdir().unwrap();
        let p = systemd_unit_path(dir.path());
        assert!(p.ends_with("systemd/user/1e9pw-agent.service"));
        write_unit(&p, exe).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), unit);
    }
}
