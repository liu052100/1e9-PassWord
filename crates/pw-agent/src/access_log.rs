//! 访问日志（文档 §4.5）：单独的 SQLite 文件，只存元数据，**绝不记录值**。
//!
//! 每条：时间、渠道、调用方进程号与程序路径（agent 自己取的）、动作、条目、字段编号、结果、补充说明。

use std::collections::HashMap;
use std::path::Path;

use pw_core::chrono::{DateTime, Utc};
use pw_core::uuid::Uuid;
use pw_proto::local::{Channel, LogAction, LogEntry, LogOutcome, LogRequest};
use rusqlite::{params, Connection};

use crate::error::{AgentError, AgentResult};

/// 默认返回条数。
pub const DEFAULT_LIMIT: u32 = 100;
/// 最多返回条数。
pub const MAX_LIMIT: u32 = 10_000;

/// 访问日志库。
pub struct AccessLog {
    conn: Connection,
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
CREATE TABLE IF NOT EXISTS access_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time TEXT NOT NULL,
    channel TEXT NOT NULL,
    pid INTEGER,
    exe_path TEXT,
    action TEXT NOT NULL,
    item_id TEXT,
    item_title TEXT,
    field_ids TEXT NOT NULL,
    outcome TEXT NOT NULL,
    detail TEXT
);
CREATE INDEX IF NOT EXISTS access_log_time ON access_log(time);
CREATE INDEX IF NOT EXISTS access_log_item ON access_log(item_id);
"#;

fn enum_str<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn enum_parse<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

fn fmt_time(t: &DateTime<Utc>) -> String {
    // 固定宽度（微秒），保证按字符串排序 = 按时间排序
    t.to_rfc3339_opts(pw_core::chrono::SecondsFormat::Micros, true)
}

impl AccessLog {
    /// 打开（不存在就建）。
    pub fn open(path: &Path) -> AgentResult<Self> {
        if let Some(dir) = path.parent() {
            crate::sys::create_private_dir(dir).map_err(|e| AgentError::io("建数据目录", e))?;
        }
        #[cfg(unix)]
        crate::sys::private_file(path, true).map_err(|e| AgentError::io("保护数据库", e))?;
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// 内存库（测试用）。
    pub fn open_in_memory() -> AgentResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// 记一条。
    pub fn append(&self, e: &LogEntry) -> AgentResult<()> {
        self.conn.execute(
            "INSERT INTO access_log (time, channel, pid, exe_path, action, item_id, item_title,
                                     field_ids, outcome, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                fmt_time(&e.time),
                enum_str(&e.channel),
                e.pid.map(i64::from),
                e.exe_path,
                enum_str(&e.action),
                e.item_id.map(|i| i.to_string()),
                e.item_title,
                serde_json::to_string(&e.field_ids).unwrap_or_else(|_| "[]".into()),
                enum_str(&e.outcome),
                e.detail,
            ],
        )?;
        Ok(())
    }

    /// 这些条目上次被填充或复制的时间（只算成功的；没用过的不在结果里）。
    pub fn last_used(&self, items: &[Uuid]) -> AgentResult<HashMap<Uuid, DateTime<Utc>>> {
        // 每切换一次网页就查一次，合成一条语句
        let marks = vec!["?"; items.len()].join(",");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT item_id, MAX(time) FROM access_log
             WHERE action = ? AND outcome IN (?, ?) AND detail IN ('fill', 'copy')
               AND item_id IN ({marks}) GROUP BY item_id"
        ))?;
        let fixed = [
            enum_str(&LogAction::Read),
            enum_str(&LogOutcome::Allowed),
            enum_str(&LogOutcome::Confirmed),
        ];
        let args = fixed.into_iter().chain(items.iter().map(Uuid::to_string));
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, time) = row?;
            if let (Ok(id), Ok(time)) = (id.parse(), time.parse()) {
                out.insert(id, time);
            }
        }
        Ok(out)
    }

    /// 查询（新的在前）。
    pub fn query(&self, q: &LogRequest) -> AgentResult<Vec<LogEntry>> {
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let mut sql = String::from(
            "SELECT time, channel, pid, exe_path, action, item_id, item_title, field_ids, outcome,
                    detail FROM access_log WHERE 1 = 1",
        );
        let mut args: Vec<String> = Vec::new();
        if let Some(since) = &q.since {
            args.push(fmt_time(since));
            sql.push_str(&format!(" AND time >= ?{}", args.len()));
        }
        if let Some(id) = &q.item_id {
            args.push(id.to_string());
            sql.push_str(&format!(" AND item_id = ?{}", args.len()));
        }
        sql.push_str(&format!(" ORDER BY time DESC, id DESC LIMIT {limit}"));
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (time, channel, pid, exe, action, item, title, fields, outcome, detail) = row?;
            let (Ok(time), Some(channel), Some(action), Some(outcome)) = (
                time.parse::<DateTime<Utc>>(),
                enum_parse::<Channel>(&channel),
                enum_parse::<LogAction>(&action),
                enum_parse::<LogOutcome>(&outcome),
            ) else {
                continue;
            };
            out.push(LogEntry {
                time,
                channel,
                pid: pid.map(|p| p as u32),
                exe_path: exe,
                action,
                item_id: item.and_then(|s| Uuid::parse_str(&s).ok()),
                item_title: title,
                field_ids: serde_json::from_str(&fields).unwrap_or_default(),
                outcome,
                detail,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(sec: u32, item: Option<Uuid>, outcome: LogOutcome) -> LogEntry {
        LogEntry {
            time: format!("2026-12-14T08:00:{sec:02}Z").parse().unwrap(),
            channel: Channel::Cli,
            pid: Some(7),
            exe_path: Some("pw".into()),
            action: LogAction::Read,
            item_id: item,
            item_title: Some("GitHub".into()),
            field_ids: vec!["f_1".into()],
            outcome,
            detail: Some("display".into()),
        }
    }

    #[test]
    fn append_and_query() {
        let log = AccessLog::open_in_memory().unwrap();
        let a = Uuid::from_u128(1);
        log.append(&entry(1, Some(a), LogOutcome::Allowed)).unwrap();
        log.append(&entry(2, None, LogOutcome::Denied)).unwrap();
        log.append(&entry(3, Some(a), LogOutcome::Confirmed))
            .unwrap();
        let all = log.query(&LogRequest::default()).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].outcome, LogOutcome::Confirmed);
        let only_a = log
            .query(&LogRequest {
                item_id: Some(a),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(only_a.len(), 2);
        let since = log
            .query(&LogRequest {
                since: Some("2026-12-14T08:00:02Z".parse().unwrap()),
                limit: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0].time.timestamp() % 60, 3);
        assert_eq!(all[2], entry(1, Some(a), LogOutcome::Allowed));
    }
}
