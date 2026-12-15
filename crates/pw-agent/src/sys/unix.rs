//! Linux 底层调用。

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Linux 不加密，靠文件权限 0600（文档 §3）。
pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    Ok(data.to_vec())
}

/// 见 [`protect`]。
pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    Ok(data.to_vec())
}

/// 写一个权限 0600 的文件（先写临时文件再改名）。
pub fn write_private_file(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

pub fn private_file(path: &Path, create: bool) -> io::Result<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.uid() != current_uid() || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if meta.mode() & 0o777 != 0o600 {
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

pub fn make_dirs(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// 建权限 0700 的目录。
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    make_dirs(path)?;
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let meta = dir.metadata()?;
    if meta.uid() != current_uid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "目录须归当前用户所有且权限为 0700",
        ));
    }
    Ok(())
}

/// 锁内存页（失败返回 false）。
pub fn mem_lock(ptr: *const u8, len: usize) -> bool {
    // SAFETY: 只锁本进程的内存，不读写内容。
    unsafe { libc::mlock(ptr as *const libc::c_void, len) == 0 }
}

/// 解锁内存页。
pub fn mem_unlock(ptr: *const u8, len: usize) {
    // SAFETY: 同上。
    unsafe {
        libc::munlock(ptr as *const libc::c_void, len);
    }
}

/// 内存页大小。
pub fn page_size() -> usize {
    // SAFETY: sysconf 只读。
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 {
        n as usize
    } else {
        4096
    }
}

/// 进程的程序路径（读 `/proc/<pid>/exe`）。
pub fn process_exe_path(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// 进程启动时间（polkit 的 unix-process 主体及进程号重用核对用），读 `/proc/<pid>/stat` 第 22 项。
pub fn process_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // 第 2 项是括号里的程序名，可能含空格，从最后一个 ')' 之后数
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// 跨平台进程启动时间标记（用于防进程号重用）。
pub fn process_started_at(pid: u32) -> Option<u64> {
    process_start_time(pid)
}

/// `/proc/<pid>/stat` 里程序名之后的各项（从第 3 项“状态”起）。
fn stat_fields(pid: u32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // 第 2 项是括号里的程序名，可能含空格，从最后一个 ')' 之后数
    let rest = stat.get(stat.rfind(')')? + 2..)?;
    Some(rest.split_whitespace().map(str::to_owned).collect())
}

/// 进程的程序名：优先取程序路径的文件名，读不到（别的用户的进程）退回 `/proc/<pid>/comm`。
fn process_name(pid: u32) -> Option<String> {
    process_exe_path(pid)
        .map(|p| super::program_name(&p).to_owned())
        .or_else(|| {
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|s| s.trim_end().to_owned())
        })
        .filter(|s| !s.is_empty())
}

/// `tty_nr`（`/proc/<pid>/stat` 第 7 项）对应的终端名，0 表示没有控制终端。
pub fn tty_name(tty_nr: u64) -> Option<String> {
    if tty_nr == 0 {
        return None;
    }
    let major = (tty_nr >> 8) & 0xfff;
    let minor = (tty_nr & 0xff) | ((tty_nr >> 12) & 0xfff00);
    Some(match major {
        136..=143 => format!("/dev/pts/{}", (major - 136) * 256 + minor),
        4 if minor < 64 => format!("/dev/tty{minor}"),
        4 => format!("/dev/ttyS{}", minor - 64),
        _ => format!("终端设备 {major}:{minor}"),
    })
}

/// 发起方的父进程链和控制终端（见 [`super::CallerContext`]）。父进程必须比子进程先启动，防进程号重用。
pub fn caller_context(pid: u32) -> super::CallerContext {
    let mut ancestry = Vec::new();
    let fields = stat_fields(pid);
    let terminal = fields
        .as_ref()
        .and_then(|f| f.get(4)?.parse().ok())
        .and_then(tty_name);
    let mut cur = fields;
    while ancestry.len() < super::ANCESTRY_DEPTH {
        let Some(f) = cur.as_ref() else { break };
        let (Some(ppid), Some(start)) = (
            f.get(1).and_then(|s| s.parse::<u32>().ok()),
            f.get(19).and_then(|s| s.parse::<u64>().ok()),
        ) else {
            break;
        };
        if ppid == 0 {
            break;
        }
        let parent = stat_fields(ppid);
        let parent_start = parent.as_ref().and_then(|f| f.get(19)?.parse::<u64>().ok());
        if parent_start.is_none_or(|p| p > start) {
            break;
        }
        let Some(name) = process_name(ppid) else {
            break;
        };
        if process_start_time(ppid) != parent_start {
            break;
        }
        ancestry.push(name);
        cur = parent;
    }
    super::CallerContext { ancestry, terminal }
}

/// 当前用户编号。
pub fn current_uid() -> u32 {
    // SAFETY: getuid 不会失败。
    unsafe { libc::getuid() }
}

/// 已连接的 Unix socket 对端的用户编号（`SO_PEERCRED`，由内核给出，不信任对方自报）。
pub fn socket_peer_uid(sock: &impl std::os::fd::AsFd) -> io::Result<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        Ok(rustix::net::sockopt::socket_peercred(sock)?.uid.as_raw())
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = sock;
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_file_mode() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k");
        write_private_file(&p, b"x").unwrap();
        let m = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600);
    }

    #[test]
    fn user_file_mode_ignores_umask_and_preserves_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("attachment.bin");
        crate::backup::write_new(&p, b"original").unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(crate::backup::write_new(&p, b"new").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"original");
    }

    #[test]
    fn tty_names() {
        assert_eq!(tty_name(0), None);
        assert_eq!(tty_name((136 << 8) | 3).as_deref(), Some("/dev/pts/3"));
        assert_eq!(tty_name((137 << 8) | 1).as_deref(), Some("/dev/pts/257"));
        assert_eq!(tty_name(4 << 8 | 2).as_deref(), Some("/dev/tty2"));
        assert_eq!(tty_name(4 << 8 | 65).as_deref(), Some("/dev/ttyS1"));
        // 次设备号超过 255 时高位放在第 20 位以上
        assert_eq!(
            tty_name((136 << 8) | (1 << 20) | 4).as_deref(),
            Some("/dev/pts/260")
        );
    }

    #[test]
    fn own_process() {
        assert!(process_exe_path(std::process::id()).is_some());
        assert!(process_start_time(std::process::id()).is_some());
    }
}
