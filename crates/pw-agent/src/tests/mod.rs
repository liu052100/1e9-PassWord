//! 集成测试：对照 `docs/开发分工与验收.md` §4 路线 ② 的三行验收。
//!
//! - `local`：本地模式（无服务端）增改、历史、回收站清理，本地 ↔ 同步切换
//! - `sync`：真 pw-server（127.0.0.1 随机端口）+ 两台设备：并发修改、离线、作废令牌、防回滚
//! - `checkup`：密码体检（弱密码、重复密码、高敏感条目不确认不查）
//! - `perms`：权限（普通不弹、高敏感每次弹、MCP 限制、超时）
//! - `backup`：自动备份时机、保留份数、恢复后数据一致
//! - `pipe`：真管道 / socket 端到端
//! - `ssh`：SSH 钥匙来源（列钥匙、签名确认、启动与地址被占用）

mod backup;
mod browser;
mod checkup;
mod import;
mod local;
mod mcp_http;
mod perms;
mod pipe;
mod sharing;
mod ssh;
mod sync;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use pw_core::chrono;
use pw_core::clock::ManualClock;
use pw_core::model::{FieldKind, ItemPatch, SecretString, Sensitivity};
use pw_core::rng::DeterministicRng;
use pw_core::uuid::Uuid;
use pw_proto::local::*;
use tempfile::TempDir;

use crate::paths::Paths;
use crate::testing::{FakeConfirmer, FakeDecision, Faults, FaultyRemoteFactory};
use crate::{Agent, AgentConfig, Caller};

/// 测试主密码（假数据）。
pub(crate) const PASSWORD: &str = "correct horse battery staple";
/// 起始时间。
pub(crate) const T0: i64 = 2_000_000_000;

/// 一台测试设备。
pub(crate) struct Dev {
    pub agent: Arc<Agent>,
    pub clock: Arc<ManualClock>,
    pub confirmer: Arc<FakeConfirmer>,
    pub faults: Arc<Faults>,
    pub dir: TempDir,
}

impl Dev {
    pub fn new(seed: u64) -> Self {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        #[cfg(windows)]
        builder.prefix("pw-agent-");
        let dir = builder.tempdir().unwrap();
        Self::in_dir(seed, dir)
    }

    pub fn in_dir(seed: u64, dir: TempDir) -> Self {
        let clock = Arc::new(ManualClock::from_unix(T0));
        let confirmer = FakeConfirmer::new(FakeDecision::Approve);
        let (factory, faults) = FaultyRemoteFactory::new();
        let mut cfg = AgentConfig::with_paths(
            Paths::in_dir(dir.path().join("home")),
            unique_channel(dir.path()),
        )
        .insecure_for_tests(seed);
        cfg.clock = clock.clone();
        cfg.confirmer = confirmer.clone();
        cfg.remote = factory;
        cfg.confirm_timeout = Duration::from_millis(300);
        cfg.default_backup_dir = dir.path().join("backups");
        cfg.ssh.enabled = false;
        cfg.device_name = format!("测试设备-{seed}");
        let agent = Agent::open(cfg).unwrap();
        Self {
            agent,
            clock,
            confirmer,
            faults,
            dir,
        }
    }

    /// 以某个渠道调用。
    pub async fn call_as(&self, ch: Channel, req: Request) -> Response {
        self.agent.handle(&Caller::channel(ch), req).await
    }

    /// 以命令行渠道调用。
    pub async fn call(&self, req: Request) -> Response {
        self.call_as(Channel::Cli, req).await
    }

    /// 本地模式初始化，返回额外密钥。
    pub async fn init_local(&self) -> String {
        match self
            .call(Request::Init(InitRequest {
                password: PASSWORD.into(),
                server: None,
                device_name: None,
            }))
            .await
        {
            Response::Initialized(r) => {
                assert_eq!(r.mode, Mode::Local);
                r.secret_key.expose().to_string()
            }
            other => panic!("初始化失败：{other:?}"),
        }
    }

    pub async fn status(&self) -> StatusInfo {
        match self.call(Request::Status).await {
            Response::Status(s) => s,
            other => panic!("status 失败：{other:?}"),
        }
    }

    pub async fn default_group(&self) -> Uuid {
        self.group_named(crate::vault::DEFAULT_GROUP_NAME).await
    }

    pub async fn group_named(&self, name: &str) -> Uuid {
        match self.call(Request::ListGroups).await {
            Response::Groups(g) => {
                g.groups
                    .iter()
                    .find(|g| g.name == name)
                    .unwrap_or_else(|| panic!("没有分组 {name}"))
                    .id
            }
            other => panic!("list_groups 失败：{other:?}"),
        }
    }

    /// 建一个登录条目（用户名 + 密码），返回编号。
    pub async fn create_login(&self, title: &str, password: &str) -> Uuid {
        self.create(title, password, None, false).await
    }

    pub async fn create(
        &self,
        title: &str,
        password: &str,
        sensitivity: Option<Sensitivity>,
        ai_readable: bool,
    ) -> Uuid {
        let group_id = self.default_group().await;
        match self
            .call(Request::CreateItem(CreateItemRequest {
                group_id,
                item: draft(title, password, sensitivity, ai_readable),
            }))
            .await
        {
            Response::ItemSaved(s) => s.item_id,
            other => panic!("create_item 失败：{other:?}"),
        }
    }

    pub async fn rename(&self, item_id: Uuid, title: &str) -> u64 {
        match self
            .call(Request::UpdateItem(UpdateItemRequest {
                item_id,
                base_version: None,
                patch: ItemPatch {
                    title: Some(title.into()),
                    ..Default::default()
                },
                move_to_group: None,
            }))
            .await
        {
            Response::ItemSaved(s) => s.version,
            other => panic!("update_item 失败：{other:?}"),
        }
    }

    pub async fn item(&self, item_id: Uuid) -> ItemDetail {
        match self
            .call(Request::GetItem(GetItemRequest {
                item_id,
                version: None,
            }))
            .await
        {
            Response::Item(d) => d,
            other => panic!("get_item 失败：{other:?}"),
        }
    }

    pub async fn titles(&self) -> Vec<String> {
        match self.call(Request::List(ListRequest::default())).await {
            Response::Items(l) => {
                let mut t: Vec<String> = l.items.into_iter().map(|i| i.title).collect();
                t.sort();
                t
            }
            other => panic!("list 失败：{other:?}"),
        }
    }

    pub async fn history_titles(&self, item_id: Uuid) -> Vec<String> {
        match self.call(Request::History(ItemIdRequest { item_id })).await {
            Response::History(h) => h.versions.into_iter().map(|v| v.title).collect(),
            other => panic!("history 失败：{other:?}"),
        }
    }

    /// 读出全部字段（命令行渠道）。
    pub async fn reveal_all(&self, item_id: Uuid) -> Vec<(String, String)> {
        match self
            .call(Request::Reveal(RevealRequest {
                item_id,
                field_ids: vec![],
                version: None,
                purpose: RevealPurpose::Display,
            }))
            .await
        {
            Response::Revealed(r) => r
                .fields
                .into_iter()
                .map(|f| (f.label, f.value.expose().to_string()))
                .collect(),
            other => panic!("reveal 失败：{other:?}"),
        }
    }

    pub async fn sync(&self) -> Response {
        self.call(Request::Sync).await
    }

    pub async fn sync_ok(&self) -> SyncResult {
        match self.sync().await {
            Response::Synced(r) => r,
            other => panic!("同步失败：{other:?}"),
        }
    }

    pub async fn lock(&self) {
        assert_eq!(self.call(Request::Lock).await, Response::Ok);
    }

    pub async fn unlock(&self) {
        let r = self
            .call(Request::Unlock(UnlockRequest {
                password: PASSWORD.into(),
            }))
            .await;
        assert_eq!(r, Response::Ok, "解锁失败");
    }

    pub fn advance(&self, d: chrono::Duration) {
        self.clock.advance(d);
    }
}

/// 每个测试一个独立的通道名，不会碰到正在运行的 agent。
pub(crate) fn unique_channel(dir: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let _ = dir;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        format!(
            r"\\.\pipe\1e9pw-test-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        )
    }
    #[cfg(unix)]
    {
        dir.join("agent.sock").to_string_lossy().into_owned()
    }
}

pub(crate) fn draft(
    title: &str,
    password: &str,
    sensitivity: Option<Sensitivity>,
    ai_readable: bool,
) -> ItemDraft {
    ItemDraft {
        template: "login".into(),
        title: title.into(),
        urls: vec!["https://example.test/login".into()],
        fields: vec![
            DraftField {
                label: "用户名".into(),
                kind: FieldKind::Text,
                value: SecretString::from("alice"),
            },
            DraftField {
                label: "密码".into(),
                kind: FieldKind::Password,
                value: SecretString::from(password),
            },
        ],
        notes: String::new(),
        tags: vec![],
        sensitivity,
        ai_readable,
    }
}

pub(crate) fn expect_error(r: Response, code: LocalErrorCode) -> LocalError {
    match r {
        Response::Error(e) if e.code == code => e,
        other => panic!("应返回错误 {code:?}，实际：{other:?}"),
    }
}

pub(crate) fn expect_denied(r: Response, reason: DeniedReason) -> Denied {
    match r {
        Response::Denied(d) if d.reason == reason => d,
        other => panic!("应被拒绝（{reason:?}），实际：{other:?}"),
    }
}

/// 一个真 pw-server（127.0.0.1 随机端口）。
pub(crate) struct TestServer {
    pub fault: Arc<ShareFault>,
    pub url: String,
    pub server: pw_server::Server,
    /// 服务端时钟（测回收站自动清理）
    pub clock: Arc<ManualClock>,
    task: tokio::task::JoinHandle<()>,
    _dir: TempDir,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::from_unix(T0));
        let server = pw_server::Server::open(
            dir.path(),
            clock.clone(),
            DeterministicRng::from_seed_u64(4242),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let fault = Arc::new(ShareFault::default());
        let injected = fault.clone();
        let app = server
            .router()
            .layer(axum::middleware::from_fn(move |r, n| {
                share_failure(injected.clone(), r, n)
            }))
            .into_make_service_with_connect_info::<SocketAddr>();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            url,
            server,
            fault,
            clock,
            task,
            _dir: dir,
        }
    }

    pub async fn setup_code(&self) -> String {
        self.server.init().await.unwrap()
    }
}

/// 第一台设备直接带服务端初始化；返回额外密钥。
pub(crate) async fn init_with_server(dev: &Dev, srv: &TestServer) -> String {
    let code = srv.setup_code().await;
    match dev
        .call(Request::Init(InitRequest {
            password: PASSWORD.into(),
            server: Some(ServerSetup {
                server_url: srv.url.clone(),
                setup_code: code,
            }),
            device_name: None,
        }))
        .await
    {
        Response::Initialized(r) => {
            assert_eq!(r.mode, Mode::Sync);
            r.secret_key.expose().to_string()
        }
        other => panic!("带服务端初始化失败：{other:?}"),
    }
}

/// 第二台设备用额外密钥 + 主密码加入，由 `approver` 批准。
pub(crate) async fn join(dev: &Dev, approver: &Dev, srv: &TestServer, secret_key: &str) {
    let st = match dev
        .call(Request::Join(JoinRequest {
            server_url: srv.url.clone(),
            secret_key: secret_key.into(),
            password: PASSWORD.into(),
            device_name: None,
        }))
        .await
    {
        Response::JoinState(s) => s,
        other => panic!("join 失败：{other:?}"),
    };
    assert_eq!(st.status, JoinProgress::Pending);
    let code = st.pairing_code.expect("要有配对码");
    // 批准前查一次：还在等
    match dev.call(Request::JoinStatus).await {
        Response::JoinState(s) => assert_eq!(s.status, JoinProgress::Pending),
        other => panic!("join_status 失败：{other:?}"),
    }
    assert_eq!(
        approver
            .call(Request::ApproveDevice(ApproveDeviceRequest {
                pairing_code: code,
                enrollment_id: None,
            }))
            .await,
        Response::Ok
    );
    match dev.call(Request::JoinStatus).await {
        Response::JoinState(s) => assert_eq!(s.status, JoinProgress::Approved),
        other => panic!("join_status 失败：{other:?}"),
    }
    let s = dev.status().await;
    assert_eq!(s.mode, Some(Mode::Sync));
    assert!(!s.locked);
}

#[derive(Default)]
pub(crate) struct ShareFault {
    pub legacy: std::sync::atomic::AtomicBool,
    pub stage: std::sync::atomic::AtomicUsize,
    pub staged: std::sync::Mutex<Vec<String>>,
    pub deny: std::sync::atomic::AtomicBool,
    pub tamper: std::sync::atomic::AtomicBool,
    pub bad_members: std::sync::atomic::AtomicUsize,
    pub bad_claim: std::sync::atomic::AtomicBool,
    pub refuse_reveal: std::sync::atomic::AtomicBool,
    pub old_lists: std::sync::Mutex<std::collections::VecDeque<pw_proto::api::ListSharesResponse>>,
    pub slow_pull: std::sync::atomic::AtomicBool,
    pub lost_write: std::sync::atomic::AtomicBool,
    pub offline_after_stage: std::sync::Mutex<Option<Arc<Faults>>>,
    pub bad_card: std::sync::atomic::AtomicBool,
    pub bad_reveal: std::sync::atomic::AtomicBool,
    pub pulls: std::sync::atomic::AtomicUsize,
    pub stale: std::sync::atomic::AtomicBool,
    pub quota: std::sync::atomic::AtomicBool,
    pub reject_write: std::sync::atomic::AtomicBool,
}
async fn share_failure(
    f: Arc<ShareFault>,
    r: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};
    use std::sync::atomic::Ordering::SeqCst;
    let path = r.uri().path();
    if path == "/v1/health" && f.legacy.load(SeqCst) {
        let mut res = next.run(r).await;
        res.headers_mut().remove("X-PW-Features");
        return res;
    }
    if path.contains("/batches/") && path.contains("/records/") {
        f.staged.lock().unwrap().push(path.into());
        if let Some(faults) = f.offline_after_stage.lock().unwrap().take() {
            faults.offline.store(true, SeqCst);
        }
        if f.stage.try_update(SeqCst, SeqCst, |x| x.checked_sub(1)) == Ok(1) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    if path.starts_with("/v1/shared/blobs/") && f.quota.load(SeqCst) {
        return (
            StatusCode::INSUFFICIENT_STORAGE,
            axum::Json(pw_proto::api::ErrorResponse::new(
                pw_proto::api::ErrorCode::InsufficientStorage,
                "quota",
            )),
        )
            .into_response();
    }
    if path.ends_with("/reveal") && f.refuse_reveal.load(SeqCst) {
        return StatusCode::CONFLICT.into_response();
    }
    if path == "/v1/shares" {
        if let Some(previous) = f.old_lists.lock().unwrap().pop_front() {
            return axum::Json(previous).into_response();
        }
        if f.bad_claim.load(SeqCst) {
            let resp = next.run(r).await;
            let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let mut p: pw_proto::api::ListSharesResponse = serde_json::from_slice(&body).unwrap();
            if let Some(claim) = p.groups.iter_mut().flat_map(|g| &mut g.pending).next() {
                claim.claim.mac[0] ^= 1;
            }
            return axum::Json(p).into_response();
        }
    }
    if path.starts_with("/v1/shared/records/") && f.lost_write.swap(false, SeqCst) {
        assert!(next.run(r).await.status().is_success());
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if path.starts_with("/v1/shared/records/") && f.reject_write.load(SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if path.starts_with("/v1/shared/records/") && f.stale.swap(false, SeqCst) {
        return (StatusCode::CONFLICT, axum::Json(serde_json::json!({"error":{"code":"gk_stale","message":"stale"},"current_gk_version":999}))).into_response();
    }
    if path == "/v1/shares" && f.bad_members.load(SeqCst) != 0 {
        let resp = next.run(r).await;
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let mut p: pw_proto::api::ListSharesResponse = serde_json::from_slice(&body).unwrap();
        if f.bad_members.load(SeqCst) == 1 {
            p.groups[0].members.clear();
        } else {
            let m = &mut p.groups[0].members[0];
            m.status = pw_proto::api::MemberStatus::Active;
            m.share_version -= 1;
        }
        return axum::Json(p).into_response();
    }
    if path.starts_with("/v1/shares/invites/") && f.bad_card.load(SeqCst) {
        let resp = next.run(r).await;
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let mut p: pw_proto::api::InviteCard = serde_json::from_slice(&body).unwrap();
        p.owner_card = pw_core::encoding::Base64Url::new(vec![0; 64]);
        return axum::Json(p).into_response();
    }
    if path.starts_with("/v1/shares/claims/") && f.bad_reveal.load(SeqCst) {
        let resp = next.run(r).await;
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let mut p: pw_proto::api::ClaimStatus = serde_json::from_slice(&body).unwrap();
        if let pw_proto::api::ClaimStatus::Pending { ref mut nonce, .. } = p {
            nonce[0] ^= 1;
        }
        return axum::Json(p).into_response();
    }
    if path == "/v1/shared/changes" {
        f.pulls.fetch_add(1, SeqCst);
        if f.slow_pull.swap(false, SeqCst) {
            tokio::time::advance(Duration::from_secs(31)).await;
            tokio::task::yield_now().await;
        }
        if f.deny.load(SeqCst) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if f.tamper.load(SeqCst) {
            let resp = next.run(r).await;
            let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let mut p: pw_proto::api::SharedChangesResponse =
                serde_json::from_slice(&body).unwrap();
            if let Some(c) = p.page.changes.last_mut() {
                c.version += 1;
            }
            return axum::Json(p).into_response();
        }
    }
    next.run(r).await
}
