//! 账户：新建、解锁、改主密码。
//!
//! 钥匙包（keyset）是用 AUK 加密的 JSON `{ "amk": "<base64url 32 字节>" }`，
//! AAD 是 `1e9pw/v1/keyset|{account_id}|{keyset_version}`。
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
    let keyset = seal_keyset(&auk, account_id, 1, &amk, rng);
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
    open_keyset(&auk, account_id, keyset).map_err(|_| Error::UnlockFailed)
}

/// 改主密码的结果：新的盐、KDF 参数、钥匙包（版本 = 旧版本 + 1）。AMK 和下面各层都不变。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordChange {
    /// 新的账户信息（账户编号不变）
    pub info: AccountInfo,
}

/// 改主密码：换新盐，重新算 AUK，重新加密 AMK。
///
/// 调用方应先用旧密码 [`unlock`] 确认身份（拿到 `amk` 本身就是确认）。
/// `current_keyset_version` 是当前钥匙包版本，新版本号为它 + 1
/// （同步模式下作为 `PUT /v1/account/keyset` 的 `base_version`）。
pub fn change_password<R: CryptoRng + ?Sized>(
    account_id: Uuid,
    amk: &AccountMasterKey,
    secret_key: &SecretKey,
    new_password: &str,
    kdf: KdfParams,
    current_keyset_version: u64,
    rng: &mut R,
) -> Result<PasswordChange> {
    kdf.validate()?;
    check_not_rollback(0, current_keyset_version)?;
    let version = next_version(current_keyset_version)?;
    let salt = Salt::generate(rng);
    let auk = derive_unlock_key(account_id, new_password, secret_key, &kdf, &salt)?;
    let keyset = seal_keyset(&auk, account_id, version, amk, rng);
    Ok(PasswordChange {
        info: AccountInfo {
            account_id,
            kdf,
            salt,
            keyset,
        },
    })
}

#[derive(Deserialize)]
struct KeysetPlain<'a> {
    #[serde(borrow)]
    amk: &'a str,
}

fn seal_keyset<R: CryptoRng + ?Sized>(
    auk: &UnlockKey,
    account_id: Uuid,
    version: u64,
    amk: &AccountMasterKey,
    rng: &mut R,
) -> EncryptedKeyset {
    let mut json = Zeroizing::new(String::with_capacity(64));
    json.push_str("{\"amk\":\"");
    json.push_str(&Zeroizing::new(encode_b64(amk.as_bytes())));
    json.push_str("\"}");
    EncryptedKeyset {
        version,
        ciphertext: seal(auk, &Aad::keyset(account_id, version), json.as_bytes(), rng),
    }
}

fn open_keyset(
    auk: &UnlockKey,
    account_id: Uuid,
    keyset: &EncryptedKeyset,
) -> Result<AccountMasterKey> {
    let pt = open(
        auk,
        &Aad::keyset(account_id, keyset.version),
        &keyset.ciphertext,
    )?;
    let plain: KeysetPlain<'_> =
        serde_json::from_slice(&pt).map_err(|_| Error::Format("钥匙包内容不正确".into()))?;
    let bytes = Zeroizing::new(decode_b64(plain.amk)?);
    AccountMasterKey::from_slice(&bytes)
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
        let ch = change_password(
            acct.info.account_id,
            &amk,
            &acct.secret_key,
            "新密码",
            FAST,
            acct.info.keyset.version,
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
        info.keyset = seal_keyset(&auk, info.account_id, 0, &acct.amk, &mut rng);
        assert!(matches!(
            info.unlock("pw", &acct.secret_key),
            Err(Error::UnlockFailed)
        ));
        assert!(matches!(
            change_password(
                info.account_id,
                &acct.amk,
                &acct.secret_key,
                "new",
                FAST,
                0,
                &mut rng
            ),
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
