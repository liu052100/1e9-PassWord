//! 额外密钥（Secret Key）：128 位随机数，只存在设备上和应急卡上。
//!
//! 显示格式（共 40 个字符）：
//!
//! ```text
//! A1-3F2A9C-XXXXXX-XXXXX-XXXXX-XXXXX-XXXXX
//! ^^ ^^^^^^ ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
//! │  │      └ 128 位随机数的 Crockford Base32，26 个字符，按 6-5-5-5-5 分组
//! │  └ 账户编号的前 6 个字符（大写）
//! └ 格式版本
//! ```
//!
//! 128 位要 26 个 Base32 字符（文档里写的 5 组 × 5 = 25 个字符装不下），所以第一组是 6 个字符，
//! 见 `docs/接口说明.md`“实现时补充的决定”。
//!
//! 输入时忽略大小写、连字符和空白，并把 `O`→`0`、`I`/`L`→`1`。

use crate::encoding::{crockford_value, CROCKFORD};
use crate::rng::{random_array, CryptoRng};
use crate::{Error, Result};
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// 格式版本前缀。
pub const SECRET_KEY_VERSION: &str = "A1";
/// 随机部分的字符数。
const SECRET_CHARS: usize = 26;
/// 账户前缀字符数。
const PREFIX_CHARS: usize = 6;

/// 额外密钥。`Debug` 不打印内容，丢弃时擦除。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretKey {
    bytes: [u8; 16],
    /// 账户编号前 6 个字符（ASCII 大写）
    prefix: [u8; PREFIX_CHARS],
}

impl SecretKey {
    /// 为某个账户生成新的额外密钥。
    pub fn generate<R: CryptoRng + ?Sized>(account_id: Uuid, rng: &mut R) -> Self {
        Self {
            bytes: random_array(rng),
            prefix: account_prefix(account_id),
        }
    }

    /// 由原始字节和账户编号构造（例如从设备上的存储读回来）。
    pub fn from_parts(account_id: Uuid, bytes: [u8; 16]) -> Self {
        Self {
            bytes,
            prefix: account_prefix(account_id),
        }
    }

    /// 解析用户输入的文本。
    pub fn parse(input: &str) -> Result<Self> {
        let mut norm = Zeroizing::new(String::with_capacity(input.len()));
        for c in input.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            };
            norm.push(c);
        }
        let b = norm.as_bytes();
        if !norm.starts_with(SECRET_KEY_VERSION) {
            return Err(Error::SecretKeyFormat("应以 A1 开头"));
        }
        if b.len() != 2 + PREFIX_CHARS + SECRET_CHARS {
            return Err(Error::SecretKeyFormat(
                "长度不对（去掉连字符后应为 34 个字符）",
            ));
        }
        let mut prefix = [0u8; PREFIX_CHARS];
        for (i, &c) in b[2..2 + PREFIX_CHARS].iter().enumerate() {
            if !c.is_ascii_hexdigit() {
                return Err(Error::SecretKeyFormat("账户前缀含有无效字符"));
            }
            prefix[i] = c;
        }
        let mut v = Zeroizing::new(0u128);
        for (i, &c) in b[2 + PREFIX_CHARS..].iter().enumerate() {
            let d = crockford_value(c).ok_or(Error::SecretKeyFormat("含有无效字符"))?;
            if i == 0 && d >= 8 {
                // 26×5 = 130 位，最高 2 位必须是 0
                return Err(Error::SecretKeyFormat("超出 128 位"));
            }
            *v = (*v << 5) | u128::from(d);
        }
        Ok(Self {
            bytes: v.to_be_bytes(),
            prefix,
        })
    }

    /// 显示格式：`A1-XXXXXX-XXXXXX-XXXXX-XXXXX-XXXXX-XXXXX`。
    pub fn display(&self) -> Zeroizing<String> {
        let mut v = u128::from_be_bytes(self.bytes);
        let mut chars = Zeroizing::new([0u8; SECRET_CHARS]);
        for i in (0..SECRET_CHARS).rev() {
            chars[i] = CROCKFORD[(v & 31) as usize];
            v >>= 5;
        }
        let mut out = Zeroizing::new(String::with_capacity(40));
        out.push_str(SECRET_KEY_VERSION);
        out.push('-');
        out.push_str(self.account_prefix());
        let groups: [(usize, usize); 5] = [(0, 6), (6, 11), (11, 16), (16, 21), (21, 26)];
        for (s, e) in groups {
            out.push('-');
            for &c in &chars[s..e] {
                out.push(c as char);
            }
        }
        out
    }

    /// 账户前缀（6 个大写十六进制字符）。
    pub fn account_prefix(&self) -> &str {
        std::str::from_utf8(&self.prefix).expect("前缀只含 ASCII")
    }

    /// 这把额外密钥是不是这个账户的（只比前缀，用来提早提示“认错库了”）。
    pub fn belongs_to(&self, account_id: Uuid) -> bool {
        self.prefix == account_prefix(account_id)
    }

    /// 16 字节原始值。小心使用。
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.bytes
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretKey(A1-{}-***)", self.account_prefix())
    }
}

fn account_prefix(account_id: Uuid) -> [u8; PREFIX_CHARS] {
    let s = account_id.to_string();
    let mut p = [0u8; PREFIX_CHARS];
    p.copy_from_slice(&s.as_bytes()[..PREFIX_CHARS]);
    p.make_ascii_uppercase();
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;
    use proptest::prelude::*;

    fn acct() -> Uuid {
        Uuid::parse_str("3f2a9c11-1111-4111-8111-111111111111").unwrap()
    }

    #[test]
    fn display_shape() {
        let mut rng = DeterministicRng::from_seed_u64(3);
        let k = SecretKey::generate(acct(), &mut rng);
        let s = k.display();
        assert_eq!(s.len(), 40);
        let parts: Vec<&str> = s.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![2, 6, 6, 5, 5, 5, 5]
        );
        assert_eq!(parts[0], "A1");
        assert_eq!(parts[1], "3F2A9C");
        assert!(k.belongs_to(acct()));
        assert!(!k.belongs_to(Uuid::nil()));
        assert_eq!(format!("{k:?}"), "SecretKey(A1-3F2A9C-***)");
    }

    #[test]
    fn known_value() {
        let k = SecretKey::from_parts(acct(), [0xff; 16]);
        assert_eq!(&*k.display(), "A1-3F2A9C-7ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ");
        let z = SecretKey::from_parts(acct(), [0; 16]);
        assert_eq!(&*z.display(), "A1-3F2A9C-000000-00000-00000-00000-00000");
    }

    #[test]
    fn parse_is_lenient() {
        let mut rng = DeterministicRng::from_seed_u64(4);
        let k = SecretKey::generate(acct(), &mut rng);
        let shown = k.display().to_string();
        // 小写、去掉连字符、加空格
        let messy = shown.to_lowercase().replace('-', " ");
        let p = SecretKey::parse(&messy).unwrap();
        assert_eq!(p.as_bytes(), k.as_bytes());
        assert_eq!(p.account_prefix(), "3F2A9C");
        // O→0，I/L→1
        let zero = SecretKey::from_parts(acct(), [0; 16]);
        let with_o = "a1-3f2a9c-OOOOOO-ooooo-00000-00000-0000O";
        assert_eq!(
            SecretKey::parse(with_o).unwrap().as_bytes(),
            zero.as_bytes()
        );
        let one = SecretKey::parse("A1-3F2A9C-000000-00000-00000-00000-0000L").unwrap();
        let one2 = SecretKey::parse("A1-3F2A9C-000000-00000-00000-00000-0000i").unwrap();
        assert_eq!(one.as_bytes()[15], 1);
        assert_eq!(one2.as_bytes(), one.as_bytes());
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert!(SecretKey::parse("A2-3F2A9C-000000-00000-00000-00000-00000").is_err());
        assert!(SecretKey::parse("A1-3F2A9C-000000-00000-00000-00000-0000").is_err());
        assert!(SecretKey::parse("A1-3F2A9C-000000-00000-00000-00000-0000U").is_err());
        assert!(SecretKey::parse("A1-3G2A9C-000000-00000-00000-00000-00000").is_err());
        // 超出 128 位
        assert!(SecretKey::parse("A1-3F2A9C-800000-00000-00000-00000-00000").is_err());
        assert!(SecretKey::parse("").is_err());
    }

    proptest! {
        #[test]
        fn prop_roundtrip(bytes in any::<[u8; 16]>()) {
            let k = SecretKey::from_parts(acct(), bytes);
            let p = SecretKey::parse(&k.display()).unwrap();
            prop_assert_eq!(p.as_bytes(), &bytes);
        }
    }
}
