//! 账户：新建、解锁、改主密码。
//!
//! 钥匙包（keyset）是用 AUK 加密的 JSON `{ "amk": "<base64url 32 字节>" }`，
//! 启用共享后增加同样编码的 `owner_sign` 种子。AAD 是 `1e9pw/v1/keyset|{account_id}|{keyset_version}`。
//!
//! 本地模式和同步模式用的是同一套账户信息（账户编号、KDF 参数、盐、钥匙包），
//! 只是同步模式下它还存在服务端一份。

use crate::crypto::{derive_unlock_key, open, seal, Aad, KdfParams, Salt, UnlockKey};
use crate::encoding::{base64url, decode_b64, encode_b64};
use crate::keys::AccountMasterKey;
use crate::model::new_id;
use crate::record::{check_not_rollback, next_version};
use crate::rng::CryptoRng;
use crate::secret_key::SecretKey;
use crate::share::{Identity, OwnerSign};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

/// 加密后的钥匙包。JSON：`{ "version": 1, "ciphertext": "<base64url>" }`
/// （和服务端接口里的 `keyset` 字段一致）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedKeyset {
    /// 钥匙包版本，从 1 开始，每次改主密码 +1
    pub version: u64,
    /// 密文信封
    #[serde(with = "base64url")]
    pub ciphertext: Vec<u8>,
}

/// 解锁需要的、可以公开存放的账户信息（服务端 `GET /v1/account` 返回的就是它）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    /// 账户编号
    pub account_id: Uuid,
    /// KDF 参数
    pub kdf: KdfParams,
    /// 盐
    pub salt: Salt,
    /// 钥匙包
    pub keyset: EncryptedKeyset,
}

impl AccountInfo {
    /// 用主密码和额外密钥解锁，得到 AMK。见 [`unlock`]。
    pub fn unlock(&self, password: &str, secret_key: &SecretKey) -> Result<AccountMasterKey> {
        unlock(
            self.account_id,
            password,
            secret_key,
            &self.kdf,
            &self.salt,
            &self.keyset,
        )
    }
}

/// 新建账户的结果。`secret_key` 要存到设备上并打印进应急卡；`amk` 留在内存里。
#[derive(Debug)]
pub struct NewAccount {
    /// 公开的账户信息（同步模式下传给服务端 `POST /v1/setup`）
    pub info: AccountInfo,
    /// 额外密钥
    pub secret_key: SecretKey,
    /// 账户主钥匙
    pub amk: AccountMasterKey,
}

/// 新建账户：生成账户编号、额外密钥、盐、AMK，用主密码 + 额外密钥加密 AMK（钥匙包版本 1）。
pub fn create_account<R: CryptoRng + ?Sized>(
    password: &str,
    kdf: KdfParams,
    rng: &mut R,
) -> Result<NewAccount> {
    kdf.validate()?;
    let account_id = new_id(rng);
    let secret_key = SecretKey::generate(account_id, rng);
    let salt = Salt::generate(rng);
    let amk = AccountMasterKey::generate(rng);
    let auk = derive_unlock_key(account_id, password, &secret_key, &kdf, &salt)?;
    let keyset = seal_keyset(&auk, account_id, 1, &amk, None, rng);
    Ok(NewAccount {
        info: AccountInfo {
            account_id,
            kdf,
            salt,
            keyset,
        },
        secret_key,
        amk,
    })
}

/// 解锁：由主密码 + 额外密钥算 AUK，解开钥匙包得到 AMK。
///
/// 主密码错、额外密钥错、钥匙包被改动，一律返回 [`Error::UnlockFailed`]，不说明是哪一个。
/// KDF 参数本身不合法时返回 [`Error::Kdf`]（那是账户数据的问题，和密码无关）。
pub fn unlock(
    account_id: Uuid,
    password: &str,
    secret_key: &SecretKey,
    kdf: &KdfParams,
    salt: &Salt,
    keyset: &EncryptedKeyset,
) -> Result<AccountMasterKey> {
    kdf.validate()?;
    check_not_rollback(0, keyset.version).map_err(|_| Error::UnlockFailed)?;
    let auk = derive_unlock_key(account_id, password, secret_key, kdf, salt)?;
    open_keyset(&auk, account_id, keyset)
        .map(|id| id.amk)
        .map_err(|_| Error::UnlockFailed)
}

/// 改主密码的结果：新的盐、KDF 参数、钥匙包（版本 = 旧版本 + 1）。AMK 和下面各层都不变。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordChange {
    /// 新的账户信息（账户编号不变）
    pub info: AccountInfo,
}

fn unlock_current(
    info: &AccountInfo,
    password: &str,
    sk: &SecretKey,
) -> Result<(UnlockKey, Identity)> {
    info.kdf.validate()?;
    check_not_rollback(0, info.keyset.version).map_err(|_| Error::UnlockFailed)?;
    let auk = derive_unlock_key(info.account_id, password, sk, &info.kdf, &info.salt)?;
    let id = open_keyset(&auk, info.account_id, &info.keyset).map_err(|_| Error::UnlockFailed)?;
    Ok((auk, id))
}

/// 同时解锁 AMK 和已有的主人签名身份。
pub fn unlock_identity(info: &AccountInfo, password: &str, sk: &SecretKey) -> Result<Identity> {
    unlock_current(info, password, sk).map(|(_, id)| id)
}

/// 第一次共享重封当前包，已有身份时返回原包。调用方在 CAS 成功后才启用。
pub fn enable_sharing<R: CryptoRng + ?Sized>(
    info: &AccountInfo,
    password: &str,
    sk: &SecretKey,
    rng: &mut R,
) -> Result<(AccountInfo, Identity)> {
    let (auk, mut id) = unlock_current(info, password, sk)?;
    let mut next = info.clone();
    if id.owner_sign.is_none() {
        id.owner_sign = Some(OwnerSign(crate::rng::random_array(rng)));
        next.keyset = reseal(info, &auk, &id, rng)?;
    }
    Ok((next, id))
}

/// 只从即将被替换的版本取 AMK 和签名种子，冲突后须重新解锁胜者。
pub fn change_identity_password<R: CryptoRng + ?Sized>(
    info: &AccountInfo,
    old_password: &str,
    sk: &SecretKey,
    new_password: &str,
    kdf: KdfParams,
    rng: &mut R,
) -> Result<PasswordChange> {
    kdf.validate()?;
    check_not_rollback(0, info.keyset.version)?;
    next_version(info.keyset.version)?;
    let id = unlock_identity(info, old_password, sk)?;
    let account_id = info.account_id;
    let salt = Salt::generate(rng);
    let auk = derive_unlock_key(account_id, new_password, sk, &kdf, &salt)?;
    let keyset = reseal(info, &auk, &id, rng)?;
    Ok(PasswordChange {
        info: AccountInfo {
            account_id,
            kdf,
            salt,
            keyset,
        },
    })
}

fn reseal<R: CryptoRng + ?Sized>(
    info: &AccountInfo,
    auk: &UnlockKey,
    id: &Identity,
    rng: &mut R,
) -> Result<EncryptedKeyset> {
    use ctutils::CtEq;
    let next = seal_keyset(
        auk,
        info.account_id,
        next_version(info.keyset.version)?,
        &id.amk,
        id.owner_sign.as_ref(),
        rng,
    );
    let bad = || Error::KeyFormat("重封后身份不一致");
    let check = open_keyset(auk, info.account_id, &next).map_err(|_| bad())?;
    let same_seed = match (&check.owner_sign, &id.owner_sign) {
        (Some(new), Some(old)) => bool::from(new.0.ct_eq(&old.0)),
        (None, None) => true,
        _ => false,
    };
    if !bool::from(check.amk.as_bytes().ct_eq(id.amk.as_bytes())) || !same_seed {
        return Err(bad());
    }
    Ok(next)
}

#[derive(Deserialize)]
struct KeysetPlain<'a> {
    #[serde(borrow)]
    amk: &'a str,
    #[serde(default, borrow, deserialize_with = "crate::share::present")]
    owner_sign: Option<&'a str>,
}

fn seal_keyset<R: CryptoRng + ?Sized>(
    auk: &UnlockKey,
    account_id: Uuid,
    version: u64,
    amk: &AccountMasterKey,
    owner: Option<&OwnerSign>,
    rng: &mut R,
) -> EncryptedKeyset {
    let mut json = Zeroizing::new(String::with_capacity(128));
    json.push_str("{\"amk\":\"");
    json.push_str(&Zeroizing::new(encode_b64(amk.as_bytes())));
    if let Some(owner) = owner {
        json.push_str("\",\"owner_sign\":\"");
        json.push_str(&Zeroizing::new(encode_b64(&owner.0)));
    }
    json.push_str("\"}");
    EncryptedKeyset {
        version,
        ciphertext: seal(auk, &Aad::keyset(account_id, version), json.as_bytes(), rng),
    }
}

fn open_keyset(auk: &UnlockKey, account_id: Uuid, keyset: &EncryptedKeyset) -> Result<Identity> {
    let pt = open(
        auk,
        &Aad::keyset(account_id, keyset.version),
        &keyset.ciphertext,
    )?;
    let plain: KeysetPlain<'_> =
        serde_json::from_slice(&pt).map_err(|_| Error::Format("钥匙包内容不正确".into()))?;
    let bytes = Zeroizing::new(decode_b64(plain.amk)?);
    let amk = AccountMasterKey::from_slice(&bytes)?;
    let owner_sign = plain
        .owner_sign
        .map(crate::share::decode_fixed)
        .transpose()?
        .map(OwnerSign);
    Ok(Identity { amk, owner_sign })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;
    use proptest::prelude::*;

    const FAST: KdfParams = KdfParams::INSECURE_FAST_FOR_TESTS;

    #[test]
    fn create_unlock_change() {
        let mut rng = DeterministicRng::from_seed_u64(30);
        let acct = create_account("正确的主密码", FAST, &mut rng).unwrap();
        assert_eq!(acct.info.keyset.version, 1);
        assert!(acct.secret_key.belongs_to(acct.info.account_id));

        let amk = acct.info.unlock("正确的主密码", &acct.secret_key).unwrap();
        assert_eq!(amk.as_bytes(), acct.amk.as_bytes());
        // 首尾空白不影响
        assert!(acct
            .info
            .unlock("  正确的主密码\n", &acct.secret_key)
            .is_ok());

        // 改主密码
        let ch = change_identity_password(
            &acct.info,
            "正确的主密码",
            &acct.secret_key,
            "新密码",
            FAST,
            &mut rng,
        )
        .unwrap();
        assert_eq!(ch.info.keyset.version, 2);
        assert_ne!(ch.info.salt, acct.info.salt);
        let amk2 = ch.info.unlock("新密码", &acct.secret_key).unwrap();
        assert_eq!(amk2.as_bytes(), acct.amk.as_bytes());
        assert!(matches!(
            ch.info.unlock("正确的主密码", &acct.secret_key),
            Err(Error::UnlockFailed)
        ));
    }

    #[test]
    fn wrong_password_or_secret_key_fails_identically() {
        let mut rng = DeterministicRng::from_seed_u64(31);
        let acct = create_account("pw-A", FAST, &mut rng).unwrap();
        let wrong_sk = SecretKey::generate(acct.info.account_id, &mut rng);

        let e1 = acct.info.unlock("pw-B", &acct.secret_key).unwrap_err();
        let e2 = acct.info.unlock("pw-A", &wrong_sk).unwrap_err();
        let e3 = acct.info.unlock("pw-B", &wrong_sk).unwrap_err();
        for e in [&e1, &e2, &e3] {
            assert!(matches!(e, Error::UnlockFailed));
        }
        assert_eq!(e1.to_string(), e2.to_string());
        assert_eq!(e2.to_string(), e3.to_string());
        let msg = e1.to_string();
        assert!(msg.contains("主密码或额外密钥"));

        // 钥匙包版本被改（旧版本冒充新版本）
        let mut info = acct.info.clone();
        info.keyset.version = 2;
        assert!(matches!(
            info.unlock("pw-A", &acct.secret_key),
            Err(Error::UnlockFailed)
        ));
        // 账户编号被换
        let mut info = acct.info.clone();
        info.account_id = Uuid::from_u128(1);
        assert!(matches!(
            info.unlock("pw-A", &acct.secret_key),
            Err(Error::UnlockFailed)
        ));
    }

    #[test]
    fn reject_keyset_version_zero() {
        let mut rng = DeterministicRng::from_seed_u64(42);
        let acct = create_account("pw", FAST, &mut rng).unwrap();
        let mut info = acct.info;
        let auk =
            derive_unlock_key(info.account_id, "pw", &acct.secret_key, &FAST, &info.salt).unwrap();
        info.keyset = seal_keyset(&auk, info.account_id, 0, &acct.amk, None, &mut rng);
        assert!(matches!(
            info.unlock("pw", &acct.secret_key),
            Err(Error::UnlockFailed)
        ));
        assert!(matches!(
            change_identity_password(&info, "pw", &acct.secret_key, "new", FAST, &mut rng),
            Err(Error::Version(_))
        ));
    }

    #[test]
    fn sharing_reseals_once_and_changes_only_with_current_password() {
        let mut rng = DeterministicRng::from_seed_u64(93);
        let acct = create_account("old", FAST, &mut rng).unwrap();
        let sk = &acct.secret_key;
        assert!(unlock_identity(&acct.info, "old", sk)
            .unwrap()
            .owner_sign
            .is_none());
        assert!(enable_sharing(&acct.info, "bad", sk, &mut rng).is_err());
        let (info, id) = enable_sharing(&acct.info, "old", sk, &mut rng).unwrap();
        let public = id.owner_sign.unwrap().public();
        assert_eq!(info.keyset.version, 2);
        assert_eq!(info.salt, acct.info.salt);
        assert_eq!(info.kdf, acct.info.kdf);
        let (same, again) = enable_sharing(&info, "old", sk, &mut rng).unwrap();
        assert_eq!(same, info);
        assert_eq!(again.owner_sign.unwrap().public(), public);
        assert!(change_identity_password(&info, "wrong", sk, "new", FAST, &mut rng).is_err());
        let next = change_identity_password(&info, "old", sk, "new", FAST, &mut rng)
            .unwrap()
            .info;
        assert_eq!(next.keyset.version, 3);
        assert_ne!(next.salt, info.salt);
        assert!(next.unlock("old", sk).is_err());
        let restored = unlock_identity(&next, "new", sk).unwrap();
        assert!(restored.amk.as_bytes() == acct.amk.as_bytes());
        assert_eq!(restored.owner_sign.unwrap().public(), public);
        assert!(change_identity_password(&next, "old", sk, "third", FAST, &mut rng).is_err());
        let mut bad = info;
        let auk = derive_unlock_key(bad.account_id, "old", sk, &FAST, &bad.salt).unwrap();
        for field in ["null", "\"\"", "\"bogus\"", "false"] {
            let pt = format!(
                r#"{{"amk":"{}","owner_sign":{field}}}"#,
                encode_b64(acct.amk.as_bytes())
            );
            bad.keyset.ciphertext = seal(
                &auk,
                &Aad::keyset(bad.account_id, 2),
                pt.as_bytes(),
                &mut rng,
            );
            assert!(matches!(
                enable_sharing(&bad, "old", sk, &mut rng),
                Err(Error::UnlockFailed)
            ));
        }
        bad.keyset.version = u64::MAX;
        assert!(matches!(
            change_identity_password(&bad, "old", sk, "new", FAST, &mut rng),
            Err(Error::Version(_))
        ));
    }

    #[test]
    fn account_info_json_shape() {
        let mut rng = DeterministicRng::from_seed_u64(32);
        let acct = create_account("x", FAST, &mut rng).unwrap();
        let v = serde_json::to_value(&acct.info).unwrap();
        assert_eq!(v["kdf"]["alg"], "argon2id");
        assert_eq!(v["keyset"]["version"], 1);
        assert!(v["salt"].as_str().unwrap().len() == 22);
        let back: AccountInfo = serde_json::from_value(v).unwrap();
        assert_eq!(back, acct.info);
        let dbg = format!("{acct:?}");
        assert!(!dbg.contains(&*acct.secret_key.display()));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]
        #[test]
        fn prop_wrong_password_always_fails(pw in "[a-z]{1,12}", other in "[A-Z]{1,12}", seed in any::<u64>()) {
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let acct = create_account(&pw, FAST, &mut rng).unwrap();
            prop_assert!(acct.info.unlock(&pw, &acct.secret_key).is_ok());
            prop_assert!(matches!(acct.info.unlock(&other, &acct.secret_key), Err(Error::UnlockFailed)));
            let wrong = SecretKey::generate(acct.info.account_id, &mut rng);
            prop_assert!(matches!(acct.info.unlock(&pw, &wrong), Err(Error::UnlockFailed)));
        }
    }
}
