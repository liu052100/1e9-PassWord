#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

fn main() {
    #[cfg(feature = "tauri-app")]
    pw_desktop::run_tauri_app();

    #[cfg(not(feature = "tauri-app"))]
    {
        let info = pw_desktop::DesktopState::new().info();
        println!("pw-desktop headless check: {}", info.pipe_path);
    }
}
