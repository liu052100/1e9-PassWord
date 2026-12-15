//! 底层算法，严格按 `docs/加密与数据格式.md` §1–§4。
//!
//! - [`argon2id`]：由主密码算钥匙（RFC 9106，版本 0x13）。
//! - [`hkdf_sha256`]：HKDF-SHA256（RFC 5869）。
//! - [`seal`] / [`open`]：XChaCha20-Poly1305 密文信封
//!   `版本 1 字节 (0x01) ‖ nonce 24 字节 ‖ 密文 + 16 字节认证标签`。
//! - [`Aad`]：附加数据，把密文绑定到它在库里的位置上，防止服务器调包。
//!
//! 一般不需要直接用这一层：钥匙层级和内容加解密见 [`crate::keys`] 和 [`crate::account`]。

use crate::rng::{random_array, CryptoRng};
use crate::{Error, Result};
use chacha20poly1305::aead::{Aead, AeadInOut, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

/// 对称钥匙长度（字节）。
pub const KEY_LEN: usize = 32;
/// nonce 长度（字节）。
pub const NONCE_LEN: usize = 24;
/// 认证标签长度（字节）。
pub const TAG_LEN: usize = 16;
/// 信封版本号。
pub const ENVELOPE_VERSION: u8 = 0x01;
/// 信封比明文多出的字节数：1 + 24 + 16 = 41。
pub const ENVELOPE_OVERHEAD: usize = 1 + NONCE_LEN + TAG_LEN;
/// 盐长度（字节）。
pub const SALT_LEN: usize = 16;

// ---------------------------------------------------------------------------
// 对称钥匙
// ---------------------------------------------------------------------------

mod sealed {
    pub trait Sealed {}
}

/// 可以用来加解密的 32 字节对称钥匙（本 crate 的各种钥匙类型都实现它）。
///
/// 这是一个封闭 trait，外部不能实现。
pub trait SymmetricKey: sealed::Sealed {
    /// 原始钥匙字节。
    fn key_bytes(&self) -> &[u8; KEY_LEN];
}

macro_rules! key_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        ///
        /// 内存里的内容在丢弃时擦除（`ZeroizeOnDrop`）；`Debug` 不打印内容。
        #[derive(Clone, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
        pub struct $name([u8; KEY_LEN]);

        impl $name {
            /// 用随机数生成一把新钥匙。
            pub fn generate<R: CryptoRng + ?Sized>(rng: &mut R) -> Self {
                Self(random_array(rng))
            }

            /// 由 32 字节构造。
            pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
                Self(bytes)
            }

            /// 由切片构造，长度必须是 32。
            pub fn from_slice(bytes: &[u8]) -> Result<Self> {
                let arr: [u8; KEY_LEN] = bytes
                    .try_into()
                    .map_err(|_| Error::KeyFormat("钥匙长度应为 32 字节"))?;
                Ok(Self(arr))
            }

            /// 原始钥匙字节。小心使用：不要打印、不要写日志。
            pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
                &self.0
            }
        }

        impl sealed::Sealed for $name {}

        impl SymmetricKey for $name {
            fn key_bytes(&self) -> &[u8; KEY_LEN] {
                &self.0
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "(***)"))
            }
        }
    };
}

key_type!(
    /// 账户主钥匙 AMK（随机 32 字节），用解锁钥匙 AUK 加密后存成“钥匙包”。
    AccountMasterKey
);
key_type!(
    /// 分组钥匙 GK（随机 32 字节），用 AMK 包装；分组内容也用它加密。
    GroupKey
);
key_type!(
    /// 条目钥匙 IK（随机 32 字节），用 GK 包装；条目内容用它加密。
    ItemKey
);
key_type!(
    /// 附件钥匙（每个附件一把，随机 32 字节），存在条目内容里。
    AttachmentKey
);
key_type!(
    /// 解锁钥匙 AUK = HKDF(K_pw ‖ K_sk)，只用来加解密钥匙包。
    UnlockKey
);

// ---------------------------------------------------------------------------
// AAD
// ---------------------------------------------------------------------------

/// 附加数据（AAD）：`|` 连接的 UTF-8 字符串，见 `docs/加密与数据格式.md` §4。
///
/// 编号一律是小写带连字符的 UUID。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aad(String);

impl Aad {
    /// 钥匙包：`1e9pw/v1/keyset|{account_id}|{keyset_version}`
    pub fn keyset(account_id: Uuid, keyset_version: u64) -> Self {
        Self(format!("1e9pw/v1/keyset|{account_id}|{keyset_version}"))
    }
    /// 分组钥匙：`1e9pw/v1/group-key|{account_id}|{group_id}`
    pub fn group_key(account_id: Uuid, group_id: Uuid) -> Self {
        Self(format!("1e9pw/v1/group-key|{account_id}|{group_id}"))
    }
    /// 分组内容：`1e9pw/v1/group|{account_id}|{group_id}|{version}`
    pub fn group(account_id: Uuid, group_id: Uuid, version: u64) -> Self {
        Self(format!("1e9pw/v1/group|{account_id}|{group_id}|{version}"))
    }
    /// 条目钥匙：`1e9pw/v1/item-key|{account_id}|{group_id}|{item_id}`
    pub fn item_key(account_id: Uuid, group_id: Uuid, item_id: Uuid) -> Self {
        Self(format!(
            "1e9pw/v1/item-key|{account_id}|{group_id}|{item_id}"
        ))
    }
    /// 条目内容：`1e9pw/v1/item|{account_id}|{group_id}|{item_id}|{version}`
    pub fn item(account_id: Uuid, group_id: Uuid, item_id: Uuid, version: u64) -> Self {
        Self(format!(
            "1e9pw/v1/item|{account_id}|{group_id}|{item_id}|{version}"
        ))
    }
    /// 附件：`1e9pw/v1/blob|{account_id}|{blob_id}`
    pub fn blob(account_id: Uuid, blob_id: Uuid) -> Self {
        Self(format!("1e9pw/v1/blob|{account_id}|{blob_id}"))
    }
    /// 任意字节作 AAD。**只给测试和底层检查用**，正常代码用上面的构造函数。
    pub fn raw(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    /// 字符串形式。
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// 字节形式。
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

// ---------------------------------------------------------------------------
// 信封
// ---------------------------------------------------------------------------

/// 加密成信封：`0x01 ‖ nonce(24, 随机) ‖ 密文 ‖ 标签(16)`。
pub fn seal<K, R>(key: &K, aad: &Aad, plaintext: &[u8], rng: &mut R) -> Vec<u8>
where
    K: SymmetricKey + ?Sized,
    R: CryptoRng + ?Sized,
{
    let nonce: [u8; NONCE_LEN] = random_array(rng);
    seal_with_nonce(key.key_bytes(), &nonce, aad.as_bytes(), plaintext)
}

/// 解开信封。钥匙不对、AAD 不对、任何一个字节被改过，都返回 [`Error::Decrypt`]。
pub fn open<K>(key: &K, aad: &Aad, envelope: &[u8]) -> Result<Zeroizing<Vec<u8>>>
where
    K: SymmetricKey + ?Sized,
{
    open_raw(key.key_bytes(), aad.as_bytes(), envelope)
}

pub(crate) fn seal_with_nonce(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("钥匙长度固定为 32");
    let ct = cipher
        .encrypt(
            &(*nonce).into(),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("XChaCha20-Poly1305 加密不会失败");
    let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
    out.push(ENVELOPE_VERSION);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    out
}

pub(crate) fn open_raw(
    key: &[u8; KEY_LEN],
    aad: &[u8],
    envelope: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    if envelope.len() < ENVELOPE_OVERHEAD {
        return Err(Error::Envelope("长度不足"));
    }
    if envelope[0] != ENVELOPE_VERSION {
        return Err(Error::Envelope("版本号不认识"));
    }
    let nonce: [u8; NONCE_LEN] = envelope[1..1 + NONCE_LEN].try_into().expect("长度已检查");
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("钥匙长度固定为 32");
    let mut buf = Zeroizing::new(envelope[1 + NONCE_LEN..].to_vec());
    cipher
        .decrypt_in_place(&nonce.into(), aad, &mut *buf)
        .map_err(|_| Error::Decrypt)?;
    Ok(buf)
}

// ---------------------------------------------------------------------------
// 密钥派生
// ---------------------------------------------------------------------------

/// 密钥派生算法。目前只有 Argon2id。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KdfAlgorithm {
    /// Argon2id，版本 0x13
    Argon2id,
}

/// Argon2id 参数，和盐一起存在账户信息里。JSON：
/// `{ "alg": "argon2id", "m_kib": 262144, "t": 3, "p": 4 }`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KdfParams {
    /// 算法
    pub alg: KdfAlgorithm,
    /// 内存（KiB）
    pub m_kib: u32,
    /// 迭代次数
    pub t: u32,
    /// 并行度
    pub p: u32,
}

impl KdfParams {
    /// 生产默认：m=256 MiB，t=3，p=4。
    pub const PRODUCTION: Self = Self::argon2id(256 * 1024, 3, 4);

    /// **只用于测试**：m=64 KiB，t=1，p=1，毫秒级。
    pub const INSECURE_FAST_FOR_TESTS: Self = Self::argon2id(64, 1, 1);

    /// 允许的最大内存（4 GiB），防止被塞一个离谱的参数拖垮机器。
    pub const MAX_M_KIB: u32 = 4 * 1024 * 1024;
    /// 允许的最大迭代次数。
    pub const MAX_T: u32 = 64;
    /// 允许的最大并行度。
    pub const MAX_P: u32 = 64;

    /// 构造 Argon2id 参数。
    pub const fn argon2id(m_kib: u32, t: u32, p: u32) -> Self {
        Self {
            alg: KdfAlgorithm::Argon2id,
            m_kib,
            t,
            p,
        }
    }

    /// 检查参数在允许范围内（m ≥ 8p 且 ≤ 4 GiB，1 ≤ t ≤ 64，1 ≤ p ≤ 64）。
    pub fn validate(&self) -> Result<()> {
        if self.p == 0 || self.p > Self::MAX_P {
            return Err(Error::Kdf(format!("p 应在 1..={}", Self::MAX_P)));
        }
        if self.t == 0 || self.t > Self::MAX_T {
            return Err(Error::Kdf(format!("t 应在 1..={}", Self::MAX_T)));
        }
        if self.m_kib < 8 * self.p || self.m_kib > Self::MAX_M_KIB {
            return Err(Error::Kdf(format!("m_kib 应在 8×p..={}", Self::MAX_M_KIB)));
        }
        Ok(())
    }
}

impl Default for KdfParams {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// 16 字节随机盐。JSON 里是 base64url。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Salt(#[serde(with = "crate::encoding::base64url_array")] pub [u8; SALT_LEN]);

impl Salt {
    /// 生成随机盐。
    pub fn generate<R: CryptoRng + ?Sized>(rng: &mut R) -> Self {
        Self(random_array(rng))
    }
}

/// Argon2id（版本 0x13）原始接口，输出写进 `out`。
///
/// `secret` 和 `associated_data` 只给 RFC 9106 测试向量用，正常派生时都是 `None`。
pub fn argon2id(
    params: &KdfParams,
    password: &[u8],
    salt: &[u8],
    secret: Option<&[u8]>,
    associated_data: Option<&[u8]>,
    out: &mut [u8],
) -> Result<()> {
    params.validate()?;
    let mut b = argon2::ParamsBuilder::new();
    b.m_cost(params.m_kib)
        .t_cost(params.t)
        .p_cost(params.p)
        .output_len(out.len());
    if let Some(ad) = associated_data {
        b.data(argon2::AssociatedData::new(ad).map_err(|e| Error::Kdf(e.to_string()))?);
    }
    let p = b.build().map_err(|e| Error::Kdf(e.to_string()))?;
    let ctx = match secret {
        Some(s) => argon2::Argon2::new_with_secret(
            s,
            argon2::Algorithm::Argon2id,
            argon2::Version::V0x13,
            p,
        )
        .map_err(|e| Error::Kdf(e.to_string()))?,
        None => argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p),
    };
    // argon2 0.6 的内置工作区直接释放，显式持有以便正常返回和报错时都擦除。
    let count = ctx.params().block_count();
    let mut blocks = Zeroizing::new(Vec::new());
    blocks
        .try_reserve_exact(count)
        .map_err(|_| Error::Kdf("工作区内存不足".into()))?;
    blocks.resize(count, argon2::Block::default());
    ctx.hash_password_into_with_memory(password, salt, out, blocks.as_mut_slice())
        .map_err(|e| Error::Kdf(e.to_string()))
}

/// HKDF-SHA256（RFC 5869），输出写进 `out`（最长 255×32 字节）。
pub fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], out: &mut [u8]) -> Result<()> {
    hkdf::Hkdf::<sha2::Sha256>::new(Some(salt), ikm)
        .expand(info, out)
        .map_err(|_| Error::Kdf("HKDF 输出长度过长".into()))
}

/// 主密码规范化：去掉首尾空白，再做 Unicode NFKD。
pub fn normalize_password(password: &str) -> Zeroizing<String> {
    use unicode_normalization::UnicodeNormalization;
    Zeroizing::new(password.trim().nfkd().collect())
}

/// HKDF 的 info 常量。
pub mod info {
    /// K_sk 的 info
    pub const SECRET_KEY: &[u8] = b"1e9pw/v1/secret-key";
    /// AUK 的 info
    pub const AUK: &[u8] = b"1e9pw/v1/auk";
    /// 加密导出文件完整性校验钥匙的 info
    pub const EXPORT_MAC: &[u8] = b"1e9pw/v1/export-mac";
}

/// 算解锁钥匙 AUK：
///
/// - `K_pw = Argon2id(NFKD(trim(主密码)), salt, m, t, p)`，32 字节
/// - `K_sk = HKDF-SHA256(ikm = 额外密钥 16 字节, salt = account_id, info = "1e9pw/v1/secret-key")`
/// - `AUK = HKDF-SHA256(ikm = K_pw ‖ K_sk, salt = account_id, info = "1e9pw/v1/auk")`
///
/// 这里的 `account_id` 作 HKDF 盐时取它的**小写带连字符字符串的 UTF-8 字节**（36 字节），
/// 和 AAD 里的写法一致。
pub fn derive_unlock_key(
    account_id: Uuid,
    password: &str,
    secret_key: &crate::secret_key::SecretKey,
    kdf: &KdfParams,
    salt: &Salt,
) -> Result<UnlockKey> {
    let account = account_id.to_string();
    let pw = normalize_password(password);
    let mut ikm = Zeroizing::new([0u8; 64]);
    argon2id(kdf, pw.as_bytes(), &salt.0, None, None, &mut ikm[..32])?;
    hkdf_sha256(
        secret_key.as_bytes(),
        account.as_bytes(),
        info::SECRET_KEY,
        &mut ikm[32..],
    )?;
    let mut auk = Zeroizing::new([0u8; KEY_LEN]);
    hkdf_sha256(&ikm[..], account.as_bytes(), info::AUK, &mut auk[..])?;
    Ok(UnlockKey::from_bytes(*auk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;
    use proptest::prelude::*;

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        hex::decode(s).unwrap()
    }

    #[test]
    fn sensitive_state_is_wiped_on_drop() {
        fn wiped<T: zeroize::ZeroizeOnDrop>() {}
        wiped::<Zeroizing<Vec<argon2::Block>>>();
        wiped::<sha1::Sha1>();
        wiped::<sha2::Sha256>();
        wiped::<sha2::Sha512>();
        wiped::<AccountMasterKey>();
        wiped::<GroupKey>();
        wiped::<ItemKey>();
        wiped::<AttachmentKey>();
        wiped::<UnlockKey>();
        wiped::<crate::secret_key::SecretKey>();
        wiped::<crate::model::SecretString>();
    }

    // ---- RFC 9106 §5.3 Argon2id 测试向量 ----
    #[test]
    fn argon2id_rfc9106_vector() {
        let params = KdfParams::argon2id(32, 3, 4);
        let mut out = [0u8; 32];
        argon2id(
            &params,
            &[0x01; 32],
            &[0x02; 16],
            Some(&[0x03; 8]),
            Some(&[0x04; 12]),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            out.to_vec(),
            h("0d 64 0d f5 8d 78 76 6c 08 c0 37 a3 4a 8b 53 c9 d0
               1e f0 45 2d 75 b6 5e b5 25 20 e9 6b 01 e6 59")
        );
    }

    // ---- RFC 5869 附录 A.1–A.3（SHA-256）----
    #[test]
    fn hkdf_rfc5869_vectors() {
        let cases = [
            (
                "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
                "000102030405060708090a0b0c",
                "f0f1f2f3f4f5f6f7f8f9",
                "3cb25f25faacd57a90434f64d0362f2a 2d2d0a90cf1a5a4c5db02d56ecc4c5bf
                 34007208d5b887185865",
            ),
            (
                "000102030405060708090a0b0c0d0e0f 101112131415161718191a1b1c1d1e1f
                 202122232425262728292a2b2c2d2e2f 303132333435363738393a3b3c3d3e3f
                 404142434445464748494a4b4c4d4e4f",
                "606162636465666768696a6b6c6d6e6f 707172737475767778797a7b7c7d7e7f
                 808182838485868788898a8b8c8d8e8f 909192939495969798999a9b9c9d9e9f
                 a0a1a2a3a4a5a6a7a8a9aaabacadaeaf",
                "b0b1b2b3b4b5b6b7b8b9babbbcbdbebf c0c1c2c3c4c5c6c7c8c9cacbcccdcecf
                 d0d1d2d3d4d5d6d7d8d9dadbdcdddedf e0e1e2e3e4e5e6e7e8e9eaebecedeeef
                 f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
                "b11e398dc80327a1c8e7f78c596a4934 4f012eda2d4efad8a050cc4c19afa97c
                 59045a99cac7827271cb41c65e590e09 da3275600c2f09b8367793a9aca3db71
                 cc30c58179ec3e87c14c01d5c1f3434f 1d87",
            ),
            (
                "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
                "",
                "",
                "8da4e775a563c18f715f802a063c5a31 b8a11f5c5ee1879ec3454e5f3c738d2d
                 9d201395faa4b61a96c8",
            ),
        ];
        for (ikm, salt, info, okm) in cases {
            let expected = h(okm);
            let mut out = vec![0u8; expected.len()];
            hkdf_sha256(&h(ikm), &h(salt), &h(info), &mut out).unwrap();
            assert_eq!(out, expected);
        }
    }

    // ---- draft-irtf-cfrg-xchacha-03 附录 A.3.1 ----
    #[test]
    fn xchacha20poly1305_draft_vector() {
        let pt = h(
            "4c616469657320616e642047656e746c656d656e206f662074686520636c6173
                    73206f66202739393a204966204920636f756c64206f6666657220796f75206f
                    6e6c79206f6e652074697020666f7220746865206675747572652c2073756e73
                    637265656e20776f756c642062652069742e",
        );
        let aad = h("50515253c0c1c2c3c4c5c6c7");
        let key: [u8; 32] = h("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
            .try_into()
            .unwrap();
        let nonce: [u8; 24] = h("404142434445464748494a4b4c4d4e4f5051525354555657")
            .try_into()
            .unwrap();
        let ct = h(
            "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb
                    731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452
                    2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9
                    21f9664c97637da9768812f615c68b13b52e",
        );
        let tag = h("c0875924c1c7987947deafd8780acf49");

        let env = seal_with_nonce(&key, &nonce, &aad, &pt);
        let mut expected = vec![ENVELOPE_VERSION];
        expected.extend_from_slice(&nonce);
        expected.extend_from_slice(&ct);
        expected.extend_from_slice(&tag);
        assert_eq!(env, expected);
        assert_eq!(*open_raw(&key, &aad, &env).unwrap(), pt);
    }

    #[test]
    fn envelope_layout_and_errors() {
        let mut rng = DeterministicRng::from_seed_u64(1);
        let k = ItemKey::generate(&mut rng);
        let aad = Aad::raw("x");
        let env = seal(&k, &aad, b"hello", &mut rng);
        assert_eq!(env.len(), 5 + ENVELOPE_OVERHEAD);
        assert_eq!(env[0], 1);
        assert!(matches!(
            open(&k, &aad, &env[..40]),
            Err(Error::Envelope(_))
        ));
        let mut bad = env.clone();
        bad[0] = 2;
        assert!(matches!(open(&k, &aad, &bad), Err(Error::Envelope(_))));
        let other = ItemKey::generate(&mut rng);
        assert!(matches!(open(&other, &aad, &env), Err(Error::Decrypt)));
        assert_eq!(&*open(&k, &aad, &env).unwrap(), b"hello");
    }

    #[test]
    fn aad_strings_match_spec() {
        let a = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();
        let g = Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap();
        let i = Uuid::parse_str("33333333-3333-4333-8333-333333333333").unwrap();
        assert_eq!(
            Aad::keyset(a, 1).as_str(),
            "1e9pw/v1/keyset|11111111-1111-4111-8111-111111111111|1"
        );
        assert_eq!(
            Aad::group_key(a, g).as_str(),
            format!("1e9pw/v1/group-key|{a}|{g}")
        );
        assert_eq!(
            Aad::group(a, g, 3).as_str(),
            format!("1e9pw/v1/group|{a}|{g}|3")
        );
        assert_eq!(
            Aad::item_key(a, g, i).as_str(),
            format!("1e9pw/v1/item-key|{a}|{g}|{i}")
        );
        assert_eq!(
            Aad::item(a, g, i, 4).as_str(),
            format!("1e9pw/v1/item|{a}|{g}|{i}|4")
        );
        assert_eq!(Aad::blob(a, i).as_str(), format!("1e9pw/v1/blob|{a}|{i}"));
        // 大写 UUID 解析后也输出小写
        let upper = Uuid::parse_str("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA").unwrap();
        assert!(Aad::blob(upper, upper).as_str().contains("aaaaaaaa-aaaa"));
    }

    #[test]
    fn kdf_params_validation_and_json() {
        assert!(KdfParams::PRODUCTION.validate().is_ok());
        assert!(KdfParams::INSECURE_FAST_FOR_TESTS.validate().is_ok());
        assert!(KdfParams::argon2id(16, 1, 4).validate().is_err());
        assert!(KdfParams::argon2id(64, 0, 1).validate().is_err());
        assert!(KdfParams::argon2id(64, 1, 0).validate().is_err());
        assert!(KdfParams::argon2id(u32::MAX, 1, 1).validate().is_err());
        let j = serde_json::to_string(&KdfParams::PRODUCTION).unwrap();
        assert_eq!(j, r#"{"alg":"argon2id","m_kib":262144,"t":3,"p":4}"#);
    }

    #[test]
    fn unlock_key_matches_independent_derivation() {
        use sha2::Digest;
        let id = Uuid::parse_str("3f2a9c11-1111-4111-8111-111111111111").unwrap();
        let secret = crate::secret_key::SecretKey::from_parts(id, [9; 16]);
        let auk = derive_unlock_key(
            id,
            "  ｐé  ",
            &secret,
            &KdfParams::INSECURE_FAST_FOR_TESTS,
            &Salt([7; 16]),
        )
        .unwrap();
        // 用 Node 24 的 argon2Sync / hkdfSync 独立计算，只保留假 AUK 的摘要。
        assert_eq!(
            hex::encode(sha2::Sha256::digest(auk.as_bytes())),
            "a5f6e6f73e30da6cd183cce09ab5aede292d6368b6dd80137b7a1494d9706da5"
        );
    }

    #[test]
    fn password_normalization() {
        // 首尾空白去掉；全角字母 NFKD 后变成半角
        assert_eq!(&*normalize_password("  ｐａｓｓ \n"), "pass");
        // é（预组合）NFKD 后分解成 e + 组合重音
        assert_eq!(&*normalize_password("\u{e9}"), "e\u{301}");
    }

    #[test]
    fn key_debug_is_redacted() {
        let k = GroupKey::from_bytes([7; 32]);
        assert_eq!(format!("{k:?}"), "GroupKey(***)");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn prop_roundtrip(pt in proptest::collection::vec(any::<u8>(), 0..512),
                          aad in ".{0,40}", seed in any::<u64>()) {
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let k = ItemKey::generate(&mut rng);
            let aad = Aad::raw(aad);
            let env = seal(&k, &aad, &pt, &mut rng);
            prop_assert_eq!(env.len(), pt.len() + ENVELOPE_OVERHEAD);
            prop_assert_eq!(&*open(&k, &aad, &env).unwrap(), &pt);
        }

        #[test]
        fn prop_tamper_any_byte_fails(pt in proptest::collection::vec(any::<u8>(), 0..128),
                                      aad in proptest::collection::vec(any::<u8>(), 1..40),
                                      idx in any::<prop::sample::Index>(),
                                      flip in 1u8..=255, seed in any::<u64>()) {
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let k = ItemKey::generate(&mut rng);
            let nonce: [u8; NONCE_LEN] = random_array(&mut rng);
            let env = seal_with_nonce(k.as_bytes(), &nonce, &aad, &pt);

            // 每轮分别改版本、nonce、非空密文和标签，避免漏抽短区段。
            let tag = env.len() - TAG_LEN;
            for range in [0..1, 1..1 + NONCE_LEN, 1 + NONCE_LEN..tag, tag..env.len()] {
                if !range.is_empty() {
                    let mut bad = env.clone();
                    bad[range.start + idx.index(range.len())] ^= flip;
                    prop_assert!(open_raw(k.as_bytes(), &aad, &bad).is_err());
                }
            }

            // 改 AAD 里任意一个字节
            let mut bad_aad = aad.clone();
            let j = idx.index(bad_aad.len());
            bad_aad[j] ^= flip;
            prop_assert!(open_raw(k.as_bytes(), &bad_aad, &env).is_err());

        }

        #[test]
        fn prop_same_plaintext_encrypts_differently(pt in proptest::collection::vec(any::<u8>(), 0..64),
                                                    seed in any::<u64>()) {
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let k = ItemKey::generate(&mut rng);
            let aad = Aad::raw("same");
            let a = seal(&k, &aad, &pt, &mut rng);
            let b = seal(&k, &aad, &pt, &mut rng);
            prop_assert_ne!(a, b);
        }
    }
}
