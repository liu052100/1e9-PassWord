//! agent 核心：处理本机通道的全部请求。
//!
//! 锁的顺序（避免死锁）：`state` → `store` → `log`；任何 std 锁都不跨 `await`。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use pw_core::account::{self, AccountInfo};
use pw_core::chrono::{DateTime, Duration as ChronoDuration, Utc};
use pw_core::keys::{open_attachment, seal_attachment, AttachmentKey};
use pw_core::model::{
    new_id, Attachment, Extra, Field, FieldKind, Group, Item, ItemPatch, SecretString, Sensitivity,
};
use pw_core::password::generate_password;
use pw_core::reference::{GroupEntry, ItemEntry, Reference};
use pw_core::secret_key::SecretKey;
use pw_core::template::{find_template, load_templates};
use pw_core::totp::Totp;
use pw_core::uuid::Uuid;
use pw_core::zeroize::Zeroizing;
use pw_proto::api::{DeviceInfo, DeviceToken, EnrollmentStatus, Platform, SetupRequest};
use pw_proto::local::*;
use tokio::sync::Notify;

use crate::access_log::AccessLog;
use crate::config::AgentConfig;
use crate::confirm::{ConfirmDecision, ConfirmRequest, PasswordCheck};
use crate::error::{AgentError, AgentResult};
use crate::policy;
use crate::remote::{Remote, RemoteError};
use crate::secret_store;
use crate::store::Store;
use crate::vault::{AgentRng, Unlocked, DEFAULT_GROUP_NAME, HIGH_GROUP_NAME};

/// 本地库里的配置键。
pub(crate) mod meta {
    pub const ACCOUNT: &str = "account";
    pub const KEYSET_SEEN: &str = "keyset_seen_max";
    pub const MODE: &str = "mode";
    pub const DEVICE_ID: &str = "device_id";
    pub const DEVICE_NAME: &str = "device_name";
    pub const SERVER_URL: &str = "server_url";
    pub const TOKEN: &str = "device_token";
    pub const CURSOR: &str = "sync_cursor";
    pub const LAST_SYNC: &str = "last_sync_at";
    pub const LAST_BACKUP: &str = "last_backup_at";
    pub const CHANGED: &str = "changed_since_backup";
    pub const BACKUP_ENABLED: &str = "backup_enabled";
    pub const BACKUP_DIR: &str = "backup_dir";
    pub const BACKUP_KEEP: &str = "backup_keep";
    pub const LAST_SWEEP: &str = "last_trash_sweep";
    pub const DEFAULT_GROUP: &str = "default_group";
    pub const CHANNEL_CLI: &str = "channel_cli_enabled";
    pub const CHANNEL_MCP: &str = "channel_mcp_enabled";
}

/// 调用方（agent 自己从系统取的身份 + 握手时声明的渠道）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// 渠道
    pub channel: Channel,
    /// 对方进程号
    pub pid: Option<u32>,
    /// 对方程序路径
    pub exe_path: Option<String>,
    /// 连接建立时的进程启动时间（防同程序进程号重用）
    pub(crate) started_at: Option<u64>,
    pub(crate) source: Option<String>,
}

impl Caller {
    pub(crate) fn with_http_client(mut self, name: Option<String>) -> Self {
        if self.channel == Channel::Mcp {
            self.source = name.map(|s| {
                let clean = mcp_client_name(&s);
                let name = if clean.trim().is_empty() {
                    "未知客户端"
                } else {
                    clean.trim()
                };
                format!("MCP · HTTP · 「{name}」（自报）")
            });
        }
        self
    }

    /// 测试和内部调用用：只有渠道。
    pub fn channel(channel: Channel) -> Self {
        Self {
            channel,
            pid: None,
            exe_path: None,
            started_at: None,
            source: None,
        }
    }
}

/// 正在进行的设备加入。
pub(crate) struct JoinSession {
    pub server_url: String,
    pub enrollment_id: Uuid,
    pub poll_secret: Zeroizing<String>,
    pub pairing_code: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub secret_key: SecretKey,
    pub password: SecretString,
    pub device_name: String,
}

#[derive(Default)]
pub(crate) struct Runtime {
    pub sync_error: Option<String>,
    pub backup_error: Option<String>,
    pub ssh: Option<SshAgentStatus>,
}

/// 后台代理。
pub struct Agent {
    pub(crate) weak: std::sync::Weak<Self>,
    pub(crate) cancel: tokio::sync::watch::Sender<()>,
    pub(crate) cfg: AgentConfig,
    pub(crate) http: crate::mcp_http::Service,
    pub(crate) store: Mutex<Store>,
    pub(crate) log: Mutex<AccessLog>,
    pub(crate) state: Mutex<Option<Unlocked>>,
    pub(crate) rng: Arc<Mutex<AgentRng>>,
    pub(crate) confirm_gate: Arc<tokio::sync::Mutex<()>>,
    lock_epoch: AtomicU64,
    pub(crate) share_gate: tokio::sync::Mutex<()>,
    pub(crate) sync_gate: tokio::sync::Mutex<()>,
    pub(crate) join: tokio::sync::Mutex<Option<JoinSession>>,
    pub(crate) notify: Notify,
    pub(crate) runtime: Mutex<Runtime>,
    /// 本机接入开关；改了以后各连接据此断开被关掉的渠道
    pub(crate) channels: tokio::sync::watch::Sender<ChannelState>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// 核对主密码（退回“输入主密码”确认时用）。
struct PasswordChecker {
    account: AccountInfo,
    secret_key: std::sync::Weak<crate::memlock::Locked<SecretKey>>,
    _gate: tokio::sync::OwnedMutexGuard<()>,
}

impl PasswordCheck for PasswordChecker {
    fn check(&self, password: &str) -> bool {
        self.secret_key
            .upgrade()
            .is_some_and(|sk| self.account.unlock(password, &sk).is_ok())
    }
}

fn mode_str(m: Mode) -> &'static str {
    match m {
        Mode::Local => "local",
        Mode::Sync => "sync",
    }
}

fn field_meta(f: &Field) -> FieldMeta {
    FieldMeta {
        id: f.id.clone(),
        label: f.label.clone(),
        kind: f.kind.clone(),
    }
}

fn configured_totp(item: &Item) -> Option<&Field> {
    item.fields
        .iter()
        .find(|f| f.kind == FieldKind::Totp && !f.value.expose().trim().is_empty())
}

pub(crate) fn summary(
    id: Uuid,
    group_id: Uuid,
    group_name: &str,
    version: u64,
    it: &Item,
) -> ItemSummary {
    ItemSummary {
        id,
        group_id,
        group_name: group_name.to_string(),
        version,
        template: it.template.clone(),
        title: it.title.clone(),
        urls: it.urls.clone(),
        tags: it.tags.clone(),
        fields: it.fields.iter().map(field_meta).collect(),
        sensitivity: it.sensitivity,
        ai_readable: it.ai_readable,
        has_totp: configured_totp(it).is_some(),
        attachment_count: it.attachments.len() as u32,
        updated_at: it.updated_at,
        trashed: it.trashed,
    }
}

/// 本机接入开关的运行时状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChannelState {
    /// 开关
    pub settings: ChannelSettings,
    /// 命令行被关掉的次数
    pub cli_closed: u64,
    /// MCP 被关掉的次数
    pub mcp_closed: u64,
}

impl ChannelState {
    /// 这个渠道被关掉过几次（只有命令行和 MCP 能关）。
    pub fn closed_count(&self, channel: Channel) -> u64 {
        match channel {
            Channel::Cli => self.cli_closed,
            Channel::Mcp => self.mcp_closed,
            _ => 0,
        }
    }
}

/// 一条连接对本机接入开关的视角：建立时记下渠道被关的次数。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChannelGate {
    channel: Channel,
    closed_at_connect: u64,
    enabled_at_connect: bool,
}

impl ChannelGate {
    pub fn new(channel: Channel, st: &ChannelState) -> Self {
        Self {
            channel,
            closed_at_connect: st.closed_count(channel),
            enabled_at_connect: st.settings.allows(channel),
        }
    }

    pub fn retired(&self, st: &ChannelState) -> bool {
        st.closed_count(self.channel) != self.closed_at_connect
    }

    /// 停用期间连入的客户端不能随重新开启而获得权限。
    fn effective_settings(&self, st: ChannelState) -> ChannelSettings {
        let mut settings = st.settings;
        if !self.enabled_at_connect || self.retired(&st) {
            match self.channel {
                Channel::Cli => settings.cli = false,
                Channel::Mcp => settings.mcp = false,
                _ => {}
            }
        }
        settings
    }
}

/// 从本地库读本机接入开关（没设置过 = 开）。
fn load_channel_settings(store: &Store) -> AgentResult<ChannelSettings> {
    Ok(ChannelSettings {
        cli: store.meta_get(meta::CHANNEL_CLI)?.as_deref() != Some("false"),
        mcp: store.meta_get(meta::CHANNEL_MCP)?.as_deref() != Some("false"),
    })
}

impl Agent {
    /// 打开本地库和访问日志（不监听通道、不起后台任务）。
    pub fn open(cfg: AgentConfig) -> AgentResult<Arc<Self>> {
        let store = Store::open(&cfg.paths.vault_db())?;
        crate::backup::finish_restore(&store, &cfg.paths.secret_key_file())?;
        let log = AccessLog::open(&cfg.paths.access_log_db())?;
        let rng = AgentRng::from_source(cfg.rng);
        let channels = load_channel_settings(&store)?;
        let http = crate::mcp_http::Service::load(&store)?;
        Ok(Arc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            cancel: tokio::sync::watch::Sender::new(()),
            http,
            cfg,
            store: Mutex::new(store),
            log: Mutex::new(log),
            state: Mutex::new(None),
            rng: Arc::new(Mutex::new(rng)),
            confirm_gate: Arc::default(),
            lock_epoch: AtomicU64::default(),
            share_gate: Default::default(),
            sync_gate: tokio::sync::Mutex::new(()),
            join: tokio::sync::Mutex::new(None),
            notify: Notify::new(),
            runtime: Mutex::new(Runtime::default()),
            channels: tokio::sync::watch::Sender::new(ChannelState {
                settings: channels,
                ..ChannelState::default()
            }),
        }))
    }

    /// 配置。
    pub fn config(&self) -> &AgentConfig {
        &self.cfg
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.cfg.clock.now()
    }

    /// 立即锁定（退出时调用）：丢弃内存里的钥匙和明文。
    pub fn lock_now(&self) {
        let mut st = lock(&self.state);
        self.lock_epoch.fetch_add(1, Ordering::SeqCst);
        self.cancel.send_replace(());
        *st = None;
        if let Ok(mut j) = self.join.try_lock() {
            *j = None;
        }
    }
    pub(crate) fn epoch(&self) -> u64 {
        self.lock_epoch.load(Ordering::SeqCst)
    }
    pub(crate) fn check_epoch(&self, epoch: u64) -> AgentResult<()> {
        if self.epoch() != epoch {
            return Err(AgentError::locked());
        }
        Ok(())
    }

    /// 是否已初始化。
    pub fn is_initialized(&self) -> bool {
        lock(&self.store)
            .meta_get(meta::ACCOUNT)
            .ok()
            .flatten()
            .is_some()
    }

    /// 是否解锁。
    pub fn is_unlocked(&self) -> bool {
        lock(&self.state).is_some()
    }

    pub(crate) fn mode(&self) -> Option<Mode> {
        match lock(&self.store)
            .meta_get(meta::MODE)
            .ok()
            .flatten()
            .as_deref()
        {
            Some("sync") => Some(Mode::Sync),
            Some("local") => Some(Mode::Local),
            _ => None,
        }
    }

    /// 记一条访问日志（失败只记警告）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn audit(
        &self,
        caller: &Caller,
        action: LogAction,
        item: Option<(Uuid, String)>,
        field_ids: Vec<String>,
        outcome: LogOutcome,
        detail: Option<String>,
    ) {
        let (item_id, item_title) = match item {
            Some((id, t)) => (Some(id), Some(t)),
            None => (None, None),
        };
        let e = LogEntry {
            time: self.now(),
            channel: caller.channel,
            pid: caller.pid,
            exe_path: caller.exe_path.clone(),
            action,
            item_id,
            item_title,
            field_ids,
            outcome,
            detail: match (&caller.source, detail) {
                (Some(source), Some(d)) => Some(format!("{source} · {d}")),
                (Some(source), None) => Some(source.clone()),
                (None, detail) => detail,
            },
        };
        if let Err(err) = lock(&self.log).append(&e) {
            tracing::warn!("写访问日志失败：{err}");
        }
    }

    /// 弹确认（60 秒超时 → denied）。同一时间只弹一个。
    pub(crate) async fn confirm(&self, caller: &Caller, action: String) -> AgentResult<()> {
        let deadline = tokio::time::Instant::now() + self.cfg.confirm_timeout;
        let (account, secret_key) =
            self.with_state(|u| Ok((u.account.clone(), Arc::downgrade(&u.secret_key))))?;
        // 父进程链和终端在弹框时现查；核对程序路径与连接建立时的启动时间，对方已退出或进程号被重用时不显示。
        let same_caller = |pid: u32| {
            let same_start = match caller.started_at {
                Some(t) => crate::sys::process_started_at(pid) == Some(t),
                None => caller.exe_path.is_some(),
            };
            same_start
                && (caller.exe_path.is_none()
                    || crate::sys::process_exe_path(pid) == caller.exe_path)
        };
        let context = match caller.pid {
            Some(pid) if same_caller(pid) => {
                tokio::task::spawn_blocking(move || crate::sys::caller_context(pid))
                    .await
                    .unwrap_or_default()
            }
            _ => crate::sys::CallerContext::default(),
        };
        let req = ConfirmRequest {
            source: caller.source.clone(),
            action,
            channel: caller.channel,
            pid: caller.pid,
            exe_path: caller.exe_path.clone(),
            ancestry: context.ancestry,
            terminal: context.terminal,
        };
        let fut = async {
            let gate = self.confirm_gate.clone().lock_owned().await;
            if secret_key.strong_count() == 0 {
                return ConfirmDecision::Rejected;
            }
            let checker = Arc::new(PasswordChecker {
                account,
                secret_key,
                _gate: gate,
            });
            self.cfg.confirmer.confirm(&req, checker).await
        };
        let decision = tokio::time::timeout_at(deadline, fut).await;
        match decision {
            Ok(_) if tokio::time::Instant::now() >= deadline => {
                Err(AgentError::denied(DeniedReason::Timeout, "确认已超时"))
            }
            Err(_) => Err(AgentError::denied(
                DeniedReason::Timeout,
                format!("{} 秒内没有确认", self.cfg.confirm_timeout.as_secs()),
            )),
            Ok(ConfirmDecision::Approved) => Ok(()),
            Ok(ConfirmDecision::Rejected) => Err(AgentError::denied(
                DeniedReason::UserRejected,
                "用户拒绝了这次读取",
            )),
            Ok(ConfirmDecision::Unavailable(m)) => {
                Err(AgentError::denied(DeniedReason::UserRejected, m))
            }
        }
    }

    /// 处理一个请求。
    pub async fn handle(&self, caller: &Caller, req: Request) -> Response {
        let gate = ChannelGate::new(caller.channel, &self.channel_state());
        self.handle_on(caller, req, gate).await
    }

    pub(crate) async fn handle_on(
        &self,
        caller: &Caller,
        req: Request,
        gate: ChannelGate,
    ) -> Response {
        match self.dispatch(caller, req, gate).await {
            Ok(r) => r,
            Err(e) => e.into_response(),
        }
    }

    async fn dispatch(
        &self,
        caller: &Caller,
        req: Request,
        gate: ChannelGate,
    ) -> AgentResult<Response> {
        if let Err(e) = policy::check_channel(caller.channel, &req) {
            self.audit(
                caller,
                LogAction::Admin,
                None,
                vec![],
                LogOutcome::Denied,
                Some(format!("渠道不允许：{}", req.name())),
            );
            return Err(e);
        }
        if let Err(e) = policy::check_enabled(
            caller.channel,
            &req,
            gate.effective_settings(self.channel_state()),
        ) {
            self.audit(
                caller,
                LogAction::Admin,
                None,
                vec![],
                LogOutcome::Denied,
                Some(format!("渠道已关闭：{}", req.name())),
            );
            return Err(e);
        }
        if !req.works_while_locked() {
            if !self.is_initialized() {
                return Err(AgentError::not_initialized());
            }
            if !self.is_unlocked() {
                return Err(AgentError::locked());
            }
        }
        // 涉及身份或远端切换的请求与后台同步互斥，Lock 不等网络。
        let epoch = self.epoch();
        let _gate = if matches!(
            &req,
            Request::Init(_)
                | Request::Unlock(_)
                | Request::Join(_)
                | Request::JoinStatus
                | Request::ChangePassword(_)
                | Request::ServerConnect(_)
                | Request::ServerDisconnect
                | Request::BackupRestore(_)
                | Request::RestoreItem(_)
                | Request::PurgeItem(_)
        ) {
            let g = self.sync_gate.lock().await;
            self.check_epoch(epoch)?;
            Some(g)
        } else {
            None
        };
        match req {
            Request::Hello(_) => Ok(Response::Hello(self.hello_reply())),
            Request::Status => {
                let mut s = self.status()?;
                if caller.channel == Channel::Mcp
                    || caller.channel == Channel::Cli
                        && !gate.effective_settings(self.channel_state()).cli
                {
                    s.shared_groups.clear();
                }
                Ok(Response::Status(s))
            }
            Request::OpenDesktop => {
                crate::desktop::open(self.cfg.desktop_path.as_deref())?;
                Ok(Response::Ok)
            }
            Request::Unlock(r) => self.unlock(caller, r.password).await.map(|_| Response::Ok),
            Request::Lock => {
                self.lock_now();
                self.audit(
                    caller,
                    LogAction::Lock,
                    None,
                    vec![],
                    LogOutcome::Allowed,
                    None,
                );
                Ok(Response::Ok)
            }
            Request::List(r) => Ok(Response::Items(self.list(&r)?)),
            Request::Search(r) => Ok(Response::Items(self.search(&r)?)),
            Request::GetItem(r) => Ok(Response::Item(self.get_item(caller, &r)?)),
            Request::Reveal(r) => self.reveal(caller, r).await.map(Response::Revealed),
            Request::ResolveRefs(r) => self.resolve_refs(caller, r).await.map(Response::Resolved),
            Request::CreateItem(r) => self.create_item(caller, r).map(Response::ItemSaved),
            Request::UpdateItem(r) => self.update_item(caller, r).await.map(Response::ItemSaved),
            Request::TrashItem(r) => self.trash_item(caller, r.item_id).map(Response::ItemSaved),
            Request::RestoreItem(r) => self.restore_item(caller, r).await.map(Response::ItemSaved),
            Request::History(r) => self.history(r.item_id).map(Response::History),
            Request::PurgeItem(r) => self
                .purge_item(caller, r.item_id)
                .await
                .map(|_| Response::Ok),
            Request::ListGroups => Ok(Response::Groups(self.list_groups()?)),
            Request::CreateGroup(r) => self.create_group(caller, r).map(Response::GroupSaved),
            Request::UpdateGroup(r) => self.update_group(caller, r).map(Response::GroupSaved),
            Request::Templates => self.templates().map(Response::Templates),
            Request::Totp(r) => self.totp(caller, r).await.map(Response::Totp),
            Request::GeneratePassword(p) => {
                let value = generate_password(&p, &mut *lock(&self.rng))?;
                Ok(Response::Password(GeneratedPassword { value }))
            }
            Request::Devices => self.devices().await.map(Response::Devices),
            Request::ApproveDevice(r) => self.approve_device(caller, r).await.map(|_| Response::Ok),
            Request::RevokeDevice(r) => self.revoke_device(caller, r).await.map(|_| Response::Ok),
            Request::Log(r) => Ok(Response::Log(LogEntries {
                entries: lock(&self.log).query(&r)?,
            })),
            Request::Import1pux(r) => self.import_1pux(caller, r).map(Response::ImportReport),
            Request::Export(r) => self.export(caller, r).await.map(Response::Exported),
            Request::ChangePassword(r) => {
                self.change_password(caller, r).await.map(|_| Response::Ok)
            }
            Request::FillCandidates(r) => self.fill_candidates(&r).map(Response::FillCandidates),
            Request::CheckLogin(r) => self.check_login(&r).map(Response::LoginCheck),
            Request::SaveLogin(r) => self.save_login(caller, r).await.map(Response::ItemSaved),
            Request::PasswordCheckup(r) => self
                .password_checkup(caller, r)
                .await
                .map(Response::PasswordCheckup),
            Request::ServerConnect(r) => self.server_connect(caller, r).await.map(Response::Status),
            Request::ServerDisconnect => self.server_disconnect(caller).await.map(Response::Status),
            Request::BackupNow => self.backup_now(caller).map(Response::BackupDone),
            Request::BackupList => self.backup_list().map(Response::Backups),
            Request::BackupConfig(r) => self.backup_config(&r).map(Response::BackupSettings),
            Request::ChannelConfig(r) => self
                .http
                .channels(self, caller, r)
                .await
                .map(Response::ChannelSettings),
            Request::McpHttpConfig(r) => self
                .http
                .configure(self, caller, r)
                .await
                .map(Response::McpHttpSettings),
            Request::BackupRestore(r) => {
                self.backup_restore(caller, r).await.map(Response::Restored)
            }
            Request::Init(r) => self.init(caller, r).await.map(Response::Initialized),
            Request::Join(r) => self.join(r).await.map(Response::JoinState),
            Request::JoinStatus => self.join_status().await.map(Response::JoinState),
            Request::Sync => self.sync_now().await.map(Response::Synced),
            r @ (Request::ShareInvite(_)
            | Request::ShareInviteCancel(_)
            | Request::ShareList
            | Request::ShareApprove(_)
            | Request::ShareReject(_)
            | Request::ShareSetRole(_)
            | Request::ShareRemove(_)
            | Request::ShareRotation(_)
            | Request::ShareJoin(_)
            | Request::ShareJoinStatus(_)
            | Request::ShareJoins
            | Request::ShareLeave(_)) => self.sharing_request(caller, r).await,
            Request::EmergencyKit => self.emergency_kit(caller).await.map(Response::EmergencyKit),
            Request::AddAttachment(r) => self.add_attachment(caller, r).map(Response::ItemSaved),
            Request::SaveAttachment(r) => {
                self.save_attachment(caller, r).await.map(|_| Response::Ok)
            }
        }
    }

    // ------------------------------------------------------------------
    // 状态、解锁
    // ------------------------------------------------------------------

    pub(crate) fn hello_reply(&self) -> HelloReply {
        HelloReply {
            agent_version: crate::VERSION.into(),
            protocol_version: PROTOCOL_VERSION,
            initialized: self.is_initialized(),
            locked: !self.is_unlocked(),
        }
    }

    /// 状态。
    pub fn status(&self) -> AgentResult<StatusInfo> {
        let mut shared_groups = Vec::new();
        let mut warnings = Vec::new();
        let mut moves = Vec::new();
        let locked = {
            let state = lock(&self.state);
            if let Some(u) = state.as_ref() {
                if u.shares.claim_rollback {
                    warnings
                        .push("rollback_detected：已验证的共享申请或邀请可能被替换或回滚".into());
                }
                for link in u.shares.links.values() {
                    shared_groups.push(link.status.clone());
                    moves.extend(link.db.pending_move_ids()?);
                }
                shared_groups.extend(u.shares.unavailable.values().cloned());
            }
            state.is_none()
        };
        // 先读开关再拿库锁：channel_config 是先拿开关写锁再拿库锁，顺序反过来会互相卡死
        let channels = self.channel_settings();
        let store = lock(&self.store);
        if !locked {
            moves.extend(store.pending_move_ids()?);
        }
        if !moves.is_empty() {
            moves.sort_unstable();
            let ids = moves
                .iter()
                .map(Uuid::to_string)
                .collect::<Vec<_>>()
                .join("、");
            warnings.push(format!("move_incomplete：移动未完成，请核对原条目 {ids}，重新移动到目标组以补回收，选择原组可保留两份"));
        }
        let initialized = store.meta_get(meta::ACCOUNT)?.is_some();
        let account: Option<AccountInfo> = store.meta_json(meta::ACCOUNT)?;
        let mode = match store.meta_get(meta::MODE)?.as_deref() {
            Some("sync") => Some(Mode::Sync),
            Some("local") => Some(Mode::Local),
            _ => None,
        };
        let rt = lock(&self.runtime);
        warnings.extend(rt.sync_error.clone());
        Ok(StatusInfo {
            shared_groups,
            agent_version: crate::VERSION.into(),
            initialized,
            locked,
            mode,
            account_id: account.map(|a| a.account_id),
            device_id: store
                .meta_get(meta::DEVICE_ID)?
                .and_then(|s| Uuid::parse_str(&s).ok()),
            device_name: store.meta_get(meta::DEVICE_NAME)?,
            server_url: store.meta_get(meta::SERVER_URL)?,
            last_sync_at: store.meta_time(meta::LAST_SYNC)?,
            sync_error: (!warnings.is_empty()).then(|| warnings.join("；")),
            pending_changes: if mode == Some(Mode::Sync) {
                store.pending_count()?
            } else {
                0
            },
            last_backup_at: store.meta_time(meta::LAST_BACKUP)?,
            backup_error: rt.backup_error.clone(),
            ssh_agent: rt.ssh.clone(),
            mcp_http: Some(self.http.status()),
            channels,
        })
    }

    /// 当前本机接入开关。
    pub fn channel_settings(&self) -> ChannelSettings {
        self.channels.borrow().settings
    }

    /// 当前开关和各渠道被关掉的次数（本机通道据此判断连接是否还能用）。
    pub(crate) fn channel_state(&self) -> ChannelState {
        *self.channels.borrow()
    }

    /// 订阅本机接入开关的变化（本机通道用来断开被关掉的渠道）。
    pub(crate) fn subscribe_channels(&self) -> tokio::sync::watch::Receiver<ChannelState> {
        self.channels.subscribe()
    }

    /// `channel_config`：查看 / 修改本机接入开关（渠道规则保证只有桌面程序能改）。
    pub(crate) fn channel_config(
        &self,
        caller: &Caller,
        r: ChannelConfigRequest,
    ) -> AgentResult<ChannelSettings> {
        if r.cli.is_none() && r.mcp.is_none() {
            return Ok(self.channel_settings());
        }
        // 读当前值、合并、写库、发布在同一把锁里完成（watch 的写锁 + 库锁），
        // 两个同时到的修改不会互相覆盖，库和内存的先后顺序也一致
        let mut result: AgentResult<ChannelSettings> = Ok(ChannelSettings::default());
        self.channels.send_if_modified(|st| {
            let mut next = st.settings;
            if let Some(v) = r.cli {
                next.cli = v;
            }
            if let Some(v) = r.mcp {
                next.mcp = v;
            }
            let store = lock(&self.store);
            let saved = store.atomic(|| {
                store.meta_set(meta::CHANNEL_CLI, if next.cli { "true" } else { "false" })?;
                store.meta_set(meta::CHANNEL_MCP, if next.mcp { "true" } else { "false" })?;
                Ok(())
            });
            if let Err(e) = saved {
                result = Err(e);
                return false;
            }
            // 关掉一次就记一次：连接建立后只要它的渠道被关过（哪怕随后又打开），这条连接就作废
            if st.settings.cli && !next.cli {
                st.cli_closed += 1;
            }
            if st.settings.mcp && !next.mcp {
                st.mcp_closed += 1;
            }
            st.settings = next;
            result = Ok(next);
            true
        });
        let next = result?;
        let onoff = |b: bool| if b { "开" } else { "关" };
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            LogOutcome::Allowed,
            Some(format!(
                "本机接入：命令行{}，MCP{}",
                onoff(next.cli),
                onoff(next.mcp)
            )),
        );
        Ok(next)
    }

    /// 记下 SSH 代理状态（`status` 里报告）。
    pub fn set_ssh_status(&self, s: SshAgentStatus) {
        lock(&self.runtime).ssh = Some(s);
    }

    fn load_identity(&self) -> AgentResult<(AccountInfo, SecretKey, Uuid)> {
        let store = lock(&self.store);
        crate::backup::finish_restore(&store, &self.cfg.paths.secret_key_file())?;
        let account: AccountInfo = store
            .meta_json(meta::ACCOUNT)?
            .ok_or_else(AgentError::not_initialized)?;
        let device_id = store
            .meta_get(meta::DEVICE_ID)?
            .and_then(|s| Uuid::parse_str(&s).ok())
            .ok_or_else(|| AgentError::internal("本地库缺少设备编号"))?;
        drop(store);
        let (sk_account, sk) = secret_store::load_secret_key(&self.cfg.paths.secret_key_file())?
            .ok_or_else(|| {
                AgentError::new(
                    LocalErrorCode::UnlockFailed,
                    "本机没有额外密钥文件，请用应急卡上的额外密钥重新加入或恢复",
                )
            })?;
        if sk_account != account.account_id || !sk.belongs_to(account.account_id) {
            return Err(AgentError::new(
                LocalErrorCode::UnlockFailed,
                "本机的额外密钥不属于这个账户",
            ));
        }
        Ok((account, sk, device_id))
    }

    /// 用主密码算钥匙（Argon2，放到阻塞线程）。
    pub(crate) async fn derive_identity(
        account: &AccountInfo,
        password: &SecretString,
        sk: &SecretKey,
    ) -> AgentResult<pw_core::share::Identity> {
        let (a, p, k) = (account.clone(), password.clone(), sk.clone());
        tokio::task::spawn_blocking(move || pw_core::share::unlock_identity(&a, p.expose(), &k))
            .await
            .map_err(|_| AgentError::internal("解锁线程异常"))?
            .map_err(AgentError::from)
    }

    /// 解锁。
    pub(crate) async fn unlock(&self, caller: &Caller, password: SecretString) -> AgentResult<()> {
        if !self.is_initialized() {
            return Err(AgentError::not_initialized());
        }
        if self.is_unlocked() {
            return Ok(());
        }
        let epoch = self.epoch();
        let (mut account, sk, device_id) = self.load_identity()?;
        let mut res = Self::derive_identity(&account, &password, &sk).await;
        if self.mode() == Some(Mode::Sync) {
            // 可能别的设备改了主密码：从服务端取最新钥匙包再试一次
            if let Ok(remote) = self.remote() {
                if let Ok(fresh) = remote.account().await {
                    if fresh.account_id == account.account_id
                        && fresh.keyset.version > account.keyset.version
                    {
                        res = Self::derive_identity(&fresh, &password, &sk).await;
                        if res.is_ok() {
                            self.accept_keyset(&fresh)?;
                            account = fresh;
                        }
                    }
                }
            }
        }
        let amk = match res {
            Ok(k) => k,
            Err(e) => {
                self.audit(
                    caller,
                    LogAction::Unlock,
                    None,
                    vec![],
                    LogOutcome::Failed,
                    None,
                );
                return Err(e);
            }
        };
        let u = {
            let store = lock(&self.store);
            Unlocked::load(account, amk, sk, device_id, &store)?
        };
        {
            let mut st = lock(&self.state);
            self.check_epoch(epoch)?;
            *st = Some(u);
        }
        self.audit(
            caller,
            LogAction::Unlock,
            None,
            vec![],
            LogOutcome::Allowed,
            None,
        );
        self.after_unlock();
        Ok(())
    }

    /// 解锁后：距上次备份超过 24 小时就备份；叫醒同步。
    pub(crate) fn after_unlock(&self) {
        if self.load_links().is_err() {
            tracing::warn!("部分共享缓存不可用");
        }
        if let Err(e) = self.maybe_backup(true) {
            tracing::warn!("自动备份失败：{e}");
        }
        self.notify.notify_one();
    }

    /// 接受服务端给的钥匙包（防回滚：版本不能比见过的小）。
    pub(crate) fn accept_keyset(&self, fresh: &AccountInfo) -> AgentResult<()> {
        let mut st = lock(&self.state);
        let store = lock(&self.store);
        let seen: u64 = store
            .meta_get(meta::KEYSET_SEEN)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if fresh.keyset.version == 0 || fresh.keyset.version < seen {
            return Err(AgentError::new(
                LocalErrorCode::RollbackDetected,
                format!(
                    "服务端的钥匙包是第 {} 版，但本机见过第 {seen} 版：可能被回滚",
                    fresh.keyset.version
                ),
            ));
        }
        fresh.kdf.validate()?;
        store.atomic(|| {
            store.meta_set_json(meta::ACCOUNT, fresh)?;
            store.meta_set(meta::KEYSET_SEEN, &fresh.keyset.version.to_string())?;
            store.meta_set_time(meta::CHANGED, self.now())
        })?;
        if let Some(u) = st.as_mut() {
            u.account = fresh.clone();
            u.revision = Arc::new(());
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // 读：列表、搜索、详情、历史
    // ------------------------------------------------------------------

    pub(crate) fn with_state<T>(
        &self,
        f: impl FnOnce(&Unlocked) -> AgentResult<T>,
    ) -> AgentResult<T> {
        let st = lock(&self.state);
        let u = st.as_ref().ok_or_else(AgentError::locked)?;
        f(u)
    }

    fn list(&self, r: &ListRequest) -> AgentResult<ItemList> {
        self.with_state(|u| {
            let mut items: Vec<ItemSummary> = u
                .items
                .iter()
                .filter(|(_, s)| s.item.trashed == r.trashed)
                .filter(|(_, s)| r.group_id.is_none_or(|g| g == s.group_id))
                .filter(|(_, s)| r.template.as_ref().is_none_or(|t| &s.item.template == t))
                .filter(|(_, s)| r.tag.as_ref().is_none_or(|t| s.item.tags.contains(t)))
                .map(|(id, s)| {
                    let gname = u.groups.get(&s.group_id).map(|g| g.group.name.as_str());
                    summary(*id, s.group_id, gname.unwrap_or(""), s.version, &s.item)
                })
                .collect();
            items.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
            Ok(ItemList { items })
        })
    }

    fn search(&self, r: &SearchRequest) -> AgentResult<ItemList> {
        let q = r.query.to_lowercase();
        self.with_state(|u| {
            let hit = |it: &Item| {
                q.is_empty()
                    || it.title.to_lowercase().contains(&q)
                    || it.urls.iter().any(|x| x.to_lowercase().contains(&q))
                    || it.tags.iter().any(|x| x.to_lowercase().contains(&q))
                    || it
                        .fields
                        .iter()
                        .any(|f| f.label.to_lowercase().contains(&q))
            };
            let mut items: Vec<ItemSummary> = u
                .items
                .iter()
                .filter(|(_, s)| !s.item.trashed && hit(&s.item))
                .filter(|(_, s)| r.group_id.is_none_or(|g| g == s.group_id))
                .map(|(id, s)| {
                    let gname = u.groups.get(&s.group_id).map(|g| g.group.name.as_str());
                    summary(*id, s.group_id, gname.unwrap_or(""), s.version, &s.item)
                })
                .collect();
            // 标题命中的排前面
            items.sort_by(|a, b| {
                let ka = !a.title.to_lowercase().contains(&q);
                let kb = !b.title.to_lowercase().contains(&q);
                ka.cmp(&kb).then(a.title.cmp(&b.title))
            });
            if let Some(l) = r.limit {
                items.truncate(l as usize);
            }
            Ok(ItemList { items })
        })
    }

    fn selected_item(
        &self,
        u: &Unlocked,
        id: Uuid,
        version: Option<u64>,
    ) -> AgentResult<(u64, Uuid, Item)> {
        let s = u.item(id)?;
        if let Some(v) = version.filter(|v| *v != s.version) {
            let db = lock(&self.store);
            let db = u.database(&db, s.group_id);
            let row = db
                .version(id, v)?
                .ok_or_else(|| AgentError::not_found("没有这个版本"))?;
            return Ok((v, row.group_id, u.open_item_row(db, &row)?));
        }
        Ok((s.version, s.group_id, s.item.clone()))
    }
    fn get_item(&self, caller: &Caller, r: &GetItemRequest) -> AgentResult<ItemDetail> {
        let st = lock(&self.state);
        let u = st.as_ref().ok_or_else(AgentError::locked)?;
        let s = u.item(r.item_id)?;
        let (version, group_id, item) = self.selected_item(u, r.item_id, r.version)?;
        let gname = u
            .groups
            .get(&group_id)
            .map(|g| g.group.name.as_str())
            .unwrap_or_default();
        let hide = caller.channel == Channel::Mcp
            || item.sensitivity == Sensitivity::High
            || s.item.sensitivity == Sensitivity::High;
        if !hide && !item.notes.is_empty() {
            self.audit(
                caller,
                LogAction::Read,
                Some((r.item_id, item.title.clone())),
                vec![NOTES_FIELD_ID.into()],
                LogOutcome::Allowed,
                None,
            );
        }
        Ok(ItemDetail {
            summary: summary(r.item_id, group_id, gname, version, &item),
            notes: if hide {
                String::new()
            } else {
                item.notes.clone()
            },
            attachments: item
                .attachments
                .iter()
                .map(|a| AttachmentMeta {
                    blob_id: a.blob_id,
                    name: a.name.clone(),
                    size: a.size,
                })
                .collect(),
            created_at: item.created_at,
            updated_by_device: item.updated_by_device,
        })
    }

    fn history(&self, item_id: Uuid) -> AgentResult<HistoryList> {
        let st = lock(&self.state);
        let u = st.as_ref().ok_or_else(AgentError::locked)?;
        let store = lock(&self.store);
        let own_name = store.meta_get(meta::DEVICE_NAME)?;
        let mut versions: Vec<HistoryEntry> = u
            .item_history(&store, item_id)?
            .into_iter()
            .map(|(v, it)| HistoryEntry {
                version: v,
                title: it.title.clone(),
                updated_at: it.updated_at,
                updated_by_device: it.updated_by_device,
                device_name: if it.updated_by_device == u.device_id {
                    own_name.clone()
                } else {
                    u.shares
                        .owned
                        .iter()
                        .flat_map(|g| &g.members)
                        .find(|m| m.member_id == it.updated_by_device)
                        .map(|m| m.member_name.clone())
                        .or_else(|| {
                            u.shares
                                .links
                                .values()
                                .find(|c| c.link.member_id == it.updated_by_device)
                                .map(|c| c.link.member_name.clone())
                        })
                        .or_else(|| u.shares.devices.get(&it.updated_by_device).cloned())
                        .or_else(|| Some(it.updated_by_device.to_string()))
                },
                trashed: it.trashed,
            })
            .collect();
        versions.reverse();
        Ok(HistoryList { item_id, versions })
    }

    // ------------------------------------------------------------------
    // 读明文：reveal、resolve_refs、totp
    // ------------------------------------------------------------------

    async fn reveal(&self, caller: &Caller, r: RevealRequest) -> AgentResult<RevealedValues> {
        let (title, high, ai_readable, field_ids, revision) = self.with_state(|u| {
            let s = u.item(r.item_id)?;
            let (_, _, item) = self.selected_item(u, r.item_id, r.version)?;
            let ids = if r.field_ids.is_empty() {
                let mut ids = item.fields.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
                if !item.notes.is_empty() {
                    ids.push(NOTES_FIELD_ID.into());
                }
                ids
            } else {
                if r.field_ids
                    .iter()
                    .any(|id| id != NOTES_FIELD_ID && item.field(id).is_none())
                {
                    return Err(AgentError::not_found("条目里没有这个字段"));
                }
                r.field_ids.clone()
            };
            Ok((
                s.item.title.clone(),
                s.item.sensitivity == Sensitivity::High || item.sensitivity == Sensitivity::High,
                s.item.ai_readable && item.ai_readable,
                ids,
                u.revision.clone(),
            ))
        })?;
        let detail = Some(format!("{:?}", r.purpose).to_lowercase());
        let item_ref = Some((r.item_id, title.clone()));
        if caller.channel == Channel::Mcp && !ai_readable {
            self.audit(
                caller,
                LogAction::Read,
                item_ref,
                field_ids,
                LogOutcome::Denied,
                detail,
            );
            return Err(AgentError::denied(
                DeniedReason::NotAiReadable,
                "这个条目没有打开“AI 可读”，AI 只能拿引用（pw run）",
            ));
        }
        let mut outcome = LogOutcome::Allowed;
        if high {
            if let Err(e) = self.confirm(caller, format!("读取「{title}」")).await {
                self.audit(
                    caller,
                    LogAction::Read,
                    item_ref,
                    field_ids,
                    LogOutcome::Denied,
                    detail,
                );
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }
        let res = (|| {
            let st = lock(&self.state);
            let u = st.as_ref().ok_or_else(AgentError::locked)?;
            u.check_revision(&revision)?;
            let (version, _, item) = self.selected_item(u, r.item_id, r.version)?;
            let mut fields = Vec::new();
            let mut bytes = 0usize;
            for id in &field_ids {
                if id == NOTES_FIELD_ID {
                    bytes += item.notes.len();
                    if bytes > pw_proto::codec::MAX_FRAME_LEN {
                        return Err(AgentError::invalid("响应超出消息上限"));
                    }
                    fields.push(notes_field(&item));
                    continue;
                }
                let f = item
                    .field(id)
                    .ok_or_else(|| AgentError::not_found(format!("条目里没有字段 {id}")))?;
                bytes += f.label.len() + f.value.len();
                if bytes > pw_proto::codec::MAX_FRAME_LEN {
                    return Err(AgentError::invalid("响应超出消息上限"));
                }
                fields.push(RevealedField {
                    field_id: f.id.clone(),
                    label: f.label.clone(),
                    kind: f.kind.clone(),
                    value: f.value.clone(),
                });
            }
            Ok(RevealedValues {
                item_id: r.item_id,
                version,
                fields,
            })
        })();
        let o = if res.is_ok() {
            outcome
        } else {
            LogOutcome::Failed
        };
        self.audit(caller, LogAction::Read, item_ref, field_ids, o, detail);
        res
    }

    async fn resolve_refs(
        &self,
        caller: &Caller,
        r: ResolveRefsRequest,
    ) -> AgentResult<ResolvedRefs> {
        // 先解析出 (引用, 条目, 字段)，再按敏感度合并确认
        let mut targets: Vec<(String, Uuid, String, String, Sensitivity)> = Vec::new();
        let revision = self.with_state(|u| {
            let groups: Vec<GroupEntry<'_>> = u
                .groups
                .iter()
                .map(|(id, g)| GroupEntry {
                    id: *id,
                    name: &g.group.name,
                })
                .collect();
            let items: Vec<ItemEntry<'_>> = u
                .items
                .iter()
                .map(|(id, s)| ItemEntry {
                    id: *id,
                    group_id: s.group_id,
                    item: &s.item,
                })
                .collect();
            let mut bytes = 0;
            for (index, text) in r.refs.iter().enumerate() {
                let parsed = Reference::parse(text)
                    .map_err(|_| AgentError::invalid(format!("第 {} 个引用无效", index + 1)))?;
                let res = parsed.resolve(&groups, &items).map_err(|e| {
                    let err = AgentError::from(e);
                    AgentError::new(
                        err.code()
                            .cloned()
                            .unwrap_or(LocalErrorCode::InvalidRequest),
                        format!("第 {} 个引用无法解析", index + 1),
                    )
                })?;
                bytes += res.item.title.len() + res.field.id.len();
                if bytes > pw_proto::codec::MAX_FRAME_LEN {
                    return Err(AgentError::invalid("引用过多"));
                }
                targets.push((
                    text.clone(),
                    res.item_id,
                    res.field.id.clone(),
                    res.item.title.clone(),
                    res.item.sensitivity,
                ));
            }
            Ok(u.revision.clone())
        })?;
        let high: Vec<&str> = {
            let mut seen = std::collections::HashSet::new();
            targets
                .iter()
                .filter(|t| t.4 == Sensitivity::High && seen.insert(t.1))
                .map(|t| t.3.as_str())
                .collect()
        };
        let detail = Some(format!("{:?}", r.purpose).to_lowercase());
        let mut outcome = LogOutcome::Allowed;
        if !high.is_empty() {
            let titles = high
                .iter()
                .map(|t| format!("「{t}」"))
                .collect::<Vec<_>>()
                .join("、");
            if let Err(e) = self.confirm(caller, format!("读取 {titles}")).await {
                for t in &targets {
                    self.audit(
                        caller,
                        LogAction::Read,
                        Some((t.1, t.3.clone())),
                        vec![t.2.clone()],
                        LogOutcome::Denied,
                        detail.clone(),
                    );
                }
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }
        let values = self.with_state(|u| {
            u.check_revision(&revision)?;
            let mut out = Vec::new();
            let mut bytes = 0;
            for (text, item_id, field_id, _, _) in &targets {
                let s = u.item(*item_id)?;
                let f = s
                    .item
                    .field(field_id)
                    .ok_or_else(|| AgentError::not_found("字段已被删除"))?;
                bytes += f.value.len();
                if bytes > pw_proto::codec::MAX_FRAME_LEN {
                    return Err(AgentError::invalid("响应超出消息上限"));
                }
                out.push(ResolvedRef {
                    reference: text.clone(),
                    item_id: *item_id,
                    field_id: field_id.clone(),
                    value: f.value.clone(),
                });
            }
            Ok(out)
        })?;
        for t in &targets {
            let o = if t.4 == Sensitivity::High {
                outcome
            } else {
                LogOutcome::Allowed
            };
            self.audit(
                caller,
                LogAction::Read,
                Some((t.1, t.3.clone())),
                vec![t.2.clone()],
                o,
                detail.clone(),
            );
        }
        Ok(ResolvedRefs { values })
    }

    /// 找到一个字段：返回 (条目编号, 字段编号, 标题, 敏感度, AI 可读)。
    fn locate_totp(
        &self,
        target: &FieldTarget,
    ) -> AgentResult<(Uuid, String, String, Sensitivity, bool, Arc<()>)> {
        self.with_state(|u| match target {
            FieldTarget::Reference { reference } => {
                let parsed = Reference::parse(reference)?;
                let groups: Vec<GroupEntry<'_>> = u
                    .groups
                    .iter()
                    .map(|(id, g)| GroupEntry {
                        id: *id,
                        name: &g.group.name,
                    })
                    .collect();
                let items: Vec<ItemEntry<'_>> = u
                    .items
                    .iter()
                    .map(|(id, s)| ItemEntry {
                        id: *id,
                        group_id: s.group_id,
                        item: &s.item,
                    })
                    .collect();
                let res = parsed.resolve(&groups, &items)?;
                Ok((
                    res.item_id,
                    res.field.id.clone(),
                    res.item.title.clone(),
                    res.item.sensitivity,
                    res.item.ai_readable,
                    u.revision.clone(),
                ))
            }
            FieldTarget::Id { item_id, field_id } => {
                let s = u.item(*item_id)?;
                let f = match field_id {
                    Some(id) => s.item.field(id),
                    None => configured_totp(&s.item),
                }
                .ok_or_else(|| AgentError::not_found("条目里没有这个字段"))?;
                Ok((
                    *item_id,
                    f.id.clone(),
                    s.item.title.clone(),
                    s.item.sensitivity,
                    s.item.ai_readable,
                    u.revision.clone(),
                ))
            }
        })
    }

    async fn totp(&self, caller: &Caller, r: TotpRequest) -> AgentResult<TotpValue> {
        let (item_id, field_id, title, sens, ai, revision) = self.locate_totp(&r.target)?;
        let item_ref = Some((item_id, title.clone()));
        if caller.channel == Channel::Mcp && !ai {
            self.audit(
                caller,
                LogAction::Totp,
                item_ref,
                vec![field_id],
                LogOutcome::Denied,
                None,
            );
            return Err(AgentError::denied(
                DeniedReason::NotAiReadable,
                "这个条目没有打开“AI 可读”",
            ));
        }
        let mut outcome = LogOutcome::Allowed;
        if sens == Sensitivity::High {
            if let Err(e) = self
                .confirm(caller, format!("取「{title}」的一次性验证码"))
                .await
            {
                self.audit(
                    caller,
                    LogAction::Totp,
                    item_ref,
                    vec![field_id],
                    LogOutcome::Denied,
                    None,
                );
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }
        let res = self.with_state(|u| {
            u.check_revision(&revision)?;
            let s = u.item(item_id)?;
            let f = s
                .item
                .field(&field_id)
                .ok_or_else(|| AgentError::not_found("字段已被删除"))?;
            let t = Totp::parse(f.value.expose())?;
            let code = t.now(self.cfg.clock.as_ref());
            Ok(TotpValue {
                code: SecretString::new(code.code.clone()),
                remaining_secs: code.remaining_secs,
                period: code.period,
            })
        });
        let o = if res.is_ok() {
            outcome
        } else {
            LogOutcome::Failed
        };
        self.audit(caller, LogAction::Totp, item_ref, vec![field_id], o, None);
        res
    }

    // ------------------------------------------------------------------
    // 写：条目
    // ------------------------------------------------------------------

    /// 在锁里做一次写操作：拿到 状态、本地库、随机数、当前时间、是否待推送。
    pub(crate) fn write<T>(
        &self,
        f: impl FnOnce(&mut Unlocked, &Store, &mut AgentRng, DateTime<Utc>, bool) -> AgentResult<T>,
    ) -> AgentResult<T> {
        let now = self.now();
        let r = {
            let mut st = lock(&self.state);
            let u = st.as_mut().ok_or_else(AgentError::locked)?;
            let store = lock(&self.store);
            let pending = store.meta_get(meta::MODE)?.as_deref() == Some("sync");
            let mut rng = lock(&self.rng);
            let before = store.total_changes();
            let result = store.atomic(|| {
                let value = f(u, &store, &mut rng, now, pending)?;
                store.meta_set_time(meta::CHANGED, now)?;
                Ok(value)
            });
            if result.is_ok() {
                u.revision = Arc::new(());
            } else if store.total_changes() != before && u.reload(&store).is_err() {
                *st = None;
            }
            result?
        };
        self.notify.notify_one();
        Ok(r)
    }

    fn templates_list(&self) -> AgentResult<Vec<pw_core::template::Template>> {
        let path = self.cfg.paths.templates_file();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(AgentError::io("读模板文件", e)),
        };
        Ok(load_templates(text.as_deref())?)
    }

    fn templates(&self) -> AgentResult<TemplateList> {
        Ok(TemplateList {
            templates: self.templates_list()?,
            user_file: Some(
                self.cfg
                    .paths
                    .templates_file()
                    .to_string_lossy()
                    .into_owned(),
            ),
        })
    }

    fn create_item(&self, caller: &Caller, r: CreateItemRequest) -> AgentResult<ItemSaved> {
        let templates = self.templates_list()?;
        let d = r.item;
        if d.title.trim().is_empty() {
            return Err(AgentError::invalid("标题不能为空"));
        }
        let title = d.title.clone();
        let saved = self.write(|u, store, rng, now, pending| {
            let group_default = u.group(r.group_id)?.group.default_sensitivity;
            let tpl = find_template(&templates, &d.template);
            let mut item = match (tpl, d.fields.is_empty()) {
                (Some(t), true) => {
                    t.instantiate(d.title.clone(), group_default, now, u.device_id, rng)
                }
                (tpl, _) => {
                    let sens = tpl.and_then(|t| t.sensitivity).unwrap_or(group_default);
                    let mut it =
                        Item::new(d.template.clone(), d.title.clone(), sens, now, u.device_id);
                    for f in &d.fields {
                        let mut nf =
                            Field::new(f.label.clone(), f.kind.clone(), f.value.clone(), rng);
                        while it.field(&nf.id).is_some() {
                            nf.id = pw_core::model::new_field_id(rng);
                        }
                        it.fields.push(nf);
                    }
                    it
                }
            };
            if let Some(s) = d.sensitivity {
                item.sensitivity = s;
            }
            item.urls = d.urls.clone();
            item.notes = d.notes.clone();
            item.tags = d.tags.clone();
            item.ai_readable = d.ai_readable;
            crate::ssh::fill_ssh_public_fields(&mut item, rng);
            u.create_item(store, pending, r.group_id, item, now, rng, None)
        })?;
        self.audit(
            caller,
            LogAction::Create,
            Some((saved.item_id, title)),
            vec![],
            LogOutcome::Allowed,
            None,
        );
        Ok(saved)
    }

    async fn update_item(&self, caller: &Caller, r: UpdateItemRequest) -> AgentResult<ItemSaved> {
        let (title, sens, version, trashed, revision) = self.with_state(|u| {
            let s = u.item(r.item_id)?;
            Ok((
                s.item.title.clone(),
                s.item.sensitivity,
                s.version,
                s.item.trashed,
                u.revision.clone(),
            ))
        })?;
        let resuming = r.move_to_group.is_some() && self.resume_move(&r)?.is_some();
        if let Some(b) = r.base_version {
            if b != version && !(resuming && trashed) {
                return Err(AgentError::new(
                    LocalErrorCode::Conflict,
                    format!("条目已更新到第 {version} 版（你看到的是第 {b} 版），请刷新后再改"),
                ));
            }
        }
        if trashed && !resuming {
            return Err(AgentError::invalid("条目在回收站里，请先恢复"));
        }
        let mut outcome = LogOutcome::Allowed;
        if !r.patch.add_attachments.is_empty() {
            return Err(AgentError::invalid("请通过 add_attachment 添加附件"));
        }
        if sens == Sensitivity::High {
            if let Err(e) = self.confirm(caller, format!("修改「{title}」")).await {
                self.audit(
                    caller,
                    LogAction::Update,
                    Some((r.item_id, title)),
                    vec![],
                    LogOutcome::Denied,
                    None,
                );
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }
        let fields: Vec<String> = r
            .patch
            .fields
            .iter()
            .map(|c| match c {
                pw_core::model::FieldChange::Add { id, label, .. } => {
                    id.clone().unwrap_or_else(|| label.clone())
                }
                pw_core::model::FieldChange::Set { id, .. }
                | pw_core::model::FieldChange::Remove { id } => id.clone(),
            })
            .collect();
        let copied = if let Some(dest) = r.move_to_group {
            self.copy_move(caller, &r, dest, &revision).await?
        } else {
            None
        };
        let saved = if let Some(saved) = copied {
            saved
        } else {
            self.write(|u, store, rng, now, pending| {
                u.check_revision(&revision)?;
                let s = u.item(r.item_id)?;
                let group_id = match r.move_to_group {
                    Some(g) => {
                        u.group(g)?;
                        g
                    }
                    None => s.group_id,
                };
                if r.patch.is_empty() && group_id == s.group_id {
                    return Ok(ItemSaved {
                        item_id: r.item_id,
                        group_id,
                        version: s.version,
                    });
                }
                let mut item = s.item.clone();
                item.apply_patch(&r.patch, now, u.device_id, rng)?;
                if r.patch.is_empty() {
                    item.touch(now, u.device_id);
                }
                crate::ssh::fill_ssh_public_fields(&mut item, rng);
                u.write_item(store, pending, r.item_id, item, group_id, now, rng)
            })?
        };
        self.audit(
            caller,
            LogAction::Update,
            Some((r.item_id, title)),
            fields,
            outcome,
            None,
        );
        Ok(saved)
    }

    fn trash_item(&self, caller: &Caller, item_id: Uuid) -> AgentResult<ItemSaved> {
        let mut title = String::new();
        let saved = self.write(|u, store, rng, now, pending| {
            let s = u.item(item_id)?;
            title = s.item.title.clone();
            if s.item.trashed {
                return Ok(ItemSaved {
                    item_id,
                    group_id: s.group_id,
                    version: s.version,
                });
            }
            let group_id = s.group_id;
            let mut item = s.item.clone();
            item.trashed = true;
            item.touch(now, u.device_id);
            u.write_item(store, pending, item_id, item, group_id, now, rng)
        })?;
        self.audit(
            caller,
            LogAction::Trash,
            Some((item_id, title)),
            vec![],
            LogOutcome::Allowed,
            None,
        );
        Ok(saved)
    }

    async fn restore_item(&self, caller: &Caller, r: RestoreItemRequest) -> AgentResult<ItemSaved> {
        let (title, high, revision) = self.with_state(|u| {
            let s = u.item(r.item_id)?;
            let high = s.item.sensitivity == Sensitivity::High
                || self.selected_item(u, r.item_id, r.version)?.2.sensitivity == Sensitivity::High;
            Ok((s.item.title.clone(), high, u.revision.clone()))
        })?;
        if high {
            if let Err(e) = self.confirm(caller, format!("恢复「{title}」")).await {
                self.audit(
                    caller,
                    LogAction::Restore,
                    Some((r.item_id, title)),
                    vec![],
                    LogOutcome::Denied,
                    None,
                );
                return Err(e);
            }
        }
        let saved = self.write(|u, store, rng, now, pending| {
            u.check_revision(&revision)?;
            let s = u.item(r.item_id)?;
            let group_id = s.group_id;
            let mut item = match r.version {
                Some(v) => u.item_at(store, r.item_id, v)?,
                None => {
                    if !s.item.trashed {
                        return Err(AgentError::invalid("条目不在回收站里"));
                    }
                    s.item.clone()
                }
            };
            item.trashed = false;
            item.touch(now, u.device_id);
            u.write_item(store, pending, r.item_id, item, group_id, now, rng)
        })?;
        self.audit(
            caller,
            LogAction::Restore,
            Some((r.item_id, title)),
            vec![],
            if high {
                LogOutcome::Confirmed
            } else {
                LogOutcome::Allowed
            },
            r.version.map(|v| format!("回滚到第 {v} 版")),
        );
        Ok(saved)
    }

    async fn purge_item(&self, caller: &Caller, item_id: Uuid) -> AgentResult<()> {
        let title = self.with_state(|u| {
            let s = u.item(item_id)?;
            u.require_owner(s.group_id)?;
            u.check_write(s.group_id)?;
            if !s.item.trashed {
                return Err(AgentError::invalid("只能彻底删除回收站里的条目"));
            }
            Ok(s.item.title.clone())
        })?;
        // 彻底删除 = 写一版条目钥匙加密的墓碑（《加密与数据格式》§6）。同步模式下先推上服务端，
        // 服务端收下后才删本机数据；别的设备凭这一版墓碑验证后再删。
        if self.mode() == Some(Mode::Sync) {
            // 先把还没推上去的修改（包括“放进回收站”本身）推上去
            self.sync_guarded(false).await?;
            let tomb = {
                let st = lock(&self.state);
                let u = st.as_ref().ok_or_else(AgentError::locked)?;
                if !u.item(item_id)?.item.trashed {
                    return Err(AgentError::invalid("条目已恢复"));
                }
                let store = lock(&self.store);
                let mut rng = lock(&self.rng);
                u.seal_tombstone(&store, item_id, self.now(), &mut rng)?
            };
            let req = pw_proto::api::PutVersionRequest {
                kind: tomb.kind,
                group_id: tomb.group_id,
                base_version: tomb.version - 1,
                version: tomb.version,
                ciphertext: pw_core::encoding::Base64Url::new(tomb.ciphertext.clone()),
                trashed: true,
                blob_ids: vec![],
                purged: true,
            };
            let remote = self.remote()?;
            self.negotiate(remote.as_ref()).await?;
            let k = lock(&self.store)
                .record(pw_core::record::key_record_id(tomb.group_id))?
                .ok_or_else(crate::sharing::rollback)?
                .latest;
            match remote
                .put_version(
                    item_id,
                    &pw_proto::api::SharedWriteRequest {
                        record: req,
                        gk_version: k,
                        item_key: None,
                        updated_at: None,
                    },
                )
                .await
            {
                Ok(_) => {}
                Err(RemoteError::VersionConflict(cur)) => {
                    let seen = lock(&self.store).record(item_id)?.map_or(0, |r| r.seen_max);
                    if let Some(c) = cur.filter(|&c| c < seen) {
                        return Err(AgentError::new(
                            LocalErrorCode::RollbackDetected,
                            format!(
                                "服务端说记录 {item_id} 最新是第 {c} 版，但本机见过第 {seen} 版：可能被回滚"
                            ),
                        ));
                    }
                    return Err(AgentError::new(
                        LocalErrorCode::Conflict,
                        "条目在别的设备上有了新修改，请同步后再试",
                    ));
                }
                Err(RemoteError::Api {
                    code: pw_proto::api::ErrorCode::NotInTrash,
                    ..
                }) => return Err(AgentError::invalid("条目已不在回收站里，请同步后再试")),
                Err(e) => return Err(e.into()),
            }
            self.write(|u, store, _, _, _| {
                store.add_rows(std::slice::from_ref(&tomb), false)?;
                u.bury_local(store, item_id, tomb.version).map(drop)
            })?;
        } else {
            self.write(|u, store, rng, now, _| {
                if !u.item(item_id)?.item.trashed {
                    return Err(AgentError::invalid("只能彻底删除回收站里的条目"));
                }
                let tomb = u.seal_tombstone(store, item_id, now, rng)?;
                store.add_rows(std::slice::from_ref(&tomb), false)?;
                u.bury_local(store, item_id, tomb.version).map(drop)
            })?;
        }
        self.audit(
            caller,
            LogAction::Purge,
            Some((item_id, title)),
            vec![],
            LogOutcome::Allowed,
            None,
        );
        Ok(())
    }

    // ------------------------------------------------------------------
    // 分组
    // ------------------------------------------------------------------

    fn list_groups(&self) -> AgentResult<GroupList> {
        let configured = self.configured_default_group()?;
        self.with_state(|u| {
            let default = u.default_group(configured);
            let mut groups: Vec<GroupSummary> = u
                .groups
                .iter()
                .map(|(id, g)| GroupSummary {
                    is_default: default == Some(*id),
                    shared_from: u.source(*id),
                    id: *id,
                    name: g.group.name.clone(),
                    icon: g.group.icon.clone(),
                    default_sensitivity: g.group.default_sensitivity,
                    item_count: u
                        .items
                        .values()
                        .filter(|s| s.group_id == *id && !s.item.trashed)
                        .count() as u32,
                    version: g.version,
                })
                .collect();
            groups.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(GroupList { groups })
        })
    }

    fn create_group(&self, caller: &Caller, r: CreateGroupRequest) -> AgentResult<GroupSaved> {
        let name = r.name.trim().to_string();
        if name.is_empty() {
            return Err(AgentError::invalid("分组名不能为空"));
        }
        let (id, version) = self.write(|u, store, rng, now, pending| {
            if u.group_by_name(&name).is_some() {
                return Err(AgentError::invalid(format!("已经有名为「{name}」的分组")));
            }
            // “公司”分组默认高敏感（文档 §4.3）
            let sens = if name == HIGH_GROUP_NAME {
                Sensitivity::High
            } else {
                r.default_sensitivity
            };
            let mut g = Group::new(name.clone(), sens);
            g.icon = r.icon.clone();
            u.create_group(store, pending, g, now, rng)
        })?;
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            LogOutcome::Allowed,
            Some(format!("新建分组 {id}")),
        );
        Ok(GroupSaved {
            group_id: id,
            version,
        })
    }

    fn update_group(&self, caller: &Caller, r: UpdateGroupRequest) -> AgentResult<GroupSaved> {
        let version = self.write(|u, store, rng, now, pending| {
            let mut g = u.group(r.group_id)?.group.clone();
            if let Some(n) = &r.name {
                let n = n.trim();
                if n.is_empty() {
                    return Err(AgentError::invalid("分组名不能为空"));
                }
                if u.group_by_name(n).is_some_and(|other| other != r.group_id) {
                    return Err(AgentError::invalid(format!("已经有名为「{n}」的分组")));
                }
                g.name = n.to_string();
            }
            if let Some(i) = &r.icon {
                g.icon = i.clone();
            }
            if let Some(s) = r.default_sensitivity {
                g.default_sensitivity = s;
            }
            u.write_group(store, pending, r.group_id, g, now, rng)
        })?;
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            LogOutcome::Allowed,
            Some(format!("修改分组 {}", r.group_id)),
        );
        Ok(GroupSaved {
            group_id: r.group_id,
            version,
        })
    }

    // ------------------------------------------------------------------
    // 浏览器
    // ------------------------------------------------------------------

    fn fill_candidates(&self, r: &FillCandidatesRequest) -> AgentResult<FillCandidateList> {
        let page = PageSite::parse(&r.url)?;
        let mut candidates = self.with_state(|u| {
            let mut out: Vec<FillCandidate> = Vec::new();
            for (id, s) in &u.items {
                if s.item.trashed {
                    continue;
                }
                let Some(m) = page.best_match(&s.item) else {
                    continue;
                };
                let uf = s.item.username_field();
                out.push(FillCandidate {
                    item_id: *id,
                    group_id: s.group_id,
                    title: s.item.title.clone(),
                    username: uf.map(|f| f.value.expose().to_string()),
                    username_field_id: uf.map(|f| f.id.clone()),
                    password_field_id: s.item.password_field().map(|f| f.id.clone()),
                    totp_field_id: configured_totp(&s.item).map(|f| f.id.clone()),
                    match_kind: m.kind,
                    same_port: m.same_port,
                    site: m.site,
                    http_ok: page.has_http_url(&s.item),
                    sensitivity: s.item.sensitivity,
                });
            }
            Ok(out)
        })?;
        // 匹配程度相同时，最近用过的在前；日志读不出来就只按标题排
        let ids: Vec<Uuid> = candidates.iter().map(|c| c.item_id).collect();
        let used = lock(&self.log).last_used(&ids).unwrap_or_default();
        candidates.sort_by(|a, b| {
            a.match_kind
                .cmp(&b.match_kind)
                .then(b.same_port.cmp(&a.same_port))
                .then(used.get(&b.item_id).cmp(&used.get(&a.item_id)))
                .then(a.title.cmp(&b.title))
        });
        Ok(FillCandidateList { candidates })
    }

    /// 刚提交的登录是不是已经保存过。只返回结论；高敏感条目不比对密码，
    /// 否则浏览器渠道可以绕过确认框一个个试密码。
    fn check_login(&self, r: &CheckLoginRequest) -> AgentResult<LoginCheck> {
        let page = PageSite::parse(&r.url)?;
        let user = r.username.trim();
        self.with_state(|u| {
            let mut found: Vec<(SiteMatch, Uuid, &Item)> = u
                .items
                .iter()
                .filter(|(_, s)| !s.item.trashed && s.item.password_field().is_some())
                .filter_map(|(id, s)| page.best_match(&s.item).map(|m| (m, *id, &s.item)))
                .collect();
            found.sort_by(|a, b| a.0.rank().cmp(&b.0.rank()).then(a.1.cmp(&b.1)));
            let hit = |status, (_, id, it): &(SiteMatch, Uuid, &Item)| LoginCheck {
                status,
                item_id: Some(*id),
                title: Some(it.title.clone()),
            };
            let name_of = |it: &Item| {
                it.username_field()
                    .map(|f| f.value.expose().trim().to_lowercase())
                    .unwrap_or_default()
            };
            let has_password = |it: &Item, p: &SecretString| {
                it.sensitivity != Sensitivity::High
                    && it.password_field().is_some_and(|f| f.value == *p)
            };
            let wanted = user.to_lowercase();
            // 同一套账号密码存过（哪怕是同一注册域名下的别的主机）就不用再问
            if let Some(x) = found.iter().find(|(_, _, it)| {
                let name = name_of(it);
                (wanted.is_empty() || name.is_empty() || name == wanted)
                    && has_password(it, &r.password)
            }) {
                return Ok(hit(LoginCheckStatus::Same, x));
            }
            // 只有主机名和端口都相同才算“改了密码”，别的系统里的同名账号互不相干
            let here: Vec<_> = found
                .iter()
                .filter(|(m, _, it)| m.same_port && (wanted.is_empty() || name_of(it) == wanted))
                .collect();
            let by_old: Vec<_> = r
                .current_password
                .iter()
                .flat_map(|old| here.iter().filter(|(_, _, it)| has_password(it, old)))
                .collect();
            let picked = here.iter().find(|(_, id, _)| Some(*id) == r.item_id);
            // 用户刚选过的优先，除非填的旧密码明确是另一个的；还分不清就不猜，免得改错条目
            let trusted = picked.filter(|(_, _, it)| {
                it.sensitivity == Sensitivity::High
                    || r.current_password
                        .as_ref()
                        .is_none_or(|old| has_password(it, old))
            });
            let target = match (trusted, by_old.as_slice(), here.as_slice()) {
                (Some(x), _, _) => Some(x),
                (None, [one], _) => Some(*one),
                (None, _, [only]) => Some(only),
                (None, [], _) => picked,
                _ => None,
            };
            Ok(match target {
                Some(x) if x.2.sensitivity == Sensitivity::High => hit(LoginCheckStatus::Exists, x),
                Some(x) => hit(LoginCheckStatus::Changed, x),
                None => LoginCheck {
                    status: LoginCheckStatus::New,
                    item_id: None,
                    title: None,
                },
            })
        })
    }

    fn configured_default_group(&self) -> AgentResult<Option<Uuid>> {
        Ok(lock(&self.store)
            .meta_get(meta::DEFAULT_GROUP)?
            .and_then(|s| Uuid::parse_str(&s).ok()))
    }

    async fn save_login(&self, caller: &Caller, r: SaveLoginRequest) -> AgentResult<ItemSaved> {
        let host = host_of(&r.url).ok_or_else(|| AgentError::invalid("网址格式不对"))?;
        let templates = self.templates_list()?;
        let default_group = self.configured_default_group()?;
        let mut title = String::new();
        let outcome = LogOutcome::Allowed;
        if let Some(item_id) = r.item_id {
            let (version, patch) = self.with_state(|u| {
                let current = u.item(item_id)?;
                let it = &current.item;
                let mut patch = ItemPatch::default();
                match it.password_field() {
                    Some(f) => patch.fields.push(pw_core::model::FieldChange::Set {
                        id: f.id.clone(),
                        label: None,
                        kind: None,
                        value: Some(r.password.clone()),
                    }),
                    None => patch.fields.push(pw_core::model::FieldChange::Add {
                        id: None,
                        label: "密码".into(),
                        kind: FieldKind::Password,
                        value: r.password.clone(),
                    }),
                }
                if let Some(f) = it.username_field() {
                    if f.value.is_empty() {
                        patch.fields.push(pw_core::model::FieldChange::Set {
                            id: f.id.clone(),
                            label: None,
                            kind: None,
                            value: Some(SecretString::new(r.username.clone())),
                        });
                    }
                }
                // 同一主机同一端口的网址已经有了就不再加，免得每改一次密码多一条
                let known = PageSite::parse(&r.url)?
                    .best_match(it)
                    .is_some_and(|m| m.same_port);
                if !known {
                    let mut urls = it.urls.clone();
                    urls.push(r.url.clone());
                    patch.urls = Some(urls);
                }
                Ok((current.version, patch))
            })?;
            return self
                .update_item(
                    caller,
                    UpdateItemRequest {
                        item_id,
                        base_version: Some(version),
                        patch,
                        move_to_group: r.group_id,
                    },
                )
                .await;
        }
        let (saved, action) = self.write(|u, store, rng, now, pending| {
            let group_id = r
                .group_id
                .or_else(|| u.default_group(default_group))
                .ok_or_else(|| AgentError::invalid("没有可用的分组"))?;
            let gdef = u.group(group_id)?.group.default_sensitivity;
            title = r.title.clone().unwrap_or_else(|| host.clone());
            let mut it = match find_template(&templates, "login") {
                Some(t) => t.instantiate(title.clone(), gdef, now, u.device_id, rng),
                None => Item::new("login", title.clone(), gdef, now, u.device_id),
            };
            let mut has_user = false;
            let mut has_pass = false;
            for f in it.fields.iter_mut() {
                match f.kind {
                    FieldKind::Text | FieldKind::Email if !has_user => {
                        f.value = SecretString::new(r.username.clone());
                        has_user = true;
                    }
                    FieldKind::Password if !has_pass => {
                        f.value = r.password.clone();
                        has_pass = true;
                    }
                    FieldKind::Url => f.value = SecretString::new(r.url.clone()),
                    _ => {}
                }
            }
            if !has_user {
                it.fields.push(Field::new(
                    "用户名",
                    FieldKind::Text,
                    r.username.clone(),
                    rng,
                ));
            }
            if !has_pass {
                it.fields.push(Field::new(
                    "密码",
                    FieldKind::Password,
                    r.password.clone(),
                    rng,
                ));
            }
            it.urls = vec![r.url.clone()];
            Ok((
                u.create_item(store, pending, group_id, it, now, rng, None)?,
                LogAction::Create,
            ))
        })?;
        self.audit(
            caller,
            action,
            Some((saved.item_id, title)),
            vec![],
            outcome,
            Some("save_login".into()),
        );
        Ok(saved)
    }

    // ------------------------------------------------------------------
    // 附件
    // ------------------------------------------------------------------

    fn add_attachment(&self, caller: &Caller, r: AddAttachmentRequest) -> AgentResult<ItemSaved> {
        let path = std::path::Path::new(&r.path);
        use std::io::Read;
        let file = crate::backup::open_regular(path)?;
        let meta = file
            .metadata()
            .map_err(|e| AgentError::io("读取文件信息", e))?;
        if meta.len() > pw_core::model::MAX_ATTACHMENT_SIZE {
            return Err(AgentError::invalid("附件必须是 100 MB 以内的普通文件"));
        }
        let mut data = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
        file.take(pw_core::model::MAX_ATTACHMENT_SIZE + 1)
            .read_to_end(&mut data)
            .map_err(|e| AgentError::io("读取附件", e))?;
        let name = r.name.clone().unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "附件".into())
        });
        let mut title = String::new();
        let saved = self.write(|u, store, rng, now, pending| {
            let s = u.item(r.item_id)?;
            if s.item.trashed {
                return Err(AgentError::invalid("请先恢复条目"));
            }
            title = s.item.title.clone();
            let group_id = s.group_id;
            let blob_id = new_id(rng);
            let key = AttachmentKey::generate(rng);
            u.check_write(group_id)?;
            let ct = seal_attachment(&key, u.account_for(group_id), blob_id, &data, rng)?;
            u.database(store, group_id).put_blob(blob_id, &ct, false)?;
            let mut it = s.item.clone();
            let patch = ItemPatch {
                add_attachments: vec![Attachment {
                    blob_id,
                    name: name.clone(),
                    size: data.len() as u64,
                    key,
                    extra: Extra::new(),
                }],
                ..Default::default()
            };
            it.apply_patch(&patch, now, u.device_id, rng)?;
            u.write_item(store, pending, r.item_id, it, group_id, now, rng)
        })?;
        self.audit(
            caller,
            LogAction::Update,
            Some((r.item_id, title)),
            vec![],
            LogOutcome::Allowed,
            Some("add_attachment".into()),
        );
        Ok(saved)
    }

    async fn save_attachment(&self, caller: &Caller, r: SaveAttachmentRequest) -> AgentResult<()> {
        let (title, sens, revision) = self.with_state(|u| {
            let s = u.item(r.item_id)?;
            s.item
                .attachments
                .iter()
                .find(|a| a.blob_id == r.blob_id)
                .ok_or_else(|| AgentError::not_found("条目里没有这个附件"))?;
            Ok((s.item.title.clone(), s.item.sensitivity, u.revision.clone()))
        })?;
        let item_ref = Some((r.item_id, title.clone()));
        let detail = Some(format!("attachment {}", r.blob_id));
        let mut outcome = LogOutcome::Allowed;
        if sens == Sensitivity::High {
            if let Err(e) = self.confirm(caller, format!("导出「{title}」的附件")).await {
                self.audit(
                    caller,
                    LogAction::Read,
                    item_ref,
                    vec![],
                    LogOutcome::Denied,
                    detail,
                );
                return Err(e);
            }
            outcome = LogOutcome::Confirmed;
        }
        let (group, cached) = self.with_state(|u| {
            let g = u.item(r.item_id)?.group_id;
            let ct = u.database(&lock(&self.store), g).blob(r.blob_id)?;
            if ct.is_none() && u.shares.links.contains_key(&g) {
                return Err(AgentError::not_found("共享附件尚未同步"));
            }
            Ok((g, ct))
        })?;
        let ct = match cached {
            Some(c) => c,
            None => self.remote()?.get_blob(r.blob_id).await?,
        };
        self.with_state(|u| {
            u.check_revision(&revision)?;
            let a = u
                .item(r.item_id)?
                .item
                .attachments
                .iter()
                .find(|a| a.blob_id == r.blob_id)
                .ok_or_else(|| AgentError::not_found("没有此附件"))?;
            let plain = open_attachment(&a.key, u.account_for(group), r.blob_id, &ct)?;
            u.database(&lock(&self.store), group)
                .put_blob(r.blob_id, &ct, true)?;
            crate::backup::write_new(std::path::Path::new(&r.path), &plain)
        })?;
        self.audit(caller, LogAction::Read, item_ref, vec![], outcome, detail);
        Ok(())
    }

    // ------------------------------------------------------------------
    // 初始化、应急卡、改主密码
    // ------------------------------------------------------------------

    async fn init(&self, caller: &Caller, r: InitRequest) -> AgentResult<InitResult> {
        if self.is_initialized() {
            return Err(AgentError::new(
                LocalErrorCode::AlreadyInitialized,
                "已经初始化过了",
            ));
        }
        if r.password.expose().trim().is_empty() {
            return Err(AgentError::invalid("主密码不能为空"));
        }
        let epoch = self.epoch();
        let kdf = self.cfg.kdf;
        let password = r.password.clone();
        // Argon2 放阻塞线程；随机数源借出去再还回来
        let mut rng = std::mem::replace(
            &mut *lock(&self.rng),
            AgentRng::from_source(Default::default()),
        );
        let (res, rng) = tokio::task::spawn_blocking(move || {
            let res = account::create_account(password.expose(), kdf, &mut rng);
            (res, rng)
        })
        .await
        .map_err(|_| AgentError::internal("初始化线程异常"))?;
        *lock(&self.rng) = rng;
        let acct = res?;
        let device_name = r
            .device_name
            .clone()
            .unwrap_or_else(|| self.cfg.device_name.clone());
        let (mode, device_id, server) = match &r.server {
            None => (Mode::Local, new_id(&mut *lock(&self.rng)), None),
            Some(s) => {
                let remote = self.cfg.remote.connect(&s.server_url, None);
                let grant = remote
                    .setup(
                        &SetupRequest::new(
                            s.setup_code.clone(),
                            &acct.info,
                            DeviceInfo {
                                name: device_name.clone(),
                                platform: Platform::current(),
                            },
                        ),
                        false,
                    )
                    .await?;
                (
                    Mode::Sync,
                    grant.device_id,
                    Some((s.server_url.clone(), grant.token)),
                )
            }
        };
        let secret_display = SecretString::new(acct.secret_key.display().to_string());
        let account_id = acct.info.account_id;
        {
            let mut st = lock(&self.state);
            let store = lock(&self.store);
            let u = store.atomic(|| {
                secret_store::save_secret_key(
                    &self.cfg.paths.secret_key_file(),
                    account_id,
                    &acct.secret_key,
                )?;
                store.meta_set_json(meta::ACCOUNT, &acct.info)?;
                store.meta_set(meta::KEYSET_SEEN, &acct.info.keyset.version.to_string())?;
                store.meta_set(meta::MODE, mode_str(mode))?;
                store.meta_set(meta::DEVICE_ID, &device_id.to_string())?;
                store.meta_set(meta::DEVICE_NAME, &device_name)?;
                if let Some((url, token)) = &server {
                    store.meta_set(meta::SERVER_URL, url)?;
                    store.meta_set(meta::TOKEN, &secret_store::protect_str(token.expose())?)?;
                    store.meta_set(meta::CURSOR, "0")?;
                }
                let mut u = Unlocked::load(
                    acct.info,
                    pw_core::share::Identity {
                        amk: acct.amk,
                        owner_sign: None,
                    },
                    acct.secret_key,
                    device_id,
                    &store,
                )?;
                let (gid, _) = u.create_group(
                    &store,
                    mode == Mode::Sync,
                    Group::new(DEFAULT_GROUP_NAME, Sensitivity::Normal),
                    self.now(),
                    &mut lock(&self.rng),
                )?;
                store.meta_set(meta::DEFAULT_GROUP, &gid.to_string())?;
                store.meta_set_time(meta::CHANGED, self.now())?;
                Ok(u)
            })?;
            self.check_epoch(epoch)?;
            *st = Some(u);
        }
        *self.join.lock().await = None;
        self.notify.notify_one();
        if mode == Mode::Sync {
            if let Err(e) = self.sync_guarded(false).await {
                tracing::warn!("初始化后首次同步失败：{e}");
            }
        }
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            LogOutcome::Allowed,
            Some(format!("init {}", mode_str(mode))),
        );
        Ok(InitResult {
            account_id,
            device_id,
            mode,
            secret_key: secret_display,
        })
    }

    async fn emergency_kit(&self, caller: &Caller) -> AgentResult<EmergencyKitInfo> {
        let revision = self.with_state(|u| Ok(u.revision.clone()))?;
        if let Err(e) = self
            .confirm(caller, "查看应急卡（含额外密钥）".into())
            .await
        {
            self.audit(
                caller,
                LogAction::EmergencyKit,
                None,
                vec![],
                LogOutcome::Denied,
                None,
            );
            return Err(e);
        }
        let (account_id, secret_key) = self.with_state(|u| {
            u.check_revision(&revision)?;
            Ok((
                u.account_id(),
                SecretString::new(u.secret_key.display().to_string()),
            ))
        })?;
        let mode = self.mode().unwrap_or(Mode::Local);
        let server_url = lock(&self.store).meta_get(meta::SERVER_URL)?;
        self.audit(
            caller,
            LogAction::EmergencyKit,
            None,
            vec![],
            LogOutcome::Confirmed,
            None,
        );
        Ok(EmergencyKitInfo {
            account_id,
            secret_key,
            mode,
            server_url,
        })
    }

    async fn change_password(&self, caller: &Caller, r: ChangePasswordRequest) -> AgentResult<()> {
        if r.new_password.expose().trim().is_empty() {
            return Err(AgentError::invalid("新主密码不能为空"));
        }
        if self.mode() == Some(Mode::Sync) {
            self.refresh_keyset(self.remote()?.as_ref()).await?;
        }
        let (account, sk, signed) = self.with_state(|u| {
            Ok((
                u.account.clone(),
                (**u.secret_key).clone(),
                u.owner.is_some(),
            ))
        })?;
        let kdf = self.cfg.kdf;
        let mut rng = std::mem::replace(
            &mut *lock(&self.rng),
            AgentRng::from_source(Default::default()),
        );
        let cur_ver = account.keyset.version;
        let (res, rng) = tokio::task::spawn_blocking(move || {
            let res = pw_core::share::change_identity_password(
                &account,
                r.current_password.expose(),
                &sk,
                r.new_password.expose(),
                kdf,
                &mut rng,
            );
            let res = res.map_err(AgentError::from).and_then(|change| {
                if !signed
                    && pw_core::share::unlock_identity(&change.info, r.new_password.expose(), &sk)?
                        .owner_sign
                        .is_some()
                {
                    return Err(crate::sharing::reunlock());
                }
                Ok(change)
            });
            (res, rng)
        })
        .await
        .map_err(|_| AgentError::internal("改密码线程异常"))?;
        *lock(&self.rng) = rng;
        let change = res.inspect_err(|_| {
            self.audit(
                caller,
                LogAction::ChangePassword,
                None,
                vec![],
                LogOutcome::Failed,
                None,
            );
        })?;
        if self.mode() == Some(Mode::Sync) {
            self.remote()?
                .update_keyset(
                    &pw_proto::api::UpdateKeysetRequest {
                        base_version: cur_ver,
                        kdf: change.info.kdf,
                        salt: change.info.salt,
                        keyset: change.info.keyset.clone(),
                    },
                    self.with_state(|u| Ok(u.owner.is_some()))?,
                )
                .await
                .map_err(crate::sharing::keyset_error)?;
        }
        self.accept_keyset(&change.info)?;
        self.notify.notify_one();
        self.audit(
            caller,
            LogAction::ChangePassword,
            None,
            vec![],
            LogOutcome::Allowed,
            None,
        );
        Ok(())
    }

    fn import_1pux(&self, caller: &Caller, r: ImportRequest) -> AgentResult<ImportReport> {
        let result = self.import_file(&r.path);
        self.audit(
            caller,
            LogAction::Import,
            None,
            vec![],
            if result.is_ok() {
                LogOutcome::Allowed
            } else {
                LogOutcome::Failed
            },
            result.as_ref().ok().map(|r| {
                format!(
                    "导入 {} 个条目、{} 个附件",
                    r.vaults.iter().map(|v| v.items).sum::<u32>(),
                    r.attachments
                )
            }),
        );
        result
    }

    fn import_file(&self, path: &str) -> AgentResult<ImportReport> {
        let (revision, options) = self.with_state(|u| {
            Ok((
                u.revision.clone(),
                pw_import::ImportOptions {
                    now: self.now(),
                    device_id: u.device_id,
                },
            ))
        })?;
        let input = crate::backup::open_regular(std::path::Path::new(path))?;
        let (bundle, report) = pw_import::parse_1pux_reader(
            std::io::BufReader::new(input),
            options,
            &mut *lock(&self.rng),
        )
        .map_err(|e| match e {
            pw_import::ImportError::Io(io) => AgentError::io("读 .1pux 文件", io),
            _ => AgentError::invalid("无法解析 .1pux 文件，请检查格式与大小"),
        })?;
        self.write(|u, store, rng, now, pending| {
            u.check_revision(&revision)?;
            let mut group_ids = Vec::with_capacity(bundle.groups.len());
            for g in bundle.groups {
                let gid = match u.group_by_name(&g.group.name) {
                    Some(existing) => existing,
                    None => u.create_group(store, pending, g.group, now, rng)?.0,
                };
                group_ids.push(gid);
                for it in g.items {
                    let mut item = it.item;
                    item.updated_by_device = u.device_id;
                    item.sensitivity = u.group(gid)?.group.default_sensitivity;
                    for a in it.attachments {
                        let blob_id = new_id(rng);
                        let key = AttachmentKey::generate(rng);
                        let ct = seal_attachment(&key, u.account_for(gid), blob_id, &a.data, rng)?;
                        store.put_blob(blob_id, &ct, false)?;
                        item.attachments.push(Attachment {
                            blob_id,
                            name: a.name,
                            size: a.data.len() as u64,
                            key,
                            extra: Extra::new(),
                        });
                    }
                    crate::ssh::fill_ssh_public_fields(&mut item, rng);
                    let trashed = std::mem::take(&mut item.trashed);
                    let id = u
                        .create_item(store, pending, gid, item, now, rng, None)?
                        .item_id;
                    if trashed {
                        let mut item = u.item(id)?.item.clone();
                        item.trashed = true;
                        item.touch(now, u.device_id);
                        u.write_item(store, pending, id, item, gid, now, rng)?;
                    }
                }
            }
            let reply = report.to_proto(&group_ids);
            // 发送不了的报告须在事务提交前拒绝，避免调用者重试时重复导入。
            if serde_json::to_vec(&reply)
                .map_err(|_| AgentError::internal("导入报告序列化失败"))?
                .len()
                > pw_proto::codec::MAX_FRAME_LEN - 128
            {
                return Err(AgentError::invalid("导入报告过大，请分批导入"));
            }
            Ok(reply)
        })
    }

    // ------------------------------------------------------------------
    // 同步模式：设备、服务端连接
    // ------------------------------------------------------------------

    /// 当前服务端连接（只同步模式）。
    pub(crate) fn remote(&self) -> AgentResult<Arc<dyn Remote>> {
        let store = lock(&self.store);
        if store.meta_get(meta::MODE)?.as_deref() != Some("sync") {
            return Err(AgentError::wrong_mode("本地模式没有服务端"));
        }
        let url = store
            .meta_get(meta::SERVER_URL)?
            .ok_or_else(|| AgentError::internal("本地库缺少服务端地址"))?;
        let token = match store.meta_get(meta::TOKEN)? {
            Some(t) => Some(DeviceToken(secret_store::unprotect_str(&t)?.to_string())),
            None => None,
        };
        Ok(self.cfg.remote.connect(&url, token))
    }

    async fn devices(&self) -> AgentResult<DeviceList> {
        let remote = self.remote()?;
        let devices = remote.list_devices().await?;
        let pending = remote.list_enrollments().await?;
        Ok(DeviceList { devices, pending })
    }

    async fn approve_device(&self, caller: &Caller, r: ApproveDeviceRequest) -> AgentResult<()> {
        let remote = self.remote()?;
        let id = match r.enrollment_id {
            Some(id) => id,
            None => {
                let list = remote.list_enrollments().await?;
                match list.as_slice() {
                    [] => return Err(AgentError::not_found("没有待批准的加入请求")),
                    [one] => one.id,
                    _ => {
                        return Err(AgentError::new(
                            LocalErrorCode::Ambiguous,
                            "有多个待批准的加入请求，请指定编号",
                        ))
                    }
                }
            }
        };
        let res = remote.approve_enrollment(id, r.pairing_code.trim()).await;
        let outcome = if res.is_ok() {
            LogOutcome::Allowed
        } else {
            LogOutcome::Failed
        };
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            outcome,
            Some(format!("批准设备加入 {id}")),
        );
        res.map_err(Into::into)
    }

    async fn revoke_device(&self, caller: &Caller, r: RevokeDeviceRequest) -> AgentResult<()> {
        let res = self.remote()?.revoke_device(r.device_id).await;
        let outcome = if res.is_ok() {
            LogOutcome::Allowed
        } else {
            LogOutcome::Failed
        };
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            outcome,
            Some(format!("作废设备 {}", r.device_id)),
        );
        res.map_err(Into::into)
    }

    async fn server_connect(
        &self,
        caller: &Caller,
        r: ServerConnectRequest,
    ) -> AgentResult<StatusInfo> {
        if self.mode() != Some(Mode::Local) {
            return Err(AgentError::wrong_mode("已经是同步模式"));
        }
        let account = self.with_state(|u| Ok(u.account.clone()))?;
        let device_name = r
            .device_name
            .clone()
            .or_else(|| lock(&self.store).meta_get(meta::DEVICE_NAME).ok().flatten())
            .unwrap_or_else(|| self.cfg.device_name.clone());
        let remote = self.cfg.remote.connect(&r.server_url, None);
        let grant = remote
            .setup(
                &SetupRequest::new(
                    r.setup_code.clone(),
                    &account,
                    DeviceInfo {
                        name: device_name.clone(),
                        platform: Platform::current(),
                    },
                ),
                self.with_state(|u| Ok(u.owner.is_some()))?,
            )
            .await?;
        {
            let mut st = lock(&self.state);
            let store = lock(&self.store);
            store.atomic(|| {
                store.meta_set(meta::SERVER_URL, &r.server_url)?;
                store.meta_set(
                    meta::TOKEN,
                    &secret_store::protect_str(grant.token.expose())?,
                )?;
                store.meta_set(meta::DEVICE_ID, &grant.device_id.to_string())?;
                store.meta_set(meta::DEVICE_NAME, &device_name)?;
                store.meta_set(meta::CURSOR, "0")?;
                store.mark_all_pending()?;
                store.meta_set(meta::MODE, "sync")
            })?;
            if let Some(u) = st.as_mut() {
                u.device_id = grant.device_id;
            }
        }
        let res = self.sync_guarded(false).await;
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            if res.is_ok() {
                LogOutcome::Allowed
            } else {
                LogOutcome::Failed
            },
            Some("server_connect".into()),
        );
        res?;
        self.status()
    }

    async fn server_disconnect(&self, caller: &Caller) -> AgentResult<StatusInfo> {
        if self.mode() != Some(Mode::Sync) {
            return Err(AgentError::wrong_mode("已经是本地模式"));
        }
        let remote = self.remote()?;
        let id = self.with_state(|u| Ok(u.device_id))?;
        match self.sync_guarded(false).await {
            Ok(_) => match remote.revoke_device(id).await {
                Ok(()) | Err(RemoteError::Unauthorized) => {}
                Err(e) => return Err(e.into()),
            },
            Err(e) if e.code() == Some(&LocalErrorCode::TokenRevoked) => {}
            Err(e) => return Err(e),
        }
        {
            let store = lock(&self.store);
            store.atomic(|| {
                store.meta_del(meta::TOKEN)?;
                store.meta_del(meta::SERVER_URL)?;
                store.meta_del(meta::CURSOR)?;
                store.meta_del("share_v1")?;
                store.meta_del(meta::LAST_SYNC)?;
                store.clear_pending()?;
                store.meta_set(meta::MODE, "local")
            })?;
        }
        lock(&self.runtime).sync_error = None;
        self.audit(
            caller,
            LogAction::Admin,
            None,
            vec![],
            LogOutcome::Allowed,
            Some("server_disconnect".into()),
        );
        self.status()
    }

    async fn join(&self, r: JoinRequest) -> AgentResult<JoinState> {
        if self.is_initialized() {
            return Err(AgentError::new(
                LocalErrorCode::AlreadyInitialized,
                "本机已经初始化过了",
            ));
        }
        let epoch = self.epoch();
        let sk = SecretKey::parse(r.secret_key.expose())?;
        let device_name = r
            .device_name
            .clone()
            .unwrap_or_else(|| self.cfg.device_name.clone());
        let remote = self.cfg.remote.connect(&r.server_url, None);
        let e = remote
            .create_enrollment(&DeviceInfo {
                name: device_name.clone(),
                platform: Platform::current(),
            })
            .await?;
        let state = JoinState {
            status: JoinProgress::Pending,
            pairing_code: Some(e.pairing_code.clone()),
            expires_at: e.expires_at,
        };
        let mut slot = self.join.lock().await;
        self.check_epoch(epoch)?;
        *slot = Some(JoinSession {
            server_url: r.server_url,
            enrollment_id: e.enrollment_id,
            poll_secret: Zeroizing::new(e.poll_secret),
            pairing_code: e.pairing_code,
            expires_at: e.expires_at,
            secret_key: sk,
            password: r.password,
            device_name,
        });
        Ok(state)
    }

    async fn join_status(&self) -> AgentResult<JoinState> {
        let epoch = self.epoch();
        let mut guard = self.join.lock().await;
        if self.is_initialized() {
            *guard = None;
        }
        let Some(sess) = guard.as_ref() else {
            let status = if self.is_initialized() && self.mode() == Some(Mode::Sync) {
                JoinProgress::Approved
            } else {
                JoinProgress::None
            };
            return Ok(JoinState {
                status,
                pairing_code: None,
                expires_at: None,
            });
        };
        let pending = JoinState {
            status: JoinProgress::Pending,
            pairing_code: Some(sess.pairing_code.clone()),
            expires_at: sess.expires_at,
        };
        if sess.expires_at.is_some_and(|t| self.now() > t) {
            *guard = None;
            return Ok(JoinState {
                status: JoinProgress::Expired,
                pairing_code: None,
                expires_at: None,
            });
        }
        let remote = self.cfg.remote.connect(&sess.server_url, None);
        let response = remote
            .poll_enrollment(sess.enrollment_id, &sess.poll_secret)
            .await;
        if self.epoch() != epoch {
            *guard = None;
            return Err(AgentError::locked());
        }
        let st = match response {
            Ok(s) => s,
            Err(RemoteError::Api {
                code: pw_proto::api::ErrorCode::NotFound,
                ..
            }) => {
                *guard = None;
                return Ok(JoinState {
                    status: JoinProgress::Expired,
                    pairing_code: None,
                    expires_at: None,
                });
            }
            Err(e) => return Err(e.into()),
        };
        match st {
            EnrollmentStatus::Pending => Ok(pending),
            EnrollmentStatus::Rejected => {
                *guard = None;
                Ok(JoinState {
                    status: JoinProgress::Rejected,
                    pairing_code: None,
                    expires_at: None,
                })
            }
            EnrollmentStatus::Approved { device_id, token } => {
                let token = token.ok_or_else(|| {
                    AgentError::new(
                        LocalErrorCode::ServerError,
                        "服务端已批准但没有返回令牌（令牌只发一次）",
                    )
                })?;
                let sess = guard.take().expect("上面查过");
                drop(guard);
                self.finish_join(sess, device_id, token, epoch).await?;
                Ok(JoinState {
                    status: JoinProgress::Approved,
                    pairing_code: None,
                    expires_at: None,
                })
            }
        }
    }

    async fn finish_join(
        &self,
        sess: JoinSession,
        device_id: Uuid,
        token: DeviceToken,
        epoch: u64,
    ) -> AgentResult<()> {
        let remote = self
            .cfg
            .remote
            .connect(&sess.server_url, Some(token.clone()));
        let account = remote.account().await?;
        if !sess.secret_key.belongs_to(account.account_id) {
            return Err(AgentError::invalid("额外密钥和这个服务端上的账户不符"));
        }
        let amk = Self::derive_identity(&account, &sess.password, &sess.secret_key).await?;
        secret_store::save_secret_key(
            &self.cfg.paths.secret_key_file(),
            account.account_id,
            &sess.secret_key,
        )?;
        {
            let store = lock(&self.store);
            store.atomic(|| {
                store.meta_set_json(meta::ACCOUNT, &account)?;
                store.meta_set(meta::KEYSET_SEEN, &account.keyset.version.to_string())?;
                store.meta_set(meta::MODE, "sync")?;
                store.meta_set(meta::DEVICE_ID, &device_id.to_string())?;
                store.meta_set(meta::DEVICE_NAME, &sess.device_name)?;
                store.meta_set(meta::SERVER_URL, &sess.server_url)?;
                store.meta_set(meta::TOKEN, &secret_store::protect_str(token.expose())?)?;
                store.meta_set(meta::CURSOR, "0")
            })?;
        }
        let u = {
            let store = lock(&self.store);
            Unlocked::load(account, amk, sess.secret_key, device_id, &store)?
        };
        {
            let mut st = lock(&self.state);
            self.check_epoch(epoch)?;
            *st = Some(u);
        }
        self.sync_guarded(false).await?;
        self.after_unlock();
        Ok(())
    }
}

/// `reveal` 里代表备注的伪字段编号。
pub const NOTES_FIELD_ID: &str = "notes";

fn notes_field(item: &Item) -> RevealedField {
    RevealedField {
        field_id: NOTES_FIELD_ID.into(),
        label: "备注".into(),
        kind: FieldKind::Multiline,
        value: SecretString::new(item.notes.clone()),
    }
}

/// 解析条目网址。没写协议时按 https 处理；`localhost:3000`、`git.example.com:8443`
/// 会被当成“协议:路径”，冒号后面是数字的同样补上 https 再解析。
fn parse_site(u: &str) -> Option<url::Url> {
    let u = u.trim();
    let bare = match url::Url::parse(u) {
        Ok(p) if p.host_str().is_some() => return Some(p),
        Ok(p) => p.path().starts_with(|c: char| c.is_ascii_digit()),
        Err(_) => true,
    };
    bare.then(|| url::Url::parse(&format!("https://{u}")).ok())
        .flatten()
        .filter(|p| p.host_str().is_some())
}

fn site_host(u: &url::Url) -> Option<String> {
    u.host_str().map(|h| h.trim_end_matches('.').to_lowercase())
}

/// 网址的主机名（小写）。
pub(crate) fn host_of(u: &str) -> Option<String> {
    site_host(&parse_site(u)?)
}

/// 比较用的端口：默认端口（http 80、https 443、没写）都算同一个，其余按实际端口。
fn site_port(u: &url::Url) -> Option<u16> {
    u.port_or_known_default().filter(|p| *p != 80 && *p != 443)
}

/// 当前页面的主机、端口和注册域名。
struct PageSite {
    host: String,
    port: Option<u16>,
    domain: Option<String>,
}

/// 条目和页面的匹配结果。
struct SiteMatch {
    kind: UrlMatch,
    same_port: bool,
    site: String,
}

impl SiteMatch {
    /// 越小越靠前。
    fn rank(&self) -> (UrlMatch, bool) {
        (self.kind, !self.same_port)
    }
}

impl PageSite {
    fn parse(url: &str) -> AgentResult<Self> {
        let bad = || AgentError::invalid("网址格式不对");
        let u = parse_site(url).ok_or_else(bad)?;
        let host = site_host(&u).ok_or_else(bad)?;
        Ok(Self {
            domain: registrable(&host),
            port: site_port(&u),
            host,
        })
    }

    /// 条目的所有网址里匹配得最好的一个。
    fn best_match(&self, item: &Item) -> Option<SiteMatch> {
        item.all_urls()
            .into_iter()
            .filter_map(|raw| {
                let u = parse_site(raw)?;
                let host = site_host(&u)?;
                let kind = if host == self.host {
                    UrlMatch::ExactHost
                } else if self.domain.is_some() && registrable(&host) == self.domain {
                    UrlMatch::RegistrableDomain
                } else {
                    return None;
                };
                let port = site_port(&u);
                Some(SiteMatch {
                    kind,
                    same_port: kind == UrlMatch::ExactHost && port == self.port,
                    site: match port {
                        Some(p) => format!("{host}:{p}"),
                        None => host,
                    },
                })
            })
            .min_by_key(SiteMatch::rank)
    }

    /// 条目里有没有明确写着 `http://` 的同主机网址。
    fn has_http_url(&self, item: &Item) -> bool {
        item.all_urls().into_iter().any(|raw| {
            let raw = raw.trim();
            raw.get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                && host_of(raw).as_deref() == Some(self.host.as_str())
        })
    }
}

/// 注册域名（eTLD+1）；IP 地址和 localhost 返回自身。
pub(crate) fn registrable(host: &str) -> Option<String> {
    if host.parse::<std::net::IpAddr>().is_ok() || !host.contains('.') {
        return Some(host.to_string());
    }
    psl::domain_str(host).map(str::to_string)
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn f<T: Send + Sync>() {}
    f::<Agent>();
}

#[allow(dead_code)]
const _: fn() = || {
    let _ = ChronoDuration::zero();
};
