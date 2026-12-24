//! 快速搜索的窗口、全局快捷键、托盘，以及“关掉主窗口后留在托盘”。
//!
//! - 小窗第一次用时才建，之后只是隐藏；页面准备好（`quick_ready`）才显示，不闪白。
//! - 快捷键被别的程序占着时不报错退出，把原因放进状态里，由设置页显示。
//! - Wayland 不让程序自己抢全局快捷键，改由用户在系统设置里绑定 `--quick` 启动参数。

use crate::quick_search::{
    normalize_shortcut, should_hide, LaunchAction, QuickSearchConfig, CONFIG_FILE,
};
use crate::DesktopState;
use pw_core::uuid::Uuid;
use pw_proto::local::Request;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const MAIN: &str = "main";
const QUICK: &str = "quick";
const TRAY: &str = "main";
const SIZE: (f64, f64) = (640.0, 420.0);

/// 设置页显示的状态。
#[derive(Debug, Clone, Serialize)]
pub struct QuickSearchState {
    enabled: bool,
    shortcut: String,
    /// 快捷键当前是否真的生效
    active: bool,
    /// 没生效的原因
    error: Option<String>,
    /// Wayland：要在系统设置里绑定 `command`
    wayland: bool,
    /// 弹出小窗的命令
    command: String,
    /// 登录系统后自动在后台启动
    autostart: bool,
}

struct Inner {
    config: QuickSearchConfig,
    /// 已经注册到系统的快捷键
    registered: Option<String>,
    error: Option<String>,
    /// 页面上次自己收起小窗的时间
    hidden_at: Option<Instant>,
}

/// 由 Tauri 管理的状态。
pub struct QuickSearch {
    path: PathBuf,
    inner: Mutex<Inner>,
    /// 改设置要先注册新的再撤旧的，整段串行
    change: Mutex<()>,
    building: AtomicBool,
    page_ready: AtomicBool,
    tray: AtomicBool,
}

impl QuickSearch {
    fn new(path: PathBuf) -> Self {
        let config = QuickSearchConfig::load(&path);
        Self {
            path,
            inner: Mutex::new(Inner {
                config,
                registered: None,
                error: None,
                hidden_at: None,
            }),
            change: Mutex::new(()),
            building: AtomicBool::new(false),
            page_ready: AtomicBool::new(false),
            tray: AtomicBool::new(false),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn enabled(&self) -> bool {
        self.with(|s| s.config.enabled)
    }
}

/// Wayland 会话里全局快捷键不可用。
fn is_wayland() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland"))
}

/// 更新装完重启时带上：重启会沿用原来的启动参数，不加的话 `--hidden` 启动的又会藏进托盘。
#[cfg(target_os = "linux")]
pub const ENV_SHOW_MAIN: &str = "PW_DESKTOP_SHOW_MAIN";

/// 在 `setup` 里调用：读设置、注册快捷键、放托盘，再按启动参数决定显示什么。
pub fn setup(app: &AppHandle, action: LaunchAction) -> tauri::Result<()> {
    let quick = QuickSearch::new(app.path().app_config_dir()?.join(CONFIG_FILE));
    let config = quick.with(|s| s.config.clone());
    app.manage(quick);
    if config.enabled {
        apply_shortcut(app, Some(&config.shortcut));
        add_tray(app);
    }
    #[cfg(target_os = "linux")]
    let action = if std::env::var_os(ENV_SHOW_MAIN).is_some() {
        std::env::remove_var(ENV_SHOW_MAIN);
        LaunchAction::ShowMain
    } else {
        action
    };
    launch(app, action);
    Ok(())
}

/// 冷启动和第二次启动走同一套：没开快速搜索时一律显示主窗口。
pub fn launch(app: &AppHandle, action: LaunchAction) {
    let quick = app.state::<QuickSearch>();
    match action {
        LaunchAction::QuickSearch if quick.enabled() => toggle(app),
        // 没有托盘就没有办法再找回窗口，不能藏着
        LaunchAction::Hidden if quick.enabled() && quick.tray.load(Ordering::Acquire) => {}
        _ => show_main(app),
    }
}

/// 第二次启动：带 `--hidden` 时已经在后台了，不用动。
pub fn second_launch(app: &AppHandle, action: LaunchAction) {
    if action != LaunchAction::Hidden {
        launch(app, action);
    }
}

/// 显示并激活主窗口。
pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        activate(app, window);
    }
}

fn activate(app: &AppHandle, window: WebviewWindow) {
    #[cfg(target_os = "linux")]
    let _ = app.run_on_main_thread(move || crate::tauri_commands::activate_linux(window));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        let _ = window.set_focus();
    }
}

/// 点主窗口的关闭按钮：开着快速搜索且托盘在，就只隐藏；否则退出程序。
pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let tauri::WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let app = window.app_handle();
    let quick = app.state::<QuickSearch>();
    if window.label() == QUICK {
        api.prevent_close();
        close_quick(app);
    } else if quick.enabled() && quick.tray.load(Ordering::Acquire) {
        api.prevent_close();
        let _ = window.hide();
    } else {
        // 隐藏的小窗还在，只关主窗口的话进程不会结束
        app.exit(0);
    }
}

// ---------- 小窗 ----------

/// 从页面以外收起小窗：通知页面清掉搜索词、结果和输了一半的主密码。
fn close_quick(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(QUICK) {
        let _ = w.hide();
        let _ = w.emit_to(QUICK, "quick-close", ());
    }
}

fn toggle(app: &AppHandle) {
    let since_hidden = app
        .state::<QuickSearch>()
        .with(|s| s.hidden_at.take())
        .map(|t| t.elapsed());
    match app.get_webview_window(QUICK) {
        Some(w) if should_hide(w.is_visible().unwrap_or(false), since_hidden) => {
            close_quick(app);
        }
        Some(w) => present(app, &w),
        None => build(app.clone()),
    }
}

/// 建窗要等主线程处理，不能在快捷键和菜单的回调里直接建（Windows 上会卡死），另起一个线程。
fn build(app: AppHandle) {
    if app
        .state::<QuickSearch>()
        .building
        .swap(true, Ordering::AcqRel)
    {
        return;
    }
    std::thread::spawn(move || {
        let built = WebviewWindowBuilder::new(&app, QUICK, WebviewUrl::App("quick.html".into()))
            .title("1e9-PassWord 快速搜索")
            .inner_size(SIZE.0, SIZE.1)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .decorations(false)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .visible(false)
            // 隐藏着建也会抢键盘焦点；显示时再由 activate 要
            .focused(false)
            .build();
        if let Err(e) = built {
            eprintln!("打开快速搜索失败：{e}");
        }
        app.state::<QuickSearch>()
            .building
            .store(false, Ordering::Release);
    });
}

fn present(app: &AppHandle, w: &WebviewWindow) {
    let quick = app.state::<QuickSearch>();
    // 页面还没加载完：加载完会调用 quick_ready，再显示。加载期间功能可能已经被关掉
    if !quick.page_ready.load(Ordering::Acquire) || !quick.enabled() {
        return;
    }
    place(w);
    // 上一次等确认时可能取消过置顶
    let _ = w.set_always_on_top(true);
    let _ = w.emit_to(QUICK, "quick-open", ());
    let _ = w.show();
    activate(app, w.clone());
}

/// 放在鼠标所在屏幕的中间偏上。
fn place(w: &WebviewWindow) {
    let cursor = w.cursor_position().ok();
    let monitors = w.available_monitors().unwrap_or_default();
    let monitor = cursor
        .and_then(|c| {
            monitors.iter().find(|m| {
                let (p, s) = (m.position(), m.size());
                (f64::from(p.x)..f64::from(p.x) + f64::from(s.width)).contains(&c.x)
                    && (f64::from(p.y)..f64::from(p.y) + f64::from(s.height)).contains(&c.y)
            })
        })
        .cloned()
        .or_else(|| w.primary_monitor().ok().flatten());
    let Some(m) = monitor else {
        let _ = w.center();
        return;
    };
    let width = (SIZE.0 * m.scale_factor()) as i32;
    let x = m.position().x + (m.size().width as i32 - width) / 2;
    let y = m.position().y + m.size().height as i32 / 5;
    let _ = w.set_position(PhysicalPosition::new(x, y));
    // 两个屏幕缩放不同时，挪过去的那一下系统会按新缩放改窗口的大小和位置，再定一次
    #[cfg(windows)]
    {
        let height = (SIZE.1 * m.scale_factor()) as u32;
        let _ = w.set_size(tauri::PhysicalSize::new(width as u32, height));
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
}

// ---------- 快捷键 ----------

/// 换成 `next`（`None` = 撤掉）。先注册新的，成功了才撤旧的；失败时旧的照用，原因记进状态。
fn apply_shortcut(app: &AppHandle, next: Option<&str>) -> bool {
    let quick = app.state::<QuickSearch>();
    let old = quick.with(|s| s.registered.clone());
    let next = next.filter(|_| !is_wayland());
    if next.is_some() && next == old.as_deref() {
        quick.with(|s| s.error = None);
        return true;
    }
    if let Some(shortcut) = next {
        let registered = app
            .global_shortcut()
            .on_shortcut(shortcut, |app, _, event| {
                if event.state == ShortcutState::Pressed {
                    toggle(app);
                }
            });
        if registered.is_err() {
            quick.with(|s| {
                s.error = Some(format!("{shortcut} 已被别的程序占用，请换一个快捷键"));
            });
            return false;
        }
    }
    if let Some(old) = old {
        let _ = app.global_shortcut().unregister(old.as_str());
    }
    quick.with(|s| {
        s.registered = next.map(str::to_owned);
        s.error = None;
    });
    true
}

// ---------- 托盘 ----------

/// 放托盘图标。Linux 上缺托盘库时底层会 panic，接住它，当作没有托盘（关窗即退出）。
fn add_tray(app: &AppHandle) {
    if app.tray_by_id(TRAY).is_some() {
        return;
    }
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build_tray(app)));
    let ok = matches!(built, Ok(Ok(())));
    if !ok {
        eprintln!("放托盘图标失败，关闭主窗口后程序会退出");
    }
    app.state::<QuickSearch>().tray.store(ok, Ordering::Release);
}

fn remove_tray(app: &AppHandle) {
    app.state::<QuickSearch>()
        .tray
        .store(false, Ordering::Release);
    let _ = app.remove_tray_by_id(TRAY);
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let menu = Menu::with_items(
        app,
        &[
            &item("quick", "快速搜索")?,
            &item("show", "打开主窗口")?,
            &PredefinedMenuItem::separator(app)?,
            &item("lock", "锁定密码库")?,
            &item("quit", "退出")?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("1e9-PassWord")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "quick" => toggle(app),
            "show" => show_main(app),
            "lock" => {
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = app.state::<DesktopState>().dispatch(Request::Lock);
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

// ---------- 命令 ----------

fn state_of(app: &AppHandle) -> QuickSearchState {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    app.state::<QuickSearch>().with(|s| QuickSearchState {
        enabled: s.config.enabled,
        shortcut: s.config.shortcut.clone(),
        active: s.config.enabled && s.registered.as_deref() == Some(&s.config.shortcut),
        error: s.error.clone(),
        wayland: is_wayland(),
        command: format!("\"{exe}\" --quick"),
        autostart: pw_agent::autostart::desktop_autostart_enabled().unwrap_or(false),
    })
}

/// 查快速搜索的状态。
#[tauri::command]
pub async fn quick_search_state(app: AppHandle) -> QuickSearchState {
    state_of(&app)
}

/// 改开关或快捷键。新快捷键注册不上时保留原来的设置，返回原因。
#[tauri::command]
pub async fn quick_search_set(
    app: AppHandle,
    enabled: bool,
    shortcut: String,
) -> Result<QuickSearchState, String> {
    let shortcut = normalize_shortcut(&shortcut)?;
    tauri::async_runtime::spawn_blocking(move || {
        let quick = app.state::<QuickSearch>();
        let _serial = quick.change.lock().unwrap_or_else(|p| p.into_inner());
        let (before, before_key, before_error) =
            quick.with(|s| (s.config.clone(), s.registered.clone(), s.error.clone()));
        let changed_key = shortcut != before.shortcut;
        if !apply_shortcut(&app, enabled.then_some(shortcut.as_str())) && changed_key {
            // 换键失败：旧的维持原样，状态里不留这次的错误
            return Err(quick
                .with(|s| std::mem::replace(&mut s.error, before_error))
                .unwrap_or_else(|| "快捷键没有换成".into()));
        }
        let config = QuickSearchConfig { enabled, shortcut };
        if let Err(e) = config.save(&quick.path) {
            // 没存下来就整个退回去，免得现在生效、重启后又变回来
            if apply_shortcut(&app, before_key.as_deref()) {
                quick.with(|s| s.error = before_error);
            } else {
                // 旧的刚被别的程序占走：新的也撤掉，留下原因
                let taken = quick.with(|s| s.error.take());
                apply_shortcut(&app, None);
                quick.with(|s| s.error = taken);
            }
            return Err(e);
        }
        quick.with(|s| s.config = config);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if enabled {
                add_tray(&handle);
            } else {
                remove_tray(&handle);
                close_quick(&handle);
            }
            let _ = tx.send(());
        });
        let _ = rx.recv();
        Ok(state_of(&app))
    })
    .await
    .map_err(|_| "桌面程序内部任务异常结束".to_string())?
}

/// 开关“登录系统后自动在后台启动”。
#[tauri::command]
pub async fn desktop_autostart_set(app: AppHandle, on: bool) -> Result<QuickSearchState, String> {
    let exe = std::env::current_exe().map_err(|e| format!("取程序路径失败：{e}"))?;
    pw_agent::autostart::set_desktop_autostart(&exe, on).map_err(|e| e.to_string())?;
    Ok(state_of(&app))
}

/// 小窗的页面准备好了，第一次显示。
#[tauri::command]
pub async fn quick_ready(app: AppHandle) {
    app.state::<QuickSearch>()
        .page_ready
        .store(true, Ordering::Release);
    if let Some(w) = app.get_webview_window(QUICK) {
        present(&app, &w);
    }
}

/// 收起小窗。
#[tauri::command]
pub async fn quick_hide(app: AppHandle) {
    if let Some(w) = app.get_webview_window(QUICK) {
        app.state::<QuickSearch>()
            .with(|s| s.hidden_at = Some(Instant::now()));
        let _ = w.hide();
    }
}

/// 把键盘焦点拿回小窗（本机确认框关掉以后）。
#[tauri::command]
pub async fn quick_focus(app: AppHandle) {
    // 等确认的时候可能已经收起，不能又弹出来
    if let Some(w) = app.get_webview_window(QUICK) {
        if w.is_visible().unwrap_or(false) {
            activate(&app, w);
        }
    }
}

/// 开始或结束等本机确认。小窗平时置顶，会盖住系统的确认框，等确认时让开。
#[tauri::command]
pub async fn quick_confirming(app: AppHandle, on: bool) {
    if let Some(w) = app.get_webview_window(QUICK) {
        let _ = w.set_always_on_top(!on);
        #[cfg(windows)]
        if on {
            if let Ok(hwnd) = w.hwnd() {
                pw_agent::confirm::focus_next_dialog(hwnd.0 as isize);
            }
        }
    }
}

/// 收起小窗，打开主窗口；带条目编号就跳到那个条目。
#[tauri::command]
pub async fn quick_open_main(app: AppHandle, item_id: Option<Uuid>) {
    if let Some(w) = app.get_webview_window(QUICK) {
        let _ = w.hide();
    }
    show_main(&app);
    if let Some(id) = item_id {
        let _ = app.emit_to(MAIN, "open-item", id);
    }
}
