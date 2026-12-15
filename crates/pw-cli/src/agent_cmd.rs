//! `pw agent [--detach]`，以及和 pw-agent 的衔接点（`run_agent`、剪贴板）。

use crate::cli::AgentAction;
use crate::error::{CliError, Result};
use std::process::{Command, Stdio};
use std::time::Duration;

/// 日志级别的环境变量（`tracing` 过滤语法，默认 `info`）。
pub const ENV_LOG: &str = "PW_LOG";

/// 后台运行时日志文件名（放在数据目录下）。
pub const LOG_FILE: &str = "agent.log";

/// 日志文件超过这个大小，后台启动时先清空重写。
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// 自启管理不连接 agent，避免卸载时重新启动。
pub(crate) fn autostart(action: AgentAction) -> Result<()> {
    match action {
        AgentAction::InstallAutostart => pw_agent::autostart::install_autostart(),
        AgentAction::UninstallAutostart => pw_agent::autostart::uninstall_autostart(),
    }
    .map_err(|e| CliError::Other(e.to_string()))
}

/// 前台运行 agent（`pw agent`），直到 Ctrl+C / SIGTERM。日志写到标准错误。
pub fn run_foreground() -> Result<()> {
    init_logging();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut config = pw_agent::AgentConfig::from_env();
    // 命令行这边认 PW_AGENT_SOCK（Linux），agent 本身只认 PW_PIPE_NAME；两边保持一致
    config.channel_address = crate::client::channel_address();
    rt.block_on(pw_agent::run_agent(config))
        .map_err(|e| CliError::Other(format!("pw agent 出错：{e}")))?;
    tracing::info!("pw agent 已退出");
    Ok(())
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_env(ENV_LOG)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(false)
        .try_init();
}

/// 剪贴板清除时间（秒）。
pub const CLIPBOARD_CLEAR_SECS: u64 = pw_agent::clipboard::CLEAR_AFTER.as_secs();

/// 复制到剪贴板（Windows 上不进剪贴板历史、不同步云剪贴板），返回清除用的凭据。
pub fn copy_secret(value: &str) -> Result<pw_agent::clipboard::CopyHandle> {
    pw_agent::clipboard::copy(value).map_err(|e| CliError::Other(format!("复制到剪贴板失败：{e}")))
}

/// 等 [`CLIPBOARD_CLEAR_SECS`] 秒（Ctrl+C 提前结束）后清除剪贴板；
/// 剪贴板已被别的内容覆盖时不动。
pub async fn wait_and_clear(h: pw_agent::clipboard::CopyHandle) -> Result<()> {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(CLIPBOARD_CLEAR_SECS)) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tokio::task::spawn_blocking(move || pw_agent::clipboard::clear_if_unchanged(&h))
        .await
        .map_err(|e| CliError::Other(e.to_string()))?
        .map_err(|e| CliError::Other(format!("清除剪贴板失败：{e}")))?;
    Ok(())
}

/// 后台运行时的日志文件：数据目录已存在时才写（目录由 agent 以私有权限创建，这里不抢先建）。
fn detached_log() -> Stdio {
    let dir = pw_agent::paths::Paths::from_env().home;
    if !dir.is_dir() {
        return Stdio::null();
    }
    let path = dir.join(LOG_FILE);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        let _ = std::fs::remove_file(&path);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(&path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null())
}

#[cfg(windows)]
fn prevent_inheritance(handle: std::os::windows::io::RawHandle) {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return;
    }
    // 特殊设备可能不支持修改继承标志，仍需继续启动代理。
    // SAFETY: 仅请求系统清除句柄标志，不解引用或关闭句柄。
    let _ = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
}

/// 在后台启动 `pw agent`，立即返回。
pub async fn spawn_detached() -> std::io::Result<()> {
    if pw_agent::store::newer_vault(&pw_agent::paths::Paths::from_env().vault_db()) {
        return Err(std::io::Error::other(pw_agent::store::NEWER_VAULT));
    }
    let exe = std::env::current_exe()?;
    #[cfg(unix)]
    if systemctl("cat").await.unwrap_or(false) && systemctl("start").await? {
        return Ok(());
    }
    let mut cmd = Command::new(exe);
    cmd.arg("agent")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(detached_log());
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        // 重定向标准流不会阻止 CreateProcess 额外继承原始管道句柄。
        prevent_inheritance(std::io::stdin().as_raw_handle());
        prevent_inheritance(std::io::stdout().as_raw_handle());
        prevent_inheritance(std::io::stderr().as_raw_handle());
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: pre_exec 里只调用 async-signal-safe 的 setsid
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd.spawn()?;
    Ok(())
}

/// systemd 用户单元名（由 pw-agent 的开机自启安装）。
#[cfg(unix)]
pub const SYSTEMD_UNIT: &str = "1e9pw-agent.service";

#[cfg(windows)]
#[test]
fn detached_agent_does_not_inherit_pipe() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, SetHandleInformation, HANDLE_FLAG_INHERIT,
    };
    let (_read, write) = std::io::pipe().unwrap();
    let handle = write.as_raw_handle();
    let mut flags = 0;
    // 首个句柄不支持设置标志，也要继续处理后面的管道，不能让启动器收到错误。
    let clear: fn(std::os::windows::io::RawHandle) = prevent_inheritance;
    clear(std::ptr::without_provenance_mut(0x7fff_fffc));
    // SAFETY: write 在测试期间一直持有这个句柄。
    unsafe {
        assert_ne!(
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT),
            0
        );
        clear(handle);
        assert_ne!(GetHandleInformation(handle, &mut flags), 0);
    }
    assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
}

#[cfg(unix)]
const SYSTEMCTL: &str = "/usr/bin/systemctl";

#[cfg(unix)]
async fn systemctl(action: &str) -> std::io::Result<bool> {
    tokio::process::Command::new(SYSTEMCTL)
        .args(["--user", action, SYSTEMD_UNIT])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map(|s| s.success())
}

#[cfg(all(unix, test))]
#[test]
fn detached_probe_uses_absolute_program() {
    assert!(std::path::Path::new(SYSTEMCTL).is_absolute());
}
