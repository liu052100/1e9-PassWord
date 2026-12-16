//! 测试辅助（`cfg(test)` 或特性 `testing`）：假确认器、可注入故障的服务端包装。
//! 只给测试用，生产代码里不出现。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pw_core::account::AccountInfo;
use pw_core::uuid::Uuid;
use pw_proto::api::*;

use crate::confirm::{ConfirmDecision, ConfirmRequest, Confirmer, PasswordCheck};
use crate::remote::{HttpRemoteFactory, Remote, RemoteError, RemoteFactory, RemoteResult};

/// 假确认器的行为。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeDecision {
    /// 同意
    Approve,
    /// 拒绝
    Reject,
    /// 一直不回（测超时）
    Hang,
    /// 用这个主密码走“输入主密码”路径
    Password(String),
    /// 等测试调用 [`FakeConfirmer::release`] 后再同意（测“确认期间状态变了”）
    Gated,
}

/// 假确认器：记下被问了几次、问了什么。
pub struct FakeConfirmer {
    decision: Mutex<FakeDecision>,
    calls: AtomicUsize,
    prompts: Mutex<Vec<String>>,
    gate: tokio::sync::Semaphore,
}

impl FakeConfirmer {
    /// 新建。
    pub fn new(d: FakeDecision) -> Arc<Self> {
        Arc::new(Self {
            decision: Mutex::new(d),
            calls: AtomicUsize::new(0),
            prompts: Mutex::new(Vec::new()),
            gate: tokio::sync::Semaphore::new(0),
        })
    }

    /// 放行所有 `Gated` 的确认。
    pub fn release(&self) {
        self.gate.add_permits(1024);
    }

    /// 改行为。
    pub fn set(&self, d: FakeDecision) {
        *self.decision.lock().unwrap() = d;
    }

    /// 被问了几次。
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// 问过的说明。
    pub fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl Confirmer for FakeConfirmer {
    async fn confirm(&self, req: &ConfirmRequest, pw: Arc<dyn PasswordCheck>) -> ConfirmDecision {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.prompts.lock().unwrap().push(req.prompt());
        let d = self.decision.lock().unwrap().clone();
        match d {
            FakeDecision::Approve => ConfirmDecision::Approved,
            FakeDecision::Reject => ConfirmDecision::Rejected,
            FakeDecision::Hang => {
                std::future::pending::<()>().await;
                ConfirmDecision::Rejected
            }
            FakeDecision::Gated => match self.gate.acquire().await {
                Ok(p) => {
                    p.forget();
                    ConfirmDecision::Approved
                }
                Err(_) => ConfirmDecision::Rejected,
            },
            FakeDecision::Password(p) => {
                if pw.check(&p) {
                    ConfirmDecision::Approved
                } else {
                    ConfirmDecision::Rejected
                }
            }
        }
    }
}

/// 改写 `changes` 响应的钩子（模拟服务端回滚 / 调包）。
pub type ChangesHook = Box<dyn Fn(ChangesResponse) -> ChangesResponse + Send + Sync>;

/// 故障开关（多个客户端可以各有一份）。
#[derive(Default)]
pub struct Faults {
    /// 断网
    pub offline: AtomicBool,
    /// 改写 changes
    pub changes_hook: Mutex<Option<ChangesHook>>,
    /// 写版本时一律回 409，并声称服务端当前是这个版本（模拟服务端被回滚）
    pub put_conflict: Mutex<Option<u64>>,
}

/// 包一层 HTTP 客户端，可以模拟断网和服务端作恶。
pub struct FaultyRemoteFactory {
    /// 故障开关
    pub faults: Arc<Faults>,
}

impl FaultyRemoteFactory {
    /// 新建。
    pub fn new() -> (Arc<Self>, Arc<Faults>) {
        let faults = Arc::new(Faults::default());
        (
            Arc::new(Self {
                faults: faults.clone(),
            }),
            faults,
        )
    }
}

impl RemoteFactory for FaultyRemoteFactory {
    fn connect(&self, server_url: &str, token: Option<DeviceToken>) -> Arc<dyn Remote> {
        Arc::new(FaultyRemote {
            inner: HttpRemoteFactory.connect(
                &server_url.replacen("https://127.0.0.1:", "http://127.0.0.1:", 1),
                token,
            ),
            faults: self.faults.clone(),
        })
    }
}

struct FaultyRemote {
    inner: Arc<dyn Remote>,
    faults: Arc<Faults>,
}

impl FaultyRemote {
    fn check(&self) -> RemoteResult<()> {
        if self.faults.offline.load(Ordering::SeqCst) {
            Err(RemoteError::Unreachable("测试：断网".into()))
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl Remote for FaultyRemote {
    fn http(&self) -> RemoteResult<&crate::remote::HttpRemote> {
        self.check()?;
        self.inner.http()
    }
    async fn setup(&self, req: &SetupRequest, owner: bool) -> RemoteResult<TokenGrant> {
        self.check()?;
        self.inner.setup(req, owner).await
    }
    async fn create_enrollment(&self, dev: &DeviceInfo) -> RemoteResult<CreateEnrollmentResponse> {
        self.check()?;
        self.inner.create_enrollment(dev).await
    }
    async fn poll_enrollment(&self, id: Uuid, s: &str) -> RemoteResult<EnrollmentStatus> {
        self.check()?;
        self.inner.poll_enrollment(id, s).await
    }
    async fn list_enrollments(&self) -> RemoteResult<Vec<PendingEnrollment>> {
        self.check()?;
        self.inner.list_enrollments().await
    }
    async fn approve_enrollment(&self, id: Uuid, code: &str) -> RemoteResult<()> {
        self.check()?;
        self.inner.approve_enrollment(id, code).await
    }
    async fn list_devices(&self) -> RemoteResult<Vec<DeviceSummary>> {
        self.check()?;
        self.inner.list_devices().await
    }
    async fn revoke_device(&self, id: Uuid) -> RemoteResult<()> {
        self.check()?;
        self.inner.revoke_device(id).await
    }
    async fn account(&self) -> RemoteResult<AccountInfo> {
        self.check()?;
        self.inner.account().await
    }
    async fn update_keyset(&self, req: &UpdateKeysetRequest, owner: bool) -> RemoteResult<()> {
        self.check()?;
        self.inner.update_keyset(req, owner).await
    }
    async fn put_version(
        &self,
        id: Uuid,
        req: &SharedWriteRequest,
    ) -> RemoteResult<PutVersionResponse> {
        self.check()?;
        if let Some(v) = *self.faults.put_conflict.lock().unwrap() {
            return Err(RemoteError::VersionConflict(Some(v)));
        }
        self.inner.put_version(id, req).await
    }
    async fn changes(&self, since: u64, limit: u32) -> RemoteResult<ChangesResponse> {
        self.check()?;
        let r = self.inner.changes(since, limit).await?;
        Ok(match self.faults.changes_hook.lock().unwrap().as_ref() {
            Some(h) => h(r),
            None => r,
        })
    }
    async fn put_blob(&self, id: Uuid, ct: Vec<u8>) -> RemoteResult<()> {
        self.check()?;
        self.inner.put_blob(id, ct).await
    }
    async fn get_blob(&self, id: Uuid) -> RemoteResult<Vec<u8>> {
        self.check()?;
        self.inner.get_blob(id).await
    }
}
