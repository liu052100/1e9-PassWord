//! 原生消息桥：按 Chrome 的方式启动 `pw chrome-extension://…/`，用本机字节序长度帧收发。

mod common;

use common::*;
use pw_proto::local::{Channel, Request};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::process::Stdio;

fn frame(v: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(v).unwrap();
    let mut out = (body.len() as u32).to_ne_bytes().to_vec();
    out.extend(body);
    out
}

fn read_frame(r: &mut impl Read) -> Option<Value> {
    let mut hdr = [0u8; 4];
    if r.read_exact(&mut hdr).is_err() {
        return None;
    }
    let len = u32::from_ne_bytes(hdr) as usize;
    assert!(len <= 1024 * 1024);
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).unwrap();
    Some(serde_json::from_slice(&body).unwrap())
}

fn run_host(
    a: &FakeAgent,
    args: &[&str],
    input: &[Value],
) -> (Vec<Value>, std::process::ExitStatus) {
    let mut child = a
        .command(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for v in input {
        stdin.write_all(&frame(v)).unwrap();
    }
    stdin.flush().unwrap();
    drop(stdin); // 浏览器关闭端口
    let mut out = child.stdout.take().unwrap();
    let mut msgs = Vec::new();
    while let Some(v) = read_frame(&mut out) {
        msgs.push(v);
    }
    let status = child.wait().unwrap();
    (msgs, status)
}

#[test]
fn bridge_forwards_requests_as_browser() {
    let a = FakeAgent::start();
    let input = [
        json!({"id": 1, "request": {"type": "hello", "channel": "browser", "client_version": "ext"}}),
        json!({"id": 5, "request": {"type": "status"}}),
        json!({"id": 6, "request": {"type": "fill_candidates", "url": "https://github.example.invalid"}}),
        json!({"oops": true}),
        json!({"id":8,"request":{"type":"save_login"}}),
        json!({"id":9,"request":{"type":"unknown"}}),
        json!({"id": 7, "request": {"type": "list_groups"}}),
        json!({"id": 10, "request": {"type": "open_desktop"}}),
    ];
    // Chrome 启动方式：第一个参数是扩展来源，Windows 上还会带 --parent-window
    let (msgs, status) = run_host(
        &a,
        &[
            "chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/",
            "--parent-window=0",
        ],
        &input,
    );
    assert!(status.success());
    let by_id = |id: u64| {
        msgs.iter()
            .filter(|m| m["id"] == id)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(by_id(1)[0]["response"]["type"], "hello");
    assert_eq!(by_id(5)[0]["response"]["type"], "status");
    assert_eq!(by_id(5)[0]["response"]["mode"], "local");
    assert_eq!(by_id(6)[0]["response"]["type"], "fill_candidates");
    assert_eq!(by_id(7)[0]["response"]["type"], "groups");
    assert_eq!(by_id(10)[0]["response"]["type"], "ok");
    for id in [8, 9] {
        assert_eq!(by_id(id)[0]["response"]["code"], "protocol");
    }
    // 格式不对的消息：回 protocol 错误
    assert!(msgs
        .iter()
        .any(|m| m["response"]["type"] == "error" && m["response"]["code"] == "protocol"));
    // agent 只看到一次 hello，渠道是 browser；插件的 hello 没有转发
    assert_eq!(a.hellos(), vec![Channel::Browser]);
    let reqs = a.requests();
    assert_eq!(reqs.len(), 4);
    assert!(reqs.iter().any(|(_, r)| matches!(r, Request::OpenDesktop)));
    assert!(reqs.iter().all(|(c, _)| *c == Channel::Browser));
    assert!(!reqs.iter().any(|(_, r)| matches!(r, Request::Hello(_))));
}

#[test]
fn native_host_subcommand_works_too() {
    let a = FakeAgent::start();
    let (msgs, status) = run_host(
        &a,
        &[
            "native-host",
            "chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/",
        ],
        &[json!({"id": 9, "request": {"type": "status"}})],
    );
    assert!(status.success());
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["id"], 9);
}

#[test]
fn oversized_message_from_browser_ends_bridge() {
    let a = FakeAgent::start();
    let mut child = a
        .command(&["native-host"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(&((2 * 1024 * 1024) as u32).to_ne_bytes())
        .unwrap();
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(!status.success());
}

#[test]
fn invalid_origin_or_extra_args_never_connect() {
    let a = FakeAgent::start();
    for args in [
        vec!["chrome-extension://abc/"],
        vec!["chrome-extension://abcdefghijklmnopabcdefghijklmnop/"],
        vec!["native-host", "https://example.invalid/"],
        vec![
            "chrome-extension://pdmljikbkcbfnojgfmoadbkeegnnpgjp/",
            "--parent-window=abc",
        ],
    ] {
        assert!(!a.pw(&args).status.success());
    }
    assert!(a.hellos().is_empty());
}

#[test]
fn oversized_agent_reply_is_replaced_with_same_id() {
    let mut state = State::sample();
    state.items[0].item.title = "X".repeat(1024 * 1024);
    let a = FakeAgent::with_state(state);
    let (messages, status) = run_host(
        &a,
        &["native-host"],
        &[json!({"id":10,"request":{"type":"list"}})],
    );
    assert!(status.success());
    assert_eq!(messages[0]["id"], 10);
    assert_eq!(messages[0]["response"]["code"], "internal");
}
