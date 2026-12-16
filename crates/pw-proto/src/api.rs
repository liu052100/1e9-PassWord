//! 服务端 HTTP API（v1）的请求 / 响应类型，见 `docs/服务端接口.md`。
//!
//! 通用约定：JSON，字段名 snake_case；密文用 base64url（无填充）；时间用 RFC 3339 UTC；
//! 错误格式 `{ "error": { "code": "...", "message": "..." } }`（见 [`ErrorResponse`]）。
//!
//! 没有响应体的成功操作（批准、拒绝、作废设备、清空回收站单条）统一返回 [`Ack`] `{ "ok": true }`。

use pw_core::account::{AccountInfo, EncryptedKeyset};
use pw_core::chrono::{DateTime, Utc};
use pw_core::crypto::{KdfParams, Salt, ENVELOPE_OVERHEAD};
use pw_core::encoding::Base64Url;
use pw_core::model::MAX_ATTACHMENT_SIZE;
use pw_core::record::RecordKind;
use pw_core::uuid::Uuid;
use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::{Zeroize, ZeroizeOnDrop};

mod sharing;
pub use sharing::*;

/// API 路径。
pub mod paths {
    use super::Uuid;

    /// `POST` 初始化
    pub const SETUP: &str = "/v1/setup";
    /// `POST` 发起加入 / `GET` 列出待批准
    pub const ENROLLMENTS: &str = "/v1/enrollments";
    /// `GET` 设备列表
    pub const DEVICES: &str = "/v1/devices";
    /// `GET` 账户信息
    pub const ACCOUNT: &str = "/v1/account";
    /// `PUT` 改钥匙包
    pub const ACCOUNT_KEYSET: &str = "/v1/account/keyset";
    /// `GET` 拉取变化
    pub const CHANGES: &str = "/v1/changes";
    /// `GET` 健康检查
    pub const HEALTH: &str = "/v1/health";

    /// `GET /v1/enrollments/{id}`（轮询凭据放在请求头 [`super::headers::POLL_SECRET`]，不放 URL）
    pub fn enrollment(id: Uuid) -> String {
        format!("/v1/enrollments/{id}")
    }
    /// `POST /v1/enrollments/{id}/approve`
    pub fn enrollment_approve(id: Uuid) -> String {
        format!("/v1/enrollments/{id}/approve")
    }
    /// `POST /v1/enrollments/{id}/reject`
    pub fn enrollment_reject(id: Uuid) -> String {
        format!("/v1/enrollments/{id}/reject")
    }
    /// `DELETE /v1/devices/{id}`
    pub fn device(id: Uuid) -> String {
        format!("/v1/devices/{id}")
    }
    /// `POST /v1/records/{id}/versions`
    pub fn record_versions(id: Uuid) -> String {
        format!("/v1/records/{id}/versions")
    }
    /// `PUT` / `GET /v1/blobs/{id}`
    pub fn blob(id: Uuid) -> String {
        format!("/v1/blobs/{id}")
    }
}

/// 请求头。
pub mod headers {
    /// 轮询加入请求时带轮询凭据的请求头。凭据不放查询串，避免被代理和访问日志记下。
    pub const POLL_SECRET: &str = "x-poll-secret";
}

/// 常量。
pub mod limits {
    use super::*;

    /// 每台设备每分钟最多请求数。
    pub const DEVICE_REQUESTS_PER_MINUTE: u32 = 600;
    /// 未认证请求（初始化、发起和轮询加入、健康检查、令牌无效的请求）同一 IP（IPv6 按 /64）每分钟最多次数。
    pub const UNAUTHENTICATED_REQUESTS_PER_IP_PER_MINUTE: u32 = 60;
    /// 同一 IP 每 10 分钟最多发起加入次数。
    pub const ENROLLMENTS_PER_IP_PER_10_MIN: u32 = 5;
    /// 加入请求有效期（秒）。
    pub const ENROLLMENT_TTL_SECS: i64 = 10 * 60;
    /// 初始化码有效期（秒）。
    pub const SETUP_CODE_TTL_SECS: i64 = 15 * 60;
    /// 附件上传最大字节数：100 MB 明文 + 信封开销。
    pub const MAX_BLOB_UPLOAD: u64 = MAX_ATTACHMENT_SIZE + ENVELOPE_OVERHEAD as u64;
    /// 未认证的共享申请正文上限（字节）。
    pub const MAX_CLAIM_BODY: usize = 4096;
    /// 单个成员未引用的附件密文上限（512 MiB）。
    pub const MEMBER_STAGING_QUOTA: u64 = 512 * 1024 * 1024;
    /// `GET /v1/changes` 默认 `limit`。
    pub const DEFAULT_CHANGES_LIMIT: u32 = 500;
    /// `GET /v1/changes` 最大 `limit`。
    pub const MAX_CHANGES_LIMIT: u32 = 1000;
    /// 没被引用的附件上传多久后清理（秒）。
    pub const ORPHAN_BLOB_TTL_SECS: i64 = 24 * 3600;
    /// 服务端附件总量默认上限（字节，20 GiB），可在服务端配置。超出时上传返回 507。
    pub const DEFAULT_BLOB_QUOTA: u64 = 20 * 1024 * 1024 * 1024;
}

// ---------------------------------------------------------------------------
// 通用
// ---------------------------------------------------------------------------

/// 设备令牌（32 字节随机数的 base64url）。`Debug` 不打印内容，丢弃时擦除。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceToken(pub String);

impl DeviceToken {
    /// 令牌文本（放进 `Authorization: Bearer …`）。
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DeviceToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceToken(***)")
    }
}

/// 设备平台。不认识的值保留原样。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Platform {
    /// `windows`
    Windows,
    /// `linux`
    Linux,
    /// `macos`
    Macos,
    /// 其他
    Other(String),
}

impl Platform {
    /// 当前编译目标的平台。
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other(std::env::consts::OS.to_string())
        }
    }

    /// JSON 写法。
    pub fn as_str(&self) -> &str {
        match self {
            Platform::Windows => "windows",
            Platform::Linux => "linux",
            Platform::Macos => "macos",
            Platform::Other(s) => s,
        }
    }
}

impl Serialize for Platform {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Platform {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "windows" => Platform::Windows,
            "linux" => Platform::Linux,
            "macos" => Platform::Macos,
            _ => Platform::Other(s),
        })
    }
}

/// 设备描述：`{ "name": "1e9-Windows", "platform": "windows" }`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// 设备名
    pub name: String,
    /// 平台
    pub platform: Platform,
}

/// 成功但没有内容：`{ "ok": true }`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    /// 恒为 true
    pub ok: bool,
}

impl Ack {
    /// `{ "ok": true }`
    pub const OK: Ack = Ack { ok: true };
}

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// 错误码。不认识的错误码保留原样。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// 400 请求格式不对
    BadRequest,
    /// 401 没带令牌、令牌无效或已作废
    Unauthorized,
    /// 403 不允许（例如加入请求已被拒绝）
    Forbidden,
    /// 404 找不到（含加入请求已过期）
    NotFound,
    /// 409 版本冲突（附带 `current_version`）
    VersionConflict,
    /// 409 换钥匙期间暂停写入
    GroupRotating,
    /// 409 分组钥匙已换代
    GkStale,
    /// 409 写入格式与分组当前状态不符
    ShareStateChanged,
    /// 403 已启用共享的账户要求配对设备声明 share-v1
    ShareV1Required,
    /// 409 邀请或成员状态已变
    MemberState,
    /// 409 有活跃设备不支持共享
    DevicesOutdated,
    /// 409 任务或批次不匹配
    RotationConflict,
    /// 403 只读成员不能写入
    ShareReadOnly,
    /// 409 账户已经存在（重复初始化）
    AccountExists,
    /// 409 附件编号已存在（不允许覆盖）
    BlobExists,
    /// 409 记录不在回收站（不能彻底删除）
    NotInTrash,
    /// 400 初始化码不对、已用过或已过期
    InvalidSetupCode,
    /// 400 配对码不一致
    PairingCodeMismatch,
    /// 413 请求体太大
    PayloadTooLarge,
    /// 429 请求太频繁
    RateLimited,
    /// 408 请求没在限定时间内传完或处理完（服务端可能已经执行，重试前先按版本号核对）
    RequestTimeout,
    /// 507 服务端附件总量已达上限
    InsufficientStorage,
    /// 500 服务端内部错误
    Internal,
    /// 其他
    Other(String),
}

impl ErrorCode {
    /// JSON 写法。
    pub fn as_str(&self) -> &str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::NotFound => "not_found",
            ErrorCode::GroupRotating => "group_rotating",
            ErrorCode::GkStale => "gk_stale",
            ErrorCode::ShareStateChanged => "share_state_changed",
            ErrorCode::ShareV1Required => "share_v1_required",
            ErrorCode::MemberState => "member_state",
            ErrorCode::DevicesOutdated => "devices_outdated",
            ErrorCode::RotationConflict => "rotation_conflict",
            ErrorCode::ShareReadOnly => "share_read_only",
            ErrorCode::VersionConflict => "version_conflict",
            ErrorCode::AccountExists => "account_exists",
            ErrorCode::BlobExists => "blob_exists",
            ErrorCode::NotInTrash => "not_in_trash",
            ErrorCode::InvalidSetupCode => "invalid_setup_code",
            ErrorCode::PairingCodeMismatch => "pairing_code_mismatch",
            ErrorCode::PayloadTooLarge => "payload_too_large",
            ErrorCode::RateLimited => "rate_limited",
            ErrorCode::RequestTimeout => "request_timeout",
            ErrorCode::InsufficientStorage => "insufficient_storage",
            ErrorCode::Internal => "internal",
            ErrorCode::Other(s) => s,
        }
    }

    /// 由字符串解析。
    pub fn parse(s: &str) -> Self {
        match s {
            "bad_request" => ErrorCode::BadRequest,
            "unauthorized" => ErrorCode::Unauthorized,
            "forbidden" => ErrorCode::Forbidden,
            "not_found" => ErrorCode::NotFound,
            "group_rotating" => ErrorCode::GroupRotating,
            "gk_stale" => ErrorCode::GkStale,
            "share_state_changed" => ErrorCode::ShareStateChanged,
            "share_v1_required" => ErrorCode::ShareV1Required,
            "member_state" => ErrorCode::MemberState,
            "devices_outdated" => ErrorCode::DevicesOutdated,
            "rotation_conflict" => ErrorCode::RotationConflict,
            "share_read_only" => ErrorCode::ShareReadOnly,
            "version_conflict" => ErrorCode::VersionConflict,
            "account_exists" => ErrorCode::AccountExists,
            "blob_exists" => ErrorCode::BlobExists,
            "not_in_trash" => ErrorCode::NotInTrash,
            "invalid_setup_code" => ErrorCode::InvalidSetupCode,
            "pairing_code_mismatch" => ErrorCode::PairingCodeMismatch,
            "payload_too_large" => ErrorCode::PayloadTooLarge,
            "rate_limited" => ErrorCode::RateLimited,
            "request_timeout" => ErrorCode::RequestTimeout,
            "insufficient_storage" => ErrorCode::InsufficientStorage,
            "internal" => ErrorCode::Internal,
            other => ErrorCode::Other(other.to_string()),
        }
    }

    /// 建议的 HTTP 状态码。
    pub fn http_status(&self) -> u16 {
        match self {
            ErrorCode::BadRequest
            | ErrorCode::InvalidSetupCode
            | ErrorCode::PairingCodeMismatch => 400,
            ErrorCode::Unauthorized => 401,
            ErrorCode::Forbidden | ErrorCode::ShareReadOnly | ErrorCode::ShareV1Required => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::VersionConflict
            | ErrorCode::GroupRotating
            | ErrorCode::GkStale
            | ErrorCode::ShareStateChanged
            | ErrorCode::MemberState
            | ErrorCode::DevicesOutdated
            | ErrorCode::RotationConflict
            | ErrorCode::AccountExists
            | ErrorCode::BlobExists
            | ErrorCode::NotInTrash => 409,
            ErrorCode::PayloadTooLarge => 413,
            ErrorCode::RateLimited => 429,
            ErrorCode::RequestTimeout => 408,
            ErrorCode::InsufficientStorage => 507,
            ErrorCode::Internal | ErrorCode::Other(_) => 500,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(ErrorCode::parse(&String::deserialize(d)?))
    }
}

/// 错误详情。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// 错误码
    pub code: ErrorCode,
    /// 给人看的说明
    #[serde(default)]
    pub message: String,
}

/// 错误响应：`{ "error": { "code", "message" } }`；版本冲突时另带 `"current_version": 5`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// 错误详情
    pub error: ErrorBody,
    /// 版本冲突时：服务端当前最新版本号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    /// 仅 gk_stale 返回当前代次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_gk_version: Option<u64>,
    /// 仅 devices_outdated 列出需升级或作废的主人设备。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceSummary>,
}

impl ErrorResponse {
    /// 构造。
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code,
                message: message.into(),
            },
            current_version: None,
            current_gk_version: None,
            devices: Vec::new(),
        }
    }

    /// 版本冲突（409）。
    pub fn version_conflict(current_version: u64) -> Self {
        Self {
            current_version: Some(current_version),
            ..Self::new(
                ErrorCode::VersionConflict,
                format!("版本冲突：服务端当前是第 {current_version} 版"),
            )
        }
    }
}

impl fmt::Display for ErrorResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.error.code, self.error.message)
    }
}

impl std::error::Error for ErrorResponse {}

// ---------------------------------------------------------------------------
// 初始化
// ---------------------------------------------------------------------------

/// `POST /v1/setup` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupRequest {
    /// `pw-server init` 打印的一次性初始化码
    pub setup_code: String,
    /// 账户编号
    pub account_id: Uuid,
    /// KDF 参数
    pub kdf: KdfParams,
    /// 盐
    pub salt: Salt,
    /// 钥匙包
    pub keyset: EncryptedKeyset,
    /// 本设备
    pub device: DeviceInfo,
}

impl SetupRequest {
    /// 由账户信息构造。
    pub fn new(setup_code: impl Into<String>, account: &AccountInfo, device: DeviceInfo) -> Self {
        Self {
            setup_code: setup_code.into(),
            account_id: account.account_id,
            kdf: account.kdf,
            salt: account.salt,
            keyset: account.keyset.clone(),
            device,
        }
    }
}

/// 发放令牌的响应（`POST /v1/setup`，以及加入被批准时）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenGrant {
    /// 设备编号
    pub device_id: Uuid,
    /// 设备令牌（只出现这一次）
    pub token: DeviceToken,
}

/// `POST /v1/setup` 响应。
pub type SetupResponse = TokenGrant;

// ---------------------------------------------------------------------------
// 设备加入
// ---------------------------------------------------------------------------

/// `POST /v1/enrollments` 请求（无需认证）。
pub type CreateEnrollmentRequest = DeviceInfo;

/// `POST /v1/enrollments` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateEnrollmentResponse {
    /// 加入请求编号
    pub enrollment_id: Uuid,
    /// 6 位数字配对码（新设备上显示给用户）
    pub pairing_code: String,
    /// 轮询凭据（只给新设备）
    pub poll_secret: String,
    /// 过期时间（创建后 10 分钟）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `GET /v1/enrollments/{id}`（请求头 `X-Poll-Secret: <poll_secret>`）响应：
/// `{"status":"pending"}` / `{"status":"rejected"}` /
/// `{"status":"approved","device_id":"…","token":"…"}`（令牌只返回一次，之后再查是 `approved` 但不带令牌）。
/// 过期的请求返回 404 `not_found`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EnrollmentStatus {
    /// 等待批准
    Pending,
    /// 已拒绝
    Rejected,
    /// 已批准
    Approved {
        /// 设备编号
        device_id: Uuid,
        /// 令牌（第一次查询时才有）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<DeviceToken>,
    },
}

/// 待批准的加入请求（**不含**配对码——配对码要用户从新设备上看了输入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEnrollment {
    /// 加入请求编号
    pub id: Uuid,
    /// 设备名
    pub name: String,
    /// 平台
    pub platform: Platform,
    /// 发起时间
    pub created_at: DateTime<Utc>,
    /// 过期时间
    pub expires_at: DateTime<Utc>,
}

/// `GET /v1/enrollments` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEnrollmentsResponse {
    /// 待批准的请求
    pub enrollments: Vec<PendingEnrollment>,
}

/// `POST /v1/enrollments/{id}/approve` 请求；响应 [`Ack`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveEnrollmentRequest {
    /// 用户输入的配对码，必须和该请求的一致
    pub pairing_code: String,
}

// ---------------------------------------------------------------------------
// 设备
// ---------------------------------------------------------------------------

/// 设备。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSummary {
    /// 设备编号
    pub id: Uuid,
    /// 设备名
    pub name: String,
    /// 平台
    pub platform: Platform,
    /// 加入时间
    pub created_at: DateTime<Utc>,
    /// 最后一次请求时间
    #[serde(default)]
    pub last_seen_at: Option<DateTime<Utc>>,
    /// 是不是发请求的这台设备
    #[serde(default)]
    pub is_current: bool,
}

/// `GET /v1/devices` 响应（只列未作废的设备）。`DELETE /v1/devices/{id}` 响应 [`Ack`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDevicesResponse {
    /// 设备
    pub devices: Vec<DeviceSummary>,
}

// ---------------------------------------------------------------------------
// 账户
// ---------------------------------------------------------------------------

/// `GET /v1/account` 响应：`{account_id, kdf, salt, keyset:{version, ciphertext}}`。
pub type AccountResponse = AccountInfo;

/// `PUT /v1/account/keyset` 请求（改主密码）；成功响应 [`Ack`]，`base_version` 不是当前版本时 409。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateKeysetRequest {
    /// 客户端看到的当前钥匙包版本
    pub base_version: u64,
    /// 新 KDF 参数
    pub kdf: KdfParams,
    /// 新盐
    pub salt: Salt,
    /// 新钥匙包（`version` = `base_version` + 1）
    pub keyset: EncryptedKeyset,
}

// ---------------------------------------------------------------------------
// 记录
// ---------------------------------------------------------------------------

/// 旧设备写入请求，也是 [`SharedWriteRequest`] 平铺的记录字段。
///
/// `version` 必须等于当前最新 + 1（新记录 `base_version` = 0、`version` = 1），否则 409
/// [`ErrorResponse::version_conflict`]。`group_id` 的取值见 `pw_core::record`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutVersionRequest {
    /// 种类
    pub kind: RecordKind,
    /// 所属分组
    pub group_id: Uuid,
    /// 客户端看到的最新版本
    pub base_version: u64,
    /// 要写入的版本
    pub version: u64,
    /// 密文
    pub ciphertext: Base64Url,
    /// 是否放进回收站（为 true 时服务端把 `trashed_at` 设为当前时间；为 false 时清空）
    #[serde(default)]
    pub trashed: bool,
    /// 这个版本引用的附件
    #[serde(default)]
    pub blob_ids: Vec<Uuid>,
    /// 彻底删除：这一版是条目的墓碑（条目钥匙加密的 `purged: true` 内容）。只允许 `kind = item`、
    /// `trashed = true`、`blob_ids` 为空，且当前最新版在回收站里；服务端收下后删掉这条条目和它的
    /// 条目钥匙记录的旧版本与附件，只留两边各自的最新版作墓碑，此后这两条记录不再接受写入。
    #[serde(default)]
    pub purged: bool,
}

/// `POST /v1/records/{record_id}/versions` 成功响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutVersionResponse {
    /// 全局递增序号
    pub seq: u64,
}

/// `GET /v1/changes` 查询参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesQuery {
    /// 从这个序号之后开始（第一次传 0）
    pub since: u64,
    /// 最多返回多少条（默认 500，最大 1000）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 一个变化（某条记录的一个新版本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// 序号
    pub seq: u64,
    /// 记录编号
    pub record_id: Uuid,
    /// 种类
    pub kind: RecordKind,
    /// 所属分组
    pub group_id: Uuid,
    /// 版本号
    pub version: u64,
    /// 密文
    pub ciphertext: Base64Url,
    /// 是否在回收站
    pub trashed: bool,
    /// 服务端认证的写入设备编号或共享成员编号
    pub device_id: Uuid,
    /// 写入时间
    pub created_at: DateTime<Utc>,
    /// 这个版本引用的附件（墓碑恒为空）
    #[serde(default)]
    pub blob_ids: Vec<Uuid>,
    /// 这一版是墓碑：记录已彻底删除，服务端只留这一版。客户端验证通过才删本机数据，见《加密与数据格式》§6。
    #[serde(default)]
    pub purged: bool,
}

/// `GET /v1/changes` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesResponse {
    /// 新版本（含全部历史版本），按 `seq` 升序
    pub changes: Vec<Change>,
    /// 本页墓碑对应的记录编号，只作提示；客户端只凭 `changes` 里验证通过的墓碑删除本机数据
    #[serde(default)]
    pub purged: Vec<Uuid>,
    /// 下次请求的 `since`
    pub next_seq: u64,
    /// 是否还有更多
    pub more: bool,
}

// ---------------------------------------------------------------------------
// 健康检查
// ---------------------------------------------------------------------------

/// `GET /v1/health` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// 恒为 true
    pub ok: bool,
    /// 服务端版本
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setup_request_matches_doc() {
        let doc = json!({
          "setup_code": "abc",
          "account_id": "11111111-1111-4111-8111-111111111111",
          "kdf": { "alg": "argon2id", "m_kib": 262144, "t": 3, "p": 4 },
          "salt": "AAAAAAAAAAAAAAAAAAAAAA",
          "keyset": { "version": 1, "ciphertext": "AQID" },
          "device": { "name": "1e9-Windows", "platform": "windows" }
        });
        let r: SetupRequest = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(r.device.platform, Platform::Windows);
        assert_eq!(r.keyset.ciphertext, vec![1, 2, 3]);
        assert_eq!(serde_json::to_value(&r).unwrap(), doc);
    }

    #[test]
    fn error_format() {
        let e = ErrorResponse::version_conflict(5);
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["error"]["code"], "version_conflict");
        assert_eq!(v["current_version"], 5);
        let plain = ErrorResponse::new(ErrorCode::Unauthorized, "令牌已作废");
        let v = serde_json::to_value(&plain).unwrap();
        assert!(v.get("current_version").is_none());
        assert_eq!(ErrorCode::Unauthorized.http_status(), 401);
        assert_eq!(ErrorCode::RateLimited.http_status(), 429);
        for (code, text, status) in [
            (ErrorCode::RequestTimeout, "request_timeout", 408),
            (ErrorCode::InsufficientStorage, "insufficient_storage", 507),
        ] {
            assert_eq!(code.as_str(), text);
            assert_eq!(ErrorCode::parse(text), code);
            assert_eq!(code.http_status(), status);
        }
        let odd: ErrorResponse =
            serde_json::from_value(json!({"error":{"code":"teapot"}})).unwrap();
        assert_eq!(odd.error.code, ErrorCode::Other("teapot".into()));
        assert_eq!(
            serde_json::to_value(&odd).unwrap()["error"]["code"],
            "teapot"
        );
    }

    #[test]
    fn enrollment_status_shapes() {
        let p: EnrollmentStatus = serde_json::from_value(json!({"status":"pending"})).unwrap();
        assert_eq!(p, EnrollmentStatus::Pending);
        let a = EnrollmentStatus::Approved {
            device_id: Uuid::nil(),
            token: Some(DeviceToken("fake-token-value".into())),
        };
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["status"], "approved");
        assert_eq!(v["token"], "fake-token-value");
        assert!(!format!("{a:?}").contains("fake-token-value"));
    }

    #[test]
    fn put_version_and_changes() {
        let doc = json!({
          "kind": "item", "group_id": "11111111-1111-4111-8111-111111111111",
          "base_version": 3, "version": 4, "ciphertext": "AQID",
          "trashed": false, "blob_ids": ["22222222-2222-4222-8222-222222222222"],
          "purged": false
        });
        let r: PutVersionRequest = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(r.kind, RecordKind::Item);
        assert_eq!(serde_json::to_value(&r).unwrap(), doc);

        let ch = json!({
          "changes": [{ "seq": 1235, "record_id": "11111111-1111-4111-8111-111111111111",
            "kind": "item_key", "group_id": "11111111-1111-4111-8111-111111111111",
            "version": 4, "ciphertext": "AQID", "trashed": false,
            "device_id": "11111111-1111-4111-8111-111111111111",
            "created_at": "2026-12-14T08:00:00Z", "blob_ids": [], "purged": true }],
          "purged": [], "next_seq": 1235, "more": false
        });
        let c: ChangesResponse = serde_json::from_value(ch.clone()).unwrap();
        assert_eq!(c.changes[0].kind, RecordKind::ItemKey);
        assert_eq!(serde_json::to_value(&c).unwrap(), ch);
        assert_eq!(serde_json::to_string(&Ack::OK).unwrap(), r#"{"ok":true}"#);
        assert_eq!(
            paths::record_versions(Uuid::nil()),
            "/v1/records/00000000-0000-0000-0000-000000000000/versions"
        );
        assert_eq!(limits::MAX_BLOB_UPLOAD, 100 * 1024 * 1024 + 41);
    }
}
