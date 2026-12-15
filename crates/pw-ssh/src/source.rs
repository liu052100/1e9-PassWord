//! 钥匙来源：pw-agent 实现 [`SshKeySource`]，pw-ssh 通过它列出公钥、取私钥。
//!
//! **分工（接口已定）**：
//! - 实现方（pw-agent）负责：从“SSH 密钥”条目里找钥匙、**敏感度确认**（高敏感每次签名都要本机确认）、
//!   访问日志。确认通过后，把私钥文本（OpenSSH / PEM，无口令）交给 pw-ssh。
//! - pw-ssh 负责：ssh-agent 协议、解析私钥、核对私钥与请求的公钥一致、按 flags 签名。
//!
//! 私钥只在一次签名期间留在内存里（[`SecretString`] 丢弃时擦除），pw-ssh 不缓存。

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use pw_core::model::SecretString;

/// trait 方法返回的 future（手写装箱，保证 `dyn SshKeySource` 可用，不引入 async-trait）。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 调用方进程信息：由 pw-ssh 从操作系统取得（Windows `GetNamedPipeClientProcessId` +
/// `QueryFullProcessImageNameW`，Linux `SO_PEERCRED` + `/proc/<pid>/exe`），**不信任**对方自报。
/// 取不到时为 `None`。只用于日志和确认框里的说明，不当作安全边界。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// 进程号。
    pub pid: Option<u32>,
    /// 程序完整路径。
    pub exe: Option<PathBuf>,
}

pub(crate) fn unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self
            .exe
            .as_ref()
            .map(|p| p.to_string_lossy().replace(unsafe_display_char, "�"));
        match (path, self.pid) {
            (Some(exe), Some(pid)) => write!(f, "{exe} (pid {pid})"),
            (None, Some(pid)) => write!(f, "pid {pid}"),
            (Some(exe), None) => f.write_str(&exe),
            (None, None) => f.write_str("未知进程"),
        }
    }
}

/// 一个可供签名的公钥。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshIdentity {
    /// SSH 线格式的公钥（RFC 4253 §6.6 的 key blob，即 `authorized_keys` 里 base64 解出来的字节）。
    pub key_blob: Vec<u8>,
    /// 注释：`ssh-add -l` 显示的名字，建议用条目标题。
    pub comment: String,
}

impl SshIdentity {
    /// 从 OpenSSH 公钥行（`ssh-ed25519 AAAA… 注释`）构造；`comment` 为 `None` 时用行里自带的注释。
    pub fn from_openssh_public(line: &str, comment: Option<&str>) -> Result<Self, crate::KeyError> {
        let info = crate::keys::parse_public_key(line)?;
        Ok(Self {
            key_blob: info.key_blob,
            comment: comment.map(str::to_owned).unwrap_or(info.comment),
        })
    }

    /// 从私钥文本推出公钥（导入时条目里没填公钥用；高敏感条目请在保存时就算好公钥存进“公钥”字段，
    /// 免得每次列钥匙都要读私钥）。
    pub fn from_private_key(private_key: &str, comment: &str) -> Result<Self, crate::KeyError> {
        let info = crate::keys::public_key_from_private(private_key)?;
        Ok(Self {
            key_blob: info.key_blob,
            comment: comment.to_owned(),
        })
    }
}

/// SSH_AGENTC_SIGN_REQUEST 的 flags（draft-miller-ssh-agent §4.5.1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SignFlags(pub u32);

impl SignFlags {
    /// `SSH_AGENT_RSA_SHA2_256`。
    pub const RSA_SHA2_256: u32 = 0x02;
    /// `SSH_AGENT_RSA_SHA2_512`。
    pub const RSA_SHA2_512: u32 = 0x04;

    /// 是否带了 rsa-sha2-256。
    pub fn rsa_sha2_256(self) -> bool {
        self.0 & Self::RSA_SHA2_256 != 0
    }
    /// 是否带了 rsa-sha2-512。
    pub fn rsa_sha2_512(self) -> bool {
        self.0 & Self::RSA_SHA2_512 != 0
    }
}

/// 用途由请求方控制，仅供日志和确认框参考，不得据此跳过确认。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignPurpose {
    /// SSH 登录（`SSH_MSG_USERAUTH_REQUEST`，publickey 方式）。
    UserAuth {
        /// 要登录的远端用户名。
        user: String,
    },
    /// `ssh-keygen -Y sign` / git 提交签名（SSHSIG）。
    SshSig {
        /// 命名空间，比如 `git`、`file`。
        namespace: String,
    },
    /// 看不出来。
    Unknown,
}

impl fmt::Display for SignPurpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserAuth { user } => write!(f, "SSH 登录（用户 {user}）"),
            Self::SshSig { namespace } => write!(f, "签名（{namespace}）"),
            Self::Unknown => f.write_str("签名"),
        }
    }
}

/// 一次签名请求的上下文，交给 [`SshKeySource::private_key`]。不含待签数据本身。
#[derive(Clone, PartialEq, Eq)]
pub struct SignRequest {
    /// 要用哪把钥匙（SSH 线格式公钥，和 [`SshIdentity::key_blob`] 逐字节比较）。
    pub key_blob: Vec<u8>,
    /// 请求的 flags。
    pub flags: SignFlags,
    /// 用途。
    pub purpose: SignPurpose,
    /// 调用方。
    pub caller: Caller,
}

impl fmt::Debug for SignRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignRequest")
            .field("key_blob_len", &self.key_blob.len())
            .field("flags", &self.flags)
            .field("caller", &self.caller)
            .finish_non_exhaustive()
    }
}

/// 钥匙来源返回的错误。pw-ssh 一律回 `SSH_AGENT_FAILURE`，不区分原因（不向对方泄露状态）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// 密码库已锁定。
    #[error("密码库已锁定")]
    Locked,
    /// 找不到这把钥匙。
    #[error("找不到这把钥匙")]
    NotFound,
    /// 用户拒绝或确认超时。
    #[error("用户拒绝或确认超时")]
    Denied,
    /// 其他错误（说明里不要放密钥值）。
    #[error("{0}")]
    Other(String),
}

/// 私钥与公钥的来源，由 pw-agent 实现。
///
/// 两个方法都可能被并发调用（每个连接一个任务）。
pub trait SshKeySource: Send + Sync {
    /// 列出可用公钥（`ssh-add -l`、ssh 登录前都会调）。**不应弹确认框**，也不应读私钥。
    /// 锁定时建议返回 `Ok(vec![])`；返回 `Err` 时 pw-ssh 也回空列表。
    fn identities<'a>(
        &'a self,
        caller: &'a Caller,
    ) -> BoxFuture<'a, Result<Vec<SshIdentity>, SourceError>>;

    /// 签名前取私钥：实现方按条目敏感度做确认（普通直接放行，高敏感**每次**确认），
    /// 记访问日志（渠道 `ssh`），然后返回私钥文本（OpenSSH `-----BEGIN OPENSSH PRIVATE KEY-----`、
    /// PKCS#8 `-----BEGIN PRIVATE KEY-----`、PKCS#1 `-----BEGIN RSA PRIVATE KEY-----`、
    /// SEC1 `-----BEGIN EC PRIVATE KEY-----`，都必须无口令）。
    ///
    /// pw-ssh 会核对私钥对应的公钥等于 `req.key_blob`，不等就拒签。
    fn private_key<'a>(
        &'a self,
        req: &'a SignRequest,
    ) -> BoxFuture<'a, Result<SecretString, SourceError>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_display_and_request_debug_do_not_echo_untrusted_bytes() {
        let caller = Caller {
            pid: Some(7),
            exe: Some("a\n\u{202e}b".into()),
        };
        assert_eq!(caller.to_string(), "a��b (pid 7)");
        let req = SignRequest {
            caller,
            flags: SignFlags(0),
            purpose: SignPurpose::Unknown,
            key_blob: vec![123; 4],
        };
        assert!(!format!("{req:?}").contains("123"));
    }
}
