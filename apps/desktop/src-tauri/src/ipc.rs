//! 本机通道客户端与 `pw agent --detach` 启动器。
//!
//! - Windows 连接命名管道 `\\.\pipe\1e9pw-agent`（可用 `PW_AGENT_PIPE` 覆盖供隔离测试）；
//! - Linux / Unix 连接 `$XDG_RUNTIME_DIR/1e9pw/agent.sock`（可用 `PW_AGENT_SOCKET` 覆盖）；
//! - 帧格式使用 `pw_proto::codec::{write_frame, read_frame}`（4 字节大端长度 + JSON），
//!   连接建立后的首帧固定发送 `Hello { channel: Channel::Desktop, .. }`。

use pw_proto::codec::{read_frame, write_frame, FrameError};
#[cfg(not(windows))]
use pw_proto::local::LINUX_SOCKET_RELATIVE;
#[cfg(windows)]
use pw_proto::local::WINDOWS_PIPE_NAME;
use pw_proto::local::{
    AgentMessage, Channel, ClientMessage, Hello, HelloReply, Request, Response, PROTOCOL_VERSION,
};
use serde::Serialize;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, TryLockError};
use std::time::Duration;

/// 桌面端传输层错误（绝不包含任何密钥或字段明文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TransportError {
    /// `pw agent` 未运行或管道/套接字不存在
    #[error("后台程序未运行（{endpoint}）：{detail}")]
    AgentOffline {
        /// 尝试连接的管道或 socket 路径
        endpoint: String,
        /// 底层原因摘要
        detail: String,
    },
    /// 帧协议或握手错误
    #[error("本机通道协议错误：{message}")]
    Protocol {
        /// 错误说明
        message: String,
    },
    /// 读写中断
    #[error("本机通道读写失败：{message}")]
    Io {
        /// 错误说明
        message: String,
    },
}

/// 返回当前平台默认（或环境变量覆盖）的本机通道端点路径。
pub fn resolve_endpoint() -> String {
    if let Ok(pipe_env) = std::env::var("PW_PIPE_NAME") {
        if !pipe_env.trim().is_empty() {
            return pipe_env;
        }
    }
    #[cfg(windows)]
    {
        if let Ok(custom) = std::env::var("PW_AGENT_PIPE") {
            if !custom.trim().is_empty() {
                return custom;
            }
        }
        WINDOWS_PIPE_NAME.to_string()
    }

    #[cfg(not(windows))]
    {
        if let Ok(custom) = std::env::var("PW_AGENT_SOCKET") {
            if !custom.trim().is_empty() {
                return custom;
            }
        }
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            if !xdg.trim().is_empty() {
                return Path::new(&xdg)
                    .join(LINUX_SOCKET_RELATIVE)
                    .to_string_lossy()
                    .into_owned();
            }
        }
        format!("/tmp/{LINUX_SOCKET_RELATIVE}")
    }
}

trait ReadWriteStream: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWriteStream for T {}

struct ActiveConn {
    stream: Box<dyn ReadWriteStream>,
    next_id: u64,
    hello: HelloReply,
}

/// 长连接忙时最多另开几条临时连接。agent 给桌面渠道留 4 个会话：1 条长连接 + 3 条临时连接，
/// 超过就会回「桌面会话数已达上限」。
const MAX_TEMP_CONNECTIONS: usize = 3;

/// 临时连接名额：满了就排队，等长连接或某条临时连接空出来。
#[derive(Default)]
struct TempSlots {
    used: Mutex<usize>,
    freed: Condvar,
}

struct TempSlot<'a>(&'a TempSlots);

impl TempSlots {
    fn try_take(&self) -> Option<TempSlot<'_>> {
        let mut used = self.used.lock().unwrap_or_else(|p| p.into_inner());
        if *used >= MAX_TEMP_CONNECTIONS {
            return None;
        }
        *used += 1;
        Some(TempSlot(self))
    }

    /// 等名额空出来；长连接空出来不会通知这里，所以只等一小会儿再回去试长连接。
    fn wait_briefly(&self) {
        let used = self.used.lock().unwrap_or_else(|p| p.into_inner());
        if *used >= MAX_TEMP_CONNECTIONS {
            let _ = self.freed.wait_timeout(used, Duration::from_millis(50));
        }
    }
}

impl Drop for TempSlot<'_> {
    fn drop(&mut self) {
        let mut used = self.0.used.lock().unwrap_or_else(|p| p.into_inner());
        *used -= 1;
        self.0.freed.notify_one();
    }
}

/// 线程安全的本机通道长连接客户端（断线后自动重连并重做 `hello` 握手）。
pub struct LocalChannelClient {
    endpoint_override: Option<String>,
    conn: Mutex<Option<ActiveConn>>,
    temp: TempSlots,
}

impl Default for LocalChannelClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalChannelClient {
    /// 使用平台默认端点创建客户端。
    pub fn new() -> Self {
        Self {
            endpoint_override: None,
            conn: Mutex::new(None),
            temp: TempSlots::default(),
        }
    }

    /// 使用指定端点创建客户端（用于测试隔离，不碰真实全局管道）。
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint_override: Some(endpoint.into()),
            conn: Mutex::new(None),
            temp: TempSlots::default(),
        }
    }

    /// 当前目标端点字符串。
    pub fn endpoint(&self) -> String {
        self.endpoint_override
            .clone()
            .unwrap_or_else(resolve_endpoint)
    }

    /// 主动建立连接并返回 `hello` 握手回复。
    pub fn handshake(&self) -> Result<HelloReply, TransportError> {
        let ep = self.endpoint();
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active = connect_and_hello(&ep)?;
        let reply = active.hello.clone();
        *guard = Some(active);
        Ok(reply)
    }

    /// 发送一条 `pw_proto::local::Request` 并等待对应 `id` 的响应。
    ///
    /// - 长连接正被另一个请求占用（例如那个请求在等最长 60 秒的高敏感确认）时，另开一条临时连接，
    ///   不让整个界面排队卡住；临时连接最多 [`MAX_TEMP_CONNECTIONS`] 条，再多就排队，
    ///   免得一阵并发把 agent 的桌面会话名额占满；
    /// - 只有请求**还没写出去**就失败（多半是 agent 重启后旧管道失效）才重连重发一次；
    ///   已经写出去之后断开或超时一律报错，绝不重发——agent 可能已经执行了导入、保存、导出等
    ///   非幂等操作，重发会重复执行或再弹一次确认框。
    pub fn send(&self, request: Request) -> Result<Response, TransportError> {
        if let Request::Hello(_) = request {
            let reply = self.handshake()?;
            return Ok(Response::Hello(reply));
        }

        let ep = self.endpoint();
        let mut guard = loop {
            match self.conn.try_lock() {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    if let Some(_slot) = self.temp.try_take() {
                        let mut temp = connect_and_hello(&ep)?;
                        return exchange_once(&mut temp, &request)
                            .map_err(ExchangeError::into_transport);
                    }
                    self.temp.wait_briefly();
                }
            }
        };

        if guard.is_none() {
            *guard = Some(connect_and_hello(&ep)?);
        }

        let first_try = match guard.as_mut() {
            Some(active) => exchange_once(active, &request),
            None => Err(ExchangeError::NotSent(TransportError::Io {
                message: "本机通道未连接".into(),
            })),
        };

        match first_try {
            Ok(resp) => Ok(resp),
            Err(ExchangeError::NotSent(_)) => {
                // 旧连接已失效且请求没发出去：重连一次并补做 hello
                *guard = None;
                let mut reconnected = connect_and_hello(&ep)?;
                let res = exchange_once(&mut reconnected, &request);
                if res.is_ok() {
                    *guard = Some(reconnected);
                }
                res.map_err(ExchangeError::into_transport)
            }
            Err(ExchangeError::AfterSent(err)) => {
                *guard = None;
                Err(err)
            }
        }
    }
}

/// 一次请求失败发生在哪一步：决定能不能安全重发。
#[derive(Debug)]
enum ExchangeError {
    /// 请求帧没写成功，agent 没收到完整请求，可以重连后重发
    NotSent(TransportError),
    /// 请求已经发出，之后读响应失败，不能重发
    AfterSent(TransportError),
}

impl ExchangeError {
    fn into_transport(self) -> TransportError {
        match self {
            ExchangeError::NotSent(e) => e,
            ExchangeError::AfterSent(e) => e,
        }
    }
}

fn exchange_once(conn: &mut ActiveConn, request: &Request) -> Result<Response, ExchangeError> {
    let req_id = conn.next_id;
    conn.next_id = conn.next_id.saturating_add(1);
    let msg = ClientMessage {
        mcp_http_client: None,
        id: req_id,
        request: request.clone(),
    };
    write_frame(&mut conn.stream, &msg).map_err(|e| ExchangeError::NotSent(map_frame_err(e)))?;
    loop {
        let incoming: Option<AgentMessage> =
            read_frame(&mut conn.stream).map_err(|e| ExchangeError::AfterSent(map_read_err(e)))?;
        let Some(reply) = incoming else {
            return Err(ExchangeError::AfterSent(TransportError::Io {
                message: "本机通道已由对端关闭（请求可能已经执行，请刷新后确认）".into(),
            }));
        };
        if reply.id == req_id {
            return Ok(reply.response);
        }
    }
}

/// 读响应时的错误：超时单独说明请求可能仍在执行。
fn map_read_err(err: FrameError) -> TransportError {
    match err {
        FrameError::Io(io_err)
            if matches!(
                io_err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            TransportError::Io {
                message: "等待后台程序响应超时（请求可能仍在执行，请稍后刷新查看）".into(),
            }
        }
        other => map_frame_err(other),
    }
}

fn connect_and_hello(endpoint: &str) -> Result<ActiveConn, TransportError> {
    let mut stream = open_platform_stream(endpoint)?;
    let hello_msg = ClientMessage {
        mcp_http_client: None,
        id: 1,
        request: Request::Hello(Hello {
            mcp_http_credential: None,
            channel: Channel::Desktop,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
        }),
    };
    write_frame(&mut stream, &hello_msg).map_err(map_frame_err)?;
    let reply: Option<AgentMessage> = read_frame(&mut stream).map_err(map_frame_err)?;
    let Some(agent_msg) = reply else {
        return Err(TransportError::Protocol {
            message: "握手时未收到 agent 回复".into(),
        });
    };
    match agent_msg.response {
        Response::Hello(hello) => Ok(ActiveConn {
            stream,
            next_id: 2,
            hello,
        }),
        Response::Error(err) => Err(TransportError::Protocol {
            message: err.to_string(),
        }),
        other => Err(TransportError::Protocol {
            message: format!(
                "握手返回了非 hello 响应：{:?}",
                std::mem::discriminant(&other)
            ),
        }),
    }
}

fn map_frame_err(err: FrameError) -> TransportError {
    match err {
        FrameError::Io(io_err) => TransportError::Io {
            message: io_err.to_string(),
        },
        FrameError::UnexpectedEof => TransportError::Io {
            message: "读取帧时连接提前断开".into(),
        },
        other => TransportError::Protocol {
            message: other.to_string(),
        },
    }
}

#[cfg(windows)]
fn open_platform_stream(endpoint: &str) -> Result<Box<dyn ReadWriteStream>, TransportError> {
    use std::fs::OpenOptions;

    use std::os::windows::fs::OpenOptionsExt;

    const ERROR_PIPE_BUSY: i32 = 231;
    /// `SECURITY_IDENTIFICATION`：管道服务端最多只能识别、不能冒用本程序的身份。
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    let mut attempts = 0u8;
    loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(endpoint)
        {
            Ok(file) => {
                // 管道名全机共享：发送 hello（以及之后的主密码）前先核对服务端是当前用户的进程。
                pw_agent::ipc::verify_pipe_server(&file).map_err(|e| peer_rejected(endpoint, e))?;
                return Ok(Box::new(file));
            }
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < 10 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                return Err(classify_connect_error(endpoint, err));
            }
        }
    }
}

#[cfg(unix)]
fn open_platform_stream(endpoint: &str) -> Result<Box<dyn ReadWriteStream>, TransportError> {
    use std::os::unix::net::UnixStream;

    match UnixStream::connect(endpoint) {
        Ok(stream) => {
            pw_agent::ipc::verify_socket_peer(&stream).map_err(|e| peer_rejected(endpoint, e))?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(75)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
            Ok(Box::new(stream))
        }
        Err(err) => Err(classify_connect_error(endpoint, err)),
    }
}

/// 对端不是当前用户的 agent：不发送任何数据，按协议错误报出（不是“未运行”，避免界面提示去启动）。
fn peer_rejected(endpoint: &str, err: io::Error) -> TransportError {
    TransportError::Protocol {
        message: format!("本机通道 {endpoint} 的对端不是当前用户的 pw agent，已拒绝连接：{err}"),
    }
}

fn classify_connect_error(endpoint: &str, err: io::Error) -> TransportError {
    match err.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::AddrNotAvailable => TransportError::AgentOffline {
            endpoint: endpoint.to_string(),
            detail: err.to_string(),
        },
        _ => TransportError::AgentOffline {
            endpoint: endpoint.to_string(),
            detail: err.to_string(),
        },
    }
}

/// 定位 `pw` 可执行文件并执行 `pw agent --detach` 启动后台代理。
///
/// 找不到 `pw` 时返回清晰的中文安装/路径说明。
pub fn spawn_pw_agent_detached(custom_pw_bin: Option<&Path>) -> Result<(), String> {
    let candidate = resolve_pw_binary(custom_pw_bin);
    let mut cmd = Command::new(&candidate);
    cmd.args(["agent", "--detach"]);
    run_launcher(cmd, &pw_agent::paths::Paths::from_env().vault_db())
}

fn run_launcher(mut cmd: Command, db: &Path) -> Result<(), String> {
    let candidate = PathBuf::from(cmd.get_program());
    if pw_agent::store::newer_vault(db) {
        return Err(pw_agent::store::NEWER_VAULT.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    // 常驻进程可能继承管道，只等启动器退出，不能等输出流关闭。
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "`{}` 启动退出码异常（{}），请在终端运行 `pw agent` 查看具体原因。",
            candidate.display(),
            status
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(format!(
            "未找到 `pw` 可执行文件（已尝试 `{}`）。请先构建/安装 `pw-cli`（`cargo build --release -p pw-cli`），将 `pw` 放入桌面程序同目录或加入系统 PATH，或设置环境变量 `PW_BIN` 指向 `pw` 路径。",
            candidate.display()
        )),
        Err(err) => Err(format!(
            "启动 `{}` 失败：{}。请确认 `pw` 已正确安装并具有可执行权限。",
            candidate.display(),
            err
        )),
    }
}

fn resolve_pw_binary(custom_pw_bin: Option<&Path>) -> PathBuf {
    if let Some(p) = custom_pw_bin {
        return p.to_path_buf();
    }
    if let Ok(env_bin) = std::env::var("PW_BIN") {
        let trimmed = env_bin.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let bin_name = if cfg!(windows) { "pw.exe" } else { "pw" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from(bin_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_proto::codec::{read_frame_async, write_frame_async};
    use pw_proto::local::{Mode, StatusInfo};
    use std::path::Path;

    #[test]
    fn offline_endpoint_reports_agent_offline() {
        #[cfg(windows)]
        let missing = format!(r"\\.\pipe\1e9pw-nonexistent-test-{}", std::process::id());
        #[cfg(not(windows))]
        let missing = format!("/tmp/1e9pw-nonexistent-test-{}.sock", std::process::id());

        let client = LocalChannelClient::with_endpoint(missing.clone());
        let err = client.send(Request::Status).unwrap_err();
        match err {
            TransportError::AgentOffline { endpoint, .. } => assert_eq!(endpoint, missing),
            other => panic!("期望 AgentOffline，实际得到 {other:?}"),
        }
    }

    #[test]
    fn missing_pw_binary_gives_helpful_explanation() {
        let missing_bin = Path::new("__nonexistent_1e9pw_cli_binary_for_test__");
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("home/vault.db");
        let err = run_launcher(Command::new(missing_bin), &db).unwrap_err();
        assert!(
            err.contains("未找到 `pw` 可执行文件"),
            "提示信息不对: {err}"
        );
        assert!(err.contains("PATH"), "应提示 PATH 或 PW_BIN: {err}");
        let store = pw_agent::store::Store::open(&db).unwrap();
        store.meta_set("schema_version", "9999").unwrap();
        assert_eq!(
            run_launcher(Command::new(missing_bin), &db).unwrap_err(),
            pw_agent::store::NEWER_VAULT
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn launcher_returns_while_background_pipe_is_open() {
        use tokio::net::windows::named_pipe::ServerOptions;
        const ROLE: &str = "PW_TEST_LAUNCH_ROLE";
        let mut helper = Command::new(std::env::current_exe().unwrap());
        helper.arg("launcher_returns_while_background_pipe_is_open");
        // 用测试程序自身模拟启动器和继承其标准流的常驻进程，最长 6 秒自动结束。
        if let Ok(role) = std::env::var(ROLE) {
            let home = pw_agent::paths::Paths::from_env().home;
            let ready = home.join("ready");
            if role == "background" {
                let _pipe = ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(std::env::var("PW_PIPE_NAME").unwrap())
                    .unwrap();
                std::fs::write(&ready, []).unwrap();
                let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
                while ready.exists() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                return;
            }
            let mut child = helper.env(ROLE, "background").spawn().unwrap();
            loop {
                assert!(child.try_wait().unwrap().is_none());
                if ready.exists() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let dir = tempfile::tempdir().unwrap();
        helper.env(ROLE, "launcher").env("PW_HOME", dir.path()).env(
            "PW_PIPE_NAME",
            format!(r"\\.\pipe\pw-launch-test-{}", std::process::id()),
        );
        let start = std::time::Instant::now();
        run_launcher(helper, &dir.path().join("vault.db")).unwrap();
        assert!(start.elapsed() < Duration::from_secs(4));
        std::fs::remove_file(dir.path().join("ready")).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_windows_named_pipe_framing_and_desktop_hello() {
        use tokio::net::windows::named_pipe::ServerOptions;

        let pipe_name = format!(
            r"\\.\pipe\1e9pw-desktop-ipc-test-{}-{}",
            std::process::id(),
            pw_core::uuid::Uuid::from_u128(0x1e90_2026_1214_0001)
        );
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .expect("创建测试命名管道");

        let server_task = tokio::spawn(async move {
            server.connect().await.expect("等待客户端连接");
            let mut pipe = server;

            // 第 1 帧必须是 Desktop 渠道的 Hello
            let first: ClientMessage = read_frame_async(&mut pipe)
                .await
                .unwrap()
                .expect("应收到 hello");
            assert_eq!(first.id, 1);
            assert_eq!(
                first.request,
                Request::Hello(Hello {
                    mcp_http_credential: None,
                    channel: Channel::Desktop,
                    client_version: env!("CARGO_PKG_VERSION").to_string(),
                    protocol_version: PROTOCOL_VERSION,
                })
            );
            write_frame_async(
                &mut pipe,
                &AgentMessage {
                    id: 1,
                    response: Response::Hello(HelloReply {
                        agent_version: "0.1.0-test".into(),
                        protocol_version: PROTOCOL_VERSION,
                        initialized: true,
                        locked: false,
                    }),
                },
            )
            .await
            .unwrap();

            // 第 2 帧：Status 请求
            let second: ClientMessage = read_frame_async(&mut pipe)
                .await
                .unwrap()
                .expect("应收到 status");
            assert_eq!(second.request, Request::Status);
            write_frame_async(
                &mut pipe,
                &AgentMessage {
                    id: second.id,
                    response: Response::Status(StatusInfo {
                        shared_groups: Vec::new(),
                        agent_version: "0.1.0-test".into(),
                        initialized: true,
                        locked: false,
                        mode: Some(Mode::Local),
                        account_id: None,
                        device_id: None,
                        device_name: Some("Test-Win11".into()),
                        server_url: None,
                        last_sync_at: None,
                        sync_error: None,
                        pending_changes: 0,
                        last_backup_at: None,
                        backup_error: None,
                        ssh_agent: None,
                        channels: Default::default(),
                        mcp_http: None,
                    }),
                },
            )
            .await
            .unwrap();
        });

        let client_pipe = pipe_name.clone();
        let resp = tokio::task::spawn_blocking(move || {
            let client = LocalChannelClient::with_endpoint(client_pipe);
            client.send(Request::Status)
        })
        .await
        .unwrap()
        .expect("客户端请求应成功");

        match resp {
            Response::Status(s) => {
                assert!(s.initialized);
                assert!(!s.locked);
                assert_eq!(s.mode, Some(Mode::Local));
            }
            other => panic!("期望 Status，实际收到 {other:?}"),
        }

        server_task.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_unix_socket_framing_and_desktop_hello() {
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let first: ClientMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
            assert!(matches!(
                first.request,
                Request::Hello(Hello {
                    channel: Channel::Desktop,
                    ..
                })
            ));
            write_frame_async(
                &mut stream,
                &AgentMessage {
                    id: first.id,
                    response: Response::Hello(HelloReply {
                        agent_version: "0.1.0-test".into(),
                        protocol_version: PROTOCOL_VERSION,
                        initialized: true,
                        locked: true,
                    }),
                },
            )
            .await
            .unwrap();

            let second: ClientMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
            assert_eq!(second.request, Request::Status);
            write_frame_async(
                &mut stream,
                &AgentMessage {
                    id: second.id,
                    response: Response::Status(StatusInfo {
                        shared_groups: Vec::new(),
                        agent_version: "0.1.0-test".into(),
                        initialized: true,
                        locked: true,
                        mode: Some(Mode::Local),
                        account_id: None,
                        device_id: None,
                        device_name: None,
                        server_url: None,
                        last_sync_at: None,
                        sync_error: None,
                        pending_changes: 0,
                        last_backup_at: None,
                        backup_error: None,
                        ssh_agent: None,
                        channels: Default::default(),
                        mcp_http: None,
                    }),
                },
            )
            .await
            .unwrap();
        });

        let sock_str = sock_path.to_string_lossy().into_owned();
        let resp = tokio::task::spawn_blocking(move || {
            let client = LocalChannelClient::with_endpoint(sock_str);
            client.send(Request::Status)
        })
        .await
        .unwrap()
        .unwrap();

        assert!(matches!(
            resp,
            Response::Status(StatusInfo { locked: true, .. })
        ));
        server_task.await.unwrap();
    }

    // ---- 重发与并发（Windows 命名管道 / Unix socket 共用的测试服务端） ----

    #[cfg(windows)]
    struct TestListener {
        name: String,
        next: tokio::net::windows::named_pipe::NamedPipeServer,
    }

    #[cfg(windows)]
    impl TestListener {
        fn bind(tag: &str) -> (Self, String) {
            use tokio::net::windows::named_pipe::ServerOptions;
            let name = format!(r"\\.\pipe\1e9pw-desktop-{tag}-{}", std::process::id());
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&name)
                .unwrap();
            (
                Self {
                    name: name.clone(),
                    next,
                },
                name,
            )
        }

        async fn accept(&mut self) -> tokio::net::windows::named_pipe::NamedPipeServer {
            use tokio::net::windows::named_pipe::ServerOptions;
            self.next.connect().await.unwrap();
            let fresh = ServerOptions::new().create(&self.name).unwrap();
            std::mem::replace(&mut self.next, fresh)
        }
    }

    #[cfg(unix)]
    struct TestListener {
        inner: tokio::net::UnixListener,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl TestListener {
        fn bind(_tag: &str) -> (Self, String) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("agent.sock");
            let inner = tokio::net::UnixListener::bind(&path).unwrap();
            let ep = path.to_string_lossy().into_owned();
            (Self { inner, _dir: dir }, ep)
        }

        async fn accept(&mut self) -> tokio::net::UnixStream {
            self.inner.accept().await.unwrap().0
        }
    }

    async fn answer_hello<S>(stream: &mut S)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let hello: ClientMessage = read_frame_async(stream).await.unwrap().unwrap();
        assert!(matches!(hello.request, Request::Hello(_)));
        write_frame_async(
            stream,
            &AgentMessage {
                id: hello.id,
                response: Response::Hello(HelloReply {
                    agent_version: "0.1.0-test".into(),
                    protocol_version: PROTOCOL_VERSION,
                    initialized: true,
                    locked: false,
                }),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_already_sent_is_never_resent_after_disconnect() {
        let (mut listener, ep) = TestListener::bind("no-resend");
        let client = tokio::task::spawn_blocking(move || {
            LocalChannelClient::with_endpoint(ep).send(Request::Lock)
        });

        let mut first = listener.accept().await;
        answer_hello(&mut first).await;
        let req: ClientMessage = read_frame_async(&mut first).await.unwrap().unwrap();
        assert_eq!(req.request, Request::Lock);
        // agent 收到请求后连接断了（例如执行到一半崩溃）
        drop(first);

        let res = client.await.unwrap();
        assert!(matches!(res, Err(TransportError::Io { .. })), "{res:?}");
        // 客户端不能自己重连再发一遍
        let again = tokio::time::timeout(Duration::from_millis(400), listener.accept()).await;
        assert!(again.is_err(), "已发出的请求被重发了");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn busy_connection_does_not_block_other_requests() {
        let (mut listener, ep) = TestListener::bind("busy");
        let client = std::sync::Arc::new(LocalChannelClient::with_endpoint(ep));

        // 请求 1：占住长连接，服务端迟迟不回（模拟在等高敏感确认）
        let c1 = client.clone();
        let slow = tokio::task::spawn_blocking(move || c1.send(Request::Status));
        let mut first = listener.accept().await;
        answer_hello(&mut first).await;
        let r1: ClientMessage = read_frame_async(&mut first).await.unwrap().unwrap();
        assert_eq!(r1.request, Request::Status);

        // 请求 2：必须走一条新连接立即得到响应
        let c2 = client.clone();
        let fast = tokio::task::spawn_blocking(move || c2.send(Request::Lock));
        let mut second = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("第二个请求被长连接上的慢请求堵住了");
        answer_hello(&mut second).await;
        let r2: ClientMessage = read_frame_async(&mut second).await.unwrap().unwrap();
        assert_eq!(r2.request, Request::Lock);
        write_frame_async(
            &mut second,
            &AgentMessage {
                id: r2.id,
                response: Response::Ok,
            },
        )
        .await
        .unwrap();
        assert!(matches!(fast.await.unwrap(), Ok(Response::Ok)));

        // 再放行请求 1
        write_frame_async(
            &mut first,
            &AgentMessage {
                id: r1.id,
                response: Response::Ok,
            },
        )
        .await
        .unwrap();
        assert!(matches!(slow.await.unwrap(), Ok(Response::Ok)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn temporary_connections_are_capped_and_extra_requests_wait() {
        let (mut listener, ep) = TestListener::bind("cap");
        let client = std::sync::Arc::new(LocalChannelClient::with_endpoint(ep));
        let send = |req: Request| {
            let c = client.clone();
            tokio::task::spawn_blocking(move || c.send(req))
        };
        async fn ok<S>(stream: &mut S, id: u64)
        where
            S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        {
            write_frame_async(
                stream,
                &AgentMessage {
                    id,
                    response: Response::Ok,
                },
            )
            .await
            .unwrap();
        }

        // 长连接被慢请求占住（例如首次共享要连服务器好几轮）
        let slow = send(Request::Status);
        let mut main = listener.accept().await;
        answer_hello(&mut main).await;
        let slow_req: ClientMessage = read_frame_async(&mut main).await.unwrap().unwrap();

        // 界面同时又发了 5 个请求：最多另开 MAX_TEMP_CONNECTIONS 条，其余排队，不能撑爆 agent 的会话上限
        let extra: Vec<_> = (0..5).map(|_| send(Request::Lock)).collect();
        let mut temps = Vec::new();
        for _ in 0..MAX_TEMP_CONNECTIONS {
            let mut s = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("临时连接没有建立");
            answer_hello(&mut s).await;
            let r: ClientMessage = read_frame_async(&mut s).await.unwrap().unwrap();
            temps.push((s, r.id));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(400), listener.accept())
                .await
                .is_err(),
            "临时连接超过上限"
        );

        // 放掉一条临时连接，排队的请求才接上
        let (mut s, id) = temps.remove(0);
        ok(&mut s, id).await;
        drop(s);
        let mut next = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("名额空出后排队的请求没接上");
        answer_hello(&mut next).await;
        let r: ClientMessage = read_frame_async(&mut next).await.unwrap().unwrap();
        temps.push((next, r.id));

        // 长连接空出来后，剩下的请求改走长连接
        ok(&mut main, slow_req.id).await;
        assert!(matches!(slow.await.unwrap(), Ok(Response::Ok)));
        let r: ClientMessage = read_frame_async(&mut main).await.unwrap().unwrap();
        ok(&mut main, r.id).await;
        for (mut s, id) in temps {
            ok(&mut s, id).await;
        }
        let mut done = 0;
        for h in extra {
            if matches!(h.await.unwrap(), Ok(Response::Ok)) {
                done += 1;
            }
        }
        assert_eq!(done, 5);
    }
}
