//! Linux：polkit（zbus 调 `CheckAuthorization`），不可用时退回 `zenity --password` 输入主密码。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use zbus::zvariant::Value;

use super::{ConfirmDecision, ConfirmRequest, Confirmer, PasswordCheck};

/// polkit 动作编号（`deploy/linux/uno.1e9.pw.policy`）。
pub const POLKIT_ACTION: &str = "uno.1e9.pw.confirm";

/// 输错主密码最多重试几次。
const MAX_PASSWORD_TRIES: u32 = 3;

/// Linux 确认器。
#[derive(Debug, Clone)]
pub struct LinuxConfirmer {
    /// polkit 动作编号
    pub action_id: String,
}

impl Default for LinuxConfirmer {
    fn default() -> Self {
        Self {
            action_id: POLKIT_ACTION.into(),
        }
    }
}

#[async_trait]
impl Confirmer for LinuxConfirmer {
    async fn confirm(&self, req: &ConfirmRequest, pw: Arc<dyn PasswordCheck>) -> ConfirmDecision {
        match polkit_check(&self.action_id, req).await {
            Ok(true) => ConfirmDecision::Approved,
            Ok(false) => ConfirmDecision::Rejected,
            Err(_) => {
                tracing::info!("polkit 不可用，改用输入主密码确认");
                zenity_password(&req.prompt(), pw).await
            }
        }
    }
}

/// 以本进程为主体问 polkit；允许弹认证对话框。
async fn polkit_check(action_id: &str, req: &ConfirmRequest) -> zbus::Result<bool> {
    let prompt = req.prompt();
    let prompt = prompt.as_str();
    let conn = zbus::Connection::system().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await?;
    let pid = std::process::id();
    let start = crate::sys::process_start_time(pid)
        .ok_or_else(|| zbus::Error::Failure("无法获取进程启动时间".into()))?;
    let mut subject_details: HashMap<&str, Value<'_>> = HashMap::new();
    subject_details.insert("pid", Value::U32(pid));
    subject_details.insert("uid", Value::I32(crate::sys::current_uid() as i32));
    subject_details.insert("start-time", Value::U64(start));
    let subject = ("unix-process", subject_details);
    // polkitd 只接受 root 或策略里写明的属主传 details（防止普通程序伪造认证框文案），
    // 本 agent 以普通用户运行，传了会被拒绝；发起方信息（含父进程链和终端）由下面的 zenity 先完整显示。
    let details: HashMap<&str, &str> = HashMap::new();
    // 无须交互即放行的缓存或策略不能用于逐次确认。
    let pre: (bool, bool, HashMap<String, String>) = proxy
        .call(
            "CheckAuthorization",
            &(&subject, action_id, &details, 0u32, ""),
        )
        .await?;
    if pre.0 {
        return Err(zbus::Error::Failure("需要逐次确认".into()));
    }
    if !pre.1 {
        return Ok(false);
    }
    // 普通用户不能覆盖 polkit 的系统文案，先显示请求详情，确认后仍须认证。
    if !show_details(&mut tokio::process::Command::new("/usr/bin/zenity"), prompt).await? {
        return Ok(false);
    }
    // flags 1 = AllowUserInteraction
    let reply: (bool, bool, HashMap<String, String>) = proxy
        .call(
            "CheckAuthorization",
            &(subject, action_id, details, 1u32, ""),
        )
        .await?;
    if !reply.0 && reply.1 && !reply.2.contains_key("polkit.dismissed") {
        return Err(zbus::Error::Failure("没有可用的认证代理".into()));
    }
    Ok(reply.0 && !reply.2.contains_key("polkit.temporary_authorization_id"))
}

async fn show_details(command: &mut tokio::process::Command, prompt: &str) -> zbus::Result<bool> {
    command
        .args(["--question", "--no-markup", "--text", prompt])
        .kill_on_drop(true)
        .status()
        .await
        .map(|status| status.success())
        .map_err(|_| zbus::Error::Failure("无法显示确认详情".into()))
}

async fn zenity_password(prompt: &str, pw: Arc<dyn PasswordCheck>) -> ConfirmDecision {
    for attempt in 0..MAX_PASSWORD_TRIES {
        let title = if attempt == 0 {
            format!("{prompt} 请输入主密码确认")
        } else {
            format!("{prompt} 主密码不对，请重试")
        };
        // 由 Agent::confirm 统一计时。部分 Zenity 版本超时和用户取消都返回 1。
        let out = tokio::process::Command::new("/usr/bin/zenity")
            .kill_on_drop(true)
            .args(["--password", "--title", &title])
            .stderr(std::process::Stdio::null())
            .output()
            .await;
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                return ConfirmDecision::Unavailable(format!("polkit 和 zenity 都不可用：{e}"))
            }
        };
        if !out.status.success() {
            return ConfirmDecision::Rejected;
        }
        let stdout = zeroize::Zeroizing::new(out.stdout);
        let pw = pw.clone();
        let ok = tokio::task::spawn_blocking(move || {
            std::str::from_utf8(&stdout).is_ok_and(|s| pw.check(s.trim_end_matches(['\n', '\r'])))
        })
        .await
        .unwrap_or(false);
        if ok {
            return ConfirmDecision::Approved;
        }
    }
    ConfirmDecision::Rejected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_polkit_prompt_without_request_details() {
        let mut missing = tokio::process::Command::new("/dev/null/missing");
        assert!(show_details(&mut missing, "test").await.is_err());
        let mut cancelled = tokio::process::Command::new("/usr/bin/false");
        assert!(!show_details(&mut cancelled, "test").await.unwrap());
    }
}
