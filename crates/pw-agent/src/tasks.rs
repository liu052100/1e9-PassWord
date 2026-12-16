//! 后台例行任务：本地模式回收站 30 天清理（每小时）、自动备份（有修改时最多每小时一次）、
//! 同步模式定期同步（有修改时尽快推）。

use std::sync::Arc;

use pw_core::chrono::Duration;
use pw_core::record::{key_record_id, purge_due, RecordKind};
use pw_proto::local::Mode;

use crate::agent::{lock, meta, Agent};
use crate::error::AgentResult;

/// 回收站清理间隔（小时）。
pub const SWEEP_INTERVAL_HOURS: i64 = 1;

impl Agent {
    /// 起后台循环（`run_agent` 调用）。
    pub fn spawn_background(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(self.cfg.tick_interval) => {}
                    _ = self.notify.notified() => {
                        // 有修改：稍等一会儿把连续修改攒在一起
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
                self.tick().await;
            }
        })
    }

    /// 例行检查一次（测试里手动调用）。
    pub async fn tick(&self) {
        if let Ok(mut j) = self.join.try_lock() {
            if j.as_ref()
                .and_then(|s| s.expires_at)
                .is_some_and(|t| self.now() >= t)
            {
                *j = None;
            }
        }
        if let Err(e) = self.sweep_trash() {
            tracing::warn!("回收站清理失败：{e}");
        }
        if let Err(e) = self.maybe_backup(false) {
            tracing::warn!("自动备份失败：{e}");
        }
        if self.is_unlocked() {
            if let Ok(_guard) = self.share_gate.try_lock() {
                let _ = self.joins().await;
            }
            if self.mode() == Some(Mode::Sync) && self.sync_due() {
                let _guard = self.sync_gate.lock().await;
                if self.is_unlocked() {
                    let _ = self.sync_guarded(true).await;
                }
            }
            self.sync_members(true).await;
        }
    }

    fn sync_due(&self) -> bool {
        let store = lock(&self.store);
        if store.pending_count().unwrap_or(0) > 0 {
            return true;
        }
        let last = store.meta_time(meta::LAST_SYNC).ok().flatten();
        let interval = Duration::from_std(self.cfg.sync_interval).unwrap_or(Duration::seconds(30));
        last.is_none_or(|t| self.now() - t >= interval)
    }

    /// 本地模式：每小时一次，彻底删除在回收站里满 30 天的条目（连同钥匙记录和没人用的附件），
    /// 最后一版留作墓碑，和服务端的自动清理一致。
    /// 返回删掉的条目数。锁定时也能做（只删密文）。
    pub fn sweep_trash(&self) -> AgentResult<u32> {
        if self.mode() != Some(Mode::Local) {
            return Ok(0);
        }
        let now = self.now();
        let mut st = lock(&self.state);
        let store = lock(&self.store);
        if store.meta_get(meta::MODE)?.as_deref() != Some("local") {
            return Ok(0);
        }
        if let Some(last) = store.meta_time(meta::LAST_SWEEP)? {
            if now - last < Duration::hours(SWEEP_INTERVAL_HOURS) {
                return Ok(0);
            }
        }
        let mut n = 0;
        for rec in store.records_of_kind(RecordKind::Item)? {
            let Some(t) = rec.trashed_at else { continue };
            if rec.purged || !purge_due(t, now) {
                continue;
            }
            // 和服务端一样：最后那一版（在回收站里）留作墓碑，其余版本和附件删掉。
            store.atomic(|| {
                store.purge_record(rec.record_id, rec.latest)?;
                let key = key_record_id(rec.record_id);
                if let Some(k) = store.record(key)? {
                    store.purge_record(key, k.latest)?;
                }
                store.meta_set_time(meta::CHANGED, now)
            })?;
            if let Some(u) = st.as_mut() {
                u.items.remove(&rec.record_id);
                u.revision = Arc::new(());
            }
            n += 1;
        }
        store.meta_set_time(meta::LAST_SWEEP, now)?;
        if n > 0 {
            tracing::info!("回收站清理：彻底删除 {n} 个条目");
        }
        Ok(n)
    }
}
