//! 可注入的时钟。生产用 [`SystemClock`]，测试用 [`ManualClock`]。

use chrono::{DateTime, Duration, Utc};
use std::sync::Mutex;

/// 时钟。
pub trait Clock: Send + Sync {
    /// 当前 UTC 时间。
    fn now(&self) -> DateTime<Utc>;

    /// 当前 Unix 时间（秒）。早于 1970 年时返回 0。
    fn unix_secs(&self) -> u64 {
        u64::try_from(self.now().timestamp()).unwrap_or(0)
    }
}

/// 系统时钟。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// 手动拨的时钟，测试用。
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    /// 从指定时间开始。
    pub fn new(start: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    /// 从 Unix 秒数开始。
    pub fn from_unix(secs: i64) -> Self {
        Self::new(DateTime::from_timestamp(secs, 0).unwrap_or_default())
    }

    /// 设置时间。
    pub fn set(&self, t: DateTime<Utc>) {
        *self.lock() = t;
    }

    /// 往后拨。
    pub fn advance(&self, d: Duration) {
        let mut g = self.lock();
        *g += d;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DateTime<Utc>> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.lock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_advances() {
        let c = ManualClock::from_unix(1000);
        assert_eq!(c.unix_secs(), 1000);
        c.advance(Duration::seconds(30));
        assert_eq!(c.unix_secs(), 1030);
        assert!(SystemClock.unix_secs() > 1_700_000_000);
    }
}
