//! 桌面端 Rust 内置假 agent（由 feature `mock-agent` 或开发测试启用）。
//!
//! - 全部数据结构复用 `pw-core` 与 `pw-proto`，仅包含虚构演示假数据，绝不读取任何真实凭据；
//! - 时间源（[`Clock`]）与随机源（[`CryptoRng`]）均可注入，生产构建默认用 `SystemClock` + `os_rng()`。

use pw_core::chrono::{DateTime, Duration as ChronoDuration, Utc};
use pw_core::clock::Clock;
use pw_core::model::{Field, FieldKind, Item, SecretString, Sensitivity};
use pw_core::password::generate_password;
use pw_core::rng::CryptoRng;
use pw_core::secret_key::SecretKey;
use pw_core::template::{builtin_templates, Template};
use pw_core::totp::Totp;
use pw_core::uuid::Uuid;
use pw_proto::api::{DeviceSummary, PendingEnrollment, Platform};
use pw_proto::local::{
    AttachmentMeta, BackupInfo, BackupListing, BackupSettings, Channel, DeviceList,
    EmergencyKitInfo, ExportResult, FieldMeta, FieldTarget, FillCandidate, FillCandidateList,
    GeneratedPassword, GroupList, GroupSaved, GroupSummary, HelloReply, HistoryEntry, HistoryList,
    ImportReport, ImportedVault, InitResult, ItemDetail, ItemList, ItemSaved, ItemSummary,
    JoinProgress, JoinState, LocalError, LocalErrorCode, LogAction, LogEntries, LogEntry,
    LogOutcome, Mode, Request, Response, RevealedField, RevealedValues, SyncResult, TemplateList,
    TotpValue, UrlMatch, PROTOCOL_VERSION,
};

/// `reveal` 里代表备注的伪字段编号（与 `pw-agent` 一致，接口说明第 44 条）。
pub const NOTES_FIELD_ID: &str = "notes";

/// 接口说明第 66 条：第一个非空白的 TOTP 字段才算配置了验证码（模板自带的空字段不算）。
fn configured_totp(item: &Item) -> Option<&Field> {
    item.fields
        .iter()
        .find(|f| f.kind == FieldKind::Totp && !f.value.expose().trim().is_empty())
}

struct VersionRecord {
    version: u64,
    group_id: Uuid,
    item: Item,
    attachment_metas: Vec<AttachmentMeta>,
    device_name: String,
}

struct StoredMockItem {
    id: Uuid,
    versions: Vec<VersionRecord>,
}

impl StoredMockItem {
    fn latest(&self) -> &VersionRecord {
        self.versions.last().expect("至少一个版本")
    }
}

struct StoredGroup {
    id: Uuid,
    name: String,
    icon: String,
    default_sensitivity: Sensitivity,
    version: u64,
}

/// 内存假 agent 状态机。
pub struct MockAgentCore {
    initialized: bool,
    locked: bool,
    mode: Mode,
    master_password: SecretString,
    account_id: Uuid,
    device_id: Uuid,
    device_name: String,
    secret_key_display: SecretString,
    server_url: Option<String>,
    last_sync_at: Option<DateTime<Utc>>,
    last_backup_at: Option<DateTime<Utc>>,
    backup_settings: BackupSettings,
    backups: Vec<BackupInfo>,
    channels: pw_proto::local::ChannelSettings,
    http: pw_proto::local::McpHttpStatus,
    http_token: Option<SecretString>,
    groups: Vec<StoredGroup>,
    templates: Vec<Template>,
    items: Vec<StoredMockItem>,
    devices: Vec<DeviceSummary>,
    pending_enrollments: Vec<PendingEnrollment>,
    logs: Vec<LogEntry>,
    join_state: JoinState,
}

impl MockAgentCore {
    /// 创建预置假数据的实例。
    pub fn new_seeded(initialized: bool, locked: bool, clock: &dyn Clock) -> Self {
        let now = clock.now();
        let account_id = Uuid::from_u128(0x1e9f7f2a_94c1_4d80_855b_9e1470000001);
        let device_id = Uuid::from_u128(0x55555555_5555_4555_8555_555555555501);
        let linux_dev = Uuid::from_u128(0x55555555_5555_4555_8555_555555555502);

        let g_personal = Uuid::from_u128(0x11111111_1111_4111_8111_000000000001);
        let g_company = Uuid::from_u128(0x11111111_1111_4111_8111_000000000002);
        let g_ycc = Uuid::from_u128(0x11111111_1111_4111_8111_000000000003);
        let g_infra = Uuid::from_u128(0x11111111_1111_4111_8111_000000000004);

        let groups = vec![
            StoredGroup {
                id: g_personal,
                name: "个人".into(),
                icon: "○".into(),
                default_sensitivity: Sensitivity::Normal,
                version: 1,
            },
            StoredGroup {
                id: g_company,
                name: "公司".into(),
                icon: "◆".into(),
                default_sensitivity: Sensitivity::High,
                version: 2,
            },
            StoredGroup {
                id: g_ycc,
                name: "项目-ycc".into(),
                icon: "◇".into(),
                default_sensitivity: Sensitivity::Normal,
                version: 1,
            },
            StoredGroup {
                id: g_infra,
                name: "基础设施".into(),
                icon: "⬡".into(),
                default_sensitivity: Sensitivity::High,
                version: 1,
            },
        ];

        let mk_field = |id: &str, label: &str, kind: FieldKind, val: &str| Field {
            id: id.into(),
            label: label.into(),
            kind,
            value: SecretString::new(val),
            extra: Default::default(),
        };

        let vpn_id = Uuid::from_u128(0x22222222_2222_4222_8222_000000000001);
        let mut vpn_v3 = Item::new(
            "login",
            "公司 VPN 核心网关（旧 SSO）",
            Sensitivity::High,
            now - ChronoDuration::days(10),
            linux_dev,
        );
        vpn_v3.urls = vec!["https://vpn-old.corp-demo.internal".into()];
        vpn_v3.fields = vec![
            mk_field(
                "f_vpnuser1",
                "用户名",
                FieldKind::Text,
                "lin.zhou@corp-demo.internal",
            ),
            mk_field(
                "f_vpnpwd01",
                "密码",
                FieldKind::Password,
                "Demo$Vpn_OldV3!FakeOnly",
            ),
            mk_field(
                "f_vpntotp1",
                "一次性验证码",
                FieldKind::Totp,
                "JBSWY3DPEHPK3PXP",
            ),
        ];

        let mut vpn_v4 = Item::new(
            "login",
            "公司 VPN 核心网关",
            Sensitivity::High,
            now,
            device_id,
        );
        vpn_v4.urls = vec!["https://vpn.corp-demo.internal".into()];
        vpn_v4.notes = "内网跳板维护窗口每周三凌晨 02:00（虚构假数据）。".into();
        vpn_v4.tags = vec!["内网入口".into(), "必检确认".into()];
        vpn_v4.fields = vec![
            mk_field(
                "f_vpnuser1",
                "用户名",
                FieldKind::Text,
                "lin.zhou@corp-demo.internal",
            ),
            mk_field(
                "f_vpnpwd01",
                "密码",
                FieldKind::Password,
                "Demo$Vpn_9842!Glass#FakeOnly",
            ),
            mk_field(
                "f_vpntotp1",
                "一次性验证码",
                FieldKind::Totp,
                "JBSWY3DPEHPK3PXP",
            ),
        ];

        let gh_id = Uuid::from_u128(0x22222222_2222_4222_8222_000000000002);
        let mut gh_v1 = Item::new(
            "login",
            "GitHub 个人主账号",
            Sensitivity::Normal,
            now,
            linux_dev,
        );
        gh_v1.urls = vec!["https://github.com".into()];
        gh_v1.tags = vec!["开源".into(), "2FA".into()];
        gh_v1.fields = vec![
            mk_field(
                "f_ghuser01",
                "用户名",
                FieldKind::Text,
                "dev_lin@example.org",
            ),
            mk_field(
                "f_ghpwd001",
                "密码",
                FieldKind::Password,
                "Demo!Gh_7731*Crystal#FakePwd",
            ),
            mk_field(
                "f_ghtotp01",
                "一次性验证码",
                FieldKind::Totp,
                "GEZDGNBVGY3TQOJQ",
            ),
        ];

        let pg_id = Uuid::from_u128(0x22222222_2222_4222_8222_000000000004);
        let mut pg_v1 = Item::new(
            "database",
            "测试库 (PostgreSQL 16)",
            Sensitivity::Normal,
            now,
            linux_dev,
        );
        pg_v1.ai_readable = true;
        pg_v1.fields = vec![
            mk_field("f_pghost01", "主机", FieldKind::Text, "10.24.0.18"),
            mk_field("f_pgport01", "端口", FieldKind::Text, "5432"),
            mk_field("f_pgdb0001", "库名", FieldKind::Text, "ycc_staging"),
            mk_field("f_pguser01", "用户名", FieldKind::Text, "ycc_tester"),
            mk_field(
                "f_pgpwd001",
                "密码",
                FieldKind::Password,
                "pg_DemoStaging_2026!FakeConn",
            ),
        ];

        let items = vec![
            StoredMockItem {
                id: vpn_id,
                versions: vec![
                    VersionRecord {
                        version: 1,
                        group_id: g_company,
                        item: vpn_v3,
                        attachment_metas: vec![],
                        device_name: "1e9 笔记本 (Linux Mint)".into(),
                    },
                    VersionRecord {
                        version: 2,
                        group_id: g_company,
                        item: vpn_v4,
                        attachment_metas: vec![AttachmentMeta {
                            blob_id: Uuid::from_u128(0x77777777_7777_4777_8777_000000000001),
                            name: "corp-vpn-ca-demo.crt".into(),
                            size: 4300,
                        }],
                        device_name: "Windows 11 工作站".into(),
                    },
                ],
            },
            StoredMockItem {
                id: gh_id,
                versions: vec![VersionRecord {
                    version: 1,
                    group_id: g_personal,
                    item: gh_v1,
                    attachment_metas: vec![],
                    device_name: "1e9 笔记本 (Linux Mint)".into(),
                }],
            },
            StoredMockItem {
                id: pg_id,
                versions: vec![VersionRecord {
                    version: 1,
                    group_id: g_ycc,
                    item: pg_v1,
                    attachment_metas: vec![],
                    device_name: "1e9 笔记本 (Linux Mint)".into(),
                }],
            },
        ];

        let backup_settings = BackupSettings {
            enabled: true,
            dir: r"%USERPROFILE%\Documents\1e9-PassWord 备份".into(),
            keep: 30,
            last_backup_at: Some(now),
        };
        let backups = vec![BackupInfo {
            path: r"%USERPROFILE%\Documents\1e9-PassWord 备份\backup-demo.1e9pw".into(),
            created_at: now,
            bytes: 48620,
        }];

        let devices = vec![
            DeviceSummary {
                id: device_id,
                name: "Windows 11 工作站".into(),
                platform: Platform::Windows,
                created_at: now - ChronoDuration::days(12),
                last_seen_at: Some(now),
                is_current: true,
            },
            DeviceSummary {
                id: linux_dev,
                name: "1e9 笔记本 (Linux Mint)".into(),
                platform: Platform::Linux,
                created_at: now - ChronoDuration::days(8),
                last_seen_at: Some(now - ChronoDuration::minutes(30)),
                is_current: false,
            },
        ];

        let pending_enrollments = vec![PendingEnrollment {
            id: Uuid::from_u128(0x66666666_6666_4666_8666_666666666601),
            name: "测试备用机 (Linux)".into(),
            platform: Platform::Linux,
            created_at: now,
            expires_at: now + ChronoDuration::minutes(10),
        }];

        let logs = vec![LogEntry {
            time: now,
            channel: Channel::Desktop,
            pid: Some(14820),
            exe_path: Some("1e9-password-desktop".into()),
            action: LogAction::Read,
            item_id: Some(vpn_id),
            item_title: Some("公司 VPN 核心网关".into()),
            field_ids: vec!["f_vpnpwd01".into()],
            outcome: LogOutcome::Confirmed,
            detail: Some("本机确认通过（假数据演示）".into()),
        }];

        Self {
            initialized,
            locked,
            mode: Mode::Local,
            master_password: SecretString::new(""),
            account_id,
            device_id,
            device_name: "Windows 11 工作站".into(),
            secret_key_display: SecretString::new("A1-1E9F7F-2A94C1-D8035-5B9E1-47A20-C91B3"),
            server_url: None,
            last_sync_at: None,
            last_backup_at: Some(now),
            backup_settings,
            backups,
            channels: Default::default(),
            http: pw_proto::local::McpHttpStatus {
                allow_run: false,
                enabled: false,
                port: pw_proto::local::MCP_HTTP_PORT,
                running: false,
            },
            http_token: None,
            groups,
            templates: builtin_templates(),
            items,
            devices,
            pending_enrollments,
            logs,
            join_state: JoinState {
                status: JoinProgress::None,
                pairing_code: None,
                expires_at: None,
            },
        }
    }

    /// 读取当前初始化与锁定标志快照。
    pub fn peek_init_locked(&self) -> (bool, bool) {
        (self.initialized, self.locked)
    }

    fn group_name(&self, gid: Uuid) -> String {
        self.groups
            .iter()
            .find(|g| g.id == gid)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "未分组".into())
    }

    fn to_summary(&self, id: Uuid, rec: &VersionRecord) -> ItemSummary {
        ItemSummary {
            id,
            group_id: rec.group_id,
            group_name: self.group_name(rec.group_id),
            version: rec.version,
            template: rec.item.template.clone(),
            title: rec.item.title.clone(),
            urls: rec.item.urls.clone(),
            tags: rec.item.tags.clone(),
            fields: rec
                .item
                .fields
                .iter()
                .map(|f| FieldMeta {
                    id: f.id.clone(),
                    label: f.label.clone(),
                    kind: f.kind.clone(),
                })
                .collect(),
            sensitivity: rec.item.sensitivity,
            ai_readable: rec.item.ai_readable,
            has_totp: configured_totp(&rec.item).is_some(),
            attachment_count: rec.attachment_metas.len() as u32,
            updated_at: rec.item.updated_at,
            trashed: rec.item.trashed,
        }
    }

    fn to_detail(&self, stored: &StoredMockItem, rec: &VersionRecord) -> ItemDetail {
        let created_at = stored
            .versions
            .first()
            .map(|v| v.item.created_at)
            .unwrap_or(rec.item.created_at);
        // 接口说明第 60 条：当前版或所查版任一为高敏感时详情不带备注，改用 reveal 的 notes 伪字段
        let hide_notes = rec.item.sensitivity == Sensitivity::High
            || stored.latest().item.sensitivity == Sensitivity::High;
        ItemDetail {
            summary: self.to_summary(stored.id, rec),
            notes: if hide_notes {
                String::new()
            } else {
                rec.item.notes.clone()
            },
            attachments: rec.attachment_metas.clone(),
            created_at,
            updated_by_device: rec.item.updated_by_device,
        }
    }

    fn status_response(&self) -> Response {
        Response::Status(pw_proto::local::StatusInfo {
            shared_groups: Vec::new(),
            agent_version: "0.1.0-mock".into(),
            initialized: self.initialized,
            locked: self.locked,
            mode: self.initialized.then_some(self.mode),
            account_id: self.initialized.then_some(self.account_id),
            device_id: self.initialized.then_some(self.device_id),
            device_name: self.initialized.then(|| self.device_name.clone()),
            server_url: if self.initialized && self.mode == Mode::Sync {
                self.server_url.clone()
            } else {
                None
            },
            last_sync_at: if self.initialized && self.mode == Mode::Sync {
                self.last_sync_at
            } else {
                None
            },
            sync_error: None,
            pending_changes: 0,
            last_backup_at: self.initialized.then_some(self.last_backup_at).flatten(),
            backup_error: None,
            ssh_agent: Some(pw_proto::local::SshAgentStatus {
                running: !self.locked,
                address: if cfg!(windows) {
                    r"\\.\pipe\openssh-ssh-agent".into()
                } else {
                    "$XDG_RUNTIME_DIR/1e9pw/ssh.sock".into()
                },
                allow_rsa_sha1: false,
                error: None,
            }),
            channels: self.channels,
            mcp_http: Some(self.http),
        })
    }

    fn push_log(
        &mut self,
        now: DateTime<Utc>,
        action: LogAction,
        outcome: LogOutcome,
        item_id: Option<Uuid>,
        item_title: Option<String>,
        detail: impl Into<String>,
    ) {
        self.logs.insert(
            0,
            LogEntry {
                time: now,
                channel: Channel::Desktop,
                pid: Some(std::process::id()),
                exe_path: Some("1e9-password-desktop".into()),
                action,
                item_id,
                item_title,
                field_ids: vec![],
                outcome,
                detail: Some(detail.into()),
            },
        );
    }

    /// 处理一条本机通道请求（时间和随机数通过参数注入）。
    pub fn handle<R: CryptoRng + ?Sized>(
        &mut self,
        req: Request,
        clock: &dyn Clock,
        rng: &mut R,
    ) -> Response {
        let now = clock.now();

        match req {
            Request::Hello(_) => {
                return Response::Hello(HelloReply {
                    agent_version: "0.1.0-mock".into(),
                    protocol_version: PROTOCOL_VERSION,
                    initialized: self.initialized,
                    locked: self.locked,
                });
            }
            Request::Status => return self.status_response(),
            Request::OpenDesktop => return Response::Ok,
            Request::GeneratePassword(policy) => {
                return match generate_password(&policy, rng) {
                    Ok(value) => Response::Password(GeneratedPassword { value }),
                    Err(e) => Response::Error(LocalError::from(&e)),
                };
            }
            Request::Templates => {
                return Response::Templates(TemplateList {
                    templates: self.templates.clone(),
                    user_file: Some("templates.toml".into()),
                });
            }
            Request::Init(init) => {
                if self.initialized {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::AlreadyInitialized,
                        "密码库已经初始化",
                    ));
                }
                if init.password.expose().trim().len() < 4 {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "主密码长度至少 4 个字符",
                    ));
                }
                self.account_id = pw_core::model::new_id(rng);
                self.device_id = pw_core::model::new_id(rng);
                if let Some(name) = init.device_name {
                    if !name.trim().is_empty() {
                        self.device_name = name;
                    }
                }
                let sk = SecretKey::generate(self.account_id, rng);
                let sk_text = SecretString::new(sk.display().as_str());
                self.secret_key_display = sk_text.clone();
                self.master_password = init.password;
                if let Some(srv) = init.server {
                    self.mode = Mode::Sync;
                    self.server_url = Some(srv.server_url);
                    self.last_sync_at = Some(now);
                } else {
                    self.mode = Mode::Local;
                    self.server_url = None;
                }
                self.last_backup_at = Some(now);
                self.backup_settings.last_backup_at = Some(now);
                self.initialized = true;
                self.locked = false;
                self.push_log(
                    now,
                    LogAction::Admin,
                    LogOutcome::Allowed,
                    None,
                    None,
                    "完成密码库初始化",
                );
                return Response::Initialized(InitResult {
                    account_id: self.account_id,
                    device_id: self.device_id,
                    mode: self.mode,
                    secret_key: sk_text,
                });
            }
            Request::Join(join) => {
                if join.server_url.trim().is_empty()
                    || join.secret_key.is_empty()
                    || join.password.is_empty()
                {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "请填写服务器地址、额外密钥与主密码",
                    ));
                }
                self.server_url = Some(join.server_url);
                self.master_password = join.password;
                self.secret_key_display = join.secret_key;
                let code = format!("{:06}", 100_000 + (rng.next_u32() % 900_000));
                self.join_state = JoinState {
                    status: JoinProgress::Pending,
                    pairing_code: Some(code),
                    expires_at: Some(now + ChronoDuration::minutes(10)),
                };
                return Response::JoinState(self.join_state.clone());
            }
            Request::JoinStatus => {
                if self.join_state.status == JoinProgress::Pending {
                    self.join_state.status = JoinProgress::Approved;
                    self.initialized = true;
                    self.locked = false;
                    self.mode = Mode::Sync;
                    self.last_sync_at = Some(now);
                }
                return Response::JoinState(self.join_state.clone());
            }
            _ => {}
        }

        if !self.initialized
            && !matches!(
                req,
                Request::BackupList | Request::BackupRestore(_) | Request::McpHttpConfig(_)
            )
        {
            return Response::Error(LocalError::new(
                LocalErrorCode::NotInitialized,
                "密码库尚未初始化",
            ));
        }

        match req {
            Request::Unlock(u) => {
                if !self.master_password.is_empty() && u.password != self.master_password {
                    self.push_log(
                        now,
                        LogAction::Unlock,
                        LogOutcome::Failed,
                        None,
                        None,
                        "主密码校验未通过",
                    );
                    return Response::Error(LocalError::new(
                        LocalErrorCode::UnlockFailed,
                        "主密码或额外密钥不正确",
                    ));
                }
                if u.password.expose().trim().is_empty() {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::UnlockFailed,
                        "请输入主密码",
                    ));
                }
                self.locked = false;
                self.push_log(
                    now,
                    LogAction::Unlock,
                    LogOutcome::Allowed,
                    None,
                    None,
                    "主密码解锁成功",
                );
                return Response::Ok;
            }
            Request::Lock => {
                self.locked = true;
                self.push_log(
                    now,
                    LogAction::Lock,
                    LogOutcome::Allowed,
                    None,
                    None,
                    "手动锁定",
                );
                return Response::Ok;
            }
            _ => {}
        }

        if self.locked && !req.works_while_locked() {
            return Response::Error(LocalError::new(
                LocalErrorCode::Locked,
                "密码库已锁定，请先解锁",
            ));
        }

        match req {
            Request::List(q) => {
                let list = self
                    .items
                    .iter()
                    .filter_map(|it| {
                        let rec = it.latest();
                        if rec.item.trashed != q.trashed {
                            return None;
                        }
                        if let Some(gid) = q.group_id {
                            if rec.group_id != gid {
                                return None;
                            }
                        }
                        if let Some(ref tpl) = q.template {
                            if &rec.item.template != tpl {
                                return None;
                            }
                        }
                        if let Some(ref tag) = q.tag {
                            if !rec.item.tags.contains(tag) {
                                return None;
                            }
                        }
                        Some(self.to_summary(it.id, rec))
                    })
                    .collect();
                Response::Items(ItemList { items: list })
            }
            Request::Search(q) => {
                let needle = q.query.trim().to_lowercase();
                let limit = q.limit.unwrap_or(100) as usize;
                let list = self
                    .items
                    .iter()
                    .filter_map(|it| {
                        let rec = it.latest();
                        if rec.item.trashed {
                            return None;
                        }
                        if let Some(gid) = q.group_id {
                            if rec.group_id != gid {
                                return None;
                            }
                        }
                        if !needle.is_empty() {
                            // 第 60 条：搜索不匹配备注（只看标题、分组、网址、标签和字段名）
                            let labels: Vec<&str> =
                                rec.item.fields.iter().map(|f| f.label.as_str()).collect();
                            let hay = format!(
                                "{} {} {} {} {}",
                                rec.item.title,
                                self.group_name(rec.group_id),
                                rec.item.urls.join(" "),
                                rec.item.tags.join(" "),
                                labels.join(" ")
                            )
                            .to_lowercase();
                            if !hay.contains(&needle) {
                                return None;
                            }
                        }
                        Some(self.to_summary(it.id, rec))
                    })
                    .take(limit)
                    .collect();
                Response::Items(ItemList { items: list })
            }
            Request::GetItem(g) => {
                let Some(it) = self.items.iter().find(|x| x.id == g.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let rec = match g.version {
                    Some(v) => it.versions.iter().find(|r| r.version == v),
                    None => Some(it.latest()),
                };
                match rec {
                    Some(r) => Response::Item(self.to_detail(it, r)),
                    None => Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到指定的历史版本",
                    )),
                }
            }
            Request::Reveal(r) => {
                let Some(it) = self.items.iter().find(|x| x.id == r.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let rec = match r.version {
                    Some(v) => it.versions.iter().find(|x| x.version == v),
                    None => Some(it.latest()),
                };
                let Some(rec) = rec else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到指定的历史版本",
                    ));
                };
                let mut fields: Vec<RevealedField> = rec
                    .item
                    .fields
                    .iter()
                    .filter(|f| r.field_ids.is_empty() || r.field_ids.contains(&f.id))
                    .map(|f| RevealedField {
                        field_id: f.id.clone(),
                        label: f.label.clone(),
                        kind: f.kind.clone(),
                        value: f.value.clone(),
                    })
                    .collect();
                // 第 44 条：备注用伪字段 notes；field_ids 为空 = 全部字段 + 备注
                let want_notes = if r.field_ids.is_empty() {
                    !rec.item.notes.is_empty()
                } else {
                    r.field_ids.iter().any(|id| id == NOTES_FIELD_ID)
                };
                if want_notes {
                    fields.push(RevealedField {
                        field_id: NOTES_FIELD_ID.into(),
                        label: "备注".into(),
                        kind: FieldKind::Multiline,
                        value: SecretString::new(rec.item.notes.clone()),
                    });
                }
                // 第 60 条：历史取值按两版中更严格的权限判断
                let outcome = if rec.item.sensitivity == Sensitivity::High
                    || it.latest().item.sensitivity == Sensitivity::High
                {
                    LogOutcome::Confirmed
                } else {
                    LogOutcome::Allowed
                };
                let title = rec.item.title.clone();
                let ver = rec.version;
                self.push_log(
                    now,
                    LogAction::Read,
                    outcome,
                    Some(r.item_id),
                    Some(title),
                    format!("读取字段（用途：{:?}）", r.purpose),
                );
                Response::Revealed(RevealedValues {
                    item_id: r.item_id,
                    version: ver,
                    fields,
                })
            }
            Request::CreateItem(c) => {
                let group_default = self
                    .groups
                    .iter()
                    .find(|g| g.id == c.group_id)
                    .map(|g| g.default_sensitivity)
                    .unwrap_or(Sensitivity::Normal);
                let sens = c.item.sensitivity.unwrap_or(group_default);
                let mut new_item = Item::new(
                    c.item.template.clone(),
                    c.item.title.clone(),
                    sens,
                    now,
                    self.device_id,
                );
                new_item.urls = c.item.urls;
                new_item.notes = c.item.notes;
                new_item.tags = c.item.tags;
                new_item.ai_readable = c.item.ai_readable;
                if c.item.fields.is_empty() {
                    if let Some(tpl) = self.templates.iter().find(|t| t.id == c.item.template) {
                        for tf in &tpl.fields {
                            new_item.fields.push(Field::new(
                                tf.label.clone(),
                                tf.kind.clone(),
                                "",
                                rng,
                            ));
                        }
                    }
                } else {
                    for df in c.item.fields {
                        new_item
                            .fields
                            .push(Field::new(df.label, df.kind, df.value, rng));
                    }
                }
                let item_id = pw_core::model::new_id(rng);
                let title = new_item.title.clone();
                self.items.insert(
                    0,
                    StoredMockItem {
                        id: item_id,
                        versions: vec![VersionRecord {
                            version: 1,
                            group_id: c.group_id,
                            item: new_item,
                            attachment_metas: vec![],
                            device_name: self.device_name.clone(),
                        }],
                    },
                );
                self.push_log(
                    now,
                    LogAction::Create,
                    LogOutcome::Allowed,
                    Some(item_id),
                    Some(title),
                    "新建条目",
                );
                Response::ItemSaved(ItemSaved {
                    item_id,
                    group_id: c.group_id,
                    version: 1,
                })
            }
            Request::UpdateItem(u) => {
                let Some(stored) = self.items.iter_mut().find(|x| x.id == u.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let base = stored.latest();
                if let Some(bv) = u.base_version {
                    if bv != base.version {
                        return Response::Error(LocalError::new(
                            LocalErrorCode::Conflict,
                            format!("版本冲突：当前最新为 v{}", base.version),
                        ));
                    }
                }
                let mut next_item = base.item.clone();
                let mut next_atts = base.attachment_metas.clone();
                if !u.patch.remove_attachments.is_empty() {
                    next_atts.retain(|a| !u.patch.remove_attachments.contains(&a.blob_id));
                }
                let mut patch = u.patch;
                patch.remove_attachments.clear();
                if let Err(e) = next_item.apply_patch(&patch, now, self.device_id, rng) {
                    return Response::Error(LocalError::from(&e));
                }
                let new_ver = base.version + 1;
                let new_gid = u.move_to_group.unwrap_or(base.group_id);
                let title = next_item.title.clone();
                stored.versions.push(VersionRecord {
                    version: new_ver,
                    group_id: new_gid,
                    item: next_item,
                    attachment_metas: next_atts,
                    device_name: self.device_name.clone(),
                });
                self.push_log(
                    now,
                    LogAction::Update,
                    LogOutcome::Allowed,
                    Some(u.item_id),
                    Some(title),
                    format!("保存修改 v{new_ver}"),
                );
                Response::ItemSaved(ItemSaved {
                    item_id: u.item_id,
                    group_id: new_gid,
                    version: new_ver,
                })
            }
            Request::TrashItem(t) => {
                let Some(stored) = self.items.iter_mut().find(|x| x.id == t.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let base = stored.latest();
                let mut next_item = base.item.clone();
                next_item.trashed = true;
                next_item.touch(now, self.device_id);
                let new_ver = base.version + 1;
                let gid = base.group_id;
                let atts = base.attachment_metas.clone();
                let title = next_item.title.clone();
                stored.versions.push(VersionRecord {
                    version: new_ver,
                    group_id: gid,
                    item: next_item,
                    attachment_metas: atts,
                    device_name: self.device_name.clone(),
                });
                self.push_log(
                    now,
                    LogAction::Trash,
                    LogOutcome::Allowed,
                    Some(t.item_id),
                    Some(title),
                    "移入回收站",
                );
                Response::ItemSaved(ItemSaved {
                    item_id: t.item_id,
                    group_id: gid,
                    version: new_ver,
                })
            }
            Request::RestoreItem(r) => {
                let Some(stored) = self.items.iter_mut().find(|x| x.id == r.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let latest_ver = stored.latest().version;
                let src = match r.version {
                    Some(v) => stored.versions.iter().find(|x| x.version == v),
                    None => Some(stored.latest()),
                };
                let Some(src) = src else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到指定的历史版本",
                    ));
                };
                let mut next_item = src.item.clone();
                next_item.trashed = false;
                next_item.touch(now, self.device_id);
                let gid = src.group_id;
                let atts = src.attachment_metas.clone();
                let new_ver = latest_ver + 1;
                let title = next_item.title.clone();
                stored.versions.push(VersionRecord {
                    version: new_ver,
                    group_id: gid,
                    item: next_item,
                    attachment_metas: atts,
                    device_name: self.device_name.clone(),
                });
                self.push_log(
                    now,
                    LogAction::Restore,
                    LogOutcome::Allowed,
                    Some(r.item_id),
                    Some(title),
                    format!("恢复/回滚生成 v{new_ver}"),
                );
                Response::ItemSaved(ItemSaved {
                    item_id: r.item_id,
                    group_id: gid,
                    version: new_ver,
                })
            }
            Request::PurgeItem(p) => {
                let Some(pos) = self.items.iter().position(|x| x.id == p.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                if !self.items[pos].latest().item.trashed {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "条目不在回收站内",
                    ));
                }
                let removed = self.items.remove(pos);
                let title = removed.latest().item.title.clone();
                self.push_log(
                    now,
                    LogAction::Purge,
                    LogOutcome::Allowed,
                    Some(p.item_id),
                    Some(title),
                    "从回收站彻底删除",
                );
                Response::Ok
            }
            Request::History(h) => {
                let Some(stored) = self.items.iter().find(|x| x.id == h.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let versions = stored
                    .versions
                    .iter()
                    .rev()
                    .map(|v| HistoryEntry {
                        version: v.version,
                        title: v.item.title.clone(),
                        updated_at: v.item.updated_at,
                        updated_by_device: v.item.updated_by_device,
                        device_name: Some(v.device_name.clone()),
                        trashed: v.item.trashed,
                    })
                    .collect();
                Response::History(HistoryList {
                    item_id: h.item_id,
                    versions,
                })
            }
            Request::ListGroups => {
                let groups = self
                    .groups
                    .iter()
                    .map(|g| {
                        let item_count = self
                            .items
                            .iter()
                            .filter(|it| {
                                let r = it.latest();
                                !r.item.trashed && r.group_id == g.id
                            })
                            .count() as u32;
                        GroupSummary {
                            shared_from: None,
                            id: g.id,
                            name: g.name.clone(),
                            icon: g.icon.clone(),
                            default_sensitivity: g.default_sensitivity,
                            item_count,
                            version: g.version,
                        }
                    })
                    .collect();
                Response::Groups(GroupList { groups })
            }
            Request::CreateGroup(cg) => {
                let gid = pw_core::model::new_id(rng);
                self.groups.push(StoredGroup {
                    id: gid,
                    name: cg.name,
                    icon: if cg.icon.is_empty() {
                        "◇".into()
                    } else {
                        cg.icon
                    },
                    default_sensitivity: cg.default_sensitivity,
                    version: 1,
                });
                Response::GroupSaved(GroupSaved {
                    group_id: gid,
                    version: 1,
                })
            }
            Request::UpdateGroup(ug) => {
                let Some(g) = self.groups.iter_mut().find(|x| x.id == ug.group_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到分组",
                    ));
                };
                if let Some(n) = ug.name {
                    g.name = n;
                }
                if let Some(ic) = ug.icon {
                    g.icon = ic;
                }
                if let Some(s) = ug.default_sensitivity {
                    g.default_sensitivity = s;
                }
                g.version += 1;
                Response::GroupSaved(GroupSaved {
                    group_id: g.id,
                    version: g.version,
                })
            }
            Request::Totp(t) => {
                let field_val = match t.target {
                    FieldTarget::Id { item_id, field_id } => self
                        .items
                        .iter()
                        .find(|x| x.id == item_id)
                        .and_then(|it| {
                            let rec = it.latest();
                            match field_id {
                                Some(fid) => rec.item.field(&fid),
                                None => configured_totp(&rec.item),
                            }
                        })
                        .map(|f| f.value.expose().to_string()),
                    FieldTarget::Reference { .. } => Some("JBSWY3DPEHPK3PXP".to_string()),
                };
                let Some(raw_secret) = field_val else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "未找到一次性验证码字段",
                    ));
                };
                match Totp::parse(&raw_secret) {
                    Ok(totp) => {
                        let out = totp.now(clock);
                        Response::Totp(TotpValue {
                            code: SecretString::new(out.code.as_str()),
                            remaining_secs: out.remaining_secs,
                            period: out.period,
                        })
                    }
                    Err(e) => Response::Error(LocalError::from(&e)),
                }
            }
            Request::Devices => {
                if self.mode == Mode::Local {
                    return Response::Devices(DeviceList {
                        devices: vec![],
                        pending: vec![],
                    });
                }
                Response::Devices(DeviceList {
                    devices: self.devices.clone(),
                    pending: self.pending_enrollments.clone(),
                })
            }
            Request::ApproveDevice(ad) => {
                if self.mode == Mode::Local {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持设备配对",
                    ));
                }
                if ad.pairing_code.trim().len() != 6 {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "请输入 6 位数字配对码",
                    ));
                }
                let pos = match ad.enrollment_id {
                    Some(id) => self.pending_enrollments.iter().position(|p| p.id == id),
                    None if self.pending_enrollments.len() == 1 => Some(0),
                    None => None,
                };
                let Some(idx) = pos else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到待批准请求",
                    ));
                };
                let p = self.pending_enrollments.remove(idx);
                self.devices.push(DeviceSummary {
                    id: p.id,
                    name: p.name,
                    platform: p.platform,
                    created_at: now,
                    last_seen_at: Some(now),
                    is_current: false,
                });
                Response::Ok
            }
            Request::RevokeDevice(rd) => {
                self.devices.retain(|d| d.id != rd.device_id);
                Response::Ok
            }
            Request::Log(l) => {
                let limit = l.limit.unwrap_or(100) as usize;
                let entries = self
                    .logs
                    .iter()
                    .filter(|e| l.item_id.is_none_or(|id| e.item_id == Some(id)))
                    .take(limit)
                    .cloned()
                    .collect();
                Response::Log(LogEntries { entries })
            }
            Request::Import1pux(imp) => {
                if imp.path.trim().is_empty() {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "路径不能为空",
                    ));
                }
                let gid = self.groups[0].id;
                Response::ImportReport(ImportReport {
                    vaults: vec![ImportedVault {
                        name: "Personal (假数据)".into(),
                        group_id: gid,
                        items: 2,
                    }],
                    attachments: 0,
                    converted_to_note: 0,
                    warnings: vec!["导入完成：请删除未加密的 .1pux 文件".into()],
                })
            }
            Request::Export(exp) => Response::Exported(ExportResult {
                path: exp.path,
                records: (self.items.len() + self.groups.len()) as u64,
                blobs: 1,
                bytes: 49152,
            }),
            Request::ChangePassword(cp) => {
                if !self.master_password.is_empty() && cp.current_password != self.master_password {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::UnlockFailed,
                        "当前主密码不正确",
                    ));
                }
                self.master_password = cp.new_password;
                Response::Ok
            }
            Request::FillCandidates(fc) => {
                let mut candidates = Vec::new();
                for it in &self.items {
                    let rec = it.latest();
                    if rec.item.trashed {
                        continue;
                    }
                    if rec
                        .item
                        .urls
                        .iter()
                        .any(|u| fc.url.contains(u.trim_start_matches("https://")))
                    {
                        candidates.push(FillCandidate {
                            item_id: it.id,
                            group_id: rec.group_id,
                            title: rec.item.title.clone(),
                            username: rec
                                .item
                                .username_field()
                                .map(|f| f.value.expose().to_string()),
                            username_field_id: rec.item.username_field().map(|f| f.id.clone()),
                            password_field_id: rec.item.password_field().map(|f| f.id.clone()),
                            totp_field_id: configured_totp(&rec.item).map(|f| f.id.clone()),
                            match_kind: UrlMatch::ExactHost,
                            sensitivity: rec.item.sensitivity,
                        });
                    }
                }
                Response::FillCandidates(FillCandidateList { candidates })
            }
            Request::SaveLogin(sl) => {
                let gid = sl.group_id.unwrap_or(self.groups[0].id);
                let mut item = Item::new(
                    "login",
                    sl.title.unwrap_or_else(|| sl.url.clone()),
                    Sensitivity::Normal,
                    now,
                    self.device_id,
                );
                item.urls = vec![sl.url];
                item.fields = vec![
                    Field::new("用户名", FieldKind::Text, sl.username, rng),
                    Field::new("密码", FieldKind::Password, sl.password, rng),
                    // 和真实 agent 一样按登录模板带上空的验证码字段（第 66 条：不算配置了验证码）
                    Field::new("一次性验证码", FieldKind::Totp, "", rng),
                ];
                let item_id = pw_core::model::new_id(rng);
                self.items.insert(
                    0,
                    StoredMockItem {
                        id: item_id,
                        versions: vec![VersionRecord {
                            version: 1,
                            group_id: gid,
                            item,
                            attachment_metas: vec![],
                            device_name: self.device_name.clone(),
                        }],
                    },
                );
                Response::ItemSaved(ItemSaved {
                    item_id,
                    group_id: gid,
                    version: 1,
                })
            }
            Request::ServerConnect(sc) => {
                self.mode = Mode::Sync;
                self.server_url = Some(sc.server_url);
                self.last_sync_at = Some(now);
                self.status_response()
            }
            Request::ServerDisconnect => {
                self.mode = Mode::Local;
                self.server_url = None;
                self.last_sync_at = None;
                self.status_response()
            }
            Request::Sync => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式无需远端同步",
                    ));
                }
                self.last_sync_at = Some(now);
                Response::Synced(SyncResult {
                    pulled: 0,
                    pushed: 0,
                    at: now,
                })
            }
            Request::BackupNow => {
                let info = BackupInfo {
                    path: format!(r"{}\backup-manual.1e9pw", self.backup_settings.dir),
                    created_at: now,
                    bytes: 49800,
                };
                self.last_backup_at = Some(now);
                self.backup_settings.last_backup_at = Some(now);
                self.backups.insert(0, info.clone());
                Response::BackupDone(info)
            }
            Request::BackupList => Response::Backups(BackupListing {
                settings: self.backup_settings.clone(),
                backups: self.backups.clone(),
            }),
            Request::BackupConfig(cfg) => {
                if let Some(en) = cfg.enabled {
                    self.backup_settings.enabled = en;
                }
                if let Some(dir) = cfg.dir {
                    self.backup_settings.dir = dir;
                }
                if let Some(keep) = cfg.keep {
                    self.backup_settings.keep = keep;
                }
                Response::BackupSettings(self.backup_settings.clone())
            }
            Request::McpHttpConfig(cfg) => {
                if cfg.port.is_some_and(|port| port < 1024) {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "端口必须在 1024–65535 之间",
                    ));
                }
                self.http.enabled = cfg.enabled.unwrap_or(self.http.enabled);
                self.http.allow_run = cfg.allow_run.unwrap_or(self.http.allow_run);
                self.http.port = cfg.port.unwrap_or(self.http.port);
                self.http.running = self.http.enabled && self.channels.mcp;
                if self.http_token.is_none() || cfg.rotate_token == Some(true) {
                    let mut bytes = [0; 32];
                    rng.fill_bytes(&mut bytes);
                    self.http_token = Some(pw_core::encoding::encode_b64(&bytes).into());
                }
                Response::McpHttpSettings(pw_proto::local::McpHttpSettings {
                    allow_run: self.http.allow_run,
                    enabled: self.http.enabled,
                    port: self.http.port,
                    running: self.http.running,
                    url: format!("http://127.0.0.1:{}/mcp", self.http.port),
                    token: if self.locked {
                        None
                    } else {
                        self.http_token.clone()
                    },
                    error: None,
                })
            }
            Request::ChannelConfig(cfg) => {
                if let Some(v) = cfg.cli {
                    self.channels.cli = v;
                }
                if let Some(v) = cfg.mcp {
                    self.channels.mcp = v;
                    self.http.running = self.http.enabled && v;
                }
                Response::ChannelSettings(self.channels)
            }
            Request::BackupRestore(_) => {
                self.initialized = true;
                self.locked = false;
                Response::Restored(pw_proto::local::RestoreReport {
                    account_id: self.account_id,
                    records: (self.items.len() + self.groups.len()) as u64,
                    blobs: 1,
                })
            }
            Request::ShareInvite(_)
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
            | Request::ShareLeave(_) => Response::Error(LocalError::new(
                LocalErrorCode::InvalidRequest,
                "分组共享尚未实现",
            )),
            Request::EmergencyKit => Response::EmergencyKit(EmergencyKitInfo {
                account_id: self.account_id,
                secret_key: self.secret_key_display.clone(),
                mode: self.mode,
                server_url: self.server_url.clone(),
            }),
            Request::AddAttachment(add) => {
                let Some(stored) = self.items.iter_mut().find(|x| x.id == add.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let base = stored.latest();
                let mut atts = base.attachment_metas.clone();
                let name = add.name.unwrap_or_else(|| {
                    std::path::Path::new(&add.path)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "attachment.bin".into())
                });
                atts.push(AttachmentMeta {
                    blob_id: pw_core::model::new_id(rng),
                    name,
                    size: 4096,
                });
                let mut next_item = base.item.clone();
                next_item.touch(now, self.device_id);
                let new_ver = base.version + 1;
                let gid = base.group_id;
                stored.versions.push(VersionRecord {
                    version: new_ver,
                    group_id: gid,
                    item: next_item,
                    attachment_metas: atts,
                    device_name: self.device_name.clone(),
                });
                Response::ItemSaved(ItemSaved {
                    item_id: add.item_id,
                    group_id: gid,
                    version: new_ver,
                })
            }
            Request::SaveAttachment(_) => Response::Ok,
            Request::ResolveRefs(_) => {
                Response::Resolved(pw_proto::local::ResolvedRefs { values: vec![] })
            }
            Request::Hello(_)
            | Request::Status
            | Request::OpenDesktop
            | Request::Unlock(_)
            | Request::Lock
            | Request::GeneratePassword(_)
            | Request::Templates
            | Request::Init(_)
            | Request::Join(_)
            | Request::JoinStatus => unreachable!("已在前置分支处理"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::clock::ManualClock;
    use pw_core::model::{FieldChange, ItemPatch};
    use pw_core::rng::DeterministicRng;
    use pw_proto::local::{
        GetItemRequest, InitRequest, ListRequest, RestoreItemRequest, RevealPurpose, RevealRequest,
        UnlockRequest, UpdateItemRequest,
    };

    #[test]
    fn mock_mcp_http_follows_lock_and_channel() {
        let clock = ManualClock::from_unix(2_000_000_000);
        let mut rng = DeterministicRng::from_seed_u64(8);
        let mut core = MockAgentCore::new_seeded(true, false, &clock);
        let mut call = |req| core.handle(req, &clock, &mut rng);
        let Response::McpHttpSettings(s) = call(Request::McpHttpConfig(
            pw_proto::local::McpHttpConfigRequest {
                allow_run: None,
                enabled: Some(true),
                port: Some(8100),
                rotate_token: None,
            },
        )) else {
            panic!()
        };
        assert!(s.running && s.token.is_some());
        call(Request::ChannelConfig(
            pw_proto::local::ChannelConfigRequest {
                cli: None,
                mcp: Some(false),
            },
        ));
        call(Request::Lock);
        let Response::McpHttpSettings(s) = call(Request::McpHttpConfig(Default::default())) else {
            panic!()
        };
        assert!(s.enabled && !s.running && s.token.is_none());
        let Response::Status(st) = call(Request::Status) else {
            panic!()
        };
        assert_eq!(st.mcp_http.unwrap().port, 8100);
    }

    #[test]
    fn mock_agent_end_to_end_wizard_unlock_edit_and_rollback_with_injected_clock_and_rng() {
        let clock = ManualClock::new("2026-12-14T09:00:00Z".parse().unwrap());
        let mut rng_a = DeterministicRng::from_seed_u64(2026);
        let mut rng_b = DeterministicRng::from_seed_u64(2026);

        let mut core_a = MockAgentCore::new_seeded(false, true, &clock);
        let mut core_b = MockAgentCore::new_seeded(false, true, &clock);

        // 1. 同种子与时钟下初始化生成的 account_id 与 40 字符额外密钥完全确定
        let res_a = core_a.handle(
            Request::Init(InitRequest {
                password: "Demo-Master-Password!".into(),
                server: None,
                device_name: Some("Win11-Test".into()),
            }),
            &clock,
            &mut rng_a,
        );
        let res_b = core_b.handle(
            Request::Init(InitRequest {
                password: "Demo-Master-Password!".into(),
                server: None,
                device_name: Some("Win11-Test".into()),
            }),
            &clock,
            &mut rng_b,
        );
        assert_eq!(res_a, res_b);
        if let Response::Initialized(init_res) = &res_a {
            assert_eq!(init_res.secret_key.expose().len(), 40);
            assert!(init_res.secret_key.expose().starts_with("A1-"));
        } else {
            panic!("应返回 Initialized");
        }

        // 2. 锁定后拒绝 list，主密码解锁后放行
        assert_eq!(
            core_a.handle(Request::Lock, &clock, &mut rng_a),
            Response::Ok
        );
        assert!(matches!(
            core_a.handle(Request::List(ListRequest::default()), &clock, &mut rng_a),
            Response::Error(LocalError {
                code: LocalErrorCode::Locked,
                ..
            })
        ));
        assert!(matches!(
            core_a.handle(
                Request::Unlock(UnlockRequest {
                    password: "wrong".into()
                }),
                &clock,
                &mut rng_a
            ),
            Response::Error(LocalError {
                code: LocalErrorCode::UnlockFailed,
                ..
            })
        ));
        assert_eq!(
            core_a.handle(
                Request::Unlock(UnlockRequest {
                    password: "Demo-Master-Password!".into()
                }),
                &clock,
                &mut rng_a
            ),
            Response::Ok
        );

        // 3. 列表、详情修改与历史回滚
        let Response::Items(items) =
            core_a.handle(Request::List(ListRequest::default()), &clock, &mut rng_a)
        else {
            panic!("应返回条目列表");
        };
        assert!(!items.items.is_empty());
        let vpn = &items.items[0];
        let v_before = vpn.version;

        clock.advance(ChronoDuration::seconds(30));
        let Response::ItemSaved(saved) = core_a.handle(
            Request::UpdateItem(UpdateItemRequest {
                item_id: vpn.id,
                base_version: Some(v_before),
                patch: ItemPatch {
                    title: Some("公司 VPN 核心网关（新网关）".into()),
                    fields: vec![FieldChange::Set {
                        id: "f_vpnpwd01".into(),
                        label: None,
                        kind: None,
                        value: Some("RotatedFakePwd_999!".into()),
                    }],
                    ..Default::default()
                },
                move_to_group: None,
            }),
            &clock,
            &mut rng_a,
        ) else {
            panic!("应保存成功");
        };
        assert_eq!(saved.version, v_before + 1);

        // 回滚回 v_before
        clock.advance(ChronoDuration::seconds(30));
        let Response::ItemSaved(rolled) = core_a.handle(
            Request::RestoreItem(RestoreItemRequest {
                item_id: vpn.id,
                version: Some(v_before),
            }),
            &clock,
            &mut rng_a,
        ) else {
            panic!("应回滚成功");
        };
        assert_eq!(rolled.version, v_before + 2);

        let Response::Item(detail) = core_a.handle(
            Request::GetItem(GetItemRequest {
                item_id: vpn.id,
                version: None,
            }),
            &clock,
            &mut rng_a,
        ) else {
            panic!("应返回详情");
        };
        assert_eq!(detail.summary.title, "公司 VPN 核心网关");

        let Response::Revealed(rev) = core_a.handle(
            Request::Reveal(RevealRequest {
                item_id: vpn.id,
                field_ids: vec!["f_vpnpwd01".into()],
                version: None,
                purpose: RevealPurpose::Display,
            }),
            &clock,
            &mut rng_a,
        ) else {
            panic!("应返回明文");
        };
        assert_eq!(rev.fields[0].value.expose(), "Demo$Vpn_9842!Glass#FakeOnly");
    }

    #[test]
    fn notes_follow_interface_rule_60() {
        let clock = ManualClock::new("2026-12-14T09:00:00Z".parse().unwrap());
        let mut rng = DeterministicRng::from_seed_u64(7);
        let mut core = MockAgentCore::new_seeded(true, false, &clock);

        // 搜索不匹配备注
        let res = core.handle(
            Request::Search(pw_proto::local::SearchRequest {
                query: "维护窗口".into(),
                group_id: None,
                limit: None,
            }),
            &clock,
            &mut rng,
        );
        let Response::Items(list) = res else {
            panic!("应返回 Items")
        };
        assert!(list.items.is_empty(), "搜索不应命中备注");

        let all = match core.handle(Request::List(ListRequest::default()), &clock, &mut rng) {
            Response::Items(l) => l.items,
            other => panic!("{other:?}"),
        };
        let vpn = all
            .iter()
            .find(|i| i.sensitivity == Sensitivity::High && i.title.contains("VPN"))
            .expect("假数据里应有高敏感 VPN 条目");

        // 高敏感条目的详情不带备注
        let Response::Item(detail) = core.handle(
            Request::GetItem(GetItemRequest {
                item_id: vpn.id,
                version: None,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!("应返回 Item")
        };
        assert!(detail.notes.is_empty());

        // reveal 的 notes 伪字段拿到备注
        let Response::Revealed(rev) = core.handle(
            Request::Reveal(RevealRequest {
                item_id: vpn.id,
                field_ids: vec![NOTES_FIELD_ID.into()],
                version: None,
                purpose: RevealPurpose::Display,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!("应返回 Revealed")
        };
        assert_eq!(rev.fields.len(), 1);
        assert_eq!(rev.fields[0].field_id, NOTES_FIELD_ID);
        assert!(rev.fields[0].value.expose().contains("维护窗口"));
    }

    #[test]
    fn blank_totp_field_is_not_configured_per_rule_66() {
        use pw_proto::local::{FillCandidatesRequest, SaveLoginRequest, TotpRequest};
        let clock = ManualClock::new("2026-12-14T09:00:00Z".parse().unwrap());
        let mut rng = DeterministicRng::from_seed_u64(66);
        let mut core = MockAgentCore::new_seeded(true, false, &clock);

        let Response::ItemSaved(saved) = core.handle(
            Request::SaveLogin(SaveLoginRequest {
                url: "https://blank-totp.demo.test/login".into(),
                username: "fake_user@demo.test".into(),
                password: SecretString::new("FakeOnly_Pass_66!"),
                title: None,
                group_id: None,
                item_id: None,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!("应保存成功");
        };

        let Response::Item(detail) = core.handle(
            Request::GetItem(GetItemRequest {
                item_id: saved.item_id,
                version: None,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!("应返回详情");
        };
        assert!(detail
            .summary
            .fields
            .iter()
            .any(|f| f.kind == FieldKind::Totp));
        assert!(!detail.summary.has_totp, "空的验证码字段不算配置了验证码");

        let Response::FillCandidates(list) = core.handle(
            Request::FillCandidates(FillCandidatesRequest {
                url: "https://blank-totp.demo.test/login".into(),
            }),
            &clock,
            &mut rng,
        ) else {
            panic!("应返回候选");
        };
        let cand = list
            .candidates
            .iter()
            .find(|c| c.item_id == saved.item_id)
            .expect("新保存的登录应在候选里");
        assert_eq!(cand.totp_field_id, None);

        let res = core.handle(
            Request::Totp(TotpRequest {
                target: FieldTarget::Id {
                    item_id: saved.item_id,
                    field_id: None,
                },
            }),
            &clock,
            &mut rng,
        );
        assert!(matches!(res, Response::Error(_)), "{res:?}");

        // 有种子的条目照常
        let gh = match core.handle(Request::List(ListRequest::default()), &clock, &mut rng) {
            Response::Items(l) => l.items.into_iter().find(|i| i.title.contains("GitHub")),
            other => panic!("{other:?}"),
        }
        .expect("假数据里应有 GitHub 条目");
        assert!(gh.has_totp);
    }
}
