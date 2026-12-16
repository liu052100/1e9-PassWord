//! 加密导出文件（`pw export`），**同时也是本地自动备份文件**。
//!
//! 就是把账户信息和全部记录的全部版本、全部附件密文原样打包成一个 JSON。要用主密码 + 额外密钥才能解开；
//! 整体校验成功后，可用各版本自己的分组编号解包条目钥匙和解密条目。
//!
//! ```json
//! {
//!   "format": "1e9pw-export",
//!   "format_version": 1,
//!   "created_at": "2026-12-14T08:00:00Z",
//!   "generator": "pw 0.1.0",
//!   "account": { "account_id": "…", "kdf": {…}, "salt": "b64", "keyset": { "version": 1, "ciphertext": "b64" } },
//!   "records": [
//!     { "record_id": "…", "kind": "item", "group_id": "…", "trashed_at": null, "purged": false,
//!       "versions": [ { "version": 1, "group_id": "…", "ciphertext": "b64", "trashed": false,
//!                       "device_id": "…", "created_at": "…", "blob_ids": [] } ] }
//!   ],
//!   "blobs": [ { "blob_id": "…", "ciphertext": "b64" } ],
//!   "mac": "b64"
//! }
//! ```
//!
//! # 完整性校验 `mac`
//!
//! 每条记录各自有 AEAD 保护，但“少了几条记录”“换成旧备份里的某条”单靠 AEAD 发现不了。所以整个文件再算一个
//! HMAC-SHA256：钥匙 = `HKDF-SHA256(ikm = AMK, salt = account_id 字符串, info = "1e9pw/v1/export-mac")`，
//! 消息是按文件顺序逐行拼出的规范化摘要（见 [`ExportFile::canonical_digest_input`]）。恢复前必须
//! 先解锁拿到 AMK，再 [`ExportFile::verify_mac`]。

use crate::account::AccountInfo;
use crate::crypto::{hkdf_sha256, info, KEY_LEN};
use crate::encoding::{encode_b64, Base64Url};
use crate::error::json_error;
use crate::keys::{self, AccountMasterKey, GroupKey, ItemKey};
use crate::model::Item;
use crate::record::{check_not_rollback, key_record_id, RecordKind, FIRST_VERSION};
use crate::share::{self, GrantContext, Identity};
use crate::{Error, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use hmac::{KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;
use zeroize::Zeroizing;

/// `format` 字段的固定值。
pub const EXPORT_FORMAT: &str = "1e9pw-export";
/// 当前格式版本。
pub const EXPORT_FORMAT_VERSION: u32 = 1;
/// 备份文件建议扩展名。
pub const EXPORT_FILE_EXTENSION: &str = "1e9pw";

/// 导出 / 备份文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportFile {
    /// 固定 `"1e9pw-export"`
    pub format: String,
    /// 格式版本，目前 1
    pub format_version: u32,
    /// 生成时间
    pub created_at: DateTime<Utc>,
    /// 生成程序（如 `pw 0.1.0`），仅供参考
    #[serde(default)]
    pub generator: String,
    /// 账户信息（账户编号、KDF 参数、盐、钥匙包）
    pub account: AccountInfo,
    /// 全部记录（含全部历史版本）
    pub records: Vec<ExportRecord>,
    /// 全部附件密文
    #[serde(default)]
    pub blobs: Vec<ExportBlob>,
    /// 完整性校验码（base64url，HMAC-SHA256）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<Base64Url>,
}

/// 一条记录及其全部版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRecord {
    /// 记录编号
    pub record_id: Uuid,
    /// 种类
    pub kind: RecordKind,
    /// 最新版本所属分组，历史解密使用各自的 [`ExportVersion::group_id`]。
    pub group_id: Uuid,
    /// 放进回收站的时间（不在回收站为 `null`）
    #[serde(default)]
    pub trashed_at: Option<DateTime<Utc>>,
    /// 已彻底删除：`versions` 只有墓碑这一版（版本号不必从 1 起），不引用附件。
    /// 只有条目和条目钥匙会有墓碑，两者成对出现。
    #[serde(default)]
    pub purged: bool,
    /// 全部版本，按版本号升序
    pub versions: Vec<ExportVersion>,
}

/// 一个版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportVersion {
    /// 版本号
    pub version: u64,
    /// 加密或包装这个版本时使用的分组编号。
    pub group_id: Uuid,
    /// 密文信封
    pub ciphertext: Base64Url,
    /// 这个版本是否在回收站
    #[serde(default)]
    pub trashed: bool,
    /// 写入这个版本的设备（本地模式下是本机设备编号；未知为 `null`）
    #[serde(default)]
    pub device_id: Option<Uuid>,
    /// 写入时间
    pub created_at: DateTime<Utc>,
    /// 这个版本引用的附件
    #[serde(default)]
    pub blob_ids: Vec<Uuid>,
}

impl ExportVersion {
    /// 整体 MAC 校验后，按此 item_key 版本的分组解包。item_id 是主人条目的编号。
    pub fn unwrap_item_key(
        &self,
        gk: &GroupKey,
        account_id: Uuid,
        item_id: Uuid,
    ) -> Result<ItemKey> {
        keys::unwrap_item_key(
            gk,
            account_id,
            self.group_id,
            item_id,
            self.ciphertext.as_bytes(),
        )
    }

    /// 整体 MAC 校验后，按此 item 版本的分组和版本号解密。
    pub fn open_item(&self, ik: &ItemKey, account_id: Uuid, item_id: Uuid) -> Result<Item> {
        keys::open_item(
            ik,
            account_id,
            self.group_id,
            item_id,
            self.version,
            self.ciphertext.as_bytes(),
        )
    }
}

/// 一个附件密文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportBlob {
    /// 附件编号
    pub blob_id: Uuid,
    /// 密文信封
    pub ciphertext: Base64Url,
}

fn ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

fn hex_sha256(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

// 包装的 AAD 不含版本。只有历史和墓碑允许尝试旧钥匙。
fn candidates<K>(keys: &[K], current: bool) -> impl Iterator<Item = &K> {
    keys.iter().rev().take(if current { 1 } else { keys.len() })
}

impl ExportFile {
    /// 新建一个空的导出文件（还没有记录，也没有 `mac`）。
    pub fn new(
        account: AccountInfo,
        created_at: DateTime<Utc>,
        generator: impl Into<String>,
    ) -> Self {
        Self {
            format: EXPORT_FORMAT.into(),
            format_version: EXPORT_FORMAT_VERSION,
            created_at,
            generator: generator.into(),
            account,
            records: Vec::new(),
            blobs: Vec::new(),
            mac: None,
        }
    }

    /// 序列化成 JSON 字节。
    pub fn to_json(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| json_error(&e))
    }

    /// 从 JSON 解析，并做 [`validate`](Self::validate) 结构检查（不校验 `mac`，那要先解锁）。
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        // 先看格式和版本，给出清楚的报错
        #[derive(Deserialize)]
        struct Head {
            format: Option<String>,
            format_version: Option<u32>,
        }
        let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
        if head.format.as_deref() != Some(EXPORT_FORMAT) {
            return Err(Error::Export("不是 1e9-PassWord 的导出文件".into()));
        }
        match head.format_version {
            Some(EXPORT_FORMAT_VERSION) => {}
            Some(v) if v > EXPORT_FORMAT_VERSION => {
                return Err(Error::Export(format!(
                    "文件格式版本 {v} 比本程序支持的 {EXPORT_FORMAT_VERSION} 新，请先升级 pw"
                )))
            }
            _ => return Err(Error::Export("文件格式版本不认识".into())),
        }
        let f: Self = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
        f.validate()?;
        Ok(f)
    }

    /// 结构检查：记录编号不重复、每条记录至少一个版本且从 1 连续递增、记录分组与末版一致、
    /// 附件编号不重复、版本引用的附件都在文件里。墓碑记录只有一版、不引用附件，
    /// 条目墓碑和它的条目钥匙墓碑必须成对出现。
    pub fn validate(&self) -> Result<()> {
        if self.format != EXPORT_FORMAT || self.format_version != EXPORT_FORMAT_VERSION {
            return Err(Error::Export("文件格式或版本不正确".into()));
        }
        self.account.kdf.validate()?;
        check_not_rollback(0, self.account.keyset.version)?;
        let mut ids = HashSet::new();
        for r in &self.records {
            if !ids.insert(r.record_id) {
                return Err(Error::Export(format!("记录 {} 重复", r.record_id)));
            }
            let Some(latest) = r.versions.last() else {
                return Err(Error::Export(format!("记录 {} 没有任何版本", r.record_id)));
            };
            if r.group_id != latest.group_id {
                return Err(Error::Export(format!(
                    "记录 {} 的分组与末版不一致",
                    r.record_id
                )));
            }
            if matches!(
                r.kind,
                RecordKind::ShareInvite | RecordKind::ShareLink | RecordKind::GroupShare
            ) && (r.trashed_at.is_some()
                || r.purged
                || r.versions
                    .iter()
                    .any(|v| v.group_id != r.group_id || v.trashed || !v.blob_ids.is_empty())
                || (r.kind == RecordKind::ShareInvite && r.versions.len() != 1)
                || (r.kind == RecordKind::ShareLink
                    && (r.record_id != r.group_id || r.versions.len() > 2)))
            {
                return Err(Error::Export("共享记录位置或版本不正确".into()));
            }
            if r.purged {
                if !matches!(r.kind, RecordKind::Item | RecordKind::ItemKey)
                    || r.versions.len() != 1
                    || latest.version < FIRST_VERSION
                    || !latest.blob_ids.is_empty()
                {
                    return Err(Error::Export(format!(
                        "记录 {} 的墓碑格式不对",
                        r.record_id
                    )));
                }
            } else if r
                .versions
                .iter()
                .enumerate()
                .any(|(i, v)| v.version != FIRST_VERSION + i as u64)
            {
                return Err(Error::Export(format!(
                    "记录 {} 的版本号必须从 1 起连续递增",
                    r.record_id
                )));
            }
        }
        let tombs = |kind| {
            self.records
                .iter()
                .filter(move |r| r.purged && r.kind == kind)
                .map(|r| r.record_id)
        };
        let item_tombs: HashSet<Uuid> = tombs(RecordKind::Item).map(key_record_id).collect();
        let key_tombs: HashSet<Uuid> = tombs(RecordKind::ItemKey).collect();
        if item_tombs != key_tombs {
            return Err(Error::Export("条目墓碑和条目钥匙墓碑没有成对出现".into()));
        }
        let mut blobs = HashSet::new();
        for b in &self.blobs {
            if !blobs.insert(b.blob_id) {
                return Err(Error::Export(format!("附件 {} 重复", b.blob_id)));
            }
        }
        for r in &self.records {
            for v in &r.versions {
                if let Some(missing) = v.blob_ids.iter().find(|id| !blobs.contains(*id)) {
                    return Err(Error::Export(format!("附件 {missing} 缺失")));
                }
            }
        }
        Ok(())
    }

    /// 计算 `mac` 时喂给 HMAC 的规范化文本（每行一项，`\n` 结尾）：
    ///
    /// ```text
    /// 1e9pw/v1/export|{format_version}|{account_id}|{created_at}
    /// kdf|{alg}|{m_kib}|{t}|{p}|{salt_b64}
    /// keyset|{version}|{sha256(ciphertext) hex}
    /// record|{record_id}|{kind}|{group_id}|{trashed_at 或 -}|{purged 0/1}
    /// version|{version}|{group_id}|{trashed 0/1}|{device_id 或 -}|{created_at}|{blob_ids 逗号分隔}|{sha256 hex}
    /// …
    /// blob|{blob_id}|{sha256 hex}
    /// ```
    ///
    /// 时间用 RFC 3339（UTC，`Z` 结尾，按需带小数秒）。
    pub fn canonical_digest_input(&self) -> Vec<u8> {
        let mut s = String::new();
        let a = &self.account;
        s.push_str(&format!(
            "1e9pw/v1/export|{}|{}|{}\n",
            self.format_version,
            a.account_id,
            ts(&self.created_at)
        ));
        s.push_str(&format!(
            "kdf|argon2id|{}|{}|{}|{}\n",
            a.kdf.m_kib,
            a.kdf.t,
            a.kdf.p,
            encode_b64(&a.salt.0)
        ));
        s.push_str(&format!(
            "keyset|{}|{}\n",
            a.keyset.version,
            hex_sha256(&a.keyset.ciphertext)
        ));
        for r in &self.records {
            s.push_str(&format!(
                "record|{}|{}|{}|{}|{}\n",
                r.record_id,
                r.kind,
                r.group_id,
                r.trashed_at.as_ref().map(ts).unwrap_or_else(|| "-".into()),
                u8::from(r.purged)
            ));
            for v in &r.versions {
                let blobs: Vec<String> = v.blob_ids.iter().map(Uuid::to_string).collect();
                s.push_str(&format!(
                    "version|{}|{}|{}|{}|{}|{}|{}\n",
                    v.version,
                    v.group_id,
                    u8::from(v.trashed),
                    v.device_id
                        .map(|d| d.to_string())
                        .unwrap_or_else(|| "-".into()),
                    ts(&v.created_at),
                    blobs.join(","),
                    hex_sha256(v.ciphertext.as_bytes())
                ));
            }
        }
        for b in &self.blobs {
            s.push_str(&format!(
                "blob|{}|{}\n",
                b.blob_id,
                hex_sha256(b.ciphertext.as_bytes())
            ));
        }
        s.into_bytes()
    }

    fn mac_key(&self, amk: &AccountMasterKey) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        hkdf_sha256(
            amk.as_bytes(),
            self.account.account_id.to_string().as_bytes(),
            info::EXPORT_MAC,
            &mut k[..],
        )?;
        Ok(k)
    }

    fn compute_mac(&self, amk: &AccountMasterKey) -> Result<hmac::Hmac<Sha256>> {
        self.validate()?;
        let key = self.mac_key(amk)?;
        let mut mac = <hmac::Hmac<Sha256> as KeyInit>::new_from_slice(&key[..])
            .expect("HMAC 接受任意长度钥匙");
        mac.update(&self.canonical_digest_input());
        Ok(mac)
    }

    /// 算好 `mac` 填进去（写文件前调用）。
    pub fn seal_mac(&mut self, amk: &AccountMasterKey) -> Result<()> {
        let tag = self.compute_mac(amk)?.finalize().into_bytes();
        self.mac = Some(Base64Url::new(tag.to_vec()));
        Ok(())
    }

    /// 校验 `mac`（常数时间比较）。缺失或不符都报错。
    pub fn verify_mac(&self, amk: &AccountMasterKey) -> Result<()> {
        let tag = self
            .mac
            .as_ref()
            .ok_or_else(|| Error::Export("缺少完整性校验码".into()))?;
        self.compute_mac(amk)?
            .verify_slice(tag.as_bytes())
            .map_err(|_| Error::Export("完整性校验失败：文件被改动或不完整".into()))
    }

    /// 恢复前用本文件解锁出的身份先验整体 MAC，再逐版认证共享记录、组和条目。
    /// 没有 seq 的历史按各版组号查找能同时认证包装和内容的钥匙。
    pub fn verify_restore(&self, id: &Identity) -> Result<()> {
        self.verify_mac(&id.amk)?;
        let a = self.account.account_id;
        let mut groups = HashMap::new();
        let mut wrappers = HashMap::new();
        for r in &self.records {
            match r.kind {
                RecordKind::GroupKey => {
                    if r.record_id != key_record_id(r.group_id) {
                        return Err(Error::Decrypt);
                    }
                    let mut generations = Vec::new();
                    for v in &r.versions {
                        if v.group_id != r.group_id {
                            return Err(Error::Decrypt);
                        }
                        generations.push(keys::unwrap_group_key(
                            &id.amk,
                            a,
                            r.group_id,
                            v.ciphertext.as_bytes(),
                        )?);
                    }
                    let current_k = r.versions.last().ok_or(Error::Decrypt)?.version;
                    groups.insert(r.group_id, (current_k, generations));
                }
                RecordKind::ItemKey => {
                    wrappers.insert(r.record_id, r);
                }
                _ => {}
            }
        }
        for r in &self.records {
            let g = r.group_id;
            let record = r.record_id;
            match r.kind {
                RecordKind::ShareInvite => {
                    if id.owner_sign.is_none()
                        || share::open_invite(
                            &id.amk,
                            a,
                            record,
                            r.versions[0].ciphertext.as_bytes(),
                        )?
                        .group_id
                            != g
                    {
                        return Err(Error::Decrypt);
                    }
                }
                RecordKind::ShareLink => {
                    for v in &r.versions {
                        share::open_link(&id.amk, a, record, v.version, v.ciphertext.as_bytes())?;
                    }
                }
                RecordKind::GroupShare => {
                    let pk = id.owner_sign.as_ref().ok_or(Error::Decrypt)?.public();
                    let &(current_k, _) = groups.get(&g).ok_or(Error::Decrypt)?;
                    let latest = r.versions.last().ok_or(Error::Decrypt)?.version;
                    let mut prev = None;
                    for v in &r.versions {
                        let ctx = GrantContext {
                            account_id: a,
                            group_id: g,
                            member_id: record,
                            version: v.version,
                        };
                        let grant = share::verify_group_share(&pk, &ctx, v.ciphertext.as_bytes())?;
                        share::check_grant_change(prev.as_ref(), &grant)?;
                        if grant.gk_version > current_k
                            || (v.version == latest
                                && grant.role != share::GrantRole::Revoked
                                && grant.gk_version != current_k)
                        {
                            return Err(Error::Version("授权与分组钥匙代号不符".into()));
                        }
                        prev = Some(grant);
                    }
                }
                RecordKind::Group => {
                    if record != g {
                        return Err(Error::Decrypt);
                    }
                    let (_, generations) = groups.get(&g).ok_or(Error::Decrypt)?;
                    for (i, v) in r.versions.iter().rev().enumerate() {
                        if v.group_id != g
                            || !candidates(generations, i == 0).any(|key| {
                                keys::open_group(key, a, g, v.version, v.ciphertext.as_bytes())
                                    .is_ok()
                            })
                        {
                            return Err(Error::Decrypt);
                        }
                    }
                }
                RecordKind::Item => {
                    let wraps = wrappers
                        .remove(&key_record_id(record))
                        .ok_or(Error::Decrypt)?;
                    if wraps.group_id != g {
                        return Err(Error::Decrypt);
                    }
                    let mut items = HashMap::<Uuid, Vec<ItemKey>>::new();
                    for (i, v) in wraps.versions.iter().enumerate() {
                        let (_, generations) = groups.get(&v.group_id).ok_or(Error::Decrypt)?;
                        let current = !r.purged && i + 1 == wraps.versions.len();
                        let ik = candidates(generations, current)
                            .find_map(|key| v.unwrap_item_key(key, a, record).ok())
                            .ok_or(Error::Decrypt)?;
                        items.entry(v.group_id).or_default().push(ik);
                    }
                    for (i, v) in r.versions.iter().rev().enumerate() {
                        let keys = items.get(&v.group_id).ok_or(Error::Decrypt)?;
                        let it = candidates(keys, i == 0)
                            .find_map(|key| v.open_item(key, a, record).ok())
                            .ok_or(Error::Decrypt)?;
                        if r.purged && !it.permits_purge(self.created_at) {
                            return Err(Error::Decrypt);
                        }
                    }
                }
                RecordKind::GroupKey | RecordKind::ItemKey => {}
            }
        }
        if !wrappers.is_empty() {
            return Err(Error::Export("缺少配套条目".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::create_account;
    use crate::crypto::KdfParams;
    use crate::rng::DeterministicRng;

    fn sample() -> (ExportFile, AccountMasterKey) {
        let mut rng = DeterministicRng::from_seed_u64(70);
        let acct = create_account("pw", KdfParams::INSECURE_FAST_FOR_TESTS, &mut rng).unwrap();
        let t: DateTime<Utc> = "2026-12-14T08:00:00.123Z".parse().unwrap();
        let mut f = ExportFile::new(acct.info.clone(), t, "pw test");
        let blob = Uuid::from_u128(9);
        f.records.push(ExportRecord {
            record_id: Uuid::from_u128(1),
            kind: RecordKind::Item,
            group_id: Uuid::from_u128(2),
            trashed_at: None,
            purged: false,
            versions: vec![
                ExportVersion {
                    version: 1,
                    group_id: Uuid::from_u128(2),
                    ciphertext: Base64Url::new(vec![1, 2, 3]),
                    trashed: false,
                    device_id: Some(Uuid::from_u128(5)),
                    created_at: t,
                    blob_ids: vec![],
                },
                ExportVersion {
                    version: 2,
                    group_id: Uuid::from_u128(2),
                    ciphertext: Base64Url::new(vec![4, 5, 6]),
                    trashed: false,
                    device_id: None,
                    created_at: t,
                    blob_ids: vec![blob],
                },
            ],
        });
        f.blobs.push(ExportBlob {
            blob_id: blob,
            ciphertext: Base64Url::new(vec![7; 10]),
        });
        (f, acct.amk)
    }

    #[test]
    fn roundtrip_with_mac() {
        let (mut f, amk) = sample();
        assert!(f.verify_mac(&amk).is_err(), "没有 mac 时校验失败");
        f.seal_mac(&amk).unwrap();
        let bytes = f.to_json().unwrap();
        let back = ExportFile::from_json(&bytes).unwrap();
        assert_eq!(back, f);
        back.verify_mac(&amk).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["format"], "1e9pw-export");
        assert_eq!(v["format_version"], 1);
        assert_eq!(v["records"][0]["kind"], "item");
        assert_eq!(v["records"][0]["versions"][0]["ciphertext"], "AQID");
    }

    #[test]
    fn version_group_is_required_and_authenticated() {
        let (mut f, amk) = sample();
        f.seal_mac(&amk).unwrap();
        let mut json = serde_json::to_value(&f).unwrap();
        json["records"][0]["versions"][0]["group_id"] = Uuid::from_u128(77).to_string().into();
        let changed = ExportFile::from_json(&serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(changed.verify_mac(&amk).is_err());

        json["records"][0]["versions"][0]
            .as_object_mut()
            .unwrap()
            .remove("group_id");
        assert!(ExportFile::from_json(&serde_json::to_vec(&json).unwrap()).is_err());
        f.records[0].group_id = Uuid::from_u128(77);
        assert!(f.validate().is_err());
    }

    #[test]
    fn restore_history_across_group_move() {
        use crate::keys::{seal_item, unwrap_group_key, wrap_group_key, wrap_item_key};
        use crate::model::{new_id, Sensitivity};
        use crate::record::key_record_id;

        let mut rng = DeterministicRng::from_seed_u64(71);
        let acct = create_account("pw", KdfParams::INSECURE_FAST_FOR_TESTS, &mut rng).unwrap();
        let account = acct.info.account_id;
        let (a, b, id) = (new_id(&mut rng), new_id(&mut rng), new_id(&mut rng));
        let t = "2026-12-14T08:00:00Z".parse().unwrap();
        let mut file = ExportFile::new(acct.info, t, "pw test");
        let version = |version, group_id, ciphertext: Vec<u8>| ExportVersion {
            version,
            group_id,
            ciphertext: ciphertext.into(),
            trashed: false,
            device_id: None,
            created_at: t,
            blob_ids: vec![],
        };
        let ik = ItemKey::generate(&mut rng);
        let mut keys = Vec::new();
        let mut items = Vec::new();
        for (group, versions) in [(a, 1..=2), (b, 3..=3)] {
            let gk = GroupKey::generate(&mut rng);
            file.records.push(ExportRecord {
                record_id: key_record_id(group),
                kind: RecordKind::GroupKey,
                group_id: group,
                trashed_at: None,
                purged: false,
                versions: vec![version(
                    1,
                    group,
                    wrap_group_key(&acct.amk, account, group, &gk, &mut rng),
                )],
            });
            // 换组只重包同一把 IK。钥匙记录的第 2 版对应条目第 3 版。
            keys.push(version(
                keys.len() as u64 + 1,
                group,
                wrap_item_key(&gk, account, group, id, &ik, &mut rng),
            ));
            for n in versions {
                let item = Item::new(
                    "login",
                    format!("v{n}"),
                    Sensitivity::Normal,
                    t,
                    Uuid::nil(),
                );
                items.push(version(
                    n,
                    group,
                    seal_item(&ik, account, group, id, n, &item, &mut rng).unwrap(),
                ));
            }
        }
        for (record_id, kind, versions) in [
            (key_record_id(id), RecordKind::ItemKey, keys),
            (id, RecordKind::Item, items),
        ] {
            file.records.push(ExportRecord {
                record_id,
                kind,
                group_id: b,
                trashed_at: None,
                purged: false,
                versions,
            });
        }
        file.seal_mac(&acct.amk).unwrap();
        let restored = ExportFile::from_json(&file.to_json().unwrap()).unwrap();
        let amk = restored.account.unlock("pw", &acct.secret_key).unwrap();
        restored.verify_mac(&amk).unwrap();
        let record = |rid| {
            restored
                .records
                .iter()
                .find(|r| r.record_id == rid)
                .unwrap()
        };
        let history = &record(id).versions;
        let key_history = &record(key_record_id(id)).versions;
        assert_eq!(
            key_history.iter().map(|v| v.group_id).collect::<Vec<_>>(),
            [a, b]
        );
        assert_eq!(
            history.iter().map(|v| v.group_id).collect::<Vec<_>>(),
            [a, a, b]
        );
        for v in history {
            let wrapped_gk = &record(key_record_id(v.group_id)).versions[0];
            let gk = unwrap_group_key(
                &amk,
                account,
                wrapped_gk.group_id,
                wrapped_gk.ciphertext.as_bytes(),
            )
            .unwrap();
            let wrapped_ik = key_history
                .iter()
                .find(|k| k.group_id == v.group_id)
                .unwrap();
            let recovered = wrapped_ik.unwrap_item_key(&gk, account, id).unwrap();
            let item = v.open_item(&recovered, account, id).unwrap();
            assert_eq!(item.title, format!("v{}", v.version));
        }
    }

    #[test]
    fn tampering_is_detected() {
        let (mut f, amk) = sample();
        f.seal_mac(&amk).unwrap();

        let mut dropped = f.clone();
        dropped.records[0].versions.pop();
        dropped.records[0].versions[0].blob_ids.clear();
        assert!(dropped.verify_mac(&amk).is_err());

        let mut changed = f.clone();
        changed.blobs[0].ciphertext.0[0] ^= 1;
        assert!(changed.verify_mac(&amk).is_err());

        let mut trashed = f.clone();
        trashed.records[0].versions[1].trashed = true;
        assert!(trashed.verify_mac(&amk).is_err());

        let other = AccountMasterKey::from_bytes([1; 32]);
        assert!(f.verify_mac(&other).is_err());
    }

    #[test]
    fn reject_incomplete_history_before_signing_or_restoring() {
        let (f, amk) = sample();
        for index in [0, 1] {
            let mut bad = f.clone();
            if index == 0 {
                bad.records[0].versions.remove(0);
            } else {
                bad.records[0].versions[1].version = 3;
            }
            assert!(bad.seal_mac(&amk).is_err());
            assert!(ExportFile::from_json(&bad.to_json().unwrap()).is_err());
        }
    }

    #[test]
    fn reject_invalid_headers_even_without_from_json() {
        let (mut f, amk) = sample();
        f.seal_mac(&amk).unwrap();
        f.format = "other".into();
        assert!(f.verify_mac(&amk).is_err());
        f.format = EXPORT_FORMAT.into();
        f.account.keyset.version = 0;
        assert!(f.validate().is_err());
        f.account.keyset.version = 1;
        f.account.kdf.p = 0;
        assert!(f.validate().is_err());
    }

    /// 墓碑：只有一版、版本号可以不从 1 起、不引用附件，条目和条目钥匙成对出现；`purged` 计入 MAC。
    #[test]
    fn tombstones_are_checked_and_authenticated() {
        let (mut f, amk) = sample();
        let t = f.created_at;
        let item = Uuid::from_u128(30);
        let tomb = |id, kind, version| ExportRecord {
            record_id: id,
            kind,
            group_id: Uuid::from_u128(2),
            trashed_at: None,
            purged: true,
            versions: vec![ExportVersion {
                version,
                group_id: Uuid::from_u128(2),
                ciphertext: Base64Url::new(vec![8, 9]),
                trashed: true,
                device_id: None,
                created_at: t,
                blob_ids: vec![],
            }],
        };
        f.records.push(tomb(item, RecordKind::Item, 7));
        f.records
            .push(tomb(key_record_id(item), RecordKind::ItemKey, 3));
        f.seal_mac(&amk).unwrap();
        let back = ExportFile::from_json(&f.to_json().unwrap()).unwrap();
        back.verify_mac(&amk).unwrap();
        assert!(back.records[1].purged);

        // 把墓碑改成普通记录（或反过来）都过不了 MAC 或结构检查。
        let mut flipped = back.clone();
        flipped.records[0].purged = true;
        flipped.records[0].versions.truncate(1);
        flipped.records[0].versions[0].blob_ids.clear();
        assert!(flipped.verify_mac(&amk).is_err());
        let mut unpurged = back.clone();
        unpurged.records[1].purged = false;
        assert!(unpurged.validate().is_err());

        let mut bad = back.clone();
        let extra = bad.records[1].versions[0].clone();
        bad.records[1].versions.push(extra);
        bad.records[1].versions[1].version = 8;
        assert!(bad.validate().is_err(), "墓碑只能有一版");
        let mut bad = back.clone();
        bad.records[1].versions[0].blob_ids = vec![Uuid::from_u128(9)];
        assert!(bad.validate().is_err(), "墓碑不引用附件");
        let mut bad = back.clone();
        bad.records.pop();
        assert!(bad.validate().is_err(), "条目墓碑缺条目钥匙墓碑");
        let mut bad = back.clone();
        bad.records[1].kind = RecordKind::Group;
        let owner = bad.records[1].record_id;
        bad.records[2].record_id = key_record_id(owner);
        assert!(bad.validate().is_err(), "分组没有墓碑");
    }

    #[test]
    fn structural_checks() {
        let (f, _) = sample();
        let mut bad = f.clone();
        bad.records.push(bad.records[0].clone());
        assert!(bad.validate().is_err());
        let mut bad = f.clone();
        bad.records[0].versions.swap(0, 1);
        assert!(bad.validate().is_err());
        let mut bad = f.clone();
        bad.blobs.clear();
        assert!(bad.validate().is_err());
        let mut bad = f.clone();
        bad.records[0].versions.clear();
        assert!(bad.validate().is_err());

        let mut v: serde_json::Value = serde_json::from_slice(&f.to_json().unwrap()).unwrap();
        v["format_version"] = 2.into();
        let e = ExportFile::from_json(&serde_json::to_vec(&v).unwrap()).unwrap_err();
        assert!(e.to_string().contains("升级"));
        v["format"] = "other".into();
        assert!(ExportFile::from_json(&serde_json::to_vec(&v).unwrap()).is_err());
    }
}
