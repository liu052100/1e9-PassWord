//! 剪贴板辅助：复制明文，30 秒后清除（只在剪贴板内容还是我们放的那份时才清）。
//!
//! - Windows：同时放上 `ExcludeClipboardContentFromMonitorProcessing`、
//!   `CanIncludeInClipboardHistory = 0`、`CanUploadToCloudClipboard = 0`，
//!   不进 Win+V 剪贴板历史、不同步到云剪贴板、剪贴板监视程序不处理。
//! - Linux：Wayland 用 `wl-copy`，X11 用 `xclip`（没有时用 `xsel`）。
//!
//! 命令行和桌面程序共用：
//!
//! ```no_run
//! # fn main() -> std::io::Result<()> {
//! let h = pw_agent::clipboard::copy("fake-value")?;
//! std::thread::sleep(pw_agent::clipboard::CLEAR_AFTER);
//! pw_agent::clipboard::clear_if_unchanged(&h)?;
//! # Ok(()) }
//! ```

use std::io;
use std::time::Duration;

/// 复制后多久清除。
pub const CLEAR_AFTER: Duration = Duration::from_secs(30);

/// 复制的凭据，用来判断剪贴板是否还是我们放的那份。
#[derive(Clone, PartialEq, Eq)]
pub struct CopyHandle {
    #[cfg(windows)]
    sequence: u32,
    #[cfg(not(windows))]
    digest: [u8; 32],
}

impl std::fmt::Debug for CopyHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CopyHandle(***)")
    }
}

/// 复制文本到剪贴板。
pub fn copy(text: &str) -> io::Result<CopyHandle> {
    imp::copy(text)
}

/// 剪贴板还是我们放的那份时清空，返回是否清了。
pub fn clear_if_unchanged(h: &CopyHandle) -> io::Result<bool> {
    imp::clear_if_unchanged(h)
}

/// 复制，阻塞等 `after`，再清除（命令行 `pw get --copy` 用）。
pub fn copy_then_clear(text: &str, after: Duration) -> io::Result<bool> {
    let h = copy(text)?;
    std::thread::sleep(after);
    clear_if_unchanged(&h)
}

/// 异步版：复制后在后台 `after` 秒后清除（桌面程序 / agent 用）。
pub fn copy_and_schedule_clear(text: &str, after: Duration) -> io::Result<CopyHandle> {
    let h = copy(text)?;
    let h2 = h.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        if let Err(e) = clear_if_unchanged(&h2) {
            tracing::warn!("清除剪贴板失败：{e}");
        }
    });
    Ok(h)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::CopyHandle;
    use std::io;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    struct Open(HWND);
    impl Open {
        fn new() -> io::Result<Self> {
            // SAFETY: 消息窗口仅在本线程使用，避免 EmptyClipboard 留下空 owner。
            let hwnd = unsafe {
                CreateWindowExW(
                    Default::default(),
                    windows::core::w!("STATIC"),
                    PCWSTR::null(),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            }
            .map_err(io::Error::other)?;
            // 别的程序可能正开着剪贴板，重试几次
            for _ in 0..20 {
                // SAFETY: 窗口一直存活到剪贴板关闭。
                if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
                    return Ok(Open(hwnd));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            // SAFETY: 打开失败，本线程释放刚创建的窗口。
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            Err(io::Error::other("剪贴板被别的程序占用"))
        }
    }
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: 只在成功打开后关闭。
            unsafe {
                let _ = CloseClipboard();
                let _ = DestroyWindow(self.0);
            }
        }
    }

    /// 把字节放进一块可移动全局内存，交给剪贴板。
    fn set_bytes(format: u32, bytes: &[u8]) -> io::Result<()> {
        if format == 0 {
            return Err(io::Error::other("注册剪贴板格式失败"));
        }
        // SAFETY: 分配 bytes.len() 字节并完整写入；SetClipboardData 成功后内存归系统所有，
        // 失败时由我们释放。
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(io::Error::other)?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return Err(io::Error::other("GlobalLock 失败"));
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(h);
            if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
                let _ = GlobalFree(Some(HGLOBAL(h.0)));
                return Err(io::Error::other(e));
            }
        }
        Ok(())
    }

    fn register(name: &str) -> u32 {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: w 以 0 结尾。
        unsafe { RegisterClipboardFormatW(PCWSTR(w.as_ptr())) }
    }

    pub(super) fn publish(
        utf16: &[u8],
        mut set: impl FnMut(u32, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
            "CanUploadToCloudClipboard",
        ] {
            let id = register(name);
            if id == 0 {
                return Err(io::Error::last_os_error());
            }
            set(id, &0u32.to_le_bytes())?;
        }
        set(CF_UNICODETEXT.0 as u32, utf16)
    }

    pub fn copy(text: &str) -> io::Result<CopyHandle> {
        let mut utf16 = zeroize::Zeroizing::new(Vec::with_capacity(text.len() * 2 + 2));
        for u in text.encode_utf16().chain(Some(0)) {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let _open = Open::new()?;
        // SAFETY: 剪贴板已打开。历史和云同步保护都成功后才发布文本。
        unsafe { EmptyClipboard() }.map_err(io::Error::other)?;
        publish(&utf16, set_bytes)?;
        // SAFETY: 在剪贴板关闭前记录序号，避免记录别人的副本。
        let sequence = unsafe { GetClipboardSequenceNumber() };
        Ok(CopyHandle { sequence })
    }

    pub fn clear_if_unchanged(h: &CopyHandle) -> io::Result<bool> {
        let _open = Open::new()?;
        // SAFETY: 已持有剪贴板。
        if h.sequence == 0 || unsafe { GetClipboardSequenceNumber() } != h.sequence {
            return Ok(false);
        }
        // SAFETY: 剪贴板已打开。
        unsafe { EmptyClipboard() }.map_err(io::Error::other)?;
        Ok(true)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::CopyHandle;
    use std::io::{self, Read, Write};
    use std::process::{Command, Stdio};

    fn digest(s: &[u8]) -> [u8; 32] {
        // 只在本进程内存里比较“还是不是同一份”，不落盘、不外传
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut out = [0u8; 32];
        for (i, chunk) in out.chunks_mut(8).enumerate() {
            let mut h = DefaultHasher::new();
            (i as u64).hash(&mut h);
            s.hash(&mut h);
            chunk.copy_from_slice(&h.finish().to_le_bytes());
        }
        out
    }

    fn wayland() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    }

    fn run_with_input(cmd: &str, args: &[&str], input: &[u8]) -> io::Result<()> {
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("无法写入剪贴板程序"))?
            .write_all(input)?;
        let st = child.wait()?;
        if st.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("{cmd} 失败")))
        }
    }

    fn read_clipboard() -> io::Result<Vec<u8>> {
        let (cmd, args): (&str, &[&str]) = if wayland() {
            ("wl-paste", &["-n"])
        } else if which("xclip") {
            ("xclip", &["-selection", "clipboard", "-o"])
        } else {
            ("xsel", &["--clipboard", "--output"])
        };
        let mut child = Command::new(cmd)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut out = Vec::new();
        if let Some(mut so) = child.stdout.take() {
            so.read_to_end(&mut out)?;
        }
        child.wait()?;
        Ok(out)
    }

    fn which(cmd: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
    }

    pub fn copy(text: &str) -> io::Result<CopyHandle> {
        if wayland() {
            run_with_input("wl-copy", &[], text.as_bytes())?;
        } else if which("xclip") {
            run_with_input("xclip", &["-selection", "clipboard", "-i"], text.as_bytes())?;
        } else {
            run_with_input("xsel", &["--clipboard", "--input"], text.as_bytes())?;
        }
        Ok(CopyHandle {
            digest: digest(text.as_bytes()),
        })
    }

    pub fn clear_if_unchanged(h: &CopyHandle) -> io::Result<bool> {
        let now = zeroize::Zeroizing::new(read_clipboard()?);
        let same = digest(&now) == h.digest;

        if !same {
            return Ok(false);
        }
        if wayland() {
            run_with_input("wl-copy", &["--clear"], b"")?;
        } else if which("xclip") {
            run_with_input("xclip", &["-selection", "clipboard", "-i"], b"")?;
        } else {
            run_with_input("xsel", &["--clipboard", "--clear"], b"")?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 会动真实剪贴板，默认不跑：`cargo test -p pw-agent clipboard -- --ignored`
    #[test]
    #[ignore]
    fn real_clipboard_copy_and_clear() {
        let h = copy("fake-clipboard-value").unwrap();
        assert!(clear_if_unchanged(&h).unwrap());
        // 已经变了（被清空），第二次不再清
        assert!(!clear_if_unchanged(&h).unwrap());
    }

    #[test]
    #[cfg(windows)]
    fn clipboard_flags_are_required_before_text() {
        let mut formats = Vec::new();
        let result = super::imp::publish(b"fake", |format, bytes| {
            assert!(bytes == [0; 4]);
            formats.push(format);
            if formats.len() == 3 {
                return Err(std::io::Error::other("test"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(formats.len(), 3);
        assert!(formats.iter().all(|&f| f != 0 && f != 13));
    }

    #[test]
    fn handle_debug_is_redacted() {
        let h = CopyHandle {
            #[cfg(windows)]
            sequence: 123456,
            #[cfg(not(windows))]
            digest: [55; 32],
        };
        assert_eq!(format!("{h:?}"), "CopyHandle(***)");
    }
    #[test]
    fn clear_after_is_30s() {
        assert_eq!(CLEAR_AFTER, Duration::from_secs(30));
    }
}
