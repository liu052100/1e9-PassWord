//! 快速搜索的设置：开关和全局快捷键。只有纯逻辑，窗口和注册在 [`crate::quick_window`]。

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// 默认快捷键，和浏览器插件的 `Alt+P` 相近。
pub const DEFAULT_SHORTCUT: &str = "Alt+Shift+P";

/// 设置文件名（放在桌面程序的配置目录里，不含任何密码库内容）。
pub const CONFIG_FILE: &str = "quick-search.json";

/// 除字母、数字、F1–F24 以外能用的键。
const NAMED_KEYS: [&str; 17] = [
    "Space",
    "Backquote",
    "Minus",
    "Equal",
    "BracketLeft",
    "BracketRight",
    "Backslash",
    "Semicolon",
    "Quote",
    "Comma",
    "Period",
    "Slash",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
];

/// 保存在本机的设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickSearchConfig {
    /// 是否开启（开启时关闭主窗口后程序留在托盘）
    pub enabled: bool,
    /// 全局快捷键，形如 `Alt+Shift+P`
    pub shortcut: String,
}

impl Default for QuickSearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            shortcut: DEFAULT_SHORTCUT.into(),
        }
    }
}

impl QuickSearchConfig {
    /// 读设置。文件不存在、读不懂或快捷键不合规时用默认值。
    pub fn load(path: &Path) -> Self {
        let mut config: Self = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        config.shortcut =
            normalize_shortcut(&config.shortcut).unwrap_or_else(|_| DEFAULT_SHORTCUT.into());
        config
    }

    /// 写设置：先写临时文件再替换，中途断电不会留下半个文件。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let write = || -> std::io::Result<()> {
            let dir = path.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
            Ok(())
        };
        write().map_err(|e| format!("快速搜索的设置没有存下来：{e}"))
    }
}

/// 检查快捷键并整理成固定写法（`Ctrl+Alt+Shift+Super+键`）。
///
/// 至少两个修饰键：全局快捷键会从所有程序里抢走按键，`Ctrl+C` 这类组合一旦占用，别的程序就不能用了。
pub fn normalize_shortcut(text: &str) -> Result<String, String> {
    let mut mods = [false; 4];
    let mut key = None;
    for part in text.split('+').map(str::trim) {
        let slot = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => 0,
            "alt" => 1,
            "shift" => 2,
            "super" | "win" | "meta" => 3,
            _ => {
                if key.replace(canonical_key(part)?).is_some() {
                    return Err("快捷键只能有一个主键".into());
                }
                continue;
            }
        };
        mods[slot] = true;
    }
    let key = key.ok_or("快捷键缺少主键")?;
    if mods.iter().filter(|on| **on).count() < 2 {
        return Err("请至少用两个修饰键（Ctrl、Alt、Shift、Win）再加一个键".into());
    }
    let mut out: Vec<&str> = ["Ctrl", "Alt", "Shift", "Super"]
        .into_iter()
        .zip(mods)
        .filter_map(|(name, on)| on.then_some(name))
        .collect();
    out.push(&key);
    Ok(out.join("+"))
}

fn canonical_key(part: &str) -> Result<String, String> {
    let upper = part.to_ascii_uppercase();
    if upper.len() == 1 && upper.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(upper);
    }
    if let Some(n) = upper.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        if (1..=24).contains(&n) {
            return Ok(format!("F{n}"));
        }
    }
    NAMED_KEYS
        .iter()
        .find(|k| k.eq_ignore_ascii_case(part))
        .map(|k| (*k).to_string())
        .ok_or_else(|| "这个键不能用作快捷键".into())
}

/// 启动参数里要求做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAction {
    /// 显示主窗口
    ShowMain,
    /// 只弹快速搜索（给系统的自定义快捷键绑定用）
    QuickSearch,
    /// 只留在托盘（开机自启用）
    Hidden,
}

/// 看启动参数。不认识的参数忽略。
pub fn launch_action<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> LaunchAction {
    let mut action = LaunchAction::ShowMain;
    for arg in args {
        match arg.as_ref() {
            "--quick" => return LaunchAction::QuickSearch,
            "--hidden" => action = LaunchAction::Hidden,
            _ => {}
        }
    }
    action
}

/// 刚收起多久以内，再按快捷键算“收起”而不是“弹出”。
const JUST_HIDDEN: Duration = Duration::from_millis(300);

/// 按下快捷键时该不该收起小窗。
///
/// X11 触发全局快捷键时会让小窗短暂失焦，页面因此先把自己收起了；
/// 这时窗口已经不在屏幕上，但用户的意思是收起，不能又弹出来。
pub fn should_hide(visible: bool, since_hidden: Option<Duration>) -> bool {
    visible || since_hidden.is_some_and(|d| d < JUST_HIDDEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_normalized() {
        for (input, want) in [
            ("shift+alt+p", "Alt+Shift+P"),
            ("Alt+Shift+P", "Alt+Shift+P"),
            ("Win + Ctrl + space", "Ctrl+Super+Space"),
            ("ctrl+shift+f12", "Ctrl+Shift+F12"),
            ("Ctrl+Alt+backquote", "Ctrl+Alt+Backquote"),
        ] {
            assert_eq!(normalize_shortcut(input).unwrap(), want);
        }
    }

    #[test]
    fn risky_or_broken_shortcuts_are_rejected() {
        for bad in [
            "",
            "P",
            "Ctrl+C",
            "Shift+P",
            "Alt+Alt+P",
            "Ctrl+Shift",
            "Ctrl+Shift+P+Q",
            "Ctrl+Alt+Delete",
            "Ctrl+Shift+F25",
            "Ctrl+Shift+中",
        ] {
            assert!(normalize_shortcut(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_round_trip_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(CONFIG_FILE);
        assert_eq!(QuickSearchConfig::load(&path), QuickSearchConfig::default());
        let config = QuickSearchConfig {
            enabled: false,
            shortcut: "Ctrl+Alt+K".into(),
        };
        config.save(&path).unwrap();
        assert_eq!(QuickSearchConfig::load(&path), config);
        // 关掉的开关要保住，只把坏的快捷键换回默认
        std::fs::write(&path, r#"{"enabled":false,"shortcut":"Ctrl+C"}"#).unwrap();
        assert_eq!(
            QuickSearchConfig::load(&path),
            QuickSearchConfig {
                enabled: false,
                ..Default::default()
            }
        );
        std::fs::write(&path, "不是 JSON").unwrap();
        assert_eq!(QuickSearchConfig::load(&path), QuickSearchConfig::default());
    }

    #[test]
    fn hotkey_hides_a_window_that_just_lost_focus() {
        let ms = |n| Some(Duration::from_millis(n));
        assert!(should_hide(true, None));
        assert!(should_hide(false, ms(60)));
        assert!(!should_hide(false, ms(300)));
        assert!(!should_hide(false, None));
    }

    #[test]
    fn launch_arguments() {
        assert_eq!(launch_action(["exe"]), LaunchAction::ShowMain);
        assert_eq!(launch_action(["exe", "--hidden"]), LaunchAction::Hidden);
        assert_eq!(
            launch_action(["exe", "--hidden", "--quick"]),
            LaunchAction::QuickSearch
        );
        assert_eq!(launch_action(["exe", "--other"]), LaunchAction::ShowMain);
    }
}
