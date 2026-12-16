//! 分组共享本机消息。只供解锁后的桌面和命令行使用。
use crate::api::{ShareMember, ShareRole, UnclaimedInvite};
use pw_core::chrono::{DateTime, Utc};
use pw_core::model::SecretString;
use pw_core::uuid::Uuid;
use serde::{Deserialize, Serialize};

/// 创建邀请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInviteRequest {
    /// 分组。
    pub group_id: Uuid,
    /// 权限。
    pub role: ShareRole,
    /// 主人给成员看的名字。
    pub owner_name: String,
    /// 首次升级钥匙包时需要当前主密码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_password: Option<SecretString>,
}

/// 撤回尚未领取的邀请。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInviteCancelRequest {
    /// 主人的分组。
    pub group_id: Uuid,
    /// 邀请编号。
    pub inv: Uuid,
}

/// 只返回一次的邀请链接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInvited {
    /// 完整链接，含暗号。
    pub url: SecretString,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
}

/// 拒绝或移除的对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareMemberRequest {
    /// 主人的分组。
    pub group_id: Uuid,
    /// 成员。
    pub member_id: Uuid,
}

/// 批准前再次核对具体申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareApproveRequest {
    /// 主人的分组。
    pub group_id: Uuid,
    /// 申请人。
    pub member_id: Uuid,
    /// 主人手动输入的六位核对码，保留开头的零。
    pub code: SecretString,
}

/// 修改已有成员的权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareSetRoleRequest {
    /// 主人的分组。
    pub group_id: Uuid,
    /// 成员。
    pub member_id: Uuid,
    /// 新权限。
    pub role: ShareRole,
}

/// 已验证申请的操作限制。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingStatus {
    /// 尚未完成公布。
    WaitingReveal,
    /// 可以输入核对码。
    Ready,
    /// 连续错五次，只能拒绝。
    RejectOnly,
}

/// 已经在 agent 验过的申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharePending {
    /// 可执行的操作。
    pub status: PendingStatus,
    /// 申请人。
    pub member_id: Uuid,
    /// 昵称。
    pub member_name: String,
    /// 邀请权限。
    pub role: ShareRole,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
}

/// 主人的共享窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGroup {
    /// 分组。
    pub group_id: Uuid,
    /// 换钥匙任务，空表示未冻结。
    pub rotation_id: Option<Uuid>,
    /// 本机解不开的条目。
    pub blocked_item_id: Option<Uuid>,
    /// 尚未领取的邀请。
    pub invites: Vec<UnclaimedInvite>,
    /// 缺少本机邀请记录，等同步后再核验申请。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaiting_invites: Vec<Uuid>,
    /// 无本机历史时待确认的收件人。空名单也需确认，字段缺省表示不用确认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_recipients: Option<Vec<ShareMember>>,
    /// 已批准过的成员。
    pub members: Vec<ShareMember>,
    /// 待批准的申请。
    pub pending: Vec<SharePending>,
}

/// 主人的共享分组清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareList {
    /// 按分组列出。
    pub groups: Vec<ShareGroup>,
    /// 本账户是否已启用分组共享（有主人签名钥匙）。`false` 时首次 `share_invite` 必须带当前主密码，
    /// 桌面据此一开始就显示密码框。旧版 agent 不带这个字段，按 `false` 解析。
    #[serde(default)]
    pub sharing_enabled: bool,
}

/// 只作用于本机对指定任务的尝试。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRotationRequest {
    /// 分组。
    pub group_id: Uuid,
    /// 当前任务。
    pub rotation_id: Uuid,
    /// 中止或重试。
    pub action: RotationAction,
}

/// 换钥匙遇阻时的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationAction {
    /// 丢弃本机批次。
    Abort,
    /// 重新拉取后开新批次。
    Retry,
}

/// 先预览名片，用户接受后才提交申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ShareJoinRequest {
    /// 只读取邀请名片。
    Preview {
        /// 含暗号的链接。
        url: SecretString,
        /// 成员昵称。
        member_name: String,
    },
    /// 提交预览过的申请。
    Accept {
        /// 预览返回的本机编号。
        join_id: Uuid,
    },
    /// 取消待批准的申请。
    Cancel {
        /// 本机申请编号。
        join_id: Uuid,
    },
}

/// 只有核对承诺和公布签名后才有核对码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ShareJoinStatus {
    /// 等用户接受。
    Preview {},
    /// 待办已落盘，尚未确认服务器收下申请。
    Submitting {},
    /// 等主人上线公布随机数。
    WaitingOwner {},
    /// 已占用邀请，等主人批准。
    Pending {
        /// 保留前导零。
        code: SecretString,
    },
    /// 已验签并保存连接。
    Approved {
        /// 本机连接编号。
        link_id: Uuid,
    },
    /// 主人拒绝。
    Rejected {},
    /// 邀请已过期。
    Expired {},
    /// 邀请已被别人占用。
    Failed {},
    /// 成员已取消。
    Cancelled {},
}

/// 查看一条加入申请。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareJoinStatusRequest {
    /// 本机申请编号。
    pub join_id: Uuid,
}

/// 加入共享的进度与名片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareJoinState {
    /// 本机申请编号。
    pub join_id: Uuid,
    /// 进度。
    #[serde(flatten)]
    pub status: ShareJoinStatus,
    /// 主人名称。
    pub owner_name: String,
    /// 邀请时的分组名称。
    pub group_name: String,
    /// 邀请权限。
    pub role: ShareRole,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
}

/// 主动退出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareLeaveRequest {
    /// 连接编号。
    pub link_id: Uuid,
    /// 本机确认后直接退出，不请求主人服务器。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_local: bool,
}

/// 成员侧分组来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFrom {
    /// 本机连接编号。
    pub link_id: Uuid,
    /// 主人名称。
    pub owner_name: String,
    /// 最近验证的权限。
    pub role: ShareRole,
    /// 是否正在换钥匙。
    pub rotating: bool,
}

/// 共享连接状态，与主库同步状态分开。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedGroupStatus {
    /// 分组编号。
    pub group_id: Uuid,
    /// 连接编号。
    pub link_id: Uuid,
    /// 最近验证的权限。
    pub role: ShareRole,
    /// 是否正在换钥匙。
    pub rotating: bool,
    /// 自己的服务器不支持共享，连接只存本机。
    #[serde(default)]
    pub local_only: bool,
    /// 上次成功同步时间。
    pub last_sync_at: Option<DateTime<Utc>>,
    /// 此连接最近的错误码。
    pub error: Option<super::LocalErrorCode>,
}
