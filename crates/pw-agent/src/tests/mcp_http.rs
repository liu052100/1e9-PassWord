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
    let caller = Caller::channel(Channel::Mcp)
        .with_http_client(Some(format!("测试\r\n{}", "端".repeat(70))));
    let source = format!("MCP · HTTP · 测试{}", "端".repeat(62));
    let r = d
        .agent
        .handle(
            &caller,
            Request::Reveal(RevealRequest {
                item_id: saved.item_id,
                field_ids: vec![],
                version: None,
                purpose: RevealPurpose::Display,
            }),
        )
        .await;
    assert!(matches!(r, Response::Revealed(_)));
    assert!(d.confirmer.prompts().iter().any(|p| p.contains(&source)));
    let Response::Log(log) = d.call(Request::Log(Default::default())).await else {
        panic!()
    };
    assert!(log.entries.iter().any(|e| e.channel == Channel::Mcp
        && e.detail
            .as_ref()
            .is_some_and(|s| s.contains(&source) && !s.contains(&format!("{source}端")))));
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
        rotate_token: Some(true),
        ..Default::default()
    }))
    .await
    else {
        panic!()
    };
    assert!(locked.token.is_none());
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
    assert!(audit.contains("MCP HTTP") && audit.contains("65535"));
    assert!(!audit.contains(token.expose()) && !audit.contains(old.expose()));
    let reopened = Agent::open(d.agent.config().clone()).unwrap();
    assert_eq!(reopened.status().unwrap().mcp_http.unwrap().port, 65535);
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
}
