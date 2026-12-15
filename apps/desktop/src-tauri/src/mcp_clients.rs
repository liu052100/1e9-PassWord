//! 检测和写入常见 AI 客户端的本地 MCP（stdio）配置，以及定位 `pw` 命令行程序。
//!
//! 本模块不经过 `pw agent`，不碰密码库，不处理任何密钥。
//! 所有路径、外部命令执行和时钟均可注入，测试全程使用临时目录和假运行器，绝不读写用户真实配置。

use process_wrap::std::{CommandWrap, KillOnDrop};
use pw_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

/// `pw --version` 执行超时（秒）。
pub const PW_VERSION_TIMEOUT: Duration = Duration::from_secs(3);

/// `claude mcp ...` 执行超时（秒）。
pub const CLAUDE_CMD_TIMEOUT: Duration = Duration::from_secs(15);

/// 外部命令输出捕获上限（字节），防止异常子进程输出过大占满内存。
const MAX_CAPTURE_BYTES: usize = 256 * 1024;

/// Claude Code 已存在非 stdio `pw` 配置时的固定提示文案。
const CLAUDE_OTHER_CONFIG_NOTE: &str = "已有名为 pw 的其他配置，请在 Claude Code 里手动处理";

/// 并发检测到目标文件被外部修改或抢先创建时的固定提示文案。
const CONCURRENT_MODIFIED_ERR: &str = "配置文件刚被其他程序改过，请重试";

/// 进程内串行化所有安装写入操作，避免同进程并发写坏配置或抢备份名。
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

/// `pw_cli_info` 命令返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PwCliInfo {
    /// `pw` 可执行文件绝对路径（优先桌面程序同目录，其次 PATH）。
    pub path: Option<String>,
    /// 运行 `<path> --version` 解析出的版本号。
    pub version: Option<String>,
    /// 直接写 `pw` 能否在 PATH 中找到。
    pub on_path: bool,
}

/// 支持检测和写入的 AI 客户端标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientId {
    ClaudeCode,
    Codex,
    Cursor,
    Vscode,
    Windsurf,
}

impl ClientId {
    /// 按约定顺序列出全部支持的客户端。
    pub const ALL: [ClientId; 5] = [
        ClientId::ClaudeCode,
        ClientId::Codex,
        ClientId::Cursor,
        ClientId::Vscode,
        ClientId::Windsurf,
    ];

    /// 客户端展示名称。
    pub fn display_name(self) -> &'static str {
        match self {
            ClientId::ClaudeCode => "Claude Code",
            ClientId::Codex => "Codex",
            ClientId::Cursor => "Cursor",
            ClientId::Vscode => "VS Code",
            ClientId::Windsurf => "Windsurf",
        }
    }

    /// 解析前端传入的客户端标识，不认识时返回中文错误。
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "claude_code" => Ok(ClientId::ClaudeCode),
            "codex" => Ok(ClientId::Codex),
            "cursor" => Ok(ClientId::Cursor),
            "vscode" => Ok(ClientId::Vscode),
            "windsurf" => Ok(ClientId::Windsurf),
            other => Err(format!("不支持的 AI 客户端：{other}")),
        }
    }
}

/// 客户端里名为 `pw` 的 MCP 配置状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientState {
    NotConfigured,
    Stdio,
    Http,
    Other,
    Unreadable,
}

/// `mcp_clients` 命令返回列表的单项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClientInfo {
    pub id: ClientId,
    pub name: String,
    pub config_path: String,
    pub installed: bool,
    pub state: ClientState,
    pub writable: bool,
    pub note: Option<String>,
}

/// 写入配置的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    Cli,
    File,
}

/// `mcp_client_install` 命令返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClientInstallResult {
    pub config_path: String,
    pub backup_path: Option<String>,
    pub method: InstallMethod,
}

/// 目标平台（允许测试在单机上覆盖 Windows 与 Linux 的路径规则）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

impl Platform {
    /// 返回当前编译目标平台。
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Platform::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Platform::Macos
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Platform::Linux
        }
    }
}

/// 可注入的路径与环境变量上下文。
#[derive(Debug, Clone)]
pub struct ClientEnv {
    pub platform: Platform,
    pub home_dir: Option<PathBuf>,
    pub appdata_dir: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub path_dirs: Vec<PathBuf>,
    pub exe_dir: Option<PathBuf>,
}

/// `pw` 可执行文件路径的 UTF-8 可用性状态。
#[derive(Debug, Clone, PartialEq, Eq)]
enum PwPathStatus {
    Ready(String),
    Missing,
    InvalidUtf8,
}

impl ClientEnv {
    /// 从当前进程环境读取路径上下文。
    pub fn from_system() -> Self {
        let platform = Platform::current();
        let non_empty_path = |key: &str| -> Option<PathBuf> {
            std::env::var_os(key).and_then(|v| {
                let s = v.to_string_lossy();
                if s.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(v))
                }
            })
        };

        let home_dir = match platform {
            Platform::Windows => non_empty_path("USERPROFILE")
                .or_else(|| {
                    let drive = std::env::var_os("HOMEDRIVE")?;
                    let path = std::env::var_os("HOMEPATH")?;
                    let mut combined = drive;
                    combined.push(path);
                    if combined.to_string_lossy().trim().is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(combined))
                    }
                })
                .or_else(|| non_empty_path("HOME")),
            Platform::Linux | Platform::Macos => non_empty_path("HOME"),
        };

        let path_dirs = std::env::var_os("PATH")
            .map(|v| {
                std::env::split_paths(&v)
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));

        Self {
            platform,
            home_dir,
            appdata_dir: non_empty_path("APPDATA"),
            xdg_config_home: non_empty_path("XDG_CONFIG_HOME"),
            codex_home: non_empty_path("CODEX_HOME"),
            path_dirs,
            exe_dir,
        }
    }

    fn pw_bin_name(&self) -> &'static str {
        match self.platform {
            Platform::Windows => "pw.exe",
            Platform::Linux | Platform::Macos => "pw",
        }
    }

    fn find_pw_in_exe_dir(&self) -> Option<PathBuf> {
        let dir = self.exe_dir.as_ref()?;
        let candidate = dir.join(self.pw_bin_name());
        is_executable_file(&candidate).then(|| ensure_absolute(candidate))
    }

    fn find_pw_in_path(&self) -> Option<PathBuf> {
        let name = self.pw_bin_name();
        for dir in &self.path_dirs {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(ensure_absolute(candidate));
            }
        }
        None
    }

    fn resolve_pw_path(&self) -> Option<PathBuf> {
        self.find_pw_in_exe_dir().or_else(|| self.find_pw_in_path())
    }

    fn pw_path_status(&self) -> PwPathStatus {
        match self.resolve_pw_path() {
            None => PwPathStatus::Missing,
            Some(path) => match path_to_utf8(&path) {
                Ok(utf8) => PwPathStatus::Ready(utf8),
                Err(_) => PwPathStatus::InvalidUtf8,
            },
        }
    }

    fn find_tool_in_path(&self, name: &str) -> Option<PathBuf> {
        for dir in &self.path_dirs {
            match self.platform {
                Platform::Windows => {
                    for ext in [".exe", ".cmd", ".bat"] {
                        let candidate = dir.join(format!("{name}{ext}"));
                        if is_executable_file(&candidate) {
                            return Some(candidate);
                        }
                    }
                }
                Platform::Linux | Platform::Macos => {
                    let candidate = dir.join(name);
                    if is_executable_file(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    fn config_path(&self, id: ClientId) -> Option<PathBuf> {
        match id {
            ClientId::ClaudeCode => self.home_dir.as_ref().map(|h| h.join(".claude.json")),
            ClientId::Codex => {
                let base = self
                    .codex_home
                    .clone()
                    .or_else(|| self.home_dir.as_ref().map(|h| h.join(".codex")))?;
                Some(base.join("config.toml"))
            }
            ClientId::Cursor => self
                .home_dir
                .as_ref()
                .map(|h| h.join(".cursor").join("mcp.json")),
            ClientId::Vscode => match self.platform {
                Platform::Windows => self
                    .appdata_dir
                    .as_ref()
                    .map(|a| a.join("Code").join("User").join("mcp.json")),
                Platform::Linux => {
                    let cfg_base = self
                        .xdg_config_home
                        .clone()
                        .or_else(|| self.home_dir.as_ref().map(|h| h.join(".config")))?;
                    Some(cfg_base.join("Code").join("User").join("mcp.json"))
                }
                Platform::Macos => self.home_dir.as_ref().map(|h| {
                    h.join("Library")
                        .join("Application Support")
                        .join("Code")
                        .join("User")
                        .join("mcp.json")
                }),
            },
            ClientId::Windsurf => self
                .home_dir
                .as_ref()
                .map(|h| h.join(".codeium").join("windsurf").join("mcp_config.json")),
        }
    }
}

/// 外部命令执行输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub status_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// 外部命令执行错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    NotFound,
    TimedOut,
    Io(String),
}

/// 外部命令执行器抽象（生产跑系统进程，测试注入假实现）。
pub trait CommandRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CommandOutput, RunError>;
}

/// 真实系统外部命令执行器（带独立进程组 / Job Object 与整体超时上限）。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CommandOutput, RunError> {
        let mut raw = Command::new(program);
        raw.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut wrapped = CommandWrap::from(raw);
        wrapped.wrap(KillOnDrop);
        #[cfg(unix)]
        wrapped.wrap(process_wrap::std::ProcessGroup::leader());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            wrapped.wrap(process_wrap::std::CreationFlags(CREATE_NO_WINDOW));
            wrapped.wrap(process_wrap::std::JobObject);
        }

        let mut child = wrapped.spawn().map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                RunError::NotFound
            } else {
                RunError::Io(err.to_string())
            }
        })?;

        let stdout_pipe = child.stdout().take();
        let stderr_pipe = child.stderr().take();
        let (out_tx, out_rx) = mpsc::channel();
        let (err_tx, err_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = out_tx.send(read_pipe_capped(stdout_pipe));
        });
        std::thread::spawn(move || {
            let _ = err_tx.send(read_pipe_capped(stderr_pipe));
        });

        // 进程退出与读取完输出管道共用同一截止时间；超时后杀整个进程组/Job 并放弃等待读线程
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        terminate_wrapped_child(child);
                        return Err(RunError::TimedOut);
                    }
                    let remain = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(remain.min(Duration::from_millis(20)));
                }
                Err(err) => {
                    terminate_wrapped_child(child);
                    return Err(RunError::Io(err.to_string()));
                }
            }
        };

        let Some(stdout) = recv_before_deadline(&out_rx, deadline) else {
            terminate_wrapped_child(child);
            return Err(RunError::TimedOut);
        };
        let Some(stderr) = recv_before_deadline(&err_rx, deadline) else {
            terminate_wrapped_child(child);
            return Err(RunError::TimedOut);
        };

        Ok(CommandOutput {
            success: status.success(),
            status_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

fn terminate_wrapped_child(mut child: Box<dyn process_wrap::std::ChildWrapper>) {
    let _ = child.start_kill();
    let kill_deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < kill_deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(child);
}

fn recv_before_deadline(rx: &mpsc::Receiver<Vec<u8>>, deadline: Instant) -> Option<Vec<u8>> {
    let remain = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(remain) {
        Ok(bytes) => Some(bytes),
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(Vec::new()),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
    }
}

/// 持续读完管道避免子进程写满缓冲区卡住，但只保留前 `MAX_CAPTURE_BYTES` 字节。
fn read_pipe_capped<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let Some(mut reader) = pipe else {
        return Vec::new();
    };
    let mut captured = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk) {
        if n == 0 {
            break;
        }
        if captured.len() < MAX_CAPTURE_BYTES {
            let take = (MAX_CAPTURE_BYTES - captured.len()).min(n);
            captured.extend_from_slice(&chunk[..take]);
        }
    }
    captured
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// 查询本机 `pw` 命令行信息（使用真实系统环境）。
pub fn get_pw_cli_info() -> PwCliInfo {
    let env = ClientEnv::from_system();
    let runner = SystemCommandRunner;
    get_pw_cli_info_with(&env, &runner)
}

/// 查询 `pw` 命令行信息（可注入环境与运行器）。
pub fn get_pw_cli_info_with(env: &ClientEnv, runner: &dyn CommandRunner) -> PwCliInfo {
    let sibling = env.find_pw_in_exe_dir();
    let in_path = env.find_pw_in_path();
    let on_path = in_path.is_some();
    let chosen = sibling.or(in_path);

    let version = chosen.as_deref().and_then(|pw_path| {
        let output = runner
            .run(pw_path, &["--version"], PW_VERSION_TIMEOUT)
            .ok()?;
        if !output.success {
            return None;
        }
        parse_pw_version(&output.stdout)
    });

    PwCliInfo {
        path: chosen.and_then(|p| p.to_str().map(str::to_owned)),
        version,
        on_path,
    }
}

/// 只识别 `pw <版本>`（允许前后空白），认不出返回 `None`。
fn parse_pw_version(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    let mut parts = trimmed.split_whitespace();
    let name = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() || name != "pw" {
        return None;
    }
    let looks_like_ver = version.starts_with(|c: char| c.is_ascii_digit())
        || version
            .strip_prefix('v')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    if !looks_like_ver {
        return None;
    }
    Some(version.to_string())
}

/// 探测到的 `stdio` 命令与参数明细。
#[derive(Debug, Clone, PartialEq, Eq)]
struct StdioSpec {
    command: String,
    args: Vec<String>,
}

/// 内部探测结果：保留 `stdio` 完整命令参数及用户级作用域标记。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeDetail {
    state: ClientState,
    stdio: Option<StdioSpec>,
    user_scoped: bool,
    note: Option<String>,
}

/// 检测全部受支持 AI 客户端的 `pw` MCP 配置状态（使用真实系统环境）。
pub fn detect_mcp_clients() -> Vec<McpClientInfo> {
    let env = ClientEnv::from_system();
    let runner = SystemCommandRunner;
    detect_mcp_clients_with(&env, &runner)
}

/// 检测全部受支持 AI 客户端的 `pw` MCP 配置状态（可注入环境与运行器）。
pub fn detect_mcp_clients_with(env: &ClientEnv, runner: &dyn CommandRunner) -> Vec<McpClientInfo> {
    let pw_status = env.pw_path_status();
    ClientId::ALL
        .into_iter()
        .map(|id| detect_single_client(id, env, runner, &pw_status))
        .collect()
}

fn detect_single_client(
    id: ClientId,
    env: &ClientEnv,
    runner: &dyn CommandRunner,
    pw_status: &PwPathStatus,
) -> McpClientInfo {
    match id {
        ClientId::ClaudeCode => detect_claude_code(env, runner, pw_status),
        ClientId::Codex => detect_codex(env, pw_status),
        ClientId::Cursor => detect_json_client(id, "mcpServers", "cursor", env, pw_status),
        ClientId::Vscode => detect_json_client(id, "servers", "code", env, pw_status),
        ClientId::Windsurf => detect_json_client(id, "mcpServers", "windsurf", env, pw_status),
    }
}

fn apply_pw_writability(
    writable: bool,
    note: Option<String>,
    pw_status: &PwPathStatus,
) -> (bool, Option<String>) {
    match pw_status {
        PwPathStatus::Ready(_) => (writable, note),
        PwPathStatus::Missing => {
            let pw_reason = "未找到 pw 命令行程序，无法自动写入";
            let merged = match note {
                Some(existing) => Some(format!("{existing}；{pw_reason}")),
                None => Some(pw_reason.to_string()),
            };
            (false, merged)
        }
        PwPathStatus::InvalidUtf8 => {
            let pw_reason = "pw 命令行路径包含无效的 UTF-8 字符，无法写入配置";
            let merged = match note {
                Some(existing) => Some(format!("{existing}；{pw_reason}")),
                None => Some(pw_reason.to_string()),
            };
            (false, merged)
        }
    }
}

fn probe_claude_code(env: &ClientEnv, runner: &dyn CommandRunner) -> (ProbeDetail, bool, bool) {
    let config_path_buf = env.config_path(ClientId::ClaudeCode);
    let claude_bin = env.find_tool_in_path("claude");
    let claude_dir_exists = env
        .home_dir
        .as_ref()
        .is_some_and(|h| h.join(".claude").is_dir());
    let file_exists = config_path_buf.as_deref().is_some_and(Path::is_file);
    let installed = claude_bin.is_some() || file_exists || claude_dir_exists;

    if let Some(bin) = &claude_bin {
        let probe = match runner.run(bin, &["mcp", "get", "pw"], CLAUDE_CMD_TIMEOUT) {
            Ok(out) if out.success => match parse_claude_mcp_get_output(&out.stdout) {
                Some(parsed) if parsed.user_scoped => parsed,
                // 非用户级或无法确认作用域：回退到只读 ~/.claude.json 的 mcpServers.pw
                _ => inspect_claude_json_readonly(config_path_buf.as_deref()),
            },
            Ok(out) => {
                if is_claude_not_found_output(&out.stdout, &out.stderr) {
                    ProbeDetail {
                        state: ClientState::NotConfigured,
                        stdio: None,
                        user_scoped: true,
                        note: None,
                    }
                } else {
                    let detail = first_non_empty_line(&out.stderr)
                        .or_else(|| first_non_empty_line(&out.stdout))
                        .unwrap_or("命令返回非零退出码");
                    ProbeDetail {
                        state: ClientState::Unreadable,
                        stdio: None,
                        user_scoped: false,
                        note: Some(format!("执行 claude mcp get pw 失败：{detail}")),
                    }
                }
            }
            Err(RunError::TimedOut) => ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some("执行 claude mcp get pw 超时，无法确认当前配置".to_string()),
            },
            Err(RunError::NotFound) => ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some("未找到 claude 命令，无法确认当前配置".to_string()),
            },
            Err(RunError::Io(msg)) => ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some(format!("执行 claude mcp get pw 失败：{msg}")),
            },
        };
        return (probe, installed, true);
    }

    let probe = inspect_claude_json_readonly(config_path_buf.as_deref());
    (probe, installed, false)
}

fn inspect_claude_json_readonly(path: Option<&Path>) -> ProbeDetail {
    match path {
        Some(p) => {
            let mut detail = inspect_json_file(p, "mcpServers");
            detail.user_scoped = detail.state != ClientState::Unreadable;
            detail
        }
        None => ProbeDetail {
            state: ClientState::NotConfigured,
            stdio: None,
            user_scoped: false,
            note: None,
        },
    }
}

fn detect_claude_code(
    env: &ClientEnv,
    runner: &dyn CommandRunner,
    pw_status: &PwPathStatus,
) -> McpClientInfo {
    let config_path = env
        .config_path(ClientId::ClaudeCode)
        .map(path_to_string)
        .unwrap_or_default();
    let (probe, installed, has_claude_cli) = probe_claude_code(env, runner);

    let (base_writable, base_note) = if !has_claude_cli {
        let note = match probe.note {
            Some(reason) => Some(format!("未找到 claude 命令，无法自动写入；{reason}")),
            None => Some("未找到 claude 命令，无法自动写入，请手动执行配置命令".to_string()),
        };
        (false, note)
    } else {
        match probe.state {
            ClientState::NotConfigured | ClientState::Stdio => (true, probe.note),
            ClientState::Http | ClientState::Other => {
                (false, Some(CLAUDE_OTHER_CONFIG_NOTE.to_string()))
            }
            ClientState::Unreadable => (
                false,
                probe
                    .note
                    .or_else(|| Some("Claude Code 配置无法读取，请手动处理".to_string())),
            ),
        }
    };

    let (writable, note) = apply_pw_writability(base_writable, base_note, pw_status);

    McpClientInfo {
        id: ClientId::ClaudeCode,
        name: ClientId::ClaudeCode.display_name().to_string(),
        config_path,
        installed,
        state: probe.state,
        writable,
        note,
    }
}

fn detect_codex(env: &ClientEnv, pw_status: &PwPathStatus) -> McpClientInfo {
    let Some(path) = env.config_path(ClientId::Codex) else {
        let (writable, note) = apply_pw_writability(
            false,
            Some("无法确定 Codex 配置文件路径".to_string()),
            pw_status,
        );
        return McpClientInfo {
            id: ClientId::Codex,
            name: ClientId::Codex.display_name().to_string(),
            config_path: String::new(),
            installed: env.find_tool_in_path("codex").is_some(),
            state: ClientState::NotConfigured,
            writable,
            note,
        };
    };

    let installed = env.find_tool_in_path("codex").is_some()
        || path.is_file()
        || path.parent().is_some_and(Path::is_dir);
    let probe = inspect_codex_toml(&path);
    let base_writable = probe.state != ClientState::Unreadable;
    let (writable, note) = apply_pw_writability(base_writable, probe.note, pw_status);

    McpClientInfo {
        id: ClientId::Codex,
        name: ClientId::Codex.display_name().to_string(),
        config_path: path_to_string(path),
        installed,
        state: probe.state,
        writable,
        note,
    }
}

fn detect_json_client(
    id: ClientId,
    container_key: &str,
    cmd_name: &str,
    env: &ClientEnv,
    pw_status: &PwPathStatus,
) -> McpClientInfo {
    let Some(path) = env.config_path(id) else {
        let (writable, note) = apply_pw_writability(
            false,
            Some(format!("无法确定 {} 配置文件路径", id.display_name())),
            pw_status,
        );
        return McpClientInfo {
            id,
            name: id.display_name().to_string(),
            config_path: String::new(),
            installed: env.find_tool_in_path(cmd_name).is_some(),
            state: ClientState::NotConfigured,
            writable,
            note,
        };
    };

    let parent_exists = path.parent().is_some_and(Path::is_dir);
    let grandparent_exists = id == ClientId::Vscode
        && path
            .parent()
            .and_then(Path::parent)
            .is_some_and(Path::is_dir);
    let installed = env.find_tool_in_path(cmd_name).is_some()
        || path.is_file()
        || parent_exists
        || grandparent_exists;

    let probe = inspect_json_file(&path, container_key);
    let base_writable = probe.state != ClientState::Unreadable;
    let (writable, note) = apply_pw_writability(base_writable, probe.note, pw_status);

    McpClientInfo {
        id,
        name: id.display_name().to_string(),
        config_path: path_to_string(path),
        installed,
        state: probe.state,
        writable,
        note,
    }
}

/// 严格校验 JSON 对象无重复键（递归检查所有对象；与 `arbitrary_precision` 兼容）。
struct NoDupKeys;

impl<'de> Deserialize<'de> for NoDupKeys {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = NoDupKeys;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("valid JSON value without duplicate object keys")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(NoDupKeys)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<NoDupKeys>()?.is_some() {}
                Ok(NoDupKeys)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut seen = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key) {
                        return Err(serde::de::Error::custom(DUP_KEY_MARKER));
                    }
                    let _ = map.next_value::<NoDupKeys>()?;
                }
                Ok(NoDupKeys)
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

const DUP_KEY_MARKER: &str = "__pw_duplicate_json_key__";

fn parse_strict_json(content: &str) -> Result<serde_json::Value, String> {
    if let Err(err) = serde_json::from_str::<NoDupKeys>(content) {
        if err.to_string().contains(DUP_KEY_MARKER) {
            return Err("配置文件包含重复键，拒绝自动修改，请先手动清理".to_string());
        }
        return Err(if looks_like_commented_json(content) {
            "配置文件包含注释或非标准 JSON，无法自动修改，请手动复制配置".to_string()
        } else {
            "配置文件 JSON 解析失败，无法自动修改，请手动检查".to_string()
        });
    }

    serde_json::from_str::<serde_json::Value>(content)
        .map_err(|_| "配置文件 JSON 解析失败，无法自动修改，请手动检查".to_string())
}

fn inspect_json_file(path: &Path, container_key: &str) -> ProbeDetail {
    let content = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return ProbeDetail {
                state: ClientState::NotConfigured,
                stdio: None,
                user_scoped: false,
                note: None,
            };
        }
        Err(err) => {
            return ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some(format!("读取配置文件失败：{err}")),
            };
        }
    };

    let root = match parse_strict_json(&content) {
        Ok(v) => v,
        Err(reason) => {
            return ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some(reason),
            };
        }
    };

    let Some(obj) = root.as_object() else {
        return ProbeDetail {
            state: ClientState::Unreadable,
            stdio: None,
            user_scoped: false,
            note: Some("配置文件根节点不是 JSON 对象，无法自动修改".to_string()),
        };
    };

    let Some(container_val) = obj.get(container_key) else {
        return ProbeDetail {
            state: ClientState::NotConfigured,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    let Some(servers) = container_val.as_object() else {
        return ProbeDetail {
            state: ClientState::Unreadable,
            stdio: None,
            user_scoped: false,
            note: Some(format!(
                "配置文件中的 {container_key} 字段不是 JSON 对象，无法自动修改"
            )),
        };
    };

    let Some(pw_val) = servers.get("pw") else {
        return ProbeDetail {
            state: ClientState::NotConfigured,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    classify_json_entry(pw_val)
}

fn inspect_codex_toml(path: &Path) -> ProbeDetail {
    let raw_bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return ProbeDetail {
                state: ClientState::NotConfigured,
                stdio: None,
                user_scoped: false,
                note: None,
            };
        }
        Err(err) => {
            return ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some(format!("读取 Codex 配置文件失败：{err}")),
            };
        }
    };

    if has_utf8_bom(&raw_bytes) {
        return ProbeDetail {
            state: ClientState::Unreadable,
            stdio: None,
            user_scoped: false,
            note: Some(
                "Codex 配置文件包含 UTF-8 BOM，无法自动修改，请先转为无 BOM 的 UTF-8 或手动编辑"
                    .to_string(),
            ),
        };
    }

    let Ok(content) = std::str::from_utf8(&raw_bytes) else {
        return ProbeDetail {
            state: ClientState::Unreadable,
            stdio: None,
            user_scoped: false,
            note: Some("Codex 配置文件不是有效的 UTF-8 文本，无法自动修改".to_string()),
        };
    };

    let doc = match toml_edit::DocumentMut::from_str(content) {
        Ok(d) => d,
        Err(_) => {
            return ProbeDetail {
                state: ClientState::Unreadable,
                stdio: None,
                user_scoped: false,
                note: Some("TOML 配置文件解析失败，无法自动修改，请手动检查".to_string()),
            };
        }
    };

    let Some(servers_item) = doc.get("mcp_servers") else {
        return ProbeDetail {
            state: ClientState::NotConfigured,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    let Some(servers) = servers_item.as_table_like() else {
        return ProbeDetail {
            state: ClientState::Unreadable,
            stdio: None,
            user_scoped: false,
            note: Some("配置文件中的 mcp_servers 不是有效的 TOML 表，无法自动修改".to_string()),
        };
    };

    let Some(pw_item) = servers.get("pw") else {
        return ProbeDetail {
            state: ClientState::NotConfigured,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    let Some(pw_table) = pw_item.as_table_like() else {
        return ProbeDetail {
            state: ClientState::Other,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    let entry_type = pw_table.get("type").and_then(|i| i.as_str());
    let command = pw_table.get("command").and_then(|i| i.as_str());
    let args = pw_table.get("args").and_then(|i| {
        let arr = i.as_array()?;
        let mut out = Vec::with_capacity(arr.len());
        for v in arr.iter() {
            out.push(v.as_str()?.to_string());
        }
        Some(out)
    });
    let url = pw_table
        .get("url")
        .or_else(|| pw_table.get("serverUrl"))
        .or_else(|| pw_table.get("httpUrl"))
        .and_then(|i| i.as_str());

    classify_entry(entry_type, command, args.as_deref(), url)
}

fn classify_json_entry(val: &serde_json::Value) -> ProbeDetail {
    let Some(obj) = val.as_object() else {
        return ProbeDetail {
            state: ClientState::Other,
            stdio: None,
            user_scoped: false,
            note: None,
        };
    };

    let entry_type = obj.get("type").and_then(serde_json::Value::as_str);
    let command = obj.get("command").and_then(serde_json::Value::as_str);
    let args = obj.get("args").and_then(|v| {
        let arr = v.as_array()?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            out.push(item.as_str()?.to_string());
        }
        Some(out)
    });
    let url = obj
        .get("url")
        .or_else(|| obj.get("serverUrl"))
        .or_else(|| obj.get("httpUrl"))
        .and_then(serde_json::Value::as_str);

    classify_entry(entry_type, command, args.as_deref(), url)
}

fn classify_entry(
    entry_type: Option<&str>,
    command: Option<&str>,
    args: Option<&[String]>,
    url: Option<&str>,
) -> ProbeDetail {
    let type_allows_stdio = entry_type.is_none_or(|t| t.eq_ignore_ascii_case("stdio"));
    if type_allows_stdio {
        if let (Some(cmd), Some(argv)) = (command, args) {
            if is_pw_command(cmd) && argv.len() == 1 && argv[0] == "mcp" {
                return ProbeDetail {
                    state: ClientState::Stdio,
                    stdio: Some(StdioSpec {
                        command: cmd.trim().to_string(),
                        args: argv.to_vec(),
                    }),
                    user_scoped: false,
                    note: None,
                };
            }
        }
    }

    if let Some(u) = url {
        if is_local_mcp_http_url(u) {
            return ProbeDetail {
                state: ClientState::Http,
                stdio: None,
                user_scoped: false,
                note: None,
            };
        }
    }

    ProbeDetail {
        state: ClientState::Other,
        stdio: None,
        user_scoped: false,
        note: None,
    }
}

fn is_pw_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(file_name) = trimmed.rsplit(['/', '\\']).next() else {
        return false;
    };
    file_name.eq_ignore_ascii_case("pw") || file_name.eq_ignore_ascii_case("pw.exe")
}

fn is_local_mcp_http_url(raw: &str) -> bool {
    let s = raw.trim();
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let Some((authority, path_and_more)) = rest.split_once('/') else {
        return false;
    };
    if authority.contains('@') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            if port.parse::<u16>().is_err() {
                return false;
            }
            h
        }
        None => authority,
    };
    if !host.eq_ignore_ascii_case("localhost") && host != "127.0.0.1" {
        return false;
    }
    let path = path_and_more.split(['?', '#']).next().unwrap_or("");
    path == "mcp"
}

fn has_utf8_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xEF, 0xBB, 0xBF])
}

fn looks_like_commented_json(content: &str) -> bool {
    content.contains("//") || content.contains("/*")
}

/// 仅识别明确表示“没有名为 pw 的 MCP 服务”的 Claude CLI 输出。
fn is_claude_not_found_output(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    combined.contains("no mcp server found")
        || combined.contains("no mcp server configured")
        || combined.contains("mcp server \"pw\" not found")
        || combined.contains("mcp server 'pw' not found")
        || combined.contains("mcp server pw not found")
        || combined.contains("no server named \"pw\"")
        || combined.contains("no server named 'pw'")
        || combined.contains("server \"pw\" does not exist")
}

/// 解析 `claude mcp get pw` 的标准输出，确认 `Scope` 是否为用户级（User）。
fn parse_claude_mcp_get_output(stdout: &str) -> Option<ProbeDetail> {
    let clean = strip_ansi_codes(stdout);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let scope_is_user = val
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .is_some_and(is_user_scope_value);
            let mut detail = classify_json_entry(&val);
            detail.user_scoped = scope_is_user;
            return Some(detail);
        }
    }

    let mut scope: Option<String> = None;
    let mut entry_type: Option<String> = None;
    let mut command: Option<String> = None;
    let mut args: Option<Vec<String>> = None;
    let mut url: Option<String> = None;

    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val = val.trim();
        match key_lower.as_str() {
            "scope" if !val.is_empty() => {
                scope = Some(val.to_string());
            }
            "type" if !val.is_empty() => {
                entry_type = Some(val.to_string());
            }
            "command" if !val.is_empty() => {
                command = Some(val.to_string());
            }
            "args" => {
                args = Some(parse_claude_args_value(val));
            }
            "url" | "serverurl" | "httpurl" if !val.is_empty() => {
                url = Some(val.to_string());
            }
            _ => {}
        }
    }

    if command.is_none() && url.is_none() {
        return None;
    }

    let mut detail = classify_entry(
        entry_type.as_deref(),
        command.as_deref(),
        args.as_deref(),
        url.as_deref(),
    );
    detail.user_scoped = scope.as_deref().is_some_and(is_user_scope_value);
    Some(detail)
}

fn is_user_scope_value(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower == "user" || lower.starts_with("user ") || lower.starts_with("user(")
}

fn parse_claude_args_value(val: &str) -> Vec<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("(none)") {
        return Vec::new();
    }
    if trimmed.starts_with('[') {
        if let Ok(parsed) = serde_json::from_str::<Vec<String>>(trimmed) {
            return parsed;
        }
    }
    trimmed.split_whitespace().map(str::to_string).collect()
}

fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// JSON 文件原始排版风格（缩进、换行符、末尾是否有换行）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct JsonStyle {
    indent: String,
    line_ending: &'static str,
    trailing_newline: bool,
}

impl Default for JsonStyle {
    fn default() -> Self {
        Self {
            indent: "  ".to_string(),
            line_ending: "\n",
            trailing_newline: true,
        }
    }
}

impl JsonStyle {
    fn detect(text: &str) -> Self {
        let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let trailing_newline = text.ends_with('\n');
        let mut indent = None;
        for line in text.lines().skip(1) {
            if line.trim().is_empty() {
                continue;
            }
            if line.starts_with('\t') {
                let count = line.bytes().take_while(|&b| b == b'\t').count();
                indent = Some("\t".repeat(count));
                break;
            }
            if line.starts_with(' ') {
                let count = line.bytes().take_while(|&b| b == b' ').count();
                if count > 0 {
                    indent = Some(" ".repeat(count));
                    break;
                }
            }
        }
        Self {
            indent: indent.unwrap_or_else(|| "  ".to_string()),
            line_ending,
            trailing_newline,
        }
    }
}

fn render_json_with_style(value: &serde_json::Value, style: &JsonStyle) -> Result<String, String> {
    let formatter = serde_json::ser::PrettyFormatter::with_indent(style.indent.as_bytes());
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value
        .serialize(&mut ser)
        .map_err(|err| format!("序列化 JSON 配置失败：{err}"))?;
    let mut rendered =
        String::from_utf8(buf).map_err(|err| format!("序列化 JSON 编码失败：{err}"))?;
    if style.line_ending == "\r\n" {
        rendered = rendered.replace('\n', "\r\n");
    }
    if style.trailing_newline {
        rendered.push_str(style.line_ending);
    }
    Ok(rendered)
}

/// 为指定 AI 客户端写入本地 stdio 配置（使用真实系统环境）。
pub fn install_mcp_client(id: &str) -> Result<McpClientInstallResult, String> {
    let env = ClientEnv::from_system();
    let runner = SystemCommandRunner;
    install_mcp_client_with(id, &env, &runner, &SystemClock)
}

/// 为指定 AI 客户端写入本地 stdio 配置（可注入环境、运行器与时钟）。
pub fn install_mcp_client_with(
    id: &str,
    env: &ClientEnv,
    runner: &dyn CommandRunner,
    clock: &dyn Clock,
) -> Result<McpClientInstallResult, String> {
    install_mcp_client_with_hook(id, env, runner, clock, &mut || {})
}

fn install_mcp_client_with_hook(
    id: &str,
    env: &ClientEnv,
    runner: &dyn CommandRunner,
    clock: &dyn Clock,
    before_replace: &mut dyn FnMut(),
) -> Result<McpClientInstallResult, String> {
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let client_id = ClientId::parse(id)?;
    let pw_path = env
        .resolve_pw_path()
        .ok_or_else(|| "未找到 pw 命令行程序，无法写入 MCP 配置".to_string())?;
    let pw_path_str = path_to_utf8(&pw_path)?;

    match client_id {
        ClientId::ClaudeCode => install_claude_code(&pw_path_str, env, runner),
        ClientId::Codex => install_codex(&pw_path_str, env, clock, before_replace),
        ClientId::Cursor => install_json_client(
            ClientId::Cursor,
            "mcpServers",
            false,
            &pw_path_str,
            env,
            clock,
            before_replace,
        ),
        ClientId::Vscode => install_json_client(
            ClientId::Vscode,
            "servers",
            true,
            &pw_path_str,
            env,
            clock,
            before_replace,
        ),
        ClientId::Windsurf => install_json_client(
            ClientId::Windsurf,
            "mcpServers",
            false,
            &pw_path_str,
            env,
            clock,
            before_replace,
        ),
    }
}

fn install_claude_code(
    pw_path: &str,
    env: &ClientEnv,
    runner: &dyn CommandRunner,
) -> Result<McpClientInstallResult, String> {
    let claude_bin = env.find_tool_in_path("claude").ok_or_else(|| {
        "未找到 claude 命令，无法自动配置 Claude Code，请手动运行 claude mcp add 命令".to_string()
    })?;

    let config_path = env
        .config_path(ClientId::ClaudeCode)
        .map(path_to_string)
        .unwrap_or_default();

    let (current, _, _) = probe_claude_code(env, runner);
    let previous_stdio = match current.state {
        ClientState::NotConfigured => None,
        ClientState::Stdio => {
            let Some(spec) = current.stdio else {
                return Err(CLAUDE_OTHER_CONFIG_NOTE.to_string());
            };
            if current.user_scoped && spec.command == pw_path && spec.args == ["mcp"] {
                return Ok(McpClientInstallResult {
                    config_path,
                    backup_path: None,
                    method: InstallMethod::Cli,
                });
            }
            Some(spec)
        }
        ClientState::Http | ClientState::Other => {
            return Err(CLAUDE_OTHER_CONFIG_NOTE.to_string());
        }
        ClientState::Unreadable => {
            return Err(current
                .note
                .unwrap_or_else(|| "Claude Code 当前配置无法读取，无法自动修改".to_string()));
        }
    };

    if let Some(old_spec) = &previous_stdio {
        let rm_out = runner
            .run(
                &claude_bin,
                &["mcp", "remove", "--scope", "user", "pw"],
                CLAUDE_CMD_TIMEOUT,
            )
            .map_err(|err| match err {
                RunError::NotFound => "未找到 claude 命令，无法自动配置 Claude Code".to_string(),
                RunError::TimedOut => {
                    "执行 claude mcp remove 超时，请稍后重试或手动配置".to_string()
                }
                RunError::Io(msg) => format!("执行 claude mcp remove 失败：{msg}"),
            })?;

        if !rm_out.success && !is_claude_not_found_output(&rm_out.stdout, &rm_out.stderr) {
            let detail = first_non_empty_line(&rm_out.stderr)
                .or_else(|| first_non_empty_line(&rm_out.stdout))
                .unwrap_or("命令返回非零退出码");
            return Err(format!("移除旧 Claude Code 配置失败，已中止写入：{detail}"));
        }

        if let Err(add_detail) = run_claude_add(&claude_bin, pw_path, &["mcp"], runner) {
            let old_arg_refs: Vec<&str> = old_spec.args.iter().map(String::as_str).collect();
            return match run_claude_add(&claude_bin, &old_spec.command, &old_arg_refs, runner) {
                Ok(()) => Err(format!(
                    "写入 Claude Code 配置失败（{add_detail}），已恢复原有配置"
                )),
                Err(rb_detail) => Err(format!(
                    "写入 Claude Code 配置失败（{add_detail}），且恢复原有配置失败（{rb_detail}），请手动检查"
                )),
            };
        }
    } else if let Err(add_detail) = run_claude_add(&claude_bin, pw_path, &["mcp"], runner) {
        return Err(format!("写入 Claude Code 配置失败：{add_detail}"));
    }

    // 写完重新探测，核对作用域为用户级、命令是本次绝对路径、参数正好是 ["mcp"]
    let (after, _, _) = probe_claude_code(env, runner);
    let verified = after.user_scoped
        && after.state == ClientState::Stdio
        && after
            .stdio
            .as_ref()
            .is_some_and(|s| s.command == pw_path && s.args == ["mcp"]);
    if !verified {
        return Err(
            "已执行 claude mcp add，但重新检测用户级配置与预期路径或参数不符，请运行 claude mcp get pw 检查"
                .to_string(),
        );
    }

    Ok(McpClientInstallResult {
        config_path,
        backup_path: None,
        method: InstallMethod::Cli,
    })
}

fn run_claude_add(
    claude_bin: &Path,
    command: &str,
    cmd_args: &[&str],
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    let mut args = vec!["mcp", "add", "--scope", "user", "pw", "--", command];
    args.extend_from_slice(cmd_args);
    let out = runner
        .run(claude_bin, &args, CLAUDE_CMD_TIMEOUT)
        .map_err(|err| match err {
            RunError::NotFound => "未找到 claude 命令".to_string(),
            RunError::TimedOut => "执行 claude mcp add 超时".to_string(),
            RunError::Io(msg) => msg,
        })?;
    if !out.success {
        let detail = first_non_empty_line(&out.stderr)
            .or_else(|| first_non_empty_line(&out.stdout))
            .unwrap_or("命令返回非零退出码");
        return Err(detail.to_string());
    }
    Ok(())
}

fn install_codex(
    pw_path: &str,
    env: &ClientEnv,
    clock: &dyn Clock,
    before_replace: &mut dyn FnMut(),
) -> Result<McpClientInstallResult, String> {
    let path = env
        .config_path(ClientId::Codex)
        .ok_or_else(|| "无法确定 Codex 配置文件路径".to_string())?;

    let existing_bytes = read_optional_bytes(&path)?;
    let (mut doc, use_crlf) = match &existing_bytes {
        Some(bytes) => {
            if has_utf8_bom(bytes) {
                return Err(
                    "Codex 配置文件包含 UTF-8 BOM，拒绝自动修改，请先转为无 BOM 的 UTF-8 或手动编辑"
                        .to_string(),
                );
            }
            let text = std::str::from_utf8(bytes)
                .map_err(|_| "Codex 配置文件不是有效的 UTF-8 文本，无法自动修改".to_string())?;
            let parsed = toml_edit::DocumentMut::from_str(text)
                .map_err(|_| "Codex TOML 配置文件解析失败，无法自动修改，请手动检查".to_string())?;
            if let Some(servers_item) = parsed.get("mcp_servers") {
                if servers_item.as_table_like().is_none() {
                    return Err(
                        "Codex 配置文件中的 mcp_servers 不是有效的 TOML 表，无法自动修改"
                            .to_string(),
                    );
                }
            }
            (parsed, text.contains("\r\n"))
        }
        None => (toml_edit::DocumentMut::new(), false),
    };

    let backup_path = match &existing_bytes {
        Some(bytes) => Some(write_backup(&path, bytes, clock)?),
        None => None,
    };

    if doc.get("mcp_servers").is_none() {
        let mut servers = toml_edit::Table::new();
        servers.set_implicit(true);
        doc["mcp_servers"] = toml_edit::Item::Table(servers);
    }

    if let Some(servers_table) = doc["mcp_servers"].as_table_mut() {
        let mut args_arr = toml_edit::Array::new();
        args_arr.push("mcp");
        if let Some(existing_pw) = servers_table.get_mut("pw").and_then(|i| i.as_table_mut()) {
            // 原地清空再写入，保留 [mcp_servers.pw] 上方注释、点号键风格和在文件里的位置
            existing_pw.clear();
            existing_pw["command"] = toml_edit::value(pw_path);
            existing_pw["args"] = toml_edit::value(args_arr);
        } else if let Some(existing_inline) = servers_table
            .get_mut("pw")
            .and_then(|i| i.as_inline_table_mut())
        {
            existing_inline.clear();
            existing_inline.insert("command", toml_edit::Value::from(pw_path));
            existing_inline.insert("args", toml_edit::Value::Array(args_arr));
        } else {
            let mut pw_table = toml_edit::Table::new();
            pw_table["command"] = toml_edit::value(pw_path);
            pw_table["args"] = toml_edit::value(args_arr);
            servers_table["pw"] = toml_edit::Item::Table(pw_table);
        }
    } else if let Some(inline_servers) = doc["mcp_servers"].as_inline_table_mut() {
        let mut pw_inline = toml_edit::InlineTable::new();
        pw_inline.insert("command", toml_edit::Value::from(pw_path));
        let mut args_arr = toml_edit::Array::new();
        args_arr.push("mcp");
        pw_inline.insert("args", toml_edit::Value::Array(args_arr));
        inline_servers.insert("pw", toml_edit::Value::InlineTable(pw_inline));
    } else {
        return Err("Codex 配置文件中的 mcp_servers 无法写入，请手动检查".to_string());
    }

    let mut rendered = doc.to_string();
    if use_crlf {
        rendered = normalize_to_crlf(&rendered);
        if !rendered.is_empty() && !rendered.ends_with("\r\n") {
            rendered.push_str("\r\n");
        }
    } else if !rendered.is_empty() && !rendered.ends_with('\n') {
        rendered.push('\n');
    }

    atomic_write_file(
        &path,
        rendered.as_bytes(),
        existing_bytes.as_deref(),
        before_replace,
    )?;

    let after = inspect_codex_toml(&path);
    let verified = after.state == ClientState::Stdio
        && after
            .stdio
            .as_ref()
            .is_some_and(|s| s.command == pw_path && s.args == ["mcp"]);
    if !verified {
        return Err(format!(
            "写入 Codex 配置后校验失败（命令路径或参数与预期不符）{}",
            after.note.map(|n| format!("：{n}")).unwrap_or_default()
        ));
    }

    Ok(McpClientInstallResult {
        config_path: path_to_string(path),
        backup_path: backup_path.map(path_to_string),
        method: InstallMethod::File,
    })
}

fn normalize_to_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

fn install_json_client(
    id: ClientId,
    container_key: &str,
    include_stdio_type: bool,
    pw_path: &str,
    env: &ClientEnv,
    clock: &dyn Clock,
    before_replace: &mut dyn FnMut(),
) -> Result<McpClientInstallResult, String> {
    let path = env
        .config_path(id)
        .ok_or_else(|| format!("无法确定 {} 配置文件路径", id.display_name()))?;

    let existing_bytes = read_optional_bytes(&path)?;
    let (mut root_obj, style) = match &existing_bytes {
        Some(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|_| {
                format!(
                    "{} 配置文件不是有效的 UTF-8 文本，无法自动修改",
                    id.display_name()
                )
            })?;
            let val = parse_strict_json(text)
                .map_err(|reason| format!("{} {reason}", id.display_name()))?;
            let Some(obj) = val.as_object().cloned() else {
                return Err(format!(
                    "{} 配置文件根节点不是 JSON 对象，拒绝自动修改",
                    id.display_name()
                ));
            };
            if let Some(existing_container) = obj.get(container_key) {
                if !existing_container.is_object() {
                    return Err(format!(
                        "{} 配置文件中的 {container_key} 字段不是 JSON 对象，拒绝自动修改",
                        id.display_name()
                    ));
                }
            }
            (obj, JsonStyle::detect(text))
        }
        None => (serde_json::Map::new(), JsonStyle::default()),
    };

    let backup_path = match &existing_bytes {
        Some(bytes) => Some(write_backup(&path, bytes, clock)?),
        None => None,
    };

    let mut pw_entry = serde_json::Map::new();
    if include_stdio_type {
        pw_entry.insert(
            "type".to_string(),
            serde_json::Value::String("stdio".to_string()),
        );
    }
    pw_entry.insert(
        "command".to_string(),
        serde_json::Value::String(pw_path.to_string()),
    );
    pw_entry.insert(
        "args".to_string(),
        serde_json::Value::Array(vec![serde_json::Value::String("mcp".to_string())]),
    );

    let servers_val = root_obj
        .entry(container_key.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let servers_obj = servers_val.as_object_mut().ok_or_else(|| {
        format!(
            "{} 配置文件中的 {container_key} 无法写入",
            id.display_name()
        )
    })?;
    servers_obj.insert("pw".to_string(), serde_json::Value::Object(pw_entry));

    let rendered = render_json_with_style(&serde_json::Value::Object(root_obj), &style)?;

    atomic_write_file(
        &path,
        rendered.as_bytes(),
        existing_bytes.as_deref(),
        before_replace,
    )?;

    let after = inspect_json_file(&path, container_key);
    let verified = after.state == ClientState::Stdio
        && after
            .stdio
            .as_ref()
            .is_some_and(|s| s.command == pw_path && s.args == ["mcp"]);
    if !verified {
        return Err(format!(
            "写入 {} 配置后校验失败（命令路径或参数与预期不符）{}",
            id.display_name(),
            after.note.map(|n| format!("：{n}")).unwrap_or_default()
        ));
    }

    Ok(McpClientInstallResult {
        config_path: path_to_string(path),
        backup_path: backup_path.map(path_to_string),
        method: InstallMethod::File,
    })
}

fn read_optional_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("读取配置文件失败（{}）：{err}", path.display())),
    }
}

fn write_backup(path: &Path, original_bytes: &[u8], clock: &dyn Clock) -> Result<PathBuf, String> {
    write_backup_with(path, clock, |file| {
        file.write_all(original_bytes)?;
        file.sync_all()
    })
}

fn write_backup_with<F>(path: &Path, clock: &dyn Clock, write_fn: F) -> Result<PathBuf, String>
where
    F: FnOnce(&mut fs::File) -> io::Result<()>,
{
    let parent = path
        .parent()
        .ok_or_else(|| format!("无法确定配置文件所在目录：{}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("无法确定配置文件名：{}", path.display()))?;

    #[cfg(unix)]
    let orig_perms = fs::metadata(path)
        .map_err(|err| format!("读取原配置文件权限失败（{}）：{err}", path.display()))?
        .permissions();

    let stamp = clock.now().format("%Y%m%d%H%M%S");
    let base_name = format!("{file_name}.pw-backup-{stamp}");

    let mut candidate = parent.join(&base_name);
    let mut seq = 2u32;
    let mut file = loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break f,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                candidate = parent.join(format!("{base_name}-{seq}"));
                seq = seq.saturating_add(1);
            }
            Err(err) => {
                return Err(format!(
                    "创建备份文件失败（{}）：{err}",
                    candidate.display()
                ));
            }
        }
    };

    let write_result = (|| -> io::Result<()> {
        write_fn(&mut file)?;
        #[cfg(unix)]
        fs::set_permissions(&candidate, orig_perms)?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_result {
        let _ = fs::remove_file(&candidate);
        return Err(format!(
            "备份原配置文件失败（{}）：{err}",
            candidate.display()
        ));
    }

    Ok(candidate)
}

fn atomic_write_file(
    path: &Path,
    content: &[u8],
    expected_original: Option<&[u8]>,
    before_replace: &mut dyn FnMut(),
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("无法确定配置文件所在目录：{}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建配置目录失败（{}）：{err}", parent.display()))?;

    #[cfg(unix)]
    let existing_perms = match expected_original {
        Some(_) => Some(
            fs::metadata(path)
                .map_err(|err| format!("读取原配置文件权限失败（{}）：{err}", path.display()))?
                .permissions(),
        ),
        None => None,
    };

    let mut tmp = tempfile::Builder::new()
        .prefix(".pw-mcp-tmp-")
        .tempfile_in(parent)
        .map_err(|err| format!("创建临时配置文件失败：{err}"))?;

    tmp.write_all(content)
        .map_err(|err| format!("写入临时配置文件失败：{err}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|err| format!("刷新临时配置文件到磁盘失败：{err}"))?;

    #[cfg(unix)]
    if let Some(perms) = existing_perms {
        fs::set_permissions(tmp.path(), perms).map_err(|err| {
            format!(
                "恢复新配置文件权限失败，已中止替换（{}）：{err}",
                path.display()
            )
        })?;
    }

    before_replace();

    match expected_original {
        Some(orig) => {
            let current = fs::read(path).map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    CONCURRENT_MODIFIED_ERR.to_string()
                } else {
                    format!("替换前复核原配置文件失败（{}）：{err}", path.display())
                }
            })?;
            if current != orig {
                return Err(CONCURRENT_MODIFIED_ERR.to_string());
            }
            tmp.persist(path)
                .map_err(|err| format!("替换配置文件失败（{}）：{}", path.display(), err.error))?;
        }
        None => {
            tmp.persist_noclobber(path).map_err(|err| {
                if err.error.kind() == io::ErrorKind::AlreadyExists {
                    CONCURRENT_MODIFIED_ERR.to_string()
                } else {
                    format!("写入新配置文件失败（{}）：{}", path.display(), err.error)
                }
            })?;
        }
    }

    Ok(())
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| !l.is_empty())
}

fn path_to_string(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

fn path_to_utf8(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "pw 命令行路径包含无效的 UTF-8 字符，无法写入配置".to_string())
}

fn ensure_absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::clock::ManualClock;
    use std::collections::VecDeque;
    use tempfile::TempDir;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedCall {
        program: PathBuf,
        args: Vec<String>,
        timeout: Duration,
    }

    struct FakeRunner {
        calls: Mutex<Vec<RecordedCall>>,
        responses: Mutex<VecDeque<Result<CommandOutput, RunError>>>,
    }

    impl FakeRunner {
        fn new(responses: Vec<Result<CommandOutput, RunError>>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                responses: Mutex::new(responses.into()),
            }
        }

        fn empty() -> Self {
            Self::new(Vec::new())
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            program: &Path,
            args: &[&str],
            timeout: Duration,
        ) -> Result<CommandOutput, RunError> {
            self.calls.lock().unwrap().push(RecordedCall {
                program: program.to_path_buf(),
                args: args.iter().map(|s| (*s).to_string()).collect(),
                timeout,
            });
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(RunError::Io("unexpected command call in test".into())))
        }
    }

    fn ok_out(stdout: &str) -> Result<CommandOutput, RunError> {
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: stdout.to_string(),
            stderr: String::new(),
        })
    }

    fn err_out(code: i32, stderr: &str) -> Result<CommandOutput, RunError> {
        Ok(CommandOutput {
            success: false,
            status_code: Some(code),
            stdout: String::new(),
            stderr: stderr.to_string(),
        })
    }

    fn create_fake_bin(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"fake-bin").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    fn make_env(tmp: &TempDir, platform: Platform) -> ClientEnv {
        let root = tmp.path();
        ClientEnv {
            platform,
            home_dir: Some(root.join("home")),
            appdata_dir: Some(root.join("appdata")),
            xdg_config_home: None,
            codex_home: None,
            path_dirs: vec![root.join("bin")],
            exe_dir: Some(root.join("app")),
        }
    }

    fn find_client(list: &[McpClientInfo], id: ClientId) -> &McpClientInfo {
        list.iter().find(|c| c.id == id).unwrap()
    }

    fn fixed_clock() -> ManualClock {
        // 2026-12-15T08:30:45Z
        let dt = pw_core::chrono::DateTime::parse_from_rfc3339("2026-12-15T08:30:45Z")
            .unwrap()
            .with_timezone(&pw_core::chrono::Utc);
        ManualClock::new(dt)
    }

    #[test]
    fn pw_cli_info_prefers_sibling_dir_over_path() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let sibling_pw = tmp.path().join("app").join("pw.exe");
        let path_pw = tmp.path().join("bin").join("pw.exe");
        create_fake_bin(&sibling_pw);
        create_fake_bin(&path_pw);

        let runner = FakeRunner::new(vec![ok_out("pw 0.1.1\n")]);
        let info = get_pw_cli_info_with(&env, &runner);
        assert_eq!(
            info.path.as_deref(),
            Some(sibling_pw.to_string_lossy().as_ref())
        );
        assert_eq!(info.version.as_deref(), Some("0.1.1"));
        assert!(info.on_path);

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, sibling_pw);
        assert_eq!(calls[0].args, vec!["--version"]);
        assert_eq!(calls[0].timeout, PW_VERSION_TIMEOUT);

        // 同目录存在但 PATH 里没有时：on_path=false
        fs::remove_file(&path_pw).unwrap();
        let runner2 = FakeRunner::new(vec![ok_out("pw 0.1.1\r\n")]);
        let info2 = get_pw_cli_info_with(&env, &runner2);
        assert_eq!(
            info2.path.as_deref(),
            Some(sibling_pw.to_string_lossy().as_ref())
        );
        assert_eq!(info2.version.as_deref(), Some("0.1.1"));
        assert!(!info2.on_path);
    }

    #[test]
    fn pw_cli_info_falls_back_to_path_and_handles_missing_or_timeout() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);

        // 都没有
        let runner_none = FakeRunner::empty();
        let missing = get_pw_cli_info_with(&env, &runner_none);
        assert_eq!(
            missing,
            PwCliInfo {
                path: None,
                version: None,
                on_path: false,
            }
        );
        assert!(runner_none.calls().is_empty());

        // 仅 PATH 里有，且 --version 成功
        let path_pw = tmp.path().join("bin").join("pw");
        create_fake_bin(&path_pw);
        let runner_ok = FakeRunner::new(vec![ok_out("pw 0.2.0\n")]);
        let found = get_pw_cli_info_with(&env, &runner_ok);
        assert_eq!(
            found.path.as_deref(),
            Some(path_pw.to_string_lossy().as_ref())
        );
        assert_eq!(found.version.as_deref(), Some("0.2.0"));
        assert!(found.on_path);

        // --version 超时时 version=None，但 path 和 on_path 保留
        let runner_timeout = FakeRunner::new(vec![Err(RunError::TimedOut)]);
        let timed_out = get_pw_cli_info_with(&env, &runner_timeout);
        assert_eq!(
            timed_out.path.as_deref(),
            Some(path_pw.to_string_lossy().as_ref())
        );
        assert_eq!(timed_out.version, None);
        assert!(timed_out.on_path);
    }

    #[test]
    fn detect_all_five_clients_config_paths_windows_and_linux() {
        let tmp = TempDir::new().unwrap();

        // Windows 路径
        let win_env = make_env(&tmp, Platform::Windows);
        let win_clients = detect_mcp_clients_with(&win_env, &FakeRunner::empty());
        assert_eq!(win_clients.len(), 5);
        assert_eq!(
            PathBuf::from(&find_client(&win_clients, ClientId::ClaudeCode).config_path),
            tmp.path().join("home").join(".claude.json")
        );
        assert_eq!(
            PathBuf::from(&find_client(&win_clients, ClientId::Codex).config_path),
            tmp.path().join("home").join(".codex").join("config.toml")
        );
        assert_eq!(
            PathBuf::from(&find_client(&win_clients, ClientId::Cursor).config_path),
            tmp.path().join("home").join(".cursor").join("mcp.json")
        );
        assert_eq!(
            PathBuf::from(&find_client(&win_clients, ClientId::Vscode).config_path),
            tmp.path()
                .join("appdata")
                .join("Code")
                .join("User")
                .join("mcp.json")
        );
        assert_eq!(
            PathBuf::from(&find_client(&win_clients, ClientId::Windsurf).config_path),
            tmp.path()
                .join("home")
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json")
        );
        for c in &win_clients {
            assert!(!c.installed, "{:?} 不应为 installed", c.id);
            assert_eq!(c.state, ClientState::NotConfigured);
        }
        // Claude Code 找不到 claude 命令时不可写
        assert!(!find_client(&win_clients, ClientId::ClaudeCode).writable);
        assert!(find_client(&win_clients, ClientId::ClaudeCode)
            .note
            .is_some());

        // Linux 路径 + CODEX_HOME 覆盖 + 目录存在即 installed
        let mut lin_env = make_env(&tmp, Platform::Linux);
        lin_env.codex_home = Some(tmp.path().join("custom-codex"));
        fs::create_dir_all(tmp.path().join("custom-codex")).unwrap();
        fs::create_dir_all(
            tmp.path()
                .join("home")
                .join(".config")
                .join("Code")
                .join("User"),
        )
        .unwrap();
        let lin_clients = detect_mcp_clients_with(&lin_env, &FakeRunner::empty());
        assert_eq!(
            PathBuf::from(&find_client(&lin_clients, ClientId::Codex).config_path),
            tmp.path().join("custom-codex").join("config.toml")
        );
        assert!(find_client(&lin_clients, ClientId::Codex).installed);
        assert_eq!(
            PathBuf::from(&find_client(&lin_clients, ClientId::Vscode).config_path),
            tmp.path()
                .join("home")
                .join(".config")
                .join("Code")
                .join("User")
                .join("mcp.json")
        );
        assert!(find_client(&lin_clients, ClientId::Vscode).installed);
    }

    #[test]
    fn detect_states_for_json_clients() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        create_fake_bin(&tmp.path().join("app").join("pw.exe"));

        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        let vscode_path = tmp
            .path()
            .join("appdata")
            .join("Code")
            .join("User")
            .join("mcp.json");
        let windsurf_path = tmp
            .path()
            .join("home")
            .join(".codeium")
            .join("windsurf")
            .join("mcp_config.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        fs::create_dir_all(vscode_path.parent().unwrap()).unwrap();
        fs::create_dir_all(windsurf_path.parent().unwrap()).unwrap();

        // Cursor: stdio（Windows 绝对路径 pw.exe）
        fs::write(
            &cursor_path,
            r#"{"mcpServers":{"pw":{"command":"C:\\Tools\\pw.exe","args":["mcp"]}}}"#,
        )
        .unwrap();
        // VS Code: http（localhost /mcp）
        fs::write(
            &vscode_path,
            r#"{"servers":{"pw":{"url":"http://localhost:7865/mcp"}}}"#,
        )
        .unwrap();
        // Windsurf: http（serverUrl 127.0.0.1 /mcp）
        fs::write(
            &windsurf_path,
            r#"{"mcpServers":{"pw":{"serverUrl":"http://127.0.0.1:7865/mcp"}}}"#,
        )
        .unwrap();

        let list = detect_mcp_clients_with(&env, &FakeRunner::empty());
        assert_eq!(
            find_client(&list, ClientId::Cursor).state,
            ClientState::Stdio
        );
        assert!(find_client(&list, ClientId::Cursor).writable);
        assert_eq!(
            find_client(&list, ClientId::Vscode).state,
            ClientState::Http
        );
        assert!(find_client(&list, ClientId::Vscode).writable);
        assert_eq!(
            find_client(&list, ClientId::Windsurf).state,
            ClientState::Http
        );

        // other 情况：参数不对 / 非本机域名 / 非 /mcp 路径
        fs::write(
            &cursor_path,
            r#"{"mcpServers":{"pw":{"command":"pw","args":["mcp","--http"]}}}"#,
        )
        .unwrap();
        fs::write(
            &vscode_path,
            r#"{"servers":{"pw":{"url":"http://127.0.0.1.evil.com:7865/mcp"}}}"#,
        )
        .unwrap();
        fs::write(
            &windsurf_path,
            r#"{"mcpServers":{"pw":{"httpUrl":"http://127.0.0.1:7865/api"}}}"#,
        )
        .unwrap();
        let list2 = detect_mcp_clients_with(&env, &FakeRunner::empty());
        assert_eq!(
            find_client(&list2, ClientId::Cursor).state,
            ClientState::Other
        );
        assert_eq!(
            find_client(&list2, ClientId::Vscode).state,
            ClientState::Other
        );
        assert_eq!(
            find_client(&list2, ClientId::Windsurf).state,
            ClientState::Other
        );

        // unreadable 情况：带行注释 / 块注释 / 语法错误
        fs::write(&cursor_path, "{\n  // 用户注释\n  \"mcpServers\": {}\n}\n").unwrap();
        fs::write(&vscode_path, "{ /* 块注释 */ \"servers\": {} }").unwrap();
        fs::write(&windsurf_path, "{ broken json").unwrap();
        let list3 = detect_mcp_clients_with(&env, &FakeRunner::empty());
        for id in [ClientId::Cursor, ClientId::Vscode, ClientId::Windsurf] {
            let c = find_client(&list3, id);
            assert_eq!(c.state, ClientState::Unreadable, "{id:?}");
            assert!(!c.writable, "{id:?}");
            assert!(c.note.is_some(), "{id:?}");
        }
    }

    #[test]
    fn detect_states_for_codex_toml() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        create_fake_bin(&tmp.path().join("app").join("pw"));
        let cfg = tmp.path().join("home").join(".codex").join("config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();

        // stdio
        fs::write(
            &cfg,
            "[mcp_servers.pw]\ncommand = \"/usr/local/bin/pw\"\nargs = [\"mcp\"]\n",
        )
        .unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Stdio);
        assert!(c.writable);

        // http
        fs::write(
            &cfg,
            "[mcp_servers.pw]\nurl = \"http://127.0.0.1:7865/mcp\"\n",
        )
        .unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Http);

        // other
        fs::write(
            &cfg,
            "[mcp_servers.pw]\ncommand = \"node\"\nargs = [\"server.js\"]\n",
        )
        .unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Other);

        // unreadable
        fs::write(&cfg, "[mcp_servers.pw\ninvalid = = =").unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Unreadable);
        assert!(!c.writable);
        assert!(c.note.is_some());
    }

    #[test]
    fn detect_claude_code_via_cli_and_readonly_json_fallback() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        create_fake_bin(&tmp.path().join("app").join("pw"));
        let claude_json = tmp.path().join("home").join(".claude.json");
        fs::create_dir_all(claude_json.parent().unwrap()).unwrap();

        // 无 claude 命令时：只读检查 ~/.claude.json，writable=false
        fs::write(
            &claude_json,
            r#"{"mcpServers":{"pw":{"command":"/usr/bin/pw","args":["mcp"]}}}"#,
        )
        .unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::ClaudeCode,
        )
        .clone();
        assert!(c.installed);
        assert_eq!(c.state, ClientState::Stdio);
        assert!(!c.writable);
        assert!(c.note.is_some());

        // 有 claude 命令且用户级是 http：writable=false 并提示手动处理
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&claude_bin);
        let runner = FakeRunner::new(vec![ok_out(
            "pw:\n  Scope: User config\n  \x1b[32mType:\x1b[0m http\n  URL: http://127.0.0.1:7865/mcp\n",
        )]);
        let c2 = find_client(
            &detect_mcp_clients_with(&env, &runner),
            ClientId::ClaudeCode,
        )
        .clone();
        assert!(c2.installed);
        assert_eq!(c2.state, ClientState::Http);
        assert!(!c2.writable);
        assert_eq!(c2.note.as_deref(), Some(CLAUDE_OTHER_CONFIG_NOTE));
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, claude_bin);
        assert_eq!(calls[0].args, vec!["mcp", "get", "pw"]);

        // 有 claude 命令且用户级是 stdio：writable=true
        let runner_stdio = FakeRunner::new(vec![ok_out(
            "pw:\n  Scope: User config\n  Type: stdio\n  Command: /usr/bin/pw\n  Args: mcp\n",
        )]);
        let c3 = find_client(
            &detect_mcp_clients_with(&env, &runner_stdio),
            ClientId::ClaudeCode,
        )
        .clone();
        assert_eq!(c3.state, ClientState::Stdio);
        assert!(c3.writable);
    }

    #[test]
    fn install_json_clients_preserves_other_servers_key_order_and_backs_up() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        // Cursor：保留顶层键顺序、其他服务顺序，覆盖已有的 http pw 项，两空格缩进
        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        let orig_cursor = concat!(
            "{\n",
            "  \"zeta\": 1,\n",
            "  \"mcpServers\": {\n",
            "    \"zebra\": {\n",
            "      \"command\": \"npx\",\n",
            "      \"args\": [\"zebra\"]\n",
            "    },\n",
            "    \"pw\": {\n",
            "      \"url\": \"http://127.0.0.1:7865/mcp\"\n",
            "    },\n",
            "    \"alpha\": {\n",
            "      \"command\": \"node\",\n",
            "      \"args\": [\"a.js\"]\n",
            "    }\n",
            "  },\n",
            "  \"alphaTop\": true\n",
            "}\n"
        );
        fs::write(&cursor_path, orig_cursor).unwrap();

        let res = install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap();
        assert_eq!(res.method, InstallMethod::File);
        assert_eq!(PathBuf::from(&res.config_path), cursor_path);
        let backup = PathBuf::from(res.backup_path.as_ref().expect("应创建备份"));
        assert_eq!(
            backup.file_name().unwrap().to_string_lossy(),
            "mcp.json.pw-backup-20261215083045"
        );
        assert_eq!(backup.parent(), cursor_path.parent());
        assert_eq!(fs::read_to_string(&backup).unwrap(), orig_cursor);

        // 同秒再次写入不会覆盖已有备份，而是生成 -2
        let res2 = install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap();
        let backup2 = PathBuf::from(res2.backup_path.as_ref().expect("第二次也应创建备份"));
        assert_eq!(
            backup2.file_name().unwrap().to_string_lossy(),
            "mcp.json.pw-backup-20261215083045-2"
        );

        let written = fs::read_to_string(&cursor_path).unwrap();
        // 两空格缩进 & 保留顺序（zeta 在 mcpServers 前，alphaTop 在后；zebra 在 alpha 前）
        assert!(written.contains("\n  \"zeta\": 1,"));
        let pos_zeta = written.find("\"zeta\"").unwrap();
        let pos_servers = written.find("\"mcpServers\"").unwrap();
        let pos_alpha_top = written.find("\"alphaTop\"").unwrap();
        assert!(pos_zeta < pos_servers && pos_servers < pos_alpha_top);
        let pos_zebra = written.find("\"zebra\"").unwrap();
        let pos_alpha = written.find("\"alpha\"").unwrap();
        assert!(pos_zebra < pos_alpha);

        let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(
            parsed["mcpServers"]["pw"],
            serde_json::json!({
                "command": pw_bin.to_string_lossy(),
                "args": ["mcp"]
            })
        );

        // VS Code：键是 servers，项含 "type": "stdio"
        let vscode_path = tmp
            .path()
            .join("appdata")
            .join("Code")
            .join("User")
            .join("mcp.json");
        fs::create_dir_all(vscode_path.parent().unwrap()).unwrap();
        fs::write(
            &vscode_path,
            "{\n  \"servers\": {\n    \"other\": {\"command\": \"x\"}\n  }\n}\n",
        )
        .unwrap();
        let vs_res = install_mcp_client_with("vscode", &env, &FakeRunner::empty(), &clock).unwrap();
        assert!(vs_res.backup_path.is_some());
        let vs_parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&vscode_path).unwrap()).unwrap();
        assert_eq!(vs_parsed["servers"]["other"]["command"], "x");
        assert_eq!(
            vs_parsed["servers"]["pw"],
            serde_json::json!({
                "type": "stdio",
                "command": pw_bin.to_string_lossy(),
                "args": ["mcp"]
            })
        );
    }

    #[test]
    fn install_codex_preserves_comments_and_other_servers() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        let cfg = tmp.path().join("home").join(".codex").join("config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let orig = concat!(
            "# 顶部注释保留\n",
            "model = \"gpt-5\" # 行尾注释\n",
            "\n",
            "# 其他 MCP 服务注释\n",
            "[mcp_servers.other]\n",
            "command = \"uvx\"\n",
            "args = [\"demo\"]\n"
        );
        fs::write(&cfg, orig).unwrap();

        let res = install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap();
        assert_eq!(res.method, InstallMethod::File);
        let backup = PathBuf::from(res.backup_path.as_ref().expect("应创建备份"));
        assert_eq!(
            backup.file_name().unwrap().to_string_lossy(),
            "config.toml.pw-backup-20261215083045"
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), orig);

        let updated = fs::read_to_string(&cfg).unwrap();
        assert!(updated.contains("# 顶部注释保留"));
        assert!(updated.contains("# 行尾注释"));
        assert!(updated.contains("# 其他 MCP 服务注释"));
        assert!(updated.contains("[mcp_servers.other]"));
        assert!(updated.contains("command = \"uvx\""));
        assert!(updated.contains("[mcp_servers.pw]"));

        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Stdio);

        // 已有 HTTP 版 [mcp_servers.pw] 时覆盖为 stdio，不残留 url 字段
        fs::write(
            &cfg,
            "# keep\n[mcp_servers.pw]\nurl = \"http://127.0.0.1:7865/mcp\"\n",
        )
        .unwrap();
        let res2 = install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap();
        assert!(res2.backup_path.is_some());
        let updated2 = fs::read_to_string(&cfg).unwrap();
        assert!(updated2.contains("# keep"));
        assert!(!updated2.contains("127.0.0.1"));
        assert_eq!(
            find_client(
                &detect_mcp_clients_with(&env, &FakeRunner::empty()),
                ClientId::Codex
            )
            .state,
            ClientState::Stdio
        );
    }

    #[test]
    fn install_creates_missing_files_and_parents_without_backup() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        for id in ["codex", "cursor", "vscode", "windsurf"] {
            let res = install_mcp_client_with(id, &env, &FakeRunner::empty(), &clock).unwrap();
            assert_eq!(res.method, InstallMethod::File);
            assert_eq!(res.backup_path, None, "{id} 新建时不应创建备份");
            let path = PathBuf::from(&res.config_path);
            assert!(path.is_file(), "{id} 应已新建文件");
            // 确认同目录没有残留备份文件
            let backups: Vec<_> = fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(".pw-backup-"))
                .collect();
            assert!(backups.is_empty(), "{id} 不应产生备份文件");
        }

        let clients = detect_mcp_clients_with(&env, &FakeRunner::empty());
        for id in [
            ClientId::Codex,
            ClientId::Cursor,
            ClientId::Vscode,
            ClientId::Windsurf,
        ] {
            assert_eq!(
                find_client(&clients, id).state,
                ClientState::Stdio,
                "{id:?}"
            );
        }
    }

    #[test]
    fn install_rejects_commented_json_without_modifying_or_backing_up() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        let commented = "{\n  // 带注释的配置\n  \"mcpServers\": {}\n}\n";
        fs::write(&cursor_path, commented).unwrap();

        let err =
            install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap_err();
        assert!(
            err.contains("注释") || err.contains("解析"),
            "错误信息：{err}"
        );
        // 原文件未改动，且未创建备份
        assert_eq!(fs::read_to_string(&cursor_path).unwrap(), commented);
        let entries: Vec<_> = fs::read_dir(cursor_path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn install_claude_code_runs_cli_commands_in_order_and_never_touches_json() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        let claude_bin = tmp.path().join("bin").join("claude.cmd");
        create_fake_bin(&pw_bin);
        create_fake_bin(&claude_bin);

        let claude_json = tmp.path().join("home").join(".claude.json");
        fs::create_dir_all(claude_json.parent().unwrap()).unwrap();
        let orig_claude_json = "{\"existing\": true}\n";
        fs::write(&claude_json, orig_claude_json).unwrap();

        let pw_str = pw_bin.to_string_lossy().into_owned();
        let runner = FakeRunner::new(vec![
            // 1. 探测到已有不同路径的 stdio 配置
            ok_out(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: C:\\old\\pw.exe\n  Args: mcp\n",
            ),
            // 2. remove 旧项
            ok_out("Removed\n"),
            // 3. add 新项
            ok_out("Added stdio MCP server pw\n"),
            // 4. 写完复查 claude mcp get pw
            ok_out(&format!(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: {pw_str}\n  Args: mcp\n"
            )),
        ]);

        let res = install_mcp_client_with("claude_code", &env, &runner, &fixed_clock()).unwrap();
        assert_eq!(res.method, InstallMethod::Cli);
        assert_eq!(res.backup_path, None);
        assert_eq!(PathBuf::from(&res.config_path), claude_json);

        // 绝不直接改 ~/.claude.json
        assert_eq!(fs::read_to_string(&claude_json).unwrap(), orig_claude_json);

        // 断言精确调用参数和顺序
        let calls = runner.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0].program, claude_bin);
        assert_eq!(calls[0].args, vec!["mcp", "get", "pw"]);
        assert_eq!(calls[1].program, claude_bin);
        assert_eq!(
            calls[1].args,
            vec!["mcp", "remove", "--scope", "user", "pw"]
        );
        assert_eq!(calls[2].program, claude_bin);
        assert_eq!(
            calls[2].args,
            vec!["mcp", "add", "--scope", "user", "pw", "--", &pw_str, "mcp"]
        );
        assert_eq!(calls[3].program, claude_bin);
        assert_eq!(calls[3].args, vec!["mcp", "get", "pw"]);
    }

    #[test]
    fn install_claude_code_fails_when_claude_missing_or_pw_missing_or_unknown_id() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);

        // 找不到 pw 命令行时报错
        let no_pw_err =
            install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &fixed_clock())
                .unwrap_err();
        assert!(no_pw_err.contains("pw"), "错误信息：{no_pw_err}");

        let pw_bin = tmp.path().join("app").join("pw");
        create_fake_bin(&pw_bin);

        // 找不到 claude 命令时不可写
        let err =
            install_mcp_client_with("claude_code", &env, &FakeRunner::empty(), &fixed_clock())
                .unwrap_err();
        assert!(err.contains("claude"), "错误信息：{err}");

        // 未知客户端标识返回中文错误
        let unknown_err =
            install_mcp_client_with("unknown_ide", &env, &FakeRunner::empty(), &fixed_clock())
                .unwrap_err();
        assert!(unknown_err.contains("不支持"), "错误信息：{unknown_err}");

        // not_configured 时直接 claude mcp add 失败返回中文错误
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&claude_bin);
        let fail_runner = FakeRunner::new(vec![
            err_out(1, "No MCP server found with name: pw"),
            err_out(1, "permission denied"),
        ]);
        let add_err =
            install_mcp_client_with("claude_code", &env, &fail_runner, &fixed_clock()).unwrap_err();
        assert!(add_err.contains("permission denied"), "错误信息：{add_err}");
    }

    #[test]
    fn serde_json_fields_match_contract_snake_case() {
        let cli_val = serde_json::to_value(PwCliInfo {
            path: Some("/usr/local/bin/pw".into()),
            version: None,
            on_path: true,
        })
        .unwrap();
        assert_eq!(
            cli_val,
            serde_json::json!({
                "path": "/usr/local/bin/pw",
                "version": null,
                "on_path": true
            })
        );

        let client_val = serde_json::to_value(McpClientInfo {
            id: ClientId::ClaudeCode,
            name: "Claude Code".into(),
            config_path: "/home/u/.claude.json".into(),
            installed: false,
            state: ClientState::NotConfigured,
            writable: false,
            note: Some("未找到 claude 命令".into()),
        })
        .unwrap();
        assert_eq!(
            client_val,
            serde_json::json!({
                "id": "claude_code",
                "name": "Claude Code",
                "config_path": "/home/u/.claude.json",
                "installed": false,
                "state": "not_configured",
                "writable": false,
                "note": "未找到 claude 命令"
            })
        );

        let install_val = serde_json::to_value(McpClientInstallResult {
            config_path: "/home/u/.cursor/mcp.json".into(),
            backup_path: None,
            method: InstallMethod::File,
        })
        .unwrap();
        assert_eq!(
            install_val,
            serde_json::json!({
                "config_path": "/home/u/.cursor/mcp.json",
                "backup_path": null,
                "method": "file"
            })
        );
    }

    // === 评审回归测试（1–11 条） ===

    #[test]
    fn backup_collision_uses_exclusive_create_and_increments_suffix() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        fs::write(&cursor_path, "{\n  \"mcpServers\": {}\n}\n").unwrap();
        let b1 = cursor_path
            .parent()
            .unwrap()
            .join("mcp.json.pw-backup-20261215083045");
        let b2 = cursor_path
            .parent()
            .unwrap()
            .join("mcp.json.pw-backup-20261215083045-2");
        fs::write(&b1, "existing-backup-1").unwrap();
        fs::write(&b2, "existing-backup-2").unwrap();

        let res = install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap();
        let b3 = PathBuf::from(res.backup_path.unwrap());
        assert_eq!(
            b3.file_name().unwrap().to_string_lossy(),
            "mcp.json.pw-backup-20261215083045-3"
        );
        assert_eq!(fs::read_to_string(&b1).unwrap(), "existing-backup-1");
        assert_eq!(fs::read_to_string(&b2).unwrap(), "existing-backup-2");
    }

    #[test]
    fn write_backup_deletes_partial_file_on_failure() {
        let tmp = TempDir::new().unwrap();
        let cfg = tmp.path().join("mcp.json");
        fs::write(&cfg, "{}\n").unwrap();
        let clock = fixed_clock();

        let err = write_backup_with(&cfg, &clock, |f| {
            f.write_all(b"partial")?;
            Err(io::Error::other("simulated disk failure"))
        })
        .unwrap_err();
        assert!(err.contains("备份原配置文件失败"), "{err}");

        // 残缺备份已被清理，目录中只剩原文件
        let entries: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].file_name(), "mcp.json");
    }

    #[test]
    fn install_aborts_if_existing_file_modified_or_missing_file_created_concurrently() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        // 1. 读后被其他程序改过
        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        fs::write(&cursor_path, "{\n  \"mcpServers\": {}\n}\n").unwrap();
        let external_edit =
            "{\n  \"mcpServers\": {\n    \"concurrent\": {\"command\": \"x\"}\n  }\n}\n";
        let cursor_clone = cursor_path.clone();
        let err = install_mcp_client_with_hook(
            "cursor",
            &env,
            &FakeRunner::empty(),
            &clock,
            &mut move || {
                fs::write(&cursor_clone, external_edit).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(err, CONCURRENT_MODIFIED_ERR);
        assert_eq!(fs::read_to_string(&cursor_path).unwrap(), external_edit);

        // 2. 原来不存在的文件在落盘前被抢先创建
        let windsurf_path = tmp
            .path()
            .join("home")
            .join(".codeium")
            .join("windsurf")
            .join("mcp_config.json");
        let raced_content = "{\"mcpServers\":{\"raced\":{\"command\":\"y\"}}}\n";
        let windsurf_clone = windsurf_path.clone();
        let err2 = install_mcp_client_with_hook(
            "windsurf",
            &env,
            &FakeRunner::empty(),
            &clock,
            &mut move || {
                fs::create_dir_all(windsurf_clone.parent().unwrap()).unwrap();
                fs::write(&windsurf_clone, raced_content).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(err2, CONCURRENT_MODIFIED_ERR);
        assert_eq!(fs::read_to_string(&windsurf_path).unwrap(), raced_content);
    }

    #[test]
    fn system_runner_timeout_kills_grandchild_holding_stdout() {
        let tmp = TempDir::new().unwrap();
        #[cfg(windows)]
        let script = {
            let p = tmp.path().join("spawn_grandchild.cmd");
            // 父 cmd 立即退出，后台 ping 孙进程继承 stdout 管道并持续约 15 秒
            fs::write(
                &p,
                "@echo off\r\nstart /b ping -n 16 127.0.0.1\r\nexit /b 0\r\n",
            )
            .unwrap();
            p
        };
        #[cfg(unix)]
        let script = {
            let p = tmp.path().join("spawn_grandchild.sh");
            fs::write(&p, "#!/bin/sh\nsleep 15 &\nexit 0\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
            p
        };

        let start = Instant::now();
        let timeout = Duration::from_millis(500);
        let res = SystemCommandRunner.run(&script, &[], timeout);
        let elapsed = start.elapsed();
        assert_eq!(res, Err(RunError::TimedOut));
        assert!(
            elapsed < timeout + Duration::from_secs(1),
            "超时返回过慢：{elapsed:?}"
        );
    }

    #[test]
    fn claude_code_install_paths_not_configured_noop_upgrade_rollback_and_refuse() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&pw_bin);
        create_fake_bin(&claude_bin);
        let pw_str = pw_bin.to_string_lossy().into_owned();
        let clock = fixed_clock();

        // 1. not_configured -> 直接 add（不调 remove）
        let runner_nc = FakeRunner::new(vec![
            err_out(1, "No MCP server found with name: pw"),
            ok_out("Added\n"),
            ok_out(&format!(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: {pw_str}\n  Args: mcp\n"
            )),
        ]);
        let res = install_mcp_client_with("claude_code", &env, &runner_nc, &clock).unwrap();
        assert_eq!(res.method, InstallMethod::Cli);
        let calls = runner_nc.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].args, vec!["mcp", "get", "pw"]);
        assert_eq!(
            calls[1].args,
            vec!["mcp", "add", "--scope", "user", "pw", "--", &pw_str, "mcp"]
        );
        assert_eq!(calls[2].args, vec!["mcp", "get", "pw"]);

        // 2. stdio 且已是本次绝对路径 + ["mcp"] -> 什么都不做直接成功
        let runner_noop = FakeRunner::new(vec![ok_out(&format!(
            "pw:\n  Scope: User config\n  Type: stdio\n  Command: {pw_str}\n  Args: mcp\n"
        ))]);
        install_mcp_client_with("claude_code", &env, &runner_noop, &clock).unwrap();
        assert_eq!(runner_noop.calls().len(), 1);
        assert_eq!(runner_noop.calls()[0].args, vec!["mcp", "get", "pw"]);

        // 3a. stdio 但路径不同，remove 失败（非“不存在”）-> 中止不 add
        let old_pw = "/old/path/pw";
        let runner_rm_fail = FakeRunner::new(vec![
            ok_out(&format!(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: {old_pw}\n  Args: mcp\n"
            )),
            err_out(1, "permission denied"),
        ]);
        let err =
            install_mcp_client_with("claude_code", &env, &runner_rm_fail, &clock).unwrap_err();
        assert!(err.contains("permission denied"), "{err}");
        assert_eq!(runner_rm_fail.calls().len(), 2);

        // 3b. stdio 路径不同，remove 成功、add 失败、回滚 add 旧路径成功 -> 错误说明已恢复
        let runner_rb_ok = FakeRunner::new(vec![
            ok_out(&format!(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: {old_pw}\n  Args: mcp\n"
            )),
            ok_out("Removed\n"),
            err_out(1, "disk full"),
            ok_out("Restored\n"),
        ]);
        let err = install_mcp_client_with("claude_code", &env, &runner_rb_ok, &clock).unwrap_err();
        assert!(err.contains("已恢复"), "{err}");
        let rb_calls = runner_rb_ok.calls();
        assert_eq!(rb_calls.len(), 4);
        assert_eq!(
            rb_calls[3].args,
            vec!["mcp", "add", "--scope", "user", "pw", "--", old_pw, "mcp"]
        );

        // 3c. add 失败且回滚也失败 -> 错误说明恢复失败
        let runner_rb_fail = FakeRunner::new(vec![
            ok_out(&format!(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: {old_pw}\n  Args: mcp\n"
            )),
            ok_out("Removed\n"),
            err_out(1, "disk full"),
            err_out(1, "still broken"),
        ]);
        let err =
            install_mcp_client_with("claude_code", &env, &runner_rb_fail, &clock).unwrap_err();
        assert!(err.contains("恢复") && err.contains("失败"), "{err}");

        // 4. http / other / unreadable -> writable=false 且拒绝安装
        for (probe_resp, expect_exact_note) in [
            (
                ok_out(
                    "pw:\n  Scope: User config\n  Type: http\n  URL: http://127.0.0.1:7865/mcp\n",
                ),
                true,
            ),
            (
                ok_out(
                    "pw:\n  Scope: User config\n  Type: stdio\n  Command: node\n  Args: other.js\n",
                ),
                true,
            ),
            (err_out(2, "fatal crash"), false),
        ] {
            let r_detect = FakeRunner::new(vec![probe_resp.clone()]);
            let c = find_client(
                &detect_mcp_clients_with(&env, &r_detect),
                ClientId::ClaudeCode,
            )
            .clone();
            assert!(!c.writable, "state={:?}", c.state);
            if expect_exact_note {
                assert_eq!(c.note.as_deref(), Some(CLAUDE_OTHER_CONFIG_NOTE));
            } else {
                assert_eq!(c.state, ClientState::Unreadable);
                assert!(c.note.is_some());
            }

            let r_install = FakeRunner::new(vec![probe_resp]);
            let err = install_mcp_client_with("claude_code", &env, &r_install, &clock).unwrap_err();
            assert!(!err.is_empty());
            assert_eq!(r_install.calls().len(), 1);
        }
    }

    #[test]
    fn json_preserves_4space_indent_crlf_big_integers_and_rejects_duplicate_keys() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Windows);
        let pw_bin = tmp.path().join("app").join("pw.exe");
        create_fake_bin(&pw_bin);
        let clock = fixed_clock();

        let cursor_path = tmp.path().join("home").join(".cursor").join("mcp.json");
        fs::create_dir_all(cursor_path.parent().unwrap()).unwrap();
        let orig = concat!(
            "{\r\n",
            "    \"bigInt\": 9007199254740993,\r\n",
            "    \"hugeInt\": 123456789012345678901234567890,\r\n",
            "    \"mcpServers\": {\r\n",
            "        \"other\": {\r\n",
            "            \"command\": \"npx\"\r\n",
            "        }\r\n",
            "    }\r\n",
            "}"
        );
        fs::write(&cursor_path, orig).unwrap();

        install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap();
        let written = fs::read_to_string(&cursor_path).unwrap();
        assert!(written.contains("9007199254740993"), "{written}");
        assert!(
            written.contains("123456789012345678901234567890"),
            "{written}"
        );
        assert!(written.contains("\r\n    \"bigInt\""), "{written}");
        assert!(written.contains("\r\n        \"pw\""), "{written}");
        assert!(
            !written.ends_with('\n'),
            "应沿用原文件无末尾换行：{written:?}"
        );
        assert!(!written.replace("\r\n", "").contains('\n'), "{written:?}");

        // 重复键检测与拒绝写入
        let dup_json = "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"x\"},\n    \"a\": {\"command\": \"y\"}\n  }\n}\n";
        fs::write(&cursor_path, dup_json).unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Cursor,
        )
        .clone();
        assert_eq!(c.state, ClientState::Unreadable);
        assert!(!c.writable);
        assert!(
            c.note.as_deref().unwrap_or("").contains("重复"),
            "{:?}",
            c.note
        );

        let err =
            install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &clock).unwrap_err();
        assert!(err.contains("重复"), "{err}");
        assert_eq!(fs::read_to_string(&cursor_path).unwrap(), dup_json);
    }

    #[test]
    fn detect_writable_false_when_pw_missing() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let list = detect_mcp_clients_with(&env, &FakeRunner::empty());
        for c in &list {
            assert!(!c.writable, "{:?} 缺 pw 时应为 writable=false", c.id);
            assert!(c.note.is_some(), "{:?} 缺 pw 时应有 note", c.id);
        }
    }

    #[test]
    fn detect_claude_code_non_user_scope_falls_back_to_claude_json() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&pw_bin);
        create_fake_bin(&claude_bin);

        let claude_json = tmp.path().join("home").join(".claude.json");
        fs::create_dir_all(claude_json.parent().unwrap()).unwrap();
        fs::write(
            &claude_json,
            r#"{"mcpServers":{"pw":{"command":"/usr/bin/pw","args":["mcp"]}}}"#,
        )
        .unwrap();

        // Project scope 输出（非 User）时应回退到 ~/.claude.json
        let runner = FakeRunner::new(vec![ok_out(
            "pw:\n  Scope: Project config (in .mcp.json)\n  Type: http\n  URL: http://127.0.0.1:7865/mcp\n",
        )]);
        let c = find_client(
            &detect_mcp_clients_with(&env, &runner),
            ClientId::ClaudeCode,
        )
        .clone();
        assert_eq!(c.state, ClientState::Stdio);
        assert!(c.writable);

        // 缺少 Scope 行时也应回退到 ~/.claude.json
        let runner_no_scope = FakeRunner::new(vec![ok_out(
            "pw:\n  Type: http\n  URL: http://127.0.0.1:7865/mcp\n",
        )]);
        let c2 = find_client(
            &detect_mcp_clients_with(&env, &runner_no_scope),
            ClientId::ClaudeCode,
        )
        .clone();
        assert_eq!(c2.state, ClientState::Stdio);
    }

    #[test]
    fn codex_rejects_bom_and_handles_crlf_inline_table_and_dotted_keys() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        create_fake_bin(&pw_bin);
        let pw_str = pw_bin.to_string_lossy().into_owned();
        let clock = fixed_clock();

        let cfg = tmp.path().join("home").join(".codex").join("config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();

        // 1. UTF-8 BOM 拒绝读写
        let bom_content = "\u{feff}[mcp_servers.pw]\ncommand = \"pw\"\nargs = [\"mcp\"]\n";
        fs::write(&cfg, bom_content).unwrap();
        let c = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c.state, ClientState::Unreadable);
        assert!(!c.writable);
        let err = install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap_err();
        assert!(err.contains("BOM"), "{err}");
        assert_eq!(fs::read_to_string(&cfg).unwrap(), bom_content);

        // 2. CRLF 保留
        let crlf_orig = "# 注释\r\nmodel = \"gpt-5\"\r\n";
        fs::write(&cfg, crlf_orig).unwrap();
        install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap();
        let written_crlf = fs::read_to_string(&cfg).unwrap();
        assert!(written_crlf.contains("\r\n"), "{written_crlf:?}");
        assert!(
            !written_crlf.replace("\r\n", "").contains('\n'),
            "应全部保留 CRLF：{written_crlf:?}"
        );

        // 3. 内联表写法 [mcp_servers] 下 pw = { command = ... }
        fs::write(
            &cfg,
            "[mcp_servers]\npw = { command = \"/old/pw\", args = [\"mcp\"] }\n",
        )
        .unwrap();
        let c_inline = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c_inline.state, ClientState::Stdio);
        install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap();
        let updated_inline = fs::read_to_string(&cfg).unwrap();
        assert!(updated_inline.contains(&pw_str), "{updated_inline}");
        assert_eq!(
            find_client(
                &detect_mcp_clients_with(&env, &FakeRunner::empty()),
                ClientId::Codex
            )
            .state,
            ClientState::Stdio
        );

        // 4. 点号键 mcp_servers.pw.command = ...
        fs::write(
            &cfg,
            "mcp_servers.pw.command = \"/old/pw\"\nmcp_servers.pw.args = [\"mcp\"]\n",
        )
        .unwrap();
        let c_dotted = find_client(
            &detect_mcp_clients_with(&env, &FakeRunner::empty()),
            ClientId::Codex,
        )
        .clone();
        assert_eq!(c_dotted.state, ClientState::Stdio);
        install_mcp_client_with("codex", &env, &FakeRunner::empty(), &clock).unwrap();
        let updated_dotted = fs::read_to_string(&cfg).unwrap();
        assert!(updated_dotted.contains(&pw_str), "{updated_dotted}");
        assert_eq!(
            find_client(
                &detect_mcp_clients_with(&env, &FakeRunner::empty()),
                ClientId::Codex
            )
            .state,
            ClientState::Stdio
        );
    }

    #[test]
    fn install_post_check_verifies_exact_command_path_and_user_scope() {
        let tmp = TempDir::new().unwrap();
        let env = make_env(&tmp, Platform::Linux);
        let pw_bin = tmp.path().join("app").join("pw");
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&pw_bin);
        create_fake_bin(&claude_bin);
        let clock = fixed_clock();

        // add 后重新 get 返回的是另一个 pw 路径 -> 校验失败
        let runner_wrong_path = FakeRunner::new(vec![
            err_out(1, "No MCP server found with name: pw"),
            ok_out("Added\n"),
            ok_out(
                "pw:\n  Scope: User config\n  Type: stdio\n  Command: /wrong/other/pw\n  Args: mcp\n",
            ),
        ]);
        let err =
            install_mcp_client_with("claude_code", &env, &runner_wrong_path, &clock).unwrap_err();
        assert!(
            err.contains("校验") || err.contains("路径") || err.contains("不符"),
            "{err}"
        );

        // add 后重新 get 返回的不是 User scope 且 ~/.claude.json 无此项 -> 校验失败
        let pw_str = pw_bin.to_string_lossy().into_owned();
        let runner_wrong_scope = FakeRunner::new(vec![
            err_out(1, "No MCP server found with name: pw"),
            ok_out("Added\n"),
            ok_out(&format!(
                "pw:\n  Scope: Project config\n  Type: stdio\n  Command: {pw_str}\n  Args: mcp\n"
            )),
        ]);
        let err2 =
            install_mcp_client_with("claude_code", &env, &runner_wrong_scope, &clock).unwrap_err();
        assert!(!err2.is_empty());
    }

    #[test]
    fn parse_pw_version_only_accepts_pw_space_version() {
        assert_eq!(parse_pw_version("pw 0.1.1\n").as_deref(), Some("0.1.1"));
        assert_eq!(
            parse_pw_version("  pw 0.2.0-rc.1 \r\n").as_deref(),
            Some("0.2.0-rc.1")
        );
        assert_eq!(parse_pw_version("0.1.1"), None);
        assert_eq!(parse_pw_version("pw-cli 0.1.1"), None);
        assert_eq!(parse_pw_version("pw.exe 0.1.1"), None);
        assert_eq!(parse_pw_version("pw 0.1.1 extra"), None);
        assert_eq!(parse_pw_version("pw help"), None);
        assert_eq!(parse_pw_version("error: unknown"), None);
        assert_eq!(parse_pw_version(""), None);
    }

    #[test]
    fn non_utf8_pw_path_is_not_writable_and_returns_chinese_error() {
        let tmp = TempDir::new().unwrap();
        let mut env = make_env(&tmp, Platform::current());

        #[cfg(windows)]
        let bad_dir = {
            use std::ffi::OsString;
            use std::os::windows::ffi::{OsStrExt, OsStringExt};
            let mut wide: Vec<u16> = tmp.path().as_os_str().encode_wide().collect();
            wide.push(b'\\' as u16);
            wide.extend_from_slice(&[b'b' as u16, b'a' as u16, b'd' as u16, 0xD800]);
            PathBuf::from(OsString::from_wide(&wide))
        };
        #[cfg(unix)]
        let bad_dir = {
            use std::ffi::OsString;
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let mut bytes = tmp.path().as_os_str().as_bytes().to_vec();
            bytes.extend_from_slice(b"/bad-\xff");
            PathBuf::from(OsString::from_vec(bytes))
        };

        let fake_pw = bad_dir.join(env.pw_bin_name());
        assert!(fake_pw.to_str().is_none());
        let utf8_err = path_to_utf8(&fake_pw).unwrap_err();
        assert!(utf8_err.contains("UTF-8"), "{utf8_err}");

        if fs::create_dir_all(&bad_dir).is_ok() && fs::write(&fake_pw, b"fake").is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = fs::metadata(&fake_pw).unwrap().permissions();
                perms.set_mode(0o755);
                fs::set_permissions(&fake_pw, perms).unwrap();
            }
            env.exe_dir = Some(bad_dir);
            let list = detect_mcp_clients_with(&env, &FakeRunner::empty());
            for c in &list {
                assert!(!c.writable, "{:?} 非 UTF-8 pw 路径应不可写", c.id);
                assert!(
                    c.note.as_deref().unwrap_or("").contains("UTF-8"),
                    "{:?} note={:?}",
                    c.id,
                    c.note
                );
            }
            let err = install_mcp_client_with("cursor", &env, &FakeRunner::empty(), &fixed_clock())
                .unwrap_err();
            assert!(err.contains("UTF-8"), "{err}");
        }
    }
}
