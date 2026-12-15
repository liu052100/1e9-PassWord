//! 一次性验证码（TOTP，RFC 6238）。
//!
//! 接受两种写法：
//!
//! - `otpauth://totp/发行方:账号?secret=BASE32&issuer=…&algorithm=SHA1|SHA256|SHA512&digits=6|7|8&period=30`
//! - 裸 base32 密钥（忽略大小写、空白、连字符和 `=` 填充），默认 SHA1 / 6 位 / 30 秒。
//!
//! 时间由调用方传入（Unix 秒），方便测试。

use crate::clock::Clock;
use crate::{Error, Result};
use ctutils::CtEq;
use hmac::{KeyInit, Mac};
use zeroize::{Zeroize, Zeroizing};

/// HMAC 算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TotpAlgorithm {
    /// HMAC-SHA1（默认）
    #[default]
    Sha1,
    /// HMAC-SHA256
    Sha256,
    /// HMAC-SHA512
    Sha512,
}

/// 一个 TOTP 设置。`Debug` 不打印密钥；丢弃时擦除密钥。
#[derive(Clone)]
pub struct Totp {
    secret: Zeroizing<Vec<u8>>,
    /// 算法
    pub algorithm: TotpAlgorithm,
    /// 位数（6–8）
    pub digits: u32,
    /// 周期（秒，1–3600）
    pub period: u64,
    /// 发行方（来自 URI）
    pub issuer: Option<String>,
    /// 账号（来自 URI 标签）
    pub account: Option<String>,
}

/// 某一时刻的验证码。
#[derive(Clone, Eq)]
pub struct TotpCode {
    /// 验证码
    pub code: String,
    /// 本周期还剩几秒
    pub remaining_secs: u64,
    /// 周期
    pub period: u64,
}

impl PartialEq for TotpCode {
    fn eq(&self, other: &Self) -> bool {
        self.remaining_secs == other.remaining_secs
            && self.period == other.period
            && bool::from(self.code.as_bytes().ct_eq(other.code.as_bytes()))
    }
}

impl std::fmt::Debug for TotpCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpCode")
            .field("code", &"***")
            .field("remaining_secs", &self.remaining_secs)
            .field("period", &self.period)
            .finish()
    }
}

impl Drop for TotpCode {
    fn drop(&mut self) {
        self.code.zeroize();
    }
}

impl std::fmt::Debug for Totp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Totp")
            .field("secret", &"***")
            .field("algorithm", &self.algorithm)
            .field("digits", &self.digits)
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

fn decode_base32(s: &str) -> Result<Zeroizing<Vec<u8>>> {
    let mut clean = Zeroizing::new(String::with_capacity(s.len()));
    for c in s.chars() {
        if c.is_whitespace() || c == '-' || c == '=' {
            continue;
        }
        clean.push(c.to_ascii_uppercase());
    }
    if clean.is_empty() {
        return Err(Error::Totp("密钥为空".into()));
    }
    // RFC 4648 base32 允许末尾非整字节；用宽松的规格（不检查末尾多余比特）。
    let mut spec = data_encoding::Specification::new();
    spec.symbols.push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567");
    spec.check_trailing_bits = false;
    let enc = spec.encoding().expect("base32 规格固定");
    enc.decode(clean.as_bytes())
        .map(Zeroizing::new)
        .map_err(|_| Error::Totp("密钥不是有效的 base32".into()))
}

fn percent_decode(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = b
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| Error::Totp("URI 里的 % 编码不正确".into()))?;
                out.push(hex);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| Error::Totp("URI 不是有效的 UTF-8".into()))
}

impl Totp {
    /// 由原始密钥构造。
    pub fn new(secret: &[u8], algorithm: TotpAlgorithm, digits: u32, period: u64) -> Result<Self> {
        if secret.is_empty() {
            return Err(Error::Totp("密钥为空".into()));
        }
        if !(6..=8).contains(&digits) {
            return Err(Error::Totp("位数应为 6–8".into()));
        }
        if !(1..=3600).contains(&period) {
            return Err(Error::Totp("周期应为 1–3600 秒".into()));
        }
        Ok(Self {
            secret: Zeroizing::new(secret.to_vec()),
            algorithm,
            digits,
            period,
            issuer: None,
            account: None,
        })
    }

    /// 解析 `otpauth://` URI 或裸 base32 密钥。
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        if !input
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("otpauth://"))
        {
            let secret = decode_base32(input)?;
            return Self::new(&secret, TotpAlgorithm::Sha1, 6, 30);
        }
        let rest = &input[10..];
        let (kind, rest) = rest
            .split_once('/')
            .ok_or_else(|| Error::Totp("URI 缺少类型".into()))?;
        if !kind.eq_ignore_ascii_case("totp") {
            return Err(Error::Totp("只支持 totp 类型".into()));
        }
        let (label, query) = rest.split_once('?').unwrap_or((rest, ""));
        let label = percent_decode(label)?;
        let (mut issuer, account) = match label.split_once(':') {
            Some((i, a)) => (Some(i.trim().to_string()), Some(a.trim().to_string())),
            None if label.is_empty() => (None, None),
            None => (None, Some(label.trim().to_string())),
        };
        let mut secret: Option<Zeroizing<Vec<u8>>> = None;
        let mut algorithm = TotpAlgorithm::Sha1;
        let mut digits = 6;
        let mut period = 30;
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = Zeroizing::new(percent_decode(v)?);
            match k.to_ascii_lowercase().as_str() {
                "secret" => secret = Some(decode_base32(&v)?),
                "issuer" => issuer = Some(v.to_string()),
                "algorithm" => {
                    algorithm = match v.to_ascii_uppercase().as_str() {
                        "SHA1" => TotpAlgorithm::Sha1,
                        "SHA256" => TotpAlgorithm::Sha256,
                        "SHA512" => TotpAlgorithm::Sha512,
                        _ => return Err(Error::Totp("不支持的算法".into())),
                    }
                }
                "digits" => {
                    digits = v
                        .parse()
                        .map_err(|_| Error::Totp("digits 不是数字".into()))?
                }
                "period" => {
                    period = v
                        .parse()
                        .map_err(|_| Error::Totp("period 不是数字".into()))?
                }
                _ => {} // 其他参数（如 image）忽略
            }
        }
        let secret = secret.ok_or_else(|| Error::Totp("URI 缺少 secret".into()))?;
        let mut t = Self::new(&secret, algorithm, digits, period)?;
        t.issuer = issuer.filter(|s| !s.is_empty());
        t.account = account.filter(|s| !s.is_empty());
        Ok(t)
    }

    /// 某个 Unix 时间的验证码。
    pub fn code_at(&self, unix_secs: u64) -> String {
        let counter = unix_secs / self.period;
        let msg = counter.to_be_bytes();
        let mut digest = Zeroizing::new(Vec::with_capacity(64));
        match self.algorithm {
            TotpAlgorithm::Sha1 => {
                digest.extend_from_slice(&hmac_once::<hmac::Hmac<sha1::Sha1>>(&self.secret, &msg))
            }
            TotpAlgorithm::Sha256 => {
                digest.extend_from_slice(&hmac_once::<hmac::Hmac<sha2::Sha256>>(&self.secret, &msg))
            }
            TotpAlgorithm::Sha512 => {
                digest.extend_from_slice(&hmac_once::<hmac::Hmac<sha2::Sha512>>(&self.secret, &msg))
            }
        }
        // RFC 4226 §5.3 动态截断
        let offset = (digest[digest.len() - 1] & 0x0f) as usize;
        let bin = (u32::from(digest[offset] & 0x7f) << 24)
            | (u32::from(digest[offset + 1]) << 16)
            | (u32::from(digest[offset + 2]) << 8)
            | u32::from(digest[offset + 3]);
        let modulus = 10u32.pow(self.digits);
        format!("{:0width$}", bin % modulus, width = self.digits as usize)
    }

    /// 本周期还剩几秒。
    pub fn remaining_secs(&self, unix_secs: u64) -> u64 {
        self.period - unix_secs % self.period
    }

    /// 某个 Unix 时间的验证码和剩余秒数。
    pub fn at(&self, unix_secs: u64) -> TotpCode {
        TotpCode {
            code: self.code_at(unix_secs),
            remaining_secs: self.remaining_secs(unix_secs),
            period: self.period,
        }
    }

    /// 按时钟取当前验证码。
    pub fn now(&self, clock: &dyn Clock) -> TotpCode {
        self.at(clock.unix_secs())
    }
}

fn hmac_once<M: Mac + KeyInit>(key: &[u8], msg: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut mac = <M as KeyInit>::new_from_slice(key).expect("HMAC 接受任意长度钥匙");
    mac.update(msg);
    Zeroizing::new(mac.finalize().into_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    const SEED20: &[u8] = b"12345678901234567890";
    const SEED32: &[u8] = b"12345678901234567890123456789012";
    const SEED64: &[u8] = b"1234567890123456789012345678901234567890123456789012345678901234";

    /// RFC 6238 附录 B
    #[test]
    fn rfc6238_appendix_b() {
        let rows: [(u64, &str, &str, &str); 6] = [
            (59, "94287082", "46119246", "90693936"),
            (1111111109, "07081804", "68084774", "25091201"),
            (1111111111, "14050471", "67062674", "99943326"),
            (1234567890, "89005924", "91819424", "93441116"),
            (2000000000, "69279037", "90698825", "38618901"),
            (20000000000, "65353130", "77737706", "47863826"),
        ];
        let s1 = Totp::new(SEED20, TotpAlgorithm::Sha1, 8, 30).unwrap();
        let s256 = Totp::new(SEED32, TotpAlgorithm::Sha256, 8, 30).unwrap();
        let s512 = Totp::new(SEED64, TotpAlgorithm::Sha512, 8, 30).unwrap();
        for (t, a, b, c) in rows {
            assert_eq!(s1.code_at(t), a, "SHA1 @ {t}");
            assert_eq!(s256.code_at(t), b, "SHA256 @ {t}");
            assert_eq!(s512.code_at(t), c, "SHA512 @ {t}");
        }
    }

    fn b32(bytes: &[u8]) -> String {
        data_encoding::BASE32_NOPAD.encode(bytes)
    }

    #[test]
    fn parse_bare_secret() {
        let s = b32(SEED20).to_lowercase();
        let spaced: String = s
            .chars()
            .enumerate()
            .flat_map(|(i, c)| if i % 4 == 3 { vec![c, ' '] } else { vec![c] })
            .collect();
        let t = Totp::parse(&spaced).unwrap();
        assert_eq!(t.digits, 6);
        assert_eq!(t.period, 30);
        assert_eq!(t.algorithm, TotpAlgorithm::Sha1);
        // 6 位 = 8 位结果的后 6 位
        assert_eq!(t.code_at(59), "287082");
        assert!(Totp::parse("").is_err());
        assert!(Totp::parse("not base32 !!").is_err());
        // 带 = 填充
        assert!(Totp::parse(&data_encoding::BASE32.encode(b"abc")).is_ok());
    }

    #[test]
    fn uri_input_stays_out_of_errors_and_debug() {
        for uri in [
            "otpauth://PRIVATE/x",
            "otpauth://totp/x?secret=GEZDGNBV&algorithm=PRIVATE",
        ] {
            let e = Totp::parse(uri).unwrap_err();
            assert!(!format!("{e:?} {e}").contains("PRIVATE"));
        }
        let t = Totp::parse("otpauth://totp/PRIVATE:PRIVATE?secret=GEZDGNBV").unwrap();
        assert!(!format!("{t:?}").contains("PRIVATE"));
        let mut code = t.at(59);
        assert_eq!(code, code.clone());
        let copy = code.clone();
        code.code.push('0');
        assert_ne!(code, copy);
    }

    #[test]
    fn parse_uri() {
        let uri = format!(
            "otpauth://totp/Example%20Co:alice%40example.com?secret={}&issuer=Example%20Co&algorithm=SHA256&digits=8&period=60",
            b32(SEED32)
        );
        let t = Totp::parse(&uri).unwrap();
        assert_eq!(t.algorithm, TotpAlgorithm::Sha256);
        assert_eq!(t.digits, 8);
        assert_eq!(t.period, 60);
        assert_eq!(t.issuer.as_deref(), Some("Example Co"));
        assert_eq!(t.account.as_deref(), Some("alice@example.com"));
        // period=60 时 t=119 的计数器是 1，和 period=30、t=59 相同
        assert_eq!(t.code_at(119), "46119246");

        let sha512 = format!(
            "OTPAUTH://TOTP/x?secret={}&algorithm=sha512&digits=8",
            b32(SEED64)
        );
        assert_eq!(Totp::parse(&sha512).unwrap().code_at(59), "90693936");

        for bad in [
            "otpauth://hotp/x?secret=GEZDGNBV".to_string(),
            "otpauth://totp/x?issuer=a".to_string(),
            "otpauth://totp/x?secret=GEZDGNBV&digits=5".to_string(),
            "otpauth://totp/x?secret=GEZDGNBV&digits=9".to_string(),
            "otpauth://totp/x?secret=GEZDGNBV&period=0".to_string(),
            "otpauth://totp/x?secret=GEZDGNBV&algorithm=MD5".to_string(),
            "otpauth://totp/x%zz?secret=GEZDGNBV".to_string(),
        ] {
            assert!(Totp::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn clock_and_remaining() {
        let t = Totp::new(SEED20, TotpAlgorithm::Sha1, 8, 30).unwrap();
        let c = ManualClock::from_unix(1111111109);
        let code = t.now(&c);
        assert_eq!(code.code, "07081804");
        assert_eq!(code.remaining_secs, 30 - 1111111109 % 30);
        assert_eq!(t.remaining_secs(60), 30);
        let dbg = format!("{t:?} {code:?}");
        assert!(!dbg.contains("07081804"));
    }
}
