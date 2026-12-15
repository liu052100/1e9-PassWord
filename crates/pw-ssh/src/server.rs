//! 监听与连接处理。

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::proto::{self, Request, Response};
use crate::{keys, Caller, Error, ListenAddr, SignRequest, SshAgentConfig, SshKeySource};

/// 已经绑定好地址的 SSH 代理。丢弃时关闭监听（Unix socket 文件一并删除）。
pub struct SshAgent {
    addr: ListenAddr,
    max_connections: usize,
    allow_rsa_sha1: bool,
    listener: Listener,
}

impl std::fmt::Debug for SshAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshAgent")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl SshAgent {
    /// 绑定地址。地址被占用返回 [`Error::AddressInUse`]。必须在 tokio 运行时里调用。
    pub fn bind(config: &SshAgentConfig) -> Result<Self, Error> {
        let listener = Listener::bind(&config.listen)?;
        Ok(Self {
            addr: config.listen.clone(),
            max_connections: config.max_connections.max(1),
            allow_rsa_sha1: config.allow_rsa_sha1,
            listener,
        })
    }

    /// 监听地址。
    pub fn addr(&self) -> &ListenAddr {
        &self.addr
    }

    /// 开始服务，直到返回的 future 被丢弃（此时所有连接一起断开）或监听出现无法恢复的错误。
    pub async fn run(mut self, source: Arc<dyn SshKeySource>) -> Result<(), Error> {
        let mut tasks = JoinSet::new();
        loop {
            while tasks.try_join_next().is_some() {}
            if tasks.len() >= self.max_connections {
                tasks.join_next().await;
            }
            match self.listener.accept().await {
                Ok(Some((conn, caller))) => {
                    tasks.spawn(serve_connection(
                        conn,
                        caller,
                        source.clone(),
                        self.allow_rsa_sha1,
                    ));
                }
                // 可恢复的错误（对方连上就断开、文件句柄暂时不够等）：稍等再接。
                Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(e) => return Err(e),
            }
        }
    }
}

const IO_TIMEOUT: Duration = Duration::from_secs(120);

/// 一问一答，读写各自计时，确认与签名不占用读写时限。
pub(crate) async fn serve_connection<S>(
    mut conn: S,
    caller: Caller,
    source: Arc<dyn SshKeySource>,
    allow_rsa_sha1: bool,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let Ok(Ok(Some(body))) = timeout(IO_TIMEOUT, proto::read_message(&mut conn)).await else {
            return;
        };
        let request = match proto::parse_request(&Zeroizing::new(body)) {
            Ok(r) => r,
            Err(_) => return,
        };
        let frame = proto::encode_response(
            &respond(request, &caller, source.as_ref(), allow_rsa_sha1).await,
        );
        if !matches!(
            timeout(IO_TIMEOUT, conn.write_all(&frame)).await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}

/// 一条请求的回复。
pub(crate) async fn respond(
    request: Request,
    caller: &Caller,
    source: &dyn SshKeySource,
    allow_rsa_sha1: bool,
) -> Response {
    match request {
        Request::RequestIdentities => match timeout(IO_TIMEOUT, source.identities(caller)).await {
            Ok(Ok(ids)) => Response::Identities(ids),
            _ => Response::Identities(vec![]),
        },
        Request::Sign {
            key_blob,
            data,
            flags,
        } => {
            let data = Zeroizing::new(data);
            // 在取私钥和弹确认框之前拒绝，签名时还会按实际钥匙类型检查。
            if !allow_rsa_sha1
                && keys::rsa_hash(flags).is_none()
                && proto::Reader::new(&key_blob).string() == Ok(b"ssh-rsa".as_slice())
            {
                return Response::Failure;
            }
            let req = SignRequest {
                purpose: proto::sign_purpose(&data),
                key_blob,
                flags,
                caller: caller.clone(),
            };
            let Ok(Ok(private_key)) = timeout(IO_TIMEOUT, source.private_key(&req)).await else {
                return Response::Failure;
            };
            // RSA 签名比较费 CPU，放到阻塞线程池，不卡住其他连接。
            let signed = tokio::task::spawn_blocking(move || {
                keys::sign_with_policy(
                    private_key.expose(),
                    &req.key_blob,
                    &data,
                    req.flags,
                    allow_rsa_sha1,
                )
            })
            .await;
            match signed {
                Ok(Ok(sig)) => Response::Signature(sig),
                _ => Response::Failure,
            }
        }
        // 钥匙只来自密码库：增删钥匙、锁定、智能卡、扩展一律拒绝。
        Request::Other(_) => Response::Failure,
    }
}

// ---------- 平台监听 ----------

#[cfg(windows)]
type Conn = tokio::net::windows::named_pipe::NamedPipeServer;
#[cfg(unix)]
type Conn = tokio::net::UnixStream;

#[cfg(windows)]
struct Listener {
    name: String,
    security: crate::sys::PipeSecurity,
    next: Conn,
}

#[cfg(windows)]
impl Listener {
    fn bind(addr: &ListenAddr) -> Result<Self, Error> {
        let ListenAddr::NamedPipe(name) = addr else {
            return Err(Error::Unsupported(addr.to_string()));
        };
        let security = crate::sys::PipeSecurity::current_user_only()?;
        let next = crate::sys::create_pipe(name, true, &security).map_err(|e| {
            if crate::sys::is_pipe_in_use(&e) {
                Error::AddressInUse {
                    addr: name.clone(),
                    hint: crate::PIPE_IN_USE_HINT,
                }
            } else {
                Error::Io(e)
            }
        })?;
        Ok(Self {
            name: name.clone(),
            security,
            next,
        })
    }

    /// 等下一个客户端。`Ok(None)` 表示这次没接成、可以重试。
    async fn accept(&mut self) -> Result<Option<(Conn, Caller)>, Error> {
        let connected = self.next.connect().await;
        // 不管这次成不成，先建好下一个实例，保证管道名一直在。
        let fresh = crate::sys::create_pipe(&self.name, false, &self.security)?;
        let conn = std::mem::replace(&mut self.next, fresh);
        match connected {
            Ok(()) => {
                let caller = crate::sys::pipe_client(&conn);
                Ok(Some((conn, caller)))
            }
            Err(_) => Ok(None),
        }
    }
}

#[cfg(unix)]
struct Listener {
    path: std::path::PathBuf,
    _parent: std::fs::File,
    identity: (u64, u64),
    inner: tokio::net::UnixListener,
}

#[cfg(unix)]
fn socket_identity(path: &std::path::Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let meta = path.symlink_metadata()?;
    if !meta.file_type().is_socket() || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(std::io::ErrorKind::AddrInUse.into());
    }
    Ok((meta.dev(), meta.ino()))
}

#[cfg(unix)]
impl Listener {
    fn bind(addr: &ListenAddr) -> Result<Self, Error> {
        use rustix::fs::{open, Mode, OFlags};
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        use tokio::net::UnixSocket;

        let ListenAddr::UnixSocket(path) = addr else {
            return Err(Error::Unsupported(addr.to_string()));
        };
        // 客户端必须能用原始路径连接，不能仅检查下面较短的 fd 路径。
        std::os::unix::net::SocketAddr::from_pathname(path)?;
        let occupied = || Error::AddressInUse {
            addr: addr.to_string(),
            hint: crate::SOCKET_IN_USE_HINT,
        };
        let name = path
            .file_name()
            .ok_or_else(|| std::io::Error::from(ErrorKind::InvalidInput))?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let parent = std::fs::File::from(
            open(
                dir,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        let meta = parent.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(Error::Io(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "SSH socket 目录必须归当前用户所有且其他用户不可写",
            )));
        }
        // 固定目录，避免上级目录被换名后向别处 chmod / unlink。
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name)
        };
        #[cfg(not(target_os = "linux"))]
        let path = dir.join(name);
        // 串行化本代理的失效检测、重绑和 listen，不能把另一个实例当成旧文件。
        parent.try_lock().map_err(|_| occupied())?;
        match socket_identity(&path) {
            Ok(previous) => {
                let target =
                    rustix::net::SocketAddrUnix::new(&path).map_err(std::io::Error::from)?;
                // 非阻塞探测，队列满、无权限等情况都不能删除。
                if rustix::net::connect(UnixSocket::new_stream()?, &target)
                    != Err(rustix::io::Errno::CONNREFUSED)
                    || socket_identity(&path)? != previous
                {
                    return Err(occupied());
                }
                std::fs::remove_file(&path)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) if e.kind() == ErrorKind::AddrInUse => return Err(occupied()),
            Err(e) => return Err(e.into()),
        }
        let socket = UnixSocket::new_stream()?;
        #[cfg(target_os = "linux")]
        rustix::fs::fchmod(&socket, Mode::RUSR | Mode::WUSR).map_err(std::io::Error::from)?;
        socket.bind(&path).map_err(|e| {
            if e.kind() == ErrorKind::AddrInUse {
                occupied()
            } else {
                Error::Io(e)
            }
        })?;
        let identity = socket_identity(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let inner = socket.listen(128)?;
        parent.unlock()?;
        Ok(Self {
            path,
            _parent: parent,
            identity,
            inner,
        })
    }

    async fn accept(&mut self) -> Result<Option<(Conn, Caller)>, Error> {
        match self.inner.accept().await {
            Ok((stream, _)) => Ok(crate::sys::socket_peer(&stream).map(|caller| (stream, caller))),
            Err(_) => Ok(None),
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        if socket_identity(&self.path).is_ok_and(|id| id == self.identity) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::tests::{openssh_pem, test_key};
    use crate::{BoxFuture, SignFlags, SignPurpose, SourceError, SshIdentity};
    use pw_core::model::SecretString;
    use std::sync::Mutex;

    /// 内存里的测试来源：记下每次签名请求，可设为拒绝。
    pub(crate) struct MemorySource {
        keys: Vec<(SshIdentity, String)>,
        pub(crate) deny: bool,
        pub(crate) seen: Mutex<Vec<SignRequest>>,
    }

    impl MemorySource {
        pub(crate) fn new(algs: &[&str]) -> Self {
            let keys = algs
                .iter()
                .map(|alg| {
                    let key = test_key(alg);
                    let pem = openssh_pem(&key);
                    let id = SshIdentity::from_private_key(&pem, &format!("测试-{alg}")).unwrap();
                    (id, pem)
                })
                .collect();
            Self {
                keys,
                deny: false,
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl SshKeySource for MemorySource {
        fn identities<'a>(
            &'a self,
            _caller: &'a Caller,
        ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>> {
            Box::pin(async move { Ok(self.keys.iter().map(|(id, _)| id.clone()).collect()) })
        }

        fn private_key<'a>(
            &'a self,
            req: &'a SignRequest,
        ) -> BoxFuture<'a, Result<SecretString, SourceError>> {
            Box::pin(async move {
                self.seen.lock().unwrap().push(req.clone());
                if self.deny {
                    return Err(SourceError::Denied);
                }
                self.keys
                    .iter()
                    .find(|(id, _)| id.key_blob == req.key_blob)
                    .map(|(_, pem)| SecretString::new(pem.clone()))
                    .ok_or(SourceError::NotFound)
            })
        }
    }

    /// 返回一把别的私钥（模拟实现方的 bug）。
    struct WrongKeySource;
    impl SshKeySource for WrongKeySource {
        fn identities<'a>(
            &'a self,
            _caller: &'a Caller,
        ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>> {
            Box::pin(async { Err(SourceError::Locked) })
        }
        fn private_key<'a>(
            &'a self,
            _req: &'a SignRequest,
        ) -> BoxFuture<'a, Result<SecretString, SourceError>> {
            Box::pin(async { Ok(SecretString::new(openssh_pem(&test_key("p256")))) })
        }
    }

    #[tokio::test]
    async fn identities_and_sign_via_respond() {
        let src = MemorySource::new(&["ed25519", "rsa"]);
        let caller = Caller {
            pid: Some(7),
            exe: None,
        };
        let Response::Identities(ids) =
            respond(Request::RequestIdentities, &caller, &src, false).await
        else {
            panic!()
        };
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0].comment, "测试-ed25519");

        let resp = respond(
            Request::Sign {
                key_blob: ids[1].key_blob.clone(),
                data: b"payload".to_vec(),
                flags: SignFlags(SignFlags::RSA_SHA2_256),
            },
            &caller,
            &src,
            false,
        )
        .await;
        let Response::Signature(sig) = resp else {
            panic!("{resp:?}")
        };
        let sig = ssh_key::Signature::try_from(&sig[..]).unwrap();
        assert_eq!(sig.algorithm().as_str(), "rsa-sha2-256");
        let seen = src.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].caller, caller);
        assert_eq!(seen[0].purpose, SignPurpose::Unknown);
        assert_eq!(seen[0].flags, SignFlags(SignFlags::RSA_SHA2_256));
    }

    #[tokio::test]
    async fn denied_unknown_and_mismatched_give_failure() {
        let mut src = MemorySource::new(&["ed25519"]);
        let blob = src.keys[0].0.key_blob.clone();
        let sign = |b: Vec<u8>| Request::Sign {
            key_blob: b,
            data: vec![1],
            flags: SignFlags(0),
        };
        let c = Caller::default();
        // 不认识的钥匙
        assert_eq!(
            respond(sign(vec![0, 0, 0, 1, 0]), &c, &src, false).await,
            Response::Failure
        );
        // 用户拒绝
        src.deny = true;
        assert_eq!(
            respond(sign(blob.clone()), &c, &src, false).await,
            Response::Failure
        );
        // 来源返回的私钥和请求的公钥对不上
        assert_eq!(
            respond(sign(blob), &c, &WrongKeySource, false).await,
            Response::Failure
        );
        // 来源报错时列表为空
        assert_eq!(
            respond(Request::RequestIdentities, &c, &WrongKeySource, false).await,
            Response::Identities(vec![])
        );
    }

    #[tokio::test]
    async fn mutating_requests_are_refused() {
        let src = MemorySource::new(&["ed25519"]);
        for t in [
            proto::msg::ADD_IDENTITY,
            proto::msg::ADD_ID_CONSTRAINED,
            proto::msg::REMOVE_IDENTITY,
            proto::msg::REMOVE_ALL_IDENTITIES,
            proto::msg::ADD_SMARTCARD_KEY,
            proto::msg::REMOVE_SMARTCARD_KEY,
            proto::msg::ADD_SMARTCARD_KEY_CONSTRAINED,
            proto::msg::LOCK,
            proto::msg::UNLOCK,
            proto::msg::EXTENSION,
        ] {
            assert_eq!(
                respond(Request::Other(t), &Caller::default(), &src, false).await,
                Response::Failure
            );
        }
        assert!(src.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn repeated_sign_requires_fresh_approval() {
        let mut src = MemorySource::new(&["ed25519"]);
        let req = Request::Sign {
            key_blob: src.keys[0].0.key_blob.clone(),
            data: vec![7],
            flags: SignFlags(0),
        };
        let c = Caller::default();
        assert!(matches!(
            respond(req.clone(), &c, &src, false).await,
            Response::Signature(_)
        ));
        src.deny = true;
        assert_eq!(respond(req, &c, &src, false).await, Response::Failure);
        assert_eq!(src.seen.lock().unwrap().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn hung_source_fails_closed() {
        struct Hung;
        impl SshKeySource for Hung {
            fn identities<'a>(
                &'a self,
                _: &'a Caller,
            ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>> {
                Box::pin(std::future::pending())
            }
            fn private_key<'a>(
                &'a self,
                _: &'a SignRequest,
            ) -> BoxFuture<'a, Result<SecretString, SourceError>> {
                Box::pin(std::future::pending())
            }
        }
        let caller = Caller::default();
        let sign = Request::Sign {
            key_blob: vec![1],
            data: vec![2],
            flags: SignFlags(0),
        };
        for (req, expected) in [
            (Request::RequestIdentities, Response::Identities(vec![])),
            (sign, Response::Failure),
        ] {
            assert_eq!(
                timeout(
                    Duration::from_secs(180),
                    respond(req, &caller, &Hung, false)
                )
                .await
                .unwrap(),
                expected
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_reads_and_writes_release_connection() {
        for input in [&[][..], &[0, 0, 0, 5, 13], &[0, 0, 0, 1, 11]] {
            let (mut client, server) = tokio::io::duplex(5);
            client.write_all(input).await.unwrap();
            let src = Arc::new(MemorySource::new(&["ed25519"]));
            tokio::time::timeout(
                Duration::from_secs(180),
                serve_connection(server, Caller::default(), src, false),
            )
            .await
            .expect("超时后应释放连接");
        }
    }

    #[tokio::test]
    async fn connection_loop_over_duplex() {
        use tokio::io::AsyncReadExt;
        let src: Arc<dyn SshKeySource> = Arc::new(MemorySource::new(&["p384"]));
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let task = tokio::spawn(serve_connection(server, Caller::default(), src, false));

        client
            .write_all(&proto::encode_request(&Request::RequestIdentities))
            .await
            .unwrap();
        let body = proto::read_message(&mut client).await.unwrap().unwrap();
        let Ok(Response::Identities(ids)) = proto::parse_response(&body) else {
            panic!()
        };
        // 一次连发两条，按顺序回
        let mut two = proto::encode_request(&Request::Other(proto::msg::LOCK));
        two.extend(proto::encode_request(&Request::Sign {
            key_blob: ids[0].key_blob.clone(),
            data: b"abc".to_vec(),
            flags: SignFlags(0),
        }));
        client.write_all(&two).await.unwrap();
        let b1 = proto::read_message(&mut client).await.unwrap().unwrap();
        assert_eq!(proto::parse_response(&b1), Ok(Response::Failure));
        let b2 = proto::read_message(&mut client).await.unwrap().unwrap();
        let Ok(Response::Signature(sig)) = proto::parse_response(&b2) else {
            panic!()
        };
        let pk = ssh_key::PublicKey::from_bytes(&ids[0].key_blob).unwrap();
        let sig = ssh_key::Signature::try_from(&sig[..]).unwrap();
        signature::Verifier::verify(pk.key_data(), b"abc", &sig).unwrap();

        // 格式错误的消息：断开连接
        client.write_all(&[0, 0, 0, 2, 13, 0]).await.unwrap();
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        task.await.unwrap();
    }
}
