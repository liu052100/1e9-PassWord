//! 命令行错误和退出码。

use crate::client::{unexpected, ClientError};
use pw_proto::local::{Denied, LocalError, LocalErrorCode, Response};

/// 退出码：一般错误。
pub const EXIT_ERROR: i32 = 1;
/// 退出码：用法错误（clap 也用 2）。
pub const EXIT_USAGE: i32 = 2;
/// 退出码：被拒绝（人拒绝、超时、渠道不允许，或本程序出于安全拒绝输出明文）。
pub const EXIT_DENIED: i32 = 3;
/// 退出码：pw agent 没运行且拉不起来。
pub const EXIT_NO_AGENT: i32 = 4;
/// 退出码：已锁定。
pub const EXIT_LOCKED: i32 = 5;

/// 命令行错误。消息里不含任何密钥值。
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// agent 返回的错误
    #[error("{}", agent_msg(.0))]
    Agent(LocalError),
    /// agent 拒绝
    #[error("被拒绝：{}", denied_msg(.0))]
    Denied(Denied),
    /// 连接出错
    #[error(transparent)]
    Client(#[from] ClientError),
    /// 用法不对
    #[error("{0}")]
    Usage(String),
    /// 本程序出于安全拒绝（如非终端下显示明文）
    #[error("{0}")]
    Refused(String),
    /// 本机读写出错
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// 其他
    #[error("{0}")]
    Other(String),
}

fn agent_msg(e: &LocalError) -> String {
    let hint = match e.code {
        LocalErrorCode::Locked => "（请先运行 pw unlock）",
        LocalErrorCode::NotInitialized => "（请先运行 pw init 或 pw join）",
        _ => "",
    };
    if e.message.is_empty() {
        format!("{}{hint}", e.code.as_str())
    } else {
        format!("{}{hint}", e.message)
    }
}

fn denied_msg(d: &Denied) -> String {
    use pw_proto::local::DeniedReason::*;
    let reason = match d.reason {
        UserRejected => "用户拒绝了",
        Timeout => "60 秒内没有确认",
        ChannelNotAllowed => "这个渠道不允许这个操作",
        NotAiReadable => "条目没有打开“AI 可读”",
        ChannelDisabled => "这个入口已关闭",
        ShareReadOnly => "共享分组只读",
        OwnerRequired => "只有分组主人能执行此操作",
    };
    if d.message.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}（{}）", d.message)
    }
}

impl CliError {
    /// 进程退出码。
    pub fn exit_code(&self) -> i32 {
        match self {
            CliError::Usage(_) => EXIT_USAGE,
            CliError::Denied(_) | CliError::Refused(_) => EXIT_DENIED,
            CliError::Client(ClientError::NotRunning(_)) => EXIT_NO_AGENT,
            CliError::Agent(e) if e.code == LocalErrorCode::Locked => EXIT_LOCKED,
            _ => EXIT_ERROR,
        }
    }

    /// 机器可读的错误码（`--json` 时输出）。
    pub fn code(&self) -> String {
        match self {
            CliError::Agent(e) => e.code.as_str().to_string(),
            CliError::Denied(d) => format!(
                "denied:{}",
                serde_json::to_value(d.reason)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default()
            ),
            CliError::Client(ClientError::NotRunning(_)) => "agent_not_running".into(),
            CliError::Client(_) => "agent_io".into(),
            CliError::Usage(_) => "usage".into(),
            CliError::Refused(_) => "refused".into(),
            CliError::Io(_) => "io".into(),
            CliError::Other(_) => "error".into(),
        }
    }
}

/// 本模块的结果类型。
pub type Result<T> = std::result::Result<T, CliError>;

/// 把 `denied` / `error` / 意外响应转成错误。
pub fn fail(r: Response) -> CliError {
    match r {
        Response::Denied(d) => CliError::Denied(d),
        other => CliError::Agent(unexpected(other)),
    }
}

/// 取出指定类型的响应：`expect!(resp, Response::Items)`。
#[macro_export]
macro_rules! expect {
    ($r:expr, $pat:path) => {
        match $r {
            $pat(v) => Ok(v),
            other => Err($crate::error::fail(other)),
        }
    };
}

/// 期望 `ok`。
pub fn expect_ok(r: Response) -> Result<()> {
    match r {
        Response::Ok => Ok(()),
        other => Err(fail(other)),
    }
}
