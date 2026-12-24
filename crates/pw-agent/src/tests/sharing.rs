use super::*;
use chrono::Duration as Delta;
use pw_core::share::Role;
use std::sync::atomic::Ordering;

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
    for dev in [&a, &b] {
        let Response::History(h) = dev
            .call(Request::History(ItemIdRequest { item_id: id }))
            .await
        else {
            panic!()
        };
        assert_eq!(h.versions[0].updated_by_device, m.member_id);
        assert_eq!(h.versions[0].device_name.as_deref(), Some("乙"));
    }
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
    let Response::GroupSaved(dest) = a
        .call(Request::CreateGroup(CreateGroupRequest {
            name: "未受影响".into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    else {
        panic!()
    };
    a.advance(Delta::seconds(301));
    a.rename(id, "未来").await;
    a.advance(Delta::seconds(-301));
    let Response::ItemSaved(other) = a
        .call(Request::CreateItem(CreateItemRequest {
            group_id: dest.group_id,
            item: draft("可推送", "fake", None, false),
        }))
        .await
    else {
        panic!()
    };
    expect_error(a.sync().await, LocalErrorCode::InvalidRequest);
    let db = crate::agent::lock(&a.agent.store);
    assert!(db.is_pending(id, 2).unwrap());
    assert!(!db.is_pending(other.item_id, 1).unwrap());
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

#[tokio::test]
async fn sharing_interrupted_batch_survives_restart() {
    let (srv, a, b, id) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Edit).await;
    assert_eq!(a.call(Request::ShareRemove(m)).await, Response::Ok);
    let task = list(&a).await.rotation_id.unwrap();
    srv.fault.stage.store(2, Ordering::SeqCst);
    assert!(matches!(a.sync().await, Response::Error(_)));
    let key = format!("batch:{task}");
    let batch = crate::agent::lock(&a.agent.store)
        .meta_get(&key)
        .unwrap()
        .unwrap();
    let batch: serde_json::Value = serde_json::from_str(&batch).unwrap();
    let batch_id = batch["id"].as_str().unwrap().to_owned();
    a.lock().await;
    a.unlock().await;
    a.sync_ok().await;
    assert!(list(&a).await.rotation_id.is_none());
    assert!(srv
        .fault
        .staged
        .lock()
        .unwrap()
        .iter()
        .rev()
        .take(4)
        .all(|path| path.contains(&batch_id)));
    assert_eq!(a.item(id).await.summary.title, "原件");
}
#[tokio::test]
async fn sharing_401_recovery_then_rollback_preserves_cursor() {
    let (srv, a, b, id) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Edit).await;
    srv.fault.deny.store(true, Ordering::SeqCst);
    b.sync().await;
    assert!(b.status().await.shared_groups[0].error.is_some());
    srv.fault.deny.store(false, Ordering::SeqCst);
    b.advance(Delta::seconds(31));
    b.sync().await;
    assert!(b.status().await.shared_groups[0].error.is_none());
    let cursor = || {
        b.agent
            .with_state(|u| {
                u.shares.links[&m.group_id]
                    .db
                    .meta_get(crate::agent::meta::CURSOR)
            })
            .unwrap()
    };
    let before = cursor();
    a.rename(id, "不能接受调包").await;
    a.sync_ok().await;
    srv.fault.tamper.store(true, Ordering::SeqCst);
    b.sync().await;
    assert_eq!(
        b.status().await.shared_groups[0].error,
        Some(LocalErrorCode::RollbackDetected)
    );
    assert_eq!(cursor(), before);
    assert_eq!(b.item(id).await.summary.title, "原件");
    srv.fault.tamper.store(false, Ordering::SeqCst);
    b.sync().await;
    assert_eq!(b.item(id).await.summary.title, "不能接受调包");
}
#[tokio::test]
async fn sharing_move_partial_only_retries_trash() {
    let (srv, a, b, id) = setup().await;
    approve(&srv, &a, &b, Role::Edit).await;
    let dest = b
        .agent
        .with_state(|u| Ok(u.default_group(None).unwrap()))
        .unwrap();
    let request = Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: None,
        patch: ItemPatch::default(),
        move_to_group: Some(dest),
    });
    srv.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(request.clone()).await,
        LocalErrorCode::MoveIncomplete,
    );
    assert_eq!(b.titles().await.len(), 2);
    srv.fault.reject_write.store(false, Ordering::SeqCst);
    assert!(matches!(b.call(request).await, Response::ItemSaved(_)));
    assert_eq!(b.titles().await.len(), 1);
}
#[tokio::test]
async fn sharing_preparing_cancel_and_manual_retry() {
    let (srv, a, _, _) = setup().await;
    let g = a.default_group().await;
    srv.fault.stage.store(1, Ordering::SeqCst);
    assert!(matches!(
        invite(&a, g, Role::Read).await,
        Response::Error(_)
    ));
    let group = list(&a).await;
    let inv = group.invites[0].inv;
    assert_eq!(
        group.invites[0].state,
        pw_proto::api::InviteState::Preparing
    );
    assert_eq!(
        a.call(Request::ShareInviteCancel(ShareInviteCancelRequest {
            group_id: g,
            inv
        }))
        .await,
        Response::Ok
    );
    assert!(matches!(
        invite(&a, g, Role::Read).await,
        Response::ShareInvited(_)
    ));
}
#[tokio::test]
async fn sharing_owner_outbox_survives_rotation() {
    let (srv, a, b, id) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Edit).await;
    a.advance(Delta::seconds(20));
    a.rename(id, "未发送的修改").await;
    let second = a.create_login("未发送的新建", "fake").await;
    srv.server.share_revoke(m.member_id).await.unwrap();
    a.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "未发送的修改");
    assert_eq!(a.item(second).await.summary.title, "未发送的新建");
    assert!(list(&a).await.rotation_id.is_none());
    assert_eq!(a.status().await.pending_changes, 0);
}

#[tokio::test]
async fn sharing_local_only_upgrades_and_another_device_pulls_from_zero() {
    let (srv, a, _, id) = setup().await;
    let own = TestServer::start().await;
    own.fault.legacy.store(true, Ordering::SeqCst);
    let b = Dev::new(420);
    let sk = init_with_server(&b, &own).await;
    let (_, link_id) = approve(&srv, &a, &b, Role::Read).await;
    assert!(b.status().await.shared_groups[0].local_only);
    b.sync_ok().await;
    own.fault.legacy.store(false, Ordering::SeqCst);
    b.sync_ok().await;
    assert!(!b.status().await.shared_groups[0].local_only);
    let c = Dev::new(421);
    join(&c, &b, &own, &sk).await;
    c.sync_ok().await;
    assert_eq!(c.item(id).await.summary.title, "原件");
    assert_eq!(
        b.call(Request::ShareLeave(ShareLeaveRequest {
            link_id,
            force_local: true
        }))
        .await,
        Response::Ok
    );
    b.sync_ok().await;
    c.sync_ok().await;
    assert_eq!(c.item(id).await.summary.title, "原件");
    assert!(b.status().await.shared_groups.is_empty());
    own.fault.legacy.store(true, Ordering::SeqCst);
    expect_error(c.sync().await, LocalErrorCode::ServerError);
    own.fault.legacy.store(false, Ordering::SeqCst);
    assert_eq!(
        c.call(Request::ShareLeave(ShareLeaveRequest {
            link_id,
            force_local: false
        }))
        .await,
        Response::Ok
    );
    c.sync_ok().await;
    b.sync_ok().await;
    assert!(b.status().await.shared_groups.is_empty());
}
#[tokio::test]
async fn sharing_identity_password_and_reunlock() {
    let srv = TestServer::start().await;
    let owner = Dev::new(433);
    let sk = init_with_server(&owner, &srv).await;
    let other = Dev::new(434);
    join(&other, &owner, &srv, &sk).await;
    let g = owner.default_group().await;
    assert!(matches!(
        invite(&owner, g, Role::Read).await,
        Response::ShareInvited(_)
    ));
    let request = Request::ChangePassword(ChangePasswordRequest {
        current_password: PASSWORD.into(),
        new_password: "fake-replacement".into(),
    });
    expect_error(
        other.call(request.clone()).await,
        LocalErrorCode::ReunlockRequired,
    );
    other.lock().await;
    other.unlock().await;
    let key = other
        .agent
        .with_state(|u| Ok(u.owner.as_ref().unwrap().public()))
        .unwrap();
    assert_eq!(other.call(request).await, Response::Ok);
    other.lock().await;
    assert_eq!(
        other
            .call(Request::Unlock(UnlockRequest {
                password: "fake-replacement".into()
            }))
            .await,
        Response::Ok
    );
    assert!(other
        .agent
        .with_state(|u| Ok(u.owner.as_ref().unwrap().public() == key))
        .unwrap());
}
#[tokio::test]
async fn sharing_attachment_move_changes_id_and_can_be_opened() {
    let (srv, a, b, id) = setup().await;
    let source = a.dir.path().join("sample.txt");
    std::fs::write(&source, b"fake").unwrap();
    assert!(matches!(
        a.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: source.to_string_lossy().into(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    approve(&srv, &a, &b, Role::Edit).await;
    let old = b.item(id).await.attachments[0].blob_id;
    let dest = b
        .agent
        .with_state(|u| Ok(u.default_group(None).unwrap()))
        .unwrap();
    let Response::ItemSaved(copied) = b
        .call(Request::UpdateItem(UpdateItemRequest {
            item_id: id,
            base_version: None,
            patch: ItemPatch::default(),
            move_to_group: Some(dest),
        }))
        .await
    else {
        panic!("移动失败")
    };
    let new = b.item(copied.item_id).await.attachments[0].blob_id;
    assert_ne!(old, new);
    let output = b.dir.path().join("copy.txt");
    assert_eq!(
        b.call(Request::SaveAttachment(SaveAttachmentRequest {
            item_id: copied.item_id,
            blob_id: new,
            path: output.to_string_lossy().into()
        }))
        .await,
        Response::Ok
    );
    assert!(std::fs::read(output).unwrap() == b"fake");
}

#[tokio::test]
async fn sharing_offline_private_move_becomes_copy() {
    let srv = TestServer::start().await;
    let a = Dev::new(441);
    let sk = init_with_server(&a, &srv).await;
    let original = a.create_login("离线移动", "fake").await;
    a.sync_ok().await;
    let b = Dev::new(442);
    join(&b, &a, &srv, &sk).await;
    let Response::GroupSaved(target) = a
        .call(Request::CreateGroup(CreateGroupRequest {
            name: "目标".into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    else {
        panic!()
    };
    a.sync_ok().await;
    b.sync_ok().await;
    let dest = target.group_id;
    assert!(matches!(
        b.call(Request::UpdateItem(UpdateItemRequest {
            item_id: original,
            base_version: None,
            move_to_group: Some(dest),
            patch: ItemPatch::default()
        }))
        .await,
        Response::ItemSaved(_)
    ));
    assert!(matches!(
        invite(&a, dest, Role::Edit).await,
        Response::ShareInvited(_)
    ));
    expect_error(b.sync().await, LocalErrorCode::ReunlockRequired);
    b.lock().await;
    b.unlock().await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert!(a.item(original).await.summary.trashed);
    assert!(a
        .agent
        .with_state(|u| Ok(u
            .items
            .iter()
            .any(|(id, s)| *id != original && s.group_id == dest && s.item.title == "离线移动")))
        .unwrap());
}

#[tokio::test]
async fn sharing_takeover_requires_even_empty_recipient_confirmation() {
    let srv = TestServer::start().await;
    let a = Dev::new(452);
    let sk = init_with_server(&a, &srv).await;
    let b = Dev::new(453);
    b.init_local().await;
    let (m, _) = approve(&srv, &a, &b, Role::Read).await;
    srv.server.share_revoke(m.member_id).await.unwrap();
    let other = Dev::new(454);
    join(&other, &a, &srv, &sk).await;
    let g = list(&other).await;
    assert_eq!(g.confirm_recipients, Some(vec![]));
    let r = Request::ShareRotation(ShareRotationRequest {
        group_id: m.group_id,
        rotation_id: g.rotation_id.unwrap(),
        action: RotationAction::Retry,
    });
    other.confirmer.set(FakeDecision::Reject);
    expect_denied(other.call(r.clone()).await, DeniedReason::UserRejected);
    assert!(other.confirmer.prompts().last().unwrap().contains("无人"));
    other.lock().await;
    other.unlock().await;
    other.sync_ok().await;
    assert_eq!(list(&other).await.rotation_id, g.rotation_id);
    other.confirmer.set(FakeDecision::Approve);
    assert_eq!(other.call(r).await, Response::Ok);
    assert!(list(&other).await.rotation_id.is_none());
}
#[tokio::test]
async fn sharing_member_offline_edit_resealed_after_rotation() {
    let (srv, a, b, id) = setup().await;
    approve(&srv, &a, &b, Role::Edit).await;
    let c = Dev::new(456);
    c.init_local().await;
    let (m, _) = approve(&srv, &a, &c, Role::Read).await;
    b.advance(Delta::seconds(10));
    b.rename(id, "离线成员编辑").await;
    srv.server.share_revoke(m.member_id).await.unwrap();
    a.sync_ok().await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "离线成员编辑");
}
#[tokio::test]
async fn sharing_member_trash_and_owner_purge() {
    let (srv, a, b, id) = setup().await;
    approve(&srv, &a, &b, Role::Edit).await;
    assert!(matches!(
        b.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await,
        Response::ItemSaved(_)
    ));
    b.sync_ok().await;
    a.sync_ok().await;
    expect_denied(
        b.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        DeniedReason::OwnerRequired,
    );
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        Response::Ok
    );
    b.sync_ok().await;
    assert!(b.status().await.shared_groups[0].error.is_none());
    expect_error(
        b.call(Request::GetItem(GetItemRequest {
            item_id: id,
            version: None,
        }))
        .await,
        LocalErrorCode::NotFound,
    );
}

#[tokio::test]
async fn sharing_background_approval_survives_reunlock() {
    let (srv, a, b, _) = setup().await;
    let (m, join_id, code) = apply(&a, &b, Role::Edit).await;
    assert_eq!(
        a.call(Request::ShareApprove(ShareApproveRequest {
            group_id: m.group_id,
            member_id: m.member_id,
            code
        }))
        .await,
        Response::Ok
    );
    srv.clock.advance(Delta::seconds(3));
    b.advance(Delta::seconds(3));
    b.agent.tick().await;
    assert!(
        matches!(b.call(Request::ShareJoins).await,Response::ShareJoins { joins } if joins.is_empty())
    );
    b.lock().await;
    b.unlock().await;
    assert!(
        matches!(status(&b,join_id).await,ShareJoinStatus::Approved{link_id} if link_id==join_id)
    );
}

#[tokio::test]
async fn sharing_two_origins_and_downgrade_keep_pending_isolated() {
    let (s, a, b, id) = setup().await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    let other = TestServer::start().await;
    let second = Dev::new(456);
    init_with_server(&second, &other).await;
    let item = second.create_login("另一组", "fake").await;
    second.sync_ok().await;
    approve(&other, &second, &b, Role::Read).await;
    b.rename(id, "待发").await;
    assert_eq!(
        a.call(Request::ShareSetRole(ShareSetRoleRequest {
            group_id: m.group_id,
            member_id: m.member_id,
            role: Role::Read
        }))
        .await,
        Response::Ok
    );
    second.rename(item, "已更新").await;
    second.sync_ok().await;
    b.sync_ok().await;
    assert_eq!(b.item(item).await.summary.title, "已更新");
    assert_eq!(b.item(id).await.summary.title, "待发");
    assert_eq!(a.item(id).await.summary.title, "原件");
    expect_denied(
        b.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await,
        DeniedReason::ShareReadOnly,
    );
    assert_eq!(
        a.call(Request::ShareSetRole(ShareSetRoleRequest {
            group_id: m.group_id,
            member_id: m.member_id,
            role: Role::Edit
        }))
        .await,
        Response::Ok
    );
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "待发");
}

#[tokio::test]
async fn sharing_card_reveal_and_two_owner_devices() {
    let srv = TestServer::start().await;
    let a = Dev::new(471);
    let sk = init_with_server(&a, &srv).await;
    let b = Dev::new(472);
    b.init_local().await;
    let group_id = a.default_group().await;
    let Response::ShareInvited(i) = invite(&a, group_id, Role::Read).await else {
        panic!()
    };
    let preview = Request::ShareJoin(ShareJoinRequest::Preview {
        url: i.url,
        member_name: "乙".into(),
    });
    srv.fault.bad_card.store(true, Ordering::SeqCst);
    expect_error(
        b.call(preview.clone()).await,
        LocalErrorCode::InvalidRequest,
    );
    srv.fault.bad_card.store(false, Ordering::SeqCst);
    let Response::ShareJoinState(state) = b.call(preview).await else {
        panic!()
    };
    let join_id = state.join_id;
    b.call(Request::ShareJoin(ShareJoinRequest::Accept { join_id }))
        .await;
    let other = Dev::new(473);
    join(&other, &a, &srv, &sk).await;
    let p = list(&other).await.pending.remove(0);
    assert_eq!(p.status, PendingStatus::Ready);
    assert_eq!(p, list(&a).await.pending.remove(0));
    srv.fault.bad_reveal.store(true, Ordering::SeqCst);
    b.advance(Delta::seconds(3));
    expect_error(
        b.call(Request::ShareJoinStatus(ShareJoinStatusRequest { join_id }))
            .await,
        LocalErrorCode::RollbackDetected,
    );
    srv.fault.bad_reveal.store(false, Ordering::SeqCst);
    srv.clock.advance(Delta::seconds(3));
    let ShareJoinStatus::Pending { code } = status(&b, join_id).await else {
        panic!()
    };
    b.lock().await;
    b.unlock().await;
    let Response::ShareJoins { joins } = b.call(Request::ShareJoins).await else {
        panic!()
    };
    assert!(matches!(&joins[0].status,ShareJoinStatus::Pending{code:c} if c==&code));
    assert_eq!(
        a.call(Request::ShareApprove(ShareApproveRequest {
            group_id,
            member_id: p.member_id,
            code
        }))
        .await,
        Response::Ok
    );
}

#[tokio::test]
async fn sharing_backup_needs_online_snapshot() {
    let (srv, a, _, id) = setup().await;
    let b = Dev::new(474);
    let sk = b.init_local().await;
    approve(&srv, &a, &b, Role::Read).await;
    b.advance(Delta::seconds(2));
    let Response::BackupDone(info) = b.call(Request::BackupNow).await else {
        panic!()
    };
    let file = pw_core::export::ExportFile::from_json(&std::fs::read(&info.path).unwrap()).unwrap();
    assert!(file.records.iter().all(|r| r.record_id != id));
    let c = Dev::new(475);
    c.faults.offline.store(true, Ordering::SeqCst);
    assert!(matches!(
        c.call(Request::BackupRestore(BackupRestoreRequest {
            path: info.path,
            secret_key: Some(sk.into()),
            password: Some(PASSWORD.into())
        }))
        .await,
        Response::Restored(_)
    ));
    assert!(c.titles().await.is_empty());
    c.sync_ok().await;
    assert!(c.titles().await.is_empty());
    c.faults.offline.store(false, Ordering::SeqCst);
    c.sync_ok().await;
    assert_eq!(c.item(id).await.summary.title, "原件");
}

#[tokio::test]
async fn sharing_stale_refresh_and_independent_backoff() {
    let (srv, a, b, id) = setup().await;
    approve(&srv, &a, &b, Role::Edit).await;
    b.rename(id, "刷新后重发").await;
    srv.fault.stale.store(true, Ordering::SeqCst);
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "刷新后重发");
    srv.fault.reject_write.store(true, Ordering::SeqCst);
    b.rename(id, "稍后重试").await;
    b.agent.tick().await;
    let n = srv.fault.pulls.load(Ordering::SeqCst);
    b.agent.tick().await;
    assert_eq!(srv.fault.pulls.load(Ordering::SeqCst), n);
    srv.fault.reject_write.store(false, Ordering::SeqCst);
    b.advance(Delta::seconds(31));
    b.agent.tick().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "稍后重试");
}

#[tokio::test]
async fn sharing_corrupt_cache_does_not_stop_other_connection() {
    let (s, a, b, _) = setup().await;
    let (_, link) = approve(&s, &a, &b, Role::Read).await;
    let other = TestServer::start().await;
    let second = Dev::new(481);
    init_with_server(&second, &other).await;
    let id = second.create_login("其他连接", "fake").await;
    second.sync_ok().await;
    approve(&other, &second, &b, Role::Read).await;
    b.lock().await;
    let path = b.dir.path().join(format!("home/shares/{link}.db"));
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE versions SET ciphertext=x'00' WHERE kind='group_share'",
            [],
        )
        .unwrap();
    second.rename(id, "正常同步").await;
    second.sync_ok().await;
    b.unlock().await;
    b.sync_ok().await;
    assert_eq!(b.item(id).await.summary.title, "正常同步");
    assert!(b
        .status()
        .await
        .shared_groups
        .iter()
        .any(|v| v.link_id == link && v.error == Some(LocalErrorCode::RollbackDetected)));
    assert_eq!(
        b.call(Request::ShareLeave(ShareLeaveRequest {
            link_id: link,
            force_local: true
        }))
        .await,
        Response::Ok
    );
    assert_eq!(b.status().await.shared_groups.len(), 1);
}

#[tokio::test]
async fn sharing_rotation_blocked_by_corrupt_item_then_repaired() {
    let (srv, a, b, id) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Read).await;
    assert_eq!(a.call(Request::ShareRemove(m)).await, Response::Ok);
    let task = list(&a).await.rotation_id.unwrap();
    let db = rusqlite::Connection::open(a.dir.path().join("home/vault.db")).unwrap();
    let row = crate::agent::lock(&a.agent.store)
        .latest(id)
        .unwrap()
        .unwrap();
    let sql = "UPDATE versions SET ciphertext=? WHERE record_id=? AND version=?";
    db.execute(
        sql,
        rusqlite::params![vec![0u8], id.to_string(), row.version],
    )
    .unwrap();
    expect_error(a.sync().await, LocalErrorCode::RotationBlocked);
    assert_eq!(list(&a).await.blocked_item_id, Some(id));
    db.execute(
        sql,
        rusqlite::params![row.ciphertext, id.to_string(), row.version],
    )
    .unwrap();
    assert_eq!(
        a.call(Request::ShareRotation(ShareRotationRequest {
            group_id: m.group_id,
            rotation_id: task,
            action: RotationAction::Retry
        }))
        .await,
        Response::Ok
    );
    assert!(list(&a).await.rotation_id.is_none());
}

#[tokio::test]
async fn sharing_revoked_member_cannot_disappear_or_return() {
    let (srv, a, b, _) = setup().await;
    let (m, _) = approve(&srv, &a, &b, Role::Read).await;
    assert_eq!(a.call(Request::ShareRemove(m)).await, Response::Ok);
    let task = list(&a).await.rotation_id.unwrap();
    for fault in [1, 2] {
        srv.fault.bad_members.store(fault, Ordering::SeqCst);
        expect_error(a.sync().await, LocalErrorCode::RollbackDetected);
    }
    srv.fault.bad_members.store(0, Ordering::SeqCst);
    assert_eq!(list(&a).await.rotation_id, Some(task));
    a.sync_ok().await;
    assert!(list(&a).await.rotation_id.is_none());
}

#[tokio::test]
async fn sharing_browser_move_and_mcp_permissions() {
    let (srv, a, b, id) = setup().await;
    let dest = b.default_group().await;
    let (m, _) = approve(&srv, &a, &b, Role::Read).await;
    let save = Request::SaveLogin(SaveLoginRequest {
        item_id: Some(id),
        group_id: Some(dest),
        title: None,
        url: "https://example.org/login".into(),
        username: "test".into(),
        password: "fake".into(),
    });
    expect_denied(
        b.call_as(Channel::Browser, save.clone()).await,
        DeniedReason::ShareReadOnly,
    );
    expect_denied(
        b.call_as(
            Channel::Mcp,
            Request::Reveal(RevealRequest {
                item_id: id,
                field_ids: vec![],
                version: None,
                purpose: RevealPurpose::Display,
            }),
        )
        .await,
        DeniedReason::NotAiReadable,
    );
    assert!(
        matches!(b.call_as(Channel::Mcp,Request::Status).await,Response::Status(s) if s.shared_groups.is_empty())
    );
    assert_eq!(
        a.call(Request::ShareSetRole(ShareSetRoleRequest {
            group_id: m.group_id,
            member_id: m.member_id,
            role: Role::Edit
        }))
        .await,
        Response::Ok
    );
    b.sync_ok().await;
    let Response::ItemSaved(saved) = b.call_as(Channel::Browser, save).await else {
        panic!()
    };
    assert_ne!(saved.item_id, id);
    assert_eq!(saved.group_id, dest);
    a.sync_ok().await;
    assert!(a.item(id).await.summary.trashed);
}

#[tokio::test]
async fn sharing_attachment_quota_preserves_outbox() {
    let (srv, a, b, id) = setup().await;
    approve(&srv, &a, &b, Role::Edit).await;
    let path = b.dir.path().join("fake.txt");
    std::fs::write(&path, b"fake").unwrap();
    assert!(matches!(
        b.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: path.to_string_lossy().into(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    srv.fault.quota.store(true, Ordering::SeqCst);
    b.sync_ok().await;
    assert_eq!(
        b.status().await.shared_groups[0].error,
        Some(LocalErrorCode::ServerError)
    );
    a.sync_ok().await;
    assert!(a.item(id).await.attachments.is_empty());
    srv.fault.quota.store(false, Ordering::SeqCst);
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.attachments.len(), 1);
}

async fn claim_only(a: &Dev, b: &Dev, g: Uuid) -> Uuid {
    let Response::ShareInvited(i) = invite(a, g, Role::Read).await else {
        panic!("邀请失败")
    };
    let Response::ShareJoinState(v) = b
        .call(Request::ShareJoin(ShareJoinRequest::Preview {
            url: i.url,
            member_name: "申请人".into(),
        }))
        .await
    else {
        panic!()
    };
    let join_id = v.join_id;
    assert!(matches!(
        b.call(Request::ShareJoin(ShareJoinRequest::Accept { join_id }))
            .await,
        Response::ShareJoinState(_)
    ));
    join_id
}
async fn new_group(a: &Dev, name: &str) -> Uuid {
    let Response::GroupSaved(g) = a
        .call(Request::CreateGroup(CreateGroupRequest {
            name: name.into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    else {
        panic!()
    };
    g.group_id
}
fn moving(id: Uuid, dest: Uuid) -> Request {
    Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: None,
        move_to_group: Some(dest),
        patch: ItemPatch::default(),
    })
}
#[tokio::test]
async fn review_bad_claim_is_rejectable_and_rotation_continues() {
    let (s, a, b, _) = setup().await;
    let (m, _) = approve(&s, &a, &b, Role::Read).await;
    let c = Dev::new(501);
    c.init_local().await;
    claim_only(&a, &c, m.group_id).await;
    s.fault.bad_claim.store(true, Ordering::SeqCst);
    s.server.share_revoke(m.member_id).await.unwrap();
    a.sync_ok().await;
    let g = list(&a).await;
    assert!(g.rotation_id.is_none());
    let p = &g.pending[0];
    assert_eq!(p.status, PendingStatus::RejectOnly);
    assert_ne!(p.member_name, "申请人");
    assert_eq!(
        a.call(Request::ShareReject(ShareMemberRequest {
            member_id: p.member_id,
            group_id: m.group_id
        }))
        .await,
        Response::Ok
    );
}
#[tokio::test]
async fn review_failed_reveal_only_affects_one_claim() {
    let (s, a, b, _) = setup().await;
    claim_only(&a, &b, a.default_group().await).await;
    s.fault.refuse_reveal.store(true, Ordering::SeqCst);
    assert_eq!(
        list(&a).await.pending[0].status,
        PendingStatus::WaitingReveal
    );
    s.fault.refuse_reveal.store(false, Ordering::SeqCst);
    assert_eq!(list(&a).await.pending[0].status, PendingStatus::Ready);
}
#[tokio::test]
async fn review_import_never_uses_member_group() {
    let (s, a, b, _) = setup().await;
    let own = b.default_group().await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    let file = b.dir.path().join("synthetic.1pux");
    super::import::fake_1pux(&file);
    let import = Request::Import1pux(ImportRequest {
        path: file.to_string_lossy().into_owned(),
    });
    let Response::ImportReport(report) = b.call(import.clone()).await else {
        panic!("同名不应阻断导入")
    };
    assert_eq!(report.vaults[0].group_id, own);
    assert!(matches!(
        b.call(Request::UpdateGroup(UpdateGroupRequest {
            group_id: own,
            name: Some("已改名".into()),
            icon: None,
            default_sensitivity: None
        }))
        .await,
        Response::GroupSaved(_)
    ));
    let Response::ImportReport(report) = b.call(import).await else {
        panic!()
    };
    assert_ne!(report.vaults[0].group_id, m.group_id);
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.titles().await, vec!["原件"]);
}
#[tokio::test]
async fn review_default_group_is_owned_and_deterministic() {
    let (s, a, b, _) = setup().await;
    let own = b.default_group().await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    let other = new_group(&b, "备选").await;
    assert!(matches!(
        b.call(Request::UpdateGroup(UpdateGroupRequest {
            group_id: own,
            name: Some("已改名".into()),
            icon: None,
            default_sensitivity: None
        }))
        .await,
        Response::GroupSaved(_)
    ));
    b.agent
        .with_state(|u| {
            assert_eq!(u.default_group(Some(m.group_id)), Some(own.min(other)));
            assert_eq!(u.default_group(None), Some(own.min(other)));
            Ok(())
        })
        .unwrap();
}
#[tokio::test]
async fn review_join_failure_keeps_other_pending() {
    let (s, a, b, _) = setup().await;
    let g = a.default_group().await;
    let first = claim_only(&a, &b, g).await;
    let second = claim_only(&a, &b, g).await;
    list(&a).await;
    crate::agent::lock(&b.agent.store)
        .meta_set(&format!("pending:{first}"), "invalid")
        .unwrap();
    let Response::ShareJoins { joins } = b.call(Request::ShareJoins).await else {
        panic!("一条损坏不应阻断待办")
    };
    assert!(joins
        .iter()
        .any(|v| v.join_id == first && matches!(v.status, ShareJoinStatus::Failed {})));
    assert!(joins
        .iter()
        .any(|v| v.join_id == second && matches!(v.status, ShareJoinStatus::Pending { .. })));
    drop(s);
}
#[tokio::test]
async fn review_slow_member_request_not_whole_sync_deadline() {
    let (s, a, b, id) = setup().await;
    approve(&s, &a, &b, Role::Read).await;
    a.rename(id, "慢请求").await;
    a.sync_ok().await;
    tokio::time::pause();
    s.fault.slow_pull.store(true, Ordering::SeqCst);
    b.sync_ok().await;
    tokio::time::resume();
    assert_eq!(b.item(id).await.summary.title, "慢请求");
}
#[tokio::test]
async fn review_cancel_open_invite_preserves_aborted_rotation() {
    let (s, a, b, _) = setup().await;
    let (m, _) = approve(&s, &a, &b, Role::Read).await;
    assert!(matches!(
        invite(&a, m.group_id, Role::Read).await,
        Response::ShareInvited(_)
    ));
    let inv = list(&a).await.invites[0].inv;
    s.server.share_revoke(m.member_id).await.unwrap();
    let rotation_id = list(&a).await.rotation_id.unwrap();
    assert_eq!(
        a.call(Request::ShareRotation(ShareRotationRequest {
            group_id: m.group_id,
            rotation_id,
            action: RotationAction::Abort
        }))
        .await,
        Response::Ok
    );
    assert_eq!(
        a.call(Request::ShareInviteCancel(ShareInviteCancelRequest {
            group_id: m.group_id,
            inv
        }))
        .await,
        Response::Ok
    );
    a.sync_ok().await;
    assert_eq!(list(&a).await.rotation_id, Some(rotation_id));
}
#[tokio::test]
async fn review_owner_list_race_refreshes_before_reporting_rollback() {
    let s = TestServer::start().await;
    let a = Dev::new(503);
    let sk = init_with_server(&a, &s).await;
    let b = Dev::new(504);
    b.init_local().await;
    let (m, _) = approve(&s, &a, &b, Role::Read).await;
    let other = Dev::new(505);
    join(&other, &a, &s, &sk).await;
    for role in [Role::Edit, Role::Read] {
        let groups = a
            .agent
            .owned(a.agent.remote().unwrap().as_ref())
            .await
            .unwrap();
        assert_eq!(
            a.call(Request::ShareSetRole(ShareSetRoleRequest {
                group_id: m.group_id,
                member_id: m.member_id,
                role
            }))
            .await,
            Response::Ok
        );
        s.fault
            .old_lists
            .lock()
            .unwrap()
            .push_back(pw_proto::api::ListSharesResponse { groups });
        if role == Role::Edit {
            other.sync_ok().await;
        }
        assert_eq!(list(&other).await.members[0].role, role);
    }
}
#[tokio::test]
async fn review_real_disconnect_during_rotation_resumes_same_batch() {
    let (s, a, b, _) = setup().await;
    let (m, _) = approve(&s, &a, &b, Role::Read).await;
    s.server.share_revoke(m.member_id).await.unwrap();
    s.fault.staged.lock().unwrap().clear();
    *s.fault.offline_after_stage.lock().unwrap() = Some(a.faults.clone());
    expect_error(a.sync().await, LocalErrorCode::ServerUnreachable);
    assert_eq!(s.fault.staged.lock().unwrap().len(), 1);
    a.faults.offline.store(false, Ordering::SeqCst);
    a.sync_ok().await;
    let paths = s.fault.staged.lock().unwrap();
    assert_eq!(paths[0], paths[1]);
}

#[tokio::test]
async fn review_multihop_uses_final_destination() {
    let srv = TestServer::start().await;
    let a = Dev::new(510);
    let sk = init_with_server(&a, &srv).await;
    let id = a.create_login("多次移动", "fake").await;
    let middle = new_group(&a, "途中").await;
    let dest = new_group(&a, "最终").await;
    a.sync_ok().await;
    let b = Dev::new(511);
    join(&b, &a, &srv, &sk).await;
    for group in [middle, dest] {
        assert!(matches!(
            b.call(moving(id, group)).await,
            Response::ItemSaved(_)
        ));
    }
    b.rename(id, "离线编辑").await;
    assert!(matches!(
        invite(&a, middle, Role::Edit).await,
        Response::ShareInvited(_)
    ));
    expect_error(b.sync().await, LocalErrorCode::ReunlockRequired);
    b.lock().await;
    b.unlock().await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.titles().await, vec!["离线编辑"]);
    a.agent
        .with_state(|u| {
            assert!(!u.items.values().any(|i| i.group_id == middle));
            assert!(u
                .items
                .values()
                .any(|i| i.group_id == dest && !i.item.trashed));
            Ok(())
        })
        .unwrap();
}

fn converted(a: &Dev, id: Uuid, target: Uuid) {
    let db = crate::agent::lock(&a.agent.store);
    let v = db.latest(id).unwrap().unwrap().version;
    db.meta_set_json(
        "converted",
        &std::collections::BTreeMap::from([(id, (v, target))]),
    )
    .unwrap();
}
#[tokio::test]
async fn review_converted_handles_trashed_and_purged_source() {
    let (_s, a, _, id) = setup().await;
    let target = a.create_login("副本", "fake").await;
    a.sync_ok().await;
    converted(&a, id, target);
    assert!(matches!(
        a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await,
        Response::ItemSaved(_)
    ));
    a.sync_ok().await;
    assert!(crate::agent::lock(&a.agent.store)
        .meta_get("converted")
        .unwrap()
        .is_none());
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        Response::Ok
    );
    converted(&a, id, target);
    a.sync_ok().await;
    assert!(crate::agent::lock(&a.agent.store)
        .meta_get("converted")
        .unwrap()
        .is_none());
}
#[tokio::test]
async fn review_converted_changed_source_isolated_and_retryable() {
    let (_s, a, _, id) = setup().await;
    let dest = new_group(&a, "副本组").await;
    let Response::ItemSaved(saved) = a
        .call(Request::CreateItem(CreateItemRequest {
            group_id: dest,
            item: draft("副本", "fake", None, false),
        }))
        .await
    else {
        panic!()
    };
    a.sync_ok().await;
    converted(&a, id, saved.item_id);
    let version = a.rename(id, "更新过的原件").await;
    a.sync_ok().await;
    assert_move_warning(&a, id).await;
    a.sync_ok().await;
    assert_move_warning(&a, id).await;
    assert!(!a.item(id).await.summary.trashed);
    let retry = Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: Some(version),
        move_to_group: Some(dest),
        patch: ItemPatch::default(),
    });
    assert_eq!(a.call(retry).await, Response::ItemSaved(saved));
    assert!(a.status().await.sync_error.is_none());
    assert!(a.item(id).await.summary.trashed);
    assert_eq!(a.titles().await, vec!["副本"]);
}
#[tokio::test]
async fn review_move_lost_trash_ack_checks_actual_state() {
    let (s, a, b, id) = setup().await;
    let dest = b.default_group().await;
    approve(&s, &a, &b, Role::Edit).await;
    s.fault.lost_write.store(true, Ordering::SeqCst);
    let response = b.call(moving(id, dest)).await;
    assert!(matches!(response, Response::ItemSaved(_)));
    assert!(b.item(id).await.summary.trashed);
    assert_eq!(b.titles().await.len(), 1);
    assert!(crate::agent::lock(&b.agent.store)
        .meta_get(&format!("move:{id}"))
        .unwrap()
        .is_none());
}
#[tokio::test]
async fn review_move_target_outbox_has_recovery_marker() {
    let (s, a, b, _) = setup().await;
    let id = b.create_login("待复制", "fake").await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    let request = moving(id, m.group_id);
    s.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(request.clone()).await,
        LocalErrorCode::MoveIncomplete,
    );
    assert!(!b.item(id).await.summary.trashed);
    b.agent
        .with_state(|u| {
            let db = &u.shares.links[&m.group_id].db;
            assert!(db.meta_get(&format!("move:{id}"))?.is_some());
            Ok(())
        })
        .unwrap();
    b.lock().await;
    b.unlock().await;
    assert_move_warning(&b, id).await;
    s.fault.reject_write.store(false, Ordering::SeqCst);
    assert!(matches!(b.call(request).await, Response::ItemSaved(_)));
    assert!(b.status().await.sync_error.is_none());
    a.sync_ok().await;
    assert_eq!(a.titles().await.len(), 2);
}

#[tokio::test]
async fn review_move_marker_failure_rolls_back_member_copy() {
    let (s, a, b, _) = setup().await;
    let id = b.create_login("新建失败", "fake").await;
    let (m, link) = approve(&s, &a, &b, Role::Edit).await;
    let path = b.dir.path().join(format!("home/shares/{link}.db"));
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_move BEFORE INSERT ON meta WHEN NEW.key LIKE 'move:%' BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    assert!(matches!(
        b.call(moving(id, m.group_id)).await,
        Response::Error(_)
    ));
    assert_eq!(b.titles().await.len(), 2);
    assert_eq!(
        db.query_row("SELECT count(*) FROM versions WHERE pending=1", [], |r| r
            .get::<_, u64>(
            0
        ))
        .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER fail_move").unwrap();
    assert!(matches!(
        b.call(moving(id, m.group_id)).await,
        Response::ItemSaved(_)
    ));
    assert_eq!(b.titles().await.len(), 2);
}
#[tokio::test]
async fn review_move_abandon_keeps_both_items() {
    let (s, a, b, id) = setup().await;
    let dest = b.default_group().await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    s.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(moving(id, dest)).await,
        LocalErrorCode::MoveIncomplete,
    );
    s.fault.reject_write.store(false, Ordering::SeqCst);
    let version = b.item(id).await.summary.version;
    let abandon = Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: Some(version),
        move_to_group: Some(m.group_id),
        patch: ItemPatch::default(),
    });
    assert_move_warning(&b, id).await;
    assert!(
        matches!(b.call_as(Channel::Desktop, abandon).await, Response::ItemSaved(saved) if saved.item_id == id)
    );
    assert!(b.status().await.sync_error.is_none());
    assert!(crate::agent::lock(&b.agent.store)
        .meta_get(&format!("move:{id}"))
        .unwrap()
        .is_none());
    assert_eq!(b.titles().await.len(), 2);
}

async fn trash(d: &Dev, id: Uuid) {
    let response = d
        .call(Request::TrashItem(ItemIdRequest { item_id: id }))
        .await;
    assert!(matches!(response, Response::ItemSaved(_)), "{response:?}");
}

#[tokio::test]
async fn move_marker_clears_after_source_is_trashed_by_hand() {
    let (s, a, b, id) = setup().await;
    let dest = b.default_group().await;
    approve(&s, &a, &b, Role::Edit).await;
    s.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(moving(id, dest)).await,
        LocalErrorCode::MoveIncomplete,
    );
    s.fault.reject_write.store(false, Ordering::SeqCst);
    let (_, copy) = b.agent.pending_move(id).unwrap().unwrap();
    // 两份都在时不能自己收尾
    b.sync_ok().await;
    assert_move_warning(&b, id).await;

    trash(&b, id).await;
    b.sync_ok().await;
    assert!(b.status().await.sync_error.is_none());
    assert!(b.agent.pending_move(id).unwrap().is_none());
    assert!(b.item(id).await.summary.trashed);
    let kept = b.item(copy.item_id).await.summary;
    assert!(!kept.trashed);
    assert_eq!((kept.group_id, kept.version), (dest, copy.version));
}

#[tokio::test]
async fn move_marker_stays_until_copy_is_stored() {
    let (s, a, b, _) = setup().await;
    let id = b.create_login("待复制", "fake").await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    s.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(moving(id, m.group_id)).await,
        LocalErrorCode::MoveIncomplete,
    );
    trash(&b, id).await;
    b.sync().await;
    assert_move_warning(&b, id).await;

    s.fault.reject_write.store(false, Ordering::SeqCst);
    b.sync_ok().await;
    assert!(b.status().await.sync_error.is_none());
    assert!(b.agent.pending_move(id).unwrap().is_none());
    a.sync_ok().await;
    assert_eq!(a.titles().await.len(), 2);
}

#[tokio::test]
async fn move_marker_waits_for_source_trash_to_reach_server() {
    let (_s, a, _, id) = setup().await;
    let target = a.create_login("副本", "fake").await;
    let other = new_group(&a, "另一个分组").await;
    a.sync_ok().await;
    converted(&a, id, target);
    a.rename(id, "原件有变化").await;
    invite(&a, other, Role::Read).await;
    assert_move_warning(&a, id).await;

    a.faults.offline.store(true, Ordering::SeqCst);
    trash(&a, id).await;
    expect_error(a.sync().await, LocalErrorCode::ServerUnreachable);
    assert_move_warning(&a, id).await;

    a.faults.offline.store(false, Ordering::SeqCst);
    let purge = Request::PurgeItem(ItemIdRequest { item_id: id });
    let response = a.call(purge).await;
    assert!(!matches!(response, Response::Error(_)), "{response:?}");
    a.sync_ok().await;
    assert!(a.status().await.sync_error.is_none());
    assert!(a.agent.pending_move(id).unwrap().is_none());
    assert_eq!(a.titles().await, vec!["副本"]);
}

#[tokio::test]
async fn review_move_lost_copy_ack_recovers_by_new_id() {
    let (s, a, b, _) = setup().await;
    let id = b.create_login("目标回应丢失", "fake").await;
    let (m, _) = approve(&s, &a, &b, Role::Edit).await;
    s.fault.lost_write.store(true, Ordering::SeqCst);
    assert!(matches!(
        b.call(moving(id, m.group_id)).await,
        Response::ItemSaved(_)
    ));
    a.sync_ok().await;
    assert_eq!(a.titles().await.len(), 2);
    assert!(b.item(id).await.summary.trashed);
    assert!(b.agent.pending_move(id).unwrap().is_none());
}
#[tokio::test]
async fn review_corrupt_claim_pin_isolated() {
    let (_s, a, b, _) = setup().await;
    let (m, _, _) = apply(&a, &b, Role::Read).await;
    let groups = a
        .agent
        .owned(a.agent.remote().unwrap().as_ref())
        .await
        .unwrap();
    let inv = groups[0].pending[0].inv;
    crate::agent::lock(&a.agent.store)
        .meta_set(&format!("claim:{inv}"), "invalid")
        .unwrap();
    let p = list(&a).await.pending.remove(0);
    assert_eq!(p.member_id, m.member_id);
    assert_eq!(p.status, PendingStatus::RejectOnly);
    assert_eq!(a.call(Request::ShareReject(m)).await, Response::Ok);
}

async fn assert_move_warning(d: &Dev, id: Uuid) {
    let warning = d.status().await.sync_error.unwrap();
    assert!(warning.contains("move_incomplete") && warning.contains(&id.to_string()));
}

#[tokio::test]
async fn review2_move_retry_never_discards_patch() {
    let (s, a, b, id) = setup().await;
    let dest = b.default_group().await;
    approve(&s, &a, &b, Role::Edit).await;
    s.fault.reject_write.store(true, Ordering::SeqCst);
    expect_error(
        b.call(moving(id, dest)).await,
        LocalErrorCode::MoveIncomplete,
    );
    s.fault.reject_write.store(false, Ordering::SeqCst);
    let (_, copy) = b.agent.pending_move(id).unwrap().unwrap();
    let edit = Request::UpdateItem(UpdateItemRequest {
        item_id: id,
        base_version: Some(b.item(id).await.summary.version),
        move_to_group: Some(dest),
        patch: ItemPatch {
            title: Some("新名称".into()),
            ..Default::default()
        },
    });
    let login = Request::SaveLogin(SaveLoginRequest {
        item_id: Some(id),
        group_id: Some(dest),
        title: None,
        url: "https://example.org/login".into(),
        username: "test".into(),
        password: "fake-new".into(),
    });
    for (channel, req) in [
        (Channel::Desktop, edit.clone()),
        (Channel::Cli, edit),
        (Channel::Browser, login),
    ] {
        let error = expect_error(
            b.call_as(channel, req).await,
            LocalErrorCode::MoveIncomplete,
        );
        assert!(error.message.contains("先完成移动再修改"));
        assert!(!b.item(id).await.summary.trashed);
        assert_eq!(b.item(copy.item_id).await.summary.version, copy.version);
        assert!(b.agent.pending_move(id).unwrap().is_some());
    }
    assert_eq!(b.call(moving(id, dest)).await, Response::ItemSaved(copy));
}

async fn roster(a: &Dev) -> pw_proto::api::ListSharesResponse {
    let groups = a
        .agent
        .owned(a.agent.remote().unwrap().as_ref())
        .await
        .unwrap();
    pw_proto::api::ListSharesResponse { groups }
}

#[tokio::test]
async fn review2_alternating_old_rosters_report_rollback() {
    let (s, a, b, _) = setup().await;
    let (m, _) = approve(&s, &a, &b, Role::Read).await;
    let mut old = vec![];
    for role in [Role::Edit, Role::Read] {
        old.push(roster(&a).await);
        assert_eq!(
            a.call(Request::ShareSetRole(ShareSetRoleRequest {
                group_id: m.group_id,
                member_id: m.member_id,
                role
            }))
            .await,
            Response::Ok
        );
    }
    a.sync_ok().await;
    s.fault
        .old_lists
        .lock()
        .unwrap()
        .extend(old.into_iter().cycle().take(6));
    expect_error(a.sync().await, LocalErrorCode::RollbackDetected);
}

#[tokio::test]
async fn review2_earlier_conflict_cannot_hide_later_rollback() {
    let (s, a, b, _) = setup().await;
    approve(&s, &a, &b, Role::Read).await;
    let c = Dev::new(602);
    c.init_local().await;
    approve(&s, &a, &c, Role::Edit).await;
    a.sync_ok().await;
    let mut list = roster(&a).await;
    let members = &mut list.groups[0].members;
    members[0].share_version += 1;
    let mut changed = list.clone();
    changed.groups[0].members[1].member_name.push('改');
    list.groups[0].members[1].share_version -= 1;
    for altered in [changed, list] {
        s.fault.old_lists.lock().unwrap().extend(vec![altered; 6]);
        expect_error(a.sync().await, LocalErrorCode::RollbackDetected);
        s.fault.old_lists.lock().unwrap().clear();
    }
}

#[tokio::test]
async fn review2_changing_roster_does_not_mask_tampered_page() {
    let (s, a, b, id) = setup().await;
    approve(&s, &a, &b, Role::Read).await;
    let first = roster(&a).await;
    let mut next = first.clone();
    next.groups[0].members[0].share_version += 1;
    s.fault
        .old_lists
        .lock()
        .unwrap()
        .extend([first, next].into_iter().cycle().take(6));
    crate::agent::lock(&a.agent.store)
        .meta_set(crate::agent::meta::CURSOR, "0")
        .unwrap();
    *a.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut page| {
        for c in &mut page.changes {
            if c.record_id == id {
                c.ciphertext = pw_core::encoding::Base64Url::new(vec![0; 64]);
            }
        }
        page
    }));
    expect_error(a.sync().await, LocalErrorCode::RollbackDetected);
}

#[tokio::test]
async fn review2_replaced_pinned_claim_warns_until_verified_again() {
    let (s, a, b, _) = setup().await;
    claim_only(&a, &b, a.default_group().await).await;
    s.fault.bad_claim.store(true, Ordering::SeqCst);
    assert_eq!(list(&a).await.pending[0].status, PendingStatus::RejectOnly);
    assert!(a.status().await.sync_error.is_none());
    s.fault.bad_claim.store(false, Ordering::SeqCst);
    assert_eq!(list(&a).await.pending[0].status, PendingStatus::Ready);
    s.fault.bad_claim.store(true, Ordering::SeqCst);
    assert_eq!(list(&a).await.pending[0].status, PendingStatus::RejectOnly);
    assert!(a
        .status()
        .await
        .sync_error
        .unwrap()
        .contains("rollback_detected"));
    a.sync_ok().await;
    assert!(a
        .status()
        .await
        .sync_error
        .unwrap()
        .contains("rollback_detected"));
    s.fault.bad_claim.store(false, Ordering::SeqCst);
    a.sync_ok().await;
    assert!(a.status().await.sync_error.is_none());
}

#[tokio::test]
async fn review2_approval_also_reports_replaced_claim_in_status() {
    let (s, a, b, _) = setup().await;
    let (m, _, code) = apply(&a, &b, Role::Read).await;
    s.fault.bad_claim.store(true, Ordering::SeqCst);
    expect_error(
        a.call(Request::ShareApprove(ShareApproveRequest {
            group_id: m.group_id,
            member_id: m.member_id,
            code,
        }))
        .await,
        LocalErrorCode::RollbackDetected,
    );
    assert!(a
        .status()
        .await
        .sync_error
        .unwrap()
        .contains("rollback_detected"));
    assert_eq!(a.call(Request::ShareReject(m)).await, Response::Ok);
    a.sync_ok().await;
    assert!(a.status().await.sync_error.is_none());
}

#[tokio::test]
async fn review2_missing_invite_or_swapped_reveal_warns_and_allows_rejection() {
    let (s, a, b, _) = setup().await;
    let (m, _, _) = apply(&a, &b, Role::Read).await;
    let mut changed = roster(&a).await;
    let mut missing = changed.clone();
    changed.groups[0].pending[0].reveal.as_mut().unwrap().nonce[0] ^= 1;
    let p = &mut missing.groups[0].pending[0];
    p.inv = Uuid::from_u128(901);
    crate::agent::lock(&a.agent.store)
        .meta_set_json(&format!("claim:{}", p.inv), &p.claim)
        .unwrap();
    for altered in [changed, missing] {
        s.fault.old_lists.lock().unwrap().extend(vec![altered; 2]);
        let p = list(&a).await.pending.remove(0);
        assert_eq!(p.status, PendingStatus::RejectOnly);
        assert_eq!(p.member_id, m.member_id);
        assert!(a
            .status()
            .await
            .sync_error
            .unwrap()
            .contains("rollback_detected"));
        assert_eq!(list(&a).await.pending[0].status, PendingStatus::Ready);
        assert!(a.status().await.sync_error.is_none());
    }
    assert_eq!(a.call(Request::ShareReject(m)).await, Response::Ok);
}

#[tokio::test]
async fn review2_unrelated_invite_does_not_consume_move_warning() {
    let (_s, a, _, id) = setup().await;
    let target = a.create_login("副本", "fake").await;
    let other = new_group(&a, "另一个分组").await;
    a.sync_ok().await;
    converted(&a, id, target);
    a.rename(id, "原件有变化").await;
    assert!(matches!(
        invite(&a, other, Role::Read).await,
        Response::ShareInvited(_)
    ));
    assert_move_warning(&a, id).await;
    a.faults.offline.store(true, Ordering::SeqCst);
    let offline = expect_error(a.sync().await, LocalErrorCode::ServerUnreachable);
    let warning = a.status().await.sync_error.unwrap();
    assert!(warning.contains("move_incomplete") && warning.contains(&offline.message));
    a.lock().await;
    assert!(!a
        .status()
        .await
        .sync_error
        .unwrap_or_default()
        .contains(&id.to_string()));
    a.unlock().await;
    assert_move_warning(&a, id).await;
}

#[tokio::test]
async fn share_list_reports_whether_sharing_is_enabled() {
    let srv = TestServer::start().await;
    let owner = Dev::new(470);
    init_with_server(&owner, &srv).await;
    let enabled = |r: Response| match r {
        Response::ShareList(l) => l.sharing_enabled,
        other => panic!("未取得共享列表：{other:?}"),
    };
    // 首次共享前就要告诉桌面先要主密码，免得点一次被拒才出输入框。
    assert!(!enabled(owner.call(Request::ShareList).await));
    let g = owner.default_group().await;
    assert!(matches!(
        invite(&owner, g, Role::Read).await,
        Response::ShareInvited(_)
    ));
    assert!(enabled(owner.call(Request::ShareList).await));
}
