//! 密码生成器。
//!
//! 每种选中的字符类至少出现一次，其余位置从全部选中字符里均匀抽取，最后整体洗牌。
//! 抽取用拒绝采样，没有取模偏差。随机源可注入（生产用 [`crate::rng::os_rng`]）。

use crate::model::SecretString;
use crate::rng::{uniform_below, CryptoRng};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// 小写字母。
pub const LOWERCASE: &str = "abcdefghijklmnopqrstuvwxyz";
/// 大写字母。
pub const UPPERCASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// 数字。
pub const DIGITS: &str = "0123456789";
/// 符号（不含引号、反斜杠、空格、反引号，粘进 shell 和配置文件时不容易出事）。
pub const SYMBOLS: &str = "!@#$%^&*()-_=+[]{};:,.<>?/~";
/// 易读模式下排除的字符。
pub const AMBIGUOUS: &str = "0O1lI";
/// 最短长度。
pub const MIN_LENGTH: usize = 4;
/// 最长长度。
pub const MAX_LENGTH: usize = 256;

/// 生成规则。JSON 例：`{ "length": 24, "symbols": false }`（没写的用默认值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasswordPolicy {
    /// 长度（4–256），默认 20
    pub length: usize,
    /// 小写字母，默认开
    pub lowercase: bool,
    /// 大写字母，默认开
    pub uppercase: bool,
    /// 数字，默认开
    pub digits: bool,
    /// 符号，默认开
    pub symbols: bool,
    /// 易读模式：排除 `0 O 1 l I`，默认关
    pub avoid_ambiguous: bool,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            length: 20,
            lowercase: true,
            uppercase: true,
            digits: true,
            symbols: true,
            avoid_ambiguous: false,
        }
    }
}

impl PasswordPolicy {
    fn classes(&self) -> Vec<Vec<char>> {
        let filter = |s: &str| -> Vec<char> {
            s.chars()
                .filter(|c| !self.avoid_ambiguous || !AMBIGUOUS.contains(*c))
                .collect()
        };
        let mut out = Vec::new();
        for (on, set) in [
            (self.lowercase, LOWERCASE),
            (self.uppercase, UPPERCASE),
            (self.digits, DIGITS),
            (self.symbols, SYMBOLS),
        ] {
            if on {
                out.push(filter(set));
            }
        }
        out
    }
}

/// 按规则生成密码。
pub fn generate_password<R: CryptoRng + ?Sized>(
    policy: &PasswordPolicy,
    rng: &mut R,
) -> Result<SecretString> {
    if !(MIN_LENGTH..=MAX_LENGTH).contains(&policy.length) {
        return Err(Error::PasswordPolicy(format!(
            "长度应为 {MIN_LENGTH}–{MAX_LENGTH}"
        )));
    }
    let classes = policy.classes();
    if classes.is_empty() {
        return Err(Error::PasswordPolicy("至少要选一种字符".into()));
    }
    if policy.length < classes.len() {
        return Err(Error::PasswordPolicy("长度小于选中的字符种类数".into()));
    }
    let all: Vec<char> = classes.iter().flatten().copied().collect();
    let pick = |set: &[char], rng: &mut R| set[uniform_below(rng, set.len() as u32) as usize];

    let mut chars: Zeroizing<Vec<char>> = Zeroizing::new(Vec::with_capacity(policy.length));
    for c in &classes {
        chars.push(pick(c, rng));
    }
    while chars.len() < policy.length {
        chars.push(pick(&all, rng));
    }
    // Fisher–Yates 洗牌
    for i in (1..chars.len()).rev() {
        let j = uniform_below(rng, (i + 1) as u32) as usize;
        chars.swap(i, j);
    }
    Ok(SecretString::new(chars.iter().collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::DeterministicRng;
    use proptest::prelude::*;

    #[test]
    fn default_policy() {
        let mut rng = DeterministicRng::from_seed_u64(60);
        let p = generate_password(&PasswordPolicy::default(), &mut rng).unwrap();
        let s = p.expose();
        assert_eq!(s.chars().count(), 20);
        assert!(s.chars().any(|c| c.is_ascii_lowercase()));
        assert!(s.chars().any(|c| c.is_ascii_uppercase()));
        assert!(s.chars().any(|c| c.is_ascii_digit()));
        assert!(s.chars().any(|c| SYMBOLS.contains(c)));
        // 可注入：同种子同结果
        let mut a = DeterministicRng::from_seed_u64(1);
        let mut b = DeterministicRng::from_seed_u64(1);
        let pol = PasswordPolicy::default();
        assert_eq!(
            generate_password(&pol, &mut a).unwrap(),
            generate_password(&pol, &mut b).unwrap()
        );
        // 真随机源也能用
        let mut os = crate::rng::os_rng();
        assert_eq!(generate_password(&pol, &mut os).unwrap().len(), 20);
    }

    #[test]
    fn errors() {
        let mut rng = DeterministicRng::from_seed_u64(61);
        let none = PasswordPolicy {
            lowercase: false,
            uppercase: false,
            digits: false,
            symbols: false,
            ..Default::default()
        };
        assert!(generate_password(&none, &mut rng).is_err());
        for len in [0, 3, 257] {
            let p = PasswordPolicy {
                length: len,
                ..Default::default()
            };
            assert!(generate_password(&p, &mut rng).is_err());
        }
        let j: PasswordPolicy = serde_json::from_str(r#"{"length":8,"symbols":false}"#).unwrap();
        assert_eq!(j.length, 8);
        assert!(!j.symbols && j.lowercase);
    }

    proptest! {
        #[test]
        fn prop_policy_respected(length in 4usize..64, lo: bool, up: bool, di: bool, sy: bool,
                                 amb: bool, seed: u64) {
            prop_assume!(lo || up || di || sy);
            let pol = PasswordPolicy { length, lowercase: lo, uppercase: up, digits: di,
                                       symbols: sy, avoid_ambiguous: amb };
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let p = generate_password(&pol, &mut rng).unwrap();
            let s = p.expose();
            prop_assert_eq!(s.chars().count(), length);
            for c in s.chars() {
                let ok = (lo && c.is_ascii_lowercase()) || (up && c.is_ascii_uppercase())
                    || (di && c.is_ascii_digit()) || (sy && SYMBOLS.contains(c));
                prop_assert!(ok, "字符 {:?} 不在选中的字符集里", c);
                if amb { prop_assert!(!AMBIGUOUS.contains(c)); }
            }
            if lo { prop_assert!(s.chars().any(|c| c.is_ascii_lowercase())); }
            if up { prop_assert!(s.chars().any(|c| c.is_ascii_uppercase())); }
            if di { prop_assert!(s.chars().any(|c| c.is_ascii_digit())); }
            if sy { prop_assert!(s.chars().any(|c| SYMBOLS.contains(c))); }
        }
    }
}
