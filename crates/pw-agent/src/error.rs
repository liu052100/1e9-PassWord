//! agent 内部错误，最终都变成本机通道的 `error` / `denied` 响应。
//!
//! 报错信息里不得出现任何密钥值或字段值。

use pw_proto::local::{Denied, DeniedReason, LocalError, LocalErrorCode, Response};

/// agent 内部错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentError {
    /// 映射成 `error` 响应
    Local(LocalError),
    /// 映射成 `denied` 响应
    Denied(Denied),
}

/// agent 内部结果。
pub type AgentResult<T> = Result<T, AgentError>;

impl AgentError {
    /// 构造 `error`。
    pub fn new(code: LocalErrorCode, message: impl Into<String>) -> Self {
        AgentError::Local(LocalError::new(code, message))
    }

    /// 构造 `denied`。
    pub fn denied(reason: DeniedReason, message: impl Into<String>) -> Self {
        AgentError::Denied(Denied {
            reason,
            message: message.into(),
        })
    }

    /// 读写本机文件出错（只报动作和系统错误类别，不带内容）。
    pub fn io(what: &str, e: std::io::Error) -> Self {
        Self::new(LocalErrorCode::Io, format!("{what}失败：{e}"))
    }

    /// 内部错误。
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(LocalErrorCode::Internal, msg)
    }

    /// 参数不对。
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(LocalErrorCode::InvalidRequest, msg)
    }

    /// 找不到。
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(LocalErrorCode::NotFound, msg)
    }

    /// 已锁定。
    pub fn locked() -> Self {
        Self::new(LocalErrorCode::Locked, "已锁定，请先解锁")
    }

    /// 还没初始化。
    pub fn not_initialized() -> Self {
        Self::new(
            LocalErrorCode::NotInitialized,
            "还没初始化，请先运行 pw init 或 pw join",
        )
    }

    /// 当前模式不支持。
    pub fn wrong_mode(msg: impl Into<String>) -> Self {
        Self::new(LocalErrorCode::WrongMode, msg)
    }

    /// 渠道不允许。
    pub fn channel_not_allowed(msg: impl Into<String>) -> Self {
        Self::denied(DeniedReason::ChannelNotAllowed, msg)
    }

    /// 错误码（`denied` 返回 `None`）。
    pub fn code(&self) -> Option<&LocalErrorCode> {
        match self {
            AgentError::Local(e) => Some(&e.code),
            AgentError::Denied(_) => None,
        }
    }

    /// 转成响应。
    pub fn into_response(self) -> Response {
        match self {
            AgentError::Local(e) => Response::Error(e),
            AgentError::Denied(d) => Response::Denied(d),
        }
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentError::Local(e) => write!(f, "{e}"),
            AgentError::Denied(d) => write!(f, "denied: {}", d.message),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<pw_core::Error> for AgentError {
    fn from(e: pw_core::Error) -> Self {
        AgentError::Local(LocalError::from(&e))
    }
}

impl From<rusqlite::Error> for AgentError {
    fn from(e: rusqlite::Error) -> Self {
        // SQLite 的报错只含 SQL 和类型信息；我们存的都是密文，不会带出明文
        AgentError::new(LocalErrorCode::Io, format!("本地库出错：{e}"))
    }
}
