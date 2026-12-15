//! 解锁后的状态：内存里的钥匙（锁页）和解密后的分组、条目，以及“写新版本”的各种操作。
//!
//! 每次修改都写成新版本密文存进本地库（版本号 = 本地最新 + 1），同步模式下标成待推送。
//! 记录编号与 AAD 规则见 `docs/接口说明.md` 第 3 节。

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::Arc;
use zeroize::Zeroize;

use pw_core::account::AccountInfo;
use pw_core::chrono::{DateTime, Utc};
use pw_core::keys::{
    open_group, open_item, seal_group, seal_item, unwrap_group_key, unwrap_item_key,
    wrap_group_key, wrap_item_key, AccountMasterKey, GroupKey, ItemKey,
};
use pw_core::model::{new_id, Group, Item};
use pw_core::rand_core::{TryCryptoRng, TryRng};
use pw_core::record::{key_record_id, next_version, RecordKind};
use pw_core::rng::{os_rng, OsRng};
use pw_core::secret_key::SecretKey;
use pw_core::uuid::Uuid;
use pw_proto::local::ItemSaved;

use crate::error::{AgentError, AgentResult};
use crate::memlock::Locked;
use crate::store::{Store, VersionRow};

/// agent 的随机数源：生产只用系统随机源。
pub(crate) enum AgentRng {
    Os(OsRng),
    #[cfg(any(test, feature = "testing"))]
    Seeded(pw_core::rng::DeterministicRng),
}

impl AgentRng {
    pub(crate) fn from_source(src: crate::config::RngSource) -> Self {
        match src {
            crate::config::RngSource::Os => AgentRng::Os(os_rng()),
            #[cfg(any(test, feature = "testing"))]
            crate::config::RngSource::Seeded(s) => {
                AgentRng::Seeded(pw_core::rng::DeterministicRng::from_seed_u64(s))
            }
        }
    }
}

impl TryRng for AgentRng {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        match self {
            AgentRng::Os(r) => r.try_next_u32(),
            #[cfg(any(test, feature = "testing"))]
            AgentRng::Seeded(r) => r.try_next_u32(),
        }
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        match self {
            AgentRng::Os(r) => r.try_next_u64(),
            #[cfg(any(test, feature = "testing"))]
            AgentRng::Seeded(r) => r.try_next_u64(),
        }
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        match self {
            AgentRng::Os(r) => r.try_fill_bytes(dst),
            #[cfg(any(test, feature = "testing"))]
            AgentRng::Seeded(r) => r.try_fill_bytes(dst),
        }
    }
}

impl TryCryptoRng for AgentRng {}

/// 复制一把分组钥匙（钥匙类型故意不实现 Clone）。
pub(crate) fn copy_gk(k: &GroupKey) -> GroupKey {
    GroupKey::from_bytes(*k.as_bytes())
}

/// 复制一把条目钥匙。
pub(crate) fn copy_ik(k: &ItemKey) -> ItemKey {
    ItemKey::from_bytes(*k.as_bytes())
}

/// 一个分组。
pub(crate) struct GroupState {
    pub gk: Locked<GroupKey>,
    pub group: Group,
    pub version: u64,
}

/// 一个条目（最新版本）。
pub(crate) struct ItemState {
    pub ik: Locked<ItemKey>,
    pub item: Item,
    pub version: u64,
    pub group_id: Uuid,
}

impl ItemState {
    // 附件钥匙在 Vec 的堆缓冲区里。缓存期间只整条替换，不原地扩容。
    fn pin(self) -> Self {
        for a in &self.item.attachments {
            let key = a.key.as_bytes();
            crate::memlock::lock_region(key.as_ptr() as usize, key.len());
        }
        self
    }
}

impl Drop for ItemState {
    fn drop(&mut self) {
        self.item.notes.zeroize();
        for a in &mut self.item.attachments {
            let key = a.key.as_bytes();
            let (ptr, len) = (key.as_ptr() as usize, key.len());
            a.key.zeroize();
            crate::memlock::unlock_region(ptr, len);
        }
    }
}

/// 解锁后的状态。丢弃时钥匙和明文都会被擦除。
pub(crate) struct Unlocked {
    pub account: AccountInfo,
    pub amk: Locked<AccountMasterKey>,
    pub secret_key: Arc<Locked<SecretKey>>,
    pub revision: Arc<()>,
    pub device_id: Uuid,
    pub groups: BTreeMap<Uuid, GroupState>,
    pub items: HashMap<Uuid, ItemState>,
    /// 解不开的记录（被篡改或缺钥匙），只记编号
    pub broken: Vec<Uuid>,
}

impl Unlocked {
    pub fn check_revision(&self, revision: &Arc<()>) -> AgentResult<()> {
        if !Arc::ptr_eq(&self.revision, revision) {
            return Err(AgentError::new(
                pw_proto::local::LocalErrorCode::Conflict,
                "密码库已变化，请重试",
            ));
        }
        Ok(())
    }
    pub fn account_id(&self) -> Uuid {
        self.account.account_id
    }

    /// 从本地库解密出全部分组和条目的最新版本。解不开的记录跳过并记下。
    pub fn load(
        account: AccountInfo,
        amk: AccountMasterKey,
        secret_key: SecretKey,
        device_id: Uuid,
        store: &Store,
    ) -> AgentResult<Self> {
        let mut u = Unlocked {
            account,
            amk: Locked::new(amk),
            secret_key: Arc::new(Locked::new(secret_key)),
            revision: Arc::new(()),
            device_id,
            groups: BTreeMap::new(),
            items: HashMap::new(),
            broken: Vec::new(),
        };
        u.reload(store)?;
        Ok(u)
    }

    /// 重新从本地库解密（同步拉下新版本、恢复备份之后调用）。
    pub fn reload(&mut self, store: &Store) -> AgentResult<()> {
        let acct = self.account_id();
        self.revision = Arc::new(());
        self.groups.clear();
        self.items.clear();
        self.broken.clear();
        // 分组钥匙
        let mut gks: HashMap<Uuid, GroupKey> = HashMap::new();
        for rec in store.records_of_kind(RecordKind::GroupKey)? {
            let Some(row) = store.latest(rec.record_id)? else {
                continue;
            };
            match unwrap_group_key(&self.amk, acct, row.group_id, &row.ciphertext) {
                Ok(gk) if key_record_id(row.group_id) == rec.record_id => {
                    gks.insert(row.group_id, gk);
                }
                _ => self.mark_broken(rec.record_id),
            }
        }
        // 分组内容
        for rec in store.records_of_kind(RecordKind::Group)? {
            let Some(row) = store.latest(rec.record_id)? else {
                continue;
            };
            let Some(gk) = gks.get(&rec.record_id) else {
                self.mark_broken(rec.record_id);
                continue;
            };
            match open_group(gk, acct, rec.record_id, row.version, &row.ciphertext) {
                Ok(group) => {
                    self.groups.insert(
                        rec.record_id,
                        GroupState {
                            gk: Locked::new(copy_gk(gk)),
                            group,
                            version: row.version,
                        },
                    );
                }
                Err(_) => self.mark_broken(rec.record_id),
            }
        }
        // 条目钥匙
        let mut iks: HashMap<Uuid, ItemKey> = HashMap::new();
        // 已彻底删除的条目只剩墓碑，不解密、不显示。
        let item_recs: Vec<_> = store
            .records_of_kind(RecordKind::Item)?
            .into_iter()
            .filter(|r| !r.purged)
            .collect();
        for rec in &item_recs {
            let key_rec = key_record_id(rec.record_id);
            let Some(row) = store.latest(key_rec)? else {
                self.mark_broken(rec.record_id);
                continue;
            };
            let Some(gk) = gks.get(&row.group_id) else {
                self.mark_broken(rec.record_id);
                continue;
            };
            match unwrap_item_key(gk, acct, row.group_id, rec.record_id, &row.ciphertext) {
                Ok(ik) => {
                    iks.insert(rec.record_id, ik);
                }
                Err(_) => self.mark_broken(key_rec),
            }
        }
        // 条目内容
        for rec in item_recs {
            let Some(row) = store.latest(rec.record_id)? else {
                continue;
            };
            let Some(ik) = iks.get(&rec.record_id) else {
                continue;
            };
            match open_item(
                ik,
                acct,
                row.group_id,
                rec.record_id,
                row.version,
                &row.ciphertext,
            ) {
                Ok(item) => {
                    self.items.insert(
                        rec.record_id,
                        ItemState {
                            ik: Locked::new(copy_ik(ik)),
                            item,
                            version: row.version,
                            group_id: row.group_id,
                        }
                        .pin(),
                    );
                }
                Err(_) => self.mark_broken(rec.record_id),
            }
        }
        if !self.broken.is_empty() {
            tracing::warn!("有 {} 条记录解不开，已跳过", self.broken.len());
        }
        Ok(())
    }

    fn mark_broken(&mut self, id: Uuid) {
        if !self.broken.contains(&id) {
            self.broken.push(id);
        }
    }

    pub fn group(&self, id: Uuid) -> AgentResult<&GroupState> {
        self.groups
            .get(&id)
            .ok_or_else(|| AgentError::not_found(format!("找不到分组 {id}")))
    }

    pub fn item(&self, id: Uuid) -> AgentResult<&ItemState> {
        self.items
            .get(&id)
            .ok_or_else(|| AgentError::not_found(format!("找不到条目 {id}")))
    }

    fn latest_of(store: &Store, id: Uuid) -> AgentResult<u64> {
        Ok(store.record(id)?.map(|r| r.latest).unwrap_or(0))
    }

    /// 新建分组（写 group_key v1 + group v1）。
    pub fn create_group(
        &mut self,
        store: &Store,
        pending: bool,
        mut group: Group,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<(Uuid, u64)> {
        let acct = self.account_id();
        let id = new_id(rng);
        let gk = GroupKey::generate(rng);
        group.updated_at = Some(now);
        group.updated_by_device = Some(self.device_id);
        let key_row = VersionRow {
            record_id: key_record_id(id),
            version: 1,
            kind: RecordKind::GroupKey,
            group_id: id,
            ciphertext: wrap_group_key(&self.amk, acct, id, &gk, rng),
            trashed: false,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        };
        let row = VersionRow {
            record_id: id,
            version: 1,
            kind: RecordKind::Group,
            group_id: id,
            ciphertext: seal_group(&gk, acct, id, 1, &group, rng)?,
            trashed: false,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        };
        store.add_rows(&[key_row, row], pending)?;
        self.groups.insert(
            id,
            GroupState {
                gk: Locked::new(gk),
                group,
                version: 1,
            },
        );
        Ok((id, 1))
    }

    /// 写分组新版本。
    pub fn write_group(
        &mut self,
        store: &Store,
        pending: bool,
        id: Uuid,
        mut group: Group,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<u64> {
        let acct = self.account_id();
        let device = self.device_id;
        let v = next_version(Self::latest_of(store, id)?)?;
        let gs = self
            .groups
            .get_mut(&id)
            .ok_or_else(|| AgentError::not_found(format!("找不到分组 {id}")))?;
        group.updated_at = Some(now);
        group.updated_by_device = Some(device);
        let row = VersionRow {
            record_id: id,
            version: v,
            kind: RecordKind::Group,
            group_id: id,
            ciphertext: seal_group(&gs.gk, acct, id, v, &group, rng)?,
            trashed: false,
            device_id: Some(device),
            created_at: now,
            blob_ids: vec![],
        };
        store.add_rows(&[row], pending)?;
        gs.group = group;
        gs.version = v;
        Ok(v)
    }

    /// 新建条目（写 item_key v1 + item v1）。`item` 的时间、设备由调用方填好。
    pub fn create_item(
        &mut self,
        store: &Store,
        pending: bool,
        group_id: Uuid,
        item: Item,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<ItemSaved> {
        let acct = self.account_id();
        let id = new_id(rng);
        let ik = ItemKey::generate(rng);
        let gk = &self.group(group_id)?.gk;
        let key_row = VersionRow {
            record_id: key_record_id(id),
            version: 1,
            kind: RecordKind::ItemKey,
            group_id,
            ciphertext: wrap_item_key(gk, acct, group_id, id, &ik, rng),
            trashed: false,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        };
        let row = VersionRow {
            record_id: id,
            version: 1,
            kind: RecordKind::Item,
            group_id,
            ciphertext: seal_item(&ik, acct, group_id, id, 1, &item, rng)?,
            trashed: item.trashed,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: item.blob_ids(),
        };
        store.add_rows(&[key_row, row], pending)?;
        self.items.insert(
            id,
            ItemState {
                ik: Locked::new(ik),
                item,
                version: 1,
                group_id,
            }
            .pin(),
        );
        Ok(ItemSaved {
            item_id: id,
            group_id,
            version: 1,
        })
    }

    /// 写条目新版本（可换分组、可进出回收站）。换分组时用新 GK 重新包装 IK；
    /// 回收站状态变化时，钥匙记录也写一个同状态的新版本（文档第 6 条）。
    #[allow(clippy::too_many_arguments)]
    pub fn write_item(
        &mut self,
        store: &Store,
        pending: bool,
        id: Uuid,
        item: Item,
        group_id: Uuid,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<ItemSaved> {
        let acct = self.account_id();
        let device = self.device_id;
        let (cur_group, cur_trashed) = {
            let s = self.item(id)?;
            (s.group_id, s.item.trashed)
        };
        let mut rows = Vec::new();
        if group_id != cur_group || item.trashed != cur_trashed {
            let key_rec = key_record_id(id);
            let key_v = next_version(Self::latest_of(store, key_rec)?)?;
            let ciphertext = if group_id != cur_group {
                let gk = &self.group(group_id)?.gk;
                wrap_item_key(gk, acct, group_id, id, &self.item(id)?.ik, rng)
            } else {
                store
                    .latest(key_rec)?
                    .ok_or_else(|| AgentError::internal("条目钥匙记录缺失"))?
                    .ciphertext
            };
            rows.push(VersionRow {
                record_id: key_rec,
                version: key_v,
                kind: RecordKind::ItemKey,
                group_id,
                ciphertext,
                trashed: item.trashed,
                device_id: Some(device),
                created_at: now,
                blob_ids: vec![],
            });
        }
        let v = next_version(Self::latest_of(store, id)?)?;
        let st = self.items.get_mut(&id).expect("上面查过");
        rows.push(VersionRow {
            record_id: id,
            version: v,
            kind: RecordKind::Item,
            group_id,
            ciphertext: seal_item(&st.ik, acct, group_id, id, v, &item, rng)?,
            trashed: item.trashed,
            device_id: Some(device),
            created_at: now,
            blob_ids: item.blob_ids(),
        });
        store.add_rows(&rows, pending)?;
        *st = ItemState {
            ik: Locked::new(copy_ik(&st.ik)),
            item,
            version: v,
            group_id,
        }
        .pin();
        Ok(ItemSaved {
            item_id: id,
            group_id,
            version: v,
        })
    }

    /// 解密条目的某个历史版本。
    pub fn item_at(&self, store: &Store, id: Uuid, version: u64) -> AgentResult<Item> {
        let st = self.item(id)?;
        let row = store
            .version(id, version)?
            .ok_or_else(|| AgentError::not_found(format!("条目 {id} 没有第 {version} 版")))?;
        Ok(open_item(
            &st.ik,
            self.account_id(),
            row.group_id,
            id,
            version,
            &row.ciphertext,
        )?)
    }

    /// 解密条目的全部版本（旧的在前）。
    pub fn item_history(&self, store: &Store, id: Uuid) -> AgentResult<Vec<(u64, Item)>> {
        let st = self.item(id)?;
        let mut out = Vec::new();
        for row in store.versions(id)? {
            let item = open_item(
                &st.ik,
                self.account_id(),
                row.group_id,
                id,
                row.version,
                &row.ciphertext,
            )?;
            out.push((row.version, item));
        }
        Ok(out)
    }

    /// 解密任意一个条目版本行（同步处理冲突用）。
    pub fn open_item_row(&self, row: &VersionRow) -> AgentResult<Item> {
        let st = self.item(row.record_id)?;
        Ok(open_item(
            &st.ik,
            self.account_id(),
            row.group_id,
            row.record_id,
            row.version,
            &row.ciphertext,
        )?)
    }

    /// 解密任意一个分组版本行。
    pub fn open_group_row(&self, row: &VersionRow) -> AgentResult<Group> {
        let gs = self.group(row.record_id)?;
        Ok(open_group(
            &gs.gk,
            self.account_id(),
            row.record_id,
            row.version,
            &row.ciphertext,
        )?)
    }

    /// 彻底删除用的墓碑版本（条目钥匙加密 [`Item::tombstone`]，版本号 = 本地最新 + 1），只生成不写库。
    pub fn seal_tombstone(
        &self,
        store: &Store,
        id: Uuid,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<VersionRow> {
        let st = self.item(id)?;
        let v = next_version(Self::latest_of(store, id)?)?;
        let tomb = st.item.tombstone(now, self.device_id);
        Ok(VersionRow {
            record_id: id,
            version: v,
            kind: RecordKind::Item,
            group_id: st.group_id,
            ciphertext: seal_item(&st.ik, self.account_id(), st.group_id, id, v, &tomb, rng)?,
            trashed: true,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        })
    }

    /// 解密一版条目墓碑。条目钥匙取本地库里钥匙记录的最新版（同一页拉下来的也算），
    /// 用它所在分组的 GK 解包，所以本机没见过这个条目也能验证。
    pub fn open_tombstone(&self, store: &Store, row: &VersionRow) -> AgentResult<Item> {
        let acct = self.account_id();
        let key = store
            .latest(key_record_id(row.record_id))?
            .ok_or_else(|| AgentError::internal("缺少条目钥匙记录"))?;
        let ik = unwrap_item_key(
            &self.group(key.group_id)?.gk,
            acct,
            key.group_id,
            row.record_id,
            &key.ciphertext,
        )?;
        Ok(open_item(
            &ik,
            acct,
            row.group_id,
            row.record_id,
            row.version,
            &row.ciphertext,
        )?)
    }

    /// 本机把条目和它的钥匙记录变成墓碑：条目只留第 `keep` 版，钥匙记录只留最新的已推送版本，
    /// 其余版本（包括没推上去的）、附件一起删掉。返回丢掉的未推送版本数。
    pub fn bury_local(&mut self, store: &Store, id: Uuid, keep: u64) -> AgentResult<usize> {
        let key = key_record_id(id);
        let dropped = store.drain_pending(id)?.len() + store.drain_pending(key)?.len();
        store.purge_record(id, keep)?;
        if let Some(k) = store.record(key)? {
            store.purge_record(key, k.latest)?;
        }
        self.items.remove(&id);
        Ok(dropped)
    }

    /// 只写条目内容的新版本（不动钥匙记录，同步解决冲突时用）。返回新版本号。
    #[allow(clippy::too_many_arguments)]
    pub fn put_item_raw(
        &self,
        store: &Store,
        pending: bool,
        id: Uuid,
        item: &Item,
        group_id: Uuid,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<u64> {
        let st = self.item(id)?;
        let v = next_version(Self::latest_of(store, id)?)?;
        let row = VersionRow {
            record_id: id,
            version: v,
            kind: RecordKind::Item,
            group_id,
            ciphertext: seal_item(&st.ik, self.account_id(), group_id, id, v, item, rng)?,
            trashed: item.trashed,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: item.blob_ids(),
        };
        store.add_rows(&[row], pending)?;
        Ok(v)
    }

    /// 让条目钥匙记录的最新版本和条目一致（分组、回收站状态），不一致就写一个新版本。
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile_item_key(
        &self,
        store: &Store,
        pending: bool,
        id: Uuid,
        group_id: Uuid,
        trashed: bool,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<()> {
        let key_rec = key_record_id(id);
        let latest = store.latest(key_rec)?;
        if latest
            .as_ref()
            .is_some_and(|r| r.group_id == group_id && r.trashed == trashed)
        {
            return Ok(());
        }
        let st = self.item(id)?;
        let gk = &self.group(group_id)?.gk;
        let v = next_version(latest.map(|r| r.version).unwrap_or(0))?;
        let row = VersionRow {
            record_id: key_rec,
            version: v,
            kind: RecordKind::ItemKey,
            group_id,
            ciphertext: wrap_item_key(gk, self.account_id(), group_id, id, &st.ik, rng),
            trashed,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        };
        store.add_rows(&[row], pending)
    }

    /// 只写分组内容的新版本（同步解决冲突时用）。
    pub fn put_group_raw(
        &self,
        store: &Store,
        pending: bool,
        id: Uuid,
        group: &Group,
        now: DateTime<Utc>,
        rng: &mut AgentRng,
    ) -> AgentResult<u64> {
        let gs = self.group(id)?;
        let v = next_version(Self::latest_of(store, id)?)?;
        let row = VersionRow {
            record_id: id,
            version: v,
            kind: RecordKind::Group,
            group_id: id,
            ciphertext: seal_group(&gs.gk, self.account_id(), id, v, group, rng)?,
            trashed: false,
            device_id: Some(self.device_id),
            created_at: now,
            blob_ids: vec![],
        };
        store.add_rows(&[row], pending)?;
        Ok(v)
    }

    /// 按名称找分组（区分大小写）。
    pub fn group_by_name(&self, name: &str) -> Option<Uuid> {
        self.groups
            .iter()
            .find(|(_, g)| g.group.name == name)
            .map(|(id, _)| *id)
    }

    /// 新条目默认放的分组：配置里的默认分组，否则名为“个人”的，否则第一个。
    pub fn default_group(&self, configured: Option<Uuid>) -> Option<Uuid> {
        configured
            .filter(|id| self.groups.contains_key(id))
            .or_else(|| self.group_by_name(DEFAULT_GROUP_NAME))
            .or_else(|| self.groups.keys().next().copied())
    }
}

/// 初始化时建的默认分组名。
pub(crate) const DEFAULT_GROUP_NAME: &str = "个人";
/// 默认高敏感的分组名（文档 §4.3）。
pub(crate) const HIGH_GROUP_NAME: &str = "公司";
