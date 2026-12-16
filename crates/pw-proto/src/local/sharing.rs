//! 分组共享本机消息。只供解锁后的桌面和命令行使用。
use crate::api::{ShareMember, ShareRole};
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
    /// 六位核对码，保留开头的零。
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

/// 已经在 agent 验过的申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharePending {
    /// 申请人。
    pub member_id: Uuid,
    /// 昵称。
    pub member_name: String,
    /// 邀请权限。
    pub role: ShareRole,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
    /// 六位核对码。
    pub code: SecretString,
}

/// 主人的共享窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGroup {
    /// 分组。
    pub group_id: Uuid,
    /// 是否正在换钥匙。
    pub rotating: bool,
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
}

/// 先预览，用户接受时沿用同一对公钥和核对码。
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
}

/// 加入进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareJoinStatus {
    /// 等用户接受。
    Preview,
    /// 等主人批准或首次拉取。
    Pending,
    /// 已验签并保存连接。
    Approved,
    /// 主人拒绝。
    Rejected,
    /// 邀请已过期。
    Expired,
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
    pub status: ShareJoinStatus,
    /// 主人名称。
    pub owner_name: String,
    /// 邀请时的分组名称。
    pub group_name: String,
    /// 邀请权限。
    pub role: ShareRole,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
    /// 预览和等待时的六位核对码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<SecretString>,
    /// 加入成功后保存的连接编号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_id: Option<Uuid>,
}

/// 主动退出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareLeaveRequest {
    /// 连接编号。
    pub link_id: Uuid,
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
    /// 上次成功同步时间。
    pub last_sync_at: Option<DateTime<Utc>>,
    /// 此连接最近的错误码。
    pub error: Option<super::LocalErrorCode>,
}
