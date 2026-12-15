//! 剪贴板安全写入与 30 秒定时自动清除。
//!
//! - 机密写入时在 Windows 上标记排除剪贴板历史（`Win+V`）与云剪贴板同步，
//!   在 Linux 上启用 `exclude_from_history()`（`x-kde-passwordManagerHint=secret`）；
//! - 后台线程 30 秒后核对当前剪贴板内容的 SHA-256 摘要，仅当用户期间没有复制其他新内容时才清空；
//! - 所有函数与错误消息中绝不打印被复制的明文内容。

use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use zeroize::Zeroizing;

/// 剪贴板写入后端抽象（生产用操作系统剪贴板，单元测试用内存假剪贴板，不污染本机真实剪贴板）。
pub trait ClipboardBackend: Send + Sync + 'static {
    /// 写入文本；`secret = true` 时启用排除系统剪贴板历史标记。
    fn write_text(&self, text: &str, secret: bool) -> Result<(), String>;
    /// 读取当前文本（仅用于计算 SHA-256 比对是否仍是上次写入的密钥）。
    fn read_text(&self) -> Result<Zeroizing<String>, String>;
    /// 清空剪贴板。
    fn clear(&self) -> Result<(), String>;
}

/// 真实系统剪贴板实现（基于 `arboard`）。
///
/// 整个进程只保留一个 `arboard::Clipboard` 并一直持有：Linux X11 下剪贴板内容由写入方进程
/// 负责提供，`arboard::Clipboard` 被丢弃时会把内容交给剪贴板管理器（进历史）或直接丢失，
/// 所以不能每次复制都新建、用完就丢。
#[derive(Default)]
pub struct OsClipboardBackend {
    inner: Mutex<Option<arboard::Clipboard>>,
}

impl OsClipboardBackend {
    fn with_clipboard<T>(
        &self,
        f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            *guard =
                Some(arboard::Clipboard::new().map_err(|e| format!("无法访问系统剪贴板：{e}"))?);
        }
        let cb = guard
            .as_mut()
            .ok_or_else(|| "无法访问系统剪贴板".to_string())?;
        f(cb)
    }
}

impl ClipboardBackend for OsClipboardBackend {
    fn write_text(&self, text: &str, secret: bool) -> Result<(), String> {
        self.with_clipboard(|cb| write_with(cb, text, secret))
    }

    fn read_text(&self) -> Result<Zeroizing<String>, String> {
        self.with_clipboard(|cb| {
            cb.get_text()
                .map(Zeroizing::new)
                .map_err(|e| format!("读取剪贴板失败：{e}"))
        })
    }

    fn clear(&self) -> Result<(), String> {
        self.with_clipboard(|cb| cb.clear().map_err(|e| format!("清空剪贴板失败：{e}")))
    }
}

fn write_with(cb: &mut arboard::Clipboard, text: &str, secret: bool) -> Result<(), String> {
    {
        if secret {
            #[cfg(windows)]
            {
                use arboard::SetExtWindows;
                cb.set()
                    .exclude_from_history()
                    .exclude_from_cloud()
                    .exclude_from_monitoring()
                    .text(text.to_owned())
                    .map_err(|e| format!("写入剪贴板失败：{e}"))?;
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            {
                use arboard::SetExtLinux;
                cb.set()
                    .exclude_from_history()
                    .text(text.to_owned())
                    .map_err(|e| format!("写入剪贴板失败：{e}"))?;
                return Ok(());
            }
        }
        cb.set_text(text.to_owned())
            .map_err(|e| format!("写入剪贴板失败：{e}"))
    }
}

fn sha256_digest(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

/// 带代数序号与哈希校验的 30 秒自动清空守护器。
pub struct ClipboardGuard<B: ClipboardBackend = OsClipboardBackend> {
    backend: Arc<B>,
    generation: Arc<AtomicU64>,
    last_secret_hash: Arc<Mutex<Option<[u8; 32]>>>,
}

impl Default for ClipboardGuard<OsClipboardBackend> {
    fn default() -> Self {
        Self::new(OsClipboardBackend::default())
    }
}

impl<B: ClipboardBackend> ClipboardGuard<B> {
    /// 创建守护器。
    pub fn new(backend: B) -> Self {
        Self {
            backend: Arc::new(backend),
            generation: Arc::new(AtomicU64::new(0)),
            last_secret_hash: Arc::new(Mutex::new(None)),
        }
    }

    /// 复制普通非机密文本（如 `pw://` 引用、网址），不启用 30 秒清空。
    pub fn copy_plain(&self, text: &str) -> Result<(), String> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        *self
            .last_secret_hash
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        self.backend.write_text(text, false)
    }

    /// 复制机密文本并在 `clear_after` 后自动清空（若剪贴板期间未被用户改成别的内容）。
    pub fn copy_secret(&self, secret_text: &str, clear_after: Duration) -> Result<(), String> {
        let digest = sha256_digest(secret_text);
        self.backend.write_text(secret_text, true)?;

        let gen_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self
            .last_secret_hash
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(digest);

        let backend = Arc::clone(&self.backend);
        let gen_ref = Arc::clone(&self.generation);
        let hash_ref = Arc::clone(&self.last_secret_hash);

        std::thread::spawn(move || {
            std::thread::sleep(clear_after);
            if gen_ref.load(Ordering::SeqCst) != gen_id {
                return;
            }
            let expected = *hash_ref.lock().unwrap_or_else(|p| p.into_inner());
            if expected != Some(digest) {
                return;
            }
            if let Ok(current) = backend.read_text() {
                if sha256_digest(&current) == digest {
                    let _ = backend.clear();
                }
            }
            let mut lock = hash_ref.lock().unwrap_or_else(|p| p.into_inner());
            if *lock == Some(digest) {
                *lock = None;
            }
        });

        Ok(())
    }

    /// 程序退出前调用：还没到 30 秒的机密若仍在剪贴板上就立即清除（用户已换成别的内容则不动）。
    pub fn clear_pending_now(&self) {
        let pending = self
            .last_secret_hash
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(digest) = pending else { return };
        // 作废所有还在等待的定时清除
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(current) = self.backend.read_text() {
            if sha256_digest(&current) == digest {
                let _ = self.backend.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemoryClipboard {
        state: Mutex<(String, bool)>,
    }

    impl ClipboardBackend for MemoryClipboard {
        fn write_text(&self, text: &str, secret: bool) -> Result<(), String> {
            *self.state.lock().unwrap() = (text.to_string(), secret);
            Ok(())
        }

        fn read_text(&self) -> Result<Zeroizing<String>, String> {
            Ok(Zeroizing::new(self.state.lock().unwrap().0.clone()))
        }

        fn clear(&self) -> Result<(), String> {
            *self.state.lock().unwrap() = (String::new(), false);
            Ok(())
        }
    }

    #[test]
    fn secret_is_marked_excluded_and_auto_cleared_if_unchanged() {
        let guard = ClipboardGuard::new(MemoryClipboard::default());
        guard
            .copy_secret("FakeSecretValue_123!", Duration::from_millis(60))
            .unwrap();
        {
            let st = guard.backend.state.lock().unwrap();
            assert_eq!(st.0, "FakeSecretValue_123!");
            assert!(st.1, "机密复制必须启用排除历史标记");
        }
        std::thread::sleep(Duration::from_millis(130));
        assert_eq!(guard.backend.state.lock().unwrap().0, "");
    }

    #[test]
    fn user_copied_other_text_is_not_overwritten_by_stale_timer() {
        let guard = ClipboardGuard::new(MemoryClipboard::default());
        guard
            .copy_secret("FakeSecretValue_123!", Duration::from_millis(80))
            .unwrap();
        // 用户紧接着在别处复制了普通文本
        guard
            .backend
            .write_text("user-unrelated-note", false)
            .unwrap();
        std::thread::sleep(Duration::from_millis(140));
        assert_eq!(guard.backend.state.lock().unwrap().0, "user-unrelated-note");
    }

    #[test]
    fn pending_secret_is_cleared_on_exit_but_user_content_is_kept() {
        let guard = ClipboardGuard::new(MemoryClipboard::default());
        guard
            .copy_secret("FakeSecretValue_123!", Duration::from_secs(30))
            .unwrap();
        guard.clear_pending_now();
        assert_eq!(guard.backend.state.lock().unwrap().0, "");

        guard
            .copy_secret("FakeSecretValue_456!", Duration::from_secs(30))
            .unwrap();
        guard
            .backend
            .write_text("user-unrelated-note", false)
            .unwrap();
        guard.clear_pending_now();
        assert_eq!(guard.backend.state.lock().unwrap().0, "user-unrelated-note");
        // 没有待清除的机密时什么也不做
        guard.clear_pending_now();
        assert_eq!(guard.backend.state.lock().unwrap().0, "user-unrelated-note");
    }
}
