//! 权限：普通条目从不弹确认；高敏感每次都弹；MCP 不能删除、不能改敏感度 / AI 可读；超时算拒绝。

use super::*;

fn reveal(item_id: Uuid) -> Request {
    Request::Reveal(RevealRequest {
        item_id,
        field_ids: vec![],
        version: None,
        purpose: RevealPurpose::Copy,
    })
}

fn resolve(r: &str) -> Request {
    Request::ResolveRefs(ResolveRefsRequest {
        refs: vec![r.to_string()],
        purpose: RevealPurpose::Inject,
    })
}

async fn log_outcomes(d: &Dev, item_id: Uuid) -> Vec<(Channel, LogAction, LogOutcome)> {
    match d
        .call(Request::Log(LogRequest {
            item_id: Some(item_id),
            ..Default::default()
        }))
        .await
    {
        Response::Log(l) => l
            .entries
            .into_iter()
            .map(|e| (e.channel, e.action, e.outcome))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn empty_totp_template_field_is_not_configured() {
    let d = Dev::new(82);
    d.init_local().await;
    let mut item = draft("登录", "fake", None, false);
    item.fields.push(DraftField {
        label: "一次性验证码".into(),
        kind: FieldKind::Totp,
        value: SecretString::default(),
    });
    let Response::ItemSaved(saved) = d
        .call(Request::CreateItem(CreateItemRequest {
            group_id: d.default_group().await,
            item,
        }))
        .await
    else {
        panic!()
    };
    assert!(!d.item(saved.item_id).await.summary.has_totp);
    let Response::FillCandidates(list) = d
        .call(Request::FillCandidates(FillCandidatesRequest {
            url: "https://example.test/login".into(),
        }))
        .await
    else {
        panic!()
    };
    assert!(list.candidates[0].totp_field_id.is_none());
}

#[tokio::test]
async fn normal_items_never_prompt() {
    let d = Dev::new(30);
    d.init_local().await;
    let id = d.create_login("普通", "secret-normal").await;
    for ch in [Channel::Cli, Channel::Desktop, Channel::Browser] {
        assert!(matches!(
            d.call_as(ch, reveal(id)).await,
            Response::Revealed(_)
        ));
    }
    match d.call(resolve("pw://个人/普通/密码")).await {
        Response::Resolved(r) => assert_eq!(r.values[0].value.expose(), "secret-normal"),
        other => panic!("{other:?}"),
    }
    match d
        .call(Request::FillCandidates(FillCandidatesRequest {
            url: "https://sub.example.test/x".into(),
        }))
        .await
    {
        Response::FillCandidates(c) => assert_eq!(c.candidates.len(), 1),
        other => panic!("{other:?}"),
    }
    assert_eq!(d.confirmer.calls(), 0);
    // 访问日志有记录但不含值
    let log = log_outcomes(&d, id).await;
    assert!(log.iter().any(|(c, a, o)| *c == Channel::Browser
        && *a == LogAction::Read
        && *o == LogOutcome::Allowed));
    let all = match d.call(Request::Log(LogRequest::default())).await {
        Response::Log(l) => serde_json::to_string(&l).unwrap(),
        other => panic!("{other:?}"),
    };
    assert!(!all.contains("secret-normal"), "访问日志里不能有值");
}

#[tokio::test]
async fn high_items_prompt_every_time() {
    let d = Dev::new(31);
    d.init_local().await;
    let id = d
        .create("高敏感", "secret-high", Some(Sensitivity::High), false)
        .await;
    // 列表和详情（不含值）不弹
    d.item(id).await;
    d.titles().await;
    assert_eq!(d.confirmer.calls(), 0);

    for (i, ch) in [
        Channel::Cli,
        Channel::Desktop,
        Channel::Browser,
        Channel::Cli,
    ]
    .into_iter()
    .enumerate()
    {
        match d.call_as(ch, reveal(id)).await {
            Response::Revealed(r) => {
                assert!(r.fields.iter().any(|f| f.value.expose() == "secret-high"))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(d.confirmer.calls(), i + 1, "每次都要确认");
    }
    // resolve_refs、导出、应急卡也要确认
    assert!(matches!(
        d.call(resolve("pw://个人/高敏感/密码")).await,
        Response::Resolved(_)
    ));
    assert_eq!(d.confirmer.calls(), 5);
    let out = d.dir.path().join("export.1e9pw");
    assert!(matches!(
        d.call(Request::Export(ExportRequest {
            path: out.to_string_lossy().into_owned(),
        }))
        .await,
        Response::Exported(_)
    ));
    assert_eq!(d.confirmer.calls(), 6);
    assert!(d
        .confirmer
        .prompts()
        .iter()
        .all(|p| !p.contains("secret-high")));

    // 拒绝 → denied
    d.confirmer.set(FakeDecision::Reject);
    expect_denied(d.call(reveal(id)).await, DeniedReason::UserRejected);
    // 60 秒（测试里 300 毫秒）没确认 → denied(timeout)
    d.confirmer.set(FakeDecision::Hang);
    expect_denied(d.call(reveal(id)).await, DeniedReason::Timeout);
    // 走“输入主密码”路径：对的密码通过，错的拒绝
    d.confirmer.set(FakeDecision::Password(PASSWORD.into()));
    assert!(matches!(d.call(reveal(id)).await, Response::Revealed(_)));
    d.confirmer.set(FakeDecision::Password("wrong".into()));
    expect_denied(d.call(reveal(id)).await, DeniedReason::UserRejected);

    let log = log_outcomes(&d, id).await;
    assert!(log.iter().any(|(_, _, o)| *o == LogOutcome::Confirmed));
    assert!(log.iter().any(|(_, _, o)| *o == LogOutcome::Denied));
}

#[tokio::test]
async fn mcp_restrictions() {
    let d = Dev::new(32);
    d.init_local().await;
    let plain = d.create_login("不给 AI", "x").await;
    let ai = d.create("给 AI", "ai-secret", None, true).await;
    let ai_high = d
        .create("给 AI 但高敏感", "ai-high", Some(Sensitivity::High), true)
        .await;
    let mcp = |r| d.call_as(Channel::Mcp, r);

    // 不能删除
    expect_denied(
        mcp(Request::TrashItem(ItemIdRequest { item_id: ai })).await,
        DeniedReason::ChannelNotAllowed,
    );
    expect_denied(
        mcp(Request::PurgeItem(ItemIdRequest { item_id: ai })).await,
        DeniedReason::ChannelNotAllowed,
    );
    // 不能改敏感度 / AI 可读
    for patch in [
        ItemPatch {
            sensitivity: Some(Sensitivity::Normal),
            ..Default::default()
        },
        ItemPatch {
            ai_readable: Some(true),
            ..Default::default()
        },
    ] {
        expect_denied(
            mcp(Request::UpdateItem(UpdateItemRequest {
                item_id: plain,
                base_version: None,
                patch,
                move_to_group: None,
            }))
            .await,
            DeniedReason::ChannelNotAllowed,
        );
    }
    // 建条目不能带敏感度 / AI 可读
    let group_id = d.default_group().await;
    expect_denied(
        mcp(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft("AI 建的", "y", Some(Sensitivity::Normal), false),
        }))
        .await,
        DeniedReason::ChannelNotAllowed,
    );
    expect_denied(
        mcp(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft("AI 建的", "y", None, true),
        }))
        .await,
        DeniedReason::ChannelNotAllowed,
    );
    // 普通的建和改可以
    assert!(matches!(
        mcp(Request::CreateItem(CreateItemRequest {
            group_id,
            item: draft("AI 建的", "y", None, false),
        }))
        .await,
        Response::ItemSaved(_)
    ));
    // 管理类请求不行
    expect_denied(
        mcp(Request::Export(ExportRequest { path: "x".into() })).await,
        DeniedReason::ChannelNotAllowed,
    );
    expect_denied(mcp(Request::Devices).await, DeniedReason::ChannelNotAllowed);

    // 读值：只有 AI 可读的条目
    expect_denied(mcp(reveal(plain)).await, DeniedReason::NotAiReadable);
    match mcp(reveal(ai)).await {
        Response::Revealed(r) => assert!(r.fields.iter().any(|f| f.value.expose() == "ai-secret")),
        other => panic!("{other:?}"),
    }
    assert_eq!(d.confirmer.calls(), 0);
    // AI 可读但高敏感：要确认
    assert!(matches!(mcp(reveal(ai_high)).await, Response::Revealed(_)));
    assert_eq!(d.confirmer.calls(), 1);
    // pw run / resolve：普通的不弹（不要求 AI 可读），高敏感的弹
    assert!(matches!(
        mcp(resolve("pw://个人/不给 AI/密码")).await,
        Response::Resolved(_)
    ));
    assert_eq!(d.confirmer.calls(), 1);
    assert!(matches!(
        mcp(resolve("pw://个人/给 AI 但高敏感/密码")).await,
        Response::Resolved(_)
    ));
    assert_eq!(d.confirmer.calls(), 2);
    // 确认框里写明是 AI 渠道
    assert!(d.confirmer.prompts().iter().all(|p| p.contains("AI")));

    // 其他渠道可以改敏感度
    match d
        .call(Request::UpdateItem(UpdateItemRequest {
            item_id: plain,
            base_version: None,
            patch: ItemPatch {
                sensitivity: Some(Sensitivity::High),
                ..Default::default()
            },
            move_to_group: None,
        }))
        .await
    {
        Response::ItemSaved(_) => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn ssh_channel_cannot_use_local_requests() {
    let d = Dev::new(33);
    d.init_local().await;
    expect_denied(
        d.call_as(Channel::Ssh, Request::List(ListRequest::default()))
            .await,
        DeniedReason::ChannelNotAllowed,
    );
}

#[tokio::test]
async fn protected_metadata_history_and_changes() {
    let d = Dev::new(81);
    d.init_local().await;
    let mut item = draft("机密", "fake-value", Some(Sensitivity::High), false);
    item.notes = "fake-note".into();
    item.fields.push(DraftField {
        label: "OTP".into(),
        kind: FieldKind::Totp,
        value: "JBSWY3DPEHPK3PXP".into(),
    });
    let Response::ItemSaved(s) = d
        .call(Request::CreateItem(CreateItemRequest {
            group_id: d.default_group().await,
            item,
        }))
        .await
    else {
        panic!()
    };
    let id = s.item_id;
    d.confirmer.set(FakeDecision::Reject);
    assert!(d.item(id).await.notes.is_empty());
    for q in ["fake-note", "fake-value"] {
        let Response::Items(items) = d
            .call(Request::Search(SearchRequest {
                query: q.into(),
                group_id: None,
                limit: None,
            }))
            .await
        else {
            panic!()
        };
        assert!(items.items.is_empty());
    }
    let otp = Request::Totp(TotpRequest {
        target: FieldTarget::Id {
            item_id: id,
            field_id: None,
        },
    });
    expect_denied(
        d.call_as(Channel::Mcp, otp.clone()).await,
        DeniedReason::NotAiReadable,
    );
    expect_denied(d.call(otp).await, DeniedReason::UserRejected);
    let change = Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: None,
        move_to_group: None,
        patch: ItemPatch {
            sensitivity: Some(Sensitivity::Normal),
            ai_readable: Some(true),
            fields: vec![pw_core::model::FieldChange::Remove {
                id: d.item(id).await.summary.fields[0].id.clone(),
            }],
            ..Default::default()
        },
    });
    for ch in [Channel::Desktop, Channel::Cli] {
        expect_denied(
            d.call_as(ch, change.clone()).await,
            DeniedReason::UserRejected,
        );
    }
    // 浏览器插件渠道根本不能改条目（全系统审查收窄）
    expect_denied(
        d.call_as(Channel::Browser, change.clone()).await,
        DeniedReason::ChannelNotAllowed,
    );
    d.confirmer.set(FakeDecision::Approve);
    assert!(matches!(d.call(change).await, Response::ItemSaved(_)));
    d.confirmer.set(FakeDecision::Reject);
    let old = Request::Reveal(RevealRequest {
        item_id: id,
        version: Some(1),
        purpose: RevealPurpose::Fill,
        field_ids: vec![],
    });
    expect_denied(
        d.call_as(Channel::Mcp, old.clone()).await,
        DeniedReason::NotAiReadable,
    );
    expect_denied(d.call(old.clone()).await, DeniedReason::UserRejected);
    expect_denied(
        d.call(Request::RestoreItem(RestoreItemRequest {
            item_id: id,
            version: Some(1),
        }))
        .await,
        DeniedReason::UserRejected,
    );
    d.confirmer.set(FakeDecision::Approve);
    let Response::Revealed(v) = d.call(old).await else {
        panic!()
    };
    assert_eq!(v.fields.len(), 4);
    let Response::Item(it) = d
        .call_as(
            Channel::Mcp,
            Request::GetItem(GetItemRequest {
                item_id: id,
                version: None,
            }),
        )
        .await
    else {
        panic!()
    };
    assert!(it.notes.is_empty());
}
#[tokio::test]
async fn pending_confirmation_expires_across_lock() {
    let d = Dev::new(82);
    d.init_local().await;
    let id = d
        .create("restricted", "fake", Some(Sensitivity::High), false)
        .await;
    let gate = d.agent.confirm_gate.lock().await;
    let call = d.call(reveal(id));
    tokio::pin!(call);
    tokio::select! {biased; _=&mut call=>panic!(), _=tokio::task::yield_now()=>{}}
    d.lock().await;
    d.unlock().await;
    drop(gate);
    assert!(!matches!(call.await, Response::Revealed(_)));
}
#[tokio::test]
async fn attachment_denial_and_no_overwrite() {
    let d = Dev::new(83);
    d.init_local().await;
    let id = d
        .create("restricted", "fake", Some(Sensitivity::High), false)
        .await;
    let input = d.dir.path().join("input");
    std::fs::write(&input, b"fake data").unwrap();
    assert!(matches!(
        d.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: input.to_string_lossy().into_owned(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    let output = d.dir.path().join("output");
    let save = Request::SaveAttachment(SaveAttachmentRequest {
        item_id: id,
        path: output.to_string_lossy().into_owned(),
        blob_id: d.item(id).await.attachments[0].blob_id,
    });
    d.confirmer.set(FakeDecision::Reject);
    expect_denied(d.call(save.clone()).await, DeniedReason::UserRejected);
    assert!(!output.exists());
    d.confirmer.set(FakeDecision::Approve);
    std::fs::write(&output, b"keep").unwrap();
    assert!(matches!(d.call(save).await, Response::Error(_)));
    assert!(std::fs::read(output).unwrap() == b"keep");
}

#[tokio::test]
async fn lock_wins_over_inflight_unlock_and_non_inject_mcp_is_denied() {
    let d = Dev::new(89);
    d.init_local().await;
    let id = d.create_login("trial", "fake").await;
    expect_denied(
        d.call_as(
            Channel::Mcp,
            Request::ResolveRefs(ResolveRefsRequest {
                refs: vec!["pw://个人/trial/密码".into()],
                purpose: RevealPurpose::Display,
            }),
        )
        .await,
        DeniedReason::ChannelNotAllowed,
    );
    assert!(!d.item(id).await.summary.ai_readable);
    d.lock().await;
    let unlock = d.call(Request::Unlock(UnlockRequest {
        password: PASSWORD.into(),
    }));
    tokio::pin!(unlock);
    tokio::select! {biased; _=&mut unlock=>panic!(),_=tokio::task::yield_now()=>{}}
    d.lock().await;
    let _ = unlock.await;
    assert!(d.status().await.locked);
}

#[tokio::test]
async fn registration_and_read_errors_do_not_record_request_values() {
    let d = Dev::new(99);
    d.init_local().await;
    let id = d.create_login("ordinary", "fake-value").await;
    let req = Request::Reveal(RevealRequest {
        item_id: id,
        field_ids: vec!["fake-value".into()],
        version: None,
        purpose: RevealPurpose::Display,
    });
    let err = d.call(req).await;
    assert!(!serde_json::to_string(&err).unwrap().contains("fake-value"));
    let err = d.call(resolve("fake-value")).await;
    assert!(!serde_json::to_string(&err).unwrap().contains("fake-value"));
    let log = d.call(Request::Log(LogRequest::default())).await;
    assert!(!serde_json::to_string(&log).unwrap().contains("fake-value"));
}

#[tokio::test]
async fn queue_time_is_part_of_timeout_and_kit_always_confirms() {
    let d = Dev::new(103);
    d.init_local().await;
    let gate = d.agent.confirm_gate.lock().await;
    expect_denied(d.call(Request::EmergencyKit).await, DeniedReason::Timeout);
    assert_eq!(d.confirmer.calls(), 0);
    drop(gate);
    d.confirmer.set(FakeDecision::Reject);
    expect_denied(
        d.call(Request::EmergencyKit).await,
        DeniedReason::UserRejected,
    );
    assert_eq!(d.confirmer.calls(), 1);
}

#[tokio::test]
async fn same_title_is_not_a_single_confirmation_target() {
    let d = Dev::new(119);
    d.init_local().await;
    let mut refs = vec![];
    for _ in 0..2 {
        let id = d
            .create("same", "fake", Some(Sensitivity::High), false)
            .await;
        let it = d.item(id).await;
        refs.push(format!(
            "pw://id:{}/id:{}/{}",
            it.summary.group_id, id, it.summary.fields[1].id
        ));
    }
    let r = d
        .call(Request::ResolveRefs(ResolveRefsRequest {
            refs,
            purpose: RevealPurpose::Inject,
        }))
        .await;
    assert!(matches!(r, Response::Resolved(_)));
    assert_eq!(d.confirmer.calls(), 1);
    assert_eq!(d.confirmer.prompts()[0].matches("same").count(), 2);
}

/// 全系统审查：注册域名按公共后缀表（含私有后缀）计算，`github.io` 这类托管域名下
/// 的不同子站不能互相匹配；同一注册域名的子域名按需求 §9 匹配。
#[test]
fn registrable_domain_respects_private_suffixes() {
    use crate::agent::registrable;
    assert_eq!(
        registrable("alice.github.io").as_deref(),
        Some("alice.github.io")
    );
    assert_ne!(
        registrable("alice.github.io"),
        registrable("evil.github.io")
    );
    assert_eq!(
        registrable("a.b.example.co.uk").as_deref(),
        Some("example.co.uk")
    );
    assert_eq!(registrable("login.example.com"), registrable("example.com"));
    assert_eq!(registrable("10.0.0.1").as_deref(), Some("10.0.0.1"));
}

#[tokio::test]
async fn sharing_management_is_unavailable_and_channel_restricted() {
    let d = Dev::new(85);
    d.init_local().await;
    for channel in [Channel::Cli, Channel::Desktop] {
        expect_error(
            d.call_as(channel, Request::ShareJoins).await,
            LocalErrorCode::InvalidRequest,
        );
    }
    for channel in [Channel::Browser, Channel::Mcp, Channel::Ssh] {
        expect_denied(
            d.call_as(channel, Request::ShareJoins).await,
            DeniedReason::ChannelNotAllowed,
        );
    }
}
