//! 本地模式：没有服务端也能用；增改、历史、回收站 30 天清理；本地 ↔ 同步切换。

use super::*;
use pw_core::chrono::Duration as CDuration;

#[tokio::test]
async fn works_without_server_create_edit_history() {
    let d = Dev::new(1);
    // 未初始化时：status 能用，其他请求报未初始化
    let s = d.status().await;
    assert!(!s.initialized);
    expect_error(
        d.call(Request::List(ListRequest::default())).await,
        LocalErrorCode::NotInitialized,
    );

    d.init_local().await;
    let s = d.status().await;
    assert_eq!(s.mode, Some(Mode::Local));
    assert!(!s.locked);
    assert_eq!(s.server_url, None);

    let id = d.create_login("邮箱", "pw-1").await;
    d.advance(CDuration::minutes(1));
    let v2 = d.rename(id, "工作邮箱").await;
    assert_eq!(v2, 2);
    assert_eq!(d.titles().await, vec!["工作邮箱".to_string()]);
    // 历史：新的在前
    let h = d.history_titles(id).await;
    assert_eq!(h, vec!["工作邮箱".to_string(), "邮箱".to_string()]);
    // 读旧版本
    match d
        .call(Request::GetItem(GetItemRequest {
            item_id: id,
            version: Some(1),
        }))
        .await
    {
        Response::Item(it) => assert_eq!(it.summary.title, "邮箱"),
        other => panic!("{other:?}"),
    }
    // 值
    let vals = d.reveal_all(id).await;
    assert!(vals.contains(&("密码".to_string(), "pw-1".to_string())));

    // base_version 不对 → 冲突
    expect_error(
        d.call(Request::UpdateItem(UpdateItemRequest {
            item_id: id,
            base_version: Some(1),
            patch: ItemPatch {
                title: Some("x".into()),
                ..Default::default()
            },
            move_to_group: None,
        }))
        .await,
        LocalErrorCode::Conflict,
    );

    // 锁定后不能读，解锁后数据还在（重新从库里解密）
    d.lock().await;
    expect_error(
        d.call(Request::List(ListRequest::default())).await,
        LocalErrorCode::Locked,
    );
    expect_error(
        d.call(Request::Unlock(UnlockRequest {
            password: "wrong password".into(),
        }))
        .await,
        LocalErrorCode::UnlockFailed,
    );
    d.unlock().await;
    assert_eq!(d.titles().await, vec!["工作邮箱".to_string()]);

    // 重开 agent（同一目录）：数据都在
    let Dev { dir, .. } = d;
    let d = Dev::in_dir(1, dir);
    assert!(d.status().await.initialized);
    assert!(d.status().await.locked);
    d.unlock().await;
    assert_eq!(d.titles().await, vec!["工作邮箱".to_string()]);
    assert_eq!(d.history_titles(id).await.len(), 2);
}

#[tokio::test]
async fn trash_restore_and_30_day_cleanup() {
    let d = Dev::new(2);
    d.init_local().await;
    let keep = d.create_login("留着", "a").await;
    let gone = d.create_login("要删", "b").await;

    // 删除 → 回收站 → 恢复
    assert!(matches!(
        d.call(Request::TrashItem(ItemIdRequest { item_id: gone }))
            .await,
        Response::ItemSaved(_)
    ));
    assert_eq!(d.titles().await, vec!["留着".to_string()]);
    match d
        .call(Request::List(ListRequest {
            trashed: true,
            ..Default::default()
        }))
        .await
    {
        Response::Items(l) => {
            assert_eq!(l.items.len(), 1);
            assert!(l.items[0].trashed);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        d.call(Request::RestoreItem(RestoreItemRequest {
            item_id: gone,
            version: None,
        }))
        .await,
        Response::ItemSaved(_)
    ));
    assert_eq!(d.titles().await.len(), 2);
    // 恢复时条目钥匙记录也一起回到非回收站状态（否则服务端 30 天后会清掉钥匙）
    let key = crate::agent::lock(&d.agent.store)
        .latest(pw_core::record::key_record_id(gone))
        .unwrap()
        .unwrap();
    assert!(!key.trashed);
    assert_eq!(key.version, 3);

    // 再删；29 天后不清，30 天后清
    d.call(Request::TrashItem(ItemIdRequest { item_id: gone }))
        .await;
    d.advance(CDuration::days(29));
    d.agent.tick().await;
    assert_eq!(d.history_titles(gone).await.len(), 4);
    d.advance(CDuration::days(1) + CDuration::hours(1));
    d.agent.tick().await;
    expect_error(
        d.call(Request::History(ItemIdRequest { item_id: gone }))
            .await,
        LocalErrorCode::NotFound,
    );
    assert_eq!(d.titles().await, vec!["留着".to_string()]);
    let _ = keep;

    // 锁定状态下也能清（只删密文）
    let another = d.create_login("锁着也清", "c").await;
    d.call(Request::TrashItem(ItemIdRequest { item_id: another }))
        .await;
    d.lock().await;
    d.advance(CDuration::days(31));
    assert_eq!(d.agent.sweep_trash().unwrap(), 1);
    d.unlock().await;
    assert_eq!(d.titles().await, vec!["留着".to_string()]);
}

#[tokio::test]
async fn purge_now_and_groups() {
    let d = Dev::new(3);
    d.init_local().await;
    let id = d.create_login("马上删", "x").await;
    // 不在回收站里的不能直接彻底删除
    expect_error(
        d.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        LocalErrorCode::InvalidRequest,
    );
    d.call(Request::TrashItem(ItemIdRequest { item_id: id }))
        .await;
    assert_eq!(
        d.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        Response::Ok
    );
    assert!(d.titles().await.is_empty());

    // 新分组；“公司”分组强制高敏感
    match d
        .call(Request::CreateGroup(CreateGroupRequest {
            name: "公司".into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    {
        Response::GroupSaved(_) => {}
        other => panic!("{other:?}"),
    }
    match d.call(Request::ListGroups).await {
        Response::Groups(g) => {
            let c = g.groups.iter().find(|g| g.name == "公司").unwrap();
            assert_eq!(c.default_sensitivity, Sensitivity::High);
        }
        other => panic!("{other:?}"),
    }
    // 在高敏感分组里建的条目默认高敏感；移到“个人”后敏感度不变
    let company = d.group_named("公司").await;
    let saved = match d
        .call(Request::CreateItem(CreateItemRequest {
            group_id: company,
            item: draft("公司邮箱", "y", None, false),
        }))
        .await
    {
        Response::ItemSaved(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        d.item(saved.item_id).await.summary.sensitivity,
        Sensitivity::High
    );
    let personal = d.default_group().await;
    match d
        .call(Request::UpdateItem(UpdateItemRequest {
            item_id: saved.item_id,
            base_version: Some(saved.version),
            patch: ItemPatch::default(),
            move_to_group: Some(personal),
        }))
        .await
    {
        Response::ItemSaved(s) => assert_eq!(s.group_id, personal),
        other => panic!("{other:?}"),
    }
    let it = d.item(saved.item_id).await;
    assert_eq!(it.summary.group_id, personal);
    // 移动后还能读值（条目钥匙重新包到新分组下）
    assert!(d
        .reveal_all(saved.item_id)
        .await
        .contains(&("密码".to_string(), "y".to_string())));
}

#[tokio::test]
async fn local_to_sync_then_two_devices_then_back_to_local() {
    let srv = TestServer::start().await;
    let a = Dev::new(10);
    let sk = a.init_local().await;
    let first = a.create_login("本地建的", "p1").await;
    a.rename(first, "本地改的").await;

    // 本地 → 同步：已有数据（含历史）全部上传
    let code = srv.setup_code().await;
    match a
        .call(Request::ServerConnect(ServerConnectRequest {
            server_url: srv.url.clone(),
            setup_code: code,
            device_name: None,
        }))
        .await
    {
        Response::Status(s) => {
            assert_eq!(s.mode, Some(Mode::Sync));
            assert_eq!(s.pending_changes, 0);
            assert_eq!(s.server_url.as_deref(), Some(srv.url.as_str()));
        }
        other => panic!("server_connect 失败：{other:?}"),
    }

    // 第二台设备加入后能看到全部数据和历史
    let b = Dev::new(11);
    join(&b, &a, &srv, &sk).await;
    assert_eq!(b.titles().await, vec!["本地改的".to_string()]);
    assert_eq!(b.history_titles(first).await.len(), 2);
    assert!(b
        .reveal_all(first)
        .await
        .contains(&("密码".to_string(), "p1".to_string())));

    // 两台互相同步
    let from_b = b.create_login("B 建的", "pb").await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(
        a.titles().await,
        vec!["B 建的".to_string(), "本地改的".to_string()]
    );
    a.rename(from_b, "A 改了 B 建的").await;
    a.sync_ok().await;
    b.sync_ok().await;
    assert_eq!(b.item(from_b).await.summary.title, "A 改了 B 建的");

    // 设备列表
    match a.call(Request::Devices).await {
        Response::Devices(l) => assert_eq!(l.devices.len(), 2),
        other => panic!("{other:?}"),
    }

    // 同步 → 本地：照常使用，不再连服务端
    match a.call(Request::ServerDisconnect).await {
        Response::Status(s) => {
            assert_eq!(s.mode, Some(Mode::Local));
            assert_eq!(s.server_url, None);
        }
        other => panic!("{other:?}"),
    }
    let later = a.create_login("断开后建的", "z").await;
    a.rename(later, "断开后改的").await;
    assert_eq!(a.titles().await.len(), 3);
    expect_error(a.sync().await, LocalErrorCode::WrongMode);
    // 断开时作废了自己的令牌：服务端上只剩 B
    match b.call(Request::Devices).await {
        Response::Devices(l) => assert_eq!(l.devices.len(), 1),
        other => panic!("{other:?}"),
    }
    // B 看不到 A 断开后的修改
    b.sync_ok().await;
    assert_eq!(b.titles().await.len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn private_files_even_with_group_writable_umask() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dev::new(88);
    let srv = TestServer::start().await;
    init_with_server(&d, &srv).await;
    let home = &d.agent.config().paths.home;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(home), 0o700);
    for name in [
        "vault.db",
        "access-log.db",
        "secret-key",
        "vault.db-wal",
        "vault.db-shm",
        "access-log.db-wal",
        "access-log.db-shm",
    ] {
        assert_eq!(mode(&home.join(name)), 0o600, "{name}");
    }
    let path = d.dir.path().join("export").join("test.1e9pw");
    assert!(matches!(
        d.call(Request::Export(ExportRequest {
            path: path.to_string_lossy().into_owned()
        }))
        .await,
        Response::Exported(_)
    ));
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    let p = d.dir.path().join("runtime/agent.sock");
    let _listener = crate::ipc::Listener::bind(p.to_str().unwrap()).unwrap();
    assert_eq!(mode(p.parent().unwrap()), 0o700);
    assert_eq!(mode(&p), 0o600);
}

#[tokio::test]
async fn attachment_key_pages_follow_writes_and_reload() {
    let d = Dev::new(125);
    d.init_local().await;
    let id = d.create_login("entry", "fake").await;
    let path = d.dir.path().join("attachment");
    std::fs::write(&path, b"fake").unwrap();
    assert!(matches!(
        d.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: path.to_string_lossy().into_owned(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    for round in 0..3 {
        if round == 1 {
            d.rename(id, "edited").await;
        }
        if round == 2 {
            d.lock().await;
            d.unlock().await;
        }
        let st = crate::agent::lock(&d.agent.state);
        let a = &st.as_ref().unwrap().items[&id].item.attachments[0];
        assert!(crate::memlock::tracked(a.key.as_bytes()));
    }
}
#[cfg(unix)]
#[tokio::test]
async fn backup_input_must_be_regular() {
    let d = Dev::new(126);
    let err = d
        .call(Request::BackupRestore(BackupRestoreRequest {
            path: "/dev/null".into(),
            password: None,
            secret_key: None,
        }))
        .await;
    assert!(expect_error(err, LocalErrorCode::InvalidRequest)
        .message
        .contains("普通文件"));
}
