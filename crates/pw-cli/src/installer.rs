//! Windows 安装程序的收尾和卸载步骤（隐藏命令 `pw installer finish|remove`）。
//!
//! 由 NSIS 钩子（deploy/windows/hooks.nsh）调用，代替原来的 PowerShell 脚本，每次安装省下几秒。
//! 安装前钩子只把旧 `pw.exe` 改名让位；`finish` 由刚写好的新 `pw.exe` 运行：
//! 核对版本、换掉旧的后台代理、登记自启、浏览器原生主机和 PATH，再在后台启动新代理。
//! `remove` 在卸载前撤销这些登记。错误信息用英文：NSIS 按 ANSI 读取输出，中文会乱码。

use crate::error::{CliError, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ};
use winreg::{RegKey, RegValue};

const BROWSERS: [&str; 2] = [r"Software\Google\Chrome", r"Software\Microsoft\Edge"];
const NATIVE_HOST: &str = r"NativeMessagingHosts\uno.1e9.pw";
const MANIFEST: &str = "uno.1e9.pw.json";
const ENVIRONMENT: &str = "Environment";
/// 记下安装程序往 PATH 里加过哪个目录，卸载时只删自己加的。
const MARKER: &str = r"Software\1e9pw-installer";
const OLD_PREFIX: &str = "pw.exe.old-";
/// 桌面程序，和 pw.exe 装在同一个目录。
const DESKTOP_EXE: &str = "1e9-password-desktop.exe";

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
    // 每一步都做完再报第一个错误：某处登记失败时，代理照样换成新版并启动
    let mut first_error = None;
    let mut step = |r: Result<()>| {
        if let Err(e) = r {
            first_error.get_or_insert(e);
        }
    };
    step(rt.block_on(stop_agent(&exe, Some(mine))));
    stop_native_hosts(&exe);
    step(crate::agent_cmd::autostart(
        crate::cli::AgentAction::InstallAutostart,
    ));
    let reg = Registry::current_user();
    step(reg.register_native_hosts(&dir));
    step(reg.add_to_path(&dir));
    remove_old_binaries(&dir);
    if matches!(
        rt.block_on(probe(&crate::client::channel_address())),
        Probe::NotRunning
    ) {
        if let Err(e) = rt.block_on(crate::agent_cmd::spawn_detached()) {
            eprintln!("warning: could not start pw agent ({e}). Run pw agent --detach to retry.");
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// `pw installer remove`（卸载前）
pub fn remove() -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = install_dir(&exe)?;
    crate::runtime().block_on(stop_agent(&exe, None))?;
    stop_native_hosts(&exe);
    let reg = Registry::current_user();
    reg.remove_autostart(&exe)?;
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

/// 本机通道上的情况。
enum Probe {
    /// 管道不存在：没有代理在跑。
    NotRunning,
    /// 代理答话了，报告了版本。
    Known { pid: u32, version: String },
    /// 管道在，但代理没答上话（正在启动、卡住或协议不认识）。
    Unknown { pid: u32 },
    /// 管道在但连不上或查不到对方（别的用户的管道、权限不足等）。不能当成没有代理。
    Unreachable(std::io::Error),
}

impl Probe {
    fn describe(&self) -> String {
        match self {
            Probe::NotRunning => "not running".into(),
            Probe::Known { pid, version } => format!("process {pid}, version {version}"),
            Probe::Unknown { pid } => format!("process {pid} did not report its version"),
            Probe::Unreachable(e) => format!("cannot connect: {e}"),
        }
    }
}

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;

async fn probe(addr: &str) -> Probe {
    use std::os::windows::io::AsRawHandle;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let stream = loop {
        match pw_agent::ipc::connect_stream(addr).await {
            Ok(s) => break s,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Probe::NotRunning,
            // 所有实例都忙：稍等再试
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return Probe::Unreachable(e),
        }
    };
    let Some(pid) = pipe_server_pid(stream.as_raw_handle()) else {
        return Probe::Unreachable(std::io::Error::last_os_error());
    };
    match tokio::time::timeout(
        Duration::from_secs(3),
        crate::client::AgentClient::handshake(Box::new(stream), pw_proto::local::Channel::Cli),
    )
    .await
    {
        Ok(Ok(client)) => Probe::Known {
            pid,
            version: client.hello.agent_version.clone(),
        },
        _ => Probe::Unknown { pid },
    }
}

/// 停掉本安装目录里的代理。`keep` 是新版本号：已经是这个版本的、以及答不上版本的（可能是刚启动的新代理）
/// 都不停；为 None 时（卸载）不论版本都停。别处的代理（开发版等）不动，只提示。
async fn stop_agent(exe: &Path, keep: Option<&str>) -> Result<()> {
    let addr = crate::client::channel_address();
    let mut waits = 0;
    for _ in 0..8 {
        let pid = match probe(&addr).await {
            Probe::NotRunning => return Ok(()),
            Probe::Known { version, .. } if keep == Some(version.as_str()) => return Ok(()),
            Probe::Known { pid, .. } => pid,
            Probe::Unknown { pid } if keep.is_none() => pid,
            other => {
                if waits < 4 {
                    waits += 1;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
                eprintln!(
                    "warning: the running pw agent could not be checked ({}) and was left running.",
                    other.describe()
                );
                return Ok(());
            }
        };
        let process = process::Process::open(pid)?;
        let image = process.image_path()?;
        if !same_install(&image, exe) {
            eprintln!(
                "warning: the running pw agent is from {} and was left running.",
                image.display()
            );
            return Ok(());
        }
        process.terminate(Duration::from_secs(5))?;
        // 管道要等进程完全退出才消失
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if matches!(probe(&addr).await, Probe::NotRunning) {
        return Ok(());
    }
    Err(fail(
        "the running pw agent could not be stopped. End pw.exe in Task Manager, then run the installer again.".into(),
    ))
}

/// 结束浏览器为插件启动的旧 pw.exe（原生主机）。它们跑的是改名让位的旧文件，插件断开后会用新 pw.exe 重连。
/// 只认本安装目录、由浏览器（或浏览器启动的 cmd.exe）启动、且比本进程早启动的；pw mcp 等不动。
fn stop_native_hosts(exe: &Path) {
    let me = process::creation_time(std::process::id());
    let Some(me) = me else { return };
    for pid in native_host_candidates(&process::snapshot()) {
        let Ok(p) = process::Process::open(pid) else {
            continue;
        };
        let old = p.creation_time().is_some_and(|t| t < me);
        if old && p.image_path().is_ok_and(|image| same_install(&image, exe)) {
            if let Err(e) = p.terminate(Duration::from_secs(5)) {
                eprintln!("warning: could not stop the old browser helper: {e}");
            }
        }
    }
}

/// 从进程表里挑出父进程是浏览器（Windows 版 Chrome/Edge 经 cmd.exe 启动原生主机）的 pw.exe。
fn native_host_candidates(procs: &[process::Entry]) -> Vec<u32> {
    const BROWSER_EXES: [&str; 2] = ["chrome.exe", "msedge.exe"];
    let name_of = |pid: u32| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| (p.name.to_lowercase(), p.parent))
    };
    let is_browser =
        |pid: u32| name_of(pid).is_some_and(|(n, _)| BROWSER_EXES.contains(&n.as_str()));
    procs
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case("pw.exe"))
        .filter(|p| match name_of(p.parent) {
            Some((name, _)) if BROWSER_EXES.contains(&name.as_str()) => true,
            Some((name, grandparent)) if name == "cmd.exe" => is_browser(grandparent),
            _ => false,
        })
        .map(|p| p.pid)
        .collect()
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
    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: 句柄由本模块打开，只关闭一次。
            unsafe { CloseHandle(self.0) };
        }
    }

    /// 同一个句柄先查路径再结束，查和杀之间进程号不会被别的进程顶替。
    pub struct Process {
        pid: u32,
        handle: Handle,
    }

    impl Process {
        pub fn open(pid: u32) -> Result<Self> {
            Self::open_with(
                pid,
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            )
        }

        fn open_with(pid: u32, access: u32) -> Result<Self> {
            // SAFETY: 只按进程号打开句柄，失败返回空句柄。
            let h = unsafe { OpenProcess(access, 0, pid) };
            if h.is_null() {
                return Err(fail(format!(
                    "cannot open pw process {pid}: {}",
                    std::io::Error::last_os_error()
                )));
            }
            Ok(Self {
                pid,
                handle: Handle(h),
            })
        }

        pub fn image_path(&self) -> Result<PathBuf> {
            let mut buf = vec![0u16; 32768];
            let mut len = buf.len() as u32;
            // SAFETY: 缓冲区长度通过 len 传入，系统写入后更新 len。
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    self.handle.0,
                    PROCESS_NAME_WIN32,
                    buf.as_mut_ptr(),
                    &mut len,
                )
            };
            if ok == 0 {
                return Err(fail(format!(
                    "cannot read the path of pw process {}: {}",
                    self.pid,
                    std::io::Error::last_os_error()
                )));
            }
            Ok(PathBuf::from(String::from_utf16_lossy(
                &buf[..len as usize],
            )))
        }

        /// 进程启动时间（FILETIME 的 100 纳秒计数）。
        pub fn creation_time(&self) -> Option<u64> {
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
            // SAFETY: 四个输出参数都是有效的 FILETIME。
            let ok = unsafe {
                GetProcessTimes(
                    self.handle.0,
                    &mut created,
                    &mut exited,
                    &mut kernel,
                    &mut user,
                )
            };
            (ok != 0).then(|| {
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
            })
        }

        pub fn terminate(&self, wait: Duration) -> Result<()> {
            // SAFETY: 句柄带结束和等待权限；进程已退出时 TerminateProcess 失败但等待立即返回。
            unsafe {
                TerminateProcess(self.handle.0, 1);
                if WaitForSingleObject(self.handle.0, wait.as_millis() as u32) != WAIT_OBJECT_0 {
                    return Err(fail(format!("pw process {} did not exit", self.pid)));
                }
            }
            Ok(())
        }
    }

    pub fn creation_time(pid: u32) -> Option<u64> {
        Process::open_with(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .ok()?
            .creation_time()
    }

    #[derive(Debug, Clone)]
    pub struct Entry {
        pub pid: u32,
        pub parent: u32,
        pub name: String,
    }

    /// 当前所有进程的进程号、父进程号和文件名。拿不到时返回空表。
    pub fn snapshot() -> Vec<Entry> {
        // SAFETY: 快照句柄失败时是 INVALID_HANDLE_VALUE；成功后由 Handle 关闭。
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let snap = Handle(snap);
        // SAFETY: PROCESSENTRY32W 全零是合法初值，dwSize 按要求填好。
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut out = Vec::new();
        // SAFETY: entry 是带正确 dwSize 的有效缓冲区。
        let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) };
        while ok != 0 {
            let name = &entry.szExeFile;
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            out.push(Entry {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&name[..end]),
            });
            // SAFETY: 同上。
            ok = unsafe { Process32NextW(snap.0, &mut entry) };
        }
        out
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
            let current = key.get_value::<String, _>("").unwrap_or_default();
            if same_text(&current, &manifest) {
                drop(key);
                self.hkcu.delete_subkey(&path)?;
            }
        }
        Ok(())
    }

    /// 卸载时删掉后台程序和桌面程序的开机自启，但只删指向本安装的（开发版等登记的不动）。
    fn remove_autostart(&self, exe: &Path) -> Result<()> {
        use pw_agent::autostart::{
            windows_desktop_command, windows_run_command, AUTOSTART_NAME, DESKTOP_AUTOSTART_NAME,
            WINDOWS_RUN_KEY,
        };
        let Ok(run) = self
            .hkcu
            .open_subkey_with_flags(self.key(WINDOWS_RUN_KEY), KEY_READ | KEY_WRITE)
        else {
            return Ok(());
        };
        let desktop = exe.with_file_name(DESKTOP_EXE);
        for (name, command) in [
            (AUTOSTART_NAME, windows_run_command(exe)),
            (DESKTOP_AUTOSTART_NAME, windows_desktop_command(&desktop)),
        ] {
            let current = run.get_value::<String, _>(name).unwrap_or_default();
            if same_text(&current, &command) {
                run.delete_value(name)?;
            }
        }
        Ok(())
    }

    /// 读用户 PATH 的原始值（不展开 %变量%）和类型。只有“不存在”算空；读不出来或类型不对就报错，
    /// 免得把用户的 PATH 当成空的覆盖掉。
    fn read_path(&self) -> Result<(RegKey, Option<(String, RegValue<'static>)>)> {
        let (env, _) = self
            .hkcu
            .create_subkey_with_flags(self.key(ENVIRONMENT), KEY_READ | KEY_WRITE)?;
        let raw = match env.get_raw_value("Path") {
            Ok(v) if v.vtype == REG_SZ || v.vtype == REG_EXPAND_SZ => Some((decode(&v.bytes), v)),
            Ok(v) => {
                return Err(fail(format!(
                    "the user PATH has registry type {:?}; it was left unchanged",
                    v.vtype
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(fail(format!("cannot read the user PATH: {e}"))),
        };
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
            // 先记标记再改 PATH：标记写不进去就不改，免得卸载时认不出这一项
            let (marker, _) = self.hkcu.create_subkey(self.key(MARKER))?;
            marker.set_value("AddedPath", &dir.to_string())?;
            let kind = raw.map(|(_, v)| v.vtype).unwrap_or(REG_EXPAND_SZ);
            Self::write_path(&env, &updated, kind)?;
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
        if !added.is_some_and(|a| same_text(&a, &dir)) {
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

/// Windows 路径不区分大小写（包括非英文字母）。
fn same_text(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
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
        let p = process::Process::open(child.id()).unwrap();
        let image = p.image_path().unwrap();
        assert!(image
            .file_name()
            .unwrap()
            .to_string_lossy()
            .eq_ignore_ascii_case("PING.EXE"));
        assert!(p.creation_time().unwrap() > 0);
        p.terminate(Duration::from_secs(5)).unwrap();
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
        assert!(matches!(
            probe(&format!(r"\\.\pipe\1e9pw-none-{}", unique())).await,
            Probe::NotRunning
        ));
    }

    #[test]
    fn path_with_unexpected_type_is_left_alone() {
        let t = TempRegistry::new();
        let reg = &t.0;
        let (env, _) = reg.hkcu.create_subkey(reg.key(ENVIRONMENT)).unwrap();
        env.set_value("Path", &7u32).unwrap();
        assert!(reg.add_to_path(Path::new(r"C:\Pw Test")).is_err());
        assert_eq!(env.get_value::<u32, _>("Path").unwrap(), 7);
        assert!(reg.hkcu.open_subkey(reg.key(MARKER)).is_err());
    }

    #[test]
    fn marker_and_native_host_match_ignore_case() {
        let t = TempRegistry::new();
        let reg = &t.0;
        reg.register_native_hosts(Path::new(r"C:\Pw Test")).unwrap();
        reg.add_to_path(Path::new(r"C:\Pw Test")).unwrap();
        reg.unregister_native_hosts(Path::new(r"c:\pw test"))
            .unwrap();
        reg.remove_from_path(Path::new(r"c:\PW TEST")).unwrap();
        let (_, raw) = reg.read_path().unwrap();
        assert!(raw.is_none_or(|(v, _)| v.is_empty()));
        for browser in BROWSERS {
            assert!(reg
                .hkcu
                .open_subkey(reg.key(&format!(r"{browser}\{NATIVE_HOST}")))
                .is_err());
        }
    }

    #[test]
    fn autostart_removed_only_when_it_points_here() {
        use pw_agent::autostart::{
            windows_desktop_command, windows_run_command, AUTOSTART_NAME, DESKTOP_AUTOSTART_NAME,
            WINDOWS_RUN_KEY,
        };
        let t = TempRegistry::new();
        let reg = &t.0;
        let exe = Path::new(r"C:\Pw Test\pw.exe");
        let (run, _) = reg.hkcu.create_subkey(reg.key(WINDOWS_RUN_KEY)).unwrap();
        let other = windows_run_command(Path::new(r"D:\dev\pw.exe"));
        run.set_value(AUTOSTART_NAME, &other).unwrap();
        reg.remove_autostart(exe).unwrap();
        assert_eq!(run.get_value::<String, _>(AUTOSTART_NAME).unwrap(), other);
        run.set_value(
            AUTOSTART_NAME,
            &windows_run_command(Path::new(r"c:\pw test\PW.exe")),
        )
        .unwrap();
        reg.remove_autostart(exe).unwrap();
        assert!(run.get_value::<String, _>(AUTOSTART_NAME).is_err());
        // 没有登记时什么也不做
        reg.remove_autostart(exe).unwrap();
        // 桌面程序的自启同样只删自己的
        for (dir, kept) in [(r"D:\dev", true), (r"C:\Pw Test", false)] {
            let command = windows_desktop_command(&Path::new(dir).join(DESKTOP_EXE));
            run.set_value(DESKTOP_AUTOSTART_NAME, &command).unwrap();
            reg.remove_autostart(exe).unwrap();
            let left = run.get_value::<String, _>(DESKTOP_AUTOSTART_NAME).is_ok();
            assert_eq!(left, kept, "{dir}");
        }
    }

    #[test]
    fn native_hosts_are_pw_started_by_a_browser() {
        let entry = |pid, parent, name: &str| process::Entry {
            pid,
            parent,
            name: name.into(),
        };
        let procs = vec![
            entry(1, 0, "chrome.exe"),
            entry(2, 1, "cmd.exe"),
            entry(3, 2, "pw.exe"), // Chrome 经 cmd.exe 启动的原生主机
            entry(4, 1, "PW.EXE"), // 浏览器直接启动的
            entry(5, 0, "msedge.exe"),
            entry(6, 5, "cmd.exe"),
            entry(7, 6, "pw.exe"),
            entry(8, 0, "explorer.exe"),
            entry(9, 8, "cmd.exe"),
            entry(10, 9, "pw.exe"),  // 终端里跑的命令行
            entry(11, 8, "pw.exe"),  // 开始菜单启动的代理
            entry(12, 99, "pw.exe"), // 父进程已退出
            entry(13, 1, "node.exe"),
        ];
        assert_eq!(native_host_candidates(&procs), vec![3, 4, 7]);
        // 真实进程表能读出来，且包含本进程
        assert!(process::snapshot()
            .iter()
            .any(|p| p.pid == std::process::id()));
    }
}
