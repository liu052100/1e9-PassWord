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
use pw_proto::api::{
    DeviceSummary, InviteState, MemberStatus, PendingEnrollment, Platform, ShareMember, ShareRole,
    UnclaimedInvite,
};
use pw_proto::local::{
    AttachmentMeta, BackupInfo, BackupListing, BackupSettings, Channel, Denied, DeniedReason,
    DeviceList, EmergencyKitInfo, ExportResult, FieldMeta, FieldTarget, FillCandidate,
    FillCandidateList, GeneratedPassword, GroupList, GroupSaved, GroupSummary, HelloReply,
    HistoryEntry, HistoryList, ImportReport, ImportedVault, InitResult, ItemDetail, ItemList,
    ItemSaved, ItemSummary, JoinProgress, JoinState, LocalError, LocalErrorCode, LogAction,
    LogEntries, LogEntry, LogOutcome, LoginCheck, LoginCheckStatus, Mode, PasswordCheckup,
    PendingStatus, Request, Response, RevealedField, RevealedValues, RotationAction, ShareGroup,
    ShareInvited, ShareJoinRequest, ShareJoinState, ShareJoinStatus, ShareList, SharePending,
    SharedFrom, SharedGroupStatus, SyncResult, TemplateList, TotpValue, UrlMatch, PROTOCOL_VERSION,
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
    shared_from: Option<SharedFrom>,
}

struct MockPendingShare {
    status: PendingStatus,
    member_id: Uuid,
    member_name: String,
    role: ShareRole,
    expires_at: DateTime<Utc>,
    expected_code: String,
    failed_attempts: u8,
}

struct MockOwnedShare {
    group_id: Uuid,
    rotation_id: Option<Uuid>,
    blocked_item_id: Option<Uuid>,
    invites: Vec<UnclaimedInvite>,
    awaiting_invites: Vec<Uuid>,
    confirm_recipients: Option<Vec<ShareMember>>,
    members: Vec<ShareMember>,
    pending: Vec<MockPendingShare>,
}

struct MockPendingJoin {
    join_id: Uuid,
    status: ShareJoinStatus,
    owner_name: String,
    group_name: String,
    role: ShareRole,
    expires_at: DateTime<Utc>,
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
    shared_group_statuses: Vec<SharedGroupStatus>,
    owned_shares: Vec<MockOwnedShare>,
    pending_joins: Vec<MockPendingJoin>,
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
        let g_shared_ro = Uuid::from_u128(0x11111111_1111_4111_8111_000000000005);
        let link_ro = Uuid::from_u128(0x33333333_3333_4333_8333_000000000001);

        let groups = vec![
            StoredGroup {
                id: g_personal,
                name: "个人".into(),
                icon: "○".into(),
                default_sensitivity: Sensitivity::Normal,
                version: 1,
                shared_from: None,
            },
            StoredGroup {
                id: g_company,
                name: "公司".into(),
                icon: "◆".into(),
                default_sensitivity: Sensitivity::High,
                version: 2,
                shared_from: None,
            },
            StoredGroup {
                id: g_ycc,
                name: "项目-ycc".into(),
                icon: "◇".into(),
                default_sensitivity: Sensitivity::Normal,
                version: 1,
                shared_from: None,
            },
            StoredGroup {
                id: g_infra,
                name: "基础设施".into(),
                icon: "⬡".into(),
                default_sensitivity: Sensitivity::High,
                version: 1,
                shared_from: None,
            },
            StoredGroup {
                id: g_shared_ro,
                name: "团队运维".into(),
                icon: "◈".into(),
                default_sensitivity: Sensitivity::Normal,
                version: 1,
                shared_from: Some(SharedFrom {
                    link_id: link_ro,
                    owner_name: "陈明".into(),
                    role: ShareRole::Read,
                    rotating: false,
                }),
            },
        ];

        let shared_group_statuses = vec![SharedGroupStatus {
            group_id: g_shared_ro,
            link_id: link_ro,
            role: ShareRole::Read,
            rotating: false,
            local_only: false,
            last_sync_at: Some(now),
            error: None,
        }];

        let owned_shares = vec![MockOwnedShare {
            group_id: g_ycc,
            rotation_id: None,
            blocked_item_id: None,
            invites: vec![UnclaimedInvite {
                inv: Uuid::from_u128(0x88888888_8888_4888_8888_000000000001),
                role: ShareRole::Read,
                expires_at: now + ChronoDuration::hours(24),
                state: InviteState::Open,
            }],
            awaiting_invites: vec![],
            confirm_recipients: None,
            members: vec![
                ShareMember {
                    member_id: Uuid::from_u128(0x99999999_9999_4999_8999_000000000001),
                    member_name: "林晓".into(),
                    role: ShareRole::Edit,
                    status: MemberStatus::Active,
                    joined_at: now - ChronoDuration::days(4),
                    last_sync_at: Some(now - ChronoDuration::minutes(5)),
                    share_version: 2,
                },
                ShareMember {
                    member_id: Uuid::from_u128(0x99999999_9999_4999_8999_000000000002),
                    member_name: "周涛".into(),
                    role: ShareRole::Read,
                    status: MemberStatus::Active,
                    joined_at: now - ChronoDuration::days(2),
                    last_sync_at: Some(now - ChronoDuration::minutes(20)),
                    share_version: 1,
                },
            ],
            pending: vec![MockPendingShare {
                status: PendingStatus::Ready,
                member_id: Uuid::from_u128(0x99999999_9999_4999_8999_000000000003),
                member_name: "王敏".into(),
                role: ShareRole::Read,
                expires_at: now + ChronoDuration::hours(24),
                expected_code: "048291".into(),
                failed_attempts: 0,
            }],
        }];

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

        let srv_id = Uuid::from_u128(0x22222222_2222_4222_8222_000000000007);
        let mut srv_v1 = Item::new(
            "server",
            "Linux Mint 构建测试机",
            Sensitivity::Normal,
            now,
            linux_dev,
        );
        srv_v1.urls = vec!["ssh://192.168.50.21:22".into()];
        srv_v1.fields = vec![
            mk_field("f_srvhost1", "主机", FieldKind::Text, "192.168.50.21"),
            mk_field("f_srvuser1", "用户名", FieldKind::Text, "ci-runner"),
            mk_field(
                "f_srvpwd01",
                "密码",
                FieldKind::Password,
                "Demo_MintRunner#8821_Fake",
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
            StoredMockItem {
                id: srv_id,
                versions: vec![VersionRecord {
                    version: 1,
                    group_id: g_shared_ro,
                    item: srv_v1,
                    attachment_metas: vec![],
                    device_name: "陈明的开发机".into(),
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
            shared_group_statuses,
            owned_shares,
            pending_joins: vec![],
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

    fn is_shared_boundary(&self, gid: Uuid) -> bool {
        if self
            .groups
            .iter()
            .any(|g| g.id == gid && g.shared_from.is_some())
        {
            return true;
        }
        self.owned_shares.iter().any(|o| {
            o.group_id == gid
                && (o.rotation_id.is_some()
                    || !o.invites.is_empty()
                    || !o.pending.is_empty()
                    || !o.awaiting_invites.is_empty()
                    || o.members.iter().any(|m| m.status == MemberStatus::Active))
        })
    }

    fn check_group_write_access(&self, gid: Uuid) -> Option<Response> {
        if let Some(sf) = self
            .groups
            .iter()
            .find(|g| g.id == gid)
            .and_then(|g| g.shared_from.as_ref())
        {
            if sf.role == ShareRole::Read {
                return Some(Response::Denied(Denied {
                    reason: DeniedReason::ShareReadOnly,
                    message: "当前共享分组为只读权限，无法修改、删除或移动条目".into(),
                }));
            }
            if sf.rotating {
                return Some(Response::Error(LocalError::new(
                    LocalErrorCode::GroupRotating,
                    "该共享分组正在换钥匙，暂时冻结写入",
                )));
            }
        }
        if self
            .owned_shares
            .iter()
            .any(|o| o.group_id == gid && o.rotation_id.is_some())
        {
            return Some(Response::Error(LocalError::new(
                LocalErrorCode::GroupRotating,
                "该分组正在换钥匙，暂时冻结写入",
            )));
        }
        None
    }

    fn status_response(&self) -> Response {
        Response::Status(pw_proto::local::StatusInfo {
            shared_groups: if self.initialized && !self.locked {
                self.shared_group_statuses.clone()
            } else {
                Vec::new()
            },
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
                self.pending_joins
                    .retain(|j| !matches!(j.status, ShareJoinStatus::Preview {}));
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
                    format!("{:?}", r.purpose).to_lowercase(),
                );
                Response::Revealed(RevealedValues {
                    item_id: r.item_id,
                    version: ver,
                    fields,
                })
            }
            Request::CreateItem(c) => {
                if let Some(err) = self.check_group_write_access(c.group_id) {
                    return err;
                }
                let (group_default, is_member_group) = self
                    .groups
                    .iter()
                    .find(|g| g.id == c.group_id)
                    .map(|g| (g.default_sensitivity, g.shared_from.is_some()))
                    .unwrap_or((Sensitivity::Normal, false));
                let sens = c.item.sensitivity.unwrap_or(group_default);
                if is_member_group
                    && (c.item.ai_readable
                        || (group_default == Sensitivity::High && sens == Sensitivity::Normal))
                {
                    return Response::Denied(Denied {
                        reason: DeniedReason::OwnerRequired,
                        message: "只有分组主人能降低敏感度或开启 AI 可读".into(),
                    });
                }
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
                let Some(pos) = self.items.iter().position(|x| x.id == u.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let src_gid = self.items[pos].latest().group_id;
                let base_ver = self.items[pos].latest().version;
                let base_sens = self.items[pos].latest().item.sensitivity;
                let base_ai = self.items[pos].latest().item.ai_readable;
                if let Some(err) = self.check_group_write_access(src_gid) {
                    return err;
                }
                if let Some(dst_gid) = u.move_to_group {
                    if dst_gid != src_gid {
                        if let Some(err) = self.check_group_write_access(dst_gid) {
                            return err;
                        }
                    }
                }
                if let Some(bv) = u.base_version {
                    if bv != base_ver {
                        return Response::Error(LocalError::new(
                            LocalErrorCode::Conflict,
                            format!("版本冲突：当前最新为 v{base_ver}"),
                        ));
                    }
                }
                let src_is_member = self
                    .groups
                    .iter()
                    .any(|g| g.id == src_gid && g.shared_from.is_some());
                let dst_is_member = u.move_to_group.is_some_and(|dst| {
                    self.groups
                        .iter()
                        .any(|g| g.id == dst && g.shared_from.is_some())
                });
                if (src_is_member || dst_is_member)
                    && ((base_sens == Sensitivity::High
                        && u.patch.sensitivity == Some(Sensitivity::Normal))
                        || (!base_ai && u.patch.ai_readable == Some(true)))
                {
                    return Response::Denied(Denied {
                        reason: DeniedReason::OwnerRequired,
                        message: "只有分组主人能降低敏感度或开启 AI 可读".into(),
                    });
                }
                let base = self.items[pos].latest();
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
                let new_gid = u.move_to_group.unwrap_or(src_gid);
                let cross_shared = new_gid != src_gid
                    && (self.is_shared_boundary(src_gid) || self.is_shared_boundary(new_gid));
                let title = next_item.title.clone();
                if cross_shared {
                    let new_item_id = pw_core::model::new_id(rng);
                    let mut trashed_orig = self.items[pos].latest().item.clone();
                    let orig_atts = self.items[pos].latest().attachment_metas.clone();
                    trashed_orig.trashed = true;
                    trashed_orig.touch(now, self.device_id);
                    self.items[pos].versions.push(VersionRecord {
                        version: base_ver + 1,
                        group_id: src_gid,
                        item: trashed_orig,
                        attachment_metas: orig_atts,
                        device_name: self.device_name.clone(),
                    });
                    next_item.trashed = false;
                    self.items.insert(
                        0,
                        StoredMockItem {
                            id: new_item_id,
                            versions: vec![VersionRecord {
                                version: 1,
                                group_id: new_gid,
                                item: next_item,
                                attachment_metas: next_atts,
                                device_name: self.device_name.clone(),
                            }],
                        },
                    );
                    self.push_log(
                        now,
                        LogAction::Update,
                        LogOutcome::Allowed,
                        Some(new_item_id),
                        Some(title),
                        "跨共享分组移动：新建条目并回收原条目",
                    );
                    return Response::ItemSaved(ItemSaved {
                        item_id: new_item_id,
                        group_id: new_gid,
                        version: 1,
                    });
                }
                let new_ver = base_ver + 1;
                self.items[pos].versions.push(VersionRecord {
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
                let Some(pos) = self.items.iter().position(|x| x.id == t.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let gid = self.items[pos].latest().group_id;
                if let Some(err) = self.check_group_write_access(gid) {
                    return err;
                }
                let base = self.items[pos].latest();
                let mut next_item = base.item.clone();
                next_item.trashed = true;
                next_item.touch(now, self.device_id);
                let new_ver = base.version + 1;
                let atts = base.attachment_metas.clone();
                let title = next_item.title.clone();
                self.items[pos].versions.push(VersionRecord {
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
                let Some(pos) = self.items.iter().position(|x| x.id == r.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let gid = self.items[pos].latest().group_id;
                if let Some(err) = self.check_group_write_access(gid) {
                    return err;
                }
                let stored = &mut self.items[pos];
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
                let gid = self.items[pos].latest().group_id;
                if self
                    .groups
                    .iter()
                    .any(|g| g.id == gid && g.shared_from.is_some())
                {
                    return Response::Denied(Denied {
                        reason: DeniedReason::OwnerRequired,
                        message: "只有分组主人能彻底删除条目".into(),
                    });
                }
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
                            is_default: g.id == self.groups[0].id,
                            shared_from: g.shared_from.clone(),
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
                    shared_from: None,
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
                if g.shared_from.is_some() {
                    return Response::Denied(Denied {
                        reason: DeniedReason::OwnerRequired,
                        message: "只有分组主人能修改分组设置".into(),
                    });
                }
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
                            same_port: true,
                            site: String::new(),
                            http_ok: false,
                            sensitivity: rec.item.sensitivity,
                        });
                    }
                }
                Response::FillCandidates(FillCandidateList { candidates })
            }
            Request::CheckLogin(_) => Response::LoginCheck(LoginCheck {
                status: LoginCheckStatus::New,
                item_id: None,
                title: None,
            }),
            Request::PasswordCheckup(r) => {
                let count = |high: bool| {
                    self.items
                        .iter()
                        .filter(|it| {
                            let item = &it.latest().item;
                            !item.trashed
                                && item.password_field().is_some()
                                && (item.sensitivity == Sensitivity::High) == high
                        })
                        .count() as u32
                };
                let (normal, high) = (count(false), count(true));
                let all = r.include_high;
                // 和其他高敏感操作一样，假 agent 当作已经在本机确认过
                let outcome = if all && high > 0 {
                    LogOutcome::Confirmed
                } else {
                    LogOutcome::Allowed
                };
                self.push_log(now, LogAction::Read, outcome, None, None, "密码体检");
                Response::PasswordCheckup(PasswordCheckup {
                    checked: if all { normal + high } else { normal },
                    high_skipped: if all { 0 } else { high },
                    ..Default::default()
                })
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
            Request::ShareJoins => {
                let joins = self
                    .pending_joins
                    .iter()
                    .filter(|j| {
                        matches!(
                            j.status,
                            ShareJoinStatus::Submitting {}
                                | ShareJoinStatus::WaitingOwner {}
                                | ShareJoinStatus::Pending { .. }
                        )
                    })
                    .map(|j| ShareJoinState {
                        join_id: j.join_id,
                        status: j.status.clone(),
                        owner_name: j.owner_name.clone(),
                        group_name: j.group_name.clone(),
                        role: j.role,
                        expires_at: j.expires_at,
                    })
                    .collect();
                Response::ShareJoins { joins }
            }
            Request::ShareJoin(req) => match req {
                ShareJoinRequest::Preview { url, .. } => {
                    let raw = url.expose().trim();
                    if raw.is_empty() || !raw.contains('#') {
                        return Response::Error(LocalError::new(
                            LocalErrorCode::InvalidRequest,
                            "邀请链接格式不正确，请粘贴完整链接",
                        ));
                    }
                    let join_id = pw_core::model::new_id(rng);
                    let role = if raw.contains("role=edit") {
                        ShareRole::Edit
                    } else {
                        ShareRole::Read
                    };
                    let rec = MockPendingJoin {
                        join_id,
                        status: ShareJoinStatus::Preview {},
                        owner_name: "林周".into(),
                        group_name: "后端联调组".into(),
                        role,
                        expires_at: now + ChronoDuration::hours(24),
                    };
                    let state = ShareJoinState {
                        join_id: rec.join_id,
                        status: rec.status.clone(),
                        owner_name: rec.owner_name.clone(),
                        group_name: rec.group_name.clone(),
                        role: rec.role,
                        expires_at: rec.expires_at,
                    };
                    self.pending_joins.push(rec);
                    Response::ShareJoinState(state)
                }
                ShareJoinRequest::Accept { join_id } => {
                    let Some(rec) = self.pending_joins.iter_mut().find(|j| j.join_id == join_id)
                    else {
                        return Response::Error(LocalError::new(
                            LocalErrorCode::NotFound,
                            "找不到该加入预览",
                        ));
                    };
                    rec.status = ShareJoinStatus::WaitingOwner {};
                    Response::ShareJoinState(ShareJoinState {
                        join_id: rec.join_id,
                        status: rec.status.clone(),
                        owner_name: rec.owner_name.clone(),
                        group_name: rec.group_name.clone(),
                        role: rec.role,
                        expires_at: rec.expires_at,
                    })
                }
                ShareJoinRequest::Cancel { join_id } => {
                    let Some(pos) = self.pending_joins.iter().position(|j| j.join_id == join_id)
                    else {
                        return Response::Error(LocalError::new(
                            LocalErrorCode::NotFound,
                            "找不到该加入申请",
                        ));
                    };
                    let rec = self.pending_joins.remove(pos);
                    Response::ShareJoinState(ShareJoinState {
                        join_id: rec.join_id,
                        status: ShareJoinStatus::Cancelled {},
                        owner_name: rec.owner_name,
                        group_name: rec.group_name,
                        role: rec.role,
                        expires_at: rec.expires_at,
                    })
                }
            },
            Request::ShareJoinStatus(req) => {
                let Some(pos) = self
                    .pending_joins
                    .iter()
                    .position(|j| j.join_id == req.join_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到该加入申请",
                    ));
                };
                match self.pending_joins[pos].status {
                    ShareJoinStatus::Submitting {} => {
                        self.pending_joins[pos].status = ShareJoinStatus::WaitingOwner {};
                    }
                    ShareJoinStatus::WaitingOwner {} => {
                        let code = format!("{:06}", rng.next_u32() % 1_000_000);
                        self.pending_joins[pos].status = ShareJoinStatus::Pending {
                            code: SecretString::new(code),
                        };
                    }
                    ShareJoinStatus::Pending { .. } => {
                        let link_id = pw_core::model::new_id(rng);
                        let new_gid = pw_core::model::new_id(rng);
                        let rec = self.pending_joins.remove(pos);
                        self.groups.push(StoredGroup {
                            id: new_gid,
                            name: rec.group_name.clone(),
                            icon: "◈".into(),
                            default_sensitivity: Sensitivity::Normal,
                            version: 1,
                            shared_from: Some(SharedFrom {
                                link_id,
                                owner_name: rec.owner_name.clone(),
                                role: rec.role,
                                rotating: false,
                            }),
                        });
                        self.shared_group_statuses.push(SharedGroupStatus {
                            group_id: new_gid,
                            link_id,
                            role: rec.role,
                            rotating: false,
                            local_only: false,
                            last_sync_at: Some(now),
                            error: None,
                        });
                        return Response::ShareJoinState(ShareJoinState {
                            join_id: rec.join_id,
                            status: ShareJoinStatus::Approved { link_id },
                            owner_name: rec.owner_name,
                            group_name: rec.group_name,
                            role: rec.role,
                            expires_at: rec.expires_at,
                        });
                    }
                    _ => {}
                }
                let rec = &self.pending_joins[pos];
                Response::ShareJoinState(ShareJoinState {
                    join_id: rec.join_id,
                    status: rec.status.clone(),
                    owner_name: rec.owner_name.clone(),
                    group_name: rec.group_name.clone(),
                    role: rec.role,
                    expires_at: rec.expires_at,
                })
            }
            Request::ShareLeave(req) => {
                let Some(pos) = self.groups.iter().position(|g| {
                    g.shared_from
                        .as_ref()
                        .is_some_and(|sf| sf.link_id == req.link_id)
                }) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到该共享连接",
                    ));
                };
                let removed = self.groups.remove(pos);
                self.shared_group_statuses
                    .retain(|s| s.link_id != req.link_id);
                self.items.retain(|it| it.latest().group_id != removed.id);
                self.push_log(
                    now,
                    LogAction::Admin,
                    if req.force_local {
                        LogOutcome::Confirmed
                    } else {
                        LogOutcome::Allowed
                    },
                    None,
                    None,
                    format!(
                        "{}共享分组：{}",
                        if req.force_local {
                            "仅本机强制退出"
                        } else {
                            "退出"
                        },
                        removed.name
                    ),
                );
                Response::Ok
            }
            Request::ShareList => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理，请先连接自建同步服务器",
                    ));
                }
                let groups = self
                    .owned_shares
                    .iter()
                    .map(|o| ShareGroup {
                        group_id: o.group_id,
                        rotation_id: o.rotation_id,
                        blocked_item_id: o.blocked_item_id,
                        invites: o.invites.clone(),
                        awaiting_invites: o.awaiting_invites.clone(),
                        confirm_recipients: o.confirm_recipients.clone(),
                        members: o.members.clone(),
                        pending: o
                            .pending
                            .iter()
                            .map(|p| SharePending {
                                status: p.status,
                                member_id: p.member_id,
                                member_name: p.member_name.clone(),
                                role: p.role,
                                expires_at: p.expires_at,
                            })
                            .collect(),
                    })
                    .collect();
                Response::ShareList(ShareList {
                    groups,
                    // 模拟后台不模拟首次启用，主人身份一直视为已启用。
                    sharing_enabled: true,
                })
            }
            Request::ShareInvite(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享邀请，请先连接自建同步服务器",
                    ));
                }
                let Some(grp) = self.groups.iter().find(|g| g.id == req.group_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到分组",
                    ));
                };
                if grp.shared_from.is_some() {
                    return Response::Denied(Denied {
                        reason: DeniedReason::OwnerRequired,
                        message: "只有分组主人能发起共享邀请".into(),
                    });
                }
                if req.owner_name.trim().is_empty() {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "请填写显示给成员的主人名称",
                    ));
                }
                if self
                    .owned_shares
                    .iter()
                    .any(|o| o.group_id == req.group_id && o.rotation_id.is_some())
                {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::GroupRotating,
                        "该分组正在换钥匙，换钥匙完成后才能发起新邀请",
                    ));
                }
                let inv = pw_core::model::new_id(rng);
                let expires_at = now + ChronoDuration::hours(24);
                let invite = UnclaimedInvite {
                    inv,
                    role: req.role,
                    expires_at,
                    state: InviteState::Open,
                };
                if let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                {
                    owned.invites.push(invite);
                } else {
                    self.owned_shares.push(MockOwnedShare {
                        group_id: req.group_id,
                        rotation_id: None,
                        blocked_item_id: None,
                        invites: vec![invite],
                        awaiting_invites: vec![],
                        confirm_recipients: None,
                        members: vec![],
                        pending: vec![],
                    });
                }
                let mut key_bytes = [0u8; 16];
                rng.fill_bytes(&mut key_bytes);
                let secret_hex = pw_core::encoding::encode_b64(&key_bytes);
                let base = self
                    .server_url
                    .as_deref()
                    .unwrap_or("https://vault.demo.example")
                    .trim_end_matches('/');
                let role_str = match req.role {
                    ShareRole::Read => "read",
                    ShareRole::Edit => "edit",
                };
                let url = format!("{base}/s#i={inv}&k={secret_hex}&c=demo&role={role_str}");
                Response::ShareInvited(ShareInvited {
                    url: SecretString::new(url),
                    expires_at,
                })
            }
            Request::ShareInviteCancel(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                let before = owned.invites.len();
                owned.invites.retain(|i| i.inv != req.inv);
                if owned.invites.len() == before {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::Conflict,
                        "该邀请已被领取或不存在",
                    ));
                }
                Response::Ok
            }
            Request::ShareApprove(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                if owned.rotation_id.is_some() {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::GroupRotating,
                        "换钥匙冻结中，换钥匙完成后才能批准",
                    ));
                }
                let Some(pos) = owned
                    .pending
                    .iter()
                    .position(|p| p.member_id == req.member_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到待批准申请",
                    ));
                };
                let p = &mut owned.pending[pos];
                if p.status == PendingStatus::WaitingReveal {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::Conflict,
                        "尚未公布随机数，请稍后再试",
                    ));
                }
                if p.status == PendingStatus::RejectOnly {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        "连续输错 5 次，只能拒绝并重新邀请",
                    ));
                }
                if req.code.expose() != p.expected_code {
                    p.failed_attempts += 1;
                    if p.failed_attempts >= 5 {
                        p.status = PendingStatus::RejectOnly;
                    }
                    return Response::Error(LocalError::new(
                        LocalErrorCode::InvalidRequest,
                        format!("核对码不匹配（已输错 {}/5 次）", p.failed_attempts),
                    ));
                }
                let approved = owned.pending.remove(pos);
                owned.members.push(ShareMember {
                    member_id: approved.member_id,
                    member_name: approved.member_name,
                    role: approved.role,
                    status: MemberStatus::Active,
                    joined_at: now,
                    last_sync_at: None,
                    share_version: 1,
                });
                Response::Ok
            }
            Request::ShareReject(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                let before = owned.pending.len();
                owned.pending.retain(|p| p.member_id != req.member_id);
                if owned.pending.len() == before {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到待批准申请",
                    ));
                }
                Response::Ok
            }
            Request::ShareSetRole(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                if owned.rotation_id.is_some() {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::GroupRotating,
                        "换钥匙期间无法修改权限",
                    ));
                }
                let Some(m) = owned
                    .members
                    .iter_mut()
                    .find(|m| m.member_id == req.member_id && m.status == MemberStatus::Active)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到有效成员",
                    ));
                };
                m.role = req.role;
                m.share_version += 1;
                Response::Ok
            }
            Request::ShareRemove(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                let Some(m) = owned
                    .members
                    .iter_mut()
                    .find(|m| m.member_id == req.member_id && m.status == MemberStatus::Active)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到有效成员",
                    ));
                };
                m.status = MemberStatus::Removed;
                m.share_version += 1;
                owned.rotation_id = Some(pw_core::model::new_id(rng));
                owned.blocked_item_id = None;
                owned.confirm_recipients = None;
                Response::Ok
            }
            Request::ShareRotation(req) => {
                if self.mode != Mode::Sync {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::WrongMode,
                        "本地模式不支持共享管理",
                    ));
                }
                let Some(owned) = self
                    .owned_shares
                    .iter_mut()
                    .find(|o| o.group_id == req.group_id)
                else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到共享分组",
                    ));
                };
                if owned.rotation_id != Some(req.rotation_id) {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::Conflict,
                        "换钥匙任务已变化，请刷新后再试",
                    ));
                }
                if req.action == RotationAction::Retry {
                    owned.rotation_id = None;
                    owned.blocked_item_id = None;
                    owned.confirm_recipients = None;
                }
                Response::Ok
            }
            Request::EmergencyKit => Response::EmergencyKit(EmergencyKitInfo {
                account_id: self.account_id,
                secret_key: self.secret_key_display.clone(),
                mode: self.mode,
                server_url: self.server_url.clone(),
            }),
            Request::AddAttachment(add) => {
                let Some(pos) = self.items.iter().position(|x| x.id == add.item_id) else {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::NotFound,
                        "找不到条目",
                    ));
                };
                let gid = self.items[pos].latest().group_id;
                if let Some(err) = self.check_group_write_access(gid) {
                    return err;
                }
                let stored = &mut self.items[pos];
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
    fn checkup_skips_high_items_unless_asked() {
        let clock = ManualClock::new("2026-12-14T09:00:00Z".parse().unwrap());
        let mut rng = DeterministicRng::from_seed_u64(7);
        let mut core = MockAgentCore::new_seeded(true, false, &clock);
        let mut run = |include_high| {
            let req =
                Request::PasswordCheckup(pw_proto::local::PasswordCheckupRequest { include_high });
            match core.handle(req, &clock, &mut rng) {
                Response::PasswordCheckup(c) => (c, core.logs[0].outcome),
                other => panic!("{other:?}"),
            }
        };
        let (some, first) = run(false);
        let (all, second) = run(true);
        assert!(some.high_skipped > 0);
        assert_eq!(all.checked, some.checked + some.high_skipped);
        assert_eq!(all.high_skipped, 0);
        assert_eq!(
            (first, second),
            (LogOutcome::Allowed, LogOutcome::Confirmed)
        );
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

    #[test]
    fn mock_group_sharing_full_lifecycle() {
        use pw_proto::local::{
            ServerConnectRequest, ShareApproveRequest, ShareInviteCancelRequest,
            ShareInviteRequest, ShareJoinStatusRequest, ShareLeaveRequest, ShareMemberRequest,
            ShareRotationRequest, ShareSetRoleRequest,
        };
        let clock = ManualClock::new("2026-12-15T10:00:00Z".parse().unwrap());
        let mut rng = DeterministicRng::from_seed_u64(888);
        let mut core = MockAgentCore::new_seeded(true, false, &clock);

        // 本地模式：共享进来的只读分组可见且禁止编辑
        let g_ro = Uuid::from_u128(0x11111111_1111_4111_8111_000000000005);
        let srv_id = Uuid::from_u128(0x22222222_2222_4222_8222_000000000007);
        let Response::Groups(grps) = core.handle(Request::ListGroups, &clock, &mut rng) else {
            panic!()
        };
        assert!(grps.groups.iter().any(|g| g.id == g_ro
            && g.shared_from
                .as_ref()
                .is_some_and(|s| s.role == ShareRole::Read)));
        assert!(matches!(
            core.handle(
                Request::UpdateItem(UpdateItemRequest {
                    item_id: srv_id,
                    base_version: None,
                    patch: ItemPatch {
                        title: Some("改名".into()),
                        ..Default::default()
                    },
                    move_to_group: None,
                }),
                &clock,
                &mut rng
            ),
            Response::Denied(Denied {
                reason: DeniedReason::ShareReadOnly,
                ..
            })
        ));

        // 切同步模式管理主人侧共享
        core.handle(
            Request::ServerConnect(ServerConnectRequest {
                server_url: "https://vault.demo.example".into(),
                setup_code: "demo-code".into(),
                device_name: None,
            }),
            &clock,
            &mut rng,
        );
        let g_ycc = Uuid::from_u128(0x11111111_1111_4111_8111_000000000003);
        let Response::ShareList(list) = core.handle(Request::ShareList, &clock, &mut rng) else {
            panic!()
        };
        let ycc = list.groups.iter().find(|g| g.group_id == g_ycc).unwrap();
        assert_eq!(ycc.members.len(), 2);
        assert_eq!(ycc.pending.len(), 1);
        let pending_id = ycc.pending[0].member_id;

        // 邀请 + 撤回
        let Response::ShareInvited(inv) = core.handle(
            Request::ShareInvite(ShareInviteRequest {
                group_id: g_ycc,
                role: ShareRole::Edit,
                owner_name: "林周".into(),
                current_password: None,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!()
        };
        assert!(inv.url.expose().contains("/s#i="));
        let Response::ShareList(list2) = core.handle(Request::ShareList, &clock, &mut rng) else {
            panic!()
        };
        let new_inv = list2.groups[0].invites.last().unwrap().inv;
        assert_eq!(
            core.handle(
                Request::ShareInviteCancel(ShareInviteCancelRequest {
                    group_id: g_ycc,
                    inv: new_inv,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );

        // 错 5 次进 RejectOnly，然后拒绝
        for _ in 0..5 {
            assert!(matches!(
                core.handle(
                    Request::ShareApprove(ShareApproveRequest {
                        group_id: g_ycc,
                        member_id: pending_id,
                        code: SecretString::new("000000"),
                    }),
                    &clock,
                    &mut rng
                ),
                Response::Error(LocalError {
                    code: LocalErrorCode::InvalidRequest,
                    ..
                })
            ));
        }
        let Response::ShareList(list3) = core.handle(Request::ShareList, &clock, &mut rng) else {
            panic!()
        };
        assert_eq!(list3.groups[0].pending[0].status, PendingStatus::RejectOnly);
        assert_eq!(
            core.handle(
                Request::ShareReject(ShareMemberRequest {
                    group_id: g_ycc,
                    member_id: pending_id,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );

        // 改权限 + 移除 -> 换钥匙 -> retry
        let m_id = ycc.members[1].member_id;
        assert_eq!(
            core.handle(
                Request::ShareSetRole(ShareSetRoleRequest {
                    group_id: g_ycc,
                    member_id: m_id,
                    role: ShareRole::Edit,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );
        assert_eq!(
            core.handle(
                Request::ShareRemove(ShareMemberRequest {
                    group_id: g_ycc,
                    member_id: m_id,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );
        let Response::ShareList(list4) = core.handle(Request::ShareList, &clock, &mut rng) else {
            panic!()
        };
        let rot_id = list4.groups[0].rotation_id.unwrap();
        assert_eq!(
            core.handle(
                Request::ShareRotation(ShareRotationRequest {
                    group_id: g_ycc,
                    rotation_id: rot_id,
                    action: RotationAction::Retry,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );

        // 加入共享流程 + 退出
        let Response::ShareJoinState(pv) = core.handle(
            Request::ShareJoin(ShareJoinRequest::Preview {
                url: SecretString::new("https://vault.demo.example/s#i=1&k=2&c=3"),
                member_name: "赵宇".into(),
            }),
            &clock,
            &mut rng,
        ) else {
            panic!()
        };
        assert!(matches!(pv.status, ShareJoinStatus::Preview {}));
        let Response::ShareJoinState(acc) = core.handle(
            Request::ShareJoin(ShareJoinRequest::Accept {
                join_id: pv.join_id,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!()
        };
        assert!(matches!(acc.status, ShareJoinStatus::WaitingOwner {}));
        let Response::ShareJoinState(p1) = core.handle(
            Request::ShareJoinStatus(ShareJoinStatusRequest {
                join_id: pv.join_id,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!()
        };
        assert!(matches!(p1.status, ShareJoinStatus::Pending { .. }));
        let Response::ShareJoinState(p2) = core.handle(
            Request::ShareJoinStatus(ShareJoinStatusRequest {
                join_id: pv.join_id,
            }),
            &clock,
            &mut rng,
        ) else {
            panic!()
        };
        let ShareJoinStatus::Approved { link_id } = p2.status else {
            panic!()
        };
        assert_eq!(
            core.handle(
                Request::ShareLeave(ShareLeaveRequest {
                    link_id,
                    force_local: false,
                }),
                &clock,
                &mut rng
            ),
            Response::Ok
        );
    }
}
