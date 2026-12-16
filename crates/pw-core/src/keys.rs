//! 钥匙层级与内容加解密，见 `docs/加密与数据格式.md` §2、§4。
//!
//! ```text
//! AMK ──包装──► GK（每个分组一把）──包装──► IK（每个条目一把）──加密──► 条目内容
//!                 └──加密──► 分组内容                     附件钥匙（存在条目内容里）──► 附件
//! ```
//!
//! - 钥匙包装的明文是钥匙的 **32 个原始字节**（不是 JSON）。
//! - 分组内容用 **GK** 加密（以后“只给某台机器某个分组”时，给它 GK 就够了）。
//! - 每次写入新版本都要重新加密内容（版本号在 AAD 里）；条目换分组时，用新 GK 重新包装 IK，
//!   并以新分组编号写一个新版本的内容。

use crate::crypto::{open, seal, Aad, ENVELOPE_OVERHEAD};
use crate::error::json_error;
use crate::model::{Group, Item, MAX_ATTACHMENT_SIZE};
use crate::rng::CryptoRng;
use crate::{Error, Result};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use crate::crypto::{
    AccountMasterKey, AttachmentKey, GroupKey, ItemKey, SymmetricKey, UnlockKey,
};

/// 用 AMK 包装分组钥匙。
pub fn wrap_group_key<R: CryptoRng + ?Sized>(
    amk: &AccountMasterKey,
    account_id: Uuid,
    group_id: Uuid,
    gk: &GroupKey,
    rng: &mut R,
) -> Vec<u8> {
    seal(
        amk,
        &Aad::group_key(account_id, group_id),
        gk.as_bytes(),
        rng,
    )
}

/// 用 AMK 解开分组钥匙。
pub fn unwrap_group_key(
    amk: &AccountMasterKey,
    account_id: Uuid,
    group_id: Uuid,
    envelope: &[u8],
) -> Result<GroupKey> {
    let pt = open(amk, &Aad::group_key(account_id, group_id), envelope)?;
    GroupKey::from_slice(&pt)
}

/// 用 GK 包装条目钥匙。
pub fn wrap_item_key<R: CryptoRng + ?Sized>(
    gk: &GroupKey,
    account_id: Uuid,
    group_id: Uuid,
    item_id: Uuid,
    ik: &ItemKey,
    rng: &mut R,
) -> Vec<u8> {
    seal(
        gk,
        &Aad::item_key(account_id, group_id, item_id),
        ik.as_bytes(),
        rng,
    )
}

/// 用 GK 解开条目钥匙。
pub fn unwrap_item_key(
    gk: &GroupKey,
    account_id: Uuid,
    group_id: Uuid,
    item_id: Uuid,
    envelope: &[u8],
) -> Result<ItemKey> {
    let pt = open(gk, &Aad::item_key(account_id, group_id, item_id), envelope)?;
    ItemKey::from_slice(&pt)
}

pub(crate) fn to_json<T: serde::Serialize>(v: &T) -> Result<Zeroizing<Vec<u8>>> {
    let mut buf = Zeroizing::new(Vec::with_capacity(1024));
    serde_json::to_writer(&mut *buf, v).map_err(|e| json_error(&e))?;
    Ok(buf)
}

/// 加密分组内容（第 `version` 版）。
pub fn seal_group<R: CryptoRng + ?Sized>(
    gk: &GroupKey,
    account_id: Uuid,
    group_id: Uuid,
    version: u64,
    group: &Group,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let pt = to_json(group)?;
    Ok(seal(
        gk,
        &Aad::group(account_id, group_id, version),
        &pt,
        rng,
    ))
}

/// 解密分组内容（第 `version` 版）。
pub fn open_group(
    gk: &GroupKey,
    account_id: Uuid,
    group_id: Uuid,
    version: u64,
    envelope: &[u8],
) -> Result<Group> {
    let pt = open(gk, &Aad::group(account_id, group_id, version), envelope)?;
    serde_json::from_slice(&pt).map_err(|e| json_error(&e))
}

/// 加密条目内容（第 `version` 版）。
pub fn seal_item<R: CryptoRng + ?Sized>(
    ik: &ItemKey,
    account_id: Uuid,
    group_id: Uuid,
    item_id: Uuid,
    version: u64,
    item: &Item,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let pt = to_json(item)?;
    Ok(seal(
        ik,
        &Aad::item(account_id, group_id, item_id, version),
        &pt,
        rng,
    ))
}

/// 解密条目内容（第 `version` 版）。
pub fn open_item(
    ik: &ItemKey,
    account_id: Uuid,
    group_id: Uuid,
    item_id: Uuid,
    version: u64,
    envelope: &[u8],
) -> Result<Item> {
    let pt = open(
        ik,
        &Aad::item(account_id, group_id, item_id, version),
        envelope,
    )?;
    serde_json::from_slice(&pt).map_err(|e| json_error(&e))
}

/// 加密附件。明文超过 100 MB 返回 [`Error::AttachmentTooLarge`]。
pub fn seal_attachment<R: CryptoRng + ?Sized>(
    key: &AttachmentKey,
    account_id: Uuid,
    blob_id: Uuid,
    data: &[u8],
    rng: &mut R,
) -> Result<Vec<u8>> {
    if data.len() as u64 > MAX_ATTACHMENT_SIZE {
        return Err(Error::AttachmentTooLarge);
    }
    Ok(seal(key, &Aad::blob(account_id, blob_id), data, rng))
}

/// 解密附件。
pub fn open_attachment(
    key: &AttachmentKey,
    account_id: Uuid,
    blob_id: Uuid,
    envelope: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    if envelope.len() as u64 > MAX_ATTACHMENT_SIZE + ENVELOPE_OVERHEAD as u64 {
        return Err(Error::AttachmentTooLarge);
    }
    open(key, &Aad::blob(account_id, blob_id), envelope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Field, FieldKind, Sensitivity};
    use crate::rng::DeterministicRng;
    use proptest::prelude::*;

    fn ids() -> (Uuid, Uuid, Uuid) {
        (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3))
    }

    fn sample_item(rng: &mut DeterministicRng) -> Item {
        let mut it = Item::new(
            "login",
            "示例",
            Sensitivity::High,
            "2026-12-14T08:00:00Z".parse().unwrap(),
            Uuid::from_u128(77),
        );
        it.fields
            .push(Field::new("密码", FieldKind::Password, "fake-secret", rng));
        it
    }

    #[test]
    fn full_chain_roundtrip() {
        let mut rng = DeterministicRng::from_seed_u64(20);
        let (a, g, i) = ids();
        let amk = AccountMasterKey::generate(&mut rng);
        let gk = GroupKey::generate(&mut rng);
        let ik = ItemKey::generate(&mut rng);

        let wgk = wrap_group_key(&amk, a, g, &gk, &mut rng);
        let gk2 = unwrap_group_key(&amk, a, g, &wgk).unwrap();
        assert_eq!(gk2.as_bytes(), gk.as_bytes());

        let wik = wrap_item_key(&gk2, a, g, i, &ik, &mut rng);
        let ik2 = unwrap_item_key(&gk, a, g, i, &wik).unwrap();
        assert_eq!(ik2.as_bytes(), ik.as_bytes());

        let group = Group::new("公司", Sensitivity::High);
        let gct = seal_group(&gk, a, g, 1, &group, &mut rng).unwrap();
        assert_eq!(open_group(&gk, a, g, 1, &gct).unwrap(), group);

        let item = sample_item(&mut rng);
        let ict = seal_item(&ik, a, g, i, 4, &item, &mut rng).unwrap();
        assert_eq!(open_item(&ik, a, g, i, 4, &ict).unwrap(), item);
        // 密文里看不到明文
        assert!(!ict.windows(11).any(|w| w == b"fake-secret"));

        let ak = AttachmentKey::generate(&mut rng);
        let b = Uuid::from_u128(5);
        let bct = seal_attachment(&ak, a, b, b"file body", &mut rng).unwrap();
        assert_eq!(&*open_attachment(&ak, a, b, &bct).unwrap(), b"file body");
    }

    #[test]
    fn swapped_ciphertexts_fail() {
        // 服务器调包：换条目、换版本、换分组、换账户，都必须解密失败
        let mut rng = DeterministicRng::from_seed_u64(21);
        let (a, g, i) = ids();
        let ik = ItemKey::generate(&mut rng);
        let item = sample_item(&mut rng);
        let ct = seal_item(&ik, a, g, i, 4, &item, &mut rng).unwrap();
        let other = Uuid::from_u128(99);
        assert!(matches!(
            open_item(&ik, a, g, i, 3, &ct),
            Err(Error::Decrypt)
        ));
        assert!(open_item(&ik, a, g, other, 4, &ct).is_err());
        assert!(open_item(&ik, a, other, i, 4, &ct).is_err());
        assert!(open_item(&ik, other, g, i, 4, &ct).is_err());

        let amk = AccountMasterKey::generate(&mut rng);
        let gk = GroupKey::generate(&mut rng);
        let w = wrap_group_key(&amk, a, g, &gk, &mut rng);
        assert!(unwrap_group_key(&amk, a, other, &w).is_err());
        let wik = wrap_item_key(&gk, a, g, i, &ik, &mut rng);
        assert!(unwrap_item_key(&gk, a, g, other, &wik).is_err());

        let ak = AttachmentKey::generate(&mut rng);
        let bct = seal_attachment(&ak, a, i, b"x", &mut rng).unwrap();
        assert!(open_attachment(&ak, a, other, &bct).is_err());
    }

    #[test]
    fn attachment_size_limit() {
        let mut rng = DeterministicRng::from_seed_u64(22);
        let ak = AttachmentKey::generate(&mut rng);
        let envelope = vec![0u8; MAX_ATTACHMENT_SIZE as usize + ENVELOPE_OVERHEAD + 1];
        assert!(matches!(
            seal_attachment(
                &ak,
                Uuid::nil(),
                Uuid::nil(),
                &envelope[ENVELOPE_OVERHEAD..],
                &mut rng
            ),
            Err(Error::AttachmentTooLarge)
        ));
        assert!(matches!(
            open_attachment(&ak, Uuid::nil(), Uuid::nil(), &envelope),
            Err(Error::AttachmentTooLarge)
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn prop_item_roundtrip(title in ".{0,30}", value in ".{0,60}", notes in ".{0,60}",
                               version in 1u64..1000, seed in any::<u64>()) {
            let mut rng = DeterministicRng::from_seed_u64(seed);
            let (a, g, i) = ids();
            let ik = ItemKey::generate(&mut rng);
            let mut item = Item::new("secure_note", title, Sensitivity::Normal,
                                     "2026-12-14T08:00:00Z".parse().unwrap(), Uuid::nil());
            item.notes = notes;
            item.fields.push(Field::new("正文", FieldKind::Multiline, value, &mut rng));
            let ct = seal_item(&ik, a, g, i, version, &item, &mut rng).unwrap();
            prop_assert_eq!(open_item(&ik, a, g, i, version, &ct).unwrap(), item);
        }
    }
}
