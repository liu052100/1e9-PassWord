//! base64url（不带填充）编码，以及给 serde 用的辅助。
//!
//! API 里的密文、盐等二进制字段一律用 base64url（无填充）传输。解码是严格的：
//! 带 `=`、带标准 base64 的 `+` `/`、末尾多余比特不为 0，都会被拒绝。
//!
//! 两种用法：
//!
//! ```
//! use pw_core::encoding::{Base64Url, base64url};
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct A {
//!     ciphertext: Base64Url,              // 新类型
//!     #[serde(with = "base64url")]
//!     salt: Vec<u8>,                       // 或者给 Vec<u8> 加 with
//! }
//! ```

use crate::{Error, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// 编码成 base64url（无填充）。
pub fn encode_b64(bytes: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(bytes)
}

/// 严格解码 base64url（无填充）。
pub fn decode_b64(s: &str) -> Result<Vec<u8>> {
    data_encoding::BASE64URL_NOPAD
        .decode(s.as_bytes())
        .map_err(|_| Error::Format("base64url 编码不正确".into()))
}

/// 一段二进制数据，JSON 里表示成 base64url（无填充）字符串。
///
/// `Debug` 只打印长度，不打印内容。
#[derive(Clone, PartialEq, Eq, Default, Hash)]
pub struct Base64Url(pub Vec<u8>);

impl Base64Url {
    /// 包装一段字节。
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }
    /// 取出字节。
    pub fn into_inner(self) -> Vec<u8> {
        self.0
    }
    /// 字节切片。
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for Base64Url {
    fn from(v: Vec<u8>) -> Self {
        Self(v)
    }
}

impl AsRef<[u8]> for Base64Url {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Base64Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Base64Url({} 字节)", self.0.len())
    }
}

impl Serialize for Base64Url {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        base64url::serialize(&self.0, s)
    }
}

impl<'de> Deserialize<'de> for Base64Url {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        base64url::deserialize(d).map(Self)
    }
}

/// `#[serde(with = "pw_core::encoding::base64url")]` 用于 `Vec<u8>` 字段。
pub mod base64url {
    use super::*;

    /// 序列化。
    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode_b64(bytes))
    }

    /// 反序列化。
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("base64url（无填充）字符串")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Vec<u8>, E> {
                decode_b64(v).map_err(|_| E::custom("base64url 编码不正确"))
            }
        }
        d.deserialize_str(V)
    }
}

/// `#[serde(with = "pw_core::encoding::base64url_array")]` 用于 `[u8; N]` 字段。
pub mod base64url_array {
    use super::*;

    /// 序列化。
    pub fn serialize<S: Serializer, const N: usize>(
        bytes: &[u8; N],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode_b64(bytes))
    }

    /// 反序列化，长度必须正好是 N。
    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        d: D,
    ) -> Result<[u8; N], D::Error> {
        let v = base64url::deserialize(d)?;
        <[u8; N]>::try_from(v.as_slice())
            .map_err(|_| serde::de::Error::custom(format!("长度应为 {N} 字节")))
    }
}

/// Crockford Base32 字母表（不含 I L O U）。
pub(crate) const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Crockford 字符 → 数值（调用前已经转成大写并做过 O/I/L 映射）。
pub(crate) fn crockford_value(c: u8) -> Option<u8> {
    CROCKFORD.iter().position(|&x| x == c).map(|p| p as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_strictness() {
        assert_eq!(encode_b64(b"\xfb\xff"), "-_8");
        assert_eq!(decode_b64("-_8").unwrap(), b"\xfb\xff");
        assert!(decode_b64("-_8=").is_err(), "不接受填充");
        assert!(decode_b64("+/8").is_err(), "不接受标准 base64 字符");
        assert!(decode_b64("-_9").is_err(), "末尾多余比特必须为 0");
        let j = serde_json::to_string(&Base64Url::new(vec![1, 2, 3])).unwrap();
        assert_eq!(j, "\"AQID\"");
        let b: Base64Url = serde_json::from_str(&j).unwrap();
        assert_eq!(b.as_bytes(), &[1, 2, 3]);
        assert_eq!(format!("{b:?}"), "Base64Url(3 字节)");
    }
}
