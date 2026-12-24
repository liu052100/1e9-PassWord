use std::{fs, io, path::Path};

use crate::{
    agent_cmd,
    cli::AgentAction,
    error::{CliError, Result},
};

pub(crate) fn setup(remove: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    native_hosts(&pw_agent::paths::home_dir(), &exe, remove)?;
    if !remove {
        return agent_cmd::autostart(AgentAction::InstallAutostart);
    }
    agent_cmd::autostart(AgentAction::UninstallAutostart)?;
    pw_agent::autostart::remove_desktop_autostart(&exe.with_file_name("1e9-password-desktop"))
        .map_err(|e| CliError::Other(e.to_string()))
}

fn native_hosts(home: &Path, exe: &Path, remove: bool) -> io::Result<()> {
    let mut manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../apps/browser-extension/native-host/uno.1e9.pw.json.template"
    ))?;
    manifest["path"] = serde_json::to_value(exe)?;
    let contents = serde_json::to_vec_pretty(&manifest)?;
    for browser in ["google-chrome", "microsoft-edge"] {
        let dir = home
            .join(".config")
            .join(browser)
            .join("NativeMessagingHosts");
        let file = dir.join("uno.1e9.pw.json");
        match fs::read(&file) {
            Ok(old) if old == contents => {
                if remove {
                    fs::remove_file(file)?;
                }
            }
            Ok(_) if !remove => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("请先备份并移走已有清单 {}", file.display()),
                ))
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !remove {
                    use io::Write;
                    fs::create_dir_all(dir)?;
                    fs::File::create_new(file)?.write_all(&contents)?;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[test]
fn native_manifests_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new("/opt/foo \"bar\"/pw");
    let manifest = dir
        .path()
        .join(".config/google-chrome/NativeMessagingHosts/uno.1e9.pw.json");
    let edge = dir
        .path()
        .join(".config/microsoft-edge/NativeMessagingHosts/uno.1e9.pw.json");
    native_hosts(dir.path(), exe, false).unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(json["path"], exe.to_str().unwrap());
    assert_eq!(
        json["allowed_origins"],
        serde_json::json!(["chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/"])
    );
    assert!(edge.is_file());
    std::fs::write(&edge, b"other").unwrap();
    native_hosts(dir.path(), exe, true).unwrap();
    assert!(!manifest.exists());
    assert_eq!(std::fs::read(&edge).unwrap(), b"other");
}
