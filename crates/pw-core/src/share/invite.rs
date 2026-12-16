use super::*;
use crate::crypto::{hkdf_sha256, open_raw, seal_with_nonce};
use crate::encoding::{base64url_array, encode_b64};
use crate::keys::to_json;
use crate::model::SecretString;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

/// 由原始邀请确定的上下文 C，不能取自申请人自报字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteContext {
    /// 邀请编号。
    pub inv: Uuid,
    /// 主人账户。
    pub account_id: Uuid,
    /// 分组。
    pub group_id: Uuid,
    /// 初始权限。
    pub role: Role,
    /// 整秒 UTC 截止时间。
    pub expires_at: DateTime<Utc>,
}

/// 已认证的名片字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// 固定 HTTPS 来源。
    pub origin: String,
    /// 主人昵称。
    pub owner_name: String,
    /// 原始分组名。
    pub group_name: String,
    /// 主人验签公钥。
    pub owner_sign_pub: Bytes32,
    /// 对 n 的承诺。
    pub commitment: Bytes32,
}

/// 成员申请。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// 本次身份。
    pub recipient: Recipient,
    /// 原始令牌的 SHA-256。
    pub token_hash: Bytes32,
    /// 邀请 MAC。
    pub mac: Bytes32,
    /// 成员签名。
    pub signature: Bytes64,
}

/// 主人对已固定申请的公布。
#[derive(Clone, PartialEq, Eq)]
pub struct Reveal {
    /// 承诺对应的 n。
    pub nonce: Bytes32,
    /// 绑定申请签名和 n 的主人签名。
    pub owner_signature: Bytes64,
}

/// 邀请链接片段里的 S。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct InviteSecret(Bytes32);

impl InviteSecret {
    /// 为一份新邀请生成暗号。
    pub fn generate<R: CryptoRng + ?Sized>(rng: &mut R) -> Self {
        Self(random_array(rng))
    }
    /// 从已解码链接恢复。
    pub fn from_bytes(bytes: Bytes32) -> Self {
        Self(bytes)
    }
    /// 仅供构造邀请链接和加密记录。
    pub fn as_bytes(&self) -> &Bytes32 {
        &self.0
    }
}

/// 仅用于同一邀请的三把派生钥匙。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct InviteKeys {
    #[zeroize(skip)]
    inv: Uuid,
    auth: Bytes32,
    mac: Bytes32,
    name: Bytes32,
}

impl InviteKeys {
    /// 只在提交申请时发送。
    pub fn auth(&self) -> &Bytes32 {
        &self.auth
    }
    /// 创建邀请时提交的摘要。
    pub fn auth_hash(&self) -> Bytes32 {
        Sha256::digest(self.auth).into()
    }

    fn authenticate(&self, ctx: &InviteContext, bytes: &[u8]) -> Result<Hmac<Sha256>> {
        if ctx.inv != self.inv {
            return Err(Error::Decrypt);
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.mac).expect("HMAC 接受任意长度钥匙");
        mac.update(bytes);
        Ok(mac)
    }
}

/// 以邀请编号的原始 16 字节作盐。
pub fn derive_invite(secret: &InviteSecret, inv: Uuid) -> Result<InviteKeys> {
    let mut k = InviteKeys {
        inv,
        auth: [0; 32],
        mac: [0; 32],
        name: [0; 32],
    };
    let derive = |label: &[u8], out: &mut Bytes32| {
        hkdf_sha256(secret.as_bytes(), inv.as_bytes(), label, out)
    };
    derive(b"1e9pw/v1/share-invite-auth", &mut k.auth)?;
    derive(b"1e9pw/v1/share-invite-mac", &mut k.mac)?;
    derive(b"1e9pw/v1/share-invite-name", &mut k.name)?;
    Ok(k)
}

/// 生成独立于 AEAD nonce 的 n。
pub fn invite_nonce<R: CryptoRng + ?Sized>(rng: &mut R) -> Bytes32 {
    random_array(rng)
}

/// 名片中的随机数承诺。
pub fn commitment(inv: Uuid, nonce: &Bytes32) -> Bytes32 {
    Sha256::new()
        .chain_update(b"1e9pw/v1/share-nonce")
        .chain_update(inv.as_bytes())
        .chain_update(nonce)
        .finalize()
        .into()
}

/// 比对链接中的名片摘要时使用原始密文。
pub fn card_hash(data: &[u8]) -> Bytes32 {
    Sha256::digest(data).into()
}

pub(super) fn seconds(time: DateTime<Utc>) -> Result<u64> {
    if time.timestamp_subsec_nanos() != 0 || time.timestamp() > 253402300799 {
        return Err(invalid());
    }
    time.timestamp().try_into().map_err(|_| invalid())
}

impl InviteContext {
    fn message(&self, label: &[u8]) -> Result<Vec<u8>> {
        let mut msg = label.to_vec();
        msg.extend(self.inv.as_bytes());
        msg.extend(self.account_id.as_bytes());
        msg.extend(self.group_id.as_bytes());
        msg.push(self.role.byte());
        msg.extend(seconds(self.expires_at)?.to_be_bytes());
        Ok(msg)
    }

    fn card_aad(&self) -> String {
        format!(
            "1e9pw/v1/owner-card|{}|{}|{}",
            self.account_id, self.inv, self.group_id
        )
    }
}

impl Card {
    pub(super) fn validate(&self) -> Result<()> {
        nickname(&self.owner_name)?;
        origin(&self.origin)?;
        verifying_key(&self.owner_sign_pub)?;
        Ok(())
    }
    fn mac(&self, k: &InviteKeys, c: &InviteContext) -> Result<Hmac<Sha256>> {
        self.validate()?;
        let mut m = Zeroizing::new(c.message(b"1e9pw/v1/share-owner")?);
        m.extend(self.owner_sign_pub);
        m.extend(self.commitment);
        for field in [&self.origin, &self.owner_name, &self.group_name] {
            append_text(&mut m, field)?;
        }
        k.authenticate(c, &m)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CardPlain {
    origin: String,
    owner_name: String,
    group_name: String,
    owner_sign_pub: String,
    #[serde(with = "base64url_array")]
    commitment: Bytes32,
    #[serde(with = "base64url_array")]
    mac: Bytes32,
}

/// 用 K_mac 认证名片，再用 K_name 封装。
pub fn seal_card<R: CryptoRng + ?Sized>(
    keys: &InviteKeys,
    ctx: &InviteContext,
    card: &Card,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let mac = card.mac(keys, ctx)?.finalize().into_bytes().into();
    let plain = CardPlain {
        origin: card.origin.clone(),
        owner_name: card.owner_name.clone(),
        group_name: card.group_name.clone(),
        owner_sign_pub: encode_b64(&card.owner_sign_pub),
        commitment: card.commitment,
        mac,
    };
    let pt = to_json(&plain)?;
    Ok(seal_with_nonce(
        &keys.name,
        &random_array(rng),
        ctx.card_aad().as_bytes(),
        &pt,
    ))
}

/// 调用方先比对链接里的 card_hash。只返回来源和 MAC 都通过的名片。
pub fn open_card(
    keys: &InviteKeys,
    ctx: &InviteContext,
    origin: &str,
    data: &[u8],
) -> Result<Card> {
    let pt = open_raw(&keys.name, ctx.card_aad().as_bytes(), data)?;
    let p: CardPlain = parse_json(&pt)?;
    if p.origin != origin {
        return Err(Error::Decrypt);
    }
    let card = Card {
        origin: p.origin,
        owner_name: p.owner_name,
        group_name: p.group_name,
        owner_sign_pub: decode_fixed(&p.owner_sign_pub)?,
        commitment: p.commitment,
    };
    card.mac(keys, ctx)?
        .verify_slice(&p.mac)
        .map_err(|_| Error::Decrypt)?;
    Ok(card)
}

impl Claim {
    fn message(&self, ctx: &InviteContext, label: &[u8]) -> Result<Vec<u8>> {
        let mut m = ctx.message(label)?;
        self.recipient.append(&mut m)?;
        m.extend(self.token_hash);
        Ok(m)
    }
    fn mac(&self, keys: &InviteKeys, ctx: &InviteContext) -> Result<Hmac<Sha256>> {
        keys.authenticate(ctx, &self.message(ctx, b"1e9pw/v1/share-member")?)
    }
    fn signed(&self, ctx: &InviteContext) -> Result<Vec<u8>> {
        let mut m = self.message(ctx, b"1e9pw/v1/share-claim")?;
        m.extend(self.mac);
        Ok(m)
    }
    fn reveal_message(&self, ctx: &InviteContext, nonce: &Bytes32) -> Result<Zeroizing<Vec<u8>>> {
        let mut m = Zeroizing::new(ctx.message(b"1e9pw/v1/share-reveal")?);
        m.extend(self.signature);
        m.extend(nonce);
        Ok(m)
    }
}

/// 由原令牌和私钥可确定性重建同一份申请。
pub fn sign_claim(
    keys: &InviteKeys,
    ctx: &InviteContext,
    member: &MemberKeys,
    id: Uuid,
    name: &str,
    token: &SecretString,
) -> Result<Claim> {
    let raw = Zeroizing::new(decode_fixed::<32>(token.expose())?);
    let (member_enc, member_sign) = member.public();
    let recipient = Recipient {
        member_id: id,
        member_name: name.into(),
        member_enc,
        member_sign,
    };
    let mut claim = Claim {
        recipient,
        token_hash: Sha256::digest(&raw[..]).into(),
        mac: [0; 32],
        signature: [0; 64],
    };
    claim.mac = claim.mac(keys, ctx)?.finalize().into_bytes().into();
    claim.signature = SigningKey::from_bytes(&member.sign)
        .sign(&claim.signed(ctx)?)
        .to_bytes();
    Ok(claim)
}

/// 服务器仅检验申请签名。
pub fn verify_claim_signature(ctx: &InviteContext, claim: &Claim) -> Result<()> {
    verify(
        &claim.recipient.member_sign,
        &claim.signed(ctx)?,
        &claim.signature,
    )
}

/// 主人还要用原始邀请的派生钥匙验 MAC。
pub fn verify_claim(keys: &InviteKeys, ctx: &InviteContext, claim: &Claim) -> Result<()> {
    verify_claim_signature(ctx, claim)?;
    claim
        .mac(keys, ctx)?
        .verify_slice(&claim.mac)
        .map_err(|_| Error::Decrypt)
}

/// 主人固定申请后，重新核验申请、名片身份和承诺，再签名公布。
pub fn reveal_claim(
    owner: &OwnerSign,
    keys: &InviteKeys,
    ctx: &InviteContext,
    card: &Card,
    claim: &Claim,
    nonce: &Bytes32,
) -> Result<Reveal> {
    verify_claim(keys, ctx, claim)?;
    if card.owner_sign_pub != owner.public() || commitment(ctx.inv, nonce) != card.commitment {
        return Err(Error::Decrypt);
    }
    Ok(Reveal {
        nonce: *nonce,
        owner_signature: owner.sign(&claim.reveal_message(ctx, nonce)?),
    })
}

pub(super) fn code_bytes(
    secret: &InviteSecret,
    inv: Uuid,
    n: &Bytes32,
    enc: &Bytes32,
    sign: &Bytes32,
    sig: &Bytes64,
) -> Result<Zeroizing<[u8; 4]>> {
    let mut info = Zeroizing::new(Vec::with_capacity(192));
    info.extend(b"1e9pw/v1/share-code");
    info.extend(n);
    info.extend(enc);
    info.extend(sign);
    info.extend(sig);
    let mut bytes = Zeroizing::new([0; 4]);
    hkdf_sha256(secret.as_bytes(), inv.as_bytes(), &info, &mut bytes[..])?;
    Ok(bytes)
}

pub(super) fn code_string(bytes: &[u8; 4]) -> SecretString {
    format!("{:06}", u32::from_be_bytes(*bytes) % 1_000_000).into()
}

/// 双方先验证承诺、原申请与主人公布，全部通过才返回六位码。
pub fn verification_code(
    secret: &InviteSecret,
    ctx: &InviteContext,
    card: &Card,
    claim: &Claim,
    reveal: &Reveal,
) -> Result<SecretString> {
    card.validate()?;
    if commitment(ctx.inv, &reveal.nonce) != card.commitment {
        return Err(Error::Decrypt);
    }
    verify_claim(&derive_invite(secret, ctx.inv)?, ctx, claim)?;
    verify(
        &card.owner_sign_pub,
        &claim.reveal_message(ctx, &reveal.nonce)?,
        &reveal.owner_signature,
    )?;
    let p = &claim.recipient;
    let bytes = code_bytes(
        secret,
        ctx.inv,
        &reveal.nonce,
        &p.member_enc,
        &p.member_sign,
        &reveal.owner_signature,
    )?;
    Ok(code_string(&bytes))
}
