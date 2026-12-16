use super::*;
use crate::crypto::{open, seal, Aad};
use crate::encoding::{base64url_array, encode_b64};
use crate::keys::to_json;
use crate::model::SecretString;
use chrono::{DateTime, SecondsFormat, Utc};

/// 主人库中第 1 版邀请，不随消费状态改写。
#[derive(Clone)]
pub struct ShareInvite {
    /// 邀请和记录编号。
    pub inv: Uuid,
    /// 主人组号。
    pub group_id: Uuid,
    /// 初始权限。
    pub role: Role,
    /// 整秒 UTC。
    pub expires_at: DateTime<Utc>,
    /// 链接暗号 S。
    pub secret: InviteSecret,
    /// 公布前保密的 n。
    pub nonce: Bytes32,
    /// 固定的名片密文摘要。
    pub card_hash: Bytes32,
}

impl Drop for ShareInvite {
    fn drop(&mut self) {
        self.nonce.zeroize();
    }
}

/// 成员本机的加密待办材料，重启后用它重建原申请。
#[derive(Clone)]
pub struct Pending {
    /// 原始邀请。
    pub context: InviteContext,
    /// 已验名片。
    pub card: Card,
    /// 本次成员编号。
    pub member_id: Uuid,
    /// 成员昵称。
    pub member_name: String,
    /// 本次独立私钥。
    pub keys: MemberKeys,
    /// 32 字节令牌的 base64url。
    pub token: SecretString,
    /// 邀请暗号。
    pub secret: InviteSecret,
    /// 是否已确认服务器接受申请。
    pub claimed: bool,
    /// 已验证的主人公布。
    pub reveal: Option<Reveal>,
}

/// 成员自己的连接记录。
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ShareLink {
    /// 第 1 版。
    Active(ActiveLink),
    /// 第 2 版，终态。
    Left,
}

/// 首份授权验收后固定的连接材料。
#[derive(Clone)]
pub struct ActiveLink {
    /// 固定的 HTTPS 来源。
    pub origin: String,
    /// 主人账户。
    pub account_id: Uuid,
    /// 主人组号。
    pub group_id: Uuid,
    /// 成员编号。
    pub member_id: Uuid,
    /// 成员昵称。
    pub member_name: String,
    /// 主人昵称。
    pub owner_name: String,
    /// 固定的主人公钥。
    pub owner_sign_pub: Bytes32,
    /// 名片权限。
    pub initial_role: Role,
    /// 首份授权的序号。
    pub joined_seq: u64,
    /// 成员令牌。
    pub token: SecretString,
    /// 成员私钥。
    pub keys: MemberKeys,
}

fn timestamp(t: DateTime<Utc>) -> Result<String> {
    invite::seconds(t)?;
    Ok(t.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn parse_time(s: &str) -> Result<DateTime<Utc>> {
    let time = s.parse().map_err(|_| invalid())?;
    if timestamp(time)? != s {
        return Err(invalid());
    }
    Ok(time)
}

fn secret(bytes: &Bytes32) -> SecretString {
    encode_b64(bytes).into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InvitePlain {
    inv: String,
    group_id: String,
    role: Role,
    expires_at: String,
    secret: SecretString,
    nonce: SecretString,
    #[serde(with = "base64url_array")]
    card_hash: Bytes32,
}

fn invite_aad(a: Uuid, inv: Uuid) -> Aad {
    Aad::raw(format!("1e9pw/v1/share-invite|{a}|{inv}|1"))
}

/// 用主人 AMK 加密一份不可改写的邀请。
pub fn seal_invite<R: CryptoRng + ?Sized>(
    amk: &AccountMasterKey,
    account: Uuid,
    invite: &ShareInvite,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let pt = to_json(&InvitePlain {
        inv: invite.inv.to_string(),
        group_id: invite.group_id.to_string(),
        role: invite.role,
        expires_at: timestamp(invite.expires_at)?,
        secret: secret(invite.secret.as_bytes()),
        nonce: secret(&invite.nonce),
        card_hash: invite.card_hash,
    })?;
    Ok(seal(amk, &invite_aad(account, invite.inv), &pt, rng))
}

/// 解开历史邀请，是否过期由处理邀请的调用方判断。
pub fn open_invite(
    amk: &AccountMasterKey,
    account: Uuid,
    inv: Uuid,
    data: &[u8],
) -> Result<ShareInvite> {
    let pt = open(amk, &invite_aad(account, inv), data)?;
    let p: InvitePlain = parse_json(&pt)?;
    if parse_id(&p.inv)? != inv {
        return Err(Error::Decrypt);
    }
    Ok(ShareInvite {
        inv,
        group_id: parse_id(&p.group_id)?,
        role: p.role,
        expires_at: parse_time(&p.expires_at)?,
        secret: InviteSecret::from_bytes(decode_fixed(p.secret.expose())?),
        nonce: decode_fixed(p.nonce.expose())?,
        card_hash: p.card_hash,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingPlain {
    inv: String,
    account_id: String,
    group_id: String,
    origin: String,
    owner_name: String,
    group_name: String,
    owner_sign_pub: String,
    #[serde(with = "base64url_array")]
    commitment: Bytes32,
    role: Role,
    expires_at: String,
    member_id: String,
    member_name: String,
    member_enc_sk: SecretString,
    member_sign_sk: SecretString,
    token: SecretString,
    secret: SecretString,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    claimed: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    nonce: Option<SecretString>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    owner_signature: Option<SecretString>,
}

impl Pending {
    fn validate(&self) -> Result<()> {
        self.card.validate()?;
        let c = &self.context;
        let keys = derive_invite(&self.secret, c.inv)?;
        let claim = sign_claim(
            &keys,
            c,
            &self.keys,
            self.member_id,
            &self.member_name,
            &self.token,
        )?;
        if let Some(reveal) = &self.reveal {
            if !self.claimed {
                return Err(invalid());
            }
            verification_code(&self.secret, c, &self.card, &claim, reveal)?;
        }
        Ok(())
    }
}

fn pending_aad(a: Uuid, id: Uuid) -> Aad {
    Aad::raw(format!("1e9pw/v1/share-pending|{a}|{id}"))
}

/// 每次待办变更都重新加密，不存核对码。
pub fn seal_pending<R: CryptoRng + ?Sized>(
    amk: &AccountMasterKey,
    account: Uuid,
    join_id: Uuid,
    pending: &Pending,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let p = pending;
    p.validate()?;
    let c = &p.context;
    let card = &p.card;
    let pt = to_json(&PendingPlain {
        inv: c.inv.to_string(),
        account_id: c.account_id.to_string(),
        group_id: c.group_id.to_string(),
        origin: card.origin.clone(),
        owner_name: card.owner_name.clone(),
        group_name: card.group_name.clone(),
        owner_sign_pub: encode_b64(&card.owner_sign_pub),
        commitment: card.commitment,
        role: c.role,
        expires_at: timestamp(c.expires_at)?,
        member_id: p.member_id.to_string(),
        member_name: p.member_name.clone(),
        member_enc_sk: secret(&p.keys.enc),
        member_sign_sk: secret(&p.keys.sign),
        token: p.token.clone(),
        secret: secret(p.secret.as_bytes()),
        claimed: p.claimed,
        nonce: p.reveal.as_ref().map(|r| secret(&r.nonce)),
        owner_signature: p
            .reveal
            .as_ref()
            .map(|r| encode_b64(&r.owner_signature).into()),
    })?;
    Ok(seal(amk, &pending_aad(account, join_id), &pt, rng))
}

/// 恢复待办，重新验证已经保存的公布。
pub fn open_pending(
    amk: &AccountMasterKey,
    account: Uuid,
    join_id: Uuid,
    data: &[u8],
) -> Result<Pending> {
    let pt = open(amk, &pending_aad(account, join_id), data)?;
    let p: PendingPlain = parse_json(&pt)?;
    let reveal = match (p.nonce, p.owner_signature) {
        (None, None) => None,
        (Some(n), Some(sig)) => Some(Reveal {
            nonce: decode_fixed(n.expose())?,
            owner_signature: decode_fixed(sig.expose())?,
        }),
        _ => return Err(invalid()),
    };
    let pending = Pending {
        context: InviteContext {
            inv: parse_id(&p.inv)?,
            account_id: parse_id(&p.account_id)?,
            group_id: parse_id(&p.group_id)?,
            role: p.role,
            expires_at: parse_time(&p.expires_at)?,
        },
        card: Card {
            origin: p.origin,
            owner_name: p.owner_name,
            group_name: p.group_name,
            owner_sign_pub: decode_fixed(&p.owner_sign_pub)?,
            commitment: p.commitment,
        },
        member_id: parse_id(&p.member_id)?,
        member_name: p.member_name,
        keys: MemberKeys {
            enc: decode_fixed(p.member_enc_sk.expose())?,
            sign: decode_fixed(p.member_sign_sk.expose())?,
        },
        token: p.token,
        secret: InviteSecret::from_bytes(decode_fixed(p.secret.expose())?),
        claimed: p.claimed,
        reveal,
    };
    pending.validate()?;
    Ok(pending)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "state", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
enum LinkPlain {
    Active {
        origin: String,
        account_id: String,
        group_id: String,
        member_id: String,
        member_name: String,
        owner_name: String,
        owner_sign_pub: String,
        initial_role: Role,
        joined_seq: u64,
        token: SecretString,
        member_enc_sk: SecretString,
        member_sign_sk: SecretString,
    },
    Left {},
}

impl ActiveLink {
    fn validate(&self) -> Result<()> {
        origin(&self.origin)?;
        nickname(&self.owner_name)?;
        nickname(&self.member_name)?;
        verifying_key(&self.owner_sign_pub)?;
        if self.joined_seq == 0 {
            return Err(invalid());
        }
        let _raw = Zeroizing::new(decode_fixed::<32>(self.token.expose())?);
        Ok(())
    }
}

fn link_aad(a: Uuid, id: Uuid, v: u64) -> Aad {
    Aad::raw(format!("1e9pw/v1/share-link|{a}|{id}|{v}"))
}
fn bad_link_version() -> Error {
    Error::Version("连接版本与状态不符".into())
}

/// 连接只允许第 1 版 active 和第 2 版 left。
pub fn seal_link<R: CryptoRng + ?Sized>(
    amk: &AccountMasterKey,
    account: Uuid,
    link_id: Uuid,
    version: u64,
    link: &ShareLink,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let wire = match (version, link) {
        (1, ShareLink::Active(l)) => {
            l.validate()?;
            LinkPlain::Active {
                origin: l.origin.clone(),
                account_id: l.account_id.to_string(),
                group_id: l.group_id.to_string(),
                member_id: l.member_id.to_string(),
                member_name: l.member_name.clone(),
                owner_name: l.owner_name.clone(),
                owner_sign_pub: encode_b64(&l.owner_sign_pub),
                initial_role: l.initial_role,
                joined_seq: l.joined_seq,
                token: l.token.clone(),
                member_enc_sk: secret(&l.keys.enc),
                member_sign_sk: secret(&l.keys.sign),
            }
        }
        (2, ShareLink::Left) => LinkPlain::Left {},
        _ => return Err(bad_link_version()),
    };
    Ok(seal(
        amk,
        &link_aad(account, link_id, version),
        &to_json(&wire)?,
        rng,
    ))
}

/// 用成员账户 AMK 解开对应版本的连接。
pub fn open_link(
    amk: &AccountMasterKey,
    account: Uuid,
    link_id: Uuid,
    version: u64,
    data: &[u8],
) -> Result<ShareLink> {
    if !(1..=2).contains(&version) {
        return Err(bad_link_version());
    }
    let pt = open(amk, &link_aad(account, link_id, version), data)?;
    match (version, parse_json(&pt)?) {
        (
            1,
            LinkPlain::Active {
                origin,
                account_id,
                group_id,
                member_id,
                member_name,
                owner_name,
                owner_sign_pub,
                initial_role,
                joined_seq,
                token,
                member_enc_sk,
                member_sign_sk,
            },
        ) => {
            let link = ActiveLink {
                origin,
                account_id: parse_id(&account_id)?,
                group_id: parse_id(&group_id)?,
                member_id: parse_id(&member_id)?,
                member_name,
                owner_name,
                owner_sign_pub: decode_fixed(&owner_sign_pub)?,
                initial_role,
                joined_seq,
                token,
                keys: MemberKeys {
                    enc: decode_fixed(member_enc_sk.expose())?,
                    sign: decode_fixed(member_sign_sk.expose())?,
                },
            };
            link.validate()?;
            Ok(ShareLink::Active(link))
        }
        (2, LinkPlain::Left {}) => Ok(ShareLink::Left),
        _ => Err(bad_link_version()),
    }
}
