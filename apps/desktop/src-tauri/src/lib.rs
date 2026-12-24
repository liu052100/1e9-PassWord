//! 1e9-PassWord 桌面端核心桥接层（Tauri 2 + `pw-proto` 本机通道）。
//!
//! 严格禁止 `unsafe`，桌面进程本身不持久化或保管任何加密主密钥。

#![forbid(unsafe_code)]

pub mod clipboard;
pub mod ipc;
pub mod mcp_clients;
pub mod mock_agent;
pub mod quick_search;
#[cfg(feature = "tauri-app")]
mod quick_window;

use clipboard::ClipboardGuard;
use ipc::{resolve_endpoint, spawn_pw_agent_detached, LocalChannelClient, TransportError};
use mock_agent::MockAgentCore;
use pw_core::clock::SystemClock;
use pw_core::password::PasswordPolicy;
use pw_core::uuid::Uuid;
use pw_proto::local::{
    FieldTarget, HelloReply, Request, Response, RevealPurpose, RevealRequest, TotpRequest,
    PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;

/// 剪贴板自动清空默认秒数（需求 §7.1 / DESIGN.md §8.8：固定 30 秒）。
pub const CLIPBOARD_CLEAR_SECS: u64 = 30;

/// 前端查询桌面运行环境返回的信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopInfo {
    /// 窗口平台标签
    pub platform: String,
    /// 只有窗口材质确实启用后，前端才可透出系统背景。
    pub material: String,
    /// 本机通道命名管道或 Unix socket 路径
    pub pipe_path: String,
    /// 当前是否运行在内置 `mock-agent` 模式
    pub mock_mode: bool,
}

/// 机密复制成功后的前端回执（不含明文值）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CopyAck {
    /// 多少秒后清空剪贴板
    pub clear_after_secs: u64,
}

/// 机密复制命令的参数（由 Rust 端直接向 agent 请求明文并写入系统剪贴板）。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum SecretCopySource {
    /// 复制条目的某个字段
    Field {
        /// 条目编号
        item_id: Uuid,
        /// 字段编号
        field_id: String,
        /// 可选历史版本
        #[serde(default)]
        version: Option<u64>,
    },
    /// 复制一次性验证码
    Totp {
        /// 字段目标
        target: FieldTarget,
    },
    /// 生成随机密码并直接复制
    GeneratedPassword {
        /// 密码策略
        #[serde(default)]
        policy: PasswordPolicy,
    },
}

enum BackendKind {
    Real(LocalChannelClient),
    Mock(Box<Mutex<MockAgentCore>>),
}

/// 桌面端应用全局共享状态。
pub struct DesktopState {
    backend: BackendKind,
    clipboard: ClipboardGuard,
    platform_tag: Mutex<String>,
}

impl DesktopState {
    /// 按编译期 feature `mock-agent` 或（仅调试构建）环境变量 `PW_DESKTOP_MOCK_AGENT=1` 初始化状态。
    ///
    /// 正式构建不认这个环境变量：否则同一用户下的其他程序设个环境变量，就能让桌面程序悄悄连上
    /// 假代理，用户却以为在用真密码库（例如在假界面里输入真主密码）。
    pub fn new() -> Self {
        let use_mock = cfg!(feature = "mock-agent")
            || cfg!(debug_assertions)
                && std::env::var("PW_DESKTOP_MOCK_AGENT")
                    .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);

        let backend = if use_mock {
            let init_flag = std::env::var("PW_MOCK_UNINITIALIZED")
                .map(|v| v != "1")
                .unwrap_or(true);
            let locked_flag = std::env::var("PW_MOCK_LOCKED")
                .map(|v| v == "1")
                .unwrap_or(false);
            BackendKind::Mock(Box::new(Mutex::new(MockAgentCore::new_seeded(
                init_flag,
                locked_flag,
                &SystemClock,
            ))))
        } else {
            BackendKind::Real(LocalChannelClient::new())
        };

        Self {
            backend,
            clipboard: ClipboardGuard::default(),
            platform_tag: Mutex::new(std::env::consts::OS.to_owned()),
        }
    }

    /// 设置实际生效的窗口平台标签。
    pub fn set_platform_tag(&self, tag: impl Into<String>) {
        *self.platform_tag.lock().unwrap_or_else(|p| p.into_inner()) = tag.into();
    }

    /// 获取桌面环境信息。
    pub fn info(&self) -> DesktopInfo {
        let (pipe_path, mock_mode) = match &self.backend {
            BackendKind::Real(client) => (client.endpoint(), false),
            BackendKind::Mock(_) => (format!("{} (mock-agent)", resolve_endpoint()), true),
        };
        let platform = self
            .platform_tag
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        DesktopInfo {
            material: if platform == "win11-mica" {
                "mica"
            } else {
                "none"
            }
            .to_owned(),
            platform,
            pipe_path,
            mock_mode,
        }
    }

    /// 转发请求到 `pw agent` 或 `mock-agent`。
    pub fn dispatch(&self, request: Request) -> Result<Response, TransportError> {
        match &self.backend {
            BackendKind::Real(client) => client.send(request),
            BackendKind::Mock(core) => {
                let mut guard = core.lock().unwrap_or_else(|p| p.into_inner());
                let mut rng = pw_core::rng::os_rng();
                Ok(guard.handle(request, &SystemClock, &mut rng))
            }
        }
    }

    /// 启动 `pw agent --detach` 并等待本机通道就绪。
    pub fn start_agent(&self) -> Result<HelloReply, String> {
        match &self.backend {
            BackendKind::Mock(core) => {
                let guard = core.lock().unwrap_or_else(|p| p.into_inner());
                let (initialized, locked) = guard.peek_init_locked();
                Ok(HelloReply {
                    agent_version: "0.1.0-mock".into(),
                    protocol_version: PROTOCOL_VERSION,
                    initialized,
                    locked,
                })
            }
            BackendKind::Real(client) => {
                spawn_pw_agent_detached(None)?;
                for _ in 0..20 {
                    if let Ok(reply) = client.handshake() {
                        return Ok(reply);
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                client.handshake().map_err(|e| e.to_string())
            }
        }
    }

    /// 通过 agent 读取机密并写入剪贴板（30 秒后自动清空）。
    pub fn copy_secret_via_agent(&self, source: SecretCopySource) -> Result<CopyAck, String> {
        let req = match source {
            SecretCopySource::Field {
                item_id,
                field_id,
                version,
            } => Request::Reveal(RevealRequest {
                item_id,
                field_ids: vec![field_id],
                version,
                purpose: RevealPurpose::Copy,
            }),
            SecretCopySource::Totp { target } => Request::Totp(TotpRequest { target }),
            SecretCopySource::GeneratedPassword { policy } => Request::GeneratePassword(policy),
        };

        let resp = self.dispatch(req).map_err(|e| e.to_string())?;
        let secret_str = match resp {
            Response::Revealed(rev) => rev
                .fields
                .into_iter()
                .next()
                .map(|f| f.value)
                .ok_or_else(|| "找不到要复制的字段".to_string())?,
            Response::Totp(totp) => totp.code,
            Response::Password(pw) => pw.value,
            Response::Denied(d) => {
                return Err(if d.message.is_empty() {
                    "本机高敏感确认未通过".into()
                } else {
                    d.message
                })
            }
            Response::Error(err) => return Err(err.message),
            _ => return Err("收到预期外的响应类型".into()),
        };

        self.clipboard.copy_secret(
            secret_str.expose(),
            Duration::from_secs(CLIPBOARD_CLEAR_SECS),
        )?;

        Ok(CopyAck {
            clear_after_secs: CLIPBOARD_CLEAR_SECS,
        })
    }

    /// 复制前端已经持有的机密文本（例如初始化时刚生成的额外密钥）：同样排除剪贴板历史、30 秒后清除。
    pub fn copy_secret_text(&self, text: &str) -> Result<CopyAck, String> {
        self.clipboard
            .copy_secret(text, Duration::from_secs(CLIPBOARD_CLEAR_SECS))?;
        Ok(CopyAck {
            clear_after_secs: CLIPBOARD_CLEAR_SECS,
        })
    }

    /// 复制非机密文本（如 `pw://` 引用、用户名、网址）。
    pub fn copy_plain(&self, text: &str) -> Result<(), String> {
        self.clipboard.copy_plain(text)
    }

    /// 程序退出时调用：还在 30 秒倒计时里的机密立即清除。
    pub fn clear_pending_clipboard(&self) {
        self.clipboard.clear_pending_now();
    }
}

#[test]
fn material_is_opaque_until_mica_succeeds() {
    let state = DesktopState::new();
    assert_eq!(
        serde_json::to_value(state.info()).unwrap()["material"],
        "none"
    );
    state.set_platform_tag("win11-mica");
    assert_eq!(
        serde_json::to_value(state.info()).unwrap()["material"],
        "mica"
    );
}

impl Default for DesktopState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "tauri-app")]
mod tauri_commands {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::{Emitter, Manager, State};

    static UPDATING: AtomicBool = AtomicBool::new(false);

    struct UpdateGuard;

    impl UpdateGuard {
        fn acquire() -> Result<Self, String> {
            if UPDATING.swap(true, Ordering::Acquire) {
                return Err("正在更新".into());
            }
            Ok(Self)
        }
    }

    impl Drop for UpdateGuard {
        fn drop(&mut self) {
            UPDATING.store(false, Ordering::Release);
        }
    }

    #[cfg(test)]
    #[tokio::test]
    async fn update_guard_excludes_checks_and_installs_and_allows_retry() {
        let guard = UpdateGuard::acquire().unwrap();
        assert_eq!(update_check(None).await.err().as_deref(), Some("正在更新"));
        assert_eq!(UpdateGuard::acquire().err().as_deref(), Some("正在更新"));
        drop(guard);
        assert!(UpdateGuard::acquire().is_ok());
    }

    /// 用系统浏览器打开项目 GitHub 仓库（地址写死在 pw-update，界面不能传地址）。
    #[tauri::command]
    pub async fn open_repo() -> Result<(), String> {
        pw_update::open_repo()
    }

    #[tauri::command]
    pub async fn update_check(mirror: Option<String>) -> Result<pw_update::UpdateInfo, String> {
        let _guard = UpdateGuard::acquire()?;
        Ok(pw_update::check(env!("CARGO_PKG_VERSION"), mirror.as_deref()).await)
    }

    #[tauri::command]
    pub async fn update_install(
        app: tauri::AppHandle,
        expected_version: String,
        mirror: Option<String>,
    ) -> Result<(), String> {
        let _guard = UpdateGuard::acquire()?;
        pw_update::require_public_key()?;
        let info = pw_update::check(env!("CARGO_PKG_VERSION"), mirror.as_deref()).await;
        let asset = info.confirmed_asset(&expected_version)?;
        let notify = app.clone();
        let progress = move |event| {
            let _ = notify.emit("update-progress", event);
        };
        let package = pw_update::download(asset, &progress).await?;
        let warning =
            tauri::async_runtime::spawn_blocking(move || pw_update::install(package, progress))
                .await
                .map_err(|_| "更新安装任务异常结束".to_string())??;
        if let Some(message) = warning {
            let _ = app.emit("update-warning", message);
        }
        #[cfg(windows)]
        app.exit(0);
        #[cfg(target_os = "linux")]
        {
            std::env::set_var(quick_window::ENV_SHOW_MAIN, "1");
            app.request_restart();
        }
        Ok(())
    }

    #[tauri::command]
    pub fn desktop_info(state: State<'_, DesktopState>) -> DesktopInfo {
        state.info()
    }

    /// 本机通道是同步阻塞 IO（高敏感确认最长等 60 秒），放到阻塞线程池里跑，不占异步运行时的工作线程。
    async fn blocking<T: Send + 'static>(
        app: tauri::AppHandle,
        f: impl FnOnce(&DesktopState) -> T + Send + 'static,
    ) -> Result<T, String> {
        tauri::async_runtime::spawn_blocking(move || f(&app.state::<DesktopState>()))
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())
    }

    #[tauri::command]
    pub async fn agent_request(
        app: tauri::AppHandle,
        request: Request,
    ) -> Result<Response, TransportError> {
        blocking(app, move |s| s.dispatch(request))
            .await
            .map_err(|message| TransportError::Io { message })?
    }

    #[tauri::command]
    pub async fn start_agent(app: tauri::AppHandle) -> Result<HelloReply, String> {
        blocking(app, |s| s.start_agent()).await?
    }

    #[tauri::command]
    pub async fn copy_secret(
        app: tauri::AppHandle,
        source: SecretCopySource,
    ) -> Result<CopyAck, String> {
        blocking(app, move |s| s.copy_secret_via_agent(source)).await?
    }

    #[tauri::command]
    pub async fn copy_secret_text(app: tauri::AppHandle, text: String) -> Result<CopyAck, String> {
        let text = zeroize::Zeroizing::new(text);
        blocking(app, move |s| s.copy_secret_text(&text)).await?
    }

    #[tauri::command]
    pub fn copy_plain(state: State<'_, DesktopState>, text: String) -> Result<(), String> {
        state.copy_plain(&text)
    }

    #[tauri::command]
    pub async fn pick_open_file(
        app: tauri::AppHandle,
        title: String,
        extensions: Vec<String>,
    ) -> Result<Option<String>, String> {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = std::sync::mpsc::channel();
        let mut builder = app.dialog().file().set_title(&title);
        if !extensions.is_empty() {
            let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            builder = builder.add_filter(&title, &ext_refs);
        }
        builder.pick_file(move |picked| {
            let _ = tx.send(picked.map(|f| f.to_string()));
        });
        // 等对话框结果是阻塞的，放到阻塞线程池里等
        tauri::async_runtime::spawn_blocking(move || rx.recv())
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())?
            .map_err(|e| format!("文件选择框已取消：{e}"))
    }

    #[tauri::command]
    pub async fn pick_save_file(
        app: tauri::AppHandle,
        title: String,
        default_name: String,
    ) -> Result<Option<String>, String> {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = std::sync::mpsc::channel();
        app.dialog()
            .file()
            .set_title(&title)
            .set_file_name(&default_name)
            .save_file(move |picked| {
                let _ = tx.send(picked.map(|f| f.to_string()));
            });
        // 等对话框结果是阻塞的，放到阻塞线程池里等
        tauri::async_runtime::spawn_blocking(move || rx.recv())
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())?
            .map_err(|e| format!("文件保存框已取消：{e}"))
    }

    #[tauri::command]
    pub async fn pick_folder(
        app: tauri::AppHandle,
        title: String,
    ) -> Result<Option<String>, String> {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = std::sync::mpsc::channel();
        app.dialog()
            .file()
            .set_title(&title)
            .pick_folder(move |picked| {
                let _ = tx.send(picked.map(|f| f.to_string()));
            });
        // 等对话框结果是阻塞的，放到阻塞线程池里等
        tauri::async_runtime::spawn_blocking(move || rx.recv())
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())?
            .map_err(|e| format!("目录选择框已取消：{e}"))
    }

    #[tauri::command]
    pub async fn pw_cli_info() -> Result<mcp_clients::PwCliInfo, String> {
        tauri::async_runtime::spawn_blocking(mcp_clients::get_pw_cli_info)
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())
    }

    #[tauri::command]
    pub async fn mcp_clients() -> Result<Vec<mcp_clients::McpClientInfo>, String> {
        tauri::async_runtime::spawn_blocking(mcp_clients::detect_mcp_clients)
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())
    }

    #[tauri::command]
    pub async fn mcp_client_install(
        id: String,
    ) -> Result<mcp_clients::McpClientInstallResult, String> {
        tauri::async_runtime::spawn_blocking(move || mcp_clients::install_mcp_client(&id))
            .await
            .map_err(|_| "桌面程序内部任务异常结束".to_string())?
    }

    #[cfg(target_os = "linux")]
    pub fn activate_linux(window: tauri::WebviewWindow) {
        use gtk::prelude::*;
        let Ok(gtk) = window.gtk_window() else { return };
        // 从托盘菜单来时已经在主线程上，前面的 show() 还排在队里；对没显示的窗口请求激活拿不到焦点
        // 窗口建的时候不要焦点（免得隐藏着也抢），库要等画过一次才恢复，第一次显示就晚了
        gtk.set_accept_focus(true);
        gtk.show_all();
        // Cinnamon 会忽略旧时间戳的激活请求。用 X 服务器当前时间恢复最小化窗口。
        if let Some(x11) = gtk
            .window()
            .and_then(|w| w.downcast::<gdkx11::X11Window>().ok())
        {
            gtk.add_events(gtk::gdk::EventMask::PROPERTY_CHANGE_MASK);
            gtk.present_with_time(gdkx11::x11_get_server_time(&x11));
        } else {
            gtk.present();
        }
    }

    /// 只有 Windows 11 成功启用 Mica 时使用半透明画布。
    pub fn run_tauri_app() {
        let desktop_state = DesktopState::new();
        tauri::Builder::default()
            .plugin(
                tauri_plugin_single_instance::Builder::new()
                    // D-Bus 名称的每段都不能以数字开头。
                    .dbus_id("uno.pw1e9.password")
                    .callback(|app, args, _| {
                        quick_window::second_launch(app, quick_search::launch_action(&args));
                    })
                    .build(),
            )
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_global_shortcut::Builder::new().build())
            .manage(desktop_state)
            .setup(|app| {
                #[cfg(target_os = "windows")]
                if let Some(window) = app.get_webview_window("main") {
                    if window_vibrancy::apply_mica(&window, None).is_ok() {
                        app.state::<DesktopState>().set_platform_tag("win11-mica");
                    }
                }
                // 主窗口默认不显示，由启动参数决定
                quick_window::setup(app.handle(), quick_search::launch_action(std::env::args()))?;
                Ok(())
            })
            .on_window_event(quick_window::on_window_event)
            .invoke_handler(tauri::generate_handler![
                desktop_info,
                agent_request,
                start_agent,
                copy_secret,
                copy_secret_text,
                copy_plain,
                pick_open_file,
                pick_save_file,
                pick_folder,
                pw_cli_info,
                mcp_clients,
                mcp_client_install,
                update_check,
                update_install,
                open_repo,
                quick_window::quick_search_state,
                quick_window::quick_search_set,
                quick_window::desktop_autostart_set,
                quick_window::quick_ready,
                quick_window::quick_hide,
                quick_window::quick_focus,
                quick_window::quick_confirming,
                quick_window::quick_open_main,
            ])
            .build(tauri::generate_context!())
            .expect("启动 1e9-PassWord 桌面程序失败")
            .run(|app, event| {
                if let tauri::RunEvent::Exit = event {
                    // 退出前清掉还没到 30 秒的机密，免得进程退出后留在剪贴板上
                    app.state::<DesktopState>().clear_pending_clipboard();
                }
            });
    }
}

#[cfg(feature = "tauri-app")]
pub use tauri_commands::run_tauri_app;
