//! Windows：Windows Hello，不可用时退回凭据对话框输入主密码。
#![allow(unsafe_code)]

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use windows::core::{factory, HSTRING, PCWSTR, PWSTR};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::Security::Credentials::{
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUIWIN_GENERIC,
    CREDUI_INFOW, CRED_PACK_FLAGS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetForegroundWindow, IsWindowVisible, PostMessageW, SetForegroundWindow,
    WM_CLOSE,
};
use windows_future::{AsyncStatus, IAsyncOperation};
use zeroize::Zeroize;

use super::{ConfirmDecision, ConfirmRequest, Confirmer, PasswordCheck};

/// 输错主密码最多重试几次。
const MAX_PASSWORD_TRIES: u32 = 3;

/// Windows 确认器。
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsConfirmer;

#[async_trait]
impl Confirmer for WindowsConfirmer {
    async fn confirm(&self, req: &ConfirmRequest, pw: Arc<dyn PasswordCheck>) -> ConfirmDecision {
        let prompt = req.prompt();
        let alive = Arc::new(());
        let active = Arc::downgrade(&alive);
        tokio::task::spawn_blocking(move || match hello(&prompt, &active) {
            Ok(Some(true)) => ConfirmDecision::Approved,
            Ok(Some(false)) => ConfirmDecision::Rejected,
            Ok(None) | Err(_) => password_dialog(&prompt, pw.as_ref(), active),
        })
        .await
        .unwrap_or_else(|_| ConfirmDecision::Unavailable("确认线程异常".into()))
    }
}

/// Windows Hello 和输入主密码的凭据框都是这个窗口类。
const DIALOG_CLASS: &str = "Credential Dialog Xaml Host";

/// 在发起请求之前调用：等 `window` 发起的确认框弹出来，把键盘焦点交给它；等不到就算了。
///
/// 系统不让后台程序的窗口抢焦点，确认框出来了还得先点一下才能输 PIN；
/// 正在前台的程序可以把焦点让给别的窗口，所以由它来调用。
pub fn focus_next_dialog(window: isize) {
    let before = visible_windows(DIALOG_CLASS);
    std::thread::spawn(move || {
        for _ in 0..60 {
            // SAFETY: 句柄失效或本程序不在前台时系统会拒绝，不影响别的。
            unsafe {
                // 确认框等着的时候，发起它的窗口是禁用的
                let waiting = !IsWindowEnabled(HWND(window as *mut _)).as_bool();
                if let Some(w) = new_dialog(&before, &visible_windows(DIALOG_CLASS), waiting) {
                    let w = HWND(w as *mut _);
                    if GetForegroundWindow() == w {
                        return;
                    }
                    let _ = SetForegroundWindow(w);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
}

/// 屏幕上可能还留着别的请求的确认框，只认请求之后新出现的；同时多出几个分不清是谁的，
/// 就让用户自己点，免得把别的请求当成刚发起的给同意了。
///
/// 确认框拿到焦点之前查不到它属于哪个窗口，不能用归属关系来认。
fn new_dialog(before: &[isize], now: &[isize], waiting: bool) -> Option<isize> {
    let mut new = now.iter().filter(|w| !before.contains(w));
    match (new.next(), new.next()) {
        (Some(w), None) if waiting => Some(*w),
        _ => None,
    }
}

/// 看得见的 `class` 类顶层窗口。
fn visible_windows(class: &str) -> Vec<isize> {
    let class = HSTRING::from(class);
    let mut found = Vec::new();
    let mut last = None;
    // SAFETY: 类名以 0 结尾，调用期间有效；句柄失效时这些函数返回错误。
    unsafe {
        // 遍历中窗口被关掉会从头再来，限个次数免得停不下来
        for _ in 0..256 {
            let Ok(w) = FindWindowExW(None, last, &class, None) else {
                break;
            };
            if IsWindowVisible(w).as_bool() {
                found.push(w.0 as isize);
            }
            last = Some(w);
        }
    }
    found
}

/// Windows Hello。`Ok(None)` = 不可用，要退回输入主密码。
/// 没人等结果了（`active` 失效，例如超时）就关掉系统的确认框。
fn hello(prompt: &str, active: &Weak<()>) -> windows::core::Result<Option<bool>> {
    let avail = UserConsentVerifier::CheckAvailabilityAsync()?.join()?;
    if avail != UserConsentVerifierAvailability::Available {
        return Ok(None);
    }
    let msg = HSTRING::from(prompt);
    let before = visible_windows(DIALOG_CLASS);
    // 桌面程序要用 interop 版本指定父窗口，否则对话框可能出不来；用当前前台窗口
    let result = (|| -> windows::core::Result<UserConsentVerificationResult> {
        let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        // SAFETY: 前台窗口句柄只用来定位对话框。
        let hwnd: HWND = unsafe { GetForegroundWindow() };
        let op: IAsyncOperation<UserConsentVerificationResult> =
            unsafe { interop.RequestVerificationForWindowAsync(hwnd, &msg)? };
        wait(&op, active, &before)
    })()
    .or_else(|_| {
        let op = UserConsentVerifier::RequestVerificationAsync(&msg)?;
        wait(&op, active, &before)
    })?;
    Ok(match result {
        UserConsentVerificationResult::Verified => Some(true),
        UserConsentVerificationResult::Canceled
        | UserConsentVerificationResult::RetriesExhausted => Some(false),
        // 设备忙 / 没设备 / 没设置 / 被策略禁用：退回输入主密码
        _ => None,
    })
}

/// 等系统给结果；中途没人等了就取消，按用户取消算。
///
/// 不取消的话，后面请求的确认框弹不出来；取消了系统也不关已经弹出的框，要自己关，
/// 否则发起它的窗口一直点不动。`before` 是发起请求之前就有的确认框。
fn wait(
    op: &IAsyncOperation<UserConsentVerificationResult>,
    active: &Weak<()>,
    before: &[isize],
) -> windows::core::Result<UserConsentVerificationResult> {
    let mut dialog = None;
    while op.Status()? == AsyncStatus::Started {
        let now = visible_windows(DIALOG_CLASS);
        dialog = dialog.or_else(|| new_dialog(before, &now, true));
        if active.upgrade().is_none() {
            let _ = op.Cancel();
            if let Some(w) = dialog.filter(|w| now.contains(w)) {
                let w = HWND(w as *mut _);
                // SAFETY: 只是投递关闭消息，窗口已经不在时返回错误。
                let _ = unsafe { PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            return Ok(UserConsentVerificationResult::Canceled);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    op.join()
}

/// 凭据对话框输入主密码。
fn password_dialog(prompt: &str, pw: &dyn PasswordCheck, active: Weak<()>) -> ConfirmDecision {
    for attempt in 0..MAX_PASSWORD_TRIES {
        if active.upgrade().is_none() {
            return ConfirmDecision::Rejected;
        }
        let extra = if attempt == 0 {
            "\n\nWindows Hello 不可用，请输入主密码确认（用户名一栏随便填）。"
        } else {
            "\n\n主密码不对，请重试。"
        };
        let mut password = match prompt_password(&format!("{prompt}{extra}")) {
            Ok(Some(p)) => p,
            Ok(None) => return ConfirmDecision::Rejected,
            Err(e) => return ConfirmDecision::Unavailable(format!("无法弹出确认框：{e}")),
        };
        let ok = pw.check(&password);
        password.zeroize();
        if ok {
            return ConfirmDecision::Approved;
        }
    }
    ConfirmDecision::Rejected
}

/// 弹 Windows 凭据对话框，返回输入的密码；用户取消返回 `None`。
fn prompt_password(message: &str) -> windows::core::Result<Option<String>> {
    let caption = HSTRING::from("1e9-PassWord 确认");
    let text = HSTRING::from(message);
    // SAFETY: 所有指针在调用期间有效；输出缓冲用 CoTaskMemFree 释放前先擦除。
    unsafe {
        let info = CREDUI_INFOW {
            cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
            hwndParent: GetForegroundWindow(),
            pszMessageText: PCWSTR(text.as_ptr()),
            pszCaptionText: PCWSTR(caption.as_ptr()),
            hbmBanner: HBITMAP::default(),
        };
        let mut package = 0u32;
        let mut out: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut out_len = 0u32;
        let rc = CredUIPromptForWindowsCredentialsW(
            Some(&info),
            0,
            &mut package,
            None,
            0,
            &mut out,
            &mut out_len,
            None,
            CREDUIWIN_GENERIC,
        );
        if rc == ERROR_CANCELLED.0 {
            return Ok(None);
        }
        if rc != 0 {
            return Err(windows::core::Error::from_hresult(
                windows::core::HRESULT::from_win32(rc),
            ));
        }
        let mut user = zeroize::Zeroizing::new(vec![0u16; 514]);
        let mut user_len = user.len() as u32;
        let mut domain = zeroize::Zeroizing::new(vec![0u16; 514]);
        let mut domain_len = domain.len() as u32;
        let mut pass = zeroize::Zeroizing::new(vec![0u16; 1024]);
        let mut pass_len = pass.len() as u32;
        let r = CredUnPackAuthenticationBufferW(
            CRED_PACK_FLAGS(0),
            out,
            out_len,
            Some(PWSTR(user.as_mut_ptr())),
            &mut user_len,
            Some(PWSTR(domain.as_mut_ptr())),
            Some(&mut domain_len),
            Some(PWSTR(pass.as_mut_ptr())),
            &mut pass_len,
        );
        if !out.is_null() {
            std::slice::from_raw_parts_mut(out.cast::<u8>(), out_len as usize).zeroize();
        }
        CoTaskMemFree(Some(out));
        r?;
        let n = pass.iter().position(|&c| c == 0).unwrap_or(pass.len());
        let s = String::from_utf16_lossy(&pass[..n]);
        pass.zeroize();
        Ok(Some(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_STYLE, WS_EX_NOACTIVATE, WS_POPUP, WS_VISIBLE,
    };

    #[test]
    fn new_dialog_ignores_older_and_ambiguous_ones() {
        assert_eq!(new_dialog(&[], &[1], true), Some(1));
        assert_eq!(new_dialog(&[7, 8], &[8, 1, 7], true), Some(1));
        // 只有以前留下的
        assert_eq!(new_dialog(&[7], &[7], true), None);
        // 同时多出两个
        assert_eq!(new_dialog(&[7], &[7, 1, 2], true), None);
        // 发起请求的窗口没在等确认，新出现的是别人的
        assert_eq!(new_dialog(&[], &[1], false), None);
        assert_eq!(new_dialog(&[7], &[], true), None);
    }

    /// 大小为 0，屏幕上看不到。
    fn window(style: WINDOW_STYLE) -> HWND {
        // SAFETY: 用系统自带的 STATIC 类建窗口，测试结束时销毁。
        unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                None,
                WS_POPUP | style,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        }
    }

    #[test]
    fn visible_windows_finds_every_shown_window_of_the_class() {
        let (first, second) = (window(WS_VISIBLE), window(WS_VISIBLE));
        let hidden = window(WINDOW_STYLE(0));
        let got = visible_windows("STATIC");
        for w in [first, second, hidden] {
            // SAFETY: 都是上面建的窗口。
            unsafe { DestroyWindow(w).unwrap() };
        }
        assert!(got.contains(&(first.0 as isize)));
        assert!(got.contains(&(second.0 as isize)));
        assert!(!got.contains(&(hidden.0 as isize)));
    }
}
