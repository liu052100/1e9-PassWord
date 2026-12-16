//! Windows 安装程序的收尾和卸载步骤（隐藏命令 `pw installer finish|remove`）。
//!
//! 由 NSIS 钩子（deploy/windows/hooks.nsh）调用，代替原来的 PowerShell 脚本，每次安装省下几秒。
//! 安装前钩子只把旧 `pw.exe` 改名让位；`finish` 由刚写好的新 `pw.exe` 运行：
//! 核对版本、换掉旧的后台代理、登记自启、浏览器原生主机和 PATH，再在后台启动新代理。
//! `remove` 在卸载前撤销这些登记。错误信息用英文：NSIS 按 ANSI 读取输出，中文会乱码。

use crate::error::{CliError, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ};
use winreg::{RegKey, RegValue};

const BROWSERS: [&str; 2] = [r"Software\Google\Chrome", r"Software\Microsoft\Edge"];
const NATIVE_HOST: &str = r"NativeMessagingHosts\uno.1e9.pw";
const MANIFEST: &str = "uno.1e9.pw.json";
const ENVIRONMENT: &str = "Environment";
/// 记下安装程序往 PATH 里加过哪个目录，卸载时只删自己加的。
const MARKER: &str = r"Software\1e9pw-installer";
const OLD_PREFIX: &str = "pw.exe.old-";

/// `pw installer finish --expect-version X`
pub fn finish(expect_version: &str) -> Result<()> {
    let mine = env!("CARGO_PKG_VERSION");
    if expect_version != mine {
        return Err(fail(format!(
            "pw.exe is version {mine}, expected {expect_version}. Close all pw programs and run the installer again."
        )));
    }
    let exe = std::env::current_exe()?;
    let dir = install_dir(&exe)?;
    let rt = crate::runtime();
    rt.block_on(stop_agent(&exe, Some(mine)))?;
    crate::agent_cmd::autostart(crate::cli::AgentAction::InstallAutostart)?;
    let reg = Registry::current_user();
    reg.register_native_hosts(&dir)?;
    reg.add_to_path(&dir)?;
    remove_old_binaries(&dir);
    if rt
        .block_on(probe(&crate::client::channel_address()))
        .is_none()
    {
        if let Err(e) = rt.block_on(crate::agent_cmd::spawn_detached()) {
            eprintln!("warning: could not start pw agent ({e}). Run pw agent --detach to retry.");
        }
    }
    Ok(())
}

/// `pw installer remove`（卸载前）
pub fn remove() -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = install_dir(&exe)?;
    crate::runtime().block_on(stop_agent(&exe, None))?;
    crate::agent_cmd::autostart(crate::cli::AgentAction::UninstallAutostart)?;
    let reg = Registry::current_user();
    reg.unregister_native_hosts(&dir)?;
    reg.remove_from_path(&dir)?;
    remove_old_binaries(&dir);
    Ok(())
}

fn fail(message: String) -> CliError {
    CliError::Other(message)
}

fn install_dir(exe: &Path) -> Result<PathBuf> {
    let dir = exe
        .parent()
        .ok_or_else(|| fail("cannot locate the install directory".into()))?;
    let text = dir.to_string_lossy();
    if text.is_empty() || text.contains(';') {
        return Err(fail(format!("invalid install directory {text}")));
    }
    Ok(dir.to_path_buf())
}

/// 删掉不再被占用的旧 pw.exe（仍在运行的 pw mcp 等占着的留到下次）。
fn remove_old_binaries(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(OLD_PREFIX)
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---------- 后台代理 ----------

/// 连上本机通道，拿到占着它的进程号和它报告的版本；没有代理在跑时返回 None。
async fn probe(addr: &str) -> Option<(u32, Option<String>)> {
    use std::os::windows::io::AsRawHandle;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let stream = loop {
        match pw_agent::ipc::connect_stream(addr).await {
            Ok(s) => break s,
            // 所有实例都忙：稍等再试
            Err(e) if e.raw_os_error() == Some(231) && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(_) => return None,
        }
    };
    let pid = pipe_server_pid(stream.as_raw_handle())?;
    let version = tokio::time::timeout(
        Duration::from_secs(3),
        crate::client::AgentClient::handshake(Box::new(stream), pw_proto::local::Channel::Cli),
    )
    .await
    .ok()
    .and_then(|r| r.ok())
    .map(|c| c.hello.agent_version.clone());
    Some((pid, version))
}

/// 停掉本安装目录里旧版本的代理（`keep` 为 None 时不论版本都停）。
/// 别处的代理（开发版等）不动，只提示。
async fn stop_agent(exe: &Path, keep: Option<&str>) -> Result<()> {
    let addr = crate::client::channel_address();
    for _ in 0..5 {
        let Some((pid, version)) = probe(&addr).await else {
            return Ok(());
        };
        if keep.is_some() && version.as_deref() == keep {
            return Ok(());
        }
        let image = process::image_path(pid)?;
        if !same_install(&image, exe) {
            eprintln!(
                "warning: the running pw agent is from {} and was left running.",
                image.display()
            );
            return Ok(());
        }
        process::terminate(pid, Duration::from_secs(5))?;
        // 管道要等进程完全退出才消失
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(fail(
        "the running pw agent could not be stopped. End pw.exe in Task Manager, then run the installer again.".into(),
    ))
}

/// 代理是否来自这个安装目录：包括已被改名让位的旧文件（改名后进程仍报告原来的路径，这里两种都认）。
fn same_install(image: &Path, exe: &Path) -> bool {
    let image = image.to_string_lossy().to_lowercase();
    let exe = exe.to_string_lossy().to_lowercase();
    image == exe || image.starts_with(&format!("{exe}.old-"))
}

fn pipe_server_pid(handle: std::os::windows::io::RawHandle) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: 句柄来自仍然存活的管道连接，只读取服务端进程号。
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId(handle as _, &mut pid)
    };
    (ok != 0).then_some(pid)
}

#[allow(unsafe_code)]
mod process {
    use super::{fail, Result};
    use std::path::PathBuf;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: 句柄由 OpenProcess 打开，只关闭一次。
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(pid: u32, access: u32) -> Result<Handle> {
        // SAFETY: 只按进程号打开句柄，失败返回空句柄。
        let h = unsafe { OpenProcess(access, 0, pid) };
        if h.is_null() {
            return Err(fail(format!(
                "cannot open pw agent process {pid}: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(Handle(h))
    }

    pub fn image_path(pid: u32) -> Result<PathBuf> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: 缓冲区长度通过 len 传入，系统写入后更新 len。
        let ok = unsafe {
            QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        if ok == 0 {
            return Err(fail(format!(
                "cannot read pw agent path: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }

    pub fn terminate(pid: u32, wait: Duration) -> Result<()> {
        let h = open(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)?;
        // SAFETY: 句柄带结束和等待权限；进程已退出时 TerminateProcess 失败但等待立即返回。
        unsafe {
            TerminateProcess(h.0, 1);
            if WaitForSingleObject(h.0, wait.as_millis() as u32) != WAIT_OBJECT_0 {
                return Err(fail(format!("pw agent process {pid} did not exit")));
            }
        }
        Ok(())
    }
}

// ---------- 注册表 ----------

/// 安装程序在 HKCU 下改的几处注册表。测试把它们挪进一个临时子键，不碰真实设置。
struct Registry {
    hkcu: RegKey,
    base: String,
}

impl Registry {
    fn current_user() -> Self {
        Self {
            hkcu: RegKey::predef(HKEY_CURRENT_USER),
            base: String::new(),
        }
    }

    fn key(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn register_native_hosts(&self, dir: &Path) -> Result<()> {
        let manifest = dir.join(MANIFEST).to_string_lossy().into_owned();
        for browser in BROWSERS {
            let (key, _) = self
                .hkcu
                .create_subkey(self.key(&format!(r"{browser}\{NATIVE_HOST}")))?;
            key.set_value("", &manifest)?;
        }
        Ok(())
    }

    /// 只删指向本安装目录清单的登记。
    fn unregister_native_hosts(&self, dir: &Path) -> Result<()> {
        let manifest = dir.join(MANIFEST).to_string_lossy().into_owned();
        for browser in BROWSERS {
            let path = self.key(&format!(r"{browser}\{NATIVE_HOST}"));
            let Ok(key) = self.hkcu.open_subkey(&path) else {
                continue;
            };
            if key.get_value::<String, _>("").ok().as_deref() == Some(manifest.as_str()) {
                drop(key);
                self.hkcu.delete_subkey(&path)?;
            }
        }
        Ok(())
    }

    /// 读用户 PATH 的原始值（不展开 %变量%）和类型。
    fn read_path(&self) -> Result<(RegKey, Option<(String, RegValue<'static>)>)> {
        let (env, _) = self
            .hkcu
            .create_subkey_with_flags(self.key(ENVIRONMENT), KEY_READ | KEY_WRITE)?;
        let raw = env
            .get_raw_value("Path")
            .ok()
            .map(|v| (decode(&v.bytes), v));
        Ok((env, raw))
    }

    fn write_path(env: &RegKey, value: &str, kind: winreg::enums::RegType) -> Result<()> {
        if value.is_empty() {
            env.delete_value("Path")?;
        } else {
            env.set_raw_value(
                "Path",
                &RegValue {
                    bytes: encode(value).into(),
                    vtype: kind,
                },
            )?;
        }
        Ok(())
    }

    fn add_to_path(&self, dir: &Path) -> Result<()> {
        let dir = dir.to_string_lossy();
        let (env, raw) = self.read_path()?;
        let original = raw.as_ref().map(|(s, _)| s.as_str()).unwrap_or("");
        let updated = update_path(original, &dir, false);
        if raw.is_none() || updated != original {
            let kind = raw.map(|(_, v)| v.vtype).unwrap_or(REG_EXPAND_SZ);
            Self::write_path(&env, &updated, kind)?;
            let (marker, _) = self.hkcu.create_subkey(self.key(MARKER))?;
            marker.set_value("AddedPath", &dir.to_string())?;
        }
        Ok(())
    }

    /// 只有 PATH 里的这一项是安装程序加的（有标记且目录相同）才删。
    fn remove_from_path(&self, dir: &Path) -> Result<()> {
        let dir = dir.to_string_lossy();
        let added = self
            .hkcu
            .open_subkey(self.key(MARKER))
            .and_then(|k| k.get_value::<String, _>("AddedPath"))
            .ok();
        if added.as_deref() != Some(dir.as_ref()) {
            return Ok(());
        }
        let (env, raw) = self.read_path()?;
        if let Some((original, value)) = raw {
            let updated = update_path(&original, &dir, true);
            if updated != original {
                Self::write_path(&env, &updated, value.vtype)?;
            }
        }
        self.hkcu.delete_subkey(self.key(MARKER))?;
        Ok(())
    }
}

/// 在分号分隔的 PATH 里加上或去掉一个目录（不区分大小写，保留其他项原样，包括空项和 %变量%）。
fn update_path(value: &str, dir: &str, remove: bool) -> String {
    let dir_lower = dir.to_lowercase();
    let same = |e: &&str| e.to_lowercase() == dir_lower;
    if remove {
        return value
            .split(';')
            .filter(|e| !same(e))
            .collect::<Vec<_>>()
            .join(";");
    }
    if value.split(';').any(|e| same(&e)) {
        return value.to_string();
    }
    if value.is_empty() {
        return dir.to_string();
    }
    format!("{value};{dir}")
}

fn decode(bytes: &[u8]) -> String {
    let wide: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn encode(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain(Some(0))
        .flat_map(|c| c.to_le_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::REG_SZ;

    #[test]
    fn path_round_trip_keeps_other_entries() {
        let old = r"%USERPROFILE%\bin;C:\App Old;";
        let added = update_path(old, r"C:\App", false);
        assert_eq!(added, format!(r"{old};C:\App"));
        assert_eq!(update_path(&added, r"c:\app", false), added);
        assert_eq!(update_path(&added, r"C:\App", true), old);
        assert_eq!(update_path("", r"C:\App", false), r"C:\App");
        assert_eq!(update_path(r"C:\App", r"C:\App", true), "");
    }

    #[test]
    fn agents_from_this_install_include_moved_aside_copies() {
        let exe = Path::new(r"C:\Users\a\AppData\Local\1e9-PassWord\pw.exe");
        assert!(same_install(
            Path::new(r"c:\users\a\appdata\local\1e9-password\PW.EXE"),
            exe
        ));
        assert!(same_install(
            Path::new(r"C:\Users\a\AppData\Local\1e9-PassWord\pw.exe.old-123"),
            exe
        ));
        assert!(!same_install(
            Path::new(r"D:\code\target\debug\pw.exe"),
            exe
        ));
        assert!(!same_install(
            Path::new(r"C:\Users\a\AppData\Local\1e9-PassWord\pw.exe2"),
            exe
        ));
    }

    fn unique() -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!(
            "{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    }

    struct TempRegistry(Registry);
    impl TempRegistry {
        fn new() -> Self {
            let base = format!(r"Software\1e9pw-test-{}\", unique());
            Self(Registry {
                hkcu: RegKey::predef(HKEY_CURRENT_USER),
                base,
            })
        }
    }
    impl Drop for TempRegistry {
        fn drop(&mut self) {
            let _ = self
                .0
                .hkcu
                .delete_subkey_all(self.0.base.trim_end_matches('\\'));
        }
    }

    #[test]
    fn registry_install_and_remove_round_trip() {
        let t = TempRegistry::new();
        let reg = &t.0;
        let dir = Path::new(r"C:\Pw Test");
        // 用户原有 PATH 是 REG_SZ，带未展开的变量
        let (env, _) = reg.hkcu.create_subkey(reg.key(ENVIRONMENT)).unwrap();
        Registry::write_path(&env, r"%USERPROFILE%\bin;C:\Other", REG_SZ).unwrap();

        reg.register_native_hosts(dir).unwrap();
        reg.add_to_path(dir).unwrap();
        reg.add_to_path(dir).unwrap(); // 再装一次不重复添加
        let raw = env.get_raw_value("Path").unwrap();
        assert_eq!(decode(&raw.bytes), r"%USERPROFILE%\bin;C:\Other;C:\Pw Test");
        assert_eq!(raw.vtype, REG_SZ);
        for browser in BROWSERS {
            let key = reg
                .hkcu
                .open_subkey(reg.key(&format!(r"{browser}\{NATIVE_HOST}")))
                .unwrap();
            assert_eq!(
                key.get_value::<String, _>("").unwrap(),
                r"C:\Pw Test\uno.1e9.pw.json"
            );
        }

        // 别的目录卸载不动这里的登记
        reg.unregister_native_hosts(Path::new(r"C:\Elsewhere"))
            .unwrap();
        reg.remove_from_path(Path::new(r"C:\Elsewhere")).unwrap();
        assert!(reg.hkcu.open_subkey(reg.key(MARKER)).is_ok());

        reg.unregister_native_hosts(dir).unwrap();
        reg.remove_from_path(dir).unwrap();
        let raw = env.get_raw_value("Path").unwrap();
        assert_eq!(decode(&raw.bytes), r"%USERPROFILE%\bin;C:\Other");
        assert_eq!(raw.vtype, REG_SZ);
        assert!(reg.hkcu.open_subkey(reg.key(MARKER)).is_err());
        for browser in BROWSERS {
            assert!(reg
                .hkcu
                .open_subkey(reg.key(&format!(r"{browser}\{NATIVE_HOST}")))
                .is_err());
        }
    }

    #[test]
    fn path_created_as_expandable_when_missing_and_left_alone_without_marker() {
        let t = TempRegistry::new();
        let reg = &t.0;
        let dir = Path::new(r"C:\Pw Test");
        reg.add_to_path(dir).unwrap();
        let (env, raw) = reg.read_path().unwrap();
        let (value, raw) = raw.unwrap();
        assert_eq!(value, r"C:\Pw Test");
        assert_eq!(raw.vtype, REG_EXPAND_SZ);
        // 标记被用户删掉后，卸载不改 PATH
        reg.hkcu.delete_subkey(reg.key(MARKER)).unwrap();
        reg.remove_from_path(dir).unwrap();
        assert_eq!(
            decode(&env.get_raw_value("Path").unwrap().bytes),
            r"C:\Pw Test"
        );
    }

    #[test]
    fn old_binaries_are_removed_unless_in_use() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pw.exe"), b"new").unwrap();
        std::fs::write(dir.path().join("pw.exe.old-1"), b"old").unwrap();
        let held = dir.path().join("pw.exe.old-2");
        std::fs::write(&held, b"old").unwrap();
        // 不允许共享删除的句柄模拟仍在运行的旧文件
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(&held)
            .unwrap();
        remove_old_binaries(dir.path());
        assert!(dir.path().join("pw.exe").exists());
        assert!(!dir.path().join("pw.exe.old-1").exists());
        assert!(held.exists());
        drop(lock);
        remove_old_binaries(dir.path());
        assert!(!held.exists());
    }

    #[test]
    fn process_path_and_terminate() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let image = process::image_path(child.id()).unwrap();
        assert!(image
            .file_name()
            .unwrap()
            .to_string_lossy()
            .eq_ignore_ascii_case("PING.EXE"));
        process::terminate(child.id(), Duration::from_secs(5)).unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }

    #[tokio::test]
    async fn pipe_server_pid_is_reported() {
        use std::os::windows::io::AsRawHandle;
        let name = format!(r"\\.\pipe\1e9pw-installer-test-{}", unique());
        let _server = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        let client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&name)
            .unwrap();
        assert_eq!(
            pipe_server_pid(client.as_raw_handle()),
            Some(std::process::id())
        );
        // 没有服务端时 probe 视为没有代理在跑
        assert!(probe(&format!(r"\\.\pipe\1e9pw-none-{}", unique()))
            .await
            .is_none());
    }
}
