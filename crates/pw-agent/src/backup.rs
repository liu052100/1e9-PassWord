//! 本地自动备份与加密导出（文档 §13.3、《加密与数据格式》§8）。
//!
//! - 备份文件 = `pw export` 的加密导出文件（`pw_core::export::ExportFile`，带整体 MAC），
//!   文件名 `1e9pw-backup-<UTC 时间>.1e9pw`。
//! - 时机：解锁后，距上次备份超过 24 小时就备份；有修改时最多每小时备份一次（后台例行检查）。
//! - 保留最近 N 份（默认 30），多的删掉（只删本程序命名的备份文件）。
//! - 恢复：只能恢复到空的本地库；先解析、解锁、验 MAC，通过后才写库。

use std::path::{Path, PathBuf};

use pw_core::account::AccountInfo;
use pw_core::chrono::{DateTime, Duration, NaiveDateTime, Utc};
use pw_core::encoding::Base64Url;
use pw_core::export::{ExportBlob, ExportFile, ExportRecord, ExportVersion};
use pw_core::keys::AccountMasterKey;
use pw_core::model::{new_id, SecretString};
use pw_core::secret_key::SecretKey;
use pw_core::uuid::Uuid;
use pw_proto::local::*;

use crate::agent::{lock, meta, Agent, Caller};
use crate::error::{AgentError, AgentResult};
use crate::secret_store;
use crate::store::{Store, VersionRow};
use crate::vault::Unlocked;

/// 备份文件名前缀。
pub const BACKUP_PREFIX: &str = "1e9pw-backup-";
/// 备份文件扩展名。
pub const BACKUP_EXT: &str = ".1e9pw";
/// 默认保留份数。
pub const DEFAULT_KEEP: u32 = 30;
/// 解锁后多久没备份就备份。
pub const UNLOCK_INTERVAL_HOURS: i64 = 24;
/// 有修改时最短备份间隔。
pub const CHANGE_INTERVAL_HOURS: i64 = 1;

const NAME_TIME_FMT: &str = "%Y%m%d-%H%M%S";

/// 把本地库打包成导出文件（带 MAC）。
pub(crate) fn build_export(
    store: &Store,
    account: &AccountInfo,
    amk: &AccountMasterKey,
    now: DateTime<Utc>,
) -> AgentResult<ExportFile> {
    let mut f = ExportFile::new(account.clone(), now, format!("pw {}", crate::VERSION));
    let mut blob_ids: Vec<Uuid> = Vec::new();
    for rec in store.all_records()? {
        let versions: Vec<ExportVersion> = store
            .versions(rec.record_id)?
            .into_iter()
            .map(|v| {
                for b in &v.blob_ids {
                    if !blob_ids.contains(b) {
                        blob_ids.push(*b);
                    }
                }
                ExportVersion {
                    version: v.version,
                    group_id: v.group_id,
                    ciphertext: Base64Url::new(v.ciphertext),
                    trashed: v.trashed,
                    device_id: v.device_id,
                    created_at: v.created_at,
                    blob_ids: v.blob_ids,
                }
            })
            .collect();
        if versions.is_empty() {
            continue;
        }
        f.records.push(ExportRecord {
            record_id: rec.record_id,
            kind: rec.kind,
            group_id: rec.group_id,
            trashed_at: rec.trashed_at,
            purged: rec.purged,
            versions,
        });
    }
    blob_ids.sort();
    for b in blob_ids {
        let ct = store
            .blob(b)?
            .ok_or_else(|| AgentError::internal(format!("本机缺少附件 {b}，请先同步")))?;
        f.blobs.push(ExportBlob {
            blob_id: b,
            ciphertext: Base64Url::new(ct),
        });
    }
    f.seal_mac(amk)?;
    Ok(f)
}

fn parse_name_time(name: &str) -> Option<DateTime<Utc>> {
    let core = name.strip_prefix(BACKUP_PREFIX)?.strip_suffix(BACKUP_EXT)?;
    let (len, fmt) = if core.as_bytes().get(8) == Some(&b'T') {
        (16, "%Y%m%dT%H%M%SZ")
    } else {
        (15, NAME_TIME_FMT)
    };
    let (ts, suffix) = core.split_at_checked(len)?;
    if !suffix.is_empty() {
        let n = suffix.strip_prefix('-')?.parse::<u32>().ok()?;
        if n < 2 || suffix != format!("-{n}") {
            return None;
        }
    }
    let t = NaiveDateTime::parse_from_str(ts, fmt).ok()?;
    (t.format(fmt).to_string() == ts).then(|| t.and_utc())
}

/// 列出目录里的备份（新的在前）。目录不存在返回空。
pub fn list_backups(dir: &Path) -> AgentResult<Vec<BackupInfo>> {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(AgentError::io("读备份目录", e)),
    };
    let mut out: Vec<(String, BackupInfo)> = Vec::new();
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(created_at) = parse_name_time(&name) else {
            continue;
        };
        let bytes = e.metadata().map(|m| m.len()).unwrap_or(0);
        out.push((
            name,
            BackupInfo {
                path: e.path().to_string_lossy().into_owned(),
                created_at,
                bytes,
            },
        ));
    }
    out.sort_by(|a, b| {
        b.1.created_at
            .cmp(&a.1.created_at)
            .then_with(|| b.0.len().cmp(&a.0.len()))
            .then_with(|| b.0.cmp(&a.0))
    });
    Ok(out.into_iter().map(|(_, i)| i).collect())
}

/// 只保留最新的 `keep` 份。返回删掉的个数。
pub fn prune_backups(dir: &Path, keep: u32) -> AgentResult<u32> {
    let mut removed = 0;
    for b in list_backups(dir)?.into_iter().skip(keep.max(1) as usize) {
        if std::fs::remove_file(&b.path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// 写一份备份文件（先写临时文件再改名）。
pub(crate) fn write_backup_file(
    dir: &Path,
    now: DateTime<Utc>,
    data: &[u8],
) -> AgentResult<BackupInfo> {
    crate::sys::make_dirs(dir).map_err(|e| AgentError::io("建备份目录", e))?;
    let stamp = now.format(NAME_TIME_FMT).to_string();
    let mut path = dir.join(format!("{BACKUP_PREFIX}{stamp}{BACKUP_EXT}"));
    let mut n = 2;
    while path
        .try_exists()
        .map_err(|e| AgentError::io("检查备份文件", e))?
    {
        path = dir.join(format!("{BACKUP_PREFIX}{stamp}-{n}{BACKUP_EXT}"));
        n += 1;
    }
    write_new(&path, data)?;
    Ok(BackupInfo {
        path: path.to_string_lossy().into_owned(),
        created_at: now,
        bytes: data.len() as u64,
    })
}

pub(crate) fn open_regular(path: &Path) -> AgentResult<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let f = opts.open(path).map_err(|e| AgentError::io("打开文件", e))?;
    if !f
        .metadata()
        .map_err(|e| AgentError::io("读取文件信息", e))?
        .is_file()
    {
        return Err(AgentError::invalid("请选择普通文件"));
    }
    Ok(f)
}

pub(crate) fn write_new(path: &Path, data: &[u8]) -> AgentResult<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut f =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| AgentError::io("创建临时文件", e))?;
    f.write_all(data)
        .and_then(|_| f.as_file().sync_all())
        .map_err(|e| AgentError::io("写文件", e))?;
    f.persist_noclobber(path)
        .map_err(|e| AgentError::io("保存文件（不能覆盖已有文件）", e.error))?;
    Ok(())
}

const RESTORE_PENDING: &str = "restore_pending";

// 提交后若在改名之前断电，下次打开沿用库里的标记完成交接。
pub(crate) fn finish_restore(store: &Store, path: &Path) -> AgentResult<()> {
    if store.meta_get(RESTORE_PENDING)?.is_some() {
        let pending = path.with_extension("pending");
        if pending
            .try_exists()
            .map_err(|e| AgentError::io("检查恢复进度", e))?
        {
            std::fs::rename(&pending, path).map_err(|e| AgentError::io("安装恢复密钥", e))?;
        }
        store.meta_del(RESTORE_PENDING)?;
    }
    Ok(())
}

impl Agent {
    /// 当前备份设置。
    pub(crate) fn backup_settings(&self) -> AgentResult<BackupSettings> {
        let store = lock(&self.store);
        Ok(BackupSettings {
            enabled: store.meta_get(meta::BACKUP_ENABLED)?.as_deref() != Some("false"),
            dir: store
                .meta_get(meta::BACKUP_DIR)?
                .unwrap_or_else(|| self.cfg.default_backup_dir.to_string_lossy().into_owned()),
            keep: store
                .meta_get(meta::BACKUP_KEEP)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(DEFAULT_KEEP),
            last_backup_at: store.meta_time(meta::LAST_BACKUP)?,
        })
    }

    /// 按时机判断要不要自动备份；要就备份。`after_unlock` = 刚解锁（24 小时规则）。
    pub(crate) fn maybe_backup(&self, after_unlock: bool) -> AgentResult<Option<BackupInfo>> {
        if !self.is_unlocked() || !self.is_initialized() {
            return Ok(None);
        }
        let s = self.backup_settings()?;
        if !s.enabled {
            return Ok(None);
        }
        let now = self.now();
        let changed = lock(&self.store).meta_time(meta::CHANGED)?;
        let due = match s.last_backup_at {
            None => true,
            Some(last) => {
                (after_unlock && now - last >= Duration::hours(UNLOCK_INTERVAL_HOURS))
                    || (changed.is_some() && now - last >= Duration::hours(CHANGE_INTERVAL_HOURS))
            }
        };
        if !due {
            return Ok(None);
        }
        self.do_backup().map(Some)
    }

    /// 立即备份到设置的目录并按份数清理。
    pub(crate) fn do_backup(&self) -> AgentResult<BackupInfo> {
        let res = (|| {
            let s = self.backup_settings()?;
            let now = self.now();
            let st = lock(&self.state);
            let data = {
                let u = st.as_ref().ok_or_else(AgentError::locked)?;
                let store = lock(&self.store);
                build_export(&store, &u.account, &u.amk, now)?.to_json()?
            };
            let dir = PathBuf::from(&s.dir);
            let info = write_backup_file(&dir, now, &data)?;
            prune_backups(&dir, s.keep)?;
            let store = lock(&self.store);
            store.atomic(|| {
                store.meta_set_time(meta::LAST_BACKUP, now)?;
                store.meta_del(meta::CHANGED)
            })?;
            drop(st);
            Ok(info)
        })();
        lock(&self.runtime).backup_error = res.as_ref().err().map(|e: &AgentError| e.to_string());
        res
    }

    pub(crate) fn backup_now(&self, caller: &Caller) -> AgentResult<BackupInfo> {
        let res = self.do_backup();
        self.audit(
            caller,
            LogAction::Export,
            None,
            vec![],
            if res.is_ok() {
                LogOutcome::Allowed
            } else {
                LogOutcome::Failed
            },
            Some("backup".into()),
        );
        res
    }

    pub(crate) fn backup_list(&self) -> AgentResult<BackupListing> {
        let settings = self.backup_settings()?;
        let backups = list_backups(Path::new(&settings.dir))?;
        Ok(BackupListing { settings, backups })
    }

    pub(crate) fn backup_config(&self, r: &BackupConfigRequest) -> AgentResult<BackupSettings> {
        if r.keep == Some(0) {
            return Err(AgentError::invalid("保留份数至少 1"));
        }
        {
            let store = lock(&self.store);
            store.atomic(|| {
                if let Some(e) = r.enabled {
                    store.meta_set(meta::BACKUP_ENABLED, if e { "true" } else { "false" })?;
                }
                if let Some(d) = &r.dir {
                    if d.trim().is_empty() {
                        return Err(AgentError::invalid("备份目录不能为空"));
                    }
                    store.meta_set(meta::BACKUP_DIR, d)?;
                }
                if let Some(k) = r.keep {
                    store.meta_set(meta::BACKUP_KEEP, &k.to_string())?;
                }
                Ok(())
            })?;
        }
        let s = self.backup_settings()?;
        if r.keep.is_some() {
            prune_backups(Path::new(&s.dir), s.keep)?;
        }
        Ok(s)
    }

    /// `export`：每次都要本机确认（整库导出）。
    pub(crate) async fn export(
        &self,
        caller: &Caller,
        r: ExportRequest,
    ) -> AgentResult<ExportResult> {
        let revision = self.with_state(|u| Ok(u.revision.clone()))?;
        if let Err(e) = self
            .confirm(caller, "导出整个密码库（加密文件）".into())
            .await
        {
            self.audit(
                caller,
                LogAction::Export,
                None,
                vec![],
                LogOutcome::Denied,
                None,
            );
            return Err(e);
        }
        let now = self.now();
        let file = {
            let st = lock(&self.state);
            let u = st.as_ref().ok_or_else(AgentError::locked)?;
            let store = lock(&self.store);
            u.check_revision(&revision)?;
            build_export(&store, &u.account, &u.amk, now)?
        };
        let data = file.to_json()?;
        let path = PathBuf::from(&r.path);
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            crate::sys::make_dirs(dir).map_err(|e| AgentError::io("建导出目录", e))?;
        }
        write_new(&path, &data)?;
        self.audit(
            caller,
            LogAction::Export,
            None,
            vec![],
            LogOutcome::Confirmed,
            None,
        );
        Ok(ExportResult {
            path: r.path,
            records: file.records.len() as u64,
            blobs: file.blobs.len() as u64,
            bytes: data.len() as u64,
        })
    }

    /// 从备份恢复到空的本地库。
    pub(crate) async fn backup_restore(
        &self,
        caller: &Caller,
        r: BackupRestoreRequest,
    ) -> AgentResult<RestoreReport> {
        let epoch = self.epoch();
        use std::io::Read;
        let mut bytes = Vec::new();
        open_regular(Path::new(&r.path))?
            .read_to_end(&mut bytes)
            .map_err(|e| AgentError::io("读备份文件", e))?;
        let file = ExportFile::from_json(&bytes)?;
        drop(bytes);
        let acct_id = file.account.account_id;
        let initialized = self.is_initialized();
        if initialized {
            if self.mode() == Some(Mode::Sync) {
                return Err(AgentError::wrong_mode(
                    "同步模式下不能恢复备份，请先 pw server disconnect，或在新的空库上恢复",
                ));
            }
            if lock(&self.store).has_items()? {
                return Err(AgentError::invalid(
                    "只能恢复到空的本地库（现在的库里已有条目）",
                ));
            }
        }
        // 额外密钥：请求里给了就用它，否则用本机存的（必须是同一个账户）
        let sk = match &r.secret_key {
            Some(s) => SecretKey::parse(s.expose())?,
            None => match secret_store::load_secret_key(&self.cfg.paths.secret_key_file())? {
                Some((id, k)) if id == acct_id => k,
                _ => return Err(AgentError::invalid("需要额外密钥（A1-…）")),
            },
        };
        if !sk.belongs_to(acct_id) {
            return Err(AgentError::invalid("额外密钥不属于这份备份的账户"));
        }
        let password: SecretString = r
            .password
            .clone()
            .ok_or_else(|| AgentError::invalid("需要主密码"))?;
        // 先解锁、验 MAC，通过后才写库
        let amk = Self::derive_amk(&file.account, &password, &sk).await?;
        file.verify_mac(&amk)?;
        let device_id = lock(&self.store)
            .meta_get(meta::DEVICE_ID)?
            .and_then(|s| Uuid::parse_str(&s).ok())
            .unwrap_or_else(|| new_id(&mut *lock(&self.rng)));
        let device_name = lock(&self.store)
            .meta_get(meta::DEVICE_NAME)?
            .unwrap_or_else(|| self.cfg.device_name.clone());
        let path = self.cfg.paths.secret_key_file();
        let pending = path.with_extension("pending");
        {
            let mut st = lock(&self.state);
            self.check_epoch(epoch)?;
            let store = lock(&self.store);
            finish_restore(&store, &path)?;
            if store.has_items()? || store.meta_get(meta::MODE)?.as_deref() == Some("sync") {
                return Err(AgentError::invalid("只能恢复到空的本地库"));
            }
            let loaded = store.atomic(|| {
                store.clear_records()?;
                let mut rows: Vec<VersionRow> = Vec::new();
                for rec in &file.records {
                    for v in &rec.versions {
                        rows.push(VersionRow {
                            record_id: rec.record_id,
                            version: v.version,
                            kind: rec.kind,
                            group_id: v.group_id,
                            ciphertext: v.ciphertext.as_bytes().to_vec(),
                            trashed: v.trashed,
                            device_id: v.device_id,
                            created_at: v.created_at,
                            blob_ids: v.blob_ids.clone(),
                        });
                    }
                }
                store.add_rows(&rows, false)?;
                for rec in file.records.iter().filter(|r| r.purged) {
                    let keep = rec.versions.last().map_or(0, |v| v.version);
                    store.purge_record(rec.record_id, keep)?;
                }
                for b in &file.blobs {
                    store.put_blob(b.blob_id, b.ciphertext.as_bytes(), false)?;
                }
                for key in [
                    meta::TOKEN,
                    meta::SERVER_URL,
                    meta::CURSOR,
                    meta::LAST_SYNC,
                    meta::DEFAULT_GROUP,
                    meta::LAST_BACKUP,
                    meta::LAST_SWEEP,
                ] {
                    store.meta_del(key)?;
                }
                store.meta_set_json(meta::ACCOUNT, &file.account)?;
                store.meta_set(meta::KEYSET_SEEN, &file.account.keyset.version.to_string())?;
                store.meta_set(meta::MODE, "local")?;
                store.meta_set(meta::DEVICE_ID, &device_id.to_string())?;
                store.meta_set(meta::DEVICE_NAME, &device_name)?;
                store.meta_set_time(meta::CHANGED, self.now())?;
                let u = Unlocked::load(file.account.clone(), amk, sk, device_id, &store)?;
                if !u.broken.is_empty() {
                    return Err(AgentError::invalid("备份含有无法解密的记录"));
                }
                for row in &rows {
                    if store.record(row.record_id)?.is_some_and(|r| r.purged) {
                        // 墓碑：用条目钥匙解得开、确实是删除状态才算数（MAC 已保证是本账户写的）。
                        if row.kind == pw_core::record::RecordKind::Item
                            && !u.open_tombstone(&store, row).is_ok_and(|it| it.trashed)
                        {
                            return Err(AgentError::invalid("备份里的墓碑无法验证"));
                        }
                        continue;
                    }
                    match row.kind {
                        pw_core::record::RecordKind::Item => {
                            let it = u.open_item_row(row)?;
                            if it.trashed != row.trashed || it.blob_ids() != row.blob_ids {
                                return Err(AgentError::invalid("备份条目元数据不符"));
                            }
                        }
                        pw_core::record::RecordKind::Group => {
                            u.open_group_row(row)?;
                        }
                        _ => {}
                    }
                }
                store.meta_set(RESTORE_PENDING, "1")?;
                secret_store::save_secret_key(&pending, acct_id, &u.secret_key)?;
                Ok(u)
            })?;
            *st = None;
            finish_restore(&store, &path)?;
            *st = Some(loaded);
        }
        *self.join.lock().await = None;
        self.notify.notify_one();
        let records = file.records.len() as u64;
        let blobs = file.blobs.len() as u64;
        self.audit(
            caller,
            LogAction::Import,
            None,
            vec![],
            LogOutcome::Allowed,
            Some("backup_restore".into()),
        );
        Ok(RestoreReport {
            account_id: acct_id,
            records,
            blobs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_retention() {
        let dir = tempfile::tempdir().unwrap();
        let t0: DateTime<Utc> = "2026-12-14T08:00:00Z".parse().unwrap();
        for i in 0..5 {
            write_backup_file(dir.path(), t0 + Duration::hours(i), b"x").unwrap();
        }
        // 同一秒两份不覆盖
        write_backup_file(dir.path(), t0 + Duration::hours(4), b"y").unwrap();
        std::fs::write(dir.path().join("别的文件.txt"), b"keep").unwrap();
        let list = list_backups(dir.path()).unwrap();
        assert_eq!(list.len(), 6);
        assert_eq!(list[0].created_at, t0 + Duration::hours(4));
        assert!(list[0].path.ends_with("-2.1e9pw"));
        assert_eq!(prune_backups(dir.path(), 3).unwrap(), 3);
        let list = list_backups(dir.path()).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[2].created_at, t0 + Duration::hours(3));
        assert!(dir.path().join("别的文件.txt").exists());
        assert!(list_backups(&dir.path().join("没有")).unwrap().is_empty());
    }
}
