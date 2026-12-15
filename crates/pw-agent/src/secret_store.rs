//! 额外密钥的本机存储（文档《加密与数据格式》§3）。
//!
//! 文件内容（保护前）：`b"1e9pwsk1"` ‖ 账户编号 16 字节 ‖ 额外密钥 16 字节。
//! Windows 上整段用 DPAPI（当前用户）加密后写进 `%APPDATA%\1e9pw\secret-key.bin`；
//! Linux 上原样写进 `~/.local/share/1e9pw/secret-key`，权限 0600。
//!
//! 同一套保护也用于本地库里的设备令牌（[`protect_str`] / [`unprotect_str`]）。

use std::path::Path;

use pw_core::secret_key::SecretKey;
use pw_core::uuid::Uuid;
use pw_core::zeroize::Zeroizing;

use crate::error::{AgentError, AgentResult};
use crate::sys;

const MAGIC: &[u8; 8] = b"1e9pwsk1";

/// 保存额外密钥。
pub fn save_secret_key(path: &Path, account_id: Uuid, key: &SecretKey) -> AgentResult<()> {
    let mut plain = Zeroizing::new(Vec::with_capacity(40));
    plain.extend_from_slice(MAGIC);
    plain.extend_from_slice(account_id.as_bytes());
    plain.extend_from_slice(key.as_bytes());
    let data = Zeroizing::new(sys::protect(&plain).map_err(|e| AgentError::io("保护额外密钥", e))?);
    if let Some(dir) = path.parent() {
        sys::create_private_dir(dir).map_err(|e| AgentError::io("建数据目录", e))?;
    }
    sys::write_private_file(path, &data).map_err(|e| AgentError::io("写额外密钥文件", e))
}

/// 读回额外密钥和它所属的账户编号。文件不存在返回 `None`。
pub fn load_secret_key(path: &Path) -> AgentResult<Option<(Uuid, SecretKey)>> {
    #[cfg(unix)]
    let bytes = sys::private_file(path, false).and_then(|mut file| {
        use std::io::Read;
        let mut buf = Zeroizing::new(Vec::with_capacity(41));
        (&mut file).take(41).read_to_end(&mut buf)?;
        Ok(buf)
    });
    #[cfg(windows)]
    let bytes = std::fs::read(path).map(Zeroizing::new);
    let data = match bytes {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(AgentError::io("读额外密钥文件", e)),
    };
    let plain =
        Zeroizing::new(sys::unprotect(&data).map_err(|e| AgentError::io("解开额外密钥文件", e))?);
    if plain.len() != 40 || &plain[..8] != MAGIC {
        return Err(AgentError::internal("额外密钥文件格式不对"));
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&plain[8..24]);
    let mut bytes = Zeroizing::new([0u8; 16]);
    bytes.copy_from_slice(&plain[24..40]);
    let account_id = Uuid::from_bytes(id);
    Ok(Some((
        account_id,
        SecretKey::from_parts(account_id, *bytes),
    )))
}

/// 删除额外密钥文件（恢复备份到另一个账户时用）。
pub fn remove_secret_key(path: &Path) -> AgentResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AgentError::io("删额外密钥文件", e)),
    }
}

/// 保护一段短文本（设备令牌），结果是 base64url。
pub fn protect_str(s: &str) -> AgentResult<String> {
    let data =
        Zeroizing::new(sys::protect(s.as_bytes()).map_err(|e| AgentError::io("保护设备令牌", e))?);
    Ok(pw_core::encoding::encode_b64(&data))
}

/// 见 [`protect_str`]。
pub fn unprotect_str(s: &str) -> AgentResult<Zeroizing<String>> {
    let data = Zeroizing::new(
        pw_core::encoding::decode_b64(s).map_err(|_| AgentError::internal("设备令牌格式不对"))?,
    );
    let plain =
        Zeroizing::new(sys::unprotect(&data).map_err(|e| AgentError::io("解开设备令牌", e))?);
    let s = std::str::from_utf8(&plain).map_err(|_| AgentError::internal("设备令牌格式不对"))?;
    Ok(Zeroizing::new(s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pw_core::rng::DeterministicRng;

    #[test]
    fn secret_key_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("secret-key.bin");
        assert!(load_secret_key(&path).unwrap().is_none());
        let mut rng = DeterministicRng::from_seed_u64(1);
        let acct = Uuid::from_u128(0x3f2a9c00_0000_4000_8000_000000000001);
        let key = SecretKey::generate(acct, &mut rng);
        save_secret_key(&path, acct, &key).unwrap();
        let raw = std::fs::read(&path).unwrap();
        // 文件里不能直接看到额外密钥字节（Windows 上是 DPAPI 密文）
        #[cfg(windows)]
        assert!(!raw.windows(16).any(|w| w == key.as_bytes()));
        #[cfg(not(windows))]
        assert_eq!(raw.len(), 40);
        let (id, back) = load_secret_key(&path).unwrap().unwrap();
        assert_eq!(id, acct);
        assert_eq!(back.as_bytes(), key.as_bytes());
        assert_eq!(*back.display(), *key.display());
        remove_secret_key(&path).unwrap();
        assert!(load_secret_key(&path).unwrap().is_none());
    }

    #[test]
    fn token_round_trip() {
        let p = protect_str("fake-token").unwrap();
        assert!(!p.contains("fake-token"));
        assert_eq!(&*unprotect_str(&p).unwrap(), "fake-token");
    }
}
