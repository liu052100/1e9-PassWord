use super::{require_public_key, Progress, Verified};

#[test]
fn pkexec_cancelled_or_failed() {
    assert!(check_pkexec(Some(0)).is_ok());
    for code in [126, 127] {
        assert_eq!(
            check_pkexec(Some(code)).unwrap_err(),
            "已取消或没有获得系统授权"
        );
    }
    assert!(check_pkexec(Some(100)).is_err());
    assert!(check_pkexec(None).is_err());
    assert!(restart_warning(true).is_none());
    assert!(restart_warning(false).unwrap().contains("重启失败"));
}

/// 安装成功时可能附带后台代理重启警告。
pub fn install(
    package: Verified,
    mut progress: impl FnMut(Progress),
) -> Result<Option<&'static str>, String> {
    require_public_key()?;
    progress(package.progress);
    launch(package)
}

#[cfg(windows)]
fn launch(package: Verified) -> Result<Option<&'static str>, String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::{
        core::w,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOW},
    };

    // tauri-bundler 2.11.1 installer.nsi 的 .onInit / .onInstSuccess：
    // /P 被动、/UPDATE 更新、/R 重开主程序。按 tauri-plugin-updater 2.14.1
    // updater_parameters 的顺序传空 /ARGS，避免转交 pw 的命令行参数。
    let path: Vec<u16> = package
        .path()
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: 参数为以 NUL 结尾的 UTF-16，调用完成之前 path 一直有效。
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("open"),
            path.as_ptr(),
            w!("/P /UPDATE /R /ARGS"),
            null(),
            SW_SHOW,
        )
    };
    if result as isize <= 32 {
        return Err(format!(
            "启动更新安装器失败（系统代码 {}）",
            result as isize
        ));
    }
    // ShellExecuteW 异步启动，退出时不能删除安装器。
    let _ = package.dir.keep();
    Ok(None)
}

#[cfg(any(target_os = "linux", test))]
fn check_pkexec(code: Option<i32>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(126 | 127) => Err("已取消或没有获得系统授权".into()),
        _ => Err("安装更新失败，请检查系统软件包状态".into()),
    }
}

#[cfg(any(target_os = "linux", test))]
fn restart_warning(restarted: bool) -> Option<&'static str> {
    (!restarted).then_some("已安装更新，但后台代理重启失败，请手动重启 1e9pw-agent")
}

#[cfg(target_os = "linux")]
fn launch(package: Verified) -> Result<Option<&'static str>, String> {
    use std::process::{Command, Stdio};
    let path = package
        .path()
        .canonicalize()
        .map_err(|_| "找不到已验证的安装包")?;
    let status = Command::new("/usr/bin/pkexec")
        .args(["/usr/bin/apt-get", "install", "-y"])
        .arg(path)
        .stdout(Stdio::null())
        .status()
        .map_err(|_| "无法启动 pkexec，请检查系统安装组件")?;
    check_pkexec(status.code())?;
    let restarted = Command::new("/usr/bin/systemctl")
        .args(["--user", "restart", "1e9pw-agent"])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    Ok(restart_warning(restarted))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn launch(_: Verified) -> Result<Option<&'static str>, String> {
    Err("当前平台不支持自动更新".into())
}
