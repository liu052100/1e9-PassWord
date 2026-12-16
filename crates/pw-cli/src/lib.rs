//! # pw-cli — 可执行文件 `pw`
//!
//! 命令行（[`cli`] / [`commands`]）、MCP 服务（[`mcp`]）、浏览器原生消息桥（[`native_host`]）、
//! `pw agent` 启动入口（[`agent_cmd`]）。都通过本机通道（[`client`]）和 pw agent 交互。

#![warn(missing_docs)]

// 保留公开的 Debug 实现，避免工具、命令参数和输出在诊断信息中泄露明文。
macro_rules! redacted_debug {
    ($($ty:ty),+ $(,)?) => {$(
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($ty), "(***)"))
            }
        }
    )+};
}

redacted_debug!(
    cli::Command,
    cli::AddArgs,
    cli::EditArgs,
    cli::ServerCmd,
    mcp::RunArgs,
    mcp::FieldArg,
    mcp::CreateArgs,
    mcp::UpdateArgs,
    runner::EnvPlan,
    runner::RunOutcome,
);

pub mod agent_cmd;
pub mod cli;
pub mod client;
pub mod commands;
pub mod emergency_kit;
pub mod error;
#[cfg(windows)]
mod installer;
#[cfg(target_os = "linux")]
mod integration;
pub mod lookup;
pub mod mask;
pub mod mcp;
pub mod native_host;
pub mod prompt;
pub mod runner;

use clap::Parser;
use error::CliError;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("创建 tokio 运行时")
}

fn report(err: &CliError, json: bool) -> i32 {
    if json {
        let mut value = serde_json::json!({"error":{"code":err.code(),"message":err.to_string()}});
        if let CliError::Agent(e) = err {
            if !e.devices.is_empty() {
                value["error"]["devices"] = serde_json::json!(e.devices);
            }
        }
        println!("{value}");
    } else if let CliError::Agent(e) = err {
        for d in &e.devices {
            eprintln!("{}  {:?}  {}", d.name, d.platform, d.id);
        }
    }
    eprintln!("pw：{err}");
    err.exit_code()
}

// 浏览器按 native messaging 清单的 allowed_origins 授权。argv 只能核对清单中的来源，不能认证调用者。
fn valid_browser_args(args: &[String]) -> bool {
    let Some(origin) = args.first() else {
        return true;
    };
    if origin != "chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/" {
        return false;
    }
    match &args[1..] {
        [] => true,
        [arg] => arg
            .strip_prefix("--parent-window=")
            .is_some_and(|s| s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u64>().is_ok()),
        _ => false,
    }
}

/// `pw` 的入口，返回退出码。
pub fn main_entry() -> i32 {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args
        .get(1)
        .is_some_and(|s| s.to_string_lossy().starts_with("chrome-extension://"))
    {
        args.insert(1, "native-host".into());
    }
    let args_have_password_input =
        args.iter()
            .skip(1)
            .find(|s| *s != "--json")
            .is_some_and(|cmd| {
                matches!(
                    cmd.to_str(),
                    Some("init" | "unlock" | "join" | "passwd" | "backup" | "share")
                )
            });
    let sharing = args
        .iter()
        .skip(1)
        .find(|s| *s != "--json")
        .is_some_and(|s| s == "share");
    let cli = match cli::Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            // clap 的用法错误可能原样回显误传的位置参数（例如主密码）。
            if e.use_stderr() && sharing {
                eprintln!("pw share 参数错误，链接和核对码请在提示时隐藏输入。");
            } else if e.use_stderr() && args_have_password_input {
                eprintln!("pw：参数错误，主密码请从终端或 --password-stdin 输入。");
            } else {
                let _ = e.print();
            }
            return e.exit_code();
        }
    };
    let json = cli.json;
    let result = match cli.command {
        #[cfg(target_os = "linux")]
        cli::Command::SetupIntegration { remove } => integration::setup(remove).map(|_| 0),
        #[cfg(windows)]
        cli::Command::Installer { action } => match action {
            cli::InstallerAction::Finish { expect_version } => installer::finish(&expect_version),
            cli::InstallerAction::Remove => installer::remove(),
        }
        .map(|_| 0),
        cli::Command::Agent {
            action: Some(action),
            ..
        } => agent_cmd::autostart(action).map(|_| 0),
        cli::Command::Agent { detach: true, .. } => runtime()
            .block_on(client::connect_timeout(async {
                Ok(agent_cmd::spawn_detached().await?)
            }))
            .map(|_| {
                if !json {
                    println!("pw agent 已在后台启动。");
                }
                0
            })
            .map_err(CliError::from),
        cli::Command::Agent { detach: false, .. } => agent_cmd::run_foreground().map(|_| 0),
        cli::Command::Mcp { http, port } => runtime()
            .block_on(mcp::run(
                http.then_some(port.unwrap_or(pw_proto::local::MCP_HTTP_PORT)),
            ))
            .map(|_| 0),
        cli::Command::NativeHost { args } if !valid_browser_args(&args) => {
            eprintln!("pw native-host：浏览器启动参数格式错误");
            return error::EXIT_USAGE;
        }
        cli::Command::NativeHost { .. } => match runtime().block_on(native_host::run()) {
            Ok(()) => Ok(0),
            Err(e) => {
                eprintln!("pw native-host：{e}");
                return e.exit_code();
            }
        },
        command => runtime().block_on(commands::dispatch(command, json)),
    };
    match result {
        Ok(code) => code,
        Err(e) => report(&e, json),
    }
}
