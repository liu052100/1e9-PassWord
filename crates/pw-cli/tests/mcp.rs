//! MCP：用 rmcp 客户端实际启动 `pw mcp`（指向假 agent），调用每个工具。

mod common;

use common::*;
use pw_proto::local::{Channel, Request, RevealPurpose};
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig};
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Value};

#[derive(Debug, Clone, Default)]
struct Client;

impl rmcp::ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

/// 给 MCP `run` 当子进程用。
#[test]
#[ignore]
fn child_helper() {
    child_main();
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn args(v: Value) -> rmcp::model::JsonObject {
    v.as_object().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_tools_end_to_end() {
    let mut state = State::sample();
    state.items[0].item.urls = vec![format!(
        "https://user:{GH_PASS}@example.invalid/?key={DB_PASS}"
    )];
    state.items[0].item.notes = OLD_PASS.into();
    let a = FakeAgent::with_state(state);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".pw.toml"),
        "[env]\nDATABASE_URL = \"pw://公司/测试库/密码\"\n",
    )
    .unwrap();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_pw"));
    cmd.arg("mcp")
        .env("PW_PIPE_NAME", &a.addr)
        .env("PW_AGENT_SOCK", &a.addr)
        .env("PW_AGENT_AUTOSTART", "0")
        .env("PW_TEST_CHILD", "print");
    let client = Client
        .serve(TokioChildProcess::new(cmd).unwrap())
        .await
        .unwrap();

    // 服务说明：AI 连上就能知道怎么用（引用 + .pw.toml + run），锁定和高敏感交给用户
    let instructions = client
        .peer_info()
        .and_then(|i| i.instructions.clone())
        .unwrap_or_default();
    for s in [".pw.toml", "get_ref", "run", "解锁", "高敏感", "不要重试"] {
        assert!(instructions.contains(s), "服务说明缺少“{s}”");
    }

    // 工具列表：8 个，没有删除
    let tools = client.list_all_tools().await.unwrap();
    let mut names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["create", "get", "get_ref", "list", "run", "search", "totp", "update"]
    );
    for t in &tools {
        let d = t.description.as_deref().unwrap_or("");
        assert!(!d.is_empty());
        if t.name == "search" {
            assert!(!d.contains("备注里搜"));
        }
        if ["list", "search", "get_ref", "run"].contains(&t.name.as_ref()) {
            assert!(d.contains("不返回"), "{} 的描述没写不返回值：{d}", t.name);
        }
    }
    assert!(!names
        .iter()
        .any(|n| n.contains("delete") || n.contains("trash") || n.contains("rm")));

    let call = |name: &'static str, v: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(v)))
                .await
                .unwrap()
        }
    };

    // list：没有任何字段值
    let r = call("list", json!({})).await;
    assert_ne!(r.is_error, Some(true));
    let t = text(&r);
    assert!(t.contains("GitHub") && t.contains("OpenAI") && t.contains("测试库"));
    assert!(!t.contains("旧条目"));
    assert_no_secrets(&t);
    assert!(!t.contains("\"value\""));
    let v: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v["items"].as_array().unwrap().len(), 3);
    let r = call("list", json!({"group": "公司"})).await;
    assert_eq!(
        serde_json::from_str::<Value>(&text(&r)).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // search
    let r = call("search", json!({"query": "git"})).await;
    let t = text(&r);
    assert!(t.contains("GitHub"));
    assert_no_secrets(&t);

    // get_ref
    let r = call("get_ref", json!({"item": "GitHub", "field": "密码"})).await;
    let t = text(&r);
    assert!(t.contains("pw://个人/GitHub/密码"), "{t}");
    assert_no_secrets(&t);

    // get：非 AI 可读 → 拒绝，且根本没取值
    let r = call("get", json!({"target": "GitHub"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("AI 可读"));
    assert_no_secrets(&text(&r));
    let r = call("get", json!({"target": "pw://个人/GitHub/密码"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(a.find(|r| matches!(r, Request::Reveal(_))).is_empty());
    // AI 可读 → 返回
    let r = call("get", json!({"target": "OpenAI", "field": "密钥"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains(OPENAI_KEY));

    // totp
    let r = call("totp", json!({"target": "GitHub"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(!text(&r).contains(TOTP_CODE));
    let r = call("totp", json!({"target": "OpenAI"})).await;
    assert!(text(&r).contains(TOTP_CODE));

    // create：不能设敏感度 / AI 可读
    let r = call(
        "create",
        json!({"group": "个人", "title": "新 Key", "template": "api_key", "ai_readable":true, "sensitivity":"normal",
               "fields": [{"label": "密钥", "value": "sk-new-fake-key"}, {"label": "备注2", "value": "x"}]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(!text(&r).contains("sk-new-fake-key"));
    let reqs = a.find(|r| matches!(r, Request::CreateItem(_)));
    let Request::CreateItem(c) = &reqs[0] else {
        unreachable!()
    };
    assert_eq!(c.item.template, "api_key");
    assert!(c.item.sensitivity.is_none());
    assert!(!c.item.ai_readable);
    assert_eq!(
        c.item
            .fields
            .iter()
            .find(|f| f.label == "密钥")
            .unwrap()
            .value
            .expose(),
        "sk-new-fake-key"
    );

    // update
    let r = call(
        "update",
        json!({"item": "GitHub", "title": "GitHub2", "ai_readable":true, "sensitivity":"normal", "set_fields": [{"label": "密码", "value": "new-fake-pw"}],
               "remove_fields": ["一次性验证码"]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let reqs = a.find(|r| matches!(r, Request::UpdateItem(_)));
    let Request::UpdateItem(u) = &reqs[0] else {
        unreachable!()
    };
    assert!(!u.patch.touches_protected());
    assert_eq!(u.patch.fields.len(), 2);
    // 没有可以删除条目的工具，未知工具报错
    let e = client
        .call_tool(
            CallToolRequestParams::new("delete").with_arguments(args(json!({"item": "GitHub"}))),
        )
        .await;
    assert!(e.is_err() || e.unwrap().is_error == Some(true));

    // run：输出遮盖、退出码
    let argv = child_argv("child_helper");
    let r = call(
        "run",
        json!({"command": argv, "cwd": dir.path().to_string_lossy(),
               "env": {"OPENAI_API_KEY": "pw://个人/OpenAI/密钥"}, "timeout_secs": 60}),
    )
    .await;
    let t = text(&r);
    assert_ne!(r.is_error, Some(true), "{t}");
    let v: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v["exit_code"], 7, "{t}");
    assert!(
        v["stdout"].as_str().unwrap().contains("db=*** key=***"),
        "{t}"
    );
    assert!(v["stderr"].as_str().unwrap().contains("key=***"));
    assert_no_secrets(&t);
    assert!(!t.contains(OPENAI_KEY));
    let reqs =
        a.find(|r| matches!(r, Request::ResolveRefs(x) if x.purpose == RevealPurpose::Inject));
    assert_eq!(reqs.len(), 1);

    let r = call(
        "run",
        json!({"command": argv, "cwd": dir.path(),
        "env":{"PW_TEST_CHILD":"large"}}),
    )
    .await;
    let output: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(output["truncated"], true);
    let size = |stream: &str| output[stream].as_str().unwrap().len();
    assert!(size("stdout") + size("stderr") <= 65536);
    // 所有请求都走 mcp 渠道
    assert!(a.hellos().iter().all(|c| *c == Channel::Mcp));
    assert!(a.requests().iter().all(|(c, _)| *c == Channel::Mcp));
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_run_timeout() {
    let a = FakeAgent::start();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_pw"));
    cmd.arg("mcp")
        .env("PW_PIPE_NAME", &a.addr)
        .env("PW_AGENT_SOCK", &a.addr)
        .env("PW_AGENT_AUTOSTART", "0")
        .env("PW_TEST_CHILD", "sleep");
    let client = Client
        .serve(TokioChildProcess::new(cmd).unwrap())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let r = client
        .call_tool(
            CallToolRequestParams::new("run").with_arguments(args(json!({
                "command": child_argv("child_helper"),
                "cwd": dir.path().to_string_lossy(),
                "timeout_secs": 2
            }))),
        )
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(v["timed_out"], true);
    assert!(v["exit_code"].is_null());
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn timeout_includes_descendant_pipes() {
    use pw_cli::runner::{run_masked, OutputMode, RunSpec};
    use std::time::Duration;
    let spec = RunSpec {
        argv: &child_argv("child_helper"),
        cwd: None,
        env: &[("PW_TEST_CHILD".into(), "descendant".into())],
        secrets: &[],
        output: OutputMode::Capture(16),
        timeout: Some(Duration::from_millis(750)),
        inherit_stdin: false,
    };
    let r = tokio::time::timeout(Duration::from_secs(2), run_masked(spec)).await;
    assert!(r.is_ok_and(|r| r.unwrap().timed_out));
}

/// MCP 在桌面程序里被关掉时，`pw mcp` 启动后马上退出（释放内存），并说明原因。
#[test]
fn mcp_exits_when_disabled_in_desktop() {
    let mut state = State::sample();
    state.channels.mcp = false;
    let a = FakeAgent::with_state(state);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pw"))
        .arg("mcp")
        .env("PW_PIPE_NAME", &a.addr)
        .env("PW_AGENT_SOCK", &a.addr)
        .env("PW_AGENT_AUTOSTART", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("MCP 已在 1e9-PassWord 桌面程序里关闭") && err.contains("设置 → AI 接入"),
        "{err}"
    );
}

/// 评审发现：AI 客户端一直开着 stdin 时，MCP 被关掉后 `pw mcp` 也要马上退出。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_exits_promptly_when_disabled_while_stdin_open() {
    let a = FakeAgent::start();
    let mut child = spawn_mcp(a.command(&["mcp"]));
    let client = Client
        .serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
        .await
        .unwrap();
    assert!(!client.list_all_tools().await.unwrap().is_empty());

    // 不发通知，单靠工具请求收到的拒绝也应退出。
    a.state.lock().unwrap().channels.mcp = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let _ = client
            .call_tool(
                CallToolRequestParams::new("search").with_arguments(args(json!({"query": "x"}))),
            )
            .await;
        assert_eq!(child.wait().await.unwrap().code(), Some(3));
    })
    .await
    .unwrap();
}

fn spawn_mcp(cmd: std::process::Command) -> tokio::process::Child {
    tokio::process::Command::from(cmd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn mcp_run_without_refs_observes_disabled_status() {
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let mut cmd = a.command(&["mcp"]);
    cmd.current_dir(dir.path())
        .env("PW_TEST_CHILD", "touch")
        .env("PW_TEST_MARKER", &marker);
    let mut child = spawn_mcp(cmd);
    let client = Client
        .serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
        .await
        .unwrap();
    a.state.lock().unwrap().channels.mcp = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let _ = client
            .call_tool(
                CallToolRequestParams::new("run")
                    .with_arguments(args(json!({"command": child_argv("child_helper")}))),
            )
            .await;
        assert_eq!(child.wait().await.unwrap().code(), Some(3));
    })
    .await
    .unwrap();
    assert!(!marker.exists());
}

/// 评审发现：入口关掉后，不带引用的 run 也不能执行。
#[test]
fn run_without_refs_is_refused_when_cli_disabled() {
    let mut state = State::sample();
    state.channels.cli = false;
    let a = FakeAgent::with_state(state);
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran.txt");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pw"))
        .args(["run", "--"])
        .args(child_argv("child_helper"))
        .current_dir(dir.path())
        .env("PW_PIPE_NAME", &a.addr)
        .env("PW_AGENT_SOCK", &a.addr)
        .env("PW_AGENT_AUTOSTART", "0")
        .env("PW_TEST_CHILD", "touch")
        .env("PW_TEST_MARKER", &marker)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(!marker.exists(), "入口关闭时子进程不应运行");
}

#[tokio::test]
async fn id_zero_before_initialize_exits_with_stdin_open() {
    let a = FakeAgent::start();
    let mut child = spawn_mcp(a.command(&["mcp"]));
    let _stdin = child.stdin.take().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while a.find(|r| matches!(r, Request::Status)).is_empty() {
            tokio::task::yield_now().await;
        }
        a.state.lock().unwrap().disable_notice.notify_one();
        assert_eq!(child.wait().await.unwrap().code(), Some(3));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn id_zero_stops_run_descendants_before_exit() {
    use std::time::Duration;
    let a = FakeAgent::start();
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = a.command(&["mcp"]);
    cmd.current_dir(dir.path())
        .env("PW_TEST_CHILD", "spawn_marker")
        .env("PW_TEST_MARKER", dir.path());
    let mut child = spawn_mcp(cmd);
    let client = Client
        .serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
        .await
        .unwrap();
    let tool = client.call_tool(CallToolRequestParams::new("run").with_arguments(args(
        json!({"command":child_argv("child_helper"),"timeout_secs":1}),
    )));
    tokio::time::timeout(Duration::from_secs(5), async {
        let started = async {
            while !dir.path().join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = tool => panic!("run 提前结束"),
            _ = started => {}
        }
        a.state.lock().unwrap().disable_notice.notify_one();
        assert_eq!(child.wait().await.unwrap().code(), Some(3));
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(!dir.path().join("finished").exists());
}
