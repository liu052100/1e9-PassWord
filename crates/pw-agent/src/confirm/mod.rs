//! 高敏感读取的本机确认（文档 §4.3）。
//!
//! - Windows：Windows Hello（`UserConsentVerifier`）；Hello 不可用（没设置、被策略禁用、没有设备）时，
//!   退回 Windows 自带的凭据对话框，让用户输入**主密码**确认（agent 用主密码 + 额外密钥重新算一次钥匙来核对）。
//! - Linux：polkit（`uno.1e9.pw.confirm`，每次都要认证，策略文件见 `deploy/linux/uno.1e9.pw.policy`）；
//!   polkit 不可用（没装策略、没有 D-Bus）时退回 `zenity --password` 输入主密码。
//! - 60 秒没反应算超时（由 agent 统一计时，见 [`crate::agent`]），返回 `denied`。
//! - 说明里除了要做什么、哪个渠道、哪个程序，还写上发起方的父进程链和终端（agent 自己查的），
//!   让人看得出是不是 AI 代理或别的程序发起的。Windows Hello、凭据框、zenity 都直接显示；polkit 的认证框
//!   文案由系统策略决定，普通用户进程也不能传 details（polkitd 只认 root 或策略属主），所以先用 zenity
//!   显示完整说明，再弹 polkit 认证。
//!   程序名可以被恶意程序伪装，只能当线索，不能当证明。
//!
//! 确认器是 trait，测试里注入假的（`testing::FakeConfirmer`）。

use std::sync::Arc;

use async_trait::async_trait;
use pw_proto::local::Channel;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{focus_next_dialog, WindowsConfirmer};

#[cfg(unix)]
mod linux;
#[cfg(unix)]
pub use self::linux::LinuxConfirmer;

/// 一次确认请求（只有给人看的说明，不含任何值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    /// MCP HTTP 自报来源，仅作提示。
    pub source: Option<String>,
    /// 要做什么，如“读取「GitHub」的 密码”
    pub action: String,
    /// 渠道
    pub channel: Channel,
    /// 对方进程号（agent 自己取的）
    pub pid: Option<u32>,
    /// 对方程序路径（agent 自己取的）
    pub exe_path: Option<String>,
    /// 父进程链的程序名，由近到远（agent 自己查的）
    pub ancestry: Vec<String>,
    /// 发起方所在终端；`None` 表示不是从终端发起，或查不到
    pub terminal: Option<String>,
}

/// 各段文字的长度上限（字符数），避免超长路径或标题把真正的动作、发起链和终端提示挤出对话框。
const MAX_PATH_CHARS: usize = 120;
const MAX_ACTION_CHARS: usize = 120;
const MAX_NAME_CHARS: usize = 64;

impl ConfirmRequest {
    /// 给人看的完整说明。
    pub fn prompt(&self) -> String {
        format!(
            "1e9-PassWord：{} 通过 {} 请求{}。{}。{}。是否允许？",
            self.who(),
            self.source
                .as_deref()
                .unwrap_or_else(|| channel_name(self.channel)),
            truncate_end(&sanitize(&self.action), MAX_ACTION_CHARS),
            self.chain(),
            self.terminal_text()
        )
    }

    /// 发起的程序。
    pub fn who(&self) -> String {
        let exe = self
            .exe_path
            .as_deref()
            .map(|p| truncate_middle(&sanitize(p), MAX_PATH_CHARS));
        match (exe, self.pid) {
            (Some(p), Some(pid)) => format!("{p}（进程 {pid}）"),
            (Some(p), None) => p,
            (None, Some(pid)) => format!("进程 {pid}"),
            (None, None) => "未知程序".into(),
        }
    }

    /// 父进程链，如“发起链：pw.exe ← node.exe ← claude.exe”。
    pub fn chain(&self) -> String {
        let me = self
            .exe_path
            .as_deref()
            .map(|p| truncate_end(&sanitize(crate::sys::program_name(p)), MAX_NAME_CHARS))
            .unwrap_or_else(|| "?".into());
        if self.ancestry.is_empty() {
            return format!("发起链：{me} ← 查不到父进程（已退出或无权查看）");
        }
        let mut s = format!("发起链：{me}");
        for name in &self.ancestry {
            s.push_str(" ← ");
            s.push_str(&truncate_end(&sanitize(name), MAX_NAME_CHARS));
        }
        s
    }

    /// 是否来自终端。
    pub fn terminal_text(&self) -> String {
        match &self.terminal {
            Some(t) => format!("来自终端 {}", truncate_end(&sanitize(t), MAX_NAME_CHARS)),
            None => "不是从终端发起".into(),
        }
    }
}

/// 控制字符、Unicode 换行/分段符、零宽与改变文字方向的格式字符、非常规空白统一换成空格，并折叠长空白。
fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut spaces = 0usize;
    for c in s.chars() {
        if unsafe_char(c) || c == ' ' {
            spaces += 1;
            if spaces <= 2 {
                out.push(' ');
            }
        } else {
            spaces = 0;
            out.push(c);
        }
    }
    out
}

fn truncate_end(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn truncate_middle(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_owned();
    }
    let head = max / 3;
    let tail = max.saturating_sub(head + 1);
    let prefix: String = s.chars().take(head).collect();
    let suffix: String = s.chars().skip(total - tail).collect();
    format!("{prefix}…{suffix}")
}

/// 控制字符、行/段分隔符、隐式方向与零宽格式字符换成空格，防止伪造多行或颠倒说明。
fn unsafe_char(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
        )
}

/// 渠道的中文名。
pub fn channel_name(c: Channel) -> &'static str {
    match c {
        Channel::Cli => "命令行",
        Channel::Mcp => "AI（MCP）",
        Channel::Browser => "浏览器插件",
        Channel::Desktop => "桌面程序",
        Channel::Ssh => "SSH",
    }
}

/// 确认结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmDecision {
    /// 同意
    Approved,
    /// 拒绝（点了取消、主密码不对）
    Rejected,
    /// 确认手段都不可用
    Unavailable(String),
}

/// 退回到“输入主密码”时，用它核对主密码（会跑一次 Argon2，耗时约 1 秒，确认器要在阻塞线程里调）。
pub trait PasswordCheck: Send + Sync {
    /// 主密码对不对。
    fn check(&self, password: &str) -> bool;
}

/// 确认器。
#[async_trait]
pub trait Confirmer: Send + Sync {
    /// 弹确认。超时由调用方处理（调用方会在 60 秒后丢弃这个 future）。
    async fn confirm(&self, req: &ConfirmRequest, pw: Arc<dyn PasswordCheck>) -> ConfirmDecision;
}

/// 本平台的系统确认器。
pub fn system_confirmer() -> Arc<dyn Confirmer> {
    #[cfg(windows)]
    {
        Arc::new(WindowsConfirmer)
    }
    #[cfg(unix)]
    {
        Arc::new(LinuxConfirmer::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_mentions_caller_and_action() {
        let r = ConfirmRequest {
            source: None,
            action: "读取「GitHub」的 密码".into(),
            channel: Channel::Mcp,
            pid: Some(42),
            exe_path: Some("C:\\x\\pw.exe".into()),
            ancestry: vec!["node.exe".into(), "claude.exe".into()],
            terminal: Some("pwsh.exe（按父进程判断）".into()),
        };
        let p = r.prompt();
        assert!(p.contains("pw.exe"));
        assert!(p.contains("42"));
        assert!(p.contains("AI（MCP）"));
        assert!(p.contains("GitHub"));
        assert!(p.contains("发起链：pw.exe ← node.exe ← claude.exe"), "{p}");
        assert!(p.contains("来自终端 pwsh.exe"), "{p}");
        let mut quiet = r.clone();
        quiet.ancestry.clear();
        quiet.terminal = None;
        let q = quiet.prompt();
        assert!(
            q.contains("查不到父进程") && q.contains("不是从终端发起"),
            "{q}"
        );
        let mut bad = r;
        bad.action = "read\n\0\u{202e}test".into();
        bad.ancestry = vec!["evil\u{202e}exe.txt\n".into()];
        bad.terminal = Some("/dev/pts/1\r".into());
        assert!(!bad.prompt().contains(['\n', '\r', '\0', '\u{202e}']));

        // Unicode 行/段分隔符、隐式方向符与超长路径不能换行或把真正的动作/发起链挤出窗口
        let long_dir = "a".repeat(2000);
        let long = ConfirmRequest {
            source: None,
            action: format!("读取「{}」", "标".repeat(500)),
            channel: Channel::Cli,
            pid: Some(7),
            exe_path: Some(format!(
                "C:\\temp\\{long_dir}\u{2028}\u{2029}\u{200f}\\pw.exe"
            )),
            ancestry: vec![format!("parent_{}", "p".repeat(300))],
            terminal: Some(format!("/dev/pts/{}", "9".repeat(200))),
        };
        let lp = long.prompt();
        assert!(
            !lp.contains(['\u{2028}', '\u{2029}', '\u{200f}', '\u{061c}']),
            "{lp}"
        );
        assert!(
            lp.chars().count() <= 600,
            "说明过长会被系统对话框裁掉：{}",
            lp.chars().count()
        );
        assert!(lp.contains("pw.exe"), "截断路径仍须保留末尾程序名：{lp}");
        assert!(lp.contains("发起链：pw.exe ← parent_"), "{lp}");
        assert!(lp.contains("是否允许？"), "{lp}");
    }
}
