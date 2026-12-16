use super::*;
use crate::encoding::{base64url_array, encode_b64, Base64Url};
use crate::keys::{to_json, GroupKey};
use crate::model::SecretString;
use crate::record::check_not_rollback;
use hpke::{aead::ChaCha20Poly1305, kdf::HkdfSha256, OpModeR, OpModeS};
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

/// 授权或终态撤销。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRole {
    /// 成员权限。
    Active(Role),
    /// 终态，无 HPKE 密文。
    Revoked,
}

impl GrantRole {
    fn label(self) -> &'static str {
        match self {
            Self::Active(Role::Read) => "read",
            Self::Active(Role::Edit) => "edit",
            Self::Revoked => "revoked",
        }
    }
}

/// 从信封之外确定的记录位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantContext {
    /// 主人账户。
    pub account_id: Uuid,
    /// 分组。
    pub group_id: Uuid,
    /// 成员编号，也是记录编号。
    pub member_id: Uuid,
    /// 本成员的授权记录版本。
    pub version: u64,
}

/// 主人签署的授权元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// 授权位置。
    pub context: GrantContext,
    /// 已核准的收件人。
    pub recipient: Recipient,
    /// 权限或撤销标志。
    pub role: GrantRole,
    /// 主人 group_key 的记录版本。
    pub gk_version: u64,
}

type Encapped = <X25519HkdfSha256 as Kem>::EncappedKey;
type PublicKey = <X25519HkdfSha256 as Kem>::PublicKey;

fn hpke_seal<R: CryptoRng + ?Sized>(
    pk: &Bytes32,
    info: &[u8],
    aad: &[u8],
    pt: &[u8],
    mut rng: &mut R,
) -> Result<(Bytes32, Vec<u8>)> {
    let pk = PublicKey::from_bytes(pk).map_err(|_| Error::Decrypt)?;
    let (enc, mut sender) = hpke::setup_sender_with_rng::<
        ChaCha20Poly1305,
        HkdfSha256,
        X25519HkdfSha256,
    >(&OpModeS::Base, &pk, info, &mut rng)
    .map_err(|_| Error::Decrypt)?;
    let ct = sender.seal(pt, aad).map_err(|_| Error::Decrypt)?;
    Ok((enc.to_bytes().into(), ct))
}

fn hpke_open(
    sk: &PrivateKey,
    enc: &Bytes32,
    info: &[u8],
    aad: &[u8],
    ct: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let enc = Encapped::from_bytes(enc).map_err(|_| Error::Decrypt)?;
    let mut receiver = hpke::setup_receiver::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
        &OpModeR::Base,
        sk,
        &enc,
        info,
    )
    .map_err(|_| Error::Decrypt)?;
    receiver
        .open(ct, aad)
        .map(Zeroizing::new)
        .map_err(|_| Error::Decrypt)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    account_id: String,
    group_id: String,
    member_id: String,
    member_name: String,
    member_enc: String,
    member_sign: String,
    role: String,
    gk_version: u64,
    version: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    enc: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    ct: Option<Base64Url>,
    #[serde(with = "base64url_array")]
    signature: Bytes64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wrapped {
    gk: SecretString,
}

impl Grant {
    pub(super) fn validate(&self) -> Result<()> {
        check_not_rollback(0, self.context.version)?;
        check_not_rollback(0, self.gk_version)?;
        if self.context.member_id != self.recipient.member_id {
            return Err(Error::Decrypt);
        }
        if self.role == GrantRole::Revoked && self.context.version == 1 {
            return Err(Error::Version("首版不能撤销".into()));
        }
        Ok(())
    }
    fn hpke_context(&self) -> Result<(String, String)> {
        if self.role == GrantRole::Revoked {
            return Err(Error::Decrypt);
        }
        let c = &self.context;
        let ids = format!(
            "{}|{}|{}|{}",
            c.account_id, c.group_id, c.member_id, self.gk_version
        );
        Ok((
            format!("1e9pw/v1/group-share|{ids}"),
            format!(
                "1e9pw/v1/group-share-aad|{ids}|{}|{}",
                c.version,
                self.role.label()
            ),
        ))
    }

    fn message(&self, enc: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
        self.validate()?;
        let mut m = b"1e9pw/v1/group-share-sign".to_vec();
        m.extend(self.context.account_id.as_bytes());
        m.extend(self.context.group_id.as_bytes());
        self.recipient.append(&mut m)?;
        m.push(match self.role {
            GrantRole::Active(role) => role.byte(),
            GrantRole::Revoked => 3,
        });
        m.extend(self.gk_version.to_be_bytes());
        m.extend(self.context.version.to_be_bytes());
        m.extend(Sha256::new().chain_update(enc).chain_update(ct).finalize());
        Ok(m)
    }

    fn signed(&self, owner: &OwnerSign, encrypted: Option<(Bytes32, Vec<u8>)>) -> Result<Vec<u8>> {
        let (enc, ct, signature) = match encrypted {
            Some((enc, ct)) => {
                let sig = owner.sign(&self.message(&enc, &ct)?);
                (Some(encode_b64(&enc)), Some(ct.into()), sig)
            }
            None => (None, None, owner.sign(&self.message(&[], &[])?)),
        };
        let c = self.context;
        let p = &self.recipient;
        let wire = Envelope {
            account_id: c.account_id.to_string(),
            group_id: c.group_id.to_string(),
            member_id: c.member_id.to_string(),
            member_name: p.member_name.clone(),
            member_enc: encode_b64(&p.member_enc),
            member_sign: encode_b64(&p.member_sign),
            role: self.role.label().into(),
            gk_version: self.gk_version,
            version: c.version,
            enc,
            ct,
            signature,
        };
        serde_json::to_vec(&wire).map_err(|e| crate::error::json_error(&e))
    }
}

/// 为有效收件人独立封装一份 GK，签名覆盖完整授权与密文摘要。
pub fn seal_group_share<R: CryptoRng + ?Sized>(
    owner: &OwnerSign,
    grant: &Grant,
    gk: &GroupKey,
    rng: &mut R,
) -> Result<Vec<u8>> {
    grant.validate()?;
    let (info, aad) = grant.hpke_context()?;
    let pt = to_json(&Wrapped {
        gk: encode_b64(gk.as_bytes()).into(),
    })?;
    let sealed = hpke_seal(
        &grant.recipient.member_enc,
        info.as_bytes(),
        aad.as_bytes(),
        &pt,
        rng,
    )?;
    grant.signed(owner, Some(sealed))
}

/// 对旧代 k 和下一记录版本签署撤销，不产生封装。
pub fn sign_revocation(owner: &OwnerSign, grant: &Grant) -> Result<Vec<u8>> {
    if grant.role != GrantRole::Revoked {
        return Err(invalid());
    }
    grant.signed(owner, None)
}

struct Verified {
    grant: Grant,
    encrypted: Option<(Bytes32, Base64Url)>,
}

fn verified(pk: &Bytes32, ctx: &GrantContext, data: &[u8]) -> Result<Verified> {
    let w: Envelope = parse_json(data)?;
    if parse_id(&w.account_id)? != ctx.account_id
        || parse_id(&w.group_id)? != ctx.group_id
        || parse_id(&w.member_id)? != ctx.member_id
        || w.version != ctx.version
    {
        return Err(Error::Decrypt);
    }
    let role = match w.role.as_str() {
        "read" => GrantRole::Active(Role::Read),
        "edit" => GrantRole::Active(Role::Edit),
        "revoked" => GrantRole::Revoked,
        _ => return Err(invalid()),
    };
    let recipient = Recipient {
        member_id: ctx.member_id,
        member_name: w.member_name,
        member_enc: decode_fixed(&w.member_enc)?,
        member_sign: decode_fixed(&w.member_sign)?,
    };
    let grant = Grant {
        context: *ctx,
        recipient,
        role,
        gk_version: w.gk_version,
    };
    let encrypted = match (role, w.enc, w.ct) {
        (GrantRole::Revoked, None, None) => {
            verify(pk, &grant.message(&[], &[])?, &w.signature)?;
            None
        }
        (GrantRole::Active(_), Some(s), Some(ct)) if ct.as_bytes().len() > 16 => {
            let enc = decode_fixed::<32>(&s)?;
            verify(pk, &grant.message(&enc, ct.as_bytes())?, &w.signature)?;
            Some((enc, ct))
        }
        _ => return Err(Error::Envelope("授权密文与状态不符")),
    };
    Ok(Verified { grant, encrypted })
}

/// 主人设备或备份检查使用，无须收件人私钥。历史连续性另验。
pub fn verify_group_share(owner_pub: &Bytes32, ctx: &GrantContext, data: &[u8]) -> Result<Grant> {
    Ok(verified(owner_pub, ctx, data)?.grant)
}

/// 成员按本地固定的完整收件人验收。首版传名片权限，后续版本由历史检查权限变化。
pub fn open_group_share(
    owner_sign_pub: &Bytes32,
    member: &MemberKeys,
    ctx: &GrantContext,
    expected_recipient: &Recipient,
    expected_role: Option<Role>,
    data: &[u8],
) -> Result<(Grant, GroupKey)> {
    let Verified { grant, encrypted } = verified(owner_sign_pub, ctx, data)?;
    if (ctx.version == 1) != expected_role.is_some()
        || expected_role.is_some_and(|role| grant.role != GrantRole::Active(role))
        || &grant.recipient != expected_recipient
        || expected_recipient.public() != member.public()
    {
        return Err(Error::Decrypt);
    }
    let (enc, ct) = encrypted.ok_or(Error::Decrypt)?;
    let (info, aad) = grant.hpke_context()?;
    let pt = hpke_open(
        &member.private_key(),
        &enc,
        info.as_bytes(),
        aad.as_bytes(),
        ct.as_bytes(),
    )?;
    let wrapped: Wrapped = parse_json(&pt)?;
    Ok((
        grant,
        GroupKey::from_bytes(decode_fixed(wrapped.gk.expose())?),
    ))
}
