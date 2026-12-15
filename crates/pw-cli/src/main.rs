//! `pw`：1e9-PassWord 命令行。实现都在库 `pw_cli` 里。

fn main() {
    std::process::exit(pw_cli::main_entry());
}
