//! Windows：Windows Hello，不可用时退回凭据对话框输入主密码。
#![allow(unsafe_code)]

use std::sync::Arc;

use async_trait::async_trait;
use windows::core::{factory, HSTRING, PCWSTR, PWSTR};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::Security::Credentials::{
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUIWIN_GENERIC,
    CREDUI_INFOW, CRED_PACK_FLAGS,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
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
        tokio::task::spawn_blocking(move || match hello(&prompt) {
            Ok(Some(true)) => ConfirmDecision::Approved,
            Ok(Some(false)) => ConfirmDecision::Rejected,
            Ok(None) | Err(_) => password_dialog(&prompt, pw.as_ref(), active),
        })
        .await
        .unwrap_or_else(|_| ConfirmDecision::Unavailable("确认线程异常".into()))
    }
}

/// Windows Hello。`Ok(None)` = 不可用，要退回输入主密码。
fn hello(prompt: &str) -> windows::core::Result<Option<bool>> {
    let avail = UserConsentVerifier::CheckAvailabilityAsync()?.join()?;
    if avail != UserConsentVerifierAvailability::Available {
        return Ok(None);
    }
    let msg = HSTRING::from(prompt);
    // 桌面程序要用 interop 版本指定父窗口，否则对话框可能出不来；用当前前台窗口
    let result = (|| -> windows::core::Result<UserConsentVerificationResult> {
        let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        // SAFETY: 前台窗口句柄只用来定位对话框。
        let hwnd: HWND = unsafe { GetForegroundWindow() };
        let op: windows_future::IAsyncOperation<UserConsentVerificationResult> =
            unsafe { interop.RequestVerificationForWindowAsync(hwnd, &msg)? };
        op.join()
    })()
    .or_else(|_| UserConsentVerifier::RequestVerificationAsync(&msg)?.join())?;
    Ok(match result {
        UserConsentVerificationResult::Verified => Some(true),
        UserConsentVerificationResult::Canceled
        | UserConsentVerificationResult::RetriesExhausted => Some(false),
        // 设备忙 / 没设备 / 没设置 / 被策略禁用：退回输入主密码
        _ => None,
    })
}

/// 凭据对话框输入主密码。
fn password_dialog(
    prompt: &str,
    pw: &dyn PasswordCheck,
    active: std::sync::Weak<()>,
) -> ConfirmDecision {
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
