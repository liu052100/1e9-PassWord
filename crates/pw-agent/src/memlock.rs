//! 尽力把钥匙锁在物理内存里（不被换出到页面文件 / swap）。
//!
//! [`Locked<T>`] 把值放进 `Box`（地址固定），并锁住它所在的内存页。多个值可能共用一页，
//! 所以按页计数：第一个用到某页时锁、最后一个离开时解锁。锁失败只记一次警告，不影响使用。
//! 值本身的擦除靠 `T` 自己的 `ZeroizeOnDrop`。

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::sys;

static PAGES: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
static WARNED: AtomicBool = AtomicBool::new(false);

fn pages() -> std::sync::MutexGuard<'static, HashMap<usize, usize>> {
    PAGES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn page_range(addr: usize, len: usize) -> impl Iterator<Item = usize> {
    let ps = sys::page_size();
    let first = addr / ps * ps;
    let last = (addr + len.max(1) - 1) / ps * ps;
    (first..=last).step_by(ps)
}

pub(crate) fn lock_region(addr: usize, len: usize) {
    let ps = sys::page_size();
    let mut map = pages();
    for page in page_range(addr, len) {
        let n = map.entry(page).or_insert(0);
        if *n == 0 && !sys::mem_lock(page as *const u8, ps) && !WARNED.swap(true, Ordering::Relaxed)
        {
            tracing::warn!("无法锁定内存页（钥匙可能被换出到磁盘），继续运行");
        }
        *n += 1;
    }
}

pub(crate) fn unlock_region(addr: usize, len: usize) {
    let ps = sys::page_size();
    let mut map = pages();
    for page in page_range(addr, len) {
        if let Some(n) = map.get_mut(&page) {
            *n -= 1;
            if *n == 0 {
                map.remove(&page);
                sys::mem_unlock(page as *const u8, ps);
            }
        }
    }
}

/// 放在锁住的内存页里的值。
pub struct Locked<T> {
    inner: Option<Box<T>>,
}

impl<T> Locked<T> {
    /// 放进去并锁页。
    pub fn new(v: T) -> Self {
        let b = Box::new(v);
        let addr = &*b as *const T as usize;
        lock_region(addr, std::mem::size_of::<T>());
        Self { inner: Some(b) }
    }
}

impl<T> Deref for Locked<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.inner.as_ref().expect("Locked 已释放")
    }
}

impl<T> Drop for Locked<T> {
    fn drop(&mut self) {
        if let Some(b) = self.inner.take() {
            let addr = &*b as *const T as usize;
            // 先丢掉值（触发擦除），再解锁页
            drop(b);
            unlock_region(addr, std::mem::size_of::<T>());
        }
    }
}

impl<T> std::fmt::Debug for Locked<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Locked(***)")
    }
}

#[cfg(test)]
pub(crate) fn tracked(bytes: &[u8]) -> bool {
    page_range(bytes.as_ptr() as usize, bytes.len()).all(|page| pages().contains_key(&page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refcounts_pages() {
        let a = Locked::new([1u8; 32]);
        let b = Locked::new([2u8; 32]);
        assert_eq!(a[0], 1);
        assert_eq!(b[0], 2);
        let page = (&*a as *const _ as usize) / sys::page_size() * sys::page_size();
        assert!(pages().get(&page).copied().unwrap_or(0) >= 1);
        drop(a);
        drop(b);
        assert!(format!("{:?}", Locked::new(5u8)).contains("***"));
    }
}
