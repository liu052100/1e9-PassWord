//! 本地存储（SQLite）：和服务端相同的密文记录（全部版本）、每条记录见过的最大版本号、
//! 发件箱（`pending = 1` 的版本）、附件密文、配置。
//!
//! 本地模式和同步模式的数据格式完全相同：本地模式下写入的版本 `pending = 0`；
//! 同步模式下本机写的新版本 `pending = 1`，推上服务端后改成 0。

use std::path::Path;

use pw_core::chrono::{DateTime, Utc};
use pw_core::record::RecordKind;
use pw_core::uuid::Uuid;
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{AgentError, AgentResult};

/// 一条记录的一个版本（密文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRow {
    /// 记录编号
    pub record_id: Uuid,
    /// 版本号
    pub version: u64,
    /// 种类
    pub kind: RecordKind,
    /// 所属分组
    pub group_id: Uuid,
    /// 密文信封
    pub ciphertext: Vec<u8>,
    /// 这个版本是否在回收站
    pub trashed: bool,
    /// 写入的设备
    pub device_id: Option<Uuid>,
    /// 写入时间
    pub created_at: DateTime<Utc>,
    /// 引用的附件
    pub blob_ids: Vec<Uuid>,
}

/// 一条记录的汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRow {
    /// 记录编号
    pub record_id: Uuid,
    /// 种类
    pub kind: RecordKind,
    /// 最新版本所属分组
    pub group_id: Uuid,
    /// 本地最新版本号（含还没推上去的）
    pub latest: u64,
    /// 从服务端见过的最大版本号（本地模式 = 最新版本号），防回滚用
    pub seen_max: u64,
    /// 放进回收站的时间（不在回收站为空）
    pub trashed_at: Option<DateTime<Utc>>,
    /// 已彻底删除：只剩墓碑这一版，不再显示、不再接受修改（《加密与数据格式》§6）
    pub purged: bool,
}

/// 本地库。
pub struct Store {
    conn: Connection,
}

/// 后台启动失败时，启动器也要把这个提示传给命令行和桌面。
pub const NEWER_VAULT: &str = "这个密码库是新版本程序写的，请安装最新版本的 1e9-PassWord";
const SCHEMA_VERSION: u64 = 1;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS records (
    record_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    group_id TEXT NOT NULL,
    latest INTEGER NOT NULL,
    seen_max INTEGER NOT NULL,
    trashed_at TEXT,
    purged INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS versions (
    record_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    group_id TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    trashed INTEGER NOT NULL,
    device_id TEXT,
    created_at TEXT NOT NULL,
    blob_ids TEXT NOT NULL,
    pending INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (record_id, version)
);
CREATE INDEX IF NOT EXISTS versions_pending ON versions(pending);
CREATE TABLE IF NOT EXISTS blobs (
    blob_id TEXT PRIMARY KEY,
    ciphertext BLOB NOT NULL,
    uploaded INTEGER NOT NULL DEFAULT 0
);
"#;

fn kind_str(k: RecordKind) -> &'static str {
    k.as_str()
}

fn parse_kind(s: &str) -> rusqlite::Result<RecordKind> {
    Ok(match s {
        "group" => RecordKind::Group,
        "group_key" => RecordKind::GroupKey,
        "item" => RecordKind::Item,
        "item_key" => RecordKind::ItemKey,
        "share_invite" => RecordKind::ShareInvite,
        "share_link" => RecordKind::ShareLink,
        "group_share" => RecordKind::GroupShare,
        _ => {
            return Err(rusqlite::Error::InvalidColumnType(
                0,
                "kind".into(),
                rusqlite::types::Type::Text,
            ))
        }
    })
}

fn parse_uuid(s: &str) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| {
        rusqlite::Error::InvalidColumnType(0, "uuid".into(), rusqlite::types::Type::Text)
    })
}

fn parse_time(s: &str) -> rusqlite::Result<DateTime<Utc>> {
    s.parse().map_err(|_| {
        rusqlite::Error::InvalidColumnType(0, "time".into(), rusqlite::types::Type::Text)
    })
}

fn fmt_time(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(pw_core::chrono::SecondsFormat::AutoSi, true)
}

fn blob_ids_json(ids: &[Uuid]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".into())
}

const VERSION_COLS: &str =
    "record_id, version, kind, group_id, ciphertext, trashed, device_id, created_at, blob_ids";

fn version_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VersionRow> {
    let blob_ids: String = r.get(8)?;
    Ok(VersionRow {
        record_id: parse_uuid(&r.get::<_, String>(0)?)?,
        version: r.get::<_, i64>(1)? as u64,
        kind: parse_kind(&r.get::<_, String>(2)?)?,
        group_id: parse_uuid(&r.get::<_, String>(3)?)?,
        ciphertext: r.get(4)?,
        trashed: r.get::<_, i64>(5)? != 0,
        device_id: r
            .get::<_, Option<String>>(6)?
            .map(|s| parse_uuid(&s))
            .transpose()?,
        created_at: parse_time(&r.get::<_, String>(7)?)?,
        blob_ids: serde_json::from_str(&blob_ids).unwrap_or_default(),
    })
}

const RECORD_COLS: &str = "record_id, kind, group_id, latest, seen_max, trashed_at, purged";

fn record_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecordRow> {
    Ok(RecordRow {
        record_id: parse_uuid(&r.get::<_, String>(0)?)?,
        kind: parse_kind(&r.get::<_, String>(1)?)?,
        group_id: parse_uuid(&r.get::<_, String>(2)?)?,
        latest: r.get::<_, i64>(3)? as u64,
        seen_max: r.get::<_, i64>(4)? as u64,
        trashed_at: r
            .get::<_, Option<String>>(5)?
            .map(|s| parse_time(&s))
            .transpose()?,
        purged: r.get::<_, i64>(6)? != 0,
    })
}

fn schema_version(conn: &Connection) -> AgentResult<u64> {
    if !conn.table_exists(None, "meta")? {
        return Ok(0);
    }
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    version
        .as_deref()
        .unwrap_or("0")
        .parse::<u64>()
        .map_err(|_| AgentError::internal("本机库版本号无效"))
}

/// 分离到后台前只读检查版本，否则打开库的错误只会进 agent.log。
pub fn newer_vault(path: &Path) -> bool {
    use rusqlite::OpenFlags;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    Connection::open_with_flags(path, flags)
        .is_ok_and(|conn| schema_version(&conn).is_ok_and(|v| v > SCHEMA_VERSION))
}

/// 先检查再改库；迁移和版本号一起提交。
fn init_schema(conn: &Connection) -> AgentResult<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let version = schema_version(&tx)?;
    if version > SCHEMA_VERSION {
        return Err(AgentError::new(
            pw_proto::local::LocalErrorCode::Io,
            NEWER_VAULT,
        ));
    }
    for next in version + 1..=SCHEMA_VERSION {
        match next {
            1 => init_v1(&tx)?,
            _ => return Err(AgentError::internal("缺少本机库迁移步骤")),
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
            [next],
        )?;
    }
    tx.commit()?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    Ok(())
}

/// 建表；旧库补上后加的列。
fn init_v1(conn: &Connection) -> AgentResult<()> {
    conn.execute_batch(SCHEMA)?;
    let has_purged = conn
        .prepare("SELECT 1 FROM pragma_table_info('records') WHERE name = 'purged'")?
        .exists([])?;
    if !has_purged {
        conn.execute_batch("ALTER TABLE records ADD COLUMN purged INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

impl Store {
    /// 打开（不存在就建）。
    pub fn open(path: &Path) -> AgentResult<Self> {
        if let Some(dir) = path.parent() {
            crate::sys::create_private_dir(dir).map_err(|e| AgentError::io("建数据目录", e))?;
        }
        #[cfg(unix)]
        {
            crate::sys::private_file(path, true).map_err(|e| AgentError::io("保护数据库", e))?;
            // 新建的辅助文件继承主库权限，已有文件也要检查属主、链接和权限。
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                if let Err(e) = crate::sys::private_file(Path::new(&name), false) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(AgentError::io("保护数据库辅助文件", e));
                    }
                }
            }
        }
        let conn = Connection::open(path)?;
        init_schema(&conn)?;
        Ok(Self { conn })
    }

    /// 内存库（测试用）。
    pub fn open_in_memory() -> AgentResult<Self> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self { conn })
    }

    // SQLite 的累计变更数也包括已回滚的写入，用于判断缓存是否需要重载。
    pub(crate) fn total_changes(&self) -> u64 {
        self.conn.total_changes()
    }

    // 内层操作复用外层事务；最外层 guard 在错误和 panic 时自动回滚。
    pub(crate) fn atomic<T>(&self, f: impl FnOnce() -> AgentResult<T>) -> AgentResult<T> {
        if !self.conn.is_autocommit() {
            return f();
        }
        let tx = self.conn.unchecked_transaction()?;
        let value = f()?;
        tx.commit()?;
        Ok(value)
    }
    // ---------------- 配置 ----------------

    /// 读配置。
    pub fn meta_get(&self, key: &str) -> AgentResult<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub(crate) fn pending_move_ids(&self) -> AgentResult<Vec<Uuid>> {
        let mut st = self
            .conn
            .prepare("SELECT substr(key, 6) FROM meta WHERE key GLOB 'move:*'")?;
        let ids = st.query_map([], |r| parse_uuid(&r.get::<_, String>(0)?))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    /// 写配置。
    pub fn meta_set(&self, key: &str, value: &str) -> AgentResult<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// 删配置。
    pub fn meta_del(&self, key: &str) -> AgentResult<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }

    /// 读 JSON 配置。
    pub fn meta_json<T: serde::de::DeserializeOwned>(&self, key: &str) -> AgentResult<Option<T>> {
        match self.meta_get(key)? {
            Some(s) => serde_json::from_str(&s)
                .map(Some)
                .map_err(|_| AgentError::internal(format!("本地配置 {key} 格式不对"))),
            None => Ok(None),
        }
    }

    /// 写 JSON 配置。
    pub fn meta_set_json<T: serde::Serialize>(&self, key: &str, v: &T) -> AgentResult<()> {
        let s = serde_json::to_string(v).map_err(|_| AgentError::internal("配置序列化失败"))?;
        self.meta_set(key, &s)
    }

    /// 读时间配置。
    pub fn meta_time(&self, key: &str) -> AgentResult<Option<DateTime<Utc>>> {
        Ok(self.meta_get(key)?.and_then(|s| s.parse().ok()))
    }

    /// 写时间配置。
    pub fn meta_set_time(&self, key: &str, t: DateTime<Utc>) -> AgentResult<()> {
        self.meta_set(key, &fmt_time(&t))
    }

    // ---------------- 记录 ----------------

    /// 一条记录的汇总。
    pub fn record(&self, id: Uuid) -> AgentResult<Option<RecordRow>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {RECORD_COLS} FROM records WHERE record_id = ?1"),
                [id.to_string()],
                record_from_row,
            )
            .optional()?)
    }

    /// 某种记录的全部汇总。
    pub fn records_of_kind(&self, kind: RecordKind) -> AgentResult<Vec<RecordRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {RECORD_COLS} FROM records WHERE kind = ?1 ORDER BY record_id"
        ))?;
        let rows = st.query_map([kind_str(kind)], record_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 全部记录汇总。
    pub fn all_records(&self) -> AgentResult<Vec<RecordRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {RECORD_COLS} FROM records ORDER BY kind, record_id"
        ))?;
        let rows = st.query_map([], record_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某条记录的某个版本。
    pub fn version(&self, id: Uuid, version: u64) -> AgentResult<Option<VersionRow>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {VERSION_COLS} FROM versions WHERE record_id = ?1 AND version = ?2"
                ),
                params![id.to_string(), version as i64],
                version_from_row,
            )
            .optional()?)
    }

    /// 某条记录的最新版本。
    pub fn latest(&self, id: Uuid) -> AgentResult<Option<VersionRow>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {VERSION_COLS} FROM versions WHERE record_id = ?1
                     ORDER BY version DESC LIMIT 1"
                ),
                [id.to_string()],
                version_from_row,
            )
            .optional()?)
    }

    /// 某条记录的全部版本（旧的在前）。
    pub fn versions(&self, id: Uuid) -> AgentResult<Vec<VersionRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {VERSION_COLS} FROM versions WHERE record_id = ?1 ORDER BY version"
        ))?;
        let rows = st.query_map([id.to_string()], version_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 是否有没被彻底删除的条目。
    pub fn has_items(&self) -> AgentResult<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM records WHERE kind = 'item' AND purged = 0",
            [],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 写入一个版本并更新汇总。`pending = true` 表示还没推上服务端。
    ///
    /// 同一版本号已经存在时报错（调用方要先处理冲突）。
    pub fn insert_version(&mut self, row: &VersionRow, pending: bool) -> AgentResult<()> {
        self.add_rows(std::slice::from_ref(row), pending)
    }

    /// 同一事务写入多个版本。
    pub fn insert_versions(&mut self, rows: &[VersionRow], pending: bool) -> AgentResult<()> {
        self.add_rows(rows, pending)
    }
    pub(crate) fn add_rows(&self, rows: &[VersionRow], pending: bool) -> AgentResult<()> {
        self.atomic(|| {
            for row in rows {
                insert_version_tx(&self.conn, row, pending)?;
            }
            Ok(())
        })
    }
    /// 还没推上去的版本（按写入顺序）。
    pub fn pending(&self) -> AgentResult<Vec<VersionRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {VERSION_COLS} FROM versions WHERE pending = 1 ORDER BY CASE kind WHEN 'group_key' THEN 0 WHEN 'group' THEN 1 WHEN 'item_key' THEN 2 ELSE 3 END,rowid"
        ))?;
        let rows = st.query_map([], version_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某个版本是否还没推上去。
    pub fn is_pending(&self, id: Uuid, version: u64) -> AgentResult<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT pending FROM versions WHERE record_id = ?1 AND version = ?2",
                params![id.to_string(), version as i64],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
            != 0)
    }

    /// 还没推上去的版本数。
    pub fn pending_count(&self) -> AgentResult<u64> {
        let n: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM versions WHERE pending = 1", [], |r| {
                    r.get(0)
                })?;
        Ok(n as u64)
    }

    /// 某个版本已推上服务端。
    pub fn mark_pushed(&self, id: Uuid, version: u64) -> AgentResult<()> {
        self.atomic(|| {
            self.conn.execute(
                "UPDATE versions SET pending = 0 WHERE record_id = ?1 AND version = ?2",
                params![id.to_string(), version as i64],
            )?;
            self.conn.execute(
                "UPDATE records SET seen_max = MAX(seen_max, ?2) WHERE record_id = ?1",
                params![id.to_string(), version as i64],
            )?;
            Ok(())
        })
    }

    /// 取出并删除某条记录还没推上去的版本（处理冲突用），然后重算汇总。
    pub fn take_pending(&mut self, id: Uuid) -> AgentResult<Vec<VersionRow>> {
        self.drain_pending(id)
    }
    pub(crate) fn drain_pending(&self, id: Uuid) -> AgentResult<Vec<VersionRow>> {
        self.atomic(|| {
            let tx = &self.conn;
            let rows = {
                let mut st = tx.prepare(&format!(
                    "SELECT {VERSION_COLS} FROM versions WHERE record_id = ?1 AND pending = 1
                 ORDER BY version"
                ))?;
                let rows = st.query_map([id.to_string()], version_from_row)?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            tx.execute(
                "DELETE FROM versions WHERE record_id = ?1 AND pending = 1",
                [id.to_string()],
            )?;
            recompute_record_tx(tx, id)?;
            Ok(rows)
        })
    }

    pub(crate) fn enqueue_local_links(&self) -> AgentResult<()> {
        for link in self.records_of_kind(RecordKind::ShareLink)? {
            let id = link.record_id;
            if link.latest == 1 && self.meta_get(&format!("local:{id}"))?.is_some() {
                self.conn.execute(
                    "UPDATE versions SET pending=1 WHERE record_id=?1 AND version=1",
                    [id.to_string()],
                )?;
                self.conn.execute(
                    "UPDATE records SET seen_max=0 WHERE record_id=?1",
                    [id.to_string()],
                )?;
            }
        }
        Ok(())
    }

    /// 全部版本标成“还没推上去”、附件标成“还没上传”（`server_connect` 用）。
    /// 墓碑不上传：新服务端从没有过这些条目，本机留着墓碑防它们被重新塞回来。
    pub fn mark_all_pending(&self) -> AgentResult<()> {
        self.conn.execute_batch(
            "UPDATE versions SET pending = 1
               WHERE record_id NOT IN (SELECT record_id FROM records WHERE purged = 1)
               AND kind NOT IN ('group_share','share_invite')
               AND NOT (kind='share_link' AND record_id IN (SELECT record_id FROM records WHERE latest=2));
             UPDATE records SET seen_max = 0 WHERE purged = 0;
             UPDATE blobs SET uploaded = 0;",
        )?;
        Ok(())
    }

    /// 全部版本标成已推送（转回本地模式时用）。
    pub fn clear_pending(&self) -> AgentResult<()> {
        self.conn.execute_batch(
            "UPDATE versions SET pending = 0;
             UPDATE records SET seen_max = latest;",
        )?;
        Ok(())
    }

    /// 把记录变成墓碑：只留第 `keep` 版（清掉它的附件引用、标成已推送），删掉其余版本
    /// （包括还没推上去的），记录标成已彻底删除，再清理没人引用的附件。
    pub(crate) fn purge_record(&self, id: Uuid, keep: u64) -> AgentResult<()> {
        self.atomic(|| {
            let tx = &self.conn;
            let keep_row = self
                .version(id, keep)?
                .ok_or_else(|| AgentError::internal(format!("记录 {id} 缺少第 {keep} 版")))?;
            let blob_ids: Vec<String> = {
                let mut st = tx.prepare("SELECT blob_ids FROM versions WHERE record_id = ?1")?;
                let rows = st.query_map([id.to_string()], |r| r.get::<_, String>(0))?;
                rows.collect::<Result<_, _>>()?
            };
            tx.execute(
                "DELETE FROM versions WHERE record_id = ?1 AND version <> ?2",
                params![id.to_string(), keep as i64],
            )?;
            tx.execute(
                "UPDATE versions SET blob_ids = '[]', pending = 0 WHERE record_id = ?1",
                [id.to_string()],
            )?;
            tx.execute(
                "UPDATE records SET group_id = ?2, latest = ?3, seen_max = MAX(seen_max, ?3),
                 trashed_at = NULL, purged = 1 WHERE record_id = ?1",
                params![id.to_string(), keep_row.group_id.to_string(), keep as i64],
            )?;
            let mut ids: Vec<Uuid> = Vec::new();
            for s in blob_ids {
                for b in serde_json::from_str::<Vec<Uuid>>(&s).unwrap_or_default() {
                    if !ids.contains(&b) {
                        ids.push(b);
                    }
                }
            }
            for b in ids {
                let used: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM versions WHERE blob_ids LIKE ?1",
                    [format!("%{b}%")],
                    |r| r.get(0),
                )?;
                if used == 0 {
                    tx.execute("DELETE FROM blobs WHERE blob_id = ?1", [b.to_string()])?;
                }
            }
            Ok(())
        })
    }

    /// 清空全部记录、附件（恢复备份前用；配置保留）。
    pub fn clear_records(&self) -> AgentResult<()> {
        self.conn
            .execute_batch("DELETE FROM versions; DELETE FROM records; DELETE FROM blobs;")?;
        Ok(())
    }

    // ---------------- 附件 ----------------

    /// 存附件密文（已存在则忽略）。
    pub fn put_blob(&self, id: Uuid, ciphertext: &[u8], uploaded: bool) -> AgentResult<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO blobs (blob_id, ciphertext, uploaded) VALUES (?1, ?2, ?3)",
            params![id.to_string(), ciphertext, uploaded as i64],
        )?;
        Ok(())
    }

    /// 取附件密文。
    pub fn blob(&self, id: Uuid) -> AgentResult<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT ciphertext FROM blobs WHERE blob_id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// 是否有这个附件。
    pub fn has_blob(&self, id: Uuid) -> AgentResult<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM blobs WHERE blob_id = ?1",
            [id.to_string()],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 附件是否已上传。
    pub fn blob_uploaded(&self, id: Uuid) -> AgentResult<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT uploaded FROM blobs WHERE blob_id = ?1",
                [id.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
            != 0)
    }

    /// 标记附件已上传。
    pub fn mark_blob_uploaded(&self, id: Uuid) -> AgentResult<()> {
        self.conn.execute(
            "UPDATE blobs SET uploaded = 1 WHERE blob_id = ?1",
            [id.to_string()],
        )?;
        Ok(())
    }

    pub(crate) fn retry_blob(&self, id: Uuid) -> AgentResult<()> {
        self.conn.execute(
            "UPDATE blobs SET uploaded=0 WHERE blob_id=?1",
            [id.to_string()],
        )?;
        Ok(())
    }
    /// 全部附件编号。
    pub fn blob_ids(&self) -> AgentResult<Vec<Uuid>> {
        let mut st = self
            .conn
            .prepare("SELECT blob_id FROM blobs ORDER BY blob_id")?;
        let rows = st.query_map([], |r| parse_uuid(&r.get::<_, String>(0)?))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn insert_version_tx(tx: &Connection, row: &VersionRow, pending: bool) -> AgentResult<()> {
    tx.execute(
        &format!(
            "INSERT INTO versions ({VERSION_COLS}, pending) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ),
        params![
            row.record_id.to_string(),
            i64::try_from(row.version).map_err(|_|AgentError::invalid("版本超限"))?,
            kind_str(row.kind),
            row.group_id.to_string(),
            row.ciphertext,
            row.trashed as i64,
            row.device_id.map(|d| d.to_string()),
            fmt_time(&row.created_at),
            blob_ids_json(&row.blob_ids),
            pending as i64,
        ],
    )?;
    let existing: Option<RecordRow> = tx
        .query_row(
            &format!("SELECT {RECORD_COLS} FROM records WHERE record_id = ?1"),
            [row.record_id.to_string()],
            record_from_row,
        )
        .optional()?;
    let seen = if pending { 0 } else { row.version };
    match existing {
        None => {
            tx.execute(
                "INSERT INTO records (record_id, kind, group_id, latest, seen_max, trashed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    row.record_id.to_string(),
                    kind_str(row.kind),
                    row.group_id.to_string(),
                    row.version as i64,
                    seen as i64,
                    row.trashed.then(|| fmt_time(&row.created_at)),
                ],
            )?;
        }
        Some(rec) => {
            let seen_max = rec.seen_max.max(seen);
            if row.version >= rec.latest {
                let trashed_at = if row.trashed {
                    Some(rec.trashed_at.unwrap_or(row.created_at))
                } else {
                    None
                };
                tx.execute(
                    "UPDATE records SET group_id = ?2, latest = ?3, seen_max = ?4, trashed_at = ?5
                     WHERE record_id = ?1",
                    params![
                        row.record_id.to_string(),
                        row.group_id.to_string(),
                        row.version as i64,
                        seen_max as i64,
                        trashed_at.as_ref().map(fmt_time),
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE records SET seen_max = ?2 WHERE record_id = ?1",
                    params![row.record_id.to_string(), seen_max as i64],
                )?;
            }
        }
    }
    Ok(())
}

fn recompute_record_tx(tx: &Connection, id: Uuid) -> AgentResult<()> {
    let latest: Option<VersionRow> = tx
        .query_row(
            &format!(
                "SELECT {VERSION_COLS} FROM versions WHERE record_id = ?1
                 ORDER BY version DESC LIMIT 1"
            ),
            [id.to_string()],
            version_from_row,
        )
        .optional()?;
    match latest {
        None => {
            tx.execute("DELETE FROM records WHERE record_id = ?1", [id.to_string()])?;
        }
        Some(v) => {
            let old: Option<Option<String>> = tx
                .query_row(
                    "SELECT trashed_at FROM records WHERE record_id = ?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .optional()?;
            let trashed_at = if v.trashed {
                Some(old.flatten().unwrap_or_else(|| fmt_time(&v.created_at)))
            } else {
                None
            };
            tx.execute(
                "UPDATE records SET group_id = ?2, latest = ?3, trashed_at = ?4 WHERE record_id = ?1",
                params![
                    id.to_string(),
                    v.group_id.to_string(),
                    v.version as i64,
                    trashed_at
                ],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u128, v: u64, trashed: bool) -> VersionRow {
        VersionRow {
            record_id: Uuid::from_u128(id),
            version: v,
            kind: RecordKind::Item,
            group_id: Uuid::from_u128(9),
            ciphertext: vec![v as u8; 4],
            trashed,
            device_id: Some(Uuid::from_u128(5)),
            created_at: format!("2026-12-14T08:00:0{v}Z").parse().unwrap(),
            blob_ids: vec![],
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuse_linked_vault_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        crate::sys::create_private_dir(&home).unwrap();
        let other = dir.path().join("other");
        std::fs::write(&other, b"unchanged").unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = home.join(format!("vault.db{suffix}"));
            std::os::unix::fs::symlink(&other, &sidecar).unwrap();
            assert!(Store::open(&home.join("vault.db")).is_err());
            assert!(std::fs::read(&other).unwrap() == b"unchanged");
            std::fs::remove_file(sidecar).unwrap();
        }
    }

    #[test]
    fn versions_and_summary() {
        let mut s = Store::open_in_memory().unwrap();
        s.insert_version(&row(1, 1, false), false).unwrap();
        s.insert_version(&row(1, 2, true), false).unwrap();
        let r = s.record(Uuid::from_u128(1)).unwrap().unwrap();
        assert_eq!((r.latest, r.seen_max), (2, 2));
        assert!(r.trashed_at.is_some());
        assert!(s.insert_version(&row(1, 2, false), false).is_err());
        assert_eq!(s.versions(Uuid::from_u128(1)).unwrap().len(), 2);
        assert_eq!(s.latest(Uuid::from_u128(1)).unwrap().unwrap().version, 2);
        s.insert_version(&row(1, 3, false), true).unwrap();
        let r = s.record(Uuid::from_u128(1)).unwrap().unwrap();
        assert_eq!((r.latest, r.seen_max, r.trashed_at), (3, 2, None));
        assert_eq!(s.pending_count().unwrap(), 1);
        let taken = s.take_pending(Uuid::from_u128(1)).unwrap();
        assert_eq!(taken.len(), 1);
        let r = s.record(Uuid::from_u128(1)).unwrap().unwrap();
        assert_eq!(r.latest, 2);
        assert!(r.trashed_at.is_some());
    }

    #[test]
    fn purge_keeps_tombstone_and_cleans_orphan_blobs() {
        let mut s = Store::open_in_memory().unwrap();
        let b = Uuid::from_u128(100);
        let mut r1 = row(1, 1, false);
        r1.blob_ids = vec![b];
        let mut r2 = row(2, 1, false);
        r2.blob_ids = vec![b];
        s.insert_version(&r1, false).unwrap();
        s.insert_version(&row(1, 2, true), false).unwrap();
        s.insert_version(&row(1, 3, true), true).unwrap();
        s.insert_version(&r2, false).unwrap();
        s.put_blob(b, b"ct", false).unwrap();
        assert!(s.has_items().unwrap());
        s.purge_record(Uuid::from_u128(1), 2).unwrap();
        assert!(s.has_blob(b).unwrap(), "别的记录还在用");
        let r = s.record(Uuid::from_u128(1)).unwrap().unwrap();
        assert!(r.purged);
        assert_eq!((r.latest, r.seen_max, r.trashed_at), (2, 2, None));
        let left = s.versions(Uuid::from_u128(1)).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].version, 2);
        assert_eq!(s.pending_count().unwrap(), 0, "没推上去的版本也删掉");
        s.purge_record(Uuid::from_u128(2), 1).unwrap();
        assert!(!s.has_blob(b).unwrap());
        assert!(s.versions(Uuid::from_u128(2)).unwrap()[0]
            .blob_ids
            .is_empty());
        assert!(!s.has_items().unwrap(), "只剩墓碑算空库");
        assert!(s.purge_record(Uuid::from_u128(3), 1).is_err());
        // 连接新服务端时墓碑不上传
        s.mark_all_pending().unwrap();
        assert_eq!(s.pending_count().unwrap(), 0);
        assert_eq!(s.record(Uuid::from_u128(1)).unwrap().unwrap().seen_max, 2);
    }

    #[test]
    fn schema_version_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home/vault.db");
        let s = Store::open(&path).unwrap();
        assert_eq!(s.meta_json::<u64>("schema_version").unwrap(), Some(1));
        s.meta_set("schema_version", "0").unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.meta_json::<u64>("schema_version").unwrap(), Some(1));
        s.meta_set("schema_version", "2").unwrap();
        s.conn.execute_batch("DROP TABLE records;").unwrap();
        drop(s);
        assert!(newer_vault(&path));
        let err = Store::open(&path).err().unwrap();
        assert!(err
            .to_string()
            .contains("这个密码库是新版本程序写的，请安装最新版本的 1e9-PassWord"));
        let conn = Connection::open(&path).unwrap();
        assert!(!conn.table_exists(None, "records").unwrap());
        conn.execute(
            "UPDATE meta SET value='invalid' WHERE key='schema_version'",
            [],
        )
        .unwrap();
        assert!(Store::open(&path).is_err());
    }

    #[test]
    fn old_vault_gets_purged_column() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        crate::sys::create_private_dir(&home).unwrap();
        let path = home.join("vault.db");
        #[cfg(unix)]
        crate::sys::private_file(&path, true).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE records (record_id TEXT PRIMARY KEY, kind TEXT NOT NULL,
                 group_id TEXT NOT NULL, latest INTEGER NOT NULL, seen_max INTEGER NOT NULL,
                 trashed_at TEXT);
                 INSERT INTO records VALUES ('00000000-0000-0000-0000-000000000001', 'item',
                 '00000000-0000-0000-0000-000000000009', 1, 1, NULL);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.meta_json::<u64>("schema_version").unwrap(), Some(1));
        assert!(!s.record(Uuid::from_u128(1)).unwrap().unwrap().purged);
        drop(s);
        Store::open(&path).unwrap();
    }

    #[test]
    fn meta() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.meta_get("x").unwrap(), None);
        s.meta_set("x", "1").unwrap();
        s.meta_set("x", "2").unwrap();
        assert_eq!(s.meta_get("x").unwrap().as_deref(), Some("2"));
        s.meta_del("x").unwrap();
        assert_eq!(s.meta_get("x").unwrap(), None);
    }
}
