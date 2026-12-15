//! 平台相关的底层调用（本 crate 唯一允许 `unsafe` 的地方）。
//!
//! - 额外密钥保护：Windows DPAPI（当前用户范围）；Linux 不加密，靠文件权限 0600。
//! - 只给当前用户读写的文件。
//! - 锁内存页：Windows `VirtualLock`，Linux `mlock`。
//! - 本机通道对端的进程号与程序路径，以及确认框里显示的父进程链和终端。

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(unix)]
#[allow(unsafe_code)]
pub mod unix;
#[cfg(unix)]
pub use self::unix::*;

/// 确认框里显示的发起方上下文（agent 自己查的，不信任对方自报）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerContext {
    /// 父进程链的程序名，由近到远（父、祖父……）。查不到或父进程已退出时提前截断。
    pub ancestry: Vec<String>,
    /// 发起方所在终端：Linux 是控制终端（如 `/dev/pts/3`）；Windows 没有这个概念，
    /// 按发起方和父进程里有没有终端或命令行程序判断。
    pub terminal: Option<String>,
}

/// 往上查几级父进程。
pub const ANCESTRY_DEPTH: usize = 4;

/// 常见的终端和命令行程序（小写、不带 `.exe`）。Windows 上靠它判断“是不是从终端发起的”。
#[cfg(any(windows, test))]
const TERMINAL_PROGRAMS: &[&str] = &[
    "windowsterminal",
    "openconsole",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "fish",
    "nu",
    "wsl",
    "mintty",
    "wezterm-gui",
    "alacritty",
    "kitty",
    "conemu",
    "conemu64",
    "conemuc",
    "conemuc64",
    "tabby",
    "hyper",
    "warp",
];

/// 程序名里第一个终端或命令行程序（发起方自己算在最前面）。
#[cfg(any(windows, test))]
pub fn terminal_program<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    names.into_iter().find(|n| {
        let lower = n.to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        TERMINAL_PROGRAMS.contains(&stem)
    })
}

/// 路径的文件名部分（两种分隔符都认）。
pub fn program_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_program_matches_known_shells() {
        assert_eq!(
            terminal_program(["pw.exe", "node.exe", "PowerShell.EXE", "explorer.exe"]),
            Some("PowerShell.EXE")
        );
        assert_eq!(terminal_program(["pw", "bash", "sshd"]), Some("bash"));
        assert_eq!(terminal_program(["pw.exe", "chrome.exe"]), None);
        assert_eq!(terminal_program(["cmdx.exe", "bashful"]), None);
        assert_eq!(program_name("C:\\x\\pw.exe"), "pw.exe");
        assert_eq!(program_name("/usr/bin/pw"), "pw");
        assert_eq!(program_name("pw"), "pw");
    }

    #[test]
    fn own_ancestry_is_visible() {
        // 测试进程至少有一个父进程（cargo、shell 或 IDE），名字不为空。
        let ctx = caller_context(std::process::id());
        assert!(!ctx.ancestry.is_empty());
        assert!(ctx.ancestry.iter().all(|n| !n.is_empty()));
        assert!(ctx.ancestry.len() <= ANCESTRY_DEPTH);
    }
}
