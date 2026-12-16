//! 分组共享 HTTP 消息，见《服务端接口》§8。
use super::{ChangesResponse, PutVersionRequest};
use pw_core::chrono::{DateTime, Utc};
use pw_core::encoding::{base64url_array, Base64Url};
use pw_core::model::SecretString;
use pw_core::uuid::Uuid;
use serde::{Deserialize, Serialize};

/// 成员权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareRole {
    /// 只读。
    Read,
    /// 可编辑条目。
    Edit,
}

/// share-v1 线上记录种类。各路由只接受其中列明的子集。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareKind {
    /// 给指定成员的签名信封。
    GroupShare,
    /// 主人保存的邀请。
    ShareInvite,
    /// 成员保存的连接。
    ShareLink,
    /// A 扩展 RecordKind 后，整个枚举换成 RecordKind 的重导出。
    #[serde(untagged)]
    Core(pw_core::record::RecordKind),
}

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

/// 轮询结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClaimStatus {
    /// 等待主人批准。
    Pending,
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

/// 共享分组写入，条目和配套钥匙在同一事务提交。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedWriteRequest {
    /// 写入所用分组钥匙版本。
    pub gk_version: u64,
    /// 条目修改时间，服务端检查时钟偏差，客户端解密后再校验。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    /// 普通记录字段。
    #[serde(flatten)]
    pub record: PutVersionRequest,
    /// 新建或回收站状态变化时必填。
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
    pub page: ChangesResponse<ShareKind>,
}
