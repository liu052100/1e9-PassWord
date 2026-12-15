//! 真管道 / socket 端到端（临时通道名，不碰正在运行的 agent）。

use super::*;
use crate::ipc::{self, Client, Listener};

#[tokio::test]
async fn end_to_end_over_real_channel() {
    let d = Dev::new(50);
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    // 同名再开一个：报“已被占用”
    let dup = Listener::bind(&addr);
    assert!(dup.is_err(), "同一通道不能开两次");
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));

    // 命令行渠道：hello → init → 建条目 → 读值
    let (mut cli, hello) = Client::connect(&addr, Channel::Cli).await.unwrap();
    match hello {
        Response::Hello(h) => {
            assert!(!h.initialized);
            assert_eq!(h.protocol_version, PROTOCOL_VERSION);
        }
        other => panic!("{other:?}"),
    }
    match cli
        .call(Request::Init(InitRequest {
            password: PASSWORD.into(),
            server: None,
            device_name: None,
        }))
        .await
        .unwrap()
    {
        Response::Initialized(_) => {}
        other => panic!("{other:?}"),
    }
    let group_id = d.default_group().await;
    let id = match cli
        .call(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft("管道里建的", "pipe-secret", None, true),
        }))
        .await
        .unwrap()
    {
        Response::ItemSaved(s) => s.item_id,
        other => panic!("{other:?}"),
    };

    // 第二条连接（MCP 渠道）并发读
    let (mut mcp, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    let (r1, r2) = tokio::join!(
        mcp.call(Request::Reveal(RevealRequest {
            item_id: id,
            field_ids: vec![],
            version: None,
            purpose: RevealPurpose::Display,
        })),
        cli.call(Request::Status)
    );
    match r1.unwrap() {
        Response::Revealed(r) => {
            assert!(r.fields.iter().any(|f| f.value.expose() == "pipe-secret"))
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(r2.unwrap(), Response::Status(_)));
    // MCP 删除被拒
    expect_denied(
        mcp.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await
            .unwrap(),
        DeniedReason::ChannelNotAllowed,
    );

    // 访问日志里记下了对方进程号和程序路径（由系统给出，就是本测试进程）
    match cli
        .call(Request::Log(LogRequest {
            item_id: Some(id),
            ..Default::default()
        }))
        .await
        .unwrap()
    {
        Response::Log(l) => {
            let read = l
                .entries
                .iter()
                .find(|e| e.action == LogAction::Read && e.channel == Channel::Mcp)
                .expect("要有 MCP 读取记录");
            assert_eq!(read.pid, Some(std::process::id()));
            let exe = read.exe_path.as_deref().unwrap_or_default().to_lowercase();
            let me = std::env::current_exe().unwrap();
            let me = me.file_name().unwrap().to_string_lossy().to_lowercase();
            assert!(exe.ends_with(&me), "{exe} 应是本测试程序 {me}");
        }
        other => panic!("{other:?}"),
    }

    // 高敏感读取的确认框写明发起链（本测试程序 ← 它的父进程）和终端判断，由 agent 自己查
    let high = match cli
        .call(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft("高敏感", "pipe-high", Some(Sensitivity::High), true),
        }))
        .await
        .unwrap()
    {
        Response::ItemSaved(s) => s.item_id,
        other => panic!("{other:?}"),
    };
    let before = d.confirmer.calls();
    assert!(matches!(
        mcp.call(Request::Reveal(RevealRequest {
            item_id: high,
            field_ids: vec![],
            version: None,
            purpose: RevealPurpose::Display,
        }))
        .await
        .unwrap(),
        Response::Revealed(_)
    ));
    assert_eq!(d.confirmer.calls(), before + 1);
    let prompt = d.confirmer.prompts().last().cloned().unwrap();
    let me = std::env::current_exe().unwrap();
    let me = me.file_name().unwrap().to_string_lossy().into_owned();
    let parent = crate::sys::caller_context(std::process::id()).ancestry[0].clone();
    assert!(
        prompt.contains(&format!("发起链：{me} ← {parent}")),
        "{prompt}"
    );
    assert!(
        prompt.contains("来自终端") || prompt.contains("不是从终端发起"),
        "{prompt}"
    );

    // 进程号重用防护：路径与启动时间都未知（None == None），或同程序路径但启动时间已变（同为 pw 被新进程重用 PID），都不显示新进程的发起链
    for reused in [
        Caller {
            source: None,
            channel: Channel::Cli,
            pid: Some(std::process::id()),
            exe_path: None,
            started_at: None,
        },
        Caller {
            source: None,
            channel: Channel::Cli,
            pid: Some(std::process::id()),
            exe_path: crate::sys::process_exe_path(std::process::id()),
            started_at: crate::sys::process_started_at(std::process::id())
                .map(|t| t.wrapping_add(1)),
        },
    ] {
        assert!(matches!(
            d.agent
                .handle(
                    &reused,
                    Request::Reveal(RevealRequest {
                        item_id: high,
                        field_ids: vec![],
                        version: None,
                        purpose: RevealPurpose::Display,
                    })
                )
                .await,
            Response::Revealed(_)
        ));
        let p = d.confirmer.prompts().last().cloned().unwrap();
        assert!(
            p.contains("查不到父进程") && p.contains("不是从终端发起"),
            "重用进程号时不应显示当前进程的父进程链：{p}"
        );
    }

    // SSH 渠道不能连本机通道
    let (_c, resp) = Client::connect(&addr, Channel::Ssh).await.unwrap();
    expect_error(resp, LocalErrorCode::Protocol);

    server.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn socket_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dev::new(51);
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let mode = std::fs::metadata(&addr).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    drop(listener);
    assert!(!std::path::Path::new(&addr).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn socket_never_removes_an_unrelated_file() {
    let dir = Dev::new(86).dir;
    let p = dir.path().join("test.sock");
    let addr = p.to_str().unwrap();
    std::fs::write(&p, b"keep").unwrap();
    assert!(Listener::bind(addr).is_err());
    assert_eq!(std::fs::read(&p).unwrap(), b"keep");
    std::fs::remove_file(&p).unwrap();
    let listener = Listener::bind(addr).unwrap();
    std::fs::remove_file(&p).unwrap();
    std::fs::write(&p, b"keep").unwrap();
    drop(listener);
    assert_eq!(std::fs::read(p).unwrap(), b"keep");
}

#[tokio::test]
async fn oversized_header_is_rejected_before_body() {
    use tokio::io::AsyncWriteExt;
    let d = Dev::new(115);
    let (mut client, server) = tokio::io::duplex(1024);
    let handler = tokio::spawn(ipc::handle_connection(
        server,
        ipc::Peer::default(),
        d.agent.clone(),
    ));
    client.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    let response: AgentMessage = tokio::time::timeout(
        Duration::from_secs(2),
        pw_proto::codec::read_frame_async(&mut client),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    expect_error(response.response, LocalErrorCode::Protocol);
    handler.await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn local_client_refuses_non_pipe_names() {
    let addr = "invalid";
    assert!(Client::connect(addr, Channel::Cli).await.is_err());
}

/// 全系统审查：同步客户端（桌面程序）用的对端核验。同一用户的管道 / socket 放行；
/// 不是管道 / socket 的句柄（无法取得对端身份）一律拒绝，不能当成“核验通过”。
#[cfg(windows)]
#[tokio::test]
async fn sync_peer_check_accepts_own_pipe_and_rejects_non_pipe() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = format!(r"\\.\pipe\1e9pw-peer-check-{}", std::process::id());
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)
        .unwrap();
    let client = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    server.connect().await.unwrap();
    ipc::verify_pipe_server(&client).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("not-a-pipe")).unwrap();
    assert!(ipc::verify_pipe_server(&file).is_err());
}

#[cfg(unix)]
#[test]
fn sync_peer_check_accepts_own_socket_and_rejects_non_socket() {
    let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
    ipc::verify_socket_peer(&a).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("not-a-socket")).unwrap();
    assert!(ipc::verify_socket_peer(&file).is_err());
}

/// 本机接入开关：只有桌面能改；关掉 MCP 会断开已连上的 MCP 连接；关掉的渠道只能查状态和锁定；开关存在本地库里。
#[tokio::test]
async fn channel_switches_close_connections_and_only_desktop_can_toggle() {
    let d = Dev::new(51);
    d.init_local().await;
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));

    let (mut desk, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();
    let (mut cli, _) = Client::connect(&addr, Channel::Cli).await.unwrap();
    let (mut mcp, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    let set = |cli: Option<bool>, mcp: Option<bool>| {
        Request::ChannelConfig(ChannelConfigRequest { cli, mcp })
    };
    let search = || {
        Request::Search(SearchRequest {
            query: "x".into(),
            group_id: None,
            limit: None,
        })
    };

    // 命令行和 MCP 都不能改开关（不能把自己重新打开）
    expect_denied(
        cli.call(set(None, Some(false))).await.unwrap(),
        DeniedReason::ChannelNotAllowed,
    );
    expect_denied(
        mcp.call(set(None, Some(true))).await.unwrap(),
        DeniedReason::ChannelNotAllowed,
    );

    // 桌面只查看
    assert_eq!(
        desk.call(set(None, None)).await.unwrap(),
        Response::ChannelSettings(ChannelSettings {
            cli: true,
            mcp: true
        })
    );

    // 桌面关掉 MCP：已连上的 MCP 连接收到通知后被断开
    assert_eq!(
        desk.call(set(None, Some(false))).await.unwrap(),
        Response::ChannelSettings(ChannelSettings {
            cli: true,
            mcp: false
        })
    );
    // 通知可能先到（作为这次调用的回复），也可能连接已经断开、写不进去
    if let Ok(r) = mcp.call(Request::Status).await {
        expect_denied(r, DeniedReason::ChannelDisabled);
    }
    assert!(mcp.call(Request::Status).await.is_err(), "MCP 连接应已断开");

    // 新的 MCP 连接：能查状态（看到开关已关），其余请求被拒
    let (mut mcp2, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    match mcp2.call(Request::Status).await.unwrap() {
        Response::Status(s) => assert!(!s.channels.mcp && s.channels.cli),
        other => panic!("{other:?}"),
    }
    expect_denied(
        mcp2.call(search()).await.unwrap(),
        DeniedReason::ChannelDisabled,
    );
    // 命令行不受影响
    assert!(matches!(
        cli.call(search()).await.unwrap(),
        Response::Items(_)
    ));

    // 再关掉命令行：命令行只剩查状态、锁定
    desk.call(set(Some(false), None)).await.unwrap();
    let (mut cli2, _) = Client::connect(&addr, Channel::Cli).await.unwrap();
    expect_denied(
        cli2.call(search()).await.unwrap(),
        DeniedReason::ChannelDisabled,
    );
    assert!(matches!(
        cli2.call(Request::Status).await.unwrap(),
        Response::Status(_)
    ));

    // 开关存在本地库里（重启后保持）
    {
        let store = crate::agent::lock(&d.agent.store);
        assert_eq!(
            store.meta_get("channel_cli_enabled").unwrap().as_deref(),
            Some("false")
        );
        assert_eq!(
            store.meta_get("channel_mcp_enabled").unwrap().as_deref(),
            Some("false")
        );
    }

    // 桌面重新打开：新连接恢复正常
    desk.call(set(Some(true), Some(true))).await.unwrap();
    let (mut mcp3, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    assert!(matches!(
        mcp3.call(search()).await.unwrap(),
        Response::Items(_)
    ));
    server.abort();
}

/// 评审发现：关掉后马上又打开，旧连接不能继续用（连接建立后渠道被关过就作废）。
#[tokio::test]
async fn channel_closed_then_reopened_still_drops_old_connection() {
    let d = Dev::new(52);
    d.init_local().await;
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));
    let (mut desk, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();
    let (mut mcp, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    let set = |mcp: bool| {
        Request::ChannelConfig(ChannelConfigRequest {
            cli: None,
            mcp: Some(mcp),
        })
    };
    desk.call(set(false)).await.unwrap();
    desk.call(set(true)).await.unwrap();
    let search = Request::Search(SearchRequest {
        query: "x".into(),
        group_id: None,
        limit: None,
    });
    // 旧连接：要么已断开，要么只收到“已关闭”，绝不能再返回条目
    for _ in 0..3 {
        match mcp.call(search.clone()).await {
            Ok(Response::Items(_)) => panic!("关过又打开后旧连接仍可用"),
            Ok(r) => {
                expect_denied(r, DeniedReason::ChannelDisabled);
            }
            Err(_) => break,
        }
    }
    // 新连接正常
    let (mut mcp2, _) = Client::connect(&addr, Channel::Mcp).await.unwrap();
    assert!(matches!(
        mcp2.call(search).await.unwrap(),
        Response::Items(_)
    ));
    server.abort();
}

/// 评审发现：MCP 有好几个读取正在等确认时被关掉，之后确认通过也不能把值发出去。
#[tokio::test]
async fn pending_reveals_are_not_delivered_after_channel_is_closed() {
    use pw_proto::codec::{read_frame_async, write_frame_async};
    let d = Dev::new(53);
    d.init_local().await;
    let group_id = d.default_group().await;
    let id = match d
        .call(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft(
                "高敏感 AI 可读",
                "gated-secret",
                Some(Sensitivity::High),
                true,
            ),
        }))
        .await
    {
        Response::ItemSaved(s) => s.item_id,
        other => panic!("{other:?}"),
    };
    d.confirmer.set(crate::testing::FakeDecision::Gated);
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));
    let (mut desk, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();

    // 一条 MCP 连接上并发 4 个读取（占满每连接的并发上限）
    let stream = ipc::connect_stream(&addr).await.unwrap();
    let (mut rd, mut wr) = tokio::io::split(stream);
    write_frame_async(
        &mut wr,
        &ClientMessage {
            mcp_http_client: None,
            id: 1,
            request: Request::Hello(Hello {
                mcp_http_credential: None,
                channel: Channel::Mcp,
                client_version: "test".into(),
                protocol_version: PROTOCOL_VERSION,
            }),
        },
    )
    .await
    .unwrap();
    let _hello: AgentMessage = read_frame_async(&mut rd).await.unwrap().unwrap();
    for n in 0..4u64 {
        write_frame_async(
            &mut wr,
            &ClientMessage {
                mcp_http_client: None,
                id: 10 + n,
                request: Request::Reveal(RevealRequest {
                    item_id: id,
                    field_ids: vec![],
                    version: None,
                    purpose: RevealPurpose::Display,
                }),
            },
        )
        .await
        .unwrap();
    }
    for _ in 0..200 {
        if d.confirmer.calls() >= 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(d.confirmer.calls() >= 1, "读取应在等确认");

    // 桌面关掉 MCP 并拿到成功回复后，再放行确认
    desk.call(Request::ChannelConfig(ChannelConfigRequest {
        cli: None,
        mcp: Some(false),
    }))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let notice: AgentMessage = read_frame_async(&mut rd).await.unwrap().unwrap();
        assert_eq!(notice.id, 0);
        expect_denied(notice.response, DeniedReason::ChannelDisabled);
        assert!(read_frame_async::<_, AgentMessage>(&mut rd)
            .await
            .unwrap()
            .is_none());
    })
    .await
    .unwrap();
    d.confirmer.release();
    server.abort();
}

/// 评审发现：两个开关同时修改，不能互相覆盖把另一个重新打开。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_channel_changes_do_not_overwrite_each_other() {
    let d = Dev::new(54);
    d.init_local().await;
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));
    let (mut a, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();
    let (mut b, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();
    let (mut viewer, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();
    let cfg = |cli: Option<bool>, mcp: Option<bool>| {
        Request::ChannelConfig(ChannelConfigRequest { cli, mcp })
    };
    for _ in 0..50 {
        a.call(cfg(Some(true), Some(true))).await.unwrap();
        let (ra, rb, status) = tokio::join!(
            a.call(cfg(Some(false), None)),
            b.call(cfg(None, Some(false))),
            viewer.call(Request::Status)
        );
        assert!(matches!(status.unwrap(), Response::Status(_)));
        ra.unwrap();
        rb.unwrap();
        assert_eq!(
            d.agent.channel_settings(),
            ChannelSettings {
                cli: false,
                mcp: false
            }
        );
        let store = crate::agent::lock(&d.agent.store);
        assert_eq!(
            store.meta_get("channel_cli_enabled").unwrap().as_deref(),
            Some("false")
        );
        assert_eq!(
            store.meta_get("channel_mcp_enabled").unwrap().as_deref(),
            Some("false")
        );
    }
    server.abort();
}

/// 评审发现：切开关时别的连接正读到一半的帧不能被打断。
#[tokio::test]
async fn channel_change_does_not_corrupt_half_read_frame() {
    use pw_proto::codec::{read_frame_async, write_frame_async};
    use tokio::io::AsyncWriteExt;
    let d = Dev::new(55);
    d.init_local().await;
    let addr = d.agent.config().channel_address.clone();
    let listener = Listener::bind(&addr).unwrap();
    let server = tokio::spawn(ipc::serve(listener, d.agent.clone()));
    let (mut desk, _) = Client::connect(&addr, Channel::Desktop).await.unwrap();

    let stream = ipc::connect_stream(&addr).await.unwrap();
    let (mut rd, mut wr) = tokio::io::split(stream);
    write_frame_async(
        &mut wr,
        &ClientMessage {
            mcp_http_client: None,
            id: 1,
            request: Request::Hello(Hello {
                mcp_http_credential: None,
                channel: Channel::Cli,
                client_version: "test".into(),
                protocol_version: PROTOCOL_VERSION,
            }),
        },
    )
    .await
    .unwrap();
    let _hello: AgentMessage = read_frame_async(&mut rd).await.unwrap().unwrap();

    // 先只写长度，再切开关，最后补正文
    let body = serde_json::to_vec(&ClientMessage {
        mcp_http_client: None,
        id: 7,
        request: Request::Status,
    })
    .unwrap();
    wr.write_all(&(body.len() as u32).to_be_bytes())
        .await
        .unwrap();
    wr.flush().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    desk.call(Request::ChannelConfig(ChannelConfigRequest {
        cli: None,
        mcp: Some(false),
    }))
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    wr.write_all(&body).await.unwrap();
    wr.flush().await.unwrap();
    let reply: AgentMessage = read_frame_async(&mut rd).await.unwrap().unwrap();
    assert_eq!(reply.id, 7);
    assert!(matches!(reply.response, Response::Status(_)), "{reply:?}");
    server.abort();
}

async fn set_channels(d: &Dev, cli: Option<bool>, mcp: Option<bool>) {
    assert!(matches!(
        d.call_as(
            Channel::Desktop,
            Request::ChannelConfig(ChannelConfigRequest { cli, mcp })
        )
        .await,
        Response::ChannelSettings(_)
    ));
}

#[tokio::test]
async fn disabled_session_keeps_only_basic_permissions_and_audits_each_denial() {
    let d = Dev::new(56);
    d.init_local().await;
    set_channels(&d, None, Some(false)).await;
    let addr = &d.agent.config().channel_address;
    let server = tokio::spawn(ipc::serve(Listener::bind(addr).unwrap(), d.agent.clone()));
    let (mut mcp, _) = Client::connect(addr, Channel::Mcp).await.unwrap();
    expect_denied(
        mcp.call(Request::ChannelConfig(ChannelConfigRequest {
            cli: None,
            mcp: Some(true),
        }))
        .await
        .unwrap(),
        DeniedReason::ChannelNotAllowed,
    );
    expect_denied(
        mcp.call(Request::ListGroups).await.unwrap(),
        DeniedReason::ChannelDisabled,
    );
    assert!(!d.agent.channel_settings().mcp);
    let Response::Log(log) = d
        .call(Request::Log(LogRequest {
            since: None,
            item_id: None,
            limit: None,
        }))
        .await
    else {
        panic!()
    };
    let denied: Vec<_> = log
        .entries
        .iter()
        .filter(|e| e.channel == Channel::Mcp && e.outcome == LogOutcome::Denied)
        .map(|e| e.detail.as_deref())
        .collect();
    assert_eq!(
        denied,
        [
            Some("渠道已关闭：list_groups"),
            Some("渠道不允许：channel_config")
        ]
    );
    set_channels(&d, Some(false), None).await;
    assert!(matches!(
        mcp.call(Request::Status).await.unwrap(),
        Response::Status(_)
    ));
    set_channels(&d, None, Some(true)).await;
    expect_denied(
        mcp.call(Request::ListGroups).await.unwrap(),
        DeniedReason::ChannelDisabled,
    );
    let (mut fresh, _) = Client::connect(addr, Channel::Mcp).await.unwrap();
    assert!(matches!(
        fresh.call(Request::ListGroups).await.unwrap(),
        Response::Groups(_)
    ));
    server.abort();
}

/// 使用真实名额，保留所有连接，并确认下一条握手会收到本入口的限额说明。
async fn fill_pool(addr: &str, channel: Channel, limit: usize, name: &str) -> Vec<Client> {
    let mut sessions = Vec::new();
    for n in 1..=limit {
        let (client, reply) = Client::connect(addr, channel).await.unwrap();
        assert!(
            matches!(reply, Response::Hello(_)),
            "{name} 第 {n} 条连接被拒"
        );
        sessions.push(client);
    }
    let (_, reply) = Client::connect(addr, channel).await.unwrap();
    let Response::Error(e) = reply else {
        panic!("{name} 超额握手应被拒绝");
    };
    assert_eq!(e.code, LocalErrorCode::Protocol);
    assert!(e
        .message
        .starts_with(&format!("{name}数已达上限 {limit}，")));
    assert!(matches!(
        sessions[0].call(Request::Status).await.unwrap(),
        Response::Status(_)
    ));
    sessions
}

#[tokio::test]
async fn desktop_can_disable_mcp_at_capacity() {
    let d = Dev::new(57);
    d.init_local().await;
    let addr = &d.agent.config().channel_address;
    let server = tokio::spawn(ipc::serve(Listener::bind(addr).unwrap(), d.agent.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        let _mcp = fill_pool(addr, Channel::Mcp, 64, "MCP 会话").await;
        let _cli = fill_pool(addr, Channel::Cli, 32, "命令行会话").await;
        let _browser = fill_pool(addr, Channel::Browser, 8, "浏览器会话").await;
        let mut desktop = fill_pool(addr, Channel::Desktop, 4, "桌面会话").await;
        let reply = desktop[0]
            .call(Request::ChannelConfig(ChannelConfigRequest {
                cli: None,
                mcp: Some(false),
            }))
            .await
            .unwrap();
        assert!(matches!(reply, Response::ChannelSettings(s) if !s.mcp));
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn mcp_can_connect_at_cli_capacity() {
    let d = Dev::new(63);
    d.init_local().await;
    let addr = &d.agent.config().channel_address;
    let server = tokio::spawn(ipc::serve(Listener::bind(addr).unwrap(), d.agent.clone()));
    tokio::time::timeout(Duration::from_secs(10), async {
        let _cli = fill_pool(addr, Channel::Cli, 32, "命令行会话").await;
        let (mut mcp, hello) = Client::connect(addr, Channel::Mcp).await.unwrap();
        assert!(matches!(hello, Response::Hello(_)));
        assert!(matches!(
            mcp.call(Request::Status).await.unwrap(),
            Response::Status(_)
        ));
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn close_and_reopen_during_hello_retires_the_connection() {
    use pw_proto::codec::{read_frame_async, write_frame_async};
    use tokio::io::AsyncReadExt;
    let d = Dev::new(59);
    d.init_local().await;
    let (mut c, s) = tokio::io::duplex(16);
    let handler = tokio::spawn(ipc::handle_connection(
        s,
        ipc::Peer::default(),
        d.agent.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        write_frame_async(
            &mut c,
            &ClientMessage {
                mcp_http_client: None,
                id: 1,
                request: Request::Hello(Hello {
                    mcp_http_credential: None,
                    channel: Channel::Mcp,
                    client_version: "test".into(),
                    protocol_version: PROTOCOL_VERSION,
                }),
            },
        )
        .await
        .unwrap();
        // 握手回复尚未写完，让 watch 确实合并一次关和开。
        let len = c.read_u32().await.unwrap() as usize;
        assert!(len > 16);
        set_channels(&d, None, Some(false)).await;
        set_channels(&d, None, Some(true)).await;
        c.read_exact(&mut vec![0; len]).await.unwrap();
        let notice: AgentMessage = read_frame_async(&mut c).await.unwrap().unwrap();
        assert_eq!(notice.id, 0);
        expect_denied(notice.response, DeniedReason::ChannelDisabled);
        handler.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn slow_reader_gets_notice_instead_of_second_queued_value() {
    use pw_proto::codec::{read_frame_async, write_frame_async};
    use tokio::io::AsyncReadExt;
    let d = Dev::new(58);
    d.init_local().await;
    let item_id = d.create_login("排队测试", &"x".repeat(1024)).await;
    let (mut c, s) = tokio::io::duplex(64);
    let handler = tokio::spawn(ipc::handle_connection(
        s,
        ipc::Peer::default(),
        d.agent.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        write_frame_async(
            &mut c,
            &ClientMessage {
                mcp_http_client: None,
                id: 0,
                request: Request::Hello(Hello {
                    mcp_http_credential: None,
                    channel: Channel::Cli,
                    client_version: "test".into(),
                    protocol_version: PROTOCOL_VERSION,
                }),
            },
        )
        .await
        .unwrap();
        let _: AgentMessage = read_frame_async(&mut c).await.unwrap().unwrap();
        let reveal = |id| ClientMessage {
            mcp_http_client: None,
            id,
            request: Request::Reveal(RevealRequest {
                item_id,
                field_ids: vec![],
                version: None,
                purpose: RevealPurpose::Display,
            }),
        };
        write_frame_async(&mut c, &reveal(1)).await.unwrap();
        // 第一帧已经开始，64 字节的缓冲区装不下正文。
        let len = c.read_u32().await.unwrap() as usize;
        assert!(len > 64);
        write_frame_async(&mut c, &reveal(2)).await.unwrap();
        loop {
            let Response::Log(log) = d
                .call_as(
                    Channel::Desktop,
                    Request::Log(LogRequest {
                        since: None,
                        item_id: Some(item_id),
                        limit: None,
                    }),
                )
                .await
            else {
                panic!()
            };
            if log
                .entries
                .iter()
                .filter(|e| e.action == LogAction::Read)
                .count()
                == 2
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        set_channels(&d, Some(false), None).await;
        c.read_exact(&mut vec![0; len]).await.unwrap();
        let notice: AgentMessage = read_frame_async(&mut c).await.unwrap().unwrap();
        assert_eq!(notice.id, 0);
        expect_denied(notice.response, DeniedReason::ChannelDisabled);
        assert!(read_frame_async::<_, AgentMessage>(&mut c)
            .await
            .unwrap()
            .is_none());
        handler.await.unwrap();
    })
    .await
    .unwrap();
}
