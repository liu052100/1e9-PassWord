//! 本机通道协议（v1），见 `docs/开发分工与验收.md` §2。
//!
//! - 传输：Windows 命名管道 `\\.\pipe\1e9pw-agent` / Linux `$XDG_RUNTIME_DIR/1e9pw/agent.sock`；
//!   每条消息是 4 字节大端长度 + 一段 JSON（编解码见 [`crate::codec`]）。
//! - 客户端发 [`ClientMessage`] `{ "id": 1, "request": { "type": "…", … } }`，
//!   agent 回 [`AgentMessage`] `{ "id": 1, "response": { "type": "…", … } }`，`id` 原样带回。
//!   同一连接上可以连发多个请求，响应可能乱序（等人确认的请求会晚回），按 `id` 对应。
//! - 连接后第一条必须是 [`Request::Hello`]，否则 agent 回 `error`（`protocol`）并断开。
//! - 渠道只决定可用哪些操作，不当作安全边界；对方的进程号和程序路径由 agent 自己取，不信任对方自报。
//! - 需要人确认的请求，用户拒绝或 60 秒没反应，返回 [`Response::Denied`]。
//! - 所有明文值都是 [`SecretString`]：`Debug` 打印成 `***`。

use crate::api::{DeviceSummary, PendingEnrollment};
use pw_core::chrono::{DateTime, Utc};
use pw_core::model::{FieldKind, ItemPatch, SecretString, Sensitivity};
use pw_core::password::PasswordPolicy;
use pw_core::template::Template;
use pw_core::uuid::Uuid;
use serde::{Deserialize, Serialize};

mod sharing;
pub use sharing::*;

/// 本机通道协议版本。
pub const PROTOCOL_VERSION: u32 = 1;
/// 等人确认的超时（秒）。
pub const CONFIRM_TIMEOUT_SECS: u64 = 60;
/// Windows 命名管道名。
pub const WINDOWS_PIPE_NAME: &str = r"\\.\pipe\1e9pw-agent";
/// Linux socket 相对 `$XDG_RUNTIME_DIR` 的路径。
pub const LINUX_SOCKET_RELATIVE: &str = "1e9pw/agent.sock";

// ---------------------------------------------------------------------------
// 信封
// ---------------------------------------------------------------------------

/// 客户端 → agent。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientMessage {
    /// 请求编号（客户端自己递增）
    pub id: u64,
    /// HTTP 会话自报的客户端名，仅作来源提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_http_client: Option<String>,
    /// 请求
    pub request: Request,
}

/// 净化 HTTP 客户端自报名称，限制确认框内的文字长度和标点。
pub fn mcp_client_name(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(32)
        .collect()
}

/// agent → 客户端。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    /// 对应的请求编号
    pub id: u64,
    /// 响应
    pub response: Response,
}

/// 渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// 命令行 `pw`
    Cli,
    /// `pw mcp`
    Mcp,
    /// `pw native-host`（浏览器插件）
    Browser,
    /// 桌面程序
    Desktop,
    /// SSH 代理（agent 内部使用，只出现在访问日志里；`hello` 不接受）
    Ssh,
}

/// 当前模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// 本地模式：不需要服务器
    Local,
    /// 同步模式：连自己的服务端
    Sync,
}

// ---------------------------------------------------------------------------
// 请求
// ---------------------------------------------------------------------------

/// 全部请求。JSON 用 `type` 字段区分：`{ "type": "reveal", "item_id": "…", … }`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// 握手（连接后第一条）→ [`Response::Hello`]
    Hello(Hello),
    /// 状态 → [`Response::Status`]
    Status,
    /// 唤起本机桌面窗口，不传路径或启动参数。
    OpenDesktop,
    /// 解锁 → `ok`
    Unlock(UnlockRequest),
    /// 锁定 → `ok`
    Lock,
    /// 列出条目（不含值）→ [`Response::Items`]
    List(ListRequest),
    /// 搜索（不含值）→ [`Response::Items`]
    Search(SearchRequest),
    /// 条目详情（不含值）→ [`Response::Item`]
    GetItem(GetItemRequest),
    /// 取值（走敏感度检查和确认）→ [`Response::Revealed`]
    Reveal(RevealRequest),
    /// 批量解析引用取值（`pw run` / `pw get` 用）→ [`Response::Resolved`]
    ResolveRefs(ResolveRefsRequest),
    /// 新建条目 → [`Response::ItemSaved`]
    CreateItem(CreateItemRequest),
    /// 修改条目 → [`Response::ItemSaved`]
    UpdateItem(UpdateItemRequest),
    /// 放进回收站 → [`Response::ItemSaved`]
    TrashItem(ItemIdRequest),
    /// 从回收站恢复，或回滚到某个历史版本 → [`Response::ItemSaved`]
    RestoreItem(RestoreItemRequest),
    /// 历史版本 → [`Response::History`]
    History(ItemIdRequest),
    /// 彻底删除回收站里的一条 → `ok`
    PurgeItem(ItemIdRequest),
    /// 分组列表 → [`Response::Groups`]
    ListGroups,
    /// 新建分组 → [`Response::GroupSaved`]
    CreateGroup(CreateGroupRequest),
    /// 修改分组 → [`Response::GroupSaved`]
    UpdateGroup(UpdateGroupRequest),
    /// 模板列表（内置 + 用户 templates.toml）→ [`Response::Templates`]
    Templates,
    /// 一次性验证码 → [`Response::Totp`]
    Totp(TotpRequest),
    /// 生成密码 → [`Response::Password`]
    GeneratePassword(PasswordPolicy),
    /// 设备列表和待批准的加入请求 → [`Response::Devices`]
    Devices,
    /// 批准新设备 → `ok`
    ApproveDevice(ApproveDeviceRequest),
    /// 作废设备 → `ok`
    RevokeDevice(RevokeDeviceRequest),
    /// 访问日志 → [`Response::Log`]
    Log(LogRequest),
    /// 从 1Password `.1pux` 导入 → [`Response::ImportReport`]
    #[serde(rename = "import_1pux")]
    Import1pux(ImportRequest),
    /// 加密导出 → [`Response::Exported`]
    Export(ExportRequest),
    /// 改主密码 → `ok`
    ChangePassword(ChangePasswordRequest),
    /// 浏览器插件：按网址找条目 → [`Response::FillCandidates`]
    FillCandidates(FillCandidatesRequest),
    /// 浏览器插件：刚提交的登录是不是已经保存过 → [`Response::LoginCheck`]
    CheckLogin(CheckLoginRequest),
    /// 浏览器插件：保存新登录或改密码 → [`Response::ItemSaved`]
    SaveLogin(SaveLoginRequest),
    /// 桌面程序：查弱密码和重复使用的密码，只返回结论 → [`Response::PasswordCheckup`]
    PasswordCheckup(PasswordCheckupRequest),
    /// 本地 → 同步：把本地全部记录上传到一个空服务端，然后转成同步模式 → [`Response::Status`]
    ServerConnect(ServerConnectRequest),
    /// 同步 → 本地：保留本机数据，作废本设备令牌 → [`Response::Status`]
    ServerDisconnect,
    /// 立即备份 → [`Response::BackupDone`]
    BackupNow,
    /// 列出备份 → [`Response::Backups`]
    BackupList,
    /// 查看 / 修改备份设置（字段全空 = 只查看）→ [`Response::BackupSettings`]
    BackupConfig(BackupConfigRequest),
    /// 从备份文件恢复到一个空的本地库 → [`Response::Restored`]
    BackupRestore(BackupRestoreRequest),
    // ---- 以下是实现时补充的请求（文档请求列表里没有，见 docs/接口说明.md）----
    /// 第一台设备初始化（本地模式或同步模式）→ [`Response::Initialized`]
    Init(InitRequest),
    /// 新设备加入（同步模式）→ [`Response::JoinState`]
    Join(JoinRequest),
    /// 查询加入进度 → [`Response::JoinState`]
    JoinStatus,
    /// 立即同步（只同步模式）→ [`Response::Synced`]
    Sync,
    /// 取应急卡内容（含额外密钥明文，要确认）→ [`Response::EmergencyKit`]
    EmergencyKit,
    /// 给条目加附件（agent 读本机文件）→ [`Response::ItemSaved`]
    AddAttachment(AddAttachmentRequest),
    /// 把附件解密存到本机文件（算读取明文，走确认）→ `ok`
    SaveAttachment(SaveAttachmentRequest),
    /// 查看 / 修改本机接入开关（命令行、MCP；字段全空 = 只查看；只有桌面程序能改）→ [`Response::ChannelSettings`]
    ChannelConfig(ChannelConfigRequest),
    /// 查看或修改本机 MCP HTTP 服务（仅桌面程序）。
    McpHttpConfig(McpHttpConfigRequest),
    /// 创建邀请。
    ShareInvite(ShareInviteRequest),
    /// 撤回未领取的邀请。
    ShareInviteCancel(ShareInviteCancelRequest),
    /// 查看主人管理的共享。
    ShareList,
    /// 批准申请。
    ShareApprove(ShareApproveRequest),
    /// 拒绝申请。
    ShareReject(ShareMemberRequest),
    /// 修改成员权限。
    ShareSetRole(ShareSetRoleRequest),
    /// 移除成员并开始换钥匙。
    ShareRemove(ShareMemberRequest),
    /// 中止本机换钥匙尝试或重试，不解除冻结。
    ShareRotation(ShareRotationRequest),
    /// 预览、接受邀请或取消待批准申请。
    ShareJoin(ShareJoinRequest),
    /// 查看加入进度。
    ShareJoinStatus(ShareJoinStatusRequest),
    /// 列出已接受且仍在进行中的申请。
    ShareJoins,
    /// 退出共享。
    ShareLeave(ShareLeaveRequest),
}

impl Request {
    /// 请求名（就是 JSON 里的 `type`），用于日志和权限表。
    pub fn name(&self) -> &'static str {
        match self {
            Request::Hello(_) => "hello",
            Request::Status => "status",
            Request::OpenDesktop => "open_desktop",
            Request::Unlock(_) => "unlock",
            Request::Lock => "lock",
            Request::List(_) => "list",
            Request::Search(_) => "search",
            Request::GetItem(_) => "get_item",
            Request::Reveal(_) => "reveal",
            Request::ResolveRefs(_) => "resolve_refs",
            Request::CreateItem(_) => "create_item",
            Request::UpdateItem(_) => "update_item",
            Request::TrashItem(_) => "trash_item",
            Request::RestoreItem(_) => "restore_item",
            Request::History(_) => "history",
            Request::PurgeItem(_) => "purge_item",
            Request::ListGroups => "list_groups",
            Request::CreateGroup(_) => "create_group",
            Request::UpdateGroup(_) => "update_group",
            Request::Templates => "templates",
            Request::Totp(_) => "totp",
            Request::GeneratePassword(_) => "generate_password",
            Request::Devices => "devices",
            Request::ApproveDevice(_) => "approve_device",
            Request::RevokeDevice(_) => "revoke_device",
            Request::Log(_) => "log",
            Request::Import1pux(_) => "import_1pux",
            Request::Export(_) => "export",
            Request::ChangePassword(_) => "change_password",
            Request::FillCandidates(_) => "fill_candidates",
            Request::CheckLogin(_) => "check_login",
            Request::SaveLogin(_) => "save_login",
            Request::PasswordCheckup(_) => "password_checkup",
            Request::ServerConnect(_) => "server_connect",
            Request::ServerDisconnect => "server_disconnect",
            Request::BackupNow => "backup_now",
            Request::BackupList => "backup_list",
            Request::BackupConfig(_) => "backup_config",
            Request::BackupRestore(_) => "backup_restore",
            Request::Init(_) => "init",
            Request::Join(_) => "join",
            Request::JoinStatus => "join_status",
            Request::Sync => "sync",
            Request::EmergencyKit => "emergency_kit",
            Request::AddAttachment(_) => "add_attachment",
            Request::SaveAttachment(_) => "save_attachment",
            Request::ChannelConfig(_) => "channel_config",
            Request::McpHttpConfig(_) => "mcp_http_config",
            Request::ShareInvite(_) => "share_invite",
            Request::ShareInviteCancel(_) => "share_invite_cancel",
            Request::ShareList => "share_list",
            Request::ShareApprove(_) => "share_approve",
            Request::ShareReject(_) => "share_reject",
            Request::ShareSetRole(_) => "share_set_role",
            Request::ShareRemove(_) => "share_remove",
            Request::ShareRotation(_) => "share_rotation",
            Request::ShareJoin(_) => "share_join",
            Request::ShareJoinStatus(_) => "share_join_status",
            Request::ShareJoins => "share_joins",
            Request::ShareLeave(_) => "share_leave",
        }
    }

    /// 是否在锁定状态下也能处理（其余请求在锁定时返回 `locked` 错误）。
    pub fn works_while_locked(&self) -> bool {
        matches!(
            self,
            Request::Hello(_)
                | Request::Status
                | Request::OpenDesktop
                | Request::Unlock(_)
                | Request::Lock
                | Request::GeneratePassword(_)
                | Request::Templates
                | Request::Init(_)
                | Request::Join(_)
                | Request::JoinStatus
                | Request::McpHttpConfig(_)
                | Request::BackupList
                | Request::BackupRestore(_)
                | Request::Log(_)
        )
    }
}

/// `hello`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// 托管 HTTP 子进程的一次性凭据。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_http_credential: Option<SecretString>,
    /// 渠道（cli / mcp / browser / desktop）
    pub channel: Channel,
    /// 客户端版本
    pub client_version: String,
    /// 客户端支持的协议版本
    #[serde(default = "default_protocol")]
    pub protocol_version: u32,
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

/// `unlock`：额外密钥由 agent 从本机存储读。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnlockRequest {
    /// 主密码
    pub password: SecretString,
}

/// `list`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListRequest {
    /// 只列这个分组
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<Uuid>,
    /// true = 列回收站
    #[serde(default)]
    pub trashed: bool,
    /// 只列这个模板
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// 只列带这个标签的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// `search`：在标题、网址、标签、字段显示名、备注里搜（不搜字段值）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    /// 关键词
    pub query: String,
    /// 只搜这个分组
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<Uuid>,
    /// 最多返回几条
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `get_item`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetItemRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 看某个历史版本（不填 = 最新）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

/// 取值用途（记进访问日志）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevealPurpose {
    /// 显示在屏幕上
    Display,
    /// 复制到剪贴板
    Copy,
    /// 浏览器填充
    Fill,
    /// 注入环境变量（`pw run` / `pw env`）
    Inject,
}

/// `reveal`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 要哪些字段（空 = 全部字段，另外带上备注）。一次请求只确认一次。
    #[serde(default)]
    pub field_ids: Vec<String>,
    /// 历史版本（不填 = 最新）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// 用途
    pub purpose: RevealPurpose,
}

/// `resolve_refs`：全部成功才返回；任何一个引用出错就整体返回错误，消息里写明是哪一个。
/// 涉及多个高敏感条目时合并成一次确认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveRefsRequest {
    /// `pw://` 引用
    pub refs: Vec<String>,
    /// 用途
    pub purpose: RevealPurpose,
}

/// 新条目的一个字段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftField {
    /// 显示名
    pub label: String,
    /// 类型
    pub kind: FieldKind,
    /// 值
    #[serde(default)]
    pub value: SecretString,
}

/// 新条目草稿（编号、时间、设备由 agent 填）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDraft {
    /// 模板编号
    pub template: String,
    /// 标题
    pub title: String,
    /// 网址
    #[serde(default)]
    pub urls: Vec<String>,
    /// 字段（不填 = 用模板的默认字段，值为空）
    #[serde(default)]
    pub fields: Vec<DraftField>,
    /// 备注
    #[serde(default)]
    pub notes: String,
    /// 标签
    #[serde(default)]
    pub tags: Vec<String>,
    /// 敏感度（不填 = 模板指定的，否则分组默认值）。MCP 渠道不能填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<Sensitivity>,
    /// AI 可读。MCP 渠道不能设为 true。
    #[serde(default)]
    pub ai_readable: bool,
}

/// `create_item`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateItemRequest {
    /// 放进哪个分组
    pub group_id: Uuid,
    /// 内容
    pub item: ItemDraft,
}

/// `update_item`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateItemRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 客户端看到的版本；填了且不是最新时返回 `conflict` 错误
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version: Option<u64>,
    /// 修改内容
    #[serde(default)]
    pub patch: ItemPatch,
    /// 移到另一个分组，涉及共享组时返回复制后的新条目编号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_to_group: Option<Uuid>,
}

/// 只带条目编号的请求（`trash_item`、`history`、`purge_item`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemIdRequest {
    /// 条目编号
    pub item_id: Uuid,
}

/// `restore_item`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreItemRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 回滚到哪个版本（不填 = 只从回收站恢复）。回滚 = 把那个版本的内容写成新版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

/// `create_group`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    /// 名称
    pub name: String,
    /// 图标
    #[serde(default)]
    pub icon: String,
    /// 新条目默认敏感度
    #[serde(default)]
    pub default_sensitivity: Sensitivity,
}

/// `update_group`（没写的不变）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateGroupRequest {
    /// 分组编号
    pub group_id: Uuid,
    /// 新名称
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 新图标
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// 新默认敏感度
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sensitivity: Option<Sensitivity>,
}

/// 指向一个字段：`{ "reference": "pw://…" }` 或 `{ "item_id": "…", "field_id": "f_…" }`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldTarget {
    /// 按引用
    Reference {
        /// `pw://` 引用
        reference: String,
    },
    /// 按编号（`field_id` 不填 = 由请求决定默认字段，如第一个 totp 字段）
    Id {
        /// 条目编号
        item_id: Uuid,
        /// 字段编号
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field_id: Option<String>,
    },
}

/// `totp`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotpRequest {
    /// 哪个字段
    pub target: FieldTarget,
}

/// `approve_device`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveDeviceRequest {
    /// 新设备上显示的 6 位配对码
    pub pairing_code: String,
    /// 加入请求编号（不填 = 待批准的只有一个时用它，多个时返回 `ambiguous`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrollment_id: Option<Uuid>,
}

/// `revoke_device`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeDeviceRequest {
    /// 设备编号
    pub device_id: Uuid,
}

/// `log`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRequest {
    /// 只看这之后的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    /// 只看这个条目
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
    /// 最多几条（默认 100，新的在前）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `import_1pux`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRequest {
    /// `.1pux` 文件路径（agent 读）
    pub path: String,
}

/// `export`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRequest {
    /// 输出文件路径（agent 写）
    pub path: String,
}

/// `change_password`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    /// 当前主密码
    pub current_password: SecretString,
    /// 新主密码
    pub new_password: SecretString,
}

/// `fill_candidates`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillCandidatesRequest {
    /// 当前页面网址（顶层页面；跨域 iframe 由插件自己判断不填）
    pub url: String,
}

/// `check_login`：拿刚提交的账号密码和密码库比对，只返回比对结论，不返回任何字段值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckLoginRequest {
    /// 页面网址
    pub url: String,
    /// 用户名（改密码页常常没有，留空）
    #[serde(default)]
    pub username: String,
    /// 刚提交的密码
    pub password: SecretString,
    /// 改密码页里填的旧密码，用来认出是哪个账号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_password: Option<SecretString>,
    /// 用户刚在这个页面上选过的条目：有几个同名账号时用来认出是哪个
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
}

/// `check_login` 的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginCheckStatus {
    /// 没有保存过
    New,
    /// 已保存，密码也相同
    Same,
    /// 已保存，但密码不同
    Changed,
    /// 已保存，但条目是高敏感，不比对密码（否则等于绕过确认框试密码）
    Exists,
}

/// `check_login` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginCheck {
    /// 结论
    pub status: LoginCheckStatus,
    /// 对应的条目（`new` 时没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
    /// 条目标题（`new` 时没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// `password_checkup`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordCheckupRequest {
    /// 连高敏感条目一起查（要本机确认一次）
    #[serde(default)]
    pub include_high: bool,
}

/// 密码为什么容易猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeakReason {
    /// 常见密码，或只改了几个字符
    Common,
    /// 用了条目自己的标题、用户名或网址
    Personal,
    /// 键盘上相邻的键
    Keyboard,
    /// 重复的字符或片段
    Repeated,
    /// 连续的字母或数字
    Sequence,
    /// 日期或年份
    Date,
    /// 单独的单词或人名
    Word,
    /// 太短或太简单
    Simple,
}

/// 体检结果里的一个密码（不含值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckupEntry {
    /// 条目编号
    pub item_id: Uuid,
    /// 字段编号
    pub field_id: String,
    /// 字段名
    pub field_label: String,
    /// 条目标题
    pub title: String,
    /// 模板编号
    pub template: String,
    /// 分组名
    pub group_name: String,
    /// 用户名
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// 敏感度
    pub sensitivity: Sensitivity,
}

/// 一个弱密码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakPassword {
    /// 哪一个
    #[serde(flatten)]
    pub entry: CheckupEntry,
    /// 几乎一猜就中（否则只是偏弱）
    pub very_weak: bool,
    /// 原因
    pub reason: WeakReason,
}

/// 用了同一个密码的几个条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReusedPassword {
    /// 至少两个，条目互不相同
    pub entries: Vec<CheckupEntry>,
}

/// `password_checkup` 结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordCheckup {
    /// 查了几个密码
    pub checked: u32,
    /// 没查的高敏感条目数（`include_high` 时是 0）
    pub high_skipped: u32,
    /// 弱密码，最弱的在前
    pub weak: Vec<WeakPassword>,
    /// 重复使用的密码，条目多的在前
    pub reused: Vec<ReusedPassword>,
}

/// `save_login`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveLoginRequest {
    /// 页面网址
    pub url: String,
    /// 用户名
    pub username: String,
    /// 密码
    pub password: SecretString,
    /// 标题（不填 = 用主机名）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 目标分组。新建省略时用默认分组，更新时指定不同分组按移动处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<Uuid>,
    /// 更新已有条目的密码（不填 = 新建）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
}

/// `server_connect`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConnectRequest {
    /// 服务端地址，如 `https://vault.example.com`
    pub server_url: String,
    /// `pw-server init` 打印的一次性初始化码
    pub setup_code: String,
    /// 本设备名（不填 = 主机名）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

/// `backup_config`（字段全空 = 只查看）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupConfigRequest {
    /// 开关自动备份
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// 备份目录
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// 保留份数（≥ 1）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<u32>,
}

/// `channel_config`（字段全空 = 只查看）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelConfigRequest {
    /// 开关命令行渠道
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<bool>,
    /// 开关 MCP 渠道
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<bool>,
}

/// `backup_restore`：恢复到一个空的本地库（本机还没初始化，或已初始化但库是空的）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupRestoreRequest {
    /// 备份文件路径
    pub path: String,
    /// 主密码（本机未初始化时必填）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretString>,
    /// 额外密钥 `A1-…`（本机未初始化时必填）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<SecretString>,
}

/// `init` 的同步模式参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSetup {
    /// 服务端地址
    pub server_url: String,
    /// 一次性初始化码
    pub setup_code: String,
}

/// `init`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitRequest {
    /// 主密码
    pub password: SecretString,
    /// 不填 = 本地模式；填了 = 同步模式
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerSetup>,
    /// 本设备名（不填 = 主机名）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

/// `join`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JoinRequest {
    /// 服务端地址
    pub server_url: String,
    /// 额外密钥 `A1-…`
    pub secret_key: SecretString,
    /// 主密码（批准后用来解锁）
    pub password: SecretString,
    /// 本设备名（不填 = 主机名）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

/// `add_attachment`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddAttachmentRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 本机文件路径（不超过 100 MB）
    pub path: String,
    /// 附件显示名（不填 = 文件名）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `save_attachment`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveAttachmentRequest {
    /// 条目编号
    pub item_id: Uuid,
    /// 附件编号
    pub blob_id: Uuid,
    /// 保存到哪个文件
    pub path: String,
}

// ---------------------------------------------------------------------------
// 响应
// ---------------------------------------------------------------------------

/// 全部响应。JSON 用 `type` 字段区分：`{ "type": "denied", "reason": "timeout", … }`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// 握手结果
    Hello(HelloReply),
    /// 成功，没有内容
    Ok,
    /// 状态（`status`、`server_connect`、`server_disconnect`）
    Status(StatusInfo),
    /// 条目列表（`list`、`search`）
    Items(ItemList),
    /// 条目详情（`get_item`）
    Item(ItemDetail),
    /// 取到的值（`reveal`）
    Revealed(RevealedValues),
    /// 引用解析结果（`resolve_refs`）
    Resolved(ResolvedRefs),
    /// 条目已保存（新建、修改、回收站、恢复、保存登录、加附件）
    ItemSaved(ItemSaved),
    /// 历史版本
    History(HistoryList),
    /// 分组列表
    Groups(GroupList),
    /// 分组已保存
    GroupSaved(GroupSaved),
    /// 模板列表
    Templates(TemplateList),
    /// 验证码
    Totp(TotpValue),
    /// 生成的密码
    Password(GeneratedPassword),
    /// 设备
    Devices(DeviceList),
    /// 访问日志
    Log(LogEntries),
    /// 导入报告
    ImportReport(ImportReport),
    /// 导出结果
    Exported(ExportResult),
    /// 浏览器填充候选
    FillCandidates(FillCandidateList),
    /// 刚提交的登录是否已保存
    LoginCheck(LoginCheck),
    /// 密码体检结论
    PasswordCheckup(PasswordCheckup),
    /// 备份完成
    BackupDone(BackupInfo),
    /// 备份列表
    Backups(BackupListing),
    /// 备份设置
    BackupSettings(BackupSettings),
    /// 本机接入开关
    ChannelSettings(ChannelSettings),
    /// 本机 MCP HTTP 服务设置。
    McpHttpSettings(McpHttpSettings),
    /// 恢复完成
    Restored(RestoreReport),
    /// 初始化完成
    Initialized(InitResult),
    /// 加入进度
    JoinState(JoinState),
    /// 生成的共享邀请。
    ShareInvited(ShareInvited),
    /// 主人的共享分组。
    ShareList(ShareList),
    /// 加入共享进度。
    ShareJoinState(ShareJoinState),
    /// 成员本机尚未完成的加入申请。
    ShareJoins {
        /// 从加密待办恢复的进度。
        joins: Vec<ShareJoinState>,
    },
    /// 同步完成
    Synced(SyncResult),
    /// 应急卡内容
    EmergencyKit(EmergencyKitInfo),
    /// 被拒绝（人拒绝、超时、渠道不允许、条目不是 AI 可读）
    Denied(Denied),
    /// 出错
    Error(LocalError),
}

/// `hello` 的回复。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloReply {
    /// agent 版本
    pub agent_version: String,
    /// agent 的协议版本
    pub protocol_version: u32,
    /// 是否已初始化
    pub initialized: bool,
    /// 是否锁定
    pub locked: bool,
}

/// 状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    /// agent 版本
    pub agent_version: String,
    /// 是否已初始化（没初始化时下面大多为空）
    pub initialized: bool,
    /// 是否锁定
    pub locked: bool,
    /// 当前模式（未初始化为空）
    #[serde(default)]
    pub mode: Option<Mode>,
    /// 账户编号
    #[serde(default)]
    pub account_id: Option<Uuid>,
    /// 本设备编号（本地模式下是本机生成的）
    #[serde(default)]
    pub device_id: Option<Uuid>,
    /// 本设备名
    #[serde(default)]
    pub device_name: Option<String>,
    /// 服务端地址（只同步模式）
    #[serde(default)]
    pub server_url: Option<String>,
    /// 上次成功同步时间（只同步模式）
    #[serde(default)]
    pub last_sync_at: Option<DateTime<Utc>>,
    /// 最近一次同步错误
    #[serde(default)]
    pub sync_error: Option<String>,
    /// 还没推上去的修改数（只同步模式）
    #[serde(default)]
    pub pending_changes: u64,
    /// 上次成功备份时间
    #[serde(default)]
    pub last_backup_at: Option<DateTime<Utc>>,
    /// 最近一次备份错误
    #[serde(default)]
    pub backup_error: Option<String>,
    /// SSH 代理状态（旧版或尚未尝试启动时可为空）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_agent: Option<SshAgentStatus>,
    /// 本机接入开关（旧版 agent 没有这一项 = 都开着）
    #[serde(default)]
    pub channels: ChannelSettings,
    /// 旧版 agent 不报告 HTTP 状态。
    #[serde(default)]
    pub mcp_http: Option<McpHttpStatus>,
    /// 已加入的共享分组，锁定时省略。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_groups: Vec<SharedGroupStatus>,
}

/// 本机 MCP HTTP 默认端口。
pub const MCP_HTTP_PORT: u16 = 7865;

/// 字段全空时仅查询。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpHttpConfigRequest {
    /// 显式允许 HTTP 调用 run。
    pub allow_run: Option<bool>,
    /// HTTP 开关。
    pub enabled: Option<bool>,
    /// 本机端口（1024–65535）。
    pub port: Option<u16>,
    /// 立即作废旧令牌。
    pub rotate_token: Option<bool>,
}

/// agent 经标准输入传给托管子进程的首帧，仅供这两个进程使用。
#[derive(Serialize, Deserialize)]
pub struct McpHttpStartup {
    /// 客户端访问令牌。
    pub token: SecretString,
    /// 本次启动的握手凭据。
    pub credential: SecretString,
    /// 是否注册 run。
    pub allow_run: bool,
}

/// 不含凭据的状态摘要。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpHttpStatus {
    /// HTTP 能否执行命令，默认关闭。
    #[serde(default)]
    pub allow_run: bool,
    /// HTTP 开关。
    pub enabled: bool,
    /// 已成功监听。
    pub running: bool,
    /// 本机端口。
    pub port: u16,
}

/// 仅供桌面设置页使用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpHttpSettings {
    /// HTTP 能否执行命令，默认关闭。
    #[serde(default)]
    pub allow_run: bool,
    /// HTTP 开关。
    pub enabled: bool,
    /// 本机端口。
    pub port: u16,
    /// 已成功监听。
    pub running: bool,
    /// 本机接入地址。
    pub url: String,
    /// 锁定时不返回。
    pub token: Option<SecretString>,
    /// 最近一次失败原因。
    pub error: Option<String>,
}

/// 本机接入开关（每台设备各自设置，不同步）。关掉的渠道只能查状态、锁定、唤起桌面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSettings {
    /// 命令行（`pw` 命令）
    pub cli: bool,
    /// MCP（`pw mcp`）
    pub mcp: bool,
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            cli: true,
            mcp: true,
        }
    }
}

impl ChannelSettings {
    /// 这个渠道是否开着（只有命令行和 MCP 能关）。
    pub fn allows(&self, channel: Channel) -> bool {
        match channel {
            Channel::Cli => self.cli,
            Channel::Mcp => self.mcp,
            _ => true,
        }
    }
}

/// SSH 代理状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshAgentStatus {
    /// 是否在监听
    pub running: bool,
    /// 监听地址（Windows 管道名 / Linux socket 路径，可直接用作 `SSH_AUTH_SOCK`）
    pub address: String,
    /// 本次启动是否配置了 RSA/SHA-1 兼容。旧版状态没有此字段。
    #[serde(default)]
    pub allow_rsa_sha1: bool,
    /// 没能启动的原因（如管道被 1Password 或 Windows ssh-agent 服务占用）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 字段的元信息（不含值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMeta {
    /// 字段编号
    pub id: String,
    /// 显示名
    pub label: String,
    /// 类型
    pub kind: FieldKind,
}

/// 附件的元信息（不含钥匙）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    /// 附件编号
    pub blob_id: Uuid,
    /// 文件名
    pub name: String,
    /// 大小
    pub size: u64,
}

/// 条目摘要（不含任何字段值、不含备注）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSummary {
    /// 条目编号
    pub id: Uuid,
    /// 分组编号
    pub group_id: Uuid,
    /// 分组名
    pub group_name: String,
    /// 当前版本
    pub version: u64,
    /// 模板编号
    pub template: String,
    /// 标题
    pub title: String,
    /// 网址
    #[serde(default)]
    pub urls: Vec<String>,
    /// 标签
    #[serde(default)]
    pub tags: Vec<String>,
    /// 字段（只有元信息）
    #[serde(default)]
    pub fields: Vec<FieldMeta>,
    /// 敏感度
    pub sensitivity: Sensitivity,
    /// AI 可读
    pub ai_readable: bool,
    /// 有没有一次性验证码字段
    #[serde(default)]
    pub has_totp: bool,
    /// 附件个数
    #[serde(default)]
    pub attachment_count: u32,
    /// 最后修改时间
    pub updated_at: DateTime<Utc>,
    /// 是否在回收站
    #[serde(default)]
    pub trashed: bool,
}

/// `list` / `search` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemList {
    /// 条目
    pub items: Vec<ItemSummary>,
}

/// `get_item` 结果（不含字段值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDetail {
    /// 摘要部分
    #[serde(flatten)]
    pub summary: ItemSummary,
    /// 备注
    #[serde(default)]
    pub notes: String,
    /// 附件
    #[serde(default)]
    pub attachments: Vec<AttachmentMeta>,
    /// 创建时间
    pub created_at: DateTime<Utc>,
    /// 最后修改的设备
    pub updated_by_device: Uuid,
}

/// 一个取到的字段值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevealedField {
    /// 字段编号
    pub field_id: String,
    /// 显示名
    pub label: String,
    /// 类型
    pub kind: FieldKind,
    /// 值
    pub value: SecretString,
}

/// `reveal` 结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevealedValues {
    /// 条目编号
    pub item_id: Uuid,
    /// 版本
    pub version: u64,
    /// 值
    pub fields: Vec<RevealedField>,
}

/// 一个解析好的引用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRef {
    /// 原样的引用文本
    pub reference: String,
    /// 条目编号
    pub item_id: Uuid,
    /// 字段编号
    pub field_id: String,
    /// 值
    pub value: SecretString,
}

/// `resolve_refs` 结果（顺序和请求一致）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRefs {
    /// 结果
    pub values: Vec<ResolvedRef>,
}

/// 条目已保存。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSaved {
    /// 条目编号
    pub item_id: Uuid,
    /// 所属分组
    pub group_id: Uuid,
    /// 新版本号
    pub version: u64,
}

/// 一个历史版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// 版本号
    pub version: u64,
    /// 这个版本的标题
    pub title: String,
    /// 条目里记的修改时间
    pub updated_at: DateTime<Utc>,
    /// 共享版本取服务端认证的写入者编号，私人版本取条目里的修改设备
    pub updated_by_device: Uuid,
    /// 设备名（认得出时）
    #[serde(default)]
    pub device_name: Option<String>,
    /// 这个版本是否在回收站
    pub trashed: bool,
}

/// `history` 结果（新的在前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryList {
    /// 条目编号
    pub item_id: Uuid,
    /// 版本
    pub versions: Vec<HistoryEntry>,
}

/// 分组摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSummary {
    /// 分组编号
    pub id: Uuid,
    /// 名称
    pub name: String,
    /// 图标
    #[serde(default)]
    pub icon: String,
    /// 默认敏感度
    pub default_sensitivity: Sensitivity,
    /// 条目数（不含回收站）
    pub item_count: u32,
    /// 当前版本
    pub version: u64,
    /// 新建条目没指定分组时放进这个分组
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// 只在别人共享给我的分组上出现。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_from: Option<SharedFrom>,
}

/// `list_groups` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupList {
    /// 分组
    pub groups: Vec<GroupSummary>,
}

/// 分组已保存。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSaved {
    /// 分组编号
    pub group_id: Uuid,
    /// 新版本号
    pub version: u64,
}

/// `templates` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateList {
    /// 模板
    pub templates: Vec<Template>,
    /// 用户模板文件路径（编辑用）
    #[serde(default)]
    pub user_file: Option<String>,
}

/// `totp` 结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TotpValue {
    /// 验证码
    pub code: SecretString,
    /// 本周期还剩几秒
    pub remaining_secs: u64,
    /// 周期
    pub period: u64,
}

/// `generate_password` 结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedPassword {
    /// 密码
    pub value: SecretString,
}

/// `devices` 结果（本地模式下都是空的）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    /// 设备
    pub devices: Vec<DeviceSummary>,
    /// 待批准的加入请求
    #[serde(default)]
    pub pending: Vec<PendingEnrollment>,
}

/// 访问日志里的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogAction {
    /// 读取明文（显示、复制、填充、注入）
    Read,
    /// 取验证码
    Totp,
    /// SSH 签名
    SshSign,
    /// 新建
    Create,
    /// 修改
    Update,
    /// 放进回收站
    Trash,
    /// 恢复 / 回滚
    Restore,
    /// 彻底删除
    Purge,
    /// 解锁
    Unlock,
    /// 锁定
    Lock,
    /// 导入
    Import,
    /// 导出 / 备份
    Export,
    /// 改主密码
    ChangePassword,
    /// 取应急卡
    EmergencyKit,
    /// 设备批准 / 作废 / 切换模式等管理操作
    Admin,
}

/// 访问日志里的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogOutcome {
    /// 放行（不需要确认）
    Allowed,
    /// 人确认后放行
    Confirmed,
    /// 拒绝
    Denied,
    /// 出错
    Failed,
}

/// 一条访问日志（只有元数据，不含任何值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// 时间
    pub time: DateTime<Utc>,
    /// 渠道
    pub channel: Channel,
    /// 对方进程号（agent 自己取的）
    #[serde(default)]
    pub pid: Option<u32>,
    /// 对方程序路径（agent 自己取的）
    #[serde(default)]
    pub exe_path: Option<String>,
    /// 动作
    pub action: LogAction,
    /// 条目
    #[serde(default)]
    pub item_id: Option<Uuid>,
    /// 条目标题（记录当时的）
    #[serde(default)]
    pub item_title: Option<String>,
    /// 字段
    #[serde(default)]
    pub field_ids: Vec<String>,
    /// 结果
    pub outcome: LogOutcome,
    /// 补充说明（如用途、拒绝原因）
    #[serde(default)]
    pub detail: Option<String>,
}

/// `log` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntries {
    /// 日志（新的在前）
    pub entries: Vec<LogEntry>,
}

/// 一个导入的保险库。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedVault {
    /// 1Password 里的保险库名
    pub name: String,
    /// 对应的分组编号
    pub group_id: Uuid,
    /// 导入的条目数
    pub items: u32,
}

/// `import_1pux` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// 每个保险库的条目数
    pub vaults: Vec<ImportedVault>,
    /// 附件数
    pub attachments: u32,
    /// 不认识的类型转成安全笔记的条目数
    pub converted_to_note: u32,
    /// 警告（不含任何值）
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// `export` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResult {
    /// 输出文件
    pub path: String,
    /// 记录数
    pub records: u64,
    /// 附件数
    pub blobs: u64,
    /// 文件大小
    pub bytes: u64,
}

/// 网址匹配程度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlMatch {
    /// 主机名完全相同
    ExactHost,
    /// 注册域名（eTLD+1）相同
    RegistrableDomain,
}

/// 一个填充候选。用户名不算机密，直接给出；密码要另发 `reveal`（purpose = fill）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillCandidate {
    /// 条目编号
    pub item_id: Uuid,
    /// 分组编号
    pub group_id: Uuid,
    /// 标题
    pub title: String,
    /// 用户名
    #[serde(default)]
    pub username: Option<String>,
    /// 用户名字段编号
    #[serde(default)]
    pub username_field_id: Option<String>,
    /// 密码字段编号
    #[serde(default)]
    pub password_field_id: Option<String>,
    /// 验证码字段编号
    #[serde(default)]
    pub totp_field_id: Option<String>,
    /// 匹配程度
    pub match_kind: UrlMatch,
    /// 主机名和端口都与页面相同（没写端口按协议默认端口算，80 和 443 视为相同）
    #[serde(default)]
    pub same_port: bool,
    /// 匹配上的那个网址的“主机名[:端口]”，用来区分同一主机上的不同系统
    #[serde(default)]
    pub site: String,
    /// 条目里明确存了同主机的 `http://` 网址；页面是未加密的 HTTP 时，只有它为真才能填密码
    #[serde(default)]
    pub http_ok: bool,
    /// 敏感度（高敏感的填充会弹确认）
    pub sensitivity: Sensitivity,
}

/// `fill_candidates` 结果（先主机名和端口都相同，再主机名相同，最后注册域名相同）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillCandidateList {
    /// 候选
    pub candidates: Vec<FillCandidate>,
}

/// 一份备份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    /// 文件路径
    pub path: String,
    /// 备份时间
    pub created_at: DateTime<Utc>,
    /// 文件大小
    pub bytes: u64,
}

/// 备份设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSettings {
    /// 是否开启自动备份
    pub enabled: bool,
    /// 备份目录
    pub dir: String,
    /// 保留份数
    pub keep: u32,
    /// 上次成功备份时间
    #[serde(default)]
    pub last_backup_at: Option<DateTime<Utc>>,
}

/// `backup_list` 结果（新的在前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupListing {
    /// 当前设置
    pub settings: BackupSettings,
    /// 备份
    pub backups: Vec<BackupInfo>,
}

/// `backup_restore` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreReport {
    /// 账户编号
    pub account_id: Uuid,
    /// 恢复的记录数
    pub records: u64,
    /// 恢复的附件数
    pub blobs: u64,
}

/// `init` 结果。额外密钥只在这里出现一次，请立即生成应急卡。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitResult {
    /// 账户编号
    pub account_id: Uuid,
    /// 本设备编号
    pub device_id: Uuid,
    /// 模式
    pub mode: Mode,
    /// 额外密钥（显示格式 `A1-…`）
    pub secret_key: SecretString,
}

/// 加入进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinProgress {
    /// 等待批准
    Pending,
    /// 已批准并完成解锁、首次同步
    Approved,
    /// 被拒绝
    Rejected,
    /// 过期
    Expired,
    /// 没有进行中的加入
    None,
}

/// `join` / `join_status` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinState {
    /// 进度
    pub status: JoinProgress,
    /// 配对码（等待批准时显示给用户）
    #[serde(default)]
    pub pairing_code: Option<String>,
    /// 过期时间
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `sync` 结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncResult {
    /// 拉下来的版本数
    pub pulled: u64,
    /// 推上去的版本数
    pub pushed: u64,
    /// 完成时间
    pub at: DateTime<Utc>,
}

/// 应急卡内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmergencyKitInfo {
    /// 账户编号
    pub account_id: Uuid,
    /// 额外密钥（显示格式）
    pub secret_key: SecretString,
    /// 模式
    pub mode: Mode,
    /// 服务端地址（同步模式）
    #[serde(default)]
    pub server_url: Option<String>,
}

/// 拒绝原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeniedReason {
    /// 用户点了拒绝
    UserRejected,
    /// 60 秒内没确认
    Timeout,
    /// 这个渠道不允许这个操作（如 MCP 删除、改敏感度）
    ChannelNotAllowed,
    /// MCP 读取不是“AI 可读”的条目
    NotAiReadable,
    /// 共享分组只读
    ShareReadOnly,
    /// 只有分组主人能做
    OwnerRequired,
    /// 这个渠道已在桌面程序里关闭
    ChannelDisabled,
}

/// `denied` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Denied {
    /// 原因
    pub reason: DeniedReason,
    /// 给人看的说明
    #[serde(default)]
    pub message: String,
}

/// 错误码。不认识的错误码保留原样。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocalErrorCode {
    /// 第一条不是 hello、协议版本不兼容、消息格式不对
    Protocol,
    /// 请求参数不对
    InvalidRequest,
    /// 还没初始化
    NotInitialized,
    /// 已经初始化过
    AlreadyInitialized,
    /// 已锁定，请先解锁
    Locked,
    /// 解锁失败（主密码或额外密钥不对，不区分）
    UnlockFailed,
    /// 找不到
    NotFound,
    /// 引用有歧义
    Ambiguous,
    /// 版本冲突（`update_item` 的 `base_version` 不是最新）
    Conflict,
    /// 钥匙包已升级，需重新解锁
    ReunlockRequired,
    /// 部分主人设备需要升级或作废
    DevicesOutdated,
    /// 换钥匙期间暂停写入
    GroupRotating,
    /// 目标已复制，原条目尚未回收
    MoveIncomplete,
    /// 有条目解不开，换钥匙已暂停
    RotationBlocked,
    /// 当前模式不支持（如本地模式下 `join`、`devices`）
    WrongMode,
    /// 连不上服务端
    ServerUnreachable,
    /// 服务端返回错误
    ServerError,
    /// 本设备令牌已被作废
    TokenRevoked,
    /// 服务端给的版本比本地见过的旧，可能被回滚
    RollbackDetected,
    /// 读写本机文件出错
    Io,
    /// 内部错误
    Internal,
    /// 其他
    Other(String),
}

impl LocalErrorCode {
    /// JSON 写法。
    pub fn as_str(&self) -> &str {
        match self {
            LocalErrorCode::Protocol => "protocol",
            LocalErrorCode::InvalidRequest => "invalid_request",
            LocalErrorCode::NotInitialized => "not_initialized",
            LocalErrorCode::AlreadyInitialized => "already_initialized",
            LocalErrorCode::Locked => "locked",
            LocalErrorCode::UnlockFailed => "unlock_failed",
            LocalErrorCode::NotFound => "not_found",
            LocalErrorCode::ReunlockRequired => "reunlock_required",
            LocalErrorCode::DevicesOutdated => "devices_outdated",
            LocalErrorCode::GroupRotating => "group_rotating",
            LocalErrorCode::MoveIncomplete => "move_incomplete",
            LocalErrorCode::RotationBlocked => "rotation_blocked",
            LocalErrorCode::Ambiguous => "ambiguous",
            LocalErrorCode::Conflict => "conflict",
            LocalErrorCode::WrongMode => "wrong_mode",
            LocalErrorCode::ServerUnreachable => "server_unreachable",
            LocalErrorCode::ServerError => "server_error",
            LocalErrorCode::TokenRevoked => "token_revoked",
            LocalErrorCode::RollbackDetected => "rollback_detected",
            LocalErrorCode::Io => "io",
            LocalErrorCode::Internal => "internal",
            LocalErrorCode::Other(s) => s,
        }
    }

    /// 由字符串解析。
    pub fn parse(s: &str) -> Self {
        match s {
            "protocol" => LocalErrorCode::Protocol,
            "invalid_request" => LocalErrorCode::InvalidRequest,
            "not_initialized" => LocalErrorCode::NotInitialized,
            "already_initialized" => LocalErrorCode::AlreadyInitialized,
            "locked" => LocalErrorCode::Locked,
            "unlock_failed" => LocalErrorCode::UnlockFailed,
            "not_found" => LocalErrorCode::NotFound,
            "reunlock_required" => LocalErrorCode::ReunlockRequired,
            "devices_outdated" => LocalErrorCode::DevicesOutdated,
            "group_rotating" => LocalErrorCode::GroupRotating,
            "move_incomplete" => LocalErrorCode::MoveIncomplete,
            "rotation_blocked" => LocalErrorCode::RotationBlocked,
            "ambiguous" => LocalErrorCode::Ambiguous,
            "conflict" => LocalErrorCode::Conflict,
            "wrong_mode" => LocalErrorCode::WrongMode,
            "server_unreachable" => LocalErrorCode::ServerUnreachable,
            "server_error" => LocalErrorCode::ServerError,
            "token_revoked" => LocalErrorCode::TokenRevoked,
            "rollback_detected" => LocalErrorCode::RollbackDetected,
            "io" => LocalErrorCode::Io,
            "internal" => LocalErrorCode::Internal,
            other => LocalErrorCode::Other(other.to_string()),
        }
    }
}

impl Serialize for LocalErrorCode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LocalErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(LocalErrorCode::parse(&String::deserialize(d)?))
    }
}

/// `error` 响应。`message` 里不得出现任何密钥值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalError {
    /// 错误码
    pub code: LocalErrorCode,
    /// 给人看的说明
    #[serde(default)]
    pub message: String,
    /// devices_outdated 时列出需升级或作废的主人设备。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceSummary>,
}

impl LocalError {
    /// 构造。
    pub fn new(code: LocalErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            devices: Vec::new(),
        }
    }
}

impl std::fmt::Display for LocalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for LocalError {}

/// 把 pw-core 的错误映射成本机通道错误。
impl From<&pw_core::Error> for LocalError {
    fn from(e: &pw_core::Error) -> Self {
        use pw_core::Error as E;
        let code = match e {
            E::UnlockFailed => LocalErrorCode::UnlockFailed,
            E::NotFound { .. } => LocalErrorCode::NotFound,
            E::Ambiguous { .. } => LocalErrorCode::Ambiguous,
            E::Version(_) => LocalErrorCode::RollbackDetected,
            E::InvalidReference(_)
            | E::Patch(_)
            | E::PasswordPolicy(_)
            | E::Totp(_)
            | E::Template(_)
            | E::SecretKeyFormat(_)
            | E::AttachmentTooLarge
            | E::Export(_) => LocalErrorCode::InvalidRequest,
            _ => LocalErrorCode::Internal,
        };
        LocalError::new(code, e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_json_shapes() {
        let m = ClientMessage {
            mcp_http_client: None,
            id: 7,
            request: Request::Hello(Hello {
                mcp_http_credential: None,
                channel: Channel::Mcp,
                client_version: "0.1.0".into(),
                protocol_version: 1,
            }),
        };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"id":7,"request":{"type":"hello","channel":"mcp","client_version":"0.1.0","protocol_version":1}})
        );
        let s: ClientMessage =
            serde_json::from_value(json!({"id":1,"request":{"type":"status"}})).unwrap();
        assert_eq!(s.request, Request::Status);
        let imp: Request =
            serde_json::from_value(json!({"type":"import_1pux","path":"x.1pux"})).unwrap();
        assert_eq!(imp.name(), "import_1pux");
        let g: Request =
            serde_json::from_value(json!({"type":"generate_password","length":8})).unwrap();
        match g {
            Request::GeneratePassword(p) => assert_eq!(p.length, 8),
            _ => panic!(),
        }
        let t: Request =
            serde_json::from_value(json!({"type":"totp","target":{"reference":"pw://a/b/c"}}))
                .unwrap();
        assert!(matches!(
            t,
            Request::Totp(TotpRequest {
                target: FieldTarget::Reference { .. }
            })
        ));
        let t: Request = serde_json::from_value(
            json!({"type":"totp","target":{"item_id":"11111111-1111-4111-8111-111111111111"}}),
        )
        .unwrap();
        assert!(matches!(
            t,
            Request::Totp(TotpRequest {
                target: FieldTarget::Id { field_id: None, .. }
            })
        ));
    }

    #[test]
    fn response_json_shapes() {
        let d = AgentMessage {
            id: 3,
            response: Response::Denied(Denied {
                reason: DeniedReason::Timeout,
                message: "60 秒内没有确认".into(),
            }),
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["response"]["type"], "denied");
        assert_eq!(v["response"]["reason"], "timeout");
        let ok: AgentMessage =
            serde_json::from_value(json!({"id":1,"response":{"type":"ok"}})).unwrap();
        assert_eq!(ok.response, Response::Ok);
        let e: Response =
            serde_json::from_value(json!({"type":"error","code":"locked","message":"请先解锁"}))
                .unwrap();
        assert_eq!(
            e,
            Response::Error(LocalError::new(LocalErrorCode::Locked, "请先解锁"))
        );
    }

    #[test]
    fn legacy_ssh_status_decodes_without_sha1_field() {
        let status: SshAgentStatus = serde_json::from_value(json!({
            "running": true, "address": "test.sock"
        }))
        .unwrap();
        assert!(!status.allow_rsa_sha1);
    }

    #[test]
    fn mcp_http_wire_format() {
        let hello: Request = serde_json::from_value(json!({"type":"hello","channel":"mcp","client_version":"test","mcp_http_credential":"fake-once"})).unwrap();
        assert!(!format!("{hello:?}").contains("fake-once"));
        assert!(matches!(
            hello,
            Request::Hello(Hello {
                mcp_http_credential: Some(_),
                ..
            })
        ));
        let req: Request = serde_json::from_value(json!({"type":"mcp_http_config"})).unwrap();
        assert_eq!(req, Request::McpHttpConfig(Default::default()));
        assert!(req.works_while_locked());
        assert_eq!(serde_json::to_value(&req).unwrap()["type"], req.name());
        let wire = json!({"type":"mcp_http_config","enabled":true,"port":1024,"rotate_token":true,"allow_run":true});
        let command: Request = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(command).unwrap(), wire);
        assert!(
            serde_json::from_value::<Request>(json!({"type":"mcp_http_config","port":65536}))
                .is_err()
        );
        let reply = Response::McpHttpSettings(McpHttpSettings {
            allow_run: true,
            enabled: true,
            running: false,
            port: 7865,
            url: "http://127.0.0.1:7865/mcp".into(),
            token: Some("test-http-secret".into()),
            error: None,
        });
        assert!(!format!("{reply:?}").contains("test-http-secret"));
        let v = serde_json::to_value(&reply).unwrap();
        assert_eq!(v["type"], "mcp_http_settings");
        assert_eq!(v["allow_run"], true);
        let mut legacy = v.clone();
        legacy.as_object_mut().unwrap().remove("allow_run");
        assert!(
            matches!(serde_json::from_value::<Response>(legacy).unwrap(),Response::McpHttpSettings(s) if !s.allow_run)
        );
        assert_eq!(serde_json::from_value::<Response>(v).unwrap(), reply);
    }

    #[test]
    fn status_has_mode_and_times() {
        let s = StatusInfo {
            agent_version: "0.1.0".into(),
            initialized: true,
            locked: false,
            mode: Some(Mode::Local),
            account_id: Some(Uuid::nil()),
            device_id: Some(Uuid::nil()),
            device_name: Some("pc".into()),
            server_url: None,
            last_sync_at: None,
            sync_error: None,
            pending_changes: 0,
            last_backup_at: Some("2026-12-14T08:00:00Z".parse().unwrap()),
            backup_error: None,
            ssh_agent: None,
            channels: Default::default(),
            shared_groups: vec![],
            mcp_http: Some(McpHttpStatus {
                allow_run: false,
                enabled: true,
                port: 7865,
                running: true,
            }),
        };
        let v = serde_json::to_value(Response::Status(s.clone())).unwrap();
        assert_eq!(
            serde_json::from_value::<Response>(v.clone()).unwrap(),
            Response::Status(s)
        );
        assert_eq!(v["type"], "status");
        assert_eq!(v["mode"], "local");
        assert_eq!(v["last_backup_at"], "2026-12-14T08:00:00Z");
        assert!(v["last_sync_at"].is_null());
        // 未初始化时大多数字段可以省略
        let min: StatusInfo = serde_json::from_value(
            json!({"agent_version":"0.1.0","initialized":false,"locked":true}),
        )
        .unwrap();
        assert_eq!(min.mode, None);
        assert_eq!(min.mcp_http, None);
    }

    #[test]
    fn secrets_hidden_in_debug() {
        let r = Request::Unlock(UnlockRequest {
            password: "fake-master".into(),
        });
        assert!(!format!("{r:?}").contains("fake-master"));
        let v = Response::Revealed(RevealedValues {
            item_id: Uuid::nil(),
            version: 1,
            fields: vec![RevealedField {
                field_id: "f_1".into(),
                label: "密码".into(),
                kind: FieldKind::Password,
                value: "fake-value".into(),
            }],
        });
        assert!(!format!("{v:?}").contains("fake-value"));
        // 但 JSON 里有（要传给客户端）
        assert!(serde_json::to_string(&v).unwrap().contains("fake-value"));
    }

    #[test]
    fn item_detail_flattens_summary() {
        let summary = ItemSummary {
            id: Uuid::nil(),
            group_id: Uuid::nil(),
            group_name: "个人".into(),
            version: 2,
            template: "login".into(),
            title: "GitHub".into(),
            urls: vec![],
            tags: vec![],
            fields: vec![FieldMeta {
                id: "f_1".into(),
                label: "密码".into(),
                kind: FieldKind::Password,
            }],
            sensitivity: Sensitivity::Normal,
            ai_readable: false,
            has_totp: false,
            attachment_count: 0,
            updated_at: "2026-12-14T08:00:00Z".parse().unwrap(),
            trashed: false,
        };
        let d = ItemDetail {
            summary,
            notes: String::new(),
            attachments: vec![],
            created_at: "2026-12-14T08:00:00Z".parse().unwrap(),
            updated_by_device: Uuid::nil(),
        };
        let v = serde_json::to_value(Response::Item(d.clone())).unwrap();
        assert_eq!(v["title"], "GitHub");
        assert!(v.get("summary").is_none());
        assert!(v["fields"][0].get("value").is_none());
        let back: Response = serde_json::from_value(v).unwrap();
        assert_eq!(back, Response::Item(d));
    }

    #[test]
    fn locked_whitelist() {
        assert!(Request::Status.works_while_locked());
        assert!(!Request::ListGroups.works_while_locked());
    }

    #[test]
    fn core_error_mapping() {
        let e = pw_core::Error::UnlockFailed;
        assert_eq!(LocalError::from(&e).code, LocalErrorCode::UnlockFailed);
        let e = pw_core::Error::Ambiguous {
            what: pw_core::RefPart::Item,
            name: "x".into(),
            count: 2,
        };
        assert_eq!(LocalError::from(&e).code, LocalErrorCode::Ambiguous);
    }
}
