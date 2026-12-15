use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::{AgentError, AgentResult};

fn find_desktop(candidates: &[PathBuf]) -> Option<&Path> {
    candidates
        .iter()
        .find(|p| p.is_absolute() && p.is_file())
        .map(PathBuf::as_path)
}

pub(crate) fn open(configured: Option<&Path>) -> AgentResult<()> {
    let name = format!("1e9-password-desktop{}", std::env::consts::EXE_SUFFIX);
    let sibling = std::env::current_exe()
        .map_err(|e| AgentError::io("取程序路径", e))?
        .with_file_name(&name);
    #[cfg(windows)]
    let default = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("1e9-PassWord")
        .join(&name);
    #[cfg(not(windows))]
    let default = Path::new("/usr/bin").join(&name);
    let candidates = [
        configured.unwrap_or_else(|| Path::new("")).to_owned(),
        sibling,
        default,
    ];
    let exe = find_desktop(&candidates)
        .ok_or_else(|| AgentError::not_found("未找到桌面程序，请检查安装或 desktop_path 配置"))?;
    tokio::process::Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| AgentError::io("启动桌面程序", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_search_order() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["configured", "sibling", "default"].map(|p| dir.path().join(p));
        for p in &paths {
            std::fs::write(p, []).unwrap();
        }
        for p in &paths {
            assert_eq!(find_desktop(&paths), Some(p.as_path()));
            std::fs::remove_file(p).unwrap();
        }
        assert_eq!(find_desktop(&paths), None);
    }
}
