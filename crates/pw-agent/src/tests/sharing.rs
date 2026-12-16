use super::*;
use chrono::Duration as Delta;
use pw_core::share::Role;

async fn invite(owner: &Dev, group_id: Uuid, role: Role) -> Response {
    owner
        .call(Request::ShareInvite(ShareInviteRequest {
            group_id,
            role,
            owner_name: "甲".into(),
            current_password: Some(PASSWORD.into()),
        }))
        .await
}
async fn list(owner: &Dev) -> ShareGroup {
    let Response::ShareList(mut l) = owner.call(Request::ShareList).await else {
        panic!("未取得共享列表")
    };
    l.groups.remove(0)
}
async fn status(member: &Dev, join_id: Uuid) -> ShareJoinStatus {
    member.advance(Delta::seconds(3));
    let r = member
        .call(Request::ShareJoinStatus(ShareJoinStatusRequest { join_id }))
        .await;
    match r {
        Response::ShareJoinState(s) => s.status,
        other => panic!("查询加入进度失败 {other:?}"),
    }
}
async fn apply(owner: &Dev, member: &Dev, role: Role) -> (ShareMemberRequest, Uuid, SecretString) {
    let group_id = owner.default_group().await;
    let url = match invite(owner, group_id, role).await {
        Response::ShareInvited(i) => i.url,
        other => panic!("邀请失败 {other:?}"),
    };
    let Response::ShareJoinState(s) = member
        .call(Request::ShareJoin(ShareJoinRequest::Preview {
            url,
            member_name: "乙".into(),
        }))
        .await
    else {
        panic!("预览失败")
    };
    assert!(matches!(s.status, ShareJoinStatus::Preview {}));
    let join_id = s.join_id;
    assert!(matches!(
        member
            .call(Request::ShareJoin(ShareJoinRequest::Accept { join_id }))
            .await,
        Response::ShareJoinState(ShareJoinState {
            status: ShareJoinStatus::WaitingOwner {},
            ..
        })
    ));
    member.lock().await;
    member.unlock().await;
    let p = list(owner).await.pending.remove(0);
    assert_eq!(p.status, PendingStatus::Ready);
    let ShareJoinStatus::Pending { code } = status(member, join_id).await else {
        panic!("未公布")
    };
    (
        ShareMemberRequest {
            group_id,
            member_id: p.member_id,
        },
        join_id,
        code,
    )
}
async fn approve(
    srv: &TestServer,
    owner: &Dev,
    member: &Dev,
    role: Role,
) -> (ShareMemberRequest, Uuid) {
    let (m, join_id, code) = apply(owner, member, role).await;
    assert_eq!(
        owner
            .call(Request::ShareApprove(ShareApproveRequest {
                group_id: m.group_id,
                member_id: m.member_id,
                code
            }))
            .await,
        Response::Ok
    );
    srv.clock.advance(Delta::seconds(3));
    let ShareJoinStatus::Approved { link_id } = status(member, join_id).await else {
        panic!("未批准")
    };
    (m, link_id)
}
async fn setup() -> (TestServer, Dev, Dev, Uuid) {
    let s = TestServer::start().await;
    let a = Dev::new(401);
    init_with_server(&a, &s).await;
    let id = a.create_login("原件", "fake").await;
    a.sync_ok().await;
    let b = Dev::new(402);
    b.init_local().await;
    (s, a, b, id)
}
#[tokio::test]
async fn sharing_role_change_rotation_and_three_401() {
    let (_s, a, b, id) = setup().await;
    let (m, _) = approve(&_s, &a, &b, Role::Read).await;
    assert_eq!(b.item(id).await.summary.title, "原件");
    expect_denied(
        b.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await,
        DeniedReason::ShareReadOnly,
    );
    let role = Request::ShareSetRole(ShareSetRoleRequest {
        group_id: m.group_id,
        member_id: m.member_id,
        role: Role::Edit,
    });
    a.confirmer.set(FakeDecision::Reject);
    expect_denied(a.call(role.clone()).await, DeniedReason::UserRejected);
    a.confirmer.set(FakeDecision::Approve);
    assert_eq!(a.call(role).await, Response::Ok);
    b.sync().await;
    b.rename(id, "新版本").await;
    b.sync().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "新版本");
    assert_eq!(a.call(Request::ShareRemove(m)).await, Response::Ok);
    a.sync_ok().await;
    assert!(list(&a).await.rotation_id.is_none());
    assert!(a.history_titles(id).await.contains(&"原件".into()));
    a.rename(id, "移除后").await;
    a.sync_ok().await;
    for secs in [0, 1, 30] {
        b.advance(Delta::seconds(secs));
        b.sync().await;
        assert_eq!(b.item(id).await.summary.title, "新版本");
    }
    b.advance(Delta::seconds(31));
    b.sync().await;
    assert!(b.status().await.shared_groups.is_empty());
    assert!(b.titles().await.is_empty());
}
#[tokio::test]
async fn sharing_fifth_wrong_code_is_terminal() {
    let (_s, a, b, _) = setup().await;
    let (m, _, code) = apply(&a, &b, Role::Read).await;
    let wrong = if code.expose() == "000000" {
        "111111"
    } else {
        "000000"
    };
    let n = a.confirmer.calls();
    for value in [wrong, wrong, wrong, wrong, wrong, code.expose()] {
        expect_error(
            a.call(Request::ShareApprove(ShareApproveRequest {
                group_id: m.group_id,
                member_id: m.member_id,
                code: value.into(),
            }))
            .await,
            LocalErrorCode::InvalidRequest,
        );
    }
    assert_eq!(a.confirmer.calls(), n);
    assert_eq!(list(&a).await.pending[0].status, PendingStatus::RejectOnly);
    assert_eq!(a.call(Request::ShareReject(m)).await, Response::Ok);
}
#[tokio::test]
async fn sharing_move_rekeys_and_force_leave_is_local() {
    let (_s, a, b, id) = setup().await;
    let (_, link_id) = approve(&_s, &a, &b, Role::Edit).await;
    let dest = b
        .agent
        .with_state(|u| Ok(u.default_group(None).unwrap()))
        .unwrap();
    let r = b
        .call(Request::UpdateItem(UpdateItemRequest {
            item_id: id,
            base_version: None,
            patch: ItemPatch::default(),
            move_to_group: Some(dest),
        }))
        .await;
    let Response::ItemSaved(v) = r else {
        panic!("复制失败 {r:?}")
    };
    assert_ne!(id, v.item_id);
    assert!(b.item(id).await.summary.trashed);
    assert_eq!(
        b.call(Request::ShareLeave(ShareLeaveRequest {
            link_id,
            force_local: true
        }))
        .await,
        Response::Ok
    );
    b.lock().await;
    b.unlock().await;
    assert_eq!(b.titles().await, vec!["原件"]);
    assert_eq!(
        list(&a).await.members[0].status,
        pw_proto::api::MemberStatus::Active
    );
}

#[tokio::test]
async fn sharing_future_write_rejected_and_other_group_survives() {
    let (_s, a, _, id) = setup().await;
    a.advance(Delta::seconds(301));
    a.rename(id, "未来").await;
    expect_error(a.sync().await, LocalErrorCode::InvalidRequest);
    assert!(a.status().await.pending_changes > 0);
}
#[tokio::test]
async fn sharing_emergency_revoke_resume_and_old_member_history() {
    let (srv, a, b, id) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Edit).await;
    let c = Dev::new(403);
    c.init_local().await;
    let (_, link_id) = approve(&srv, &a, &c, Role::Read).await;
    srv.server.share_revoke(m.member_id).await.unwrap();
    let task = list(&a).await.rotation_id.unwrap();
    let r = ShareRotationRequest {
        group_id: m.group_id,
        rotation_id: task,
        action: RotationAction::Abort,
    };
    assert_eq!(a.call(Request::ShareRotation(r)).await, Response::Ok);
    a.lock().await;
    a.unlock().await;
    a.sync_ok().await;
    assert_eq!(list(&a).await.rotation_id, Some(task));
    assert_eq!(
        a.call(Request::ShareRotation(ShareRotationRequest {
            action: RotationAction::Retry,
            ..r
        }))
        .await,
        Response::Ok
    );
    a.rename(id, "换代后").await;
    a.sync_ok().await;
    c.sync().await;
    assert_eq!(c.item(id).await.summary.title, "换代后");
    assert!(c.history_titles(id).await.contains(&"原件".into()));
    assert_eq!(
        c.call(Request::ShareLeave(ShareLeaveRequest {
            link_id,
            force_local: false
        }))
        .await,
        Response::Ok
    );
    assert!(!c
        .dir
        .path()
        .join(format!("home/shares/{link_id}.db"))
        .exists());
    a.sync_ok().await;
    assert!(list(&a).await.rotation_id.is_none());
}
#[tokio::test]
async fn sharing_legacy_device_blocks_invite() {
    let srv = TestServer::start().await;
    let a = Dev::new(410);
    let sk = init_with_server(&a, &srv).await;
    let old = Dev::new(411);
    join(&old, &a, &srv, &sk).await;
    let token = crate::agent::lock(&old.agent.store)
        .meta_get(crate::agent::meta::TOKEN)
        .unwrap()
        .unwrap();
    let token = crate::secret_store::unprotect_str(&token).unwrap();
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/v1/account", srv.url))
        .bearer_auth(token.as_str())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let e = expect_error(
        invite(&a, a.default_group().await, Role::Read).await,
        LocalErrorCode::DevicesOutdated,
    );
    assert_eq!(e.devices.len(), 1);
    assert_eq!(Some(e.devices[0].id), old.status().await.device_id);
}
#[tokio::test]
async fn sharing_offline_read_and_security_rules() {
    let (srv, a, b, _) = setup().await;
    let sensitive = a
        .create("高敏感", "fake", Some(Sensitivity::High), false)
        .await;
    let (m, _) = approve(&srv, &a, &b, Role::Edit).await;
    b.confirmer.set(FakeDecision::Reject);
    expect_denied(
        b.call(Request::Reveal(RevealRequest {
            item_id: sensitive,
            field_ids: vec![],
            version: None,
            purpose: RevealPurpose::Display,
        }))
        .await,
        DeniedReason::UserRejected,
    );
    b.confirmer.set(FakeDecision::Approve);
    expect_denied(
        b.call(Request::UpdateItem(UpdateItemRequest {
            item_id: sensitive,
            base_version: None,
            move_to_group: None,
            patch: ItemPatch {
                ai_readable: Some(true),
                ..Default::default()
            },
        }))
        .await,
        DeniedReason::OwnerRequired,
    );
    expect_denied(
        b.call(Request::CreateItem(CreateItemRequest {
            group_id: m.group_id,
            item: draft("越权", "fake", None, true),
        }))
        .await,
        DeniedReason::OwnerRequired,
    );
    b.faults
        .offline
        .store(true, std::sync::atomic::Ordering::SeqCst);
    b.sync().await;
    assert_eq!(
        b.status().await.shared_groups[0].error,
        Some(LocalErrorCode::ServerUnreachable)
    );
    assert_eq!(b.item(sensitive).await.summary.title, "高敏感");
    let personal = b
        .agent
        .with_state(|u| Ok(u.default_group(None).unwrap()))
        .unwrap();
    assert!(matches!(
        b.call(Request::CreateItem(CreateItemRequest {
            group_id: personal,
            item: draft("本机", "fake", None, false)
        }))
        .await,
        Response::ItemSaved(_)
    ));
}
