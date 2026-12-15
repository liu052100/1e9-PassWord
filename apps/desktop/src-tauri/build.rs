use std::path::Path;

fn main() {
    // 保证前端尚未执行 npm run build 的干净检出中 cargo test --workspace 也能通过编译
    let dist_dir = Path::new("../dist");
    if !dist_dir.exists() {
        let _ = std::fs::create_dir_all(dist_dir);
        let placeholder = dist_dir.join("index.html");
        if !placeholder.exists() {
            let _ = std::fs::write(&placeholder, "<!doctype html><html><body></body></html>");
        }
    }

    if std::env::var_os("CARGO_FEATURE_TAURI_APP").is_some() {
        tauri_build::build();
    }
}
