//! 用系统默认浏览器打开项目仓库页面。地址固定，不接受调用方传入。

use crate::REPO_URL;

/// 打开 [`REPO_URL`]。
pub fn open_repo() -> Result<(), String> {
    open_url(REPO_URL)
}

#[cfg(windows)]
fn open_url(url: &str) -> Result<(), String> {
    use windows_sys::{
        core::w,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
    // SAFETY: 参数都是以 NUL 结尾的 UTF-16，调用期间 wide 一直有效。
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("open"),
            wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err("无法打开浏览器".into());
    }
    Ok(())
}

#[cfg(unix)]
fn open_url(url: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "无法打开浏览器（没有找到 xdg-open）".to_string())?;
    // xdg-open 很快退出；在后台回收，避免留下僵尸进程。
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn open_url(_url: &str) -> Result<(), String> {
    Err("当前平台不支持打开浏览器".into())
}
