//! ssh-agent 协议消息编解码（draft-miller-ssh-agent）。
//!
//! 线格式：`uint32 长度 ‖ byte 类型 ‖ 内容`；内容里的 `string` 是 `uint32 长度 ‖ 字节`（RFC 4251 §5）。
//! 这里只做纯编解码，不碰 IO 以外的东西；服务端和测试用的客户端都用它。

use std::fmt;

use tokio::io::{AsyncRead, AsyncReadExt};
use zeroize::Zeroizing;

use crate::{SignFlags, SignPurpose, SshIdentity};

/// 单条消息最大长度（和 OpenSSH 的 `AGENT_MAX_LEN` 一致：256 KiB）。超过就断开连接。
pub const MAX_MESSAGE_LEN: usize = 256 * 1024;

/// 消息类型号。
pub mod msg {
    /// `SSH_AGENT_FAILURE`
    pub const FAILURE: u8 = 5;
    /// `SSH_AGENT_SUCCESS`
    pub const SUCCESS: u8 = 6;
    /// `SSH_AGENTC_REQUEST_IDENTITIES`
    pub const REQUEST_IDENTITIES: u8 = 11;
    /// `SSH_AGENT_IDENTITIES_ANSWER`
    pub const IDENTITIES_ANSWER: u8 = 12;
    /// `SSH_AGENTC_SIGN_REQUEST`
    pub const SIGN_REQUEST: u8 = 13;
    /// `SSH_AGENT_SIGN_RESPONSE`
    pub const SIGN_RESPONSE: u8 = 14;
    /// `SSH_AGENTC_ADD_IDENTITY`
    pub const ADD_IDENTITY: u8 = 17;
    /// `SSH_AGENTC_REMOVE_IDENTITY`
    pub const REMOVE_IDENTITY: u8 = 18;
    /// `SSH_AGENTC_REMOVE_ALL_IDENTITIES`
    pub const REMOVE_ALL_IDENTITIES: u8 = 19;
    /// `SSH_AGENTC_ADD_SMARTCARD_KEY`
    pub const ADD_SMARTCARD_KEY: u8 = 20;
    /// `SSH_AGENTC_REMOVE_SMARTCARD_KEY`
    pub const REMOVE_SMARTCARD_KEY: u8 = 21;
    /// `SSH_AGENTC_LOCK`
    pub const LOCK: u8 = 22;
    /// `SSH_AGENTC_UNLOCK`
    pub const UNLOCK: u8 = 23;
    /// `SSH_AGENTC_ADD_ID_CONSTRAINED`
    pub const ADD_ID_CONSTRAINED: u8 = 25;
    /// `SSH_AGENTC_ADD_SMARTCARD_KEY_CONSTRAINED`
    pub const ADD_SMARTCARD_KEY_CONSTRAINED: u8 = 26;
    /// `SSH_AGENTC_EXTENSION`
    pub const EXTENSION: u8 = 27;
}

/// 解析出错（格式不对）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
    /// 消息为空或截断。
    #[error("消息截断")]
    Truncated,
    /// 解析完还有多余字节。
    #[error("消息末尾有多余字节")]
    TrailingBytes,
    /// 消息太长。
    #[error("消息太长（{0} 字节）")]
    TooLarge(usize),
    /// 回复类型不对（客户端解析回复时）。
    #[error("意外的回复类型 {0}")]
    UnexpectedType(u8),
}

/// 客户端发来的请求。
#[derive(Clone, PartialEq, Eq)]
pub enum Request {
    /// `REQUEST_IDENTITIES`
    RequestIdentities,
    /// `SIGN_REQUEST`
    Sign {
        /// 公钥 blob。
        key_blob: Vec<u8>,
        /// 待签数据。
        data: Vec<u8>,
        /// flags。
        flags: SignFlags,
    },
    /// 其他类型（增删钥匙、锁定、扩展……），一律回 FAILURE。内容不保留（可能含私钥或口令）。
    Other(u8),
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequestIdentities => f.write_str("RequestIdentities"),
            Self::Sign {
                key_blob,
                data,
                flags,
            } => f
                .debug_struct("Sign")
                .field("key_blob_len", &key_blob.len())
                .field("data_len", &data.len())
                .field("flags", flags)
                .finish(),
            Self::Other(t) => write!(f, "Other({t})"),
        }
    }
}

/// 回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// `FAILURE`
    Failure,
    /// `SUCCESS`
    Success,
    /// `IDENTITIES_ANSWER`
    Identities(Vec<SshIdentity>),
    /// `SIGN_RESPONSE`，内容是签名 blob（`string 算法 ‖ string 签名`）。
    Signature(Vec<u8>),
}

// ---------- 底层读写 ----------

/// 按 RFC 4251 读字段。
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    pub(crate) fn u8(&mut self) -> Result<u8, ProtoError> {
        let (&b, rest) = self.buf.split_first().ok_or(ProtoError::Truncated)?;
        self.buf = rest;
        Ok(b)
    }

    pub(crate) fn u32(&mut self) -> Result<u32, ProtoError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        if self.buf.len() < n {
            return Err(ProtoError::Truncated);
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    pub(crate) fn string(&mut self) -> Result<&'a [u8], ProtoError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    pub(crate) fn finish(&self) -> Result<(), ProtoError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(ProtoError::TrailingBytes)
        }
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s);
}

/// 给消息体加上 4 字节长度前缀。
fn framed(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    put_u32(&mut out, body.len() as u32);
    out.extend_from_slice(&body);
    out
}

// ---------- 请求 ----------

/// 解析请求（`body` 不含长度前缀）。
pub fn parse_request(body: &[u8]) -> Result<Request, ProtoError> {
    if body.len() > MAX_MESSAGE_LEN {
        return Err(ProtoError::TooLarge(body.len()));
    }
    let mut r = Reader::new(body);
    let kind = r.u8()?;
    match kind {
        msg::REQUEST_IDENTITIES => {
            r.finish()?;
            Ok(Request::RequestIdentities)
        }
        msg::SIGN_REQUEST => {
            let key_blob = r.string()?;
            let data = r.string()?;
            let flags = SignFlags(r.u32()?);
            r.finish()?;
            Ok(Request::Sign {
                key_blob: key_blob.to_vec(),
                data: data.to_vec(),
                flags,
            })
        }
        other => Ok(Request::Other(other)),
    }
}

/// 编码请求（含长度前缀）。给客户端和测试用。`Other(t)` 编成只有类型号的消息。
pub fn encode_request(req: &Request) -> Vec<u8> {
    let mut body = Vec::new();
    match req {
        Request::RequestIdentities => body.push(msg::REQUEST_IDENTITIES),
        Request::Sign {
            key_blob,
            data,
            flags,
        } => {
            body.push(msg::SIGN_REQUEST);
            put_string(&mut body, key_blob);
            put_string(&mut body, data);
            put_u32(&mut body, flags.0);
        }
        Request::Other(t) => body.push(*t),
    }
    framed(body)
}

// ---------- 回复 ----------

/// 编码回复（含长度前缀）。超大列表退为空列表，超大签名退为失败。
pub fn encode_response(resp: &Response) -> Vec<u8> {
    let mut body = Vec::new();
    match resp {
        Response::Failure => body.push(msg::FAILURE),
        Response::Success => body.push(msg::SUCCESS),
        Response::Identities(ids) => {
            let mut remaining = MAX_MESSAGE_LEN - 5;
            for id in ids {
                let Some(left) = remaining
                    .checked_sub(8)
                    .and_then(|n| n.checked_sub(id.key_blob.len()))
                    .and_then(|n| n.checked_sub(id.comment.len()))
                else {
                    return encode_response(&Response::Identities(vec![]));
                };
                remaining = left;
            }
            body.push(msg::IDENTITIES_ANSWER);
            put_u32(&mut body, ids.len() as u32);
            for id in ids {
                put_string(&mut body, &id.key_blob);
                put_string(&mut body, id.comment.as_bytes());
            }
        }
        Response::Signature(sig) => {
            if sig.len() > MAX_MESSAGE_LEN - 5 {
                return encode_response(&Response::Failure);
            }
            body.push(msg::SIGN_RESPONSE);
            put_string(&mut body, sig);
        }
    }
    framed(body)
}

/// 解析回复（`body` 不含长度前缀）。注释不是合法 UTF-8 时按有损方式转换。
pub fn parse_response(body: &[u8]) -> Result<Response, ProtoError> {
    if body.len() > MAX_MESSAGE_LEN {
        return Err(ProtoError::TooLarge(body.len()));
    }
    let mut r = Reader::new(body);
    let resp = match r.u8()? {
        msg::FAILURE => Response::Failure,
        msg::SUCCESS => Response::Success,
        msg::IDENTITIES_ANSWER => {
            let n = r.u32()? as usize;
            // 每个条目至少 8 字节，防止离谱的 n 先把内存吃掉。
            let mut ids = Vec::with_capacity(n.min(body.len() / 8));
            for _ in 0..n {
                let key_blob = r.string()?.to_vec();
                let comment = String::from_utf8_lossy(r.string()?).into_owned();
                ids.push(SshIdentity { key_blob, comment });
            }
            Response::Identities(ids)
        }
        msg::SIGN_RESPONSE => Response::Signature(r.string()?.to_vec()),
        other => return Err(ProtoError::UnexpectedType(other)),
    };
    r.finish()?;
    Ok(resp)
}

// ---------- 流 ----------

/// 从流里读一条消息，返回不含长度前缀的消息体。帧开始前正常 EOF 返回 `Ok(None)`；
/// 长度超过 [`MAX_MESSAGE_LEN`] 或为 0 返回 `InvalidData`。
pub async fn read_message<R: AsyncRead + Unpin + ?Sized>(
    r: &mut R,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut len_buf[got..]).await?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        got += n;
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_MESSAGE_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            ProtoError::TooLarge(len),
        ));
    }
    // ADD_IDENTITY 和 UNLOCK 可能含私钥或口令，读取中断也要擦除。
    let mut body = Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut body).await?;
    Ok(Some(std::mem::take(&mut *body)))
}

// ---------- 待签数据的用途 ----------

/// `SSH_MSG_USERAUTH_REQUEST`
const SSH_MSG_USERAUTH_REQUEST: u8 = 50;

/// 从待签数据里看用途（只用于日志 / 确认框）。看不出来返回 [`SignPurpose::Unknown`]。
pub fn sign_purpose(data: &[u8]) -> SignPurpose {
    parse_purpose(data).unwrap_or(SignPurpose::Unknown)
}

fn purpose_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > 256 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if text.chars().any(crate::source::unsafe_display_char) {
        return None;
    }
    Some(text.to_owned())
}

fn parse_purpose(data: &[u8]) -> Option<SignPurpose> {
    if let Some(rest) = data.strip_prefix(b"SSHSIG") {
        let mut r = Reader::new(rest);
        let namespace = purpose_text(r.string().ok()?)?;
        let _reserved = r.string().ok()?;
        let size = match r.string().ok()? {
            b"sha256" => 32,
            b"sha512" => 64,
            _ => return None,
        };
        if r.string().ok()?.len() != size {
            return None;
        }
        r.finish().ok()?;
        return Some(SignPurpose::SshSig { namespace });
    }
    let mut r = Reader::new(data);
    if r.string().ok()?.is_empty() || r.u8().ok()? != SSH_MSG_USERAUTH_REQUEST {
        return None;
    }
    let user = purpose_text(r.string().ok()?)?;
    if r.string().ok()? != b"ssh-connection" {
        return None;
    }
    let method = r.string().ok()?;
    if r.u8().ok()? != 1 || r.string().ok()?.is_empty() || r.string().ok()?.is_empty() {
        return None;
    }
    match method {
        b"publickey" => {}
        b"publickey-hostbound-v00@openssh.com" if !r.string().ok()?.is_empty() => {}
        _ => return None,
    }
    r.finish().ok()?;
    Some(SignPurpose::UserAuth { user })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(framed: &[u8]) -> &[u8] {
        let len = u32::from_be_bytes([framed[0], framed[1], framed[2], framed[3]]) as usize;
        assert_eq!(len, framed.len() - 4);
        &framed[4..]
    }

    #[test]
    fn request_identities_roundtrip() {
        let wire = encode_request(&Request::RequestIdentities);
        assert_eq!(wire, [0, 0, 0, 1, 11]);
        assert_eq!(parse_request(body(&wire)), Ok(Request::RequestIdentities));
    }

    #[test]
    fn sign_request_roundtrip_and_layout() {
        let req = Request::Sign {
            key_blob: b"KEY".to_vec(),
            data: b"DATA!".to_vec(),
            flags: SignFlags(SignFlags::RSA_SHA2_512),
        };
        let wire = encode_request(&req);
        let expected: Vec<u8> = [
            &[0, 0, 0, 21, 13][..],
            &[0, 0, 0, 3],
            b"KEY",
            &[0, 0, 0, 5],
            b"DATA!",
            &[0, 0, 0, 4],
        ]
        .concat();
        assert_eq!(wire, expected);
        assert_eq!(parse_request(body(&wire)), Ok(req));
    }

    #[test]
    fn sign_request_truncated_or_trailing_is_error() {
        let wire = encode_request(&Request::Sign {
            key_blob: vec![1, 2],
            data: vec![3],
            flags: SignFlags(0),
        });
        let b = body(&wire);
        for cut in 1..b.len() {
            assert_eq!(
                parse_request(&b[..cut]),
                Err(ProtoError::Truncated),
                "cut {cut}"
            );
        }
        let mut extra = b.to_vec();
        extra.push(0);
        assert_eq!(parse_request(&extra), Err(ProtoError::TrailingBytes));
        assert_eq!(parse_request(&[]), Err(ProtoError::Truncated));
        // string 长度声明超过剩余字节
        assert_eq!(
            parse_request(&[13, 0xff, 0xff, 0xff, 0xff]),
            Err(ProtoError::Truncated)
        );
    }

    #[test]
    fn other_message_types_are_kept_as_other() {
        for t in [
            msg::ADD_IDENTITY,
            msg::REMOVE_IDENTITY,
            msg::REMOVE_ALL_IDENTITIES,
            msg::ADD_SMARTCARD_KEY,
            msg::REMOVE_SMARTCARD_KEY,
            msg::LOCK,
            msg::UNLOCK,
            msg::ADD_ID_CONSTRAINED,
            msg::ADD_SMARTCARD_KEY_CONSTRAINED,
            msg::EXTENSION,
            200,
        ] {
            // 带一些内容（比如 ADD_IDENTITY 里的私钥），解析时丢掉
            assert_eq!(parse_request(&[t, 0, 0, 0, 1, 9]), Ok(Request::Other(t)));
        }
    }

    #[test]
    fn identities_answer_roundtrip_and_layout() {
        let ids = vec![
            SshIdentity {
                key_blob: vec![0xAA],
                comment: "工作机".into(),
            },
            SshIdentity {
                key_blob: vec![1, 2, 3],
                comment: String::new(),
            },
        ];
        let wire = encode_response(&Response::Identities(ids.clone()));
        let comment = "工作机".as_bytes();
        let expected: Vec<u8> = [
            &[12u8, 0, 0, 0, 2][..],
            &[0, 0, 0, 1, 0xAA],
            &(comment.len() as u32).to_be_bytes(),
            comment,
            &[0, 0, 0, 3, 1, 2, 3],
            &[0, 0, 0, 0],
        ]
        .concat();
        assert_eq!(body(&wire), expected.as_slice());
        assert_eq!(parse_response(body(&wire)), Ok(Response::Identities(ids)));

        let empty = encode_response(&Response::Identities(vec![]));
        assert_eq!(empty, [0, 0, 0, 5, 12, 0, 0, 0, 0]);
    }

    #[test]
    fn failure_success_signature_roundtrip() {
        assert_eq!(encode_response(&Response::Failure), [0, 0, 0, 1, 5]);
        assert_eq!(encode_response(&Response::Success), [0, 0, 0, 1, 6]);
        let sig = Response::Signature(vec![9, 8, 7]);
        let wire = encode_response(&sig);
        assert_eq!(wire, [0, 0, 0, 8, 14, 0, 0, 0, 3, 9, 8, 7]);
        assert_eq!(parse_response(body(&wire)), Ok(sig));
        assert_eq!(parse_response(&[99]), Err(ProtoError::UnexpectedType(99)));
    }

    #[test]
    fn bounded_responses_and_direct_parsers() {
        let oversized = vec![msg::FAILURE; MAX_MESSAGE_LEN + 1];
        assert!(matches!(
            parse_request(&oversized),
            Err(ProtoError::TooLarge(_))
        ));
        assert!(matches!(
            parse_response(&oversized),
            Err(ProtoError::TooLarge(_))
        ));
        let mut ids = vec![SshIdentity {
            key_blob: vec![1],
            comment: "a".repeat(MAX_MESSAGE_LEN - 14),
        }];
        assert_eq!(
            encode_response(&Response::Identities(ids.clone())).len(),
            MAX_MESSAGE_LEN + 4
        );
        ids[0].comment.push('x');
        let frame = encode_response(&Response::Identities(ids));
        assert_eq!(
            parse_response(body(&frame)),
            Ok(Response::Identities(vec![]))
        );
        assert_eq!(
            encode_response(&Response::Signature(oversized)),
            encode_response(&Response::Failure)
        );
    }

    #[test]
    fn huge_identity_count_does_not_preallocate() {
        let b = [12u8, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(parse_response(&b), Err(ProtoError::Truncated));
    }

    #[test]
    fn debug_of_sign_request_hides_content() {
        let req = Request::Sign {
            key_blob: vec![1; 3],
            data: b"secret-ish".to_vec(),
            flags: SignFlags(0),
        };
        let s = format!("{req:?}");
        assert!(!s.contains("115"), "{s}"); // 's' 的字节值不出现
        assert!(s.contains("data_len: 10"), "{s}");
    }

    #[tokio::test]
    async fn read_message_handles_eof_and_limits() {
        let mut empty: &[u8] = &[];
        assert!(read_message(&mut empty).await.unwrap().is_none());

        let mut two: &[u8] = &[0, 0, 0, 1, 11, 0, 0, 0, 1, 5];
        assert_eq!(read_message(&mut two).await.unwrap(), Some(vec![11]));
        assert_eq!(read_message(&mut two).await.unwrap(), Some(vec![5]));
        assert!(read_message(&mut two).await.unwrap().is_none());

        let mut partial_header: &[u8] = &[0, 0];
        assert_eq!(
            read_message(&mut partial_header).await.unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        let mut partial_body: &[u8] = &[0, 0, 0, 5, 1];
        assert_eq!(
            read_message(&mut partial_body).await.unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );

        let too_big = ((MAX_MESSAGE_LEN + 1) as u32).to_be_bytes();
        let mut r: &[u8] = &too_big;
        assert_eq!(
            read_message(&mut r).await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let mut zero: &[u8] = &[0, 0, 0, 0];
        assert_eq!(
            read_message(&mut zero).await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    fn userauth_data(user: &str, method: &str) -> Vec<u8> {
        let mut d = Vec::new();
        put_string(&mut d, &[7u8; 32]);
        d.push(SSH_MSG_USERAUTH_REQUEST);
        put_string(&mut d, user.as_bytes());
        put_string(&mut d, b"ssh-connection");
        put_string(&mut d, method.as_bytes());
        d.push(1);
        put_string(&mut d, b"ssh-ed25519");
        put_string(&mut d, b"blob");
        if method == "publickey-hostbound-v00@openssh.com" {
            put_string(&mut d, b"host key");
        }
        d
    }

    #[test]
    fn purpose_userauth() {
        assert_eq!(
            sign_purpose(&userauth_data("git", "publickey")),
            SignPurpose::UserAuth { user: "git".into() }
        );
        assert_eq!(
            sign_purpose(&userauth_data(
                "aura",
                "publickey-hostbound-v00@openssh.com"
            )),
            SignPurpose::UserAuth {
                user: "aura".into()
            }
        );
        assert_eq!(
            sign_purpose(&userauth_data("git", "password")),
            SignPurpose::Unknown
        );
    }

    #[test]
    fn purpose_sshsig() {
        let mut d = b"SSHSIG".to_vec();
        put_string(&mut d, b"git");
        put_string(&mut d, b"");
        put_string(&mut d, b"sha512");
        put_string(&mut d, &[0u8; 64]);
        assert_eq!(
            sign_purpose(&d),
            SignPurpose::SshSig {
                namespace: "git".into()
            }
        );
        assert_eq!(sign_purpose(b"SSHSIG"), SignPurpose::Unknown);
    }

    #[test]
    fn untrusted_purpose_cannot_inject_confirmation_text() {
        for name in ["git\nallowed", "\u{202e}git", &"a".repeat(1024)] {
            assert_eq!(
                sign_purpose(&userauth_data(name, "publickey")),
                SignPurpose::Unknown
            );
            let mut d = b"SSHSIG".to_vec();
            put_string(&mut d, name.as_bytes());
            put_string(&mut d, b"");
            put_string(&mut d, b"sha512");
            put_string(&mut d, &[0; 64]);
            assert_eq!(sign_purpose(&d), SignPurpose::Unknown);
        }
        let mut truncated = userauth_data("git", "publickey");
        truncated.pop();
        assert_eq!(sign_purpose(&truncated), SignPurpose::Unknown);
        assert_eq!(sign_purpose(b"SSHSIG\0\0\0\x03git"), SignPurpose::Unknown);
    }

    #[test]
    fn purpose_garbage_is_unknown() {
        assert_eq!(sign_purpose(b""), SignPurpose::Unknown);
        assert_eq!(sign_purpose(&[0xff; 10]), SignPurpose::Unknown);
    }
}
