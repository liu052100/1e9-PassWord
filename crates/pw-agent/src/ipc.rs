//! 本机通道（`docs/开发分工与验收.md` §2）。
//!
//! - Windows：命名管道 `\\.\pipe\1e9pw-agent`，DACL 只给当前用户，拒绝远程客户端，
//!   第一个实例方式创建（同名管道已存在就报错，防止被抢注）。
//! - Linux：`$XDG_RUNTIME_DIR/1e9pw/agent.sock`，目录 0700、socket 0600；还要求对端 uid 等于本用户。
//! - 对端的进程号和程序路径由系统接口取（Windows `GetNamedPipeClientProcessId`，Linux `SO_PEERCRED`），
//!   不信任对方自报。
//! - 每条消息 4 字节大端长度 + JSON；第一条必须是 `hello`；同一连接上的请求并发处理，响应按 `id` 对应。

use std::sync::Arc;

use pw_proto::codec::{encode_frame, read_frame_async, write_frame_async, FrameError};
use pw_proto::local::{
    AgentMessage, Channel, ClientMessage, Hello, LocalError, LocalErrorCode, Request, Response,
    PROTOCOL_VERSION,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch, Semaphore};

use crate::agent::{Agent, Caller, ChannelGate, ChannelState};
use crate::error::{AgentError, AgentResult};

/// 对端身份（系统取的）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peer {
    /// 进程号
    pub pid: Option<u32>,
    /// 程序路径
    pub exe_path: Option<String>,
    /// 连接建立时的进程启动时间（防进程号重用）
    pub(crate) started_at: Option<u64>,
}

/// 监听器。
pub struct Listener {
    addr: String,
    #[cfg(windows)]
    security: crate::sys::PipeSecurity,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(unix)]
    bound: (std::fs::File, std::path::PathBuf, (u64, u64)),
}

/// 一条连接。
#[cfg(windows)]
pub type Conn = tokio::net::windows::named_pipe::NamedPipeServer;
/// 一条连接。
#[cfg(unix)]
pub type Conn = tokio::net::UnixStream;

#[cfg(unix)]
fn socket_id(p: &std::path::Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let m = p.symlink_metadata()?;
    if !m.file_type().is_socket() || m.uid() != crate::sys::current_uid() {
        return Err(std::io::ErrorKind::AddrInUse.into());
    }
    Ok((m.dev(), m.ino()))
}

impl Listener {
    /// 开始监听（要在 tokio 运行时里调用）。
    pub fn bind(addr: &str) -> AgentResult<Self> {
        #[cfg(windows)]
        {
            let mut security = crate::sys::PipeSecurity::current_user_only()
                .map_err(|e| AgentError::io("准备管道权限", e))?;
            let next = crate::sys::create_pipe(addr, true, &mut security).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    AgentError::new(
                        LocalErrorCode::Io,
                        format!("本机通道 {addr} 已被占用（是不是已有一个 pw agent 在运行？）"),
                    )
                } else {
                    AgentError::io("建本机通道", e)
                }
            })?;
            Ok(Self {
                addr: addr.to_string(),
                security,
                next,
            })
        }
        #[cfg(unix)]
        {
            Self::bind_socket(addr).map_err(|e| AgentError::io("建本机通道", e))
        }
    }

    #[cfg(unix)]
    fn bind_socket(addr: &str) -> std::io::Result<Self> {
        use std::io::ErrorKind;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        use tokio::net::UnixSocket;
        std::os::unix::net::SocketAddr::from_pathname(addr)?;
        let path = std::path::Path::new(addr);
        let dir = path.parent().ok_or(ErrorKind::InvalidInput)?;
        crate::sys::create_private_dir(dir)?;
        let parent = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?;
        let meta = parent.metadata()?;
        if meta.uid() != crate::sys::current_uid() || meta.mode() & 0o077 != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        parent.try_lock().map_err(|_| ErrorKind::AddrInUse)?;
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
                .join(path.file_name().ok_or(ErrorKind::InvalidInput)?)
        };
        #[cfg(not(target_os = "linux"))]
        let path = path.to_owned();
        match socket_id(&path) {
            Ok(old) => {
                let target = rustix::net::SocketAddrUnix::new(&path)?;
                if rustix::net::connect(UnixSocket::new_stream()?, &target)
                    != Err(rustix::io::Errno::CONNREFUSED)
                    || socket_id(&path)? != old
                {
                    return Err(ErrorKind::AddrInUse.into());
                }
                std::fs::remove_file(&path)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = UnixSocket::new_stream()?;
        #[cfg(target_os = "linux")]
        rustix::fs::fchmod(&socket, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR)?;
        socket.bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let inner = socket.listen(64)?;
        let id = socket_id(&path)?;
        parent.unlock()?;
        Ok(Self {
            addr: addr.into(),
            inner,
            bound: (parent, path, id),
        })
    }

    /// 地址。
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// 等下一个连接。
    pub async fn accept(&mut self) -> AgentResult<(Conn, Peer)> {
        #[cfg(windows)]
        {
            self.next
                .connect()
                .await
                .map_err(|e| AgentError::io("等待连接", e))?;
            let fresh = crate::sys::create_pipe(&self.addr, false, &mut self.security)
                .map_err(|e| AgentError::io("建本机通道", e))?;
            let conn = std::mem::replace(&mut self.next, fresh);
            let pid = crate::sys::pipe_client_pid(crate::sys::pipe_handle(&conn));
            let started_at = pid.and_then(crate::sys::process_started_at);
            let exe_path = pid.and_then(crate::sys::process_exe_path);
            Ok((
                conn,
                Peer {
                    pid,
                    exe_path,
                    started_at,
                },
            ))
        }
        #[cfg(unix)]
        {
            loop {
                let (conn, _) = self
                    .inner
                    .accept()
                    .await
                    .map_err(|e| AgentError::io("等待连接", e))?;
                let cred = conn.peer_cred().ok();
                if cred.as_ref().map(|c| c.uid()) != Some(crate::sys::current_uid()) {
                    // 不是本用户的进程（理论上 0600 已挡住），直接断开
                    continue;
                }
                let pid = cred.and_then(|c| c.pid()).map(|p| p as u32);
                let started_at = pid.and_then(crate::sys::process_started_at);
                let exe_path = pid.and_then(crate::sys::process_exe_path);
                return Ok((
                    conn,
                    Peer {
                        pid,
                        exe_path,
                        started_at,
                    },
                ));
            }
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let (_, path, id) = &self.bound;
        if socket_id(path).ok() == Some(*id) {
            let _ = std::fs::remove_file(path);
        }
    }
}

const MAX_MCP: usize = 64;
const MAX_CLI: usize = 32;
const MAX_BROWSER: usize = 8;
const MAX_DESKTOP: usize = 4;
const MAX_SESSIONS: usize = MAX_MCP + MAX_CLI + MAX_BROWSER + MAX_DESKTOP;
const HANDSHAKE_HEADROOM: usize = 8;
const IDLE: std::time::Duration = std::time::Duration::from_secs(120);

struct SessionPool {
    slots: Semaphore,
    full_message: String,
}

impl SessionPool {
    fn new(limit: usize, name: &str, hint: &str) -> Self {
        Self {
            slots: Semaphore::new(limit),
            full_message: format!("{name}数已达上限 {limit}，{hint}"),
        }
    }
}

struct Slots {
    mcp: SessionPool,
    cli: SessionPool,
    browser: SessionPool,
    desktop: SessionPool,
}

impl Slots {
    fn new() -> Self {
        Self {
            mcp: SessionPool::new(MAX_MCP, "MCP 会话", "请关闭闲置的 AI 会话后重试"),
            cli: SessionPool::new(MAX_CLI, "命令行会话", "请等待其他命令完成后重试"),
            browser: SessionPool::new(MAX_BROWSER, "浏览器会话", "请关闭闲置的浏览器会话后重试"),
            desktop: SessionPool::new(MAX_DESKTOP, "桌面会话", "请稍后重试"),
        }
    }
}

/// 一直接受连接并处理。
pub async fn serve(mut listener: Listener, agent: Arc<Agent>) -> AgentResult<()> {
    let mut connections = tokio::task::JoinSet::new();
    let slots = Arc::new(Slots::new());
    loop {
        let (conn, peer) = listener.accept().await?;
        while connections.try_join_next().is_some() {}
        // 会话满了仍要读 hello 区分入口，额外留出处理握手的名额。
        if connections.len() >= MAX_SESSIONS + HANDSHAKE_HEADROOM {
            continue;
        }
        let agent = agent.clone();
        let slots = slots.clone();
        connections.spawn(async move {
            serve_stream(conn, peer, agent, &slots).await;
        });
    }
}

fn protocol_error(id: u64, msg: &str) -> AgentMessage {
    AgentMessage {
        id,
        response: Response::Error(LocalError::new(LocalErrorCode::Protocol, msg)),
    }
}

/// 处理一条连接（任何双向流都行，测试可以用内存管道）。
pub async fn handle_connection<S>(stream: S, peer: Peer, agent: Arc<Agent>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    serve_stream(stream, peer, agent, &Slots::new()).await;
}

pub(crate) fn connection_access(
    agent: &Agent,
    channel: Channel,
    credential: Option<&pw_core::model::SecretString>,
) -> (bool, usize) {
    let managed =
        channel == Channel::Mcp && credential.is_some_and(|value| agent.http.pending.claim(value));
    (managed, if managed { 16 } else { 4 })
}

async fn serve_stream<S>(mut stream: S, peer: Peer, agent: Arc<Agent>, slots: &Slots)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (id, hello) =
        match tokio::time::timeout(IDLE, read_frame_async::<_, ClientMessage>(&mut stream)).await {
            Ok(Ok(Some(ClientMessage {
                id,
                request: Request::Hello(h),
                ..
            }))) => (id, h),
            Ok(Ok(Some(m))) => {
                reject(&mut stream, m.id, "第一条消息必须是 hello").await;
                return;
            }
            Ok(Err(_)) => {
                reject(&mut stream, 0, "消息格式不对").await;
                return;
            }
            _ => return,
        };
    let channel = hello.channel;
    let pool = match channel {
        Channel::Mcp => &slots.mcp,
        Channel::Cli => &slots.cli,
        Channel::Browser => &slots.browser,
        Channel::Desktop => &slots.desktop,
        Channel::Ssh => {
            reject(&mut stream, id, "ssh 渠道只在 agent 内部使用").await;
            return;
        }
    };
    if hello.protocol_version != PROTOCOL_VERSION {
        reject(
            &mut stream,
            id,
            &format!(
                "协议版本不兼容：客户端 {}，agent {PROTOCOL_VERSION}",
                hello.protocol_version
            ),
        )
        .await;
        return;
    }
    let Ok(_session) = pool.slots.try_acquire() else {
        reject(&mut stream, id, &pool.full_message).await;
        return;
    };
    let (managed, limit) = connection_access(&agent, channel, hello.mcp_http_credential.as_ref());
    drop(hello);
    let mut switches = agent.subscribe_channels();
    let gate = ChannelGate::new(channel, &switches.borrow_and_update());
    let reply = AgentMessage {
        id,
        response: Response::Hello(agent.hello_reply()),
    };
    if !matches!(
        tokio::time::timeout(IDLE, write_frame_async(&mut stream, &reply)).await,
        Ok(Ok(()))
    ) {
        return;
    }
    let caller = Caller {
        source: None,
        channel,
        pid: peer.pid,
        exe_path: peer.exe_path,
        started_at: peer.started_at,
    };
    let (mut rd, mut wr) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<AgentMessage>(2);
    let mut requests = tokio::task::JoinSet::new();
    let mut writer_state = switches.clone();
    let writer = tokio::spawn(async move {
        loop {
            // 通知不经过结果队列，优先于所有尚未开始的帧。
            let next = tokio::select! {
                biased;
                changed = writer_state.wait_for(|st| gate.retired(st)) => {
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                msg = rx.recv() => msg,
            };
            let Some(m) = next else { return };
            let write = write_response(&mut wr, m, gate, &writer_state);
            match tokio::time::timeout(IDLE, write).await {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => break,
                _ => return, // 半帧不能再拼接通知
            }
        }
        drop(rx);
        let _ =
            tokio::time::timeout(IDLE, write_frame_async(&mut wr, &close_notice(channel))).await;
    });
    {
        // 读帧交给单独的任务：select 里切开关、等任务时不会取消读到一半的帧
        let (frame_tx, mut frames) = mpsc::channel::<Incoming>(1);
        let _reader = AbortOnDrop(tokio::spawn(async move {
            loop {
                let ev =
                    match tokio::time::timeout(IDLE, read_frame_async::<_, ClientMessage>(&mut rd))
                        .await
                    {
                        Ok(Ok(Some(m))) => Incoming::Msg(Box::new(m)),
                        Ok(Ok(None)) => Incoming::Closed,
                        Ok(Err(_)) => Incoming::Malformed,
                        Err(_) => Incoming::Idle,
                    };
                let last = !matches!(ev, Incoming::Msg(_));
                if frame_tx.send(ev).await.is_err() || last {
                    break;
                }
            }
        }));
        loop {
            while requests.try_join_next().is_some() {}
            let ev = tokio::select! {
                _ = tx.closed() => {
                    if gate.retired(&switches.borrow()) {
                        requests.detach_all();
                        break;
                    }
                    return;
                }
                changed = switches.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    if !gate.retired(&switches.borrow_and_update()) {
                        continue;
                    }
                    // 已开始的远端操作继续收尾，writer 独立发出通知。
                    requests.detach_all();
                    break;
                }
                _ = requests.join_next(), if requests.len() >= limit => continue,
                ev = frames.recv(), if requests.len() < limit => ev,
            };
            match ev {
                Some(Incoming::Msg(mut m)) => {
                    let agent = agent.clone();
                    let tx = tx.clone();
                    let caller = if managed {
                        caller.clone().with_http_client(m.mcp_http_client.take())
                    } else {
                        caller.clone()
                    };
                    requests.spawn(async move {
                        let response = agent.handle_on(&caller, m.request, gate).await;
                        let _ = tx.send(AgentMessage { id: m.id, response }).await;
                    });
                }
                Some(Incoming::Idle) => return,
                Some(Incoming::Closed) | None => break,
                Some(Incoming::Malformed) => {
                    let _ = tx.send(protocol_error(0, "消息格式不对")).await;
                    break;
                }
            }
        }
    }
    while requests.join_next().await.is_some() {}
    drop(tx);
    let _ = writer.await;
}

/// 在第一笔实际写入时复核代次。阻塞时释放 watch 读锁，重试时再查。
/// 已写入部分字节就只能写完这一帧或直接断流。返回 false 表示应改发关闭通知。
async fn write_response<W: AsyncWrite + Unpin>(
    wr: &mut W,
    msg: AgentMessage,
    gate: ChannelGate,
    state: &watch::Receiver<ChannelState>,
) -> Result<bool, FrameError> {
    use std::{future::poll_fn, pin::Pin, task::Poll};

    let frame = encode_frame(&msg)?;
    let first = poll_fn(|cx| {
        let current = state.borrow();
        if gate.retired(&current) {
            return Poll::Ready(None);
        }
        Pin::new(&mut *wr).poll_write(cx, &frame).map(Some)
    })
    .await;
    let Some(n) = first else {
        return Ok(false);
    };
    let n = n?;
    if n == 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
    }
    wr.write_all(&frame[n..]).await?;
    wr.flush().await?;
    Ok(true)
}

async fn reject<S: AsyncWrite + Unpin>(stream: &mut S, id: u64, message: &str) {
    let _ = tokio::time::timeout(
        IDLE,
        write_frame_async(stream, &protocol_error(id, message)),
    )
    .await;
}

fn close_notice(channel: Channel) -> AgentMessage {
    AgentMessage {
        id: 0,
        response: crate::policy::disabled_after_error(channel).into_response(),
    }
}

/// 读帧任务交给连接循环的事件。
enum Incoming {
    Msg(Box<ClientMessage>),
    Closed,
    Malformed,
    Idle,
}

/// 连接结束时停掉读帧任务。
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 同步客户端（桌面程序用标准库打开命名管道）在发送任何数据前核对：管道服务端进程属于当前用户。
/// 管道名在整台机器上共享，别的用户可以抢先建同名管道冒充 agent，骗走主密码和额外密钥。
#[cfg(windows)]
pub fn verify_pipe_server(pipe: &impl std::os::windows::io::AsRawHandle) -> std::io::Result<()> {
    crate::sys::check_pipe_server(pipe)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))
}

/// 同步客户端在发送任何数据前核对：Unix socket 对端是当前用户。
#[cfg(unix)]
pub fn verify_socket_peer(sock: &impl std::os::fd::AsFd) -> std::io::Result<()> {
    if crate::sys::socket_peer_uid(sock)? != crate::sys::current_uid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "本机通道用户不匹配",
        ));
    }
    Ok(())
}

/// 本机通道客户端（命令行、桌面程序、测试共用）。
pub struct Client {
    rd: tokio::io::ReadHalf<ClientStream>,
    wr: tokio::io::WriteHalf<ClientStream>,
    next_id: u64,
}

#[cfg(windows)]
type ClientStream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type ClientStream = tokio::net::UnixStream;

/// 建立一次本机连接并核验对端用户，握手及管道繁忙时的重试由调用方负责。
pub async fn connect_stream(addr: &str) -> std::io::Result<ClientStream> {
    #[cfg(windows)]
    {
        if !addr.starts_with(r"\\.\pipe\") || addr.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "需要本机命名管道地址",
            ));
        }
        let stream = tokio::net::windows::named_pipe::ClientOptions::new().open(addr)?;
        crate::sys::check_pipe_server(&stream)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))?;
        Ok(stream)
    }
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(addr).await?;
        if stream.peer_cred()?.uid() != crate::sys::current_uid() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "本机通道用户不匹配",
            ));
        }
        Ok(stream)
    }
}

impl Client {
    /// 连接并握手。
    pub async fn connect(addr: &str, channel: Channel) -> AgentResult<(Self, Response)> {
        #[cfg(windows)]
        let stream = {
            let mut tries = 0;
            loop {
                match connect_stream(addr).await {
                    Ok(c) => break c,
                    // ERROR_PIPE_BUSY：所有实例都忙，稍等重试
                    Err(e) if e.raw_os_error() == Some(231) && tries < 50 => {
                        tries += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                        return Err(AgentError::invalid("需要本机命名管道地址"));
                    }
                    Err(e) => return Err(AgentError::io("连接本机通道", e)),
                }
            }
        };
        #[cfg(unix)]
        let stream = connect_stream(addr).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => AgentError::invalid("本机通道用户不匹配"),
            _ => AgentError::io("连接本机通道", e),
        })?;
        let (rd, wr) = tokio::io::split(stream);
        let mut c = Self { rd, wr, next_id: 1 };
        let hello = c
            .call(Request::Hello(Hello {
                mcp_http_credential: None,
                channel,
                client_version: crate::VERSION.into(),
                protocol_version: PROTOCOL_VERSION,
            }))
            .await?;
        Ok((c, hello))
    }

    /// 发一个请求，等它的响应（本客户端一次只发一个）。
    pub async fn call(&mut self, request: Request) -> AgentResult<Response> {
        let id = self.next_id;
        self.next_id += 1;
        write_frame_async(
            &mut self.wr,
            &ClientMessage {
                mcp_http_client: None,
                id,
                request,
            },
        )
        .await
        .map_err(|_| AgentError::new(LocalErrorCode::Io, "写本机通道失败"))?;
        loop {
            let m: AgentMessage = read_frame_async(&mut self.rd)
                .await
                .map_err(|_| AgentError::new(LocalErrorCode::Protocol, "读本机通道失败"))?
                .ok_or_else(|| AgentError::new(LocalErrorCode::Io, "agent 断开了连接"))?;
            if m.id == id || m.id == 0 {
                return Ok(m.response);
            }
        }
    }
}
