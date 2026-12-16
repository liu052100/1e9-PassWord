//! share-v1 的身份、邀请、授权、加密记录和换钥匙，见《加密与数据格式》§11。
//! 调用方固定名片摘要和原申请，按连接持久化验过的版本、信封和游标。
use serde::{Deserialize, Serialize};

/// 成员权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 只读。
    Read,
    /// 可编辑条目。
    Edit,
}

#[cfg(test)]
mod tests;

mod grant;
mod invite;
mod records;
mod rotation;

pub use crate::account::{change_identity_password, enable_sharing, unlock_identity};
pub use grant::*;
pub use invite::*;
pub use records::*;
pub use rotation::*;

use crate::encoding::decode_b64;
use crate::keys::AccountMasterKey;
use crate::rng::{random_array, CryptoRng};
use crate::{Error, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hpke::{kem::X25519HkdfSha256, Deserializable, Kem, Serializable};
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

type Bytes32 = [u8; 32];
type Bytes64 = [u8; 64];
type PrivateKey = <X25519HkdfSha256 as Kem>::PrivateKey;

macro_rules! redacted {
    ($($name:ident),*) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "(***)"))
            }
        }
    )*};
}
redacted!(
    OwnerSign,
    MemberKeys,
    InviteKeys,
    InviteSecret,
    ShareInvite,
    Pending,
    ActiveLink,
    Reveal
);

/// 解锁后的账户身份。
#[derive(Debug, Clone)]
pub struct Identity {
    /// 账户主钥匙。
    pub amk: AccountMasterKey,
    /// 首次启用共享前为空。
    pub owner_sign: Option<OwnerSign>,
}

/// 主人 Ed25519 种子，只随钥匙包保存。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct OwnerSign(pub(crate) Bytes32);

impl OwnerSign {
    /// 需固定在名片和连接里的验签公钥。
    pub fn public(&self) -> Bytes32 {
        SigningKey::from_bytes(&self.0).verifying_key().to_bytes()
    }

    fn sign(&self, msg: &[u8]) -> Bytes64 {
        SigningKey::from_bytes(&self.0).sign(msg).to_bytes()
    }
}

/// 单次加入使用的两份独立私钥材料。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MemberKeys {
    enc: Bytes32,
    sign: Bytes32,
}

impl MemberKeys {
    /// 生成独立的 X25519 原始私钥和 Ed25519 种子。
    pub fn generate<R: CryptoRng + ?Sized>(rng: &mut R) -> Self {
        Self {
            enc: random_array(rng),
            sign: random_array(rng),
        }
    }
    fn private_key(&self) -> PrivateKey {
        PrivateKey::from_bytes(&self.enc).expect("固定 32 字节 X25519 私钥")
    }
    /// 依次为加密公钥和验签公钥。
    pub fn public(&self) -> (Bytes32, Bytes32) {
        (
            X25519HkdfSha256::sk_to_pk(&self.private_key())
                .to_bytes()
                .into(),
            SigningKey::from_bytes(&self.sign)
                .verifying_key()
                .to_bytes(),
        )
    }
}

/// 申请和授权共同绑定的收件人 P。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    /// 每次加入独立生成的编号。
    pub member_id: Uuid,
    /// 成员昵称。
    pub member_name: String,
    /// X25519 公钥。
    pub member_enc: Bytes32,
    /// Ed25519 公钥。
    pub member_sign: Bytes32,
}

impl Recipient {
    fn public(&self) -> (Bytes32, Bytes32) {
        (self.member_enc, self.member_sign)
    }
    fn append(&self, out: &mut Vec<u8>) -> Result<()> {
        nickname(&self.member_name)?;
        verifying_key(&self.member_sign)?;
        if self.member_enc == [0; 32] {
            return Err(Error::Decrypt);
        }
        out.extend(self.member_id.as_bytes());
        out.extend(self.member_enc);
        out.extend(self.member_sign);
        append_text(out, &self.member_name)
    }
}

impl Role {
    fn byte(self) -> u8 {
        match self {
            Self::Read => 1,
            Self::Edit => 2,
        }
    }
}

fn append_text(out: &mut Vec<u8>, s: &str) -> Result<()> {
    out.extend(u32::try_from(s.len()).map_err(|_| invalid())?.to_be_bytes());
    out.extend(s.as_bytes());
    Ok(())
}

fn verifying_key(bytes: &Bytes32) -> Result<VerifyingKey> {
    let pk = VerifyingKey::from_bytes(bytes).map_err(|_| Error::Decrypt)?;
    if pk.is_weak() || pk.to_edwards().compress().as_bytes() != bytes {
        return Err(Error::Decrypt);
    }
    Ok(pk)
}

fn verify(pk: &Bytes32, msg: &[u8], sig: &Bytes64) -> Result<()> {
    verifying_key(pk)?
        .verify_strict(msg, &Signature::from_bytes(sig))
        .map_err(|_| Error::Decrypt)
}

fn nickname(s: &str) -> Result<()> {
    if !(1..=128).contains(&s.len()) || s.trim() != s || s.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(())
}

fn origin(s: &str) -> Result<()> {
    let url = url::Url::parse(s).map_err(|_| invalid())?;
    if url.scheme() != "https" || url.origin().ascii_serialization() != s {
        return Err(invalid());
    }
    Ok(())
}

fn invalid() -> Error {
    Error::Format("共享数据格式不正确".into())
}

pub(crate) fn decode_fixed<const N: usize>(s: &str) -> Result<[u8; N]> {
    let buf = Zeroizing::new(decode_b64(s)?);
    buf.as_slice()
        .try_into()
        .map_err(|_| Error::KeyFormat("共享字段长度不正确"))
}

// 缺字段才是 None，显式 null 是格式错误。
pub(crate) fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn parse_id(s: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(s).map_err(|_| invalid())?;
    if id.to_string() != s {
        return Err(invalid());
    }
    Ok(id)
}

fn parse_json<'a, T: Deserialize<'a>>(data: &'a [u8]) -> Result<T> {
    serde_json::from_slice(data).map_err(|e| crate::error::json_error(&e))
}
