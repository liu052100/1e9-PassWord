//! 服务端客户端（同步模式）。接口见《服务端接口》，类型来自 `pw_proto::api`。
//!
//! [`Remote`] 是 trait：生产用 [`HttpRemote`]（reqwest + rustls），测试注入内存假服务端
//! （`testing::FaultyRemoteFactory` 包一层真服务端）。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use pw_core::account::AccountInfo;
use pw_core::uuid::Uuid;
use pw_proto::api::{
    self, Ack, ApproveEnrollmentRequest, ChangesResponse, CreateEnrollmentResponse, DeviceInfo,
    DeviceSummary, DeviceToken, EnrollmentStatus, ErrorCode, ErrorResponse, ListDevicesResponse,
    ListEnrollmentsResponse, PendingEnrollment, PutVersionRequest, PutVersionResponse,
    SetupRequest, TokenGrant, UpdateKeysetRequest,
};
use pw_proto::local::LocalErrorCode;

use crate::error::AgentError;

/// 调服务端出的错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// 连不上（网络、DNS、TLS、超时）
    Unreachable(String),
    /// 401：令牌无效或已作废
    Unauthorized,
    /// 409 版本冲突（带服务端当前版本）
    VersionConflict(Option<u64>),
    /// 其他服务端错误
    Api {
        /// HTTP 状态码
        status: u16,
        /// 错误码
        code: ErrorCode,
        /// 说明
        message: String,
    },
}

impl RemoteError {
    /// 服务端错误码（连不上时为空）。
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            RemoteError::Unreachable(_) => None,
            RemoteError::Unauthorized => Some(ErrorCode::Unauthorized),
            RemoteError::VersionConflict(_) => Some(ErrorCode::VersionConflict),
            RemoteError::Api { code, .. } => Some(code.clone()),
        }
    }

    /// 由服务端的错误响应构造。
    pub fn from_response(status: u16, body: Option<ErrorResponse>) -> Self {
        match body {
            Some(b) => match b.error.code {
                ErrorCode::Unauthorized => RemoteError::Unauthorized,
                ErrorCode::VersionConflict => RemoteError::VersionConflict(b.current_version),
                code => RemoteError::Api {
                    status,
                    code: if matches!(code, ErrorCode::Other(_)) {
                        ErrorCode::Internal
                    } else {
                        code
                    },
                    message: format!("HTTP {status}"),
                },
            },
            None if status == 401 => RemoteError::Unauthorized,
            None => RemoteError::Api {
                status,
                code: ErrorCode::Internal,
                message: format!("服务端返回 HTTP {status}"),
            },
        }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteError::Unreachable(m) => write!(f, "连不上服务端：{m}"),
            RemoteError::Unauthorized => f.write_str("本设备令牌无效或已被作废"),
            RemoteError::VersionConflict(v) => write!(f, "版本冲突（服务端当前版本 {v:?}）"),
            RemoteError::Api {
                code: ErrorCode::RateLimited,
                ..
            } => f.write_str("服务端忙（请求太多），请稍后再试"),
            RemoteError::Api {
                code: ErrorCode::RequestTimeout,
                ..
            } => {
                f.write_str("服务端处理超时，这次修改可能已经生效；请先同步，确认后再决定是否重试")
            }
            RemoteError::Api {
                code: ErrorCode::InsufficientStorage,
                ..
            } => f.write_str("服务端附件存储已满，请删掉不用的附件，或请管理员调高上限"),
            RemoteError::Api { code, message, .. } => write!(f, "服务端错误 {code}：{message}"),
        }
    }
}

impl From<RemoteError> for AgentError {
    fn from(e: RemoteError) -> Self {
        let code = match &e {
            RemoteError::Unreachable(_) => LocalErrorCode::ServerUnreachable,
            RemoteError::Unauthorized => LocalErrorCode::TokenRevoked,
            RemoteError::VersionConflict(_) => LocalErrorCode::Conflict,
            RemoteError::Api { code, .. } => match code {
                ErrorCode::NotFound => LocalErrorCode::NotFound,
                ErrorCode::InvalidSetupCode
                | ErrorCode::PairingCodeMismatch
                | ErrorCode::BadRequest
                | ErrorCode::AccountExists => LocalErrorCode::InvalidRequest,
                _ => LocalErrorCode::ServerError,
            },
        };
        AgentError::new(code, e.to_string())
    }
}

/// 结果。
pub type RemoteResult<T> = Result<T, RemoteError>;

/// 服务端接口。
#[async_trait]
pub trait Remote: Send + Sync {
    /// `POST /v1/setup`
    async fn setup(&self, req: &SetupRequest) -> RemoteResult<TokenGrant>;
    /// `POST /v1/enrollments`
    async fn create_enrollment(&self, dev: &DeviceInfo) -> RemoteResult<CreateEnrollmentResponse>;
    /// `GET /v1/enrollments/{id}`（`X-Poll-Secret` 请求头）
    async fn poll_enrollment(&self, id: Uuid, poll_secret: &str) -> RemoteResult<EnrollmentStatus>;
    /// `GET /v1/enrollments`
    async fn list_enrollments(&self) -> RemoteResult<Vec<PendingEnrollment>>;
    /// `POST /v1/enrollments/{id}/approve`
    async fn approve_enrollment(&self, id: Uuid, pairing_code: &str) -> RemoteResult<()>;
    /// `GET /v1/devices`
    async fn list_devices(&self) -> RemoteResult<Vec<DeviceSummary>>;
    /// `DELETE /v1/devices/{id}`
    async fn revoke_device(&self, id: Uuid) -> RemoteResult<()>;
    /// `GET /v1/account`
    async fn account(&self) -> RemoteResult<AccountInfo>;
    /// `PUT /v1/account/keyset`
    async fn update_keyset(&self, req: &UpdateKeysetRequest) -> RemoteResult<()>;
    /// `POST /v1/records/{id}/versions`
    async fn put_version(
        &self,
        record_id: Uuid,
        req: &PutVersionRequest,
    ) -> RemoteResult<PutVersionResponse>;
    /// `GET /v1/changes?since=&limit=`
    async fn changes(&self, since: u64, limit: u32) -> RemoteResult<ChangesResponse>;
    /// `PUT /v1/blobs/{id}`（已存在返回 `Api { code: BlobExists }`）
    async fn put_blob(&self, blob_id: Uuid, ciphertext: Vec<u8>) -> RemoteResult<()>;
    /// `GET /v1/blobs/{id}`
    async fn get_blob(&self, blob_id: Uuid) -> RemoteResult<Vec<u8>>;
}

/// 按服务端地址和令牌造一个 [`Remote`]。
pub trait RemoteFactory: Send + Sync {
    /// 连接。`token` 为空时只能调初始化和加入接口。
    fn connect(&self, server_url: &str, token: Option<DeviceToken>) -> Arc<dyn Remote>;
}

/// 生产用：HTTP。
#[derive(Debug, Clone, Default)]
pub struct HttpRemoteFactory;

impl RemoteFactory for HttpRemoteFactory {
    fn connect(&self, server_url: &str, token: Option<DeviceToken>) -> Arc<dyn Remote> {
        Arc::new(HttpRemote::new(server_url, token))
    }
}

/// HTTP 客户端。
pub struct HttpRemote {
    base: String,
    token: Option<DeviceToken>,
    client: Option<reqwest::Client>,
}

impl HttpRemote {
    /// 新建。`base` 如 `https://vault.example.com`。
    pub fn new(base: &str, token: Option<DeviceToken>) -> Self {
        let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        if is_loopback(base) {
            // 本机地址不走系统代理（测试、本机自建服务端）
            builder = builder.no_proxy();
        }
        let client = builder
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("1e9pw/", env!("CARGO_PKG_VERSION")))
            .build()
            .ok();
        Self {
            base: base.trim_end_matches('/').to_string(),
            token,
            client,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn req(&self, method: reqwest::Method, path: &str) -> RemoteResult<reqwest::RequestBuilder> {
        if !valid_base(&self.base) {
            return Err(RemoteError::Unreachable(
                "服务端地址不安全或格式不正确".into(),
            ));
        }
        let b = self
            .client
            .as_ref()
            .ok_or_else(|| RemoteError::Unreachable("无法创建 HTTP 客户端".into()))?
            .request(method, self.url(path));
        Ok(match &self.token {
            Some(t) => b.bearer_auth(t.expose()),
            None => b,
        })
    }

    async fn send(&self, b: reqwest::RequestBuilder) -> RemoteResult<reqwest::Response> {
        let resp = b.send().await.map_err(|e| {
            // 只报类别，不带 URL 以外的内容
            let kind = if e.is_timeout() {
                "超时"
            } else if e.is_connect() {
                "连接失败"
            } else {
                "请求失败"
            };
            RemoteError::Unreachable(kind.into())
        })?;
        let status = resp.status().as_u16();
        if resp.status().is_success() {
            return Ok(resp);
        }
        let body = bounded(resp, 64 * 1024).await.ok();
        let parsed = body
            .as_deref()
            .and_then(|b| serde_json::from_slice::<ErrorResponse>(b).ok());
        Err(RemoteError::from_response(status, parsed))
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        b: reqwest::RequestBuilder,
    ) -> RemoteResult<T> {
        let resp = self.send(b).await?;
        let bytes = bounded(resp, 64 * 1024 * 1024).await?;
        serde_json::from_slice(&bytes).map_err(|_| RemoteError::Api {
            status: 200,
            code: ErrorCode::Internal,
            message: "服务端响应格式不对".into(),
        })
    }
}

async fn bounded(mut resp: reqwest::Response, max: u64) -> RemoteResult<Vec<u8>> {
    let mut buf = vec![];
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| RemoteError::Unreachable("读取响应失败".into()))?
    {
        if (buf.len() + chunk.len()) as u64 > max {
            return Err(RemoteError::Unreachable("响应过大".into()));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
fn valid_base(base: &str) -> bool {
    url::Url::parse(base).is_ok_and(|url| {
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && (url.scheme() == "https" || url.scheme() == "http" && is_loopback(base))
    })
}
fn is_loopback(base: &str) -> bool {
    url::Url::parse(base)
        .ok()
        .and_then(|u| match u.host()? {
            url::Host::Domain(d) => Some(d.eq_ignore_ascii_case("localhost")),
            url::Host::Ipv4(ip) => Some(ip.is_loopback()),
            url::Host::Ipv6(ip) => Some(ip.is_loopback()),
        })
        .unwrap_or(false)
}

#[async_trait]
impl Remote for HttpRemote {
    async fn setup(&self, req: &SetupRequest) -> RemoteResult<TokenGrant> {
        self.json(
            self.req(reqwest::Method::POST, api::paths::SETUP)?
                .json(req),
        )
        .await
    }

    async fn create_enrollment(&self, dev: &DeviceInfo) -> RemoteResult<CreateEnrollmentResponse> {
        self.json(
            self.req(reqwest::Method::POST, api::paths::ENROLLMENTS)?
                .json(dev),
        )
        .await
    }

    async fn poll_enrollment(&self, id: Uuid, poll_secret: &str) -> RemoteResult<EnrollmentStatus> {
        self.json(
            // 轮询凭据只放请求头（放 URL 会被代理和访问日志记下）；服务端收到查询串写法会返回 400
            self.req(reqwest::Method::GET, &api::paths::enrollment(id))?
                .header(api::headers::POLL_SECRET, poll_secret),
        )
        .await
    }

    async fn list_enrollments(&self) -> RemoteResult<Vec<PendingEnrollment>> {
        let r: ListEnrollmentsResponse = self
            .json(self.req(reqwest::Method::GET, api::paths::ENROLLMENTS)?)
            .await?;
        Ok(r.enrollments)
    }

    async fn approve_enrollment(&self, id: Uuid, pairing_code: &str) -> RemoteResult<()> {
        let _: Ack = self
            .json(
                self.req(reqwest::Method::POST, &api::paths::enrollment_approve(id))?
                    .json(&ApproveEnrollmentRequest {
                        pairing_code: pairing_code.to_string(),
                    }),
            )
            .await?;
        Ok(())
    }

    async fn list_devices(&self) -> RemoteResult<Vec<DeviceSummary>> {
        let r: ListDevicesResponse = self
            .json(self.req(reqwest::Method::GET, api::paths::DEVICES)?)
            .await?;
        Ok(r.devices)
    }

    async fn revoke_device(&self, id: Uuid) -> RemoteResult<()> {
        let _: Ack = self
            .json(self.req(reqwest::Method::DELETE, &api::paths::device(id))?)
            .await?;
        Ok(())
    }

    async fn account(&self) -> RemoteResult<AccountInfo> {
        self.json(self.req(reqwest::Method::GET, api::paths::ACCOUNT)?)
            .await
    }

    async fn update_keyset(&self, req: &UpdateKeysetRequest) -> RemoteResult<()> {
        let _: Ack = self
            .json(
                self.req(reqwest::Method::PUT, api::paths::ACCOUNT_KEYSET)?
                    .json(req),
            )
            .await?;
        Ok(())
    }

    async fn put_version(
        &self,
        record_id: Uuid,
        req: &PutVersionRequest,
    ) -> RemoteResult<PutVersionResponse> {
        self.json(
            self.req(
                reqwest::Method::POST,
                &api::paths::record_versions(record_id),
            )?
            .json(req),
        )
        .await
    }

    async fn changes(&self, since: u64, limit: u32) -> RemoteResult<ChangesResponse> {
        self.json(
            self.req(reqwest::Method::GET, api::paths::CHANGES)?
                .query(&[("since", since), ("limit", u64::from(limit))]),
        )
        .await
    }

    async fn put_blob(&self, blob_id: Uuid, ciphertext: Vec<u8>) -> RemoteResult<()> {
        let _: Ack = self
            .json(
                self.req(reqwest::Method::PUT, &api::paths::blob(blob_id))?
                    .header("content-type", "application/octet-stream")
                    .body(ciphertext),
            )
            .await?;
        Ok(())
    }

    async fn get_blob(&self, blob_id: Uuid) -> RemoteResult<Vec<u8>> {
        let resp = self
            .send(self.req(reqwest::Method::GET, &api::paths::blob(blob_id))?)
            .await?;
        bounded(resp, api::limits::MAX_BLOB_UPLOAD).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn errors_do_not_echo_body_or_credentials() {
        assert!(valid_base("http://127.0.0.1:8080") && valid_base("https://example.test"));
        for invalid in [
            "http://example.test",
            "https://user:pass@example.test",
            "https://example.test/?token=test",
        ] {
            assert!(!valid_base(invalid));
        }
        let e = RemoteError::from_response(
            400,
            Some(ErrorResponse::new(ErrorCode::BadRequest, "fake-sensitive")),
        );
        assert!(!format!("{e:?} {e}").contains("fake-sensitive"));
    }

    use pw_proto::api::{ErrorBody, ErrorResponse};

    fn api(status: u16, code: ErrorCode) -> RemoteError {
        RemoteError::from_response(
            status,
            Some(ErrorResponse {
                error: ErrorBody {
                    code,
                    message: "server said something".into(),
                },
                current_version: None,
            }),
        )
    }

    #[test]
    fn new_server_codes_are_translated() {
        let e = api(408, ErrorCode::RequestTimeout).to_string();
        assert!(e.contains("超时") && !e.contains("request_timeout"), "{e}");
        let e = api(507, ErrorCode::InsufficientStorage).to_string();
        assert!(e.contains("存储已满") && !e.contains("insufficient"), "{e}");
        match AgentError::from(api(507, ErrorCode::InsufficientStorage)) {
            AgentError::Local(le) => assert_eq!(le.code, LocalErrorCode::ServerError),
            other => panic!("{other:?}"),
        }
    }
}
