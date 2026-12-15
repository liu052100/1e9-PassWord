//! 平台相关：取调用方进程信息、设置管道权限。整个 crate 只有这里用 `unsafe`（调用 Win32 API）。

#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::ptr;

    use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use crate::Caller;

    /// 关闭句柄的守卫。
    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: 句柄由 OpenProcess / OpenProcessToken 返回且非空，只关一次。
            unsafe { CloseHandle(self.0) };
        }
    }

    /// `LocalAlloc` 出来的内存的守卫。
    struct LocalMem(*mut c_void);
    impl Drop for LocalMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: 指针由 Convert* 系列函数分配，文档要求用 LocalFree 释放。
                unsafe { LocalFree(self.0 as HLOCAL) };
            }
        }
    }

    // SAFETY: 安全描述符创建后只读，可以跨线程共享。
    unsafe impl Send for LocalMem {}
    unsafe impl Sync for LocalMem {}

    /// 当前用户的 SID 字符串（`S-1-5-21-…`）。
    fn current_user_sid() -> io::Result<String> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: 传入有效的输出指针；GetCurrentProcess 返回伪句柄，不用关。
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle(token);

        let mut len = 0u32;
        // SAFETY: 第一次调用只取长度（缓冲区为空），按文档会失败并写入所需长度。
        unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        // 用 u64 数组保证对齐。
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: 缓冲区至少 len 字节且 8 字节对齐。
        if unsafe {
            GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: GetTokenInformation(TokenUser) 成功后缓冲区开头是 TOKEN_USER。
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };

        let mut wide: *mut u16 = ptr::null_mut();
        // SAFETY: sid 指向 buf 里的有效 SID（buf 还活着）；输出指针有效。
        if unsafe { ConvertSidToStringSidW(sid, &mut wide) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = LocalMem(wide.cast());
        // SAFETY: wide 是以 0 结尾的 UTF-16 字符串。
        let s = unsafe {
            let mut n = 0;
            while *wide.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(wide, n))
        };
        drop(guard);
        Ok(s)
    }

    /// 只允许当前用户访问的安全描述符（受保护 DACL，只有一条：当前用户完全控制）。
    pub(crate) struct PipeSecurity {
        sd: LocalMem,
    }

    impl PipeSecurity {
        pub(crate) fn current_user_only() -> io::Result<Self> {
            let sddl = format!("D:P(A;;GA;;;{})", current_user_sid()?);
            let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: wide 以 0 结尾；输出指针有效；结果用 LocalFree 释放（LocalMem）。
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { sd: LocalMem(sd) })
        }
    }

    /// 建一个管道实例。`first = true` 时如果同名管道已存在就失败（`ERROR_ACCESS_DENIED`）。
    pub(crate) fn create_pipe(
        name: &str,
        first: bool,
        security: &PipeSecurity,
    ) -> io::Result<NamedPipeServer> {
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.sd.0,
            bInheritHandle: 0,
        };
        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first)
            .reject_remote_clients(true)
            .pipe_mode(PipeMode::Byte);
        // SAFETY: attrs 是有效的 SECURITY_ATTRIBUTES，安全描述符在 security 里活着；
        // 调用期间两者都有效（CreateNamedPipeW 会复制描述符）。
        unsafe {
            opts.create_with_security_attributes_raw(
                name,
                (&mut attrs as *mut SECURITY_ATTRIBUTES).cast(),
            )
        }
    }

    /// 是不是“管道已被别人占了”。
    pub(crate) fn is_pipe_in_use(err: &io::Error) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY};
        matches!(err.raw_os_error(), Some(code) if code == ERROR_ACCESS_DENIED as i32 || code == ERROR_PIPE_BUSY as i32)
    }

    /// 已连接的管道对面的进程。
    pub(crate) fn pipe_client(pipe: &NamedPipeServer) -> Caller {
        let mut pid = 0u32;
        // SAFETY: 句柄是有效的已连接管道服务端句柄；输出指针有效。
        let ok = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) };
        if ok == 0 || pid == 0 {
            return Caller::default();
        }
        Caller {
            pid: Some(pid),
            exe: process_path(pid),
        }
    }

    /// 进程完整路径；没权限（比如对方是更高权限的进程）返回 None。
    pub(crate) fn process_path(pid: u32) -> Option<PathBuf> {
        // SAFETY: 只请求查询权限；失败返回空句柄。
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let h = OwnedHandle(h);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: 缓冲区长度和 len 一致；句柄有效。
        let ok = unsafe {
            QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        if ok == 0 {
            return None;
        }
        Some(PathBuf::from(std::ffi::OsString::from_wide(
            &buf[..len as usize],
        )))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sid_and_security_descriptor() {
            let sid = current_user_sid().unwrap();
            assert!(sid.starts_with("S-1-"), "{sid}");
            PipeSecurity::current_user_only().unwrap();
        }

        #[test]
        fn own_process_path() {
            let p = process_path(std::process::id()).unwrap();
            assert!(p.is_absolute(), "{}", p.display());
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::path::PathBuf;

    use tokio::net::UnixStream;

    use crate::Caller;

    /// socket 对面的进程（`SO_PEERCRED`）。
    pub(crate) fn socket_peer(stream: &UnixStream) -> Option<Caller> {
        let cred = stream.peer_cred().ok()?;
        if cred.uid() != rustix::process::geteuid().as_raw() {
            return None;
        }
        let pid = cred
            .pid()
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p != 0);
        Some(Caller {
            pid,
            exe: pid.and_then(process_path),
        })
    }

    /// 进程完整路径（`/proc/<pid>/exe`）。
    pub(crate) fn process_path(pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
}
