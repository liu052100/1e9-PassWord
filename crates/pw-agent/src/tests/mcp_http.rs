use super::*;

#[tokio::test]
async fn source_in_confirmation_and_log() {
    let d = Dev::new(222);
    d.init_local().await;
    let Response::ItemSaved(saved) = d
        .call(Request::CreateItem(CreateItemRequest {
            group_id: d.default_group().await,
            item: draft("测试", "fake", Some(Sensitivity::High), true),
        }))
        .await
    else {
        panic!()
    };
    use pw_proto::codec::{read_frame_async, write_frame_async};
    let proof = d.agent.http.pending.issue(&d.agent.rng);
    let source = format!("MCP · HTTP · 「测试{}」（自报）", "端".repeat(30));
    for (credential, managed) in [
        (None, false),
        (Some("wrong".into()), false),
        (Some(proof.clone()), true),
        (Some(proof), false),
    ] {
        let (mut stream, server) = tokio::io::duplex(8192);
        let task = tokio::spawn(crate::ipc::handle_connection(
            server,
            Default::default(),
            d.agent.clone(),
        ));
        let hello = Request::Hello(Hello {
            channel: Channel::Mcp,
            client_version: "test".into(),
            protocol_version: PROTOCOL_VERSION,
            mcp_http_credential: credential,
        });
        let reveal = Request::Reveal(RevealRequest {
            item_id: saved.item_id,
            field_ids: vec![],
            version: None,
            purpose: RevealPurpose::Display,
        });
        for (id, request) in [(1, hello), (2, reveal)] {
            write_frame_async(
                &mut stream,
                &ClientMessage {
                    id,
                    request,
                    mcp_http_client: Some(format!(
                        "测。.!！?？《》「」『』()（）“”‘’\"'，,：:\r\n试{}",
                        "端".repeat(70)
                    )),
                },
            )
            .await
            .unwrap();
            let response: AgentMessage = read_frame_async(&mut stream).await.unwrap().unwrap();
            assert!(matches!(
                (id, response.response),
                (1, Response::Hello(_)) | (2, Response::Revealed(_))
            ));
        }
        let prompts = d.confirmer.prompts();
        let prompt = prompts.last().unwrap();
        assert_eq!(prompt.contains("MCP · HTTP"), managed);
        if managed {
            assert!(prompt.contains(&source));
        }
        drop(stream);
        task.await.unwrap();
    }
    let Response::Log(log) = d.call(Request::Log(Default::default())).await else {
        panic!()
    };
    let tagged: Vec<_> = log
        .entries
        .iter()
        .filter_map(|e| e.detail.as_deref())
        .filter(|s| s.contains("MCP · HTTP"))
        .collect();
    assert_eq!(tagged.len(), 1);
    assert!(tagged[0].starts_with(&source));
}

#[test]
fn managed_concurrency_needs_a_valid_single_use_credential() {
    let d = Dev::new(224);
    let proof = d.agent.http.pending.issue(&d.agent.rng);
    let check = |channel, provided| crate::ipc::connection_access(&d.agent, channel, provided);
    assert_eq!(check(Channel::Mcp, None), (false, 4));
    assert_eq!(check(Channel::Cli, Some(&proof)), (false, 4));
    assert_eq!(check(Channel::Mcp, Some(&proof)), (true, 16));
    assert_eq!(check(Channel::Mcp, Some(&proof)), (false, 4));
    let fresh = d.agent.http.pending.issue(&d.agent.rng);
    assert_ne!(proof, fresh);
}

#[cfg(windows)]
#[test]
fn windows_child_has_no_console_and_is_in_job() {
    use process_wrap::tokio::{CreationFlags, JobObject};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    let wrapped = crate::mcp_http::wrap(tokio::process::Command::new("pw.exe"));
    assert!(wrapped.has_wrap::<JobObject>());
    assert_eq!(
        wrapped.get_wrap::<CreationFlags>().unwrap().0 & CREATE_NO_WINDOW.0,
        CREATE_NO_WINDOW.0
    );
}

#[test]
fn disabled_message_points_to_correct_settings() {
    for (channel, path) in [
        (Channel::Mcp, "设置 → AI 接入"),
        (Channel::Cli, "设置 → 命令行"),
    ] {
        let Response::Denied(reason) = crate::policy::disabled_error(channel).into_response()
        else {
            panic!()
        };
        assert!(reason.message.contains(path));
    }
}

#[tokio::test]
async fn desktop_only_locked_rotation_and_audit() {
    let d = Dev::new(221);
    d.init_local().await;
    let view = Request::McpHttpConfig(Default::default());
    for ch in [Channel::Cli, Channel::Mcp, Channel::Browser, Channel::Ssh] {
        expect_denied(
            d.call_as(ch, view.clone()).await,
            DeniedReason::ChannelNotAllowed,
        );
    }
    let desktop = |r| d.call_as(Channel::Desktop, r);
    let Response::McpHttpSettings(initial) = desktop(view.clone()).await else {
        panic!()
    };
    assert_eq!(initial.port, 7865);
    assert!(!initial.enabled && !initial.running);
    let old = initial.token.unwrap();
    assert_eq!(
        pw_core::encoding::decode_b64(old.expose()).unwrap().len(),
        32
    );
    d.call(Request::Lock).await;
    for port in [0, 1023] {
        assert!(matches!(
            desktop(Request::McpHttpConfig(McpHttpConfigRequest {
                port: Some(port),
                ..Default::default()
            }))
            .await,
            Response::Error(LocalError {
                code: LocalErrorCode::InvalidRequest,
                ..
            })
        ));
    }
    let Response::McpHttpSettings(locked) = desktop(Request::McpHttpConfig(McpHttpConfigRequest {
        port: Some(65535),
        allow_run: Some(true),
        rotate_token: Some(true),
        ..Default::default()
    }))
    .await
    else {
        panic!()
    };
    assert!(locked.token.is_none() && locked.allow_run);
    assert_eq!(locked.url, "http://127.0.0.1:65535/mcp");
    assert!(matches!(
        desktop(Request::Unlock(UnlockRequest {
            password: PASSWORD.into()
        }))
        .await,
        Response::Ok
    ));
    let Response::McpHttpSettings(next) = desktop(view).await else {
        panic!()
    };
    let token = next.token.unwrap();
    assert_ne!(token, old);
    let Response::Log(log) = desktop(Request::Log(Default::default())).await else {
        panic!()
    };
    let audit = serde_json::to_string(&log).unwrap();
    assert!(audit.contains("MCP HTTP") && audit.contains("65535") && audit.contains("run 开启"));
    assert!(!audit.contains(token.expose()) && !audit.contains(old.expose()));
    let reopened = Agent::open(d.agent.config().clone()).unwrap();
    let http = reopened.status().unwrap().mcp_http.unwrap();
    assert_eq!(http.port, 65535);
    assert!(http.allow_run);
}

#[tokio::test(start_paused = true)]
async fn startup_failures_back_off_then_stop() {
    let d = Dev::new(223);
    let mut cfg = d.agent.config().clone();
    cfg.mcp_http_exe = Some(d.dir.path().join("missing-pw"));
    let agent = Agent::open(cfg).unwrap();
    let desktop = Caller::channel(Channel::Desktop);
    let settings = async |enabled| {
        let Response::McpHttpSettings(s) = agent
            .handle(
                &desktop,
                Request::McpHttpConfig(McpHttpConfigRequest {
                    enabled,
                    ..Default::default()
                }),
            )
            .await
        else {
            panic!()
        };
        assert!(!s.running);
        s.error.unwrap()
    };
    let initial = settings(Some(true)).await;
    assert!(initial.contains("无法启动"));
    tokio::time::sleep(Duration::from_secs(14)).await;
    assert_eq!(settings(None).await, initial);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let stopped = settings(None).await;
    assert!(stopped.contains("失败 5 次"));
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(settings(None).await, stopped);
    assert_eq!(settings(Some(true)).await, initial);
}
