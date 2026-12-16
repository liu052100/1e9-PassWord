//! 分组共享 HTTP 消息，见《服务端接口》§8。
use super::{ChangesResponse, PutVersionRequest};
use pw_core::chrono::{DateTime, Utc};
use pw_core::encoding::{base64url_array, Base64Url};
use pw_core::model::SecretString;
use pw_core::uuid::Uuid;
use serde::{Deserialize, Serialize};

pub use pw_core::record::RecordKind as ShareKind;
pub use pw_core::share::Role as ShareRole;

/// 取邀请预览的响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteCard {
    /// 邀请编号。
    pub inv: Uuid,
    /// 主人账户。
    pub account_id: Uuid,
    /// 共享分组。
    pub group_id: Uuid,
    /// 邀请权限。
    pub role: ShareRole,
    /// 过期时间。
    pub expires_at: DateTime<Utc>,
    /// 加密的主人名片。
    pub owner_card: Base64Url,
}

/// 创建邀请，和主人账户中的邀请记录一起写入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateInviteRequest {
    /// 公开部分。
    #[serde(flatten)]
    pub card: InviteCard,
    /// 邀请验证值的 SHA-256。
    #[serde(with = "base64url_array")]
    pub auth_hash: [u8; 32],
    /// 主人的邀请记录密文。
    pub share_invite: Base64Url,
}

/// 双方核对的申请内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareClaim {
    /// 成员生成的编号。
    pub member_id: Uuid,
    /// 成员昵称。
    pub member_name: String,
    /// X25519 公钥。
    #[serde(with = "base64url_array")]
    pub member_enc: [u8; 32],
    /// Ed25519 公钥。
    #[serde(with = "base64url_array")]
    pub member_sign: [u8; 32],
    /// 成员生成的令牌摘要，和身份一起参加 MAC 和签名。
    #[serde(with = "base64url_array")]
    pub token_hash: [u8; 32],
    /// 申请的 HMAC。
    #[serde(with = "base64url_array")]
    pub mac: [u8; 32],
    /// 成员对申请的签名。
    #[serde(with = "base64url_array")]
    pub signature: [u8; 64],
}

/// 接受邀请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimInviteRequest {
    /// 申请内容。
    #[serde(flatten)]
    pub claim: ShareClaim,
    /// 邀请验证值（base64url）。
    pub auth: SecretString,
}

/// 主人公布承诺的随机数，用原申请签名定位完整申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealClaimRequest {
    /// 被固定的申请人。
    pub member_id: Uuid,
    /// 申请人原签名。
    #[serde(with = "base64url_array")]
    pub signature: [u8; 64],
    /// 主人名片里承诺的随机数。
    #[serde(with = "base64url_array")]
    pub nonce: [u8; 32],
    /// 主人对本次公布的签名。
    #[serde(with = "base64url_array")]
    pub owner_signature: [u8; 64],
}

/// 轮询结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClaimStatus {
    /// 已领取，等待主人设备上线。
    WaitingOwner,
    /// 核验承诺和主人签名后才能显示核对码。
    Pending {
        /// 主人公布的随机数。
        #[serde(with = "base64url_array")]
        nonce: [u8; 32],
        /// 绑定原申请的主人签名。
        #[serde(with = "base64url_array")]
        owner_signature: [u8; 64],
    },
    /// 已拒绝。
    Rejected,
    /// 已取消。
    Cancelled,
    /// 已过期。
    Expired,
    /// 已批准。
    Approved {
        /// 获准的成员。
        member_id: Uuid,
    },
}

/// 已经批准过的成员状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    /// 仍在组内。
    Active,
    /// 主动退出。
    Left,
    /// 被移除。
    Removed,
}

/// 主人可见的成员摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareMember {
    /// 成员编号。
    pub member_id: Uuid,
    /// 昵称。
    pub member_name: String,
    /// 最近一次授权的权限。
    pub role: ShareRole,
    /// 成员状态。
    pub status: MemberStatus,
    /// 批准时间。
    pub joined_at: DateTime<Utc>,
    /// 最后成功拉取时间。
    pub last_sync_at: Option<DateTime<Utc>>,
    /// 该成员的 group_share 记录版本。
    pub share_version: u64,
}

/// 待批准的申请。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingClaim {
    /// 邀请编号。
    pub inv: Uuid,
    /// 邀请权限。
    pub role: ShareRole,
    /// 截止时间。
    pub expires_at: DateTime<Utc>,
    /// 待核对的申请。
    pub claim: ShareClaim,
    /// 供主人核对原邀请的加密名片。
    pub owner_card: Base64Url,
    /// 已公布的随机数和签名，其他主人设备须再次核对。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<RevealClaimRequest>,
    /// 同一申请的累计错码次数，最多五次。
    pub failed_attempts: u8,
}

/// 尚可撤回的邀请状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InviteState {
    /// 首次换钥匙中。
    Preparing,
    /// 等待领取。
    Open,
}

/// 未领取的邀请摘要，不带链接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnclaimedInvite {
    /// 邀请编号。
    pub inv: Uuid,
    /// 权限。
    pub role: ShareRole,
    /// 截止时间。
    pub expires_at: DateTime<Utc>,
    /// 当前状态。
    pub state: InviteState,
}

/// 主人管理的分组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedShare {
    /// 分组编号。
    pub group_id: Uuid,
    /// 已提交的分组钥匙版本。
    pub gk_version: u64,
    /// 等待换钥匙时的任务编号。
    pub rotation_id: Option<Uuid>,
    /// 有尚未结束的邀请（含未申请的）。
    pub has_invite: bool,
    /// 可撤回的邀请。
    pub invites: Vec<UnclaimedInvite>,
    /// 成员，包括已退出和移除的。
    pub members: Vec<ShareMember>,
    /// 待批准申请。
    pub pending: Vec<PendingClaim>,
}

/// 主人查询所有共享。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSharesResponse {
    /// 分组。
    pub groups: Vec<OwnedShare>,
}

/// 批准或修改权限，同时写签名信封。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGrant {
    /// 授予的权限。
    pub role: ShareRole,
    /// 当前分组钥匙版本。
    pub gk_version: u64,
    /// 原 group_share 版本，批准时为零。
    pub base_version: u64,
    /// 新的签名信封。
    pub ciphertext: Base64Url,
}

/// 主人移除成员时随 DELETE 交付的签名撤销信封。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRevocation {
    /// 冻结前的分组钥匙版本。
    pub gk_version: u64,
    /// 成员上一份信封的版本。
    pub base_version: u64,
    /// 签名的 revoked 信封，不含 HPKE 密文。
    pub ciphertext: Base64Url,
}

/// 随条目一起写入的钥匙，编号由条目编号推导。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedItemKey {
    /// 条目钥匙原版本。
    pub base_version: u64,
    /// 包装后的条目钥匙。
    pub ciphertext: Base64Url,
}

/// share-v1 设备（含私人组）和成员写入，条目和配套钥匙在同一事务提交。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedWriteRequest {
    /// 写入所用分组钥匙版本。share_link 固定为 0。
    pub gk_version: u64,
    /// 条目修改时间，服务端检查时钟偏差，客户端解密后再校验。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    /// 普通记录字段。
    #[serde(flatten)]
    pub record: PutVersionRequest,
    /// 新建、回收站状态变化及私人组间移动时必填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_key: Option<SharedItemKey>,
}

/// 成员拉取当前连接可见的变化。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedChangesResponse {
    /// 批准时的快照边界。
    pub joined_seq: u64,
    /// 当前已提交的分组钥匙版本。
    pub gk_version: u64,
    /// 是否暂停写入等待换钥匙。
    pub rotating: bool,
    /// 本页由成员令牌写入的事件序号，供接收端检查安全设置。
    pub member_seqs: Vec<u64>,
    /// 过滤后的版本页。
    #[serde(flatten)]
    pub page: ChangesResponse,
}
