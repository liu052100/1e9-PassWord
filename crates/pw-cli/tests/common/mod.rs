//! 测试用的假 agent：在临时命名管道 / Unix socket 上按 pw-proto 应答，数据全是编造的。
#![allow(dead_code)]

use pw_core::chrono::{DateTime, TimeZone, Utc};
use pw_core::model::{Field, FieldKind, Item, SecretString, Sensitivity};
use pw_core::reference::{GroupEntry, ItemEntry, Reference};
use pw_core::uuid::Uuid;
use pw_proto::codec::{read_frame_async, write_frame_async};
use pw_proto::local::*;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// 主密码（假的）。
pub const MASTER: &str = "fake-master-pw";
/// 各条目里的假密钥值。
pub const GH_USER: &str = "fake-gh-user";
pub const GH_PASS: &str = "fake-gh-pass-123";
pub const GH_TOTP: &str = "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP";
pub const OPENAI_KEY: &str = "sk-fake-abcdef-0001";
pub const DB_PASS: &str = "db-fake-secret-999";
pub const OLD_PASS: &str = "old-fake-pass-777";
pub const SECRET_KEY: &str = "A1-ABCDEF-AAAAAA-BBBBB-CCCCC-DDDDD-EEEEE";
pub const GEN_PW: &str = "Gen3rated-Fake-Pw!";
pub const TOTP_CODE: &str = "246810";
/// 测试里出现的全部假密钥值（用来断言输出里没有它们）。
pub const ALL_SECRETS: &[&str] = &[GH_USER, GH_PASS, GH_TOTP, OPENAI_KEY, DB_PASS, OLD_PASS];

pub fn gid(n: u128) -> Uuid {
    Uuid::from_u128(0x1000 + n)
}
pub fn iid(n: u128) -> Uuid {
    Uuid::from_u128(0x2000 + n)
}

pub fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 8, 0, 0).unwrap()
}

#[derive(Clone)]
pub struct Entry {
    pub id: Uuid,
    pub group_id: Uuid,
    pub version: u64,
    pub item: Item,
}

pub struct State {
    pub groups: Vec<(Uuid, String, Sensitivity)>,
    pub items: Vec<Entry>,
    pub locked: bool,
    pub initialized: bool,
    /// 本机接入开关（测试 `pw mcp` 被关掉时退出）
    pub channels: ChannelSettings,
    pub http_clients: Vec<String>,
    pub hold_lists: Option<Arc<tokio::sync::Semaphore>>,
    pub disable_notice: Arc<tokio::sync::Notify>,
    /// 收到的请求（渠道，请求）
    pub log: Vec<(Channel, Request)>,
    pub join_polls: u32,
    pub revoke_on_read: bool,
}

fn field(id: &str, label: &str, kind: FieldKind, value: &str) -> Field {
    let mut rng = pw_core::rng::DeterministicRng::from_seed_u64(1);
    let mut f = Field::new(label, kind, value, &mut rng);
    f.id = id.to_string();
    f
}

fn item(template: &str, title: &str, sens: Sensitivity, fields: Vec<Field>) -> Item {
    let mut it = Item::new(template, title, sens, t0(), Uuid::nil());
    it.fields = fields;
    it
}

impl State {
    pub fn sample() -> Self {
        let mut gh = item(
            "login",
            "GitHub",
            Sensitivity::Normal,
            vec![
                field("f_user", "用户名", FieldKind::Text, GH_USER),
                field("f_pass", "密码", FieldKind::Password, GH_PASS),
                field("f_totp", "一次性验证码", FieldKind::Totp, GH_TOTP),
            ],
        );
        gh.urls = vec!["https://github.example.invalid".into()];
        gh.tags = vec!["开发".into()];
        gh.notes = "假备注".into();
        let mut openai = item(
            "api_key",
            "OpenAI",
            Sensitivity::Normal,
            vec![field("f_key", "密钥", FieldKind::Password, OPENAI_KEY)],
        );
        openai.ai_readable = true;
        let db = item(
            "database",
            "测试库",
            Sensitivity::High,
            vec![
                field("f_host", "主机", FieldKind::Text, "db.example.invalid"),
                field("f_dbpw", "密码", FieldKind::Password, DB_PASS),
            ],
        );
        let mut old = item(
            "login",
            "旧条目",
            Sensitivity::Normal,
            vec![field("f_old", "密码", FieldKind::Password, OLD_PASS)],
        );
        old.trashed = true;
        Self {
            groups: vec![
                (gid(1), "个人".into(), Sensitivity::Normal),
                (gid(2), "公司".into(), Sensitivity::High),
            ],
            items: vec![
                Entry {
                    id: iid(1),
                    group_id: gid(1),
                    version: 3,
                    item: gh,
                },
                Entry {
                    id: iid(2),
                    group_id: gid(1),
                    version: 1,
                    item: openai,
                },
                Entry {
                    id: iid(3),
                    group_id: gid(2),
                    version: 2,
                    item: db,
                },
                Entry {
                    id: iid(4),
                    group_id: gid(1),
                    version: 5,
                    item: old,
                },
            ],
            locked: false,
            initialized: true,
            channels: ChannelSettings::default(),
            http_clients: vec![],
            hold_lists: None,
            disable_notice: Arc::default(),
            log: Vec::new(),
            join_polls: 0,
            revoke_on_read: false,
        }
    }

    fn group_name(&self, id: Uuid) -> String {
        self.groups
            .iter()
            .find(|g| g.0 == id)
            .map(|g| g.1.clone())
            .unwrap_or_default()
    }

    fn summary(&self, e: &Entry) -> ItemSummary {
        ItemSummary {
            id: e.id,
            group_id: e.group_id,
            group_name: self.group_name(e.group_id),
            version: e.version,
            template: e.item.template.clone(),
            title: e.item.title.clone(),
            urls: e.item.urls.clone(),
            tags: e.item.tags.clone(),
            fields: e
                .item
                .fields
                .iter()
                .map(|f| FieldMeta {
                    id: f.id.clone(),
                    label: f.label.clone(),
                    kind: f.kind.clone(),
                })
                .collect(),
            sensitivity: e.item.sensitivity,
            ai_readable: e.item.ai_readable,
            has_totp: e.item.totp_field().is_some(),
            attachment_count: 0,
            updated_at: e.item.updated_at,
            trashed: e.item.trashed,
        }
    }

    fn entry(&self, id: Uuid) -> Option<&Entry> {
        self.items.iter().find(|e| e.id == id)
    }

    fn status(&self) -> StatusInfo {
        StatusInfo {
            shared_groups: Vec::new(),
            agent_version: "0.0.0-fake".into(),
            initialized: self.initialized,
            locked: self.locked,
            mode: self.initialized.then_some(Mode::Local),
            account_id: Some(Uuid::from_u128(9)),
            device_id: Some(Uuid::from_u128(8)),
            device_name: Some("假电脑".into()),
            server_url: None,
            last_sync_at: None,
            sync_error: None,
            pending_changes: 0,
            last_backup_at: Some(t0()),
            backup_error: None,
            ssh_agent: Some(SshAgentStatus {
                running: true,
                address: "fake-ssh-address".into(),
                allow_rsa_sha1: false,
                error: None,
            }),
            channels: self.channels,
            mcp_http: None,
        }
    }

    fn resolve(&self, r: &str) -> Result<(Uuid, String, SecretString), LocalError> {
        let parsed = Reference::parse(r).map_err(|e| LocalError::from(&e))?;
        let groups: Vec<GroupEntry> = self
            .groups
            .iter()
            .map(|g| GroupEntry {
                id: g.0,
                name: &g.1,
            })
            .collect();
        let items: Vec<ItemEntry> = self
            .items
            .iter()
            .map(|e| ItemEntry {
                id: e.id,
                group_id: e.group_id,
                item: &e.item,
            })
            .collect();
        let res = parsed
            .resolve(&groups, &items)
            .map_err(|e| LocalError::from(&e))?;
        Ok((res.item_id, res.field.id.clone(), res.field.value.clone()))
    }

    pub fn handle(&mut self, ch: Channel, req: Request) -> Response {
        self.log.push((ch, req.clone()));
        // 和 agent 一样：入口关掉后只剩查状态、锁定、唤起桌面
        if !self.channels.allows(ch)
            && !matches!(req, Request::Status | Request::Lock | Request::OpenDesktop)
        {
            return Response::Denied(Denied {
                reason: DeniedReason::ChannelDisabled,
                message: "已在桌面程序里关闭".into(),
            });
        }
        if self.revoke_on_read && matches!(req, Request::Reveal(_) | Request::Totp(_)) {
            self.items[1].version += 1;
            self.items[1].item.ai_readable = false;
        }
        if self.locked && !req.works_while_locked() {
            return Response::Error(LocalError::new(LocalErrorCode::Locked, "已锁定"));
        }
        let saved = |e: &Entry| {
            Response::ItemSaved(ItemSaved {
                item_id: e.id,
                group_id: e.group_id,
                version: e.version + 1,
            })
        };
        match req {
            Request::Hello(_) => {
                Response::Error(LocalError::new(LocalErrorCode::Protocol, "重复 hello"))
            }
            Request::Status => Response::Status(self.status()),
            Request::McpHttpConfig(_) | Request::PasswordCheckup(_) => panic!("仅限桌面程序"),
            Request::ChannelConfig(c) => {
                if let Some(v) = c.cli {
                    self.channels.cli = v;
                }
                if let Some(v) = c.mcp {
                    self.channels.mcp = v;
                }
                Response::ChannelSettings(self.channels)
            }
            Request::OpenDesktop => Response::Ok,
            Request::Unlock(u) => {
                if u.password.expose() == MASTER {
                    self.locked = false;
                    Response::Ok
                } else {
                    Response::Error(LocalError::new(
                        LocalErrorCode::UnlockFailed,
                        "主密码或额外密钥不对",
                    ))
                }
            }
            Request::Lock => {
                self.locked = true;
                Response::Ok
            }
            Request::List(l) => {
                let items = self
                    .items
                    .iter()
                    .filter(|e| e.item.trashed == l.trashed)
                    .filter(|e| l.group_id.is_none_or(|g| g == e.group_id))
                    .filter(|e| l.template.as_ref().is_none_or(|t| *t == e.item.template))
                    .filter(|e| l.tag.as_ref().is_none_or(|t| e.item.tags.contains(t)))
                    .map(|e| self.summary(e))
                    .collect();
                Response::Items(ItemList { items })
            }
            Request::Search(s) => {
                let items = self
                    .items
                    .iter()
                    .filter(|e| {
                        !e.item.trashed
                            && e.item
                                .title
                                .to_lowercase()
                                .contains(&s.query.to_lowercase())
                    })
                    .map(|e| self.summary(e))
                    .collect();
                Response::Items(ItemList { items })
            }
            Request::GetItem(g) => match self.entry(g.item_id) {
                Some(e) => Response::Item(ItemDetail {
                    summary: self.summary(e),
                    notes: e.item.notes.clone(),
                    attachments: vec![AttachmentMeta {
                        blob_id: Uuid::from_u128(77),
                        name: "合同.pdf".into(),
                        size: 9,
                    }],
                    created_at: e.item.created_at,
                    updated_by_device: Uuid::nil(),
                }),
                None => Response::Error(LocalError::new(LocalErrorCode::NotFound, "找不到")),
            },
            Request::Reveal(r) => {
                let Some(e) = self.entry(r.item_id) else {
                    return Response::Error(LocalError::new(LocalErrorCode::NotFound, "找不到"));
                };
                if ch == Channel::Mcp && !e.item.ai_readable {
                    return Response::Denied(Denied {
                        reason: DeniedReason::NotAiReadable,
                        message: String::new(),
                    });
                }
                let fields = e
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
                Response::Revealed(RevealedValues {
                    item_id: e.id,
                    version: e.version,
                    fields,
                })
            }
            Request::ResolveRefs(r) => {
                let mut values = Vec::new();
                for reference in r.refs {
                    match self.resolve(&reference) {
                        Ok((item_id, field_id, value)) => values.push(ResolvedRef {
                            reference,
                            item_id,
                            field_id,
                            value,
                        }),
                        Err(e) => return Response::Error(e),
                    }
                }
                Response::Resolved(ResolvedRefs { values })
            }
            Request::CreateItem(c) => Response::ItemSaved(ItemSaved {
                item_id: iid(99),
                group_id: c.group_id,
                version: 1,
            }),
            Request::UpdateItem(u) => {
                if ch == Channel::Mcp && u.patch.touches_protected() {
                    return Response::Denied(Denied {
                        reason: DeniedReason::ChannelNotAllowed,
                        message: String::new(),
                    });
                }
                match self.entry(u.item_id) {
                    Some(e) => saved(e),
                    None => Response::Error(LocalError::new(LocalErrorCode::NotFound, "找不到")),
                }
            }
            Request::TrashItem(i) => {
                if ch == Channel::Mcp {
                    return Response::Denied(Denied {
                        reason: DeniedReason::ChannelNotAllowed,
                        message: String::new(),
                    });
                }
                match self.entry(i.item_id) {
                    Some(e) => saved(e),
                    None => Response::Error(LocalError::new(LocalErrorCode::NotFound, "找不到")),
                }
            }
            Request::RestoreItem(r) => match self.entry(r.item_id) {
                Some(e) => saved(e),
                None => Response::Error(LocalError::new(LocalErrorCode::NotFound, "找不到")),
            },
            Request::History(i) => Response::History(HistoryList {
                item_id: i.item_id,
                versions: vec![
                    HistoryEntry {
                        version: 2,
                        title: "GitHub".into(),
                        updated_at: t0(),
                        updated_by_device: Uuid::nil(),
                        device_name: Some("假电脑".into()),
                        trashed: false,
                    },
                    HistoryEntry {
                        version: 1,
                        title: "GitHub 旧名".into(),
                        updated_at: t0(),
                        updated_by_device: Uuid::nil(),
                        device_name: None,
                        trashed: false,
                    },
                ],
            }),
            Request::PurgeItem(_) => Response::Ok,
            Request::ListGroups => Response::Groups(GroupList {
                groups: self
                    .groups
                    .iter()
                    .map(|g| GroupSummary {
                        is_default: g.0 == self.groups[0].0,
                        shared_from: None,
                        id: g.0,
                        name: g.1.clone(),
                        icon: String::new(),
                        default_sensitivity: g.2,
                        item_count: self
                            .items
                            .iter()
                            .filter(|e| e.group_id == g.0 && !e.item.trashed)
                            .count() as u32,
                        version: 1,
                    })
                    .collect(),
            }),
            Request::CreateGroup(_) => Response::GroupSaved(GroupSaved {
                group_id: gid(50),
                version: 1,
            }),
            Request::UpdateGroup(u) => Response::GroupSaved(GroupSaved {
                group_id: u.group_id,
                version: 2,
            }),
            Request::Templates => Response::Templates(TemplateList {
                templates: pw_core::template::builtin_templates(),
                user_file: Some(
                    std::env::temp_dir()
                        .join("pw-fake-templates.toml")
                        .to_string_lossy()
                        .into_owned(),
                ),
            }),
            Request::Totp(t) => {
                let item_id = match &t.target {
                    FieldTarget::Reference { reference } => match self.resolve(reference) {
                        Ok((i, _, _)) => i,
                        Err(e) => return Response::Error(e),
                    },
                    FieldTarget::Id { item_id, .. } => *item_id,
                };
                if ch == Channel::Mcp && !self.entry(item_id).is_some_and(|e| e.item.ai_readable) {
                    return Response::Denied(Denied {
                        reason: DeniedReason::NotAiReadable,
                        message: String::new(),
                    });
                }
                Response::Totp(TotpValue {
                    code: TOTP_CODE.into(),
                    remaining_secs: 17,
                    period: 30,
                })
            }
            Request::GeneratePassword(_) => Response::Password(GeneratedPassword {
                value: GEN_PW.into(),
            }),
            Request::Devices => Response::Devices(DeviceList {
                devices: vec![],
                pending: vec![],
            }),
            Request::ApproveDevice(_) | Request::RevokeDevice(_) => Response::Ok,
            Request::Log(_) => Response::Log(LogEntries {
                entries: vec![LogEntry {
                    time: t0(),
                    channel: Channel::Cli,
                    pid: Some(42),
                    exe_path: Some("pw".into()),
                    action: LogAction::Read,
                    item_id: Some(iid(1)),
                    item_title: Some("GitHub".into()),
                    field_ids: vec!["f_pass".into()],
                    outcome: LogOutcome::Allowed,
                    detail: Some("display".into()),
                }],
            }),
            Request::Import1pux(_) => Response::ImportReport(ImportReport {
                vaults: vec![ImportedVault {
                    name: "个人".into(),
                    group_id: gid(1),
                    items: 12,
                }],
                attachments: 2,
                converted_to_note: 3,
                warnings: vec![
                    "「个人」里的「假信用卡」（信用卡）没有对应模板，已转成安全笔记".into(),
                ],
            }),
            Request::Export(e) => Response::Exported(ExportResult {
                path: e.path,
                records: 10,
                blobs: 1,
                bytes: 1234,
            }),
            Request::ChangePassword(c) => {
                if c.current_password.expose() == MASTER {
                    Response::Ok
                } else {
                    Response::Error(LocalError::new(
                        LocalErrorCode::UnlockFailed,
                        "当前主密码不对",
                    ))
                }
            }
            Request::FillCandidates(_) => {
                Response::FillCandidates(FillCandidateList { candidates: vec![] })
            }
            Request::CheckLogin(_) => Response::LoginCheck(LoginCheck {
                status: LoginCheckStatus::New,
                item_id: None,
                title: None,
            }),
            Request::SaveLogin(_) => Response::ItemSaved(ItemSaved {
                item_id: iid(98),
                group_id: gid(1),
                version: 1,
            }),
            Request::ServerConnect(s) => {
                let mut st = self.status();
                st.mode = Some(Mode::Sync);
                st.server_url = Some(s.server_url);
                Response::Status(st)
            }
            Request::ServerDisconnect => Response::Status(self.status()),
            Request::BackupNow => Response::BackupDone(BackupInfo {
                path: "/backups/a.1e9pw".into(),
                created_at: t0(),
                bytes: 100,
            }),
            Request::BackupList => Response::Backups(BackupListing {
                settings: BackupSettings {
                    enabled: true,
                    dir: "/backups".into(),
                    keep: 30,
                    last_backup_at: Some(t0()),
                },
                backups: vec![BackupInfo {
                    path: "/backups/a.1e9pw".into(),
                    created_at: t0(),
                    bytes: 100,
                }],
            }),
            Request::BackupConfig(c) => Response::BackupSettings(BackupSettings {
                enabled: c.enabled.unwrap_or(true),
                dir: c.dir.unwrap_or_else(|| "/backups".into()),
                keep: c.keep.unwrap_or(30),
                last_backup_at: None,
            }),
            Request::BackupRestore(_) => Response::Restored(RestoreReport {
                account_id: Uuid::from_u128(9),
                records: 7,
                blobs: 1,
            }),
            Request::Init(i) => {
                if self.initialized {
                    return Response::Error(LocalError::new(
                        LocalErrorCode::AlreadyInitialized,
                        "已经初始化过",
                    ));
                }
                self.initialized = true;
                Response::Initialized(InitResult {
                    account_id: Uuid::from_u128(9),
                    device_id: Uuid::from_u128(8),
                    mode: if i.server.is_some() {
                        Mode::Sync
                    } else {
                        Mode::Local
                    },
                    secret_key: SECRET_KEY.into(),
                })
            }
            Request::Join(_) => Response::JoinState(JoinState {
                status: JoinProgress::Pending,
                pairing_code: Some("123456".into()),
                expires_at: Some(t0()),
            }),
            Request::JoinStatus => {
                self.join_polls += 1;
                Response::JoinState(JoinState {
                    status: JoinProgress::Approved,
                    pairing_code: None,
                    expires_at: None,
                })
            }
            Request::Sync => Response::Synced(SyncResult {
                pulled: 3,
                pushed: 1,
                at: t0(),
            }),
            Request::ShareList => Response::ShareList(ShareList {
                groups: vec![],
                sharing_enabled: false,
            }),
            Request::ShareJoins => Response::ShareJoins {
                joins: vec![ShareJoinState {
                    join_id: gid(8),
                    owner_name: "甲".into(),
                    group_name: "示例".into(),
                    role: pw_core::share::Role::Read,
                    expires_at: t0(),
                    status: ShareJoinStatus::Pending {
                        code: "012300".into(),
                    },
                }],
            },
            Request::ShareInvite(_) => Response::ShareInvited(ShareInvited {
                url: "test-only".into(),
                expires_at: t0(),
            }),
            Request::ShareJoin(_) | Request::ShareJoinStatus(_) => {
                Response::ShareJoinState(ShareJoinState {
                    join_id: gid(8),
                    owner_name: "甲".into(),
                    group_name: "示例".into(),
                    role: pw_core::share::Role::Read,
                    expires_at: t0(),
                    status: ShareJoinStatus::WaitingOwner {},
                })
            }
            Request::ShareInviteCancel(_)
            | Request::ShareApprove(_)
            | Request::ShareReject(_)
            | Request::ShareSetRole(_)
            | Request::ShareRemove(_)
            | Request::ShareRotation(_)
            | Request::ShareLeave(_) => Response::Ok,
            Request::EmergencyKit => Response::EmergencyKit(EmergencyKitInfo {
                account_id: Uuid::from_u128(9),
                secret_key: SECRET_KEY.into(),
                mode: Mode::Local,
                server_url: None,
            }),
            Request::AddAttachment(a) => Response::ItemSaved(ItemSaved {
                item_id: a.item_id,
                group_id: gid(1),
                version: 9,
            }),
            Request::SaveAttachment(_) => Response::Ok,
        }
    }
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// 假 agent：后台线程上的 tokio 运行时。
pub struct FakeAgent {
    pub addr: String,
    pub state: Arc<Mutex<State>>,
    _dir: tempfile::TempDir,
    rt: Option<tokio::runtime::Runtime>,
}

impl Drop for FakeAgent {
    fn drop(&mut self) {
        // 可能在异步测试里被丢弃：不能阻塞等待
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl FakeAgent {
    pub fn start() -> Self {
        Self::with_state(State::sample())
    }

    pub fn with_state(state: State) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        #[cfg(windows)]
        let addr = format!(r"\\.\pipe\1e9pw-test-{}-{n}", std::process::id());
        #[cfg(unix)]
        let addr = {
            let _ = n;
            dir.path().join("agent.sock").to_string_lossy().into_owned()
        };
        let state = Arc::new(Mutex::new(state));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let st = state.clone();
        let a = addr.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        rt.spawn(async move { serve(a, st, ready_tx).await });
        ready_rx.recv().unwrap();
        Self {
            addr,
            state,
            _dir: dir,
            rt: Some(rt),
        }
    }

    /// 收到的请求（不含 hello）。
    pub fn requests(&self) -> Vec<(Channel, Request)> {
        self.state.lock().unwrap().log.clone()
    }

    /// 收到的 hello 渠道。
    pub fn hellos(&self) -> Vec<Channel> {
        HELLOS
            .lock()
            .unwrap()
            .get(&self.addr)
            .cloned()
            .unwrap_or_default()
    }

    pub fn find<F: Fn(&Request) -> bool>(&self, f: F) -> Vec<Request> {
        self.requests()
            .into_iter()
            .map(|(_, r)| r)
            .filter(|r| f(r))
            .collect()
    }

    /// 运行 `pw`（stdout 是管道，不是终端）。
    pub fn pw(&self, args: &[&str]) -> Output {
        self.pw_with(args, None, None)
    }

    pub fn pw_with(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Output {
        let mut cmd = self.command(args);
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = stdin {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        child.wait_with_output().unwrap()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pw"));
        cmd.args(args)
            .env("PW_PIPE_NAME", &self.addr)
            .env("PW_AGENT_SOCK", &self.addr)
            .env("PW_AGENT_AUTOSTART", "0");
        cmd
    }
}

static HELLOS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Vec<Channel>>>> =
    std::sync::LazyLock::new(Default::default);

async fn handle_conn<S>(stream: S, addr: String, state: Arc<Mutex<State>>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, wr) = tokio::io::split(stream);
    let wr = Arc::new(tokio::sync::Mutex::new(wr));
    let first: Option<ClientMessage> = read_frame_async(&mut rd).await.ok().flatten();
    let Some(first) = first else { return };
    let Request::Hello(h) = first.request else {
        return;
    };
    HELLOS
        .lock()
        .unwrap()
        .entry(addr)
        .or_default()
        .push(h.channel);
    let reply = AgentMessage {
        id: first.id,
        response: Response::Hello(HelloReply {
            agent_version: "0.0.0-fake".into(),
            protocol_version: PROTOCOL_VERSION,
            initialized: true,
            locked: false,
        }),
    };
    if write_frame_async(&mut *wr.lock().await, &reply)
        .await
        .is_err()
    {
        return;
    }
    let ch = h.channel;
    let notice = state.lock().unwrap().disable_notice.clone();
    loop {
        let msg = tokio::select! {
            _ = notice.notified() => {
                let notice = AgentMessage {
                    id: 0,
                    response: Response::Denied(Denied {
                        reason: DeniedReason::ChannelDisabled,
                        message: "测试关闭".into(),
                    }),
                };
                let _ = write_frame_async(&mut *wr.lock().await, &notice).await;
                break;
            }
            frame = read_frame_async::<_, ClientMessage>(&mut rd) => match frame {
                Ok(Some(m)) => m,
                _ => break,
            }
        };
        let hold = if matches!(msg.request, Request::List(_)) {
            state.lock().unwrap().hold_lists.clone()
        } else {
            None
        };
        if let Some(client) = msg.mcp_http_client {
            state.lock().unwrap().http_clients.push(client);
        }
        let resp = state.lock().unwrap().handle(ch, msg.request);
        let out = AgentMessage {
            id: msg.id,
            response: resp,
        };
        if let Some(hold) = hold {
            let writer = wr.clone();
            tokio::spawn(async move {
                let _permit = hold.acquire().await.unwrap();
                let _ = write_frame_async(&mut *writer.lock().await, &out).await;
            });
            continue;
        }
        if write_frame_async(&mut *wr.lock().await, &out)
            .await
            .is_err()
        {
            break;
        }
    }
}

#[cfg(windows)]
async fn serve(addr: String, state: Arc<Mutex<State>>, ready: std::sync::mpsc::Sender<()>) {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&addr)
        .unwrap();
    ready.send(()).unwrap();
    loop {
        if server.connect().await.is_err() {
            continue;
        }
        let connected = server;
        server = ServerOptions::new().create(&addr).unwrap();
        tokio::spawn(handle_conn(connected, addr.clone(), state.clone()));
    }
}

#[cfg(unix)]
async fn serve(addr: String, state: Arc<Mutex<State>>, ready: std::sync::mpsc::Sender<()>) {
    let listener = tokio::net::UnixListener::bind(&addr).unwrap();
    ready.send(()).unwrap();
    loop {
        let Ok((s, _)) = listener.accept().await else {
            continue;
        };
        tokio::spawn(handle_conn(s, addr.clone(), state.clone()));
    }
}

/// 断言文本里没有任何假密钥值。
pub fn assert_no_secrets(text: &str) {
    for s in ALL_SECRETS {
        assert!(!text.contains(s), "输出里出现了模拟密钥值");
    }
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

pub fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// 给 `pw run` / MCP `run` 用的子进程：本测试程序自己，以 `--exact child_helper --ignored` 运行，
/// 按环境变量 `PW_TEST_CHILD` 决定输出什么。返回 argv。
pub fn child_argv(test_name: &str) -> Vec<String> {
    vec![
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        "--exact".into(),
        test_name.into(),
        "--ignored".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ]
}

/// 子进程逻辑：分几次、带停顿地输出注入的环境变量，夹杂二进制字节，然后用指定退出码退出。
pub fn child_main() {
    use std::io::Write;
    let Ok(mode) = std::env::var("PW_TEST_CHILD") else {
        return;
    };
    let out = std::io::stdout();
    let mut out = out.lock();
    match mode.as_str() {
        "print" => {
            let db = std::env::var("DATABASE_URL").unwrap_or_default();
            let key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
            let plain = std::env::var("PLAIN").unwrap_or_default();
            // 把密钥拆成两半，分两次写，中间停一下，确保跨缓冲区
            let (a, b) = db.split_at(db.len() / 2);
            write!(out, "BEGIN db={a}").unwrap();
            out.flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(150));
            writeln!(out, "{b} key={key} plain={plain}").unwrap();
            out.write_all(&[0u8, 0xff, 0xfe, b'\n']).unwrap();
            out.flush().unwrap();
            eprintln!("ERR key={key}");
            std::process::exit(7);
        }
        "large" => {
            let bytes = vec![0xff; 70_000];
            let _ = out.write_all(&bytes);
            let _ = std::io::stderr().write_all(&bytes);
        }
        "descendant" => {
            let argv = child_argv("child_helper");
            let mut child = Command::new(&argv[0])
                .args(&argv[1..])
                .env("PW_TEST_CHILD", "short_sleep")
                .spawn()
                .unwrap();
            let _ = child.try_wait().unwrap();
            std::process::exit(0);
        }
        "spawn_marker" => {
            let argv = child_argv("child_helper");
            let mut child = Command::new(&argv[0])
                .args(&argv[1..])
                .env("PW_TEST_CHILD", "late_marker")
                .spawn()
                .unwrap();
            child.wait().unwrap();
        }
        "late_marker" => {
            let dir = std::path::PathBuf::from(std::env::var_os("PW_TEST_MARKER").unwrap());
            std::fs::write(dir.join("started"), "").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            std::fs::write(dir.join("finished"), "").unwrap();
        }
        "touch" => {
            let marker = std::env::var("PW_TEST_MARKER").unwrap();
            std::fs::write(marker, "ran").unwrap();
        }
        "short_sleep" => std::thread::sleep(std::time::Duration::from_secs(5)),
        "sleep" => {
            std::thread::sleep(std::time::Duration::from_secs(30));
            std::process::exit(0);
        }
        _ => {}
    }
}
