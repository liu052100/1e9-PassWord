// pw-proto 本机通道协议 TypeScript 类型（严格对应 crates/pw-proto/src/local.rs 与 api.rs）

export const PROTOCOL_VERSION = 1;
export const CONFIRM_TIMEOUT_SECS = 60;
/** `reveal` 里代表备注的伪字段编号（接口说明第 44、60 条）。 */
export const NOTES_FIELD_ID = "notes";
export const WINDOWS_PIPE_NAME = "\\\\.\\pipe\\1e9pw-agent";
export const LINUX_SOCKET_RELATIVE = "1e9pw/agent.sock";

export type Channel = "cli" | "mcp" | "browser" | "desktop" | "ssh";
export type Mode = "local" | "sync";
export type Sensitivity = "normal" | "high";
export type Platform = "windows" | "linux" | "macos" | (string & {});

export type KnownFieldKind =
  | "text"
  | "password"
  | "totp"
  | "url"
  | "email"
  | "multiline"
  | "date"
  | "ssh_private_key";

export type FieldKind = KnownFieldKind | (string & {});

export type RevealPurpose = "display" | "copy" | "fill" | "inject";

export interface ClientMessage {
  id: number;
  request: Request;
}

export interface AgentMessage {
  id: number;
  response: Response;
}

export interface PasswordPolicy {
  length?: number;
  lowercase?: boolean;
  uppercase?: boolean;
  digits?: boolean;
  symbols?: boolean;
  avoid_ambiguous?: boolean;
}

export interface DraftField {
  label: string;
  kind: FieldKind;
  value?: string;
}

export interface ItemDraft {
  template: string;
  title: string;
  urls?: string[];
  fields?: DraftField[];
  notes?: string;
  tags?: string[];
  sensitivity?: Sensitivity;
  ai_readable?: boolean;
}

export type FieldChange =
  | { op: "add"; id?: string; label: string; kind: FieldKind; value?: string }
  | { op: "set"; id: string; label?: string; kind?: FieldKind; value?: string }
  | { op: "remove"; id: string };

export interface Attachment {
  blob_id: string;
  name: string;
  size: number;
  key: string;
}

export interface ItemPatch {
  template?: string;
  title?: string;
  urls?: string[];
  notes?: string;
  tags?: string[];
  sensitivity?: Sensitivity;
  ai_readable?: boolean;
  fields?: FieldChange[];
  field_order?: string[];
  add_attachments?: Attachment[];
  remove_attachments?: string[];
}

export type FieldTarget =
  | { reference: string }
  | { item_id: string; field_id?: string };

export interface ServerSetup {
  server_url: string;
  setup_code: string;
}

export type ShareRole = "read" | "edit";
export type MemberStatus = "active" | "left" | "removed";
export type InviteState = "preparing" | "open";
export type PendingStatus = "waiting_reveal" | "ready" | "reject_only";
export type RotationAction = "abort" | "retry";

export type ShareJoinRequest =
  | { action: "preview"; url: string; member_name: string }
  | { action: "accept"; join_id: string }
  | { action: "cancel"; join_id: string };

export type Request =
  | { type: "hello"; channel: Channel; client_version: string; protocol_version?: number }
  | { type: "status" }
  | { type: "open_desktop" }
  | { type: "unlock"; password: string }
  | { type: "lock" }
  | { type: "list"; group_id?: string; trashed?: boolean; template?: string; tag?: string }
  | { type: "search"; query: string; group_id?: string; limit?: number }
  | { type: "get_item"; item_id: string; version?: number }
  | { type: "reveal"; item_id: string; field_ids?: string[]; version?: number; purpose: RevealPurpose }
  | { type: "resolve_refs"; refs: string[]; purpose: RevealPurpose }
  | { type: "create_item"; group_id: string; item: ItemDraft }
  | { type: "update_item"; item_id: string; base_version?: number; patch?: ItemPatch; move_to_group?: string }
  | { type: "trash_item"; item_id: string }
  | { type: "restore_item"; item_id: string; version?: number }
  | { type: "history"; item_id: string }
  | { type: "purge_item"; item_id: string }
  | { type: "list_groups" }
  | { type: "create_group"; name: string; icon?: string; default_sensitivity?: Sensitivity }
  | { type: "update_group"; group_id: string; name?: string; icon?: string; default_sensitivity?: Sensitivity }
  | { type: "templates" }
  | { type: "totp"; target: FieldTarget }
  | ({ type: "generate_password" } & PasswordPolicy)
  | { type: "devices" }
  | { type: "approve_device"; pairing_code: string; enrollment_id?: string }
  | { type: "revoke_device"; device_id: string }
  | { type: "log"; since?: string; item_id?: string; limit?: number }
  | { type: "import_1pux"; path: string }
  | { type: "export"; path: string }
  | { type: "change_password"; current_password: string; new_password: string }
  | { type: "fill_candidates"; url: string }
  | { type: "check_login"; url: string; username: string; password: string; current_password?: string; item_id?: string }
  | { type: "save_login"; url: string; username: string; password: string; title?: string; group_id?: string; item_id?: string }
  | { type: "password_checkup"; include_high?: boolean }
  | { type: "server_connect"; server_url: string; setup_code: string; device_name?: string }
  | { type: "server_disconnect" }
  | { type: "backup_now" }
  | { type: "backup_list" }
  | { type: "backup_config"; enabled?: boolean; dir?: string; keep?: number }
  | { type: "channel_config"; cli?: boolean; mcp?: boolean }
  | { type: "mcp_http_config"; enabled?: boolean; port?: number; rotate_token?: boolean; allow_run?: boolean }
  | { type: "backup_restore"; path: string; password?: string; secret_key?: string }
  | { type: "init"; password: string; server?: ServerSetup; device_name?: string }
  | { type: "join"; server_url: string; secret_key: string; password: string; device_name?: string }
  | { type: "join_status" }
  | { type: "sync" }
  | { type: "emergency_kit" }
  | { type: "add_attachment"; item_id: string; path: string; name?: string }
  | { type: "save_attachment"; item_id: string; blob_id: string; path: string }
  | { type: "share_invite"; group_id: string; role: ShareRole; owner_name: string; current_password?: string }
  | { type: "share_invite_cancel"; group_id: string; inv: string }
  | { type: "share_list" }
  | { type: "share_approve"; group_id: string; member_id: string; code: string }
  | { type: "share_reject"; group_id: string; member_id: string }
  | { type: "share_set_role"; group_id: string; member_id: string; role: ShareRole }
  | { type: "share_remove"; group_id: string; member_id: string }
  | { type: "share_rotation"; group_id: string; rotation_id: string; action: RotationAction }
  | ({ type: "share_join" } & ShareJoinRequest)
  | { type: "share_join_status"; join_id: string }
  | { type: "share_joins" }
  | { type: "share_leave"; link_id: string; force_local?: boolean };

export interface HelloReply {
  agent_version: string;
  protocol_version: number;
  initialized: boolean;
  locked: boolean;
}

export interface SshAgentStatus {
  running: boolean;
  address: string;
  allow_rsa_sha1?: boolean;
  error?: string | null;
}

export interface SharedGroupStatus {
  group_id: string;
  link_id: string;
  role: ShareRole;
  rotating: boolean;
  local_only: boolean;
  last_sync_at: string | null;
  error: LocalErrorCode | null;
}

export interface StatusInfo {
  agent_version: string;
  initialized: boolean;
  locked: boolean;
  mode?: Mode | null;
  account_id?: string | null;
  device_id?: string | null;
  device_name?: string | null;
  server_url?: string | null;
  last_sync_at?: string | null;
  sync_error?: string | null;
  pending_changes?: number;
  shared_groups?: SharedGroupStatus[];
  last_backup_at?: string | null;
  backup_error?: string | null;
  ssh_agent?: SshAgentStatus | null;
  /** 本机接入开关（旧版 agent 没有 = 都开着） */
  channels?: ChannelSettings;
  /** MCP HTTP 服务状态（接口说明第 68 条；旧版 agent 没有时为空） */
  mcp_http?: McpHttpStatus | null;
}

/** 本机接入开关：每台设备各自设置；关掉的渠道只能查状态、锁定、唤起桌面；只有桌面程序能改。 */
export interface ChannelSettings {
  cli: boolean;
  mcp: boolean;
}

export interface McpHttpStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  allow_run: boolean;
}

export interface McpHttpSettings {
  enabled: boolean;
  port: number;
  running: boolean;
  allow_run: boolean;
  url: string;
  token?: string | null;
  error?: string | null;
}

export interface FieldMeta {
  id: string;
  label: string;
  kind: FieldKind;
}

export interface AttachmentMeta {
  blob_id: string;
  name: string;
  size: number;
}

export interface ItemSummary {
  id: string;
  group_id: string;
  group_name: string;
  version: number;
  template: string;
  title: string;
  urls: string[];
  tags: string[];
  fields: FieldMeta[];
  sensitivity: Sensitivity;
  ai_readable: boolean;
  has_totp: boolean;
  attachment_count: number;
  updated_at: string;
  trashed: boolean;
}

export interface ItemDetail extends ItemSummary {
  notes: string;
  attachments: AttachmentMeta[];
  created_at: string;
  updated_by_device: string;
}

export interface RevealedField {
  field_id: string;
  label: string;
  kind: FieldKind;
  value: string;
}

export interface RevealedValues {
  item_id: string;
  version: number;
  fields: RevealedField[];
}

export interface ResolvedRef {
  reference: string;
  item_id: string;
  field_id: string;
  value: string;
}

export interface ItemSaved {
  item_id: string;
  group_id: string;
  version: number;
}

export interface HistoryEntry {
  version: number;
  title: string;
  updated_at: string;
  updated_by_device: string;
  device_name?: string | null;
  trashed: boolean;
}

export interface SharedFrom {
  link_id: string;
  owner_name: string;
  role: ShareRole;
  rotating: boolean;
}

export interface GroupSummary {
  id: string;
  name: string;
  icon: string;
  default_sensitivity: Sensitivity;
  item_count: number;
  /** 新建条目没指定分组时放进这个分组（旧版本后台不带） */
  is_default?: boolean;
  shared_from?: SharedFrom;
  version: number;
}

export interface GroupSaved {
  group_id: string;
  version: number;
}

export interface TemplateField {
  label: string;
  kind: FieldKind;
}

export interface Template {
  id: string;
  name: string;
  sensitivity?: Sensitivity | null;
  fields: TemplateField[];
  builtin: boolean;
}

export interface TotpValue {
  code: string;
  remaining_secs: number;
  period: number;
}

export interface DeviceSummary {
  id: string;
  name: string;
  platform: Platform;
  created_at: string;
  last_seen_at?: string | null;
  is_current: boolean;
}

export interface PendingEnrollment {
  id: string;
  name: string;
  platform: Platform;
  created_at: string;
  expires_at: string;
}

export type LogAction =
  | "read"
  | "totp"
  | "ssh_sign"
  | "create"
  | "update"
  | "trash"
  | "restore"
  | "purge"
  | "unlock"
  | "lock"
  | "import"
  | "export"
  | "change_password"
  | "emergency_kit"
  | "admin";

export type LogOutcome = "allowed" | "confirmed" | "denied" | "failed";

export interface LogEntry {
  time: string;
  channel: Channel;
  pid?: number | null;
  exe_path?: string | null;
  action: LogAction;
  item_id?: string | null;
  item_title?: string | null;
  field_ids: string[];
  outcome: LogOutcome;
  detail?: string | null;
}

export interface ImportedVault {
  name: string;
  group_id: string;
  items: number;
}

export interface ImportReport {
  vaults: ImportedVault[];
  attachments: number;
  converted_to_note: number;
  warnings: string[];
}

export interface ExportResult {
  path: string;
  records: number;
  blobs: number;
  bytes: number;
}

export type UrlMatch = "exact_host" | "registrable_domain";

export interface FillCandidate {
  item_id: string;
  group_id: string;
  title: string;
  username?: string | null;
  username_field_id?: string | null;
  password_field_id?: string | null;
  totp_field_id?: string | null;
  match_kind: UrlMatch;
  /** 主机名和端口都与页面相同（80 和 443 视为相同） */
  same_port: boolean;
  /** 匹配上的网址的“主机名[:端口]” */
  site: string;
  /** 条目明确存了同主机的 http:// 网址，未加密页面上才允许填密码 */
  http_ok: boolean;
  sensitivity: Sensitivity;
}

/** `exists` = 已有这个账号，但条目是高敏感，agent 不比对密码 */
export type LoginCheckStatus = "new" | "same" | "changed" | "exists";

export interface LoginCheck {
  status: LoginCheckStatus;
  item_id?: string;
  title?: string;
}

export type WeakReason =
  | "common"
  | "personal"
  | "keyboard"
  | "repeated"
  | "sequence"
  | "date"
  | "word"
  | "simple";

/** 体检结果里的一个密码（不含值） */
export interface CheckupEntry {
  item_id: string;
  field_id: string;
  field_label: string;
  title: string;
  template: string;
  group_name: string;
  username?: string;
  sensitivity: Sensitivity;
}

export interface WeakPassword extends CheckupEntry {
  /** 几乎一猜就中；否则只是偏弱 */
  very_weak: boolean;
  reason: WeakReason;
}

export interface PasswordCheckup {
  checked: number;
  /** 没查的高敏感条目数 */
  high_skipped: number;
  weak: WeakPassword[];
  reused: { entries: CheckupEntry[] }[];
}

export interface BackupInfo {
  path: string;
  created_at: string;
  bytes: number;
}

export interface BackupSettings {
  enabled: boolean;
  dir: string;
  keep: number;
  last_backup_at?: string | null;
}

export interface RestoreReport {
  account_id: string;
  records: number;
  blobs: number;
}

export interface InitResult {
  account_id: string;
  device_id: string;
  mode: Mode;
  secret_key: string;
}

export type JoinProgress = "pending" | "approved" | "rejected" | "expired" | "none";

export interface JoinState {
  status: JoinProgress;
  pairing_code?: string | null;
  expires_at?: string | null;
}

export interface SyncResult {
  pulled: number;
  pushed: number;
  at: string;
}

export interface EmergencyKitInfo {
  account_id: string;
  secret_key: string;
  mode: Mode;
  server_url?: string | null;
}

export interface ShareInvited {
  url: string;
  expires_at: string;
}

export interface UnclaimedInvite {
  inv: string;
  role: ShareRole;
  expires_at: string;
  state: InviteState;
}

export interface ShareMember {
  member_id: string;
  member_name: string;
  role: ShareRole;
  status: MemberStatus;
  joined_at: string;
  last_sync_at: string | null;
  share_version: number;
}

export interface SharePending {
  status: PendingStatus;
  member_id: string;
  member_name: string;
  role: ShareRole;
  expires_at: string;
}

export interface ShareGroup {
  group_id: string;
  rotation_id: string | null;
  blocked_item_id: string | null;
  invites: UnclaimedInvite[];
  awaiting_invites?: string[];
  confirm_recipients?: ShareMember[];
  members: ShareMember[];
  pending: SharePending[];
}

export interface ShareList {
  groups: ShareGroup[];
  /** 账户是否已启用分组共享；false 时首次邀请要带当前主密码。旧版 agent 不带。 */
  sharing_enabled?: boolean;
}

export type ShareJoinStatus =
  | { status: "preview" }
  | { status: "submitting" }
  | { status: "waiting_owner" }
  | { status: "pending"; code: string }
  | { status: "approved"; link_id: string }
  | { status: "rejected" }
  | { status: "expired" }
  | { status: "failed" }
  | { status: "cancelled" };

export type ShareJoinState = ShareJoinStatus & {
  join_id: string;
  owner_name: string;
  group_name: string;
  role: ShareRole;
  expires_at: string;
};

export type DeniedReason =
  | "user_rejected"
  | "timeout"
  | "channel_not_allowed"
  | "not_ai_readable"
  | "share_read_only"
  | "owner_required"
  | "channel_disabled";

export interface Denied {
  reason: DeniedReason;
  message: string;
}

export type LocalErrorCode =
  | "protocol"
  | "invalid_request"
  | "not_initialized"
  | "already_initialized"
  | "locked"
  | "unlock_failed"
  | "not_found"
  | "ambiguous"
  | "conflict"
  | "reunlock_required"
  | "devices_outdated"
  | "group_rotating"
  | "move_incomplete"
  | "rotation_blocked"
  | "wrong_mode"
  | "server_unreachable"
  | "server_error"
  | "token_revoked"
  | "rollback_detected"
  | "io"
  | "internal"
  | (string & {});

export interface LocalError {
  code: LocalErrorCode;
  message: string;
  devices?: DeviceSummary[];
}

export type Response =
  | ({ type: "hello" } & HelloReply)
  | { type: "ok" }
  | ({ type: "status" } & StatusInfo)
  | { type: "items"; items: ItemSummary[] }
  | ({ type: "item" } & ItemDetail)
  | ({ type: "revealed" } & RevealedValues)
  | { type: "resolved"; values: ResolvedRef[] }
  | ({ type: "item_saved" } & ItemSaved)
  | { type: "history"; item_id: string; versions: HistoryEntry[] }
  | { type: "groups"; groups: GroupSummary[] }
  | ({ type: "group_saved" } & GroupSaved)
  | { type: "templates"; templates: Template[]; user_file?: string | null }
  | ({ type: "totp" } & TotpValue)
  | { type: "password"; value: string }
  | { type: "devices"; devices: DeviceSummary[]; pending: PendingEnrollment[] }
  | { type: "log"; entries: LogEntry[] }
  | ({ type: "import_report" } & ImportReport)
  | ({ type: "exported" } & ExportResult)
  | { type: "fill_candidates"; candidates: FillCandidate[] }
  | ({ type: "login_check" } & LoginCheck)
  | ({ type: "password_checkup" } & PasswordCheckup)
  | ({ type: "backup_done" } & BackupInfo)
  | { type: "backups"; settings: BackupSettings; backups: BackupInfo[] }
  | ({ type: "backup_settings" } & BackupSettings)
  | ({ type: "channel_settings" } & ChannelSettings)
  | ({ type: "mcp_http_settings" } & McpHttpSettings)
  | ({ type: "restored" } & RestoreReport)
  | ({ type: "initialized" } & InitResult)
  | ({ type: "join_state" } & JoinState)
  | ({ type: "share_invited" } & ShareInvited)
  | ({ type: "share_list" } & ShareList)
  | ({ type: "share_join_state" } & ShareJoinState)
  | { type: "share_joins"; joins: ShareJoinState[] }
  | ({ type: "synced" } & SyncResult)
  | ({ type: "emergency_kit" } & EmergencyKitInfo)
  | ({ type: "denied" } & Denied)
  | ({ type: "error" } & LocalError);

export function worksWhileLocked(req: Request): boolean {
  switch (req.type) {
    case "hello":
    case "status":
    case "unlock":
    case "lock":
    case "generate_password":
    case "templates":
    case "init":
    case "join":
    case "join_status":
    case "backup_list":
    case "backup_restore":
    case "log":
    case "mcp_http_config":
      return true;
    default:
      return false;
  }
}
