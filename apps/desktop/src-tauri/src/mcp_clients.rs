//! 检测和写入常见 AI 客户端的本地 MCP（stdio）配置，以及定位 `pw` 命令行程序。
//!
//! 本模块不经过 `pw agent`，不碰密码库，不处理任何密钥。
//! 所有路径、外部命令执行和时钟均可注入，测试全程使用临时目录和假运行器，绝不读写用户真实配置。

use pw_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

/// `pw --version` 执行超时（秒）。
pub const PW_VERSION_TIMEOUT: Duration = Duration::from_secs(3);

/// `claude mcp ...` 执行超时（秒）。
pub const CLAUDE_CMD_TIMEOUT: Duration = Duration::from_secs(15);

/// 外部命令输出捕获上限（字节），防止异常子进程输出过大占满内存。
const MAX_CAPTURE_BYTES: usize = 256 * 1024;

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

/// 真实系统外部命令执行器。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CommandOutput, RunError> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                RunError::NotFound
            } else {
                RunError::Io(err.to_string())
            }
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let out_handle = std::thread::spawn(move || read_pipe_capped(stdout_pipe));
        let err_handle = std::thread::spawn(move || read_pipe_capped(stderr_pipe));

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out_handle.join();
                        let _ = err_handle.join();
                        return Err(RunError::TimedOut);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(RunError::Io(err.to_string()));
                }
            }
        };

        let stdout = out_handle.join().unwrap_or_default();
        let stderr = err_handle.join().unwrap_or_default();

        Ok(CommandOutput {
            success: status.success(),
            status_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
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
        path: chosen.map(path_to_string),
        version,
        on_path,
    }
}

fn parse_pw_version(stdout: &str) -> Option<String> {
    let line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    let ver = match parts.next() {
        Some(second)
            if first.eq_ignore_ascii_case("pw")
                || first.eq_ignore_ascii_case("pw.exe")
                || first.eq_ignore_ascii_case("pw-cli") =>
        {
            second
        }
        _ => first,
    };
    let trimmed = ver.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 检测全部受支持 AI 客户端的 `pw` MCP 配置状态（使用真实系统环境）。
pub fn detect_mcp_clients() -> Vec<McpClientInfo> {
    let env = ClientEnv::from_system();
    let runner = SystemCommandRunner;
    detect_mcp_clients_with(&env, &runner)
}

/// 检测全部受支持 AI 客户端的 `pw` MCP 配置状态（可注入环境与运行器）。
pub fn detect_mcp_clients_with(env: &ClientEnv, runner: &dyn CommandRunner) -> Vec<McpClientInfo> {
    ClientId::ALL
        .into_iter()
        .map(|id| detect_single_client(id, env, runner))
        .collect()
}

fn detect_single_client(
    id: ClientId,
    env: &ClientEnv,
    runner: &dyn CommandRunner,
) -> McpClientInfo {
    match id {
        ClientId::ClaudeCode => detect_claude_code(env, runner),
        ClientId::Codex => detect_codex(env),
        ClientId::Cursor => detect_json_client(id, "mcpServers", "cursor", env),
        ClientId::Vscode => detect_json_client(id, "servers", "code", env),
        ClientId::Windsurf => detect_json_client(id, "mcpServers", "windsurf", env),
    }
}

fn detect_claude_code(env: &ClientEnv, runner: &dyn CommandRunner) -> McpClientInfo {
    let config_path_buf = env.config_path(ClientId::ClaudeCode);
    let config_path = config_path_buf
        .as_deref()
        .map(path_to_string)
        .unwrap_or_default();
    let claude_bin = env.find_tool_in_path("claude");
    let claude_dir_exists = env
        .home_dir
        .as_ref()
        .is_some_and(|h| h.join(".claude").is_dir());
    let file_exists = config_path_buf.as_deref().is_some_and(Path::is_file);
    let installed = claude_bin.is_some() || file_exists || claude_dir_exists;

    if let Some(bin) = &claude_bin {
        match runner.run(bin, &["mcp", "get", "pw"], CLAUDE_CMD_TIMEOUT) {
            Ok(out) if out.success => {
                if let Some(state) = parse_claude_mcp_get_output(&out.stdout) {
                    return McpClientInfo {
                        id: ClientId::ClaudeCode,
                        name: ClientId::ClaudeCode.display_name().to_string(),
                        config_path,
                        installed,
                        state,
                        writable: true,
                        note: None,
                    };
                }
            }
            Ok(out) => {
                let combined = format!("{}\n{}", out.stdout, out.stderr).to_ascii_lowercase();
                if combined.contains("no mcp server")
                    || combined.contains("not found")
                    || combined.contains("does not exist")
                {
                    return McpClientInfo {
                        id: ClientId::ClaudeCode,
                        name: ClientId::ClaudeCode.display_name().to_string(),
                        config_path,
                        installed,
                        state: ClientState::NotConfigured,
                        writable: true,
                        note: None,
                    };
                }
            }
            Err(_) => {}
        }

        // CLI 探测未得到明确结果时，回退只读检查 ~/.claude.json
        let (state, read_note) = match &config_path_buf {
            Some(path) => inspect_json_file(path, "mcpServers"),
            None => (ClientState::NotConfigured, None),
        };
        return McpClientInfo {
            id: ClientId::ClaudeCode,
            name: ClientId::ClaudeCode.display_name().to_string(),
            config_path,
            installed,
            state,
            writable: true,
            note: read_note,
        };
    }

    // 找不到 claude 命令：只读检查 ~/.claude.json，且不可一键写入
    let (state, read_note) = match &config_path_buf {
        Some(path) => inspect_json_file(path, "mcpServers"),
        None => (ClientState::NotConfigured, None),
    };
    let note = match read_note {
        Some(reason) => Some(format!("未找到 claude 命令，无法自动写入；{reason}")),
        None => Some("未找到 claude 命令，无法自动写入，请手动执行配置命令".to_string()),
    };

    McpClientInfo {
        id: ClientId::ClaudeCode,
        name: ClientId::ClaudeCode.display_name().to_string(),
        config_path,
        installed,
        state,
        writable: false,
        note,
    }
}

fn detect_codex(env: &ClientEnv) -> McpClientInfo {
    let Some(path) = env.config_path(ClientId::Codex) else {
        return McpClientInfo {
            id: ClientId::Codex,
            name: ClientId::Codex.display_name().to_string(),
            config_path: String::new(),
            installed: env.find_tool_in_path("codex").is_some(),
            state: ClientState::NotConfigured,
            writable: false,
            note: Some("无法确定 Codex 配置文件路径".to_string()),
        };
    };

    let installed = env.find_tool_in_path("codex").is_some()
        || path.is_file()
        || path.parent().is_some_and(Path::is_dir);
    let (state, note) = inspect_codex_toml(&path);
    let writable = state != ClientState::Unreadable;

    McpClientInfo {
        id: ClientId::Codex,
        name: ClientId::Codex.display_name().to_string(),
        config_path: path_to_string(path),
        installed,
        state,
        writable,
        note,
    }
}

fn detect_json_client(
    id: ClientId,
    container_key: &str,
    cmd_name: &str,
    env: &ClientEnv,
) -> McpClientInfo {
    let Some(path) = env.config_path(id) else {
        return McpClientInfo {
            id,
            name: id.display_name().to_string(),
            config_path: String::new(),
            installed: env.find_tool_in_path(cmd_name).is_some(),
            state: ClientState::NotConfigured,
            writable: false,
            note: Some(format!("无法确定 {} 配置文件路径", id.display_name())),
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

    let (state, note) = inspect_json_file(&path, container_key);
    let writable = state != ClientState::Unreadable;

    McpClientInfo {
        id,
        name: id.display_name().to_string(),
        config_path: path_to_string(path),
        installed,
        state,
        writable,
        note,
    }
}

fn inspect_json_file(path: &Path, container_key: &str) -> (ClientState, Option<String>) {
    let content = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return (ClientState::NotConfigured, None);
        }
        Err(err) => {
            return (
                ClientState::Unreadable,
                Some(format!("读取配置文件失败：{err}")),
            );
        }
    };

    let root: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => {
            let reason = if looks_like_commented_json(&content) {
                "配置文件包含注释或非标准 JSON，无法自动修改，请手动复制配置"
            } else {
                "配置文件 JSON 解析失败，无法自动修改，请手动检查"
            };
            return (ClientState::Unreadable, Some(reason.to_string()));
        }
    };

    let Some(obj) = root.as_object() else {
        return (
            ClientState::Unreadable,
            Some("配置文件根节点不是 JSON 对象，无法自动修改".to_string()),
        );
    };

    let Some(container_val) = obj.get(container_key) else {
        return (ClientState::NotConfigured, None);
    };

    let Some(servers) = container_val.as_object() else {
        return (
            ClientState::Unreadable,
            Some(format!(
                "配置文件中的 {container_key} 字段不是 JSON 对象，无法自动修改"
            )),
        );
    };

    let Some(pw_val) = servers.get("pw") else {
        return (ClientState::NotConfigured, None);
    };

    (classify_json_entry(pw_val), None)
}

fn inspect_codex_toml(path: &Path) -> (ClientState, Option<String>) {
    let content = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return (ClientState::NotConfigured, None);
        }
        Err(err) => {
            return (
                ClientState::Unreadable,
                Some(format!("读取 Codex 配置文件失败：{err}")),
            );
        }
    };

    let doc = match toml_edit::DocumentMut::from_str(&content) {
        Ok(d) => d,
        Err(_) => {
            return (
                ClientState::Unreadable,
                Some("TOML 配置文件解析失败，无法自动修改，请手动检查".to_string()),
            );
        }
    };

    let Some(servers_item) = doc.get("mcp_servers") else {
        return (ClientState::NotConfigured, None);
    };

    let Some(servers) = servers_item.as_table_like() else {
        return (
            ClientState::Unreadable,
            Some("配置文件中的 mcp_servers 不是有效的 TOML 表，无法自动修改".to_string()),
        );
    };

    let Some(pw_item) = servers.get("pw") else {
        return (ClientState::NotConfigured, None);
    };

    let Some(pw_table) = pw_item.as_table_like() else {
        return (ClientState::Other, None);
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

    (
        classify_entry(entry_type, command, args.as_deref(), url),
        None,
    )
}

fn classify_json_entry(val: &serde_json::Value) -> ClientState {
    let Some(obj) = val.as_object() else {
        return ClientState::Other;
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
) -> ClientState {
    let type_allows_stdio = entry_type.is_none_or(|t| t.eq_ignore_ascii_case("stdio"));
    if type_allows_stdio {
        if let (Some(cmd), Some(argv)) = (command, args) {
            if is_pw_command(cmd) && argv.len() == 1 && argv[0] == "mcp" {
                return ClientState::Stdio;
            }
        }
    }

    if let Some(u) = url {
        if is_local_mcp_http_url(u) {
            return ClientState::Http;
        }
    }

    ClientState::Other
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

fn looks_like_commented_json(content: &str) -> bool {
    content.contains("//") || content.contains("/*")
}

/// 解析 `claude mcp get pw` 的标准输出（支持 ANSI 转义序列和 JSON 输出）。
fn parse_claude_mcp_get_output(stdout: &str) -> Option<ClientState> {
    let clean = strip_ansi_codes(stdout);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            return Some(classify_json_entry(&val));
        }
    }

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

    Some(classify_entry(
        entry_type.as_deref(),
        command.as_deref(),
        args.as_deref(),
        url.as_deref(),
    ))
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
    let client_id = ClientId::parse(id)?;
    let pw_path = env
        .resolve_pw_path()
        .ok_or_else(|| "未找到 pw 命令行程序，无法写入 MCP 配置".to_string())?;
    let pw_path_str = path_to_string(pw_path);

    match client_id {
        ClientId::ClaudeCode => install_claude_code(&pw_path_str, env, runner),
        ClientId::Codex => install_codex(&pw_path_str, env, clock),
        ClientId::Cursor => install_json_client(
            ClientId::Cursor,
            "mcpServers",
            false,
            &pw_path_str,
            env,
            clock,
        ),
        ClientId::Vscode => {
            install_json_client(ClientId::Vscode, "servers", true, &pw_path_str, env, clock)
        }
        ClientId::Windsurf => install_json_client(
            ClientId::Windsurf,
            "mcpServers",
            false,
            &pw_path_str,
            env,
            clock,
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

    // 先移除旧项：不存在时忽略非零退出码
    match runner.run(
        &claude_bin,
        &["mcp", "remove", "--scope", "user", "pw"],
        CLAUDE_CMD_TIMEOUT,
    ) {
        Ok(_) => {}
        Err(RunError::NotFound) => {
            return Err("未找到 claude 命令，无法自动配置 Claude Code".to_string());
        }
        Err(RunError::TimedOut) => {
            return Err("执行 claude mcp remove 超时，请稍后重试或手动配置".to_string());
        }
        Err(RunError::Io(msg)) => {
            return Err(format!("执行 claude mcp remove 失败：{msg}"));
        }
    }

    let add_out = runner
        .run(
            &claude_bin,
            &["mcp", "add", "--scope", "user", "pw", "--", pw_path, "mcp"],
            CLAUDE_CMD_TIMEOUT,
        )
        .map_err(|err| match err {
            RunError::NotFound => "未找到 claude 命令，无法自动配置 Claude Code".to_string(),
            RunError::TimedOut => "执行 claude mcp add 超时，请稍后重试或手动配置".to_string(),
            RunError::Io(msg) => format!("执行 claude mcp add 失败：{msg}"),
        })?;

    if !add_out.success {
        let detail = first_non_empty_line(&add_out.stderr)
            .or_else(|| first_non_empty_line(&add_out.stdout))
            .unwrap_or("命令返回非零退出码");
        return Err(format!("写入 Claude Code 配置失败：{detail}"));
    }

    // 写完后重新检测确认 state == stdio
    let after = detect_claude_code(env, runner);
    if after.state != ClientState::Stdio {
        return Err(
            "已执行 claude mcp add，但重新检测配置状态不是 stdio，请运行 claude mcp get pw 检查"
                .to_string(),
        );
    }

    let config_path = env
        .config_path(ClientId::ClaudeCode)
        .map(path_to_string)
        .unwrap_or_default();

    Ok(McpClientInstallResult {
        config_path,
        backup_path: None,
        method: InstallMethod::Cli,
    })
}

fn install_codex(
    pw_path: &str,
    env: &ClientEnv,
    clock: &dyn Clock,
) -> Result<McpClientInstallResult, String> {
    let path = env
        .config_path(ClientId::Codex)
        .ok_or_else(|| "无法确定 Codex 配置文件路径".to_string())?;

    let existing_bytes = read_optional_bytes(&path)?;
    let mut doc = match &existing_bytes {
        Some(bytes) => {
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
            parsed
        }
        None => toml_edit::DocumentMut::new(),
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
            // 原地清空再写入，保留 [mcp_servers.pw] 上方注释和在文件里的位置
            existing_pw.clear();
            existing_pw["command"] = toml_edit::value(pw_path);
            existing_pw["args"] = toml_edit::value(args_arr);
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
    if !rendered.is_empty() && !rendered.ends_with('\n') {
        rendered.push('\n');
    }

    atomic_write_file(&path, rendered.as_bytes())?;

    let (state, note) = inspect_codex_toml(&path);
    if state != ClientState::Stdio {
        return Err(format!(
            "写入 Codex 配置后校验失败（状态不是 stdio）{}",
            note.map(|n| format!("：{n}")).unwrap_or_default()
        ));
    }

    Ok(McpClientInstallResult {
        config_path: path_to_string(path),
        backup_path: backup_path.map(path_to_string),
        method: InstallMethod::File,
    })
}

fn install_json_client(
    id: ClientId,
    container_key: &str,
    include_stdio_type: bool,
    pw_path: &str,
    env: &ClientEnv,
    clock: &dyn Clock,
) -> Result<McpClientInstallResult, String> {
    let path = env
        .config_path(id)
        .ok_or_else(|| format!("无法确定 {} 配置文件路径", id.display_name()))?;

    let existing_bytes = read_optional_bytes(&path)?;
    let mut root_obj = match &existing_bytes {
        Some(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|_| {
                format!(
                    "{} 配置文件不是有效的 UTF-8 文本，无法自动修改",
                    id.display_name()
                )
            })?;
            let val: serde_json::Value = serde_json::from_str(text).map_err(|_| {
                if looks_like_commented_json(text) {
                    format!(
                        "{} 配置文件包含注释或非标准 JSON，拒绝自动修改，请手动复制配置",
                        id.display_name()
                    )
                } else {
                    format!(
                        "{} 配置文件 JSON 解析失败，拒绝自动修改，请手动检查",
                        id.display_name()
                    )
                }
            })?;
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
            obj
        }
        None => serde_json::Map::new(),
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

    let mut rendered = serde_json::to_string_pretty(&serde_json::Value::Object(root_obj))
        .map_err(|err| format!("序列化 JSON 配置失败：{err}"))?;
    rendered.push('\n');

    atomic_write_file(&path, rendered.as_bytes())?;

    let (state, note) = inspect_json_file(&path, container_key);
    if state != ClientState::Stdio {
        return Err(format!(
            "写入 {} 配置后校验失败（状态不是 stdio）{}",
            id.display_name(),
            note.map(|n| format!("：{n}")).unwrap_or_default()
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
    let parent = path
        .parent()
        .ok_or_else(|| format!("无法确定配置文件所在目录：{}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("无法确定配置文件名：{}", path.display()))?;
    let stamp = clock.now().format("%Y%m%d%H%M%S");
    let base_name = format!("{file_name}.pw-backup-{stamp}");

    let mut candidate = parent.join(&base_name);
    let mut seq = 2u32;
    while candidate.exists() {
        candidate = parent.join(format!("{base_name}-{seq}"));
        seq = seq.saturating_add(1);
    }

    fs::write(&candidate, original_bytes)
        .map_err(|err| format!("备份原配置文件失败（{}）：{err}", candidate.display()))?;
    Ok(candidate)
}

fn atomic_write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("无法确定配置文件所在目录：{}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建配置目录失败（{}）：{err}", parent.display()))?;

    #[cfg(unix)]
    let existing_perms = fs::metadata(path).ok().map(|m| m.permissions());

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
        let _ = fs::set_permissions(tmp.path(), perms);
    }

    tmp.persist(path)
        .map_err(|err| format!("替换配置文件失败（{}）：{}", path.display(), err.error))?;
    Ok(())
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| !l.is_empty())
}

fn path_to_string(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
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
    use std::sync::Mutex;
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

        // 有 claude 命令时：优先用 `claude mcp get pw` 输出，writable=true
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
        assert!(c2.writable);
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, claude_bin);
        assert_eq!(calls[0].args, vec!["mcp", "get", "pw"]);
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
            // 1. remove（不存在时返回非零，忽略错误）
            err_out(1, "No MCP server found with name: pw"),
            // 2. add 成功
            ok_out("Added stdio MCP server pw\n"),
            // 3. 写完复查 claude mcp get pw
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
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].program, claude_bin);
        assert_eq!(
            calls[0].args,
            vec!["mcp", "remove", "--scope", "user", "pw"]
        );
        assert_eq!(calls[1].program, claude_bin);
        assert_eq!(
            calls[1].args,
            vec!["mcp", "add", "--scope", "user", "pw", "--", &pw_str, "mcp"]
        );
        assert_eq!(calls[2].program, claude_bin);
        assert_eq!(calls[2].args, vec!["mcp", "get", "pw"]);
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

        // claude mcp add 失败时返回中文错误
        let claude_bin = tmp.path().join("bin").join("claude");
        create_fake_bin(&claude_bin);
        let fail_runner = FakeRunner::new(vec![ok_out(""), err_out(1, "permission denied")]);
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
}
