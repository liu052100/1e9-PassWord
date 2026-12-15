//! 私钥 / 公钥解析与签名（基于 RustCrypto 的 `ssh-key`、`rsa`、`p256`、`p384`、`ed25519-dalek`）。
//!
//! 支持的私钥文本（都必须无口令）：
//! - OpenSSH：`-----BEGIN OPENSSH PRIVATE KEY-----`
//! - PKCS#8：`-----BEGIN PRIVATE KEY-----`（ed25519、RSA、ECDSA P-256/P-384/P-521）
//! - PKCS#1：`-----BEGIN RSA PRIVATE KEY-----`
//! - SEC1：`-----BEGIN EC PRIVATE KEY-----`（P-256/P-384/P-521）
//!
//! 报错只说类别，不带钥匙内容。

use signature::Signer;
use ssh_key::encoding::Encode;
use ssh_key::private::{EcdsaKeypair, Ed25519Keypair, KeypairData, RsaKeypair};
use ssh_key::{Algorithm, EcdsaCurve, HashAlg, PrivateKey, PublicKey};
use zeroize::Zeroizing;

use crate::{KeyError, SignFlags};

/// 公钥信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyInfo {
    /// SSH 线格式公钥（key blob）。
    pub key_blob: Vec<u8>,
    /// 算法名，如 `ssh-ed25519`、`ssh-rsa`、`ecdsa-sha2-nistp256`。
    pub algorithm: String,
    /// OpenSSH 公钥行（`算法 base64`，不带注释）。
    pub openssh: String,
    /// SHA-256 指纹（`SHA256:…`，和 `ssh-keygen -lf` 一致）。
    pub fingerprint: String,
    /// 注释（私钥里或公钥行里自带的，可能为空）。
    pub comment: String,
}

impl PublicKeyInfo {
    fn from_public(pk: &PublicKey) -> Result<Self, KeyError> {
        check_algorithm(&pk.algorithm())?;
        let bare = PublicKey::new(pk.key_data().clone(), "");
        Ok(Self {
            key_blob: pk.key_data().encode_vec().map_err(|_| KeyError::Invalid)?,
            algorithm: pk.algorithm().as_str().to_owned(),
            openssh: bare.to_openssh().map_err(|_| KeyError::Invalid)?,
            fingerprint: pk.fingerprint(HashAlg::Sha256).to_string(),
            comment: pk.comment().as_str_lossy().to_owned(),
        })
    }
}

/// 解析 OpenSSH 公钥行（`ssh-ed25519 AAAA… 注释`）。
pub fn parse_public_key(line: &str) -> Result<PublicKeyInfo, KeyError> {
    let pk = PublicKey::from_openssh(line.trim()).map_err(|_| KeyError::Invalid)?;
    PublicKeyInfo::from_public(&pk)
}

/// 从私钥文本推出公钥。
pub fn public_key_from_private(private_key: &str) -> Result<PublicKeyInfo, KeyError> {
    let key = parse_private_key(private_key)?;
    PublicKeyInfo::from_public(key.public_key())
}

/// 用私钥签名：先核对私钥对应的公钥等于 `key_blob`，再按 `flags` 签名。
/// 返回 SSH 签名 blob（`string 算法名 ‖ string 签名`），可直接放进 `SSH_AGENT_SIGN_RESPONSE`。
///
/// RSA：flags 含 `RSA_SHA2_512` → rsa-sha2-512；否则含 `RSA_SHA2_256` → rsa-sha2-256；
/// 都没有则拒绝 SHA-1 签名。其他类型忽略 flags。
pub fn sign(
    private_key: &str,
    key_blob: &[u8],
    data: &[u8],
    flags: SignFlags,
) -> Result<Vec<u8>, KeyError> {
    sign_with_policy(private_key, key_blob, data, flags, false)
}

pub(crate) fn rsa_hash(flags: SignFlags) -> Option<HashAlg> {
    if flags.rsa_sha2_512() {
        Some(HashAlg::Sha512)
    } else if flags.rsa_sha2_256() {
        Some(HashAlg::Sha256)
    } else {
        None
    }
}

pub(crate) fn sign_with_policy(
    private_key: &str,
    key_blob: &[u8],
    data: &[u8],
    flags: SignFlags,
    allow_rsa_sha1: bool,
) -> Result<Vec<u8>, KeyError> {
    let key = parse_private_key(private_key)?;
    let own_blob = key
        .public_key()
        .key_data()
        .encode_vec()
        .map_err(|_| KeyError::Invalid)?;
    if own_blob != key_blob {
        return Err(KeyError::Mismatch);
    }
    let signature = match key.key_data() {
        KeypairData::Rsa(rsa) => {
            let hash = rsa_hash(flags);
            if hash.is_none() && !allow_rsa_sha1 {
                return Err(KeyError::Sign);
            }
            (rsa, hash).try_sign(data)
        }
        other => other.try_sign(data),
    }
    .map_err(|_| KeyError::Sign)?;
    signature.encode_vec().map_err(|_| KeyError::Sign)
}

fn check_algorithm(alg: &Algorithm) -> Result<(), KeyError> {
    match alg {
        Algorithm::Ed25519
        | Algorithm::Rsa { .. }
        | Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256 | EcdsaCurve::NistP384 | EcdsaCurve::NistP521,
        } => Ok(()),
        Algorithm::Other(_) => Err(KeyError::UnsupportedAlgorithm("未知算法".into())),
        other => Err(KeyError::UnsupportedAlgorithm(other.as_str().to_owned())),
    }
}

/// 解析私钥文本（各种格式），检查算法受支持。
pub(crate) fn parse_private_key(text: &str) -> Result<PrivateKey, KeyError> {
    // 统一换行（1Password 导出、Windows 剪贴板可能是 CRLF），副本丢弃时擦除。
    let text = Zeroizing::new(text.trim().replace("\r\n", "\n"));
    let key = if text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let key = PrivateKey::from_openssh(text.as_bytes()).map_err(|_| KeyError::Invalid)?;
        if key.is_encrypted() {
            return Err(KeyError::Encrypted);
        }
        // OpenSSH 的两个公钥副本可能一致，却都与 ECDSA 私有标量不符。
        if let KeypairData::Ecdsa(pair) = key.key_data() {
            let bytes = pair.private_key_bytes();
            let derived = match pair {
                EcdsaKeypair::NistP256 { .. } => {
                    p256::SecretKey::from_slice(bytes).map(p256_keypair)
                }
                EcdsaKeypair::NistP384 { .. } => {
                    p384::SecretKey::from_slice(bytes).map(p384_keypair)
                }
                EcdsaKeypair::NistP521 { .. } => {
                    p521::SecretKey::from_slice(bytes).map(p521_keypair)
                }
            }
            .map_err(|_| KeyError::Invalid)?;
            if derived.public_key_bytes() != pair.public_key_bytes() {
                return Err(KeyError::Mismatch);
            }
        }
        key
    } else if text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || text.contains("Proc-Type: 4,ENCRYPTED")
    {
        return Err(KeyError::Encrypted);
    } else if text.contains("-----BEGIN PRIVATE KEY-----") {
        PrivateKey::new(parse_pkcs8(&text)?, "").map_err(|_| KeyError::Invalid)?
    } else if text.contains("-----BEGIN RSA PRIVATE KEY-----") {
        use rsa::pkcs1::DecodeRsaPrivateKey;
        let rsa = rsa::PrivateKey::from_pkcs1_pem(&text).map_err(|_| KeyError::Invalid)?;
        let kp = RsaKeypair::try_from(rsa).map_err(|_| KeyError::Invalid)?;
        PrivateKey::new(kp.into(), "").map_err(|_| KeyError::Invalid)?
    } else if text.contains("-----BEGIN EC PRIVATE KEY-----") {
        // from_sec1_pem 内部会为每条曲线分配未擦除的 DER 副本。
        let mut buf = Zeroizing::new(vec![0; text.len()]);
        let ("EC PRIVATE KEY", der) = rsa::pkcs8::der::pem::decode(text.as_bytes(), &mut buf)
            .map_err(|_| KeyError::Invalid)?
        else {
            return Err(KeyError::Invalid);
        };
        let kp = if let Ok(sk) = p256::SecretKey::from_sec1_der(der) {
            p256_keypair(sk)
        } else if let Ok(sk) = p384::SecretKey::from_sec1_der(der) {
            p384_keypair(sk)
        } else if let Ok(sk) = p521::SecretKey::from_sec1_der(der) {
            p521_keypair(sk)
        } else {
            return Err(KeyError::Invalid);
        };
        PrivateKey::new(kp.into(), "").map_err(|_| KeyError::Invalid)?
    } else if text.contains("-----BEGIN DSA PRIVATE KEY-----") {
        return Err(KeyError::UnsupportedAlgorithm("ssh-dss".to_owned()));
    } else {
        return Err(KeyError::UnknownFormat);
    };
    check_algorithm(&key.algorithm())?;
    Ok(key)
}

fn p256_keypair(sk: p256::SecretKey) -> EcdsaKeypair {
    let public = sk.public_key();
    EcdsaKeypair::NistP256 {
        private: sk.into(),
        public: public.into(),
    }
}

fn p384_keypair(sk: p384::SecretKey) -> EcdsaKeypair {
    let public = sk.public_key();
    EcdsaKeypair::NistP384 {
        private: sk.into(),
        public: public.into(),
    }
}

fn p521_keypair(sk: p521::SecretKey) -> EcdsaKeypair {
    let public = sk.public_key();
    EcdsaKeypair::NistP521 {
        private: sk.into(),
        public: public.into(),
    }
}

fn parse_pkcs8(text: &str) -> Result<KeypairData, KeyError> {
    use ed25519_dalek::pkcs8::DecodePrivateKey as _;
    if let Ok(sk) = ed25519_dalek::SigningKey::from_pkcs8_pem(text) {
        return Ok(Ed25519Keypair::from(sk).into());
    }
    if let Ok(rsa) = <rsa::PrivateKey as rsa::pkcs8::DecodePrivateKey>::from_pkcs8_pem(text) {
        return Ok(RsaKeypair::try_from(rsa)
            .map_err(|_| KeyError::Invalid)?
            .into());
    }
    if let Ok(sk) = <p256::SecretKey as p256::pkcs8::DecodePrivateKey>::from_pkcs8_pem(text) {
        return Ok(p256_keypair(sk).into());
    }
    if let Ok(sk) = <p384::SecretKey as p384::pkcs8::DecodePrivateKey>::from_pkcs8_pem(text) {
        return Ok(p384_keypair(sk).into());
    }
    if let Ok(sk) = <p521::SecretKey as p521::pkcs8::DecodePrivateKey>::from_pkcs8_pem(text) {
        return Ok(p521_keypair(sk).into());
    }
    Err(KeyError::UnsupportedAlgorithm(
        "PKCS#8 里的这种钥匙".to_owned(),
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pw_core::rng::DeterministicRng;
    use signature::Verifier;
    use ssh_key::{LineEnding, Signature};
    use std::sync::OnceLock;

    /// 测试用钥匙（测试里现生成，确定性随机数）。RSA 生成慢，全进程只生成一次。
    pub(crate) fn test_key(alg: &str) -> PrivateKey {
        static RSA: OnceLock<PrivateKey> = OnceLock::new();
        let mut rng = DeterministicRng::from_seed_u64(42);
        match alg {
            "ed25519" => PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap(),
            "p256" => PrivateKey::random(
                &mut rng,
                Algorithm::Ecdsa {
                    curve: EcdsaCurve::NistP256,
                },
            )
            .unwrap(),
            "p384" => PrivateKey::random(
                &mut rng,
                Algorithm::Ecdsa {
                    curve: EcdsaCurve::NistP384,
                },
            )
            .unwrap(),
            "p521" => PrivateKey::random(
                &mut rng,
                Algorithm::Ecdsa {
                    curve: EcdsaCurve::NistP521,
                },
            )
            .unwrap(),
            "rsa" => RSA
                .get_or_init(|| {
                    let kp = RsaKeypair::random(&mut rng, 2048).unwrap();
                    PrivateKey::new(kp.into(), "test-rsa").unwrap()
                })
                .clone(),
            _ => unreachable!(),
        }
    }

    pub(crate) fn openssh_pem(key: &PrivateKey) -> String {
        key.to_openssh(LineEnding::LF).unwrap().to_string()
    }

    fn blob(key: &PrivateKey) -> Vec<u8> {
        key.public_key().key_data().encode_vec().unwrap()
    }

    fn verify(key: &PrivateKey, data: &[u8], sig_blob: &[u8]) -> Signature {
        let sig = Signature::try_from(sig_blob).unwrap();
        key.public_key()
            .key_data()
            .verify(data, &sig)
            .expect("签名应能用公钥验过");
        sig
    }

    #[test]
    fn sign_and_verify_each_key_type() {
        for (alg, expect) in [
            ("ed25519", "ssh-ed25519"),
            ("p256", "ecdsa-sha2-nistp256"),
            ("p384", "ecdsa-sha2-nistp384"),
            ("p521", "ecdsa-sha2-nistp521"),
            ("rsa", "rsa-sha2-512"),
        ] {
            let key = test_key(alg);
            let pem = openssh_pem(&key);
            let data = b"hello agent";
            let sig = sign(&pem, &blob(&key), data, SignFlags(SignFlags::RSA_SHA2_512)).unwrap();
            let parsed = verify(&key, data, &sig);
            assert_eq!(parsed.algorithm().as_str(), expect, "{alg}");
            // 改一个字节验签失败
            let sig = Signature::try_from(&sig[..]).unwrap();
            assert!(key
                .public_key()
                .key_data()
                .verify(b"hello agenT", &sig)
                .is_err());
        }
    }

    #[test]
    fn rsa_flags_select_hash() {
        let key = test_key("rsa");
        let pem = openssh_pem(&key);
        for (flags, expect) in [
            (SignFlags::RSA_SHA2_256, "rsa-sha2-256"),
            (SignFlags::RSA_SHA2_512, "rsa-sha2-512"),
            (
                SignFlags::RSA_SHA2_256 | SignFlags::RSA_SHA2_512,
                "rsa-sha2-512",
            ),
        ] {
            let sig = sign(&pem, &blob(&key), b"x", SignFlags(flags)).unwrap();
            let parsed = verify(&key, b"x", &sig);
            assert_eq!(parsed.algorithm().as_str(), expect, "flags {flags}");
        }
        for flags in [0, 1, 8] {
            assert!(matches!(
                sign(&pem, &blob(&key), b"x", SignFlags(flags)),
                Err(KeyError::Sign)
            ));
        }
        let sig = sign_with_policy(&pem, &blob(&key), b"x", SignFlags(0), true).unwrap();
        assert_eq!(verify(&key, b"x", &sig).algorithm().as_str(), "ssh-rsa");
    }

    #[test]
    fn non_rsa_ignores_flags() {
        let key = test_key("ed25519");
        let pem = openssh_pem(&key);
        let a = sign(&pem, &blob(&key), b"x", SignFlags(0)).unwrap();
        let b = sign(&pem, &blob(&key), b"x", SignFlags(6)).unwrap();
        assert_eq!(a, b); // ed25519 是确定性签名
    }

    #[test]
    fn rejects_inconsistent_openssh_ec_keypair() {
        let key = test_key("p256");
        let KeypairData::Ecdsa(EcdsaKeypair::NistP256 { public, .. }) = key.key_data() else {
            unreachable!()
        };
        let other = p256::SecretKey::from_slice(&[1; 32]).unwrap();
        let bad = EcdsaKeypair::NistP256 {
            private: other.into(),
            public: *public,
        };
        let pem = openssh_pem(&PrivateKey::new(bad.into(), "").unwrap());
        assert!(public_key_from_private(&pem).is_err());
        assert!(sign(&pem, &blob(&key), b"test", SignFlags(0)).is_err());
    }

    #[test]
    fn mismatched_key_is_refused() {
        let a = test_key("ed25519");
        let b = test_key("p256");
        assert_eq!(
            sign(&openssh_pem(&a), &blob(&b), b"x", SignFlags(0)),
            Err(KeyError::Mismatch)
        );
    }

    #[test]
    fn public_key_info_matches_ssh_key() {
        for alg in ["ed25519", "p256", "p384", "p521", "rsa"] {
            let key = test_key(alg);
            let info = public_key_from_private(&openssh_pem(&key)).unwrap();
            assert_eq!(info.key_blob, blob(&key));
            assert_eq!(info.algorithm, key.algorithm().as_str());
            assert!(
                info.fingerprint.starts_with("SHA256:"),
                "{}",
                info.fingerprint
            );
            assert!(!info.openssh.contains(' ') || info.openssh.split(' ').count() == 2);
            // 公钥行再解析回来一致
            let line = format!("{} 我的钥匙", info.openssh);
            let parsed = parse_public_key(&line).unwrap();
            assert_eq!(parsed.key_blob, info.key_blob);
            assert_eq!(parsed.fingerprint, info.fingerprint);
            assert_eq!(parsed.comment, "我的钥匙");
        }
    }

    #[test]
    fn crlf_and_whitespace_are_tolerated() {
        let key = test_key("ed25519");
        let pem = format!("\r\n  {}  \r\n", openssh_pem(&key).replace('\n', "\r\n"));
        assert_eq!(public_key_from_private(&pem).unwrap().key_blob, blob(&key));
    }

    #[test]
    fn pkcs8_pkcs1_sec1_formats() {
        use ed25519_dalek::pkcs8::EncodePrivateKey as _;
        use rsa::pkcs1::EncodeRsaPrivateKey as _;

        let le = LineEnding::LF;

        // ed25519 PKCS#8
        let ed = test_key("ed25519");
        let KeypairData::Ed25519(kp) = ed.key_data() else {
            unreachable!()
        };
        let sk = ed25519_dalek::SigningKey::from_bytes(&kp.private.to_bytes());
        let pem = sk.to_pkcs8_pem(le).unwrap();
        check_format(&pem, &ed);

        // RSA PKCS#8 和 PKCS#1
        let r = test_key("rsa");
        let KeypairData::Rsa(kp) = r.key_data() else {
            unreachable!()
        };
        let rsa_key = rsa::PrivateKey::try_from(kp).unwrap();
        let pem8 =
            <rsa::PrivateKey as rsa::pkcs8::EncodePrivateKey>::to_pkcs8_pem(&rsa_key, le).unwrap();
        check_format(&pem8, &r);
        let pem1 = rsa_key.to_pkcs1_pem(le).unwrap();
        assert!(pem1.contains("BEGIN RSA PRIVATE KEY"));
        check_format(&pem1, &r);

        // P-256 / P-384 / P-521：PKCS#8 和 SEC1
        let p = test_key("p256");
        let KeypairData::Ecdsa(EcdsaKeypair::NistP256 { private, .. }) = p.key_data() else {
            unreachable!()
        };
        let sk = p256::SecretKey::from_slice(private.as_ref()).unwrap();
        check_format(&sk.to_sec1_pem(le).unwrap(), &p);
        check_format(
            &<p256::SecretKey as p256::pkcs8::EncodePrivateKey>::to_pkcs8_pem(&sk, le).unwrap(),
            &p,
        );

        let p = test_key("p384");
        let KeypairData::Ecdsa(EcdsaKeypair::NistP384 { private, .. }) = p.key_data() else {
            unreachable!()
        };
        let sk = p384::SecretKey::from_slice(private.as_ref()).unwrap();
        check_format(&sk.to_sec1_pem(le).unwrap(), &p);
        check_format(
            &<p384::SecretKey as p384::pkcs8::EncodePrivateKey>::to_pkcs8_pem(&sk, le).unwrap(),
            &p,
        );

        let p = test_key("p521");
        let KeypairData::Ecdsa(EcdsaKeypair::NistP521 { private, .. }) = p.key_data() else {
            unreachable!()
        };
        let sk = p521::SecretKey::from_slice(private.as_ref()).unwrap();
        check_format(&sk.to_sec1_pem(le).unwrap(), &p);
        check_format(
            &<p521::SecretKey as p521::pkcs8::EncodePrivateKey>::to_pkcs8_pem(&sk, le).unwrap(),
            &p,
        );
    }

    fn check_format(pem: &str, expected: &PrivateKey) {
        let info = public_key_from_private(pem).unwrap();
        assert_eq!(info.key_blob, blob(expected));
        let sig = sign(
            pem,
            &info.key_blob,
            b"fmt",
            SignFlags(SignFlags::RSA_SHA2_256),
        )
        .unwrap();
        verify(expected, b"fmt", &sig);
    }

    #[test]
    fn malformed_sec1_and_custom_algorithm_fail_without_echo() {
        let malformed = "-----BEGIN EC PRIVATE KEY-----\nAQID\n-----END EC PRIVATE KEY-----";
        assert_eq!(public_key_from_private(malformed), Err(KeyError::Invalid));
        let alg = Algorithm::new("test-marker@example.org").unwrap();
        let error = check_algorithm(&alg).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("test-marker"));
    }

    #[test]
    fn rejects_encrypted_unknown_and_garbage() {
        let enc8 =
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----";
        assert_eq!(public_key_from_private(enc8), Err(KeyError::Encrypted));
        let enc1 = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----";
        assert_eq!(public_key_from_private(enc1), Err(KeyError::Encrypted));
        assert_eq!(
            public_key_from_private("not a key"),
            Err(KeyError::UnknownFormat)
        );
        assert_eq!(
            public_key_from_private(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----"
            ),
            Err(KeyError::Invalid)
        );
        assert!(matches!(
            public_key_from_private(
                "-----BEGIN DSA PRIVATE KEY-----\n-----END DSA PRIVATE KEY-----"
            ),
            Err(KeyError::UnsupportedAlgorithm(_))
        ));
    }

    #[test]
    fn encrypted_openssh_key_is_rejected() {
        // ssh-key 自己加密需要 encryption 特性，这里没开；手工造一个标了加密的头部。
        // 用 OpenSSH 格式：cipher 名不是 none 就算加密。
        let key = test_key("ed25519");
        let pem = openssh_pem(&key);
        // 把 "none" cipher 改成 "aes256-ctr" 会让结构不再自洽，解析应报错（Invalid 或 Encrypted），
        // 不会签名成功。
        let tampered = {
            let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
            let mut raw = data_encoding::BASE64.decode(body.as_bytes()).unwrap();
            // 魔数 "openssh-key-v1\0"（15 字节）后面是 string ciphername
            assert_eq!(&raw[15..19], &[0, 0, 0, 4]);
            assert_eq!(&raw[19..23], b"none");
            raw.splice(15..23, [&[0u8, 0, 0, 10][..], b"aes256-ctr"].concat());
            let b64 = data_encoding::BASE64.encode(&raw);
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{b64}\n-----END OPENSSH PRIVATE KEY-----\n"
            )
        };
        assert!(matches!(
            public_key_from_private(&tampered),
            Err(KeyError::Encrypted | KeyError::Invalid)
        ));
    }

    #[test]
    fn key_errors_do_not_leak_material() {
        let key = test_key("ed25519");
        let pem = openssh_pem(&key);
        let err = sign(&pem, b"other", b"x", SignFlags(0)).unwrap_err();
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("OPENSSH"), "{shown}");
    }
}
