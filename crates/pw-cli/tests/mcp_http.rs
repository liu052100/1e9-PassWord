mod common;

use common::FakeAgent;
use pw_agent::{ipc, paths::Paths, Agent, AgentConfig, Caller};
use pw_proto::local::*;
use rmcp::{
    model::CallToolRequestParams,
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    ServiceExt,
};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn http(url: &str) -> reqwest::RequestBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(url)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_auth_and_tools() {
    let fake = FakeAgent::start();
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}/mcp");
    let mut child = tokio::process::Command::from(fake.command(&[
        "mcp",
        "--http",
        "--port",
        &port.to_string(),
    ]))
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .unwrap();
    let token = pw_core::encoding::encode_b64(&[7; 32]);
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(format!("{token}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
        .await
        .unwrap()
        .unwrap();
    assert!(ready.as_deref() == Some("READY"));
    for (request, code) in [
        (http(&url).header("Host", "example.invalid"), 403),
        (http(&url).header("Origin", "https://example.invalid"), 403),
        (
            http(&url).header("Origin", format!("http://localhost:{port}")),
            401,
        ),
        (http(&url), 401),
        (http(&url).bearer_auth("wrong"), 401),
        (
            http(&url)
                .bearer_auth(&token)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .body(vec![0; 1024 * 1024 + 1]),
            413,
        ),
    ] {
        let reply = request.send().await.unwrap();
        assert_eq!(reply.status().as_u16(), code);
        assert!(!reply.text().await.unwrap().contains(&token));
    }
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token.clone()),
    );
    let mut info = rmcp::model::ClientConfig::default();
    info.client_info.name = "测试\r\n客户端".into();
    let client = info.serve(transport).await.unwrap();
    let mut names: Vec<_> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["create", "get", "get_ref", "list", "run", "search", "totp", "update"]
    );
    let result = client
        .call_tool(CallToolRequestParams::new("list").with_arguments(Default::default()))
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true));
    assert!(result
        .content
        .iter()
        .any(|c| c.as_text().is_some_and(|t| t.text.contains("GitHub"))));
    assert_eq!(fake.state.lock().unwrap().http_clients, ["测试客户端"]);
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
    );
    let mut info = rmcp::model::ClientConfig::default();
    info.client_info.name = "另一个客户端".into();
    let second = info.serve(transport).await.unwrap();
    let list = || CallToolRequestParams::new("list").with_arguments(Default::default());
    let (a, b) = tokio::join!(client.call_tool(list()), second.call_tool(list()));
    assert_ne!(a.unwrap().is_error, Some(true));
    assert_ne!(b.unwrap().is_error, Some(true));
    let mut clients = fake.state.lock().unwrap().http_clients.clone();
    clients.sort();
    assert_eq!(clients, ["另一个客户端", "测试客户端", "测试客户端"]);
    assert_eq!(fake.hellos(), [Channel::Mcp]);
    fake.state.lock().unwrap().disable_notice.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .code(),
        Some(3)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_http_switches_rotate_and_busy_port() {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let tmp = builder.prefix("pw-managed-").tempdir().unwrap();
    #[cfg(windows)]
    let addr = format!(r"\\.\pipe\pw-managed-{}", std::process::id());
    #[cfg(unix)]
    let addr = tmp.path().join("agent.sock").to_string_lossy().into_owned();
    let mut cfg = AgentConfig::with_paths(Paths::in_dir(tmp.path().join("home")), addr.clone())
        .insecure_for_tests(501);
    cfg.mcp_http_exe = Some(env!("CARGO_BIN_EXE_pw").into());
    cfg.default_backup_dir = tmp.path().join("backups");
    let agent = Agent::open(cfg).unwrap();
    let listener = ipc::Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, agent.clone()));
    let desktop = Caller::channel(Channel::Desktop);
    assert!(matches!(
        agent
            .handle(
                &desktop,
                Request::Init(InitRequest {
                    password: "mock master".into(),
                    server: None,
                    device_name: None
                })
            )
            .await,
        Response::Initialized(_)
    ));
    let configure = async |enabled, port, rotate_token| {
        let Response::McpHttpSettings(s) = agent
            .handle(
                &desktop,
                Request::McpHttpConfig(McpHttpConfigRequest {
                    enabled,
                    port,
                    rotate_token,
                }),
            )
            .await
        else {
            panic!()
        };
        s
    };
    let busy = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let err = configure(Some(true), Some(busy.local_addr().unwrap().port()), None).await;
    assert!(!err.running && err.error.unwrap().contains("占用"));
    let first = configure(None, Some(free_port()), None).await;
    assert!(first.running && first.error.is_none());
    let old = first.token.unwrap();
    let next = configure(None, None, Some(true)).await;
    assert!(next.running);
    let url = &next.url;
    assert_eq!(
        http(url)
            .bearer_auth(old.expose())
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url.clone())
            .auth_header(next.token.unwrap().expose()),
    );
    let client = ().serve(transport).await.unwrap();
    assert_eq!(client.list_all_tools().await.unwrap().len(), 8);
    client.cancel().await.unwrap();
    for on in [false, true] {
        let resp = agent
            .handle(
                &desktop,
                Request::ChannelConfig(ChannelConfigRequest {
                    cli: None,
                    mcp: Some(on),
                }),
            )
            .await;
        assert!(matches!(resp, Response::ChannelSettings(_)));
        assert_eq!(agent.status().unwrap().mcp_http.unwrap().running, on);
        assert_eq!(http(url).send().await.is_ok(), on);
    }
    assert!(!configure(Some(false), None, None).await.running);
    assert!(http(url).send().await.is_err());
    server.abort();
}
