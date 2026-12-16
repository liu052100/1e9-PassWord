//! 连本机通道（Windows 命名管道 / Linux Unix socket），发 `hello`，按 `id` 收发请求。
//!
//! 一条连接上可以并发多个请求（MCP 会并发调用工具）：写入串行，读由后台任务按 `id` 分发。

use pw_core::model::SecretString;
use pw_proto::codec::{read_frame_async, write_frame_async, FrameError};
use pw_proto::local::{
    AgentMessage, Channel, ClientMessage, DeniedReason, Hello, HelloReply, LocalError,
    LocalErrorCode, Request, Response, PROTOCOL_VERSION,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, WriteHalf};
use tokio::sync::{oneshot, Mutex, Notify};
use tokio_util::sync::CancellationToken;

/// 覆盖本机通道地址（两个平台都认；和 pw-agent 一致）。
pub const ENV_PIPE: &str = "PW_PIPE_NAME";
/// Linux 上覆盖 socket 路径（优先于 `PW_PIPE_NAME`）。
pub const ENV_SOCK: &str = "PW_AGENT_SOCK";
/// 设为 `0` 时不自动拉起 agent（测试用）。
pub const ENV_AUTOSTART: &str = "PW_AGENT_AUTOSTART";

/// 本机通道连接需要的读写能力。
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// 连接出错。
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// agent 没在运行（管道 / socket 不存在或拒绝连接）
    #[error("pw agent 没有运行（{0}）")]
    NotRunning(std::io::Error),
    /// 读写出错
    #[error("和 pw agent 通信失败：{0}")]
    Io(#[from] std::io::Error),
    /// 帧错误
    #[error("和 pw agent 通信失败：{0}")]
    Frame(#[from] FrameError),
    /// 协议不对
    #[error("pw agent 握手失败：{0}")]
    Protocol(String),
    /// agent 断开
    #[error("pw agent 断开了连接")]
    Closed,
}

/// 本机通道地址：Linux 先看 `PW_AGENT_SOCK`，再看 `PW_PIPE_NAME`，最后用平台默认值。
pub fn channel_address() -> String {
    #[cfg(unix)]
    if let Some(v) = std::env::var_os(ENV_SOCK).filter(|v| !v.is_empty()) {
        return v.to_string_lossy().into_owned();
    }
    if let Some(v) = std::env::var_os(ENV_PIPE).filter(|v| !v.is_empty()) {
        return v.to_string_lossy().into_owned();
    }
    default_channel_address()
}

/// 平台默认地址（和 agent 用同一个函数，保证一致）。
pub fn default_channel_address() -> String {
    pw_agent::paths::default_channel_address()
}

fn is_not_running(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(e.kind(), NotFound | ConnectionRefused | AddrNotAvailable)
}

/// 打开到 agent 的原始连接（不发 hello）。
pub async fn connect_raw(addr: &str) -> Result<Box<dyn Stream>, ClientError> {
    #[cfg(windows)]
    {
        const ERROR_PIPE_BUSY: i32 = 231;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match pw_agent::ipc::connect_stream(addr).await {
                Ok(c) => return Ok(Box::new(c)),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    if tokio::time::Instant::now() > deadline {
                        return Err(ClientError::Io(e));
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) if is_not_running(&e) => return Err(ClientError::NotRunning(e)),
                Err(e) => return Err(ClientError::Io(e)),
            }
        }
    }
    #[cfg(unix)]
    {
        match pw_agent::ipc::connect_stream(addr).await {
            Ok(s) => Ok(Box::new(s)),
            Err(e) if is_not_running(&e) => Err(ClientError::NotRunning(e)),
            Err(e) => Err(ClientError::Io(e)),
        }
    }
}

/// 等响应的请求；`None` = 连接已断开（读任务退出时原子地标记并清空，之后不能再登记）。
type Pending = Arc<StdMutex<Option<HashMap<u64, oneshot::Sender<Response>>>>>;

/// 建连 + 握手的总时限（agent 接受连接却迟迟不回 hello 时不能卡住所有请求）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 本渠道被桌面程序关掉的信号（agent 断开前发来的通知，或请求被以“渠道已关闭”拒绝）。
#[derive(Default)]
struct DisabledSignal {
    set: AtomicBool,
    notify: Notify,
}

impl DisabledSignal {
    fn fire(&self) {
        self.set.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.set.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

fn is_channel_disabled(r: &Response) -> bool {
    matches!(r, Response::Denied(d) if d.reason == DeniedReason::ChannelDisabled)
}

/// 一条已握手的底层连接。
struct Conn {
    writer: Mutex<WriteHalf<Box<dyn Stream>>>,
    pending: Pending,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Conn {
    /// agent 已关掉这条连接（读任务已结束）。
    fn is_closed(&self) -> bool {
        self.pending.lock().unwrap().is_none() || self.reader.is_finished()
    }
}

/// 一次请求失败发生在哪一步：决定能不能安全重发（和桌面程序同一规则）。
enum SendError {
    /// 请求帧没写成功，agent 没收到完整请求，可以重连后重发
    NotSent(ClientError),
    /// 请求已经发出，之后连接断了，不能重发（请求可能已经执行）
    AfterSent(ClientError),
}

/// 到 agent 的连接。
///
/// agent 会关掉空闲 120 秒的连接；`pw mcp` 这类长期进程下次调用时自动重连（必要时拉起 agent）。
/// 只在请求确定没发出去时重连重发，已发出的请求断线只报错、不重发，避免新建 / 修改执行两次。
pub struct AgentClient {
    /// 重连用的地址；`None` = 外部给的连接，不重连
    addr: Option<String>,
    channel: Channel,
    conn: Mutex<Arc<Conn>>,
    next_id: AtomicU64,
    disabled: Arc<DisabledSignal>,
    /// agent 对 hello 的回复（第一次连接时的）
    pub hello: HelloReply,
}

impl std::fmt::Debug for AgentClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentClient")
            .field("hello", &self.hello)
            .finish()
    }
}

/// 在已有连接上握手。
async fn handshake_conn(
    stream: Box<dyn Stream>,
    channel: Channel,
    disabled: Arc<DisabledSignal>,
    managed: Option<(SecretString, CancellationToken)>,
) -> Result<(Conn, HelloReply), ClientError> {
    let (mut rd, mut wr) = tokio::io::split(stream);
    let (credential, closed) = managed.unzip();
    let hello = ClientMessage {
        mcp_http_client: None,
        id: 0,
        request: Request::Hello(Hello {
            mcp_http_credential: credential,
            channel,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: PROTOCOL_VERSION,
        }),
    };
    write_frame_async(&mut wr, &hello).await?;
    drop(hello);
    let reply = read_frame_async::<_, AgentMessage>(&mut rd)
        .await?
        .ok_or(ClientError::Closed)?;
    let hello = match reply.response {
        Response::Hello(h) => h,
        Response::Error(e) => return Err(ClientError::Protocol(e.to_string())),
        other => {
            return Err(ClientError::Protocol(format!(
                "hello 收到了意外的响应 {}",
                response_name(&other)
            )))
        }
    };
    if hello.protocol_version != PROTOCOL_VERSION {
        return Err(ClientError::Protocol(format!(
            "agent 协议 v{}，本程序 v{}，请把两边升级到同一版本",
            hello.protocol_version, PROTOCOL_VERSION
        )));
    }
    let pending: Pending = Arc::new(StdMutex::new(Some(HashMap::new())));
    let p2 = pending.clone();
    let reader = tokio::spawn(async move {
        while let Ok(Some(m)) = read_frame_async::<_, AgentMessage>(&mut rd).await {
            if m.id == 0 && is_channel_disabled(&m.response) {
                disabled.fire();
                continue;
            }
            let tx = p2.lock().unwrap().as_mut().and_then(|t| t.remove(&m.id));
            if let Some(tx) = tx {
                let _ = tx.send(m.response);
            }
        }
        // 断开：丢掉所有等待者（request() 会得到 Closed），并标记之后不能再登记
        *p2.lock().unwrap() = None;
        if let Some(closed) = closed {
            closed.cancel();
        }
    });
    Ok((
        Conn {
            writer: Mutex::new(wr),
            pending,
            reader,
        },
        hello,
    ))
}

/// 连接并握手。
async fn open_conn(
    addr: &str,
    channel: Channel,
    disabled: Arc<DisabledSignal>,
) -> Result<(Conn, HelloReply), ClientError> {
    let stream = connect_raw(addr).await?;
    handshake_conn(stream, channel, disabled, None).await
}

/// 同一个计时器覆盖等锁、建连、拉起和最后一次握手。
pub(crate) async fn connect_timeout<T>(
    op: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    connect_until(tokio::time::Instant::now() + CONNECT_TIMEOUT, op).await
}

async fn connect_until<T>(
    deadline: tokio::time::Instant,
    op: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    tokio::time::timeout_at(deadline, op).await.map_err(|_| {
        ClientError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "等待 pw agent 建连或握手超时",
        ))
    })?
}

async fn open_or_start(
    addr: &str,
    channel: Channel,
    disabled: &Arc<DisabledSignal>,
    launch: Option<impl std::future::Future<Output = std::io::Result<()>>>,
) -> Result<(Conn, HelloReply), ClientError> {
    match (open_conn(addr, channel, disabled.clone()).await, launch) {
        (Err(ClientError::NotRunning(_)), Some(start)) => {
            start.await.map_err(ClientError::NotRunning)?;
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                match open_conn(addr, channel, disabled.clone()).await {
                    Err(ClientError::NotRunning(_)) => continue,
                    other => return other,
                }
            }
        }
        (other, _) => other,
    }
}

impl AgentClient {
    fn from_parts(
        addr: Option<String>,
        channel: Channel,
        conn: Conn,
        hello: HelloReply,
        disabled: Arc<DisabledSignal>,
    ) -> Self {
        Self {
            addr,
            channel,
            conn: Mutex::new(Arc::new(conn)),
            next_id: AtomicU64::new(1),
            disabled,
            hello,
        }
    }

    /// 连接并握手（断线后会按同一地址重连）。
    pub async fn connect(addr: &str, channel: Channel) -> Result<Self, ClientError> {
        let disabled = Arc::<DisabledSignal>::default();
        let (conn, hello) = connect_timeout(open_conn(addr, channel, disabled.clone())).await?;
        Ok(Self::from_parts(
            Some(addr.to_string()),
            channel,
            conn,
            hello,
            disabled,
        ))
    }

    /// 托管进程的一次性凭据不可重放，断线后由 agent 重新启动。
    pub(crate) async fn managed_http(
        credential: SecretString,
        closed: CancellationToken,
    ) -> Result<Self, ClientError> {
        let disabled = Arc::<DisabledSignal>::default();
        let (conn, hello) = connect_timeout(async {
            let stream = connect_raw(&channel_address()).await?;
            handshake_conn(
                stream,
                Channel::Mcp,
                disabled.clone(),
                Some((credential, closed)),
            )
            .await
        })
        .await?;
        Ok(Self::from_parts(None, Channel::Mcp, conn, hello, disabled))
    }

    /// 在已有连接上握手（这条连接断了就不再重连）。
    pub async fn handshake(stream: Box<dyn Stream>, channel: Channel) -> Result<Self, ClientError> {
        let disabled = Arc::<DisabledSignal>::default();
        let (conn, hello) =
            connect_timeout(handshake_conn(stream, channel, disabled.clone(), None)).await?;
        Ok(Self::from_parts(None, channel, conn, hello, disabled))
    }

    /// 等到本渠道被桌面程序关掉（`pw mcp` 用它在被关掉时退出、释放内存）。
    pub async fn channel_disabled(&self) {
        self.disabled.wait().await
    }

    /// 只替换已关闭或写失败的那一条，其他并发请求复用新连接。
    async fn live_conn(&self, failed: Option<&Arc<Conn>>) -> Result<Arc<Conn>, ClientError> {
        let mut guard = self.conn.lock().await;
        if let Some(addr) = &self.addr {
            if guard.is_closed() || failed.is_some_and(|old| Arc::ptr_eq(&guard, old)) {
                let (conn, _) = open_or_start(
                    addr,
                    self.channel,
                    &self.disabled,
                    autostart_enabled().then(crate::agent_cmd::spawn_detached),
                )
                .await?;
                *guard = Arc::new(conn);
            }
        }
        Ok(guard.clone())
    }

    async fn send_on(&self, conn: &Conn, request: Request) -> Result<Response, SendError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match conn.pending.lock().unwrap().as_mut() {
            Some(t) => {
                t.insert(id, tx);
            }
            // 读任务已退出：请求没发出去
            None => return Err(SendError::NotSent(ClientError::Closed)),
        }
        let msg = ClientMessage {
            mcp_http_client: crate::mcp::HTTP_CLIENT.try_with(Clone::clone).ok(),
            id,
            request,
        };
        {
            let mut w = conn.writer.lock().await;
            if let Err(e) = write_frame_async(&mut *w, &msg).await {
                if let Some(t) = conn.pending.lock().unwrap().as_mut() {
                    t.remove(&id);
                }
                return Err(SendError::NotSent(e.into()));
            }
        }
        rx.await
            .map_err(|_| SendError::AfterSent(ClientError::Closed))
    }

    pub(crate) fn disabled(&self) -> bool {
        self.disabled.set.load(Ordering::SeqCst)
    }

    /// 发一个请求，等它的响应。
    pub async fn request(&self, request: Request) -> Result<Response, ClientError> {
        let r = self.request_inner(request).await;
        if matches!(&r, Ok(resp) if is_channel_disabled(resp))
            || matches!(&r, Ok(Response::Status(st)) if self.channel == Channel::Mcp && !st.channels.mcp)
        {
            self.disabled.fire();
        }
        r
    }

    async fn request_inner(&self, request: Request) -> Result<Response, ClientError> {
        let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
        let conn = connect_until(deadline, self.live_conn(None)).await?;
        let retry = self.addr.as_ref().map(|_| request.clone());
        match self.send_on(&conn, request).await {
            Ok(r) => Ok(r),
            Err(SendError::AfterSent(e)) => Err(e),
            Err(SendError::NotSent(e)) => match retry {
                Some(request) => {
                    let conn = connect_until(deadline, self.live_conn(Some(&conn))).await?;
                    self.send_on(&conn, request).await.map_err(|e| match e {
                        SendError::NotSent(e) | SendError::AfterSent(e) => e,
                    })
                }
                _ => Err(e),
            },
        }
    }
}

/// 响应的 `type` 名（日志 / 报错用）。
pub fn response_name(r: &Response) -> String {
    serde_json::to_value(r)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_else(|| "?".into())
}

/// 把非预期的响应变成错误。
pub fn unexpected(r: Response) -> LocalError {
    match r {
        Response::Error(e) => e,
        other => LocalError::new(
            LocalErrorCode::Protocol,
            format!("agent 返回了意外的响应 {}", response_name(&other)),
        ),
    }
}

/// 是否允许自动拉起 agent。
pub fn autostart_enabled() -> bool {
    std::env::var(ENV_AUTOSTART)
        .map(|v| v != "0")
        .unwrap_or(true)
}

/// 连接；agent 没运行且允许时，先 `pw agent --detach` 拉起，再等它就绪（最多 10 秒）。
pub async fn connect_or_spawn(channel: Channel) -> Result<AgentClient, ClientError> {
    let addr = channel_address();
    let disabled = Arc::<DisabledSignal>::default();
    let (conn, hello) = connect_timeout(open_or_start(
        &addr,
        channel,
        &disabled,
        autostart_enabled().then(crate::agent_cmd::spawn_detached),
    ))
    .await?;
    Ok(AgentClient::from_parts(
        Some(addr),
        channel,
        conn,
        hello,
        disabled,
    ))
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn invalid_pipe_address_is_rejected_before_autostart() {
    assert!(matches!(
        connect_raw("invalid").await,
        Err(ClientError::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput
    ));
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;

    /// 假 agent：按顺序接受连接。
    struct FakeAgent {
        addr: String,
        #[cfg(windows)]
        next: tokio::net::windows::named_pipe::NamedPipeServer,
        #[cfg(unix)]
        listener: tokio::net::UnixListener,
    }

    impl FakeAgent {
        fn new(tag: &str) -> Self {
            #[cfg(windows)]
            {
                let addr = format!(
                    r"\\.\pipe\1e9pw-test-reconnect-{tag}-{}",
                    std::process::id()
                );
                let next = tokio::net::windows::named_pipe::ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(&addr)
                    .unwrap();
                Self { addr, next }
            }
            #[cfg(unix)]
            {
                let addr = std::env::temp_dir()
                    .join(format!(
                        "1e9pw-test-reconnect-{tag}-{}.sock",
                        std::process::id()
                    ))
                    .to_string_lossy()
                    .into_owned();
                let _ = std::fs::remove_file(&addr);
                let listener = tokio::net::UnixListener::bind(&addr).unwrap();
                Self { addr, listener }
            }
        }

        async fn accept(&mut self) -> Box<dyn Stream> {
            #[cfg(windows)]
            {
                self.next.connect().await.unwrap();
                let fresh = tokio::net::windows::named_pipe::ServerOptions::new()
                    .create(&self.addr)
                    .unwrap();
                Box::new(std::mem::replace(&mut self.next, fresh))
            }
            #[cfg(unix)]
            {
                Box::new(self.listener.accept().await.unwrap().0)
            }
        }

        /// 接受一条连接并回 hello。
        async fn accept_hello(&mut self) -> Box<dyn Stream> {
            let mut s = self.accept().await;
            reply_hello(&mut s).await;
            s
        }
    }

    async fn reply_hello(mut s: impl Stream) {
        let m: ClientMessage = read_frame_async(&mut s).await.unwrap().unwrap();
        assert!(matches!(m.request, Request::Hello(_)));
        let reply = AgentMessage {
            id: m.id,
            response: Response::Hello(HelloReply {
                agent_version: "test".into(),
                protocol_version: PROTOCOL_VERSION,
                initialized: true,
                locked: false,
            }),
        };
        write_frame_async(&mut s, &reply).await.unwrap();
    }

    async fn wait_closed(c: &AgentClient) {
        for _ in 0..200 {
            if c.conn.lock().await.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("客户端没发现连接已断");
    }

    #[tokio::test]
    async fn reconnects_after_agent_closes_idle_connection() {
        let mut agent = FakeAgent::new("idle");
        let addr = agent.addr.clone();
        let server = tokio::spawn(async move {
            // 第一条连接：握手后像空闲超时那样直接关掉
            drop(agent.accept_hello().await);
            // 第二条连接：正常应答
            let mut s = agent.accept_hello().await;
            let m: ClientMessage = read_frame_async(&mut s).await.unwrap().unwrap();
            assert_eq!(m.request, Request::Lock);
            write_frame_async(
                &mut s,
                &AgentMessage {
                    id: m.id,
                    response: Response::Ok,
                },
            )
            .await
            .unwrap();
        });
        let client = AgentClient::connect(&addr, Channel::Mcp).await.unwrap();
        wait_closed(&client).await;
        assert_eq!(client.request(Request::Lock).await.unwrap(), Response::Ok);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn disabled_notice_wakes_waiter_and_is_not_taken_as_a_response() {
        let mut agent = FakeAgent::new("disabled");
        let addr = agent.addr.clone();
        let server = tokio::spawn(async move {
            let mut s = agent.accept_hello().await;
            // 桌面程序关掉了这个渠道：agent 先发 id 0 的通知再断开
            let notice = AgentMessage {
                id: 0,
                response: Response::Denied(pw_proto::local::Denied {
                    reason: DeniedReason::ChannelDisabled,
                    message: "MCP 已关闭".into(),
                }),
            };
            write_frame_async(&mut s, &notice).await.unwrap();
            drop(s);
        });
        let client = AgentClient::connect(&addr, Channel::Mcp).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), client.channel_disabled())
            .await
            .expect("应收到渠道关闭通知");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn request_already_sent_is_not_resent() {
        let mut agent = FakeAgent::new("sent");
        let addr = agent.addr.clone();
        let (seen_tx, seen_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut s = agent.accept_hello().await;
            // 收到请求后不回就断开：请求可能已执行，客户端不能重发
            let m: ClientMessage = read_frame_async(&mut s).await.unwrap().unwrap();
            assert_eq!(m.request, Request::Lock);
            drop(s);
            let _ = seen_tx.send(());
            tokio::time::timeout(Duration::from_millis(500), agent.accept())
                .await
                .is_err()
        });
        let client = AgentClient::connect(&addr, Channel::Mcp).await.unwrap();
        assert!(matches!(
            client.request(Request::Lock).await,
            Err(ClientError::Closed)
        ));
        seen_rx.await.unwrap();
        assert!(server.await.unwrap(), "断线后不应该重连重发");
    }

    #[tokio::test]
    async fn update_reads_status_even_when_cli_is_disabled() {
        let mut agent = FakeAgent::new("update");
        let addr = agent.addr.clone();
        let reply = async {
            let mut stream = agent.accept_hello().await;
            let req: ClientMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
            assert_eq!(req.request, Request::Status);
            let status = serde_json::from_value(serde_json::json!({
                "agent_version": "test", "initialized": true, "locked": true,
                "mode": "sync", "server_url": "https://vault.example.com",
                "channels": {"cli": false, "mcp": false}
            }))
            .unwrap();
            write_frame_async(
                &mut stream,
                &AgentMessage {
                    id: req.id,
                    response: Response::Status(status),
                },
            )
            .await
            .unwrap();
        };
        let (mirror, ()) = tokio::join!(crate::commands::update_mirror(&addr), reply);
        assert_eq!(mirror.as_deref(), Some("https://vault.example.com"));
    }

    #[tokio::test]
    async fn mcp_rechecks_status_after_disconnect_without_notice() {
        let mut agent = FakeAgent::new("recheck");
        let addr = agent.addr.clone();
        let (client, stream) = tokio::join!(
            AgentClient::connect(&addr, Channel::Mcp),
            agent.accept_hello()
        );
        let client = client.unwrap();
        drop(stream);
        wait_closed(&client).await;

        // 只跳过定时器。真实管道的握手用正常时钟。
        tokio::time::pause();
        let check = crate::mcp::wait_for_disabled(&client);
        tokio::pin!(check);
        tokio::select! {
            _ = &mut check => panic!("断线不能当成入口关闭"),
            _ = tokio::time::sleep(Duration::from_secs(59)) => {}
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::time::resume();
        let reply = async {
            let mut stream = agent.accept_hello().await;
            let req: ClientMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
            assert_eq!(req.request, Request::Status);
            let status = serde_json::from_value(serde_json::json!({
                "agent_version": "test", "initialized": true, "locked": false,
                "channels": {"cli": true, "mcp": false}
            }))
            .unwrap();
            write_frame_async(
                &mut stream,
                &AgentMessage {
                    id: req.id,
                    response: Response::Status(status),
                },
            )
            .await
            .unwrap();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(check, reply);
        })
        .await
        .unwrap();
        assert!(client.disabled());
    }

    fn timed_out<T>(r: Result<T, ClientError>) -> bool {
        matches!(r, Err(ClientError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut)
    }

    #[tokio::test(start_paused = true)]
    async fn handshake_timeout_and_concurrent_waiters_share_limit() {
        let (stream, _silent) = tokio::io::duplex(1024);
        let started = tokio::time::Instant::now();
        assert!(timed_out(
            AgentClient::handshake(Box::new(stream), Channel::Mcp).await
        ));
        assert_eq!(started.elapsed(), CONNECT_TIMEOUT);
        let (stream, mut server) = tokio::io::duplex(1024);
        let (client, _) = tokio::join!(
            AgentClient::handshake(Box::new(stream), Channel::Mcp),
            reply_hello(&mut server)
        );
        let client = client.unwrap();
        let _lock = client.conn.lock().await;
        let started = tokio::time::Instant::now();
        let (a, b) = tokio::join!(
            client.request(Request::Status),
            client.request(Request::Lock)
        );
        assert!(timed_out(a) && timed_out(b));
        assert_eq!(started.elapsed(), CONNECT_TIMEOUT);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn half_closed_external_stream_does_not_send_or_reconnect() {
        let (c, mut s) = tokio::net::UnixStream::pair().unwrap();
        let (client, _) = tokio::join!(AgentClient::handshake(Box::new(c), Channel::Mcp), async {
            reply_hello(&mut s).await;
            tokio::io::AsyncWriteExt::shutdown(&mut s).await.unwrap();
        });
        let client = client.unwrap();
        wait_closed(&client).await;
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), client.request(Request::Lock)).await,
            Ok(Err(ClientError::Closed))
        ));
        drop(client);
        assert!(read_frame_async::<_, ClientMessage>(&mut s)
            .await
            .unwrap()
            .is_none());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn stalled_start_and_last_hello_use_one_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sock");
        let addr = path.to_str().unwrap();
        let disabled = Arc::new(DisabledSignal::default());
        let r = connect_timeout(open_or_start(
            addr,
            Channel::Mcp,
            &disabled,
            Some(std::future::pending()),
        ))
        .await;
        assert!(timed_out(r));
        let start = tokio::time::Instant::now();
        let (seen, mut received) = oneshot::channel();
        let launch = async {
            tokio::time::sleep(Duration::from_secs(9)).await;
            let listener = tokio::net::UnixListener::bind(addr)?;
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let msg: ClientMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
                assert!(matches!(msg.request, Request::Hello(_)));
                seen.send(()).unwrap();
                std::future::pending::<()>().await;
            });
            Ok(())
        };
        assert!(timed_out(
            connect_timeout(open_or_start(addr, Channel::Mcp, &disabled, Some(launch))).await
        ));
        received.try_recv().expect("末次连接应已发出 hello");
        assert_eq!(start.elapsed(), CONNECT_TIMEOUT);
    }
}
