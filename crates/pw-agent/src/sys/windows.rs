//! Windows 底层调用。

use std::io;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::Memory::{VirtualLock, VirtualUnlock};
use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// DPAPI 的附加熵（固定字符串，区分本程序的数据）。
const DPAPI_ENTROPY: &[u8] = b"1e9pw/v1/dpapi";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

/// 取出 DPAPI 输出并释放。
///
/// # Safety
/// `out` 必须是 DPAPI 刚刚分配的输出。
unsafe fn take_blob(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
    // 先擦除再释放
    zeroize::Zeroize::zeroize(std::slice::from_raw_parts_mut(
        out.pbData,
        out.cbData as usize,
    ));
    let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
    v
}

/// 用 DPAPI（当前用户范围）加密。
pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(data);
    let entropy = blob(DPAPI_ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 输入缓冲在调用期间有效；输出由系统分配，take_blob 负责释放。
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(io::Error::other)?;
        Ok(take_blob(out))
    }
}

/// 用 DPAPI 解密。
pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(data);
    let entropy = blob(DPAPI_ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 同 protect。
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(io::Error::other)?;
        Ok(take_blob(out))
    }
}

/// 写一个只给当前用户的文件。Windows 上 `%APPDATA%` 默认只有本人和系统能访问，直接写。
pub fn write_private_file(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub use create_private_dir as make_dirs;

/// 建只给当前用户的目录。
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// 锁内存页（失败返回 false）。
pub fn mem_lock(ptr: *const u8, len: usize) -> bool {
    // SAFETY: 只是把一段属于本进程的内存锁在物理内存里，不读写内容。
    unsafe { VirtualLock(ptr as *const _, len).is_ok() }
}

/// 解锁内存页。
pub fn mem_unlock(ptr: *const u8, len: usize) {
    // SAFETY: 同上。
    unsafe {
        let _ = VirtualUnlock(ptr as *const _, len);
    }
}

/// 内存页大小。
pub fn page_size() -> usize {
    4096
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: 句柄由我们打开，只关一次。
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// 命名管道对端的进程号。
pub fn pipe_client_pid(pipe: HANDLE) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: pipe 是有效的管道句柄（由调用方保证），pid 是本地变量。
    unsafe { GetNamedPipeClientProcessId(pipe, &mut pid).ok()? };
    Some(pid)
}

/// 进程的程序路径。
pub fn process_exe_path(pid: u32) -> Option<String> {
    // SAFETY: 打开的句柄由 OwnedHandle 关闭；缓冲区长度如实传入。
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let h = OwnedHandle(h);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 跨平台进程启动时间标记（用于防进程号重用）。
pub fn process_started_at(pid: u32) -> Option<u64> {
    process_created(pid)
}

/// 进程的创建时间（FILETIME，100 纳秒为单位）。打不开的进程（如提权运行的）返回 `None`。
fn process_created(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    // SAFETY: 打开的句柄由 OwnedHandle 关闭；输出都是本地变量。
    unsafe {
        let h = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/// 全部进程的（父进程号, 程序名）。
fn process_table() -> std::collections::HashMap<u32, (u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut table = std::collections::HashMap::new();
    // SAFETY: 快照句柄由 OwnedHandle 关闭；PROCESSENTRY32W 按要求先填好 dwSize。
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return table;
        };
        let snap = OwnedHandle(snap);
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap.0, &mut e).is_ok();
        while ok {
            let n = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            table.insert(
                e.th32ProcessID,
                (
                    e.th32ParentProcessID,
                    String::from_utf16_lossy(&e.szExeFile[..n]),
                ),
            );
            ok = Process32NextW(snap.0, &mut e).is_ok();
        }
    }
    table
}

/// 发起方的父进程链和终端判断（见 [`super::CallerContext`]）。
///
/// Windows 记录的父进程号在父进程退出后可能被别的进程重用，所以父进程必须比子进程先创建；
/// 父进程查不到创建时间时只记它的名字，不再往上查。
pub fn caller_context(pid: u32) -> super::CallerContext {
    let table = process_table();
    let mut ancestry = Vec::new();
    let mut cur = pid;
    let mut cur_created = process_created(pid);
    while ancestry.len() < super::ANCESTRY_DEPTH {
        let Some(&(ppid, _)) = table.get(&cur) else {
            break;
        };
        let Some((_, name)) = table.get(&ppid).filter(|_| ppid != 0 && ppid != cur) else {
            break;
        };
        let created = process_created(ppid);
        if let (Some(p), Some(c)) = (created, cur_created) {
            if p > c {
                break;
            }
        }
        ancestry.push(name.clone());
        if created.is_none() {
            break;
        }
        cur = ppid;
        cur_created = created;
    }
    let own = table.get(&pid).map(|(_, n)| n.as_str());
    let terminal =
        super::terminal_program(own.into_iter().chain(ancestry.iter().map(String::as_str)))
            .map(|n| format!("{n}（按父进程判断）"));
    super::CallerContext { ancestry, terminal }
}

/// 当前用户的 SID 字符串（如 `S-1-5-21-…`）。
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: 当前进程的伪句柄始终有效。
    process_sid(unsafe { GetCurrentProcess() })
}

/// 核对命名管道服务端进程属于当前用户（客户端在发送任何数据前调用）。
pub fn check_pipe_server(pipe: &impl std::os::windows::io::AsRawHandle) -> io::Result<()> {
    let mut pid = 0;
    // SAFETY: 连接存活，查询句柄仅用于读取进程令牌。
    let process = unsafe {
        windows::Win32::System::Pipes::GetNamedPipeServerProcessId(
            HANDLE(pipe.as_raw_handle()),
            &mut pid,
        )
        .map_err(io::Error::other)?;
        OwnedHandle(
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(io::Error::other)?,
        )
    };
    if process_sid(process.0)? != current_user_sid()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn process_sid(process: HANDLE) -> io::Result<String> {
    // SAFETY: 句柄由 OwnedHandle 关闭；TOKEN_USER 缓冲按系统要求的大小分配；
    // ConvertSidToStringSidW 分配的字符串用 LocalFree 释放。
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).map_err(io::Error::other)?;
        let token = OwnedHandle(token);
        let mut needed = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )
        .map_err(io::Error::other)?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s).map_err(io::Error::other)?;
        let out = s.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

/// 只允许当前用户访问的安全属性，用于命名管道。
pub struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
    attrs: SECURITY_ATTRIBUTES,
}

// SAFETY: 安全描述符是只读的系统分配内存，可在线程间传递。
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    /// 构造：DACL 只给当前用户 完全控制（`D:P` = 不继承）。
    pub fn current_user_only() -> io::Result<Self> {
        let sid = current_user_sid()?;
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: sddl 以 0 结尾；sd 由系统分配，Drop 时 LocalFree。
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(io::Error::other)?;
        }
        Ok(Self {
            sd,
            attrs: SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            },
        })
    }

    /// 给 tokio `create_with_security_attributes_raw` 用的指针。
    pub fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        &mut self.attrs as *mut SECURITY_ATTRIBUTES as *mut _
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: sd 由 ConvertStringSecurityDescriptorToSecurityDescriptorW 分配。
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.sd.0)));
        }
    }
}

/// 建一个只给当前用户的命名管道实例（拒绝远程客户端）。
pub fn create_pipe(
    name: &str,
    first: bool,
    security: &mut PipeSecurity,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut opts = tokio::net::windows::named_pipe::ServerOptions::new();
    opts.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: security 指向有效的 SECURITY_ATTRIBUTES，调用期间不被释放。
    unsafe { opts.create_with_security_attributes_raw(name, security.as_ptr()) }
}

/// 管道句柄（给 GetNamedPipeClientProcessId 用）。
pub fn pipe_handle(p: &tokio::net::windows::named_pipe::NamedPipeServer) -> HANDLE {
    use std::os::windows::io::AsRawHandle;
    HANDLE(p.as_raw_handle())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip() {
        let data = b"fake-secret-key-material-0123456";
        let enc = protect(data).unwrap();
        assert_ne!(&enc[..], &data[..]);
        assert!(!enc.windows(data.len()).any(|w| w == data));
        assert_eq!(unprotect(&enc).unwrap(), data);
        // 改一个字节就解不开
        let mut bad = enc.clone();
        let n = bad.len() - 5;
        bad[n] ^= 1;
        assert!(unprotect(&bad).is_err());
    }

    #[test]
    fn sid_and_security() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"));
        let mut s = PipeSecurity::current_user_only().unwrap();
        assert!(!s.as_ptr().is_null());
    }

    #[test]
    fn own_exe_path() {
        let p = process_exe_path(std::process::id()).unwrap();
        assert!(p.to_lowercase().ends_with(".exe"));
    }

    #[test]
    fn lock_unlock() {
        let b = Box::new([7u8; 32]);
        assert!(mem_lock(b.as_ptr(), 32));
        mem_unlock(b.as_ptr(), 32);
    }
}
