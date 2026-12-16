//! 同步：并发改同一条（晚的胜、另一份进历史）、离线修改后重连、令牌作废后报错、拒绝服务端的旧版本。

use std::sync::atomic::Ordering;

use super::*;
use crate::agent::{lock, meta};
use pw_core::chrono::Duration as CDuration;

/// 服务端 + 两台已互通的设备。
async fn pair() -> (TestServer, Dev, Dev) {
    let (srv, a, b, _) = pair_with_key().await;
    (srv, a, b)
}

/// 同上，另外给出额外密钥（再加入第三台设备用）。
async fn pair_with_key() -> (TestServer, Dev, Dev, String) {
    let srv = TestServer::start().await;
    let a = Dev::new(20);
    let sk = init_with_server(&a, &srv).await;
    let b = Dev::new(21);
    join(&b, &a, &srv, &sk).await;
    (srv, a, b, sk)
}

#[tokio::test]
async fn concurrent_edit_later_wins_other_goes_to_history() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("原标题", "p").await;
    a.sync_ok().await;
    b.sync_ok().await;
    assert_eq!(b.item(id).await.summary.title, "原标题");

    // 两边同时改：A 先改（早），B 后改（晚）；A 先推上去
    a.advance(CDuration::seconds(10));
    a.rename(id, "A 的改动").await;
    b.advance(CDuration::seconds(20));
    b.rename(id, "B 的改动").await;
    a.sync_ok().await;
    // B 推送时 409 → 拉取 → 按 updated_at 合并：B 晚，B 胜
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "B 的改动");
    assert_eq!(b.item(id).await.summary.title, "B 的改动");
    for d in [&a, &b] {
        let h = d.history_titles(id).await;
        assert!(
            h.contains(&"A 的改动".to_string()),
            "历史里要有 A 的改动：{h:?}"
        );
        assert!(h.contains(&"原标题".to_string()));
        assert_eq!(h[0], "B 的改动");
    }

    // 反过来：B 改得早但后推，A 改得晚先推 → A 胜，B 的那份进历史
    b.advance(CDuration::seconds(5));
    b.rename(id, "B 早改").await;
    a.advance(CDuration::seconds(60));
    a.rename(id, "A 晚改").await;
    a.sync_ok().await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "A 晚改");
    assert_eq!(b.item(id).await.summary.title, "A 晚改");
    assert!(b.history_titles(id).await.contains(&"B 早改".to_string()));
    assert!(a.history_titles(id).await.contains(&"B 早改".to_string()));
    // 两边的历史一致
    assert_eq!(a.history_titles(id).await, b.history_titles(id).await);
    assert_eq!(a.status().await.pending_changes, 0);
    assert_eq!(b.status().await.pending_changes, 0);
}

#[tokio::test]
async fn offline_edit_then_reconnect() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("在线建的", "p").await;
    a.sync_ok().await;

    a.faults.offline.store(true, Ordering::SeqCst);
    a.rename(id, "离线改的").await;
    let new_id = a.create_login("离线建的", "q").await;
    expect_error(a.sync().await, LocalErrorCode::ServerUnreachable);
    let s = a.status().await;
    assert!(s.pending_changes > 0);
    assert!(s.sync_error.is_some());
    // 离线时照常能读
    assert_eq!(a.item(new_id).await.summary.title, "离线建的");

    a.faults.offline.store(false, Ordering::SeqCst);
    a.sync_ok().await;
    let s = a.status().await;
    assert_eq!(s.pending_changes, 0);
    assert!(s.sync_error.is_none());
    b.sync_ok().await;
    assert_eq!(
        b.titles().await,
        vec!["离线建的".to_string(), "离线改的".to_string()]
    );
}

#[tokio::test]
async fn background_tick_pushes_changes() {
    let (_srv, a, b) = pair().await;
    a.create_login("后台推", "p").await;
    assert!(a.status().await.pending_changes > 0);
    a.agent.tick().await;
    assert_eq!(a.status().await.pending_changes, 0);
    // B 没有待推的：没到同步间隔不拉，到了就拉
    b.agent.tick().await;
    assert!(b.titles().await.is_empty());
    b.advance(CDuration::seconds(31));
    b.agent.tick().await;
    assert_eq!(b.titles().await, vec!["后台推".to_string()]);
}

#[tokio::test]
async fn revoked_token_reports_error() {
    let (_srv, a, b) = pair().await;
    let b_id = b.status().await.device_id.unwrap();
    assert_eq!(
        a.call(Request::RevokeDevice(RevokeDeviceRequest {
            device_id: b_id
        }))
        .await,
        Response::Ok
    );
    b.create_login("作废后建的", "p").await;
    expect_error(b.sync().await, LocalErrorCode::TokenRevoked);
    let s = b.status().await;
    assert!(s.sync_error.is_some());
    // 本机数据还能用
    assert_eq!(b.titles().await, vec!["作废后建的".to_string()]);
}

#[tokio::test]
async fn rejects_tampered_or_old_version_from_server() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("v1", "p").await;
    a.rename(id, "v2").await;
    a.sync_ok().await;
    b.sync_ok().await;
    assert_eq!(b.item(id).await.summary.title, "v2");

    // 1) 服务端把第 1 版的密文换成第 2 版的（同版本号、内容不同）→ 报回滚，整页不写
    let v2_ct = lock(&b.agent.store)
        .version(id, 2)
        .unwrap()
        .unwrap()
        .ciphertext;
    let hook: crate::testing::ChangesHook = Box::new(move |mut r| {
        for c in &mut r.changes {
            if c.record_id == id && c.version == 1 {
                c.ciphertext = pw_core::encoding::Base64Url::new(v2_ct.clone());
            }
        }
        r
    });
    *b.faults.changes_hook.lock().unwrap() = Some(hook);
    lock(&b.agent.store).meta_set(meta::CURSOR, "0").unwrap();
    expect_error(b.sync().await, LocalErrorCode::RollbackDetected);
    assert!(b.status().await.sync_error.unwrap().contains("回滚"));
    assert_eq!(b.item(id).await.summary.title, "v2");
    *b.faults.changes_hook.lock().unwrap() = None;
    b.sync_ok().await;

    // 2) 服务端声称这条记录最新只有第 1 版（被回滚到旧数据）→ 推送时报回滚
    b.rename(id, "v3").await;
    *b.faults.put_conflict.lock().unwrap() = Some(1);
    expect_error(b.sync().await, LocalErrorCode::RollbackDetected);
    *b.faults.put_conflict.lock().unwrap() = None;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(a.item(id).await.summary.title, "v3");

    // 3) 服务端给出版本号为 0 的记录 → 报回滚
    let fake_id = id;
    let hook: crate::testing::ChangesHook = Box::new(move |mut r| {
        if let Some(c) = r.changes.iter().find(|c| c.record_id == fake_id).cloned() {
            let mut old = c;
            old.version = 0;
            r.changes.push(old);
        }
        r
    });
    *a.faults.changes_hook.lock().unwrap() = Some(hook);
    lock(&a.agent.store).meta_set(meta::CURSOR, "0").unwrap();
    expect_error(a.sync().await, LocalErrorCode::RollbackDetected);
}

#[tokio::test]
async fn purge_propagates_and_attachments_sync() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("带附件", "p").await;
    let file = a.dir.path().join("附件.txt");
    std::fs::write(&file, b"fake attachment bytes").unwrap();
    let saved = match a
        .call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: file.to_string_lossy().into_owned(),
            name: None,
        }))
        .await
    {
        Response::ItemSaved(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(saved.version, 2);
    a.sync_ok().await;
    b.sync_ok().await;
    let it = b.item(id).await;
    assert_eq!(it.attachments.len(), 1);
    let out = b.dir.path().join("取回.txt");
    assert_eq!(
        b.call(Request::SaveAttachment(SaveAttachmentRequest {
            item_id: id,
            blob_id: it.attachments[0].blob_id,
            path: out.to_string_lossy().into_owned(),
        }))
        .await,
        Response::Ok
    );
    assert_eq!(std::fs::read(&out).unwrap(), b"fake attachment bytes");

    // A 删除再彻底删除 → B 同步后也没了
    a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
        .await;
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: id }))
            .await,
        Response::Ok
    );
    b.sync_ok().await;
    expect_error(
        b.call(Request::History(ItemIdRequest { item_id: id }))
            .await,
        LocalErrorCode::NotFound,
    );
}

#[tokio::test]
async fn change_password_reaches_other_device() {
    let (_srv, a, b) = pair().await;
    assert_eq!(
        a.call(Request::ChangePassword(ChangePasswordRequest {
            current_password: PASSWORD.into(),
            new_password: "new fake password".into(),
        }))
        .await,
        Response::Ok
    );
    b.sync_ok().await;
    b.lock().await;
    // 旧密码不行，新密码可以
    expect_error(
        b.call(Request::Unlock(UnlockRequest {
            password: PASSWORD.into(),
        }))
        .await,
        LocalErrorCode::UnlockFailed,
    );
    assert_eq!(
        b.call(Request::Unlock(UnlockRequest {
            password: "new fake password".into(),
        }))
        .await,
        Response::Ok
    );
}

#[tokio::test]
async fn too_many_join_requests_says_try_later() {
    let srv = TestServer::start().await;
    let a = Dev::new(70);
    let sk = init_with_server(&a, &srv).await;
    let mut last = None;
    for seed in 71..80 {
        let d = Dev::new(seed);
        let r = d
            .call(Request::Join(JoinRequest {
                server_url: srv.url.clone(),
                secret_key: sk.as_str().into(),
                password: PASSWORD.into(),
                device_name: None,
            }))
            .await;
        if let Response::Error(e) = r {
            last = Some(e);
            break;
        }
    }
    let e = last.expect("加入请求太多时服务端应返回 429");
    assert_eq!(e.code, LocalErrorCode::ServerError);
    assert!(e.message.contains("稍后再试"), "{}", e.message);
}

#[tokio::test]
async fn restore_from_trash_syncs_item_key() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("删了又恢复", "p").await;
    a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
        .await;
    a.call(Request::RestoreItem(RestoreItemRequest {
        item_id: id,
        version: None,
    }))
    .await;
    a.sync_ok().await;
    b.sync_ok().await;
    let key = lock(&b.agent.store)
        .latest(pw_core::record::key_record_id(id))
        .unwrap()
        .unwrap();
    assert!(!key.trashed, "服务端上的条目钥匙也不在回收站");
    assert!(b
        .reveal_all(id)
        .await
        .contains(&("密码".to_string(), "p".to_string())));
}

#[tokio::test]
async fn preserve_every_offline_revision_and_mark_remote_backup_due() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("one", "fake").await;
    a.sync_ok().await;
    b.sync_ok().await;
    b.call(Request::BackupNow).await;
    a.advance(CDuration::seconds(10));
    a.rename(id, "remote").await;
    a.sync_ok().await;
    b.rename(id, "local1").await;
    b.rename(id, "local2").await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert_eq!(
        b.history_titles(id).await,
        ["remote", "local2", "local1", "remote", "one"]
    );
    assert_eq!(a.history_titles(id).await, b.history_titles(id).await);
    a.call(Request::BackupNow).await;
    b.rename(id, "next").await;
    b.sync_ok().await;
    a.sync_ok().await;
    assert!(lock(&a.agent.store)
        .meta_get(meta::CHANGED)
        .unwrap()
        .is_some());
}
#[tokio::test]
async fn repeated_conflicts_and_failed_revoke_are_not_success() {
    let (_srv, a, _b) = pair().await;
    a.create_login("pending", "fake").await;
    *a.faults.put_conflict.lock().unwrap() = Some(1);
    expect_error(a.sync().await, LocalErrorCode::Conflict);
    assert!(a.status().await.pending_changes > 0);
    a.faults.offline.store(true, Ordering::SeqCst);
    expect_error(
        a.call(Request::ServerDisconnect).await,
        LocalErrorCode::ServerUnreachable,
    );
    assert_eq!(a.status().await.mode, Some(Mode::Sync));
    assert!(a.status().await.pending_changes > 0);
}
#[tokio::test]
async fn invalid_page_preserves_cursor_records_and_outbox() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("first", "fake").await;
    a.sync_ok().await;
    b.sync_ok().await;
    b.rename(id, "local").await;
    a.rename(id, "remote").await;
    a.sync_ok().await;
    let cursor = lock(&b.agent.store).meta_get(meta::CURSOR).unwrap();
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(|mut r| {
        let mut last = r.changes.last().unwrap().clone();
        last.version += 2;
        r.changes.push(last);
        r
    }));
    expect_error(b.sync().await, LocalErrorCode::RollbackDetected);
    assert_eq!(lock(&b.agent.store).meta_get(meta::CURSOR).unwrap(), cursor);
    assert_eq!(b.history_titles(id).await, ["local", "first"]);
    assert_eq!(b.status().await.pending_changes, 1);
}

#[tokio::test]
async fn retry_an_interrupted_attachment_pull() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("file", "fake").await;
    let file = a.dir.path().join("file");
    std::fs::write(&file, b"fake").unwrap();
    assert!(matches!(
        a.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: file.to_string_lossy().into_owned(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    a.sync_ok().await;
    let faults = b.faults.clone();
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(move |r| {
        faults.offline.store(true, Ordering::SeqCst);
        r
    }));
    expect_error(b.sync().await, LocalErrorCode::ServerUnreachable);
    *b.faults.changes_hook.lock().unwrap() = None;
    b.faults.offline.store(false, Ordering::SeqCst);
    b.sync_ok().await;
    assert!(matches!(
        b.call(Request::BackupNow).await,
        Response::BackupDone(_)
    ));
}

#[tokio::test]
async fn concurrent_moves_keep_group_history_and_winning_key() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("original", "fake").await;
    let original = a.default_group().await;
    a.sync_ok().await;
    b.sync_ok().await;
    let mut groups = vec![];
    for (d, name) in [(&a, "a"), (&b, "b")] {
        let Response::GroupSaved(g) = d
            .call(Request::CreateGroup(CreateGroupRequest {
                name: name.into(),
                default_sensitivity: Sensitivity::Normal,
                icon: String::new(),
            }))
            .await
        else {
            panic!()
        };
        groups.push(g.group_id);
        d.advance(CDuration::seconds(if name == "a" { 20 } else { 10 }));
        assert!(matches!(
            d.call(Request::UpdateItem(UpdateItemRequest {
                item_id: id,
                base_version: Some(1),
                move_to_group: Some(g.group_id),
                patch: ItemPatch {
                    title: Some(name.into()),
                    ..Default::default()
                }
            }))
            .await,
            Response::ItemSaved(_)
        ));
    }
    a.sync_ok().await;
    b.sync_ok().await;
    a.sync_ok().await;
    for d in [&a, &b] {
        assert_eq!(d.history_titles(id).await, ["a", "b", "a", "original"]);
        for (v, group) in [
            (1, original),
            (2, groups[0]),
            (3, groups[1]),
            (4, groups[0]),
        ] {
            let Response::Item(it) = d
                .call(Request::GetItem(GetItemRequest {
                    item_id: id,
                    version: Some(v),
                }))
                .await
            else {
                panic!()
            };
            assert_eq!(it.summary.group_id, group);
        }
        let key = lock(&d.agent.store)
            .latest(pw_core::record::key_record_id(id))
            .unwrap()
            .unwrap();
        assert_eq!(key.group_id, groups[0]);
        assert!(matches!(
            d.call(Request::BackupNow).await,
            Response::BackupDone(_)
        ));
    }
}
#[tokio::test]
async fn reject_bad_new_ciphertext_without_losing_pending_version() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("first", "fake").await;
    a.sync_ok().await;
    b.sync_ok().await;
    a.rename(id, "remote").await;
    b.rename(id, "local").await;
    a.sync_ok().await;
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(|mut r| {
        r.changes.last_mut().unwrap().ciphertext = pw_core::encoding::Base64Url::new(vec![1; 50]);
        r
    }));
    assert!(matches!(b.sync().await, Response::Error(_)));
    b.lock().await;
    b.unlock().await;
    assert_eq!(b.history_titles(id).await, ["local", "first"]);
    assert_eq!(b.status().await.pending_changes, 1);
}

#[tokio::test]
async fn connect_uploads_even_a_history_only_attachment() {
    let server = TestServer::start().await;
    let a = Dev::new(111);
    let sk = a.init_local().await;
    let id = a.create_login("history", "fake").await;
    let path = a.dir.path().join("file");
    std::fs::write(&path, b"sample").unwrap();
    assert!(matches!(
        a.call(Request::AddAttachment(AddAttachmentRequest {
            item_id: id,
            path: path.to_string_lossy().into_owned(),
            name: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    let blob = a.item(id).await.attachments[0].blob_id;
    assert!(matches!(
        a.call(Request::UpdateItem(UpdateItemRequest {
            item_id: id,
            base_version: Some(2),
            patch: ItemPatch {
                remove_attachments: vec![blob],
                ..Default::default()
            },
            move_to_group: None
        }))
        .await,
        Response::ItemSaved(_)
    ));
    assert!(matches!(
        a.call(Request::ServerConnect(ServerConnectRequest {
            server_url: server.url.clone(),
            setup_code: server.setup_code().await,
            device_name: None
        }))
        .await,
        Response::Status(_)
    ));
    let b = Dev::new(112);
    join(&b, &a, &server, &sk).await;
    assert!(b.item(id).await.attachments.is_empty());
    assert!(matches!(
        b.call(Request::RestoreItem(RestoreItemRequest {
            item_id: id,
            version: Some(2)
        }))
        .await,
        Response::ItemSaved(_)
    ));
    let out = b.dir.path().join("out");
    b.faults.offline.store(true, Ordering::SeqCst);
    assert_eq!(
        b.call(Request::SaveAttachment(SaveAttachmentRequest {
            item_id: id,
            blob_id: blob,
            path: out.to_string_lossy().into_owned()
        }))
        .await,
        Response::Ok
    );
    assert!(std::fs::read(&out).unwrap() == b"sample");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(out).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

/// 全系统审查：服务端伪造 `purged`。
/// - 删分组或分组钥匙：整页拒绝、报回滚，本机数据不动；
/// - 本机没有的编号：跳过，不算修改（不能借此反复触发自动备份、挤掉旧备份）。
#[tokio::test]
async fn forged_purged_cannot_erase_groups_or_churn_backups() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("组内条目", "fake-pass").await;
    a.sync_ok().await;
    b.sync_ok().await;
    let group = b.default_group().await;
    let cursor: u64 = lock(&b.agent.store)
        .meta_get(meta::CURSOR)
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();

    for target in [group, pw_core::record::key_record_id(group)] {
        *b.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
            r.purged.push(target);
            r.next_seq = r.next_seq.max(cursor + 1);
            r
        }));
        expect_error(b.sync().await, LocalErrorCode::RollbackDetected);
        assert_eq!(
            lock(&b.agent.store).meta_get(meta::CURSOR).unwrap(),
            Some(cursor.to_string()),
            "被拒的页不能推进游标"
        );
        assert!(lock(&b.agent.store).record(target).unwrap().is_some());
        assert_eq!(b.item(id).await.summary.title, "组内条目");
        assert!(b.reveal_all(id).await.iter().any(|(_, v)| v == "fake-pass"));
    }

    // 本机没有的编号：同步成功，但不标记“有修改”
    lock(&b.agent.store).meta_del(meta::CHANGED).unwrap();
    let unknown = Uuid::from_u128(0x1e9_dead_beef);
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
        r.purged.push(unknown);
        r.next_seq = r.next_seq.max(cursor + 1);
        r
    }));
    b.sync_ok().await;
    *b.faults.changes_hook.lock().unwrap() = None;
    assert!(lock(&b.agent.store)
        .meta_get(meta::CHANGED)
        .unwrap()
        .is_none());
    assert_eq!(b.item(id).await.summary.title, "组内条目");
}

// ---------------------------------------------------------------------------
// 墓碑（《加密与数据格式》§6、接口说明第 67 条）
// ---------------------------------------------------------------------------

fn cursor_of(d: &Dev) -> u64 {
    lock(&d.agent.store)
        .meta_get(meta::CURSOR)
        .unwrap()
        .map_or(0, |c| c.parse().unwrap())
}

fn as_change(row: &crate::store::VersionRow, seq: u64, purged: bool) -> pw_proto::api::Change {
    pw_proto::api::Change {
        seq,
        record_id: row.record_id,
        kind: row.kind,
        group_id: row.group_id,
        version: row.version,
        ciphertext: pw_core::encoding::Base64Url::new(row.ciphertext.clone()),
        trashed: row.trashed,
        device_id: row.device_id.unwrap_or_default(),
        created_at: row.created_at,
        blob_ids: if purged { vec![] } else { row.blob_ids.clone() },
        purged,
    }
}

/// 让下一次拉取多出这些变化和 purged 提示（序号接在本机游标之后）。
fn inject(d: &Dev, changes: Vec<pw_proto::api::Change>, purged: Vec<Uuid>) {
    let base = cursor_of(d);
    *d.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
        let mut seq = r.next_seq.max(base);
        for c in &changes {
            seq += 1;
            let mut c = c.clone();
            c.seq = seq;
            r.changes.push(c);
        }
        r.purged.extend(purged.iter().copied());
        r.next_seq = seq.max(base + 1);
        r
    }));
}

fn record_of(d: &Dev, id: Uuid) -> Option<crate::store::RecordRow> {
    lock(&d.agent.store).record(id).unwrap()
}

/// 被拒的页：报回滚、游标不动、本机条目原样可读。
async fn rejected(d: &Dev, id: Uuid, title: &str, why: &str) {
    let before = cursor_of(d);
    let e = expect_error(d.sync().await, LocalErrorCode::RollbackDetected);
    assert!(e.message.contains(why), "{}", e.message);
    *d.faults.changes_hook.lock().unwrap() = None;
    assert_eq!(cursor_of(d), before, "被拒的页不能推进游标");
    assert!(!record_of(d, id).unwrap().purged);
    let kept = lock(&d.agent.store).versions(id).unwrap().len() as u64;
    assert_eq!(kept, record_of(d, id).unwrap().latest, "旧版本都还在");
    assert_eq!(d.item(id).await.summary.title, title);
}

/// 服务端伪造删除：只给 purged 提示、墓碑解不开、拿回收站里不满 30 天的版本当墓碑、
/// 拿旧的回收站版本冒充墓碑、给分组发墓碑，统统拒绝，本机数据不动。
#[tokio::test]
async fn forged_deletions_without_valid_tombstone_are_rejected() {
    let (_srv, a, b) = pair().await;
    let id = a.create_login("要保住的", "fake-pass").await;
    a.sync_ok().await;
    b.sync_ok().await;
    let latest = || lock(&b.agent.store).latest(id).unwrap().unwrap();

    // 1. 只有 purged 提示，没有墓碑
    inject(&b, vec![], vec![id]);
    rejected(&b, id, "要保住的", "没有给出可验证的墓碑").await;

    // 2. 墓碑是乱码（服务端没有条目钥匙，造不出能解开的墓碑）
    let mut forged = latest();
    forged.version += 1;
    forged.trashed = true;
    forged.ciphertext = vec![0x5a; forged.ciphertext.len()];
    inject(&b, vec![as_change(&forged, 0, true)], vec![id]);
    rejected(&b, id, "要保住的", "解不开").await;

    // 3. 刚放进回收站的那一版当墓碑：解得开，但不满 30 天
    a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
        .await;
    a.sync_ok().await;
    b.sync_ok().await;
    let trashed = latest();
    assert!(trashed.trashed);
    b.advance(CDuration::days(29));
    inject(&b, vec![as_change(&trashed, 0, true)], vec![id]);
    rejected(&b, id, "要保住的", "满 30 天").await;

    // 4. 恢复之后，拿旧的回收站版本冒充墓碑（时间早已满 30 天）也不行
    a.call(Request::RestoreItem(RestoreItemRequest {
        item_id: id,
        version: None,
    }))
    .await;
    a.sync_ok().await;
    b.sync_ok().await;
    b.advance(CDuration::days(5));
    assert!(!latest().trashed);
    inject(&b, vec![as_change(&trashed, 0, true)], vec![id]);
    rejected(&b, id, "要保住的", "比本机见过的版本旧").await;

    // 5. 换掉版本号重新套用回收站版本的密文：AAD 绑定版本号，解不开
    let mut replay = trashed.clone();
    replay.version = latest().version + 1;
    inject(&b, vec![as_change(&replay, 0, true)], vec![id]);
    rejected(&b, id, "要保住的", "解不开").await;

    // 6. 分组墓碑
    let group = b.default_group().await;
    let mut g = lock(&b.agent.store).latest(group).unwrap().unwrap();
    g.version += 1;
    inject(&b, vec![as_change(&g, 0, true)], vec![group]);
    rejected(&b, id, "要保住的", "分组不会被彻底删除").await;
    assert!(!record_of(&b, group).unwrap().purged);

    // 正常同步不受影响
    b.sync_ok().await;
    assert!(b.reveal_all(id).await.iter().any(|(_, v)| v == "fake-pass"));
}

/// 合法删除：立即清空和服务端满 30 天清理，都能同步到另一台设备；之后加入的设备也只拿到墓碑。
#[tokio::test]
async fn valid_tombstones_reach_other_devices() {
    let (srv, a, b, sk) = pair_with_key().await;
    let now_id = a.create_login("立即清空", "fake-1").await;
    let file = a.dir.path().join("附件.txt");
    std::fs::write(&file, b"fake attachment").unwrap();
    a.call(Request::AddAttachment(AddAttachmentRequest {
        item_id: now_id,
        path: file.to_string_lossy().into_owned(),
        name: None,
    }))
    .await;
    let old_id = a.create_login("满 30 天", "fake-2").await;
    let keep = a.create_login("留着", "fake-3").await;
    a.sync_ok().await;
    b.sync_ok().await;
    let blob = b.item(now_id).await.attachments[0].blob_id;
    assert!(lock(&b.agent.store).has_blob(blob).unwrap());

    // 立即清空：A 写墓碑推上去，B 验证后删
    a.call(Request::TrashItem(ItemIdRequest { item_id: now_id }))
        .await;
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: now_id }))
            .await,
        Response::Ok
    );
    lock(&b.agent.store).meta_del(meta::CHANGED).unwrap();
    b.sync_ok().await;
    for d in [&a, &b] {
        expect_error(
            d.call(Request::History(ItemIdRequest { item_id: now_id }))
                .await,
            LocalErrorCode::NotFound,
        );
        let r = record_of(d, now_id).unwrap();
        assert!(r.purged);
        assert_eq!(lock(&d.agent.store).versions(now_id).unwrap().len(), 1);
        assert!(
            record_of(d, pw_core::record::key_record_id(now_id))
                .unwrap()
                .purged
        );
        assert!(!lock(&d.agent.store).has_blob(blob).unwrap());
    }
    assert!(lock(&b.agent.store)
        .meta_get(meta::CHANGED)
        .unwrap()
        .is_some());

    // 满 30 天：服务端把回收站里的最后一版留作墓碑，B 用加密的 updated_at 核对
    a.call(Request::TrashItem(ItemIdRequest { item_id: old_id }))
        .await;
    a.sync_ok().await;
    b.sync_ok().await;
    for clock in [&srv.clock, &a.clock, &b.clock] {
        clock.advance(CDuration::days(31));
    }
    srv.server.cleanup().await.unwrap();
    a.sync_ok().await;
    b.sync_ok().await;
    for d in [&a, &b] {
        assert!(record_of(d, old_id).unwrap().purged);
        assert_eq!(d.titles().await, vec!["留着".to_string()]);
    }
    // 已删的记录不再接受新版本：服务端再塞同一墓碑没事，塞别的版本报回滚
    b.sync_ok().await;

    // 后加入的设备：只拿到墓碑（版本号从中间开始），照样验证通过
    let c = Dev::new(22);
    c.advance(CDuration::days(31));
    join(&c, &a, &srv, &sk).await;
    c.sync_ok().await;
    assert_eq!(c.titles().await, vec!["留着".to_string()]);
    for id in [now_id, old_id] {
        assert!(record_of(&c, id).unwrap().purged);
    }
    assert_eq!(c.item(keep).await.summary.title, "留着");

    // 备份里带着墓碑，MAC 和结构检查都过
    let path = match b.call(Request::BackupNow).await {
        Response::BackupDone(d) => d.path,
        other => panic!("{other:?}"),
    };
    let file = pw_core::export::ExportFile::from_json(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(file.records.iter().filter(|r| r.purged).count(), 4);
}

/// 离线 30 天以上的设备回来后，按墓碑删掉已清空和已过期的条目；它离线时对这些条目的修改随之丢弃。
#[tokio::test]
async fn device_offline_for_weeks_applies_tombstones() {
    let (srv, a, b) = pair().await;
    let purged = a.create_login("A 清空的", "fake-1").await;
    let expired = a.create_login("回收站过期的", "fake-2").await;
    let keep = a.create_login("留着", "fake-3").await;
    a.sync_ok().await;
    b.sync_ok().await;

    b.faults.offline.store(true, Ordering::SeqCst);
    b.rename(purged, "B 离线时改的").await;
    for id in [purged, expired] {
        a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await;
    }
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: purged }))
            .await,
        Response::Ok
    );
    a.sync_ok().await;
    for clock in [&srv.clock, &a.clock, &b.clock] {
        clock.advance(CDuration::days(40));
    }
    srv.server.cleanup().await.unwrap();

    b.faults.offline.store(false, Ordering::SeqCst);
    b.sync_ok().await;
    assert_eq!(b.titles().await, vec!["留着".to_string()]);
    for id in [purged, expired] {
        assert!(record_of(&b, id).unwrap().purged);
        expect_error(
            b.call(Request::History(ItemIdRequest { item_id: id }))
                .await,
            LocalErrorCode::NotFound,
        );
    }
    assert_eq!(b.status().await.pending_changes, 0);
    assert_eq!(b.item(keep).await.summary.title, "留着");
    a.sync_ok().await;
    assert_eq!(a.titles().await, vec!["留着".to_string()]);
}

/// 评审补充：跨条目调包墓碑、非回收站版本冒充墓碑、缺失或损坏分组/条目钥匙、
/// 单独下发条目钥匙墓碑（含已删条目钥匙被篡改）、彻底删除 409 版本倒退，全部报回滚并保留数据。
#[tokio::test]
async fn forged_keys_swapped_tombstones_and_lone_key_tombstones_are_rejected() {
    let (_srv, a, b) = pair().await;
    let keep = a.create_login("要保住的", "fake-keep").await;
    let other = a.create_login("别的条目", "fake-other").await;
    a.sync_ok().await;
    b.sync_ok().await;

    // 让 `other` 合法彻底删除，拿到一份真实的条目墓碑和条目钥匙墓碑密文
    a.call(Request::TrashItem(ItemIdRequest { item_id: other }))
        .await;
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: other }))
            .await,
        Response::Ok
    );
    b.sync_ok().await;
    let other_tomb = lock(&b.agent.store).latest(other).unwrap().unwrap();
    let other_key_tomb = lock(&b.agent.store)
        .latest(pw_core::record::key_record_id(other))
        .unwrap()
        .unwrap();
    let keep_latest = || lock(&b.agent.store).latest(keep).unwrap().unwrap();
    let keep_key_id = pw_core::record::key_record_id(keep);

    // 1. 墓碑属于别的条目（只换条目墓碑密文，以及连同条目钥匙墓碑一起换）
    let mut swapped = keep_latest();
    swapped.version += 1;
    swapped.trashed = true;
    swapped.ciphertext = other_tomb.ciphertext.clone();
    inject(&b, vec![as_change(&swapped, 0, true)], vec![keep]);
    rejected(&b, keep, "要保住的", "解不开").await;

    let mut swapped_key = lock(&b.agent.store).latest(keep_key_id).unwrap().unwrap();
    swapped_key.version += 1;
    swapped_key.trashed = true;
    swapped_key.ciphertext = other_key_tomb.ciphertext.clone();
    inject(
        &b,
        vec![
            as_change(&swapped, 0, true),
            as_change(&swapped_key, 0, true),
        ],
        vec![keep, keep_key_id],
    );
    rejected(&b, keep, "要保住的", "解不开").await;

    // 2. 拿未进回收站的真实版本冒充墓碑（密文能解开，但明文 trashed=false；或外层 trashed=false）
    let active = keep_latest();
    let mut active_as_tomb = as_change(&active, 0, true);
    active_as_tomb.trashed = true;
    inject(&b, vec![active_as_tomb], vec![keep]);
    rejected(&b, keep, "要保住的", "不同").await;

    let mut untrashed_meta = as_change(&swapped, 0, true);
    untrashed_meta.trashed = false;
    inject(&b, vec![untrashed_meta], vec![keep]);
    rejected(&b, keep, "要保住的", "墓碑").await;

    // 3. 单独下发活跃条目的条目钥匙墓碑（没有条目墓碑）
    let mut lone_active_key = lock(&b.agent.store).latest(keep_key_id).unwrap().unwrap();
    lone_active_key.version += 1;
    lone_active_key.trashed = true;
    inject(
        &b,
        vec![as_change(&lone_active_key, 0, true)],
        vec![keep_key_id],
    );
    rejected(&b, keep, "要保住的", "墓碑").await;

    // 4. 对已彻底删除的 `other` 单独下发更高版本的伪造条目钥匙墓碑：必须拒绝，不能破坏备份恢复
    let other_key_id = pw_core::record::key_record_id(other);
    let mut forged_purged_key = other_key_tomb.clone();
    forged_purged_key.version += 1;
    forged_purged_key.ciphertext = vec![0x99; forged_purged_key.ciphertext.len()];
    lock(&b.agent.store).meta_del(meta::CHANGED).unwrap();
    inject(
        &b,
        vec![as_change(&forged_purged_key, 0, true)],
        vec![other_key_id],
    );
    rejected(&b, keep, "要保住的", "墓碑").await;
    assert!(lock(&b.agent.store)
        .meta_get(meta::CHANGED)
        .unwrap()
        .is_none());

    // 5. 单独伪造新版本 GroupKey 或 ItemKey（无对应 Group/Item 更新）：必须报回滚，不能抹掉本机条目
    let group = b.default_group().await;
    let group_key_id = pw_core::record::key_record_id(group);
    let mut bad_gk = lock(&b.agent.store).latest(group_key_id).unwrap().unwrap();
    bad_gk.version += 1;
    bad_gk.ciphertext = vec![0x42; bad_gk.ciphertext.len()];
    inject(&b, vec![as_change(&bad_gk, 0, false)], vec![]);
    rejected(&b, keep, "要保住的", "").await;

    let mut bad_ik = lock(&b.agent.store).latest(keep_key_id).unwrap().unwrap();
    bad_ik.version += 1;
    bad_ik.ciphertext = vec![0x42; bad_ik.ciphertext.len()];
    inject(&b, vec![as_change(&bad_ik, 0, false)], vec![]);
    rejected(&b, keep, "要保住的", "").await;

    // 6. 新分组缺少 GroupKey、新条目缺少 ItemKey：报 rollback_detected（而不是 not_found）
    let Response::GroupSaved(g2) = a
        .call(Request::CreateGroup(CreateGroupRequest {
            name: "新组".into(),
            icon: String::new(),
            default_sensitivity: Sensitivity::Normal,
        }))
        .await
    else {
        panic!()
    };
    let Response::ItemSaved(in_g2) = a
        .call(Request::CreateItem(CreateItemRequest {
            group_id: g2.group_id,
            item: draft("新组条目", "fake-g2", None, false),
        }))
        .await
    else {
        panic!()
    };
    a.sync_ok().await;

    let g2_key_id = pw_core::record::key_record_id(g2.group_id);
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
        r.changes.retain(|c| c.record_id != g2_key_id);
        r
    }));
    rejected(&b, keep, "要保住的", "").await;

    let in_g2_key_id = pw_core::record::key_record_id(in_g2.item_id);
    *b.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
        r.changes.retain(|c| c.record_id != in_g2_key_id);
        r
    }));
    rejected(&b, keep, "要保住的", "").await;

    b.sync_ok().await;
    assert_eq!(b.item(in_g2.item_id).await.summary.title, "新组条目");

    // 7. 手动彻底删除时服务端 409 返回的 current_version 比本机见过的小 → 报回滚
    a.rename(in_g2.item_id, "新组条目v2").await;
    a.call(Request::TrashItem(ItemIdRequest {
        item_id: in_g2.item_id,
    }))
    .await;
    a.sync_ok().await;
    *a.faults.put_conflict.lock().unwrap() = Some(1);
    expect_error(
        a.call(Request::PurgeItem(ItemIdRequest {
            item_id: in_g2.item_id,
        }))
        .await,
        LocalErrorCode::RollbackDetected,
    );
    *a.faults.put_conflict.lock().unwrap() = None;

    // 8. 同页连带真条目墓碑和同把 IK 包装的新版条目钥匙墓碑（并发竞态下的合法更新）仍能通过且备份可恢复
    let mut valid_rewrapped_key = other_key_tomb.clone();
    valid_rewrapped_key.version += 1;
    inject(
        &b,
        vec![
            as_change(&other_tomb, 0, true),
            as_change(&valid_rewrapped_key, 0, true),
        ],
        vec![other, other_key_id],
    );
    b.sync_ok().await;
    *b.faults.changes_hook.lock().unwrap() = None;
    let Response::BackupDone(bkp) = b.call(Request::BackupNow).await else {
        panic!()
    };
    let restorer = Dev::new(229);
    let Response::EmergencyKit(kit) = b.call(Request::EmergencyKit).await else {
        panic!()
    };
    assert!(matches!(
        restorer
            .call(Request::BackupRestore(BackupRestoreRequest {
                path: bkp.path,
                password: Some(PASSWORD.into()),
                secret_key: Some(kit.secret_key),
            }))
            .await,
        Response::Restored(_)
    ));
}

/// 评审补充：新设备首次全量同步（`since = 0`）时收到各类异常服务端响应，一律报 `rollback_detected`，
/// 游标保持 0，修复响应后可正常完成同步。
#[tokio::test]
async fn new_device_initial_sync_rejects_anomalous_responses() {
    let (srv, a, _b, sk) = pair_with_key().await;
    let keep = a.create_login("保留条目", "fake-keep").await;
    a.rename(keep, "保留条目v2").await;
    let trashed_fresh = a.create_login("刚进回收站", "fake-fresh").await;
    a.call(Request::TrashItem(ItemIdRequest {
        item_id: trashed_fresh,
    }))
    .await;
    let purged_other = a.create_login("已彻底删除", "fake-purged").await;
    a.call(Request::TrashItem(ItemIdRequest {
        item_id: purged_other,
    }))
    .await;
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest {
            item_id: purged_other,
        }))
        .await,
        Response::Ok
    );
    a.sync_ok().await;

    let group = a.default_group().await;
    let group_key = pw_core::record::key_record_id(group);
    let keep_key = pw_core::record::key_record_id(keep);

    // 准备一台新设备发起加入并由 A 批准；首次 JoinStatus 拉取全量数据时注入异常响应
    let c = Dev::new(230);
    let Response::JoinState(st) = c
        .call(Request::Join(JoinRequest {
            server_url: srv.url.clone(),
            secret_key: sk.as_str().into(),
            password: PASSWORD.into(),
            device_name: None,
        }))
        .await
    else {
        panic!()
    };
    assert_eq!(
        a.call(Request::ApproveDevice(ApproveDeviceRequest {
            pairing_code: st.pairing_code.unwrap(),
            enrollment_id: None,
        }))
        .await,
        Response::Ok
    );

    // 第 1 次（JoinStatus 触发首次全量拉取）：缺少墓碑（本页有 keep，purged 列表却声称 keep 已删）
    *c.faults.changes_hook.lock().unwrap() = Some(Box::new(move |mut r| {
        r.purged.push(keep);
        r
    }));
    expect_error(
        c.call(Request::JoinStatus).await,
        LocalErrorCode::RollbackDetected,
    );
    assert_eq!(cursor_of(&c), 0);

    // 后续仍在 since = 0 上逐类验证首次全量同步的所有异常情形
    type Mutator =
        Box<dyn Fn(pw_proto::api::ChangesResponse) -> pw_proto::api::ChangesResponse + Send + Sync>;
    let cases: Vec<(&str, Mutator)> = vec![
        // 2. 墓碑解不开
        (
            "墓碑解不开",
            Box::new(move |mut r| {
                let t = r
                    .changes
                    .iter_mut()
                    .find(|x| x.record_id == purged_other)
                    .unwrap();
                t.ciphertext = pw_core::encoding::Base64Url::new(vec![0x33; 60]);
                r
            }),
        ),
        // 3. 墓碑属于别的条目（把 purged_other 的墓碑套到 trashed_fresh 上）
        (
            "墓碑属于别的条目",
            Box::new(move |mut r| {
                let tomb_ct = r
                    .changes
                    .iter()
                    .find(|x| x.record_id == purged_other)
                    .unwrap()
                    .ciphertext
                    .clone();
                let target = r
                    .changes
                    .iter_mut()
                    .rfind(|x| x.record_id == trashed_fresh)
                    .unwrap();
                target.ciphertext = tomb_ct;
                target.purged = true;
                target.blob_ids.clear();
                r
            }),
        ),
        // 4. updated_at 未满 30 天的回收站版本被标成墓碑
        (
            "未满 30 天",
            Box::new(move |mut r| {
                r.changes
                    .retain(|x| !(x.record_id == trashed_fresh && x.version == 1));
                let target = r
                    .changes
                    .iter_mut()
                    .find(|x| x.record_id == trashed_fresh)
                    .unwrap();
                target.purged = true;
                r
            }),
        ),
        // 5. 版本号倒退 / 为 0
        (
            "版本号为 0",
            Box::new(move |mut r| {
                r.changes[0].version = 0;
                r
            }),
        ),
        (
            "同页版本号倒退",
            Box::new(move |mut r| {
                let mut pair: Vec<usize> = r
                    .changes
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| x.record_id == keep)
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(pair.len(), 2);
                r.changes.swap(pair.remove(0), pair.remove(0));
                r
            }),
        ),
        // 6. 单独缺失分组钥匙或条目钥匙记录
        (
            "缺失分组钥匙",
            Box::new(move |mut r| {
                r.changes.retain(|x| x.record_id != group_key);
                r
            }),
        ),
        (
            "缺失条目钥匙",
            Box::new(move |mut r| {
                r.changes.retain(|x| x.record_id != keep_key);
                r
            }),
        ),
        // 7. 版本号不连续（非墓碑缺第 1 版，或墓碑后又跟新版本）
        (
            "非墓碑缺首版",
            Box::new(move |mut r| {
                r.changes
                    .retain(|x| !(x.record_id == keep && x.version == 1));
                r
            }),
        ),
        (
            "墓碑后又出现新版本",
            Box::new(move |mut r| {
                let mut after = r
                    .changes
                    .iter()
                    .find(|x| x.record_id == purged_other)
                    .unwrap()
                    .clone();
                after.seq = r.next_seq + 1;
                after.version += 1;
                after.purged = false;
                r.next_seq = after.seq;
                r.changes.push(after);
                r
            }),
        ),
        // 8. 单独的条目钥匙墓碑
        (
            "单独条目钥匙墓碑",
            Box::new(move |mut r| {
                r.changes.retain(|x| x.record_id != purged_other);
                r
            }),
        ),
    ];

    for (label, hook) in cases {
        *c.faults.changes_hook.lock().unwrap() = Some(hook);
        let res = c.sync().await;
        match res {
            Response::Error(e) if e.code == LocalErrorCode::RollbackDetected => {}
            other => panic!("首次全量同步场景 [{label}] 应报 rollback_detected，实际：{other:?}"),
        }
        assert_eq!(cursor_of(&c), 0, "场景 [{label}] 不能推进游标");
        assert!(
            c.titles().await.is_empty(),
            "场景 [{label}] 不能写入半页数据"
        );
    }

    // 去掉故障后首次全量同步正常完成
    *c.faults.changes_hook.lock().unwrap() = None;
    c.sync_ok().await;
    assert_eq!(c.titles().await, vec!["保留条目v2".to_string()]);
    assert!(record_of(&c, purged_other).unwrap().purged);
}

/// 评审补充（检查项 4）：放入回收站那台设备时钟偏快超过 1 天（或接收设备时钟偏慢）时，
/// 服务端满 31 天清理后，客户端按加密的 `updated_at` 判定未满 30 天而安全拒删（报回滚并保留数据），
/// 待本机时间满 30 天后自动恢复同步；手动清空墓碑不受时钟偏慢影响。
#[tokio::test]
async fn clock_skew_fails_safe_and_recovers_after_30_days() {
    let (srv, a, b) = pair().await;
    let auto_id = a.create_login("时钟偏快自动清理", "fake-auto").await;
    let manual_id = a.create_login("时钟偏慢手动清空", "fake-manual").await;
    a.sync_ok().await;
    b.sync_ok().await;

    // 接收设备 B 比写入设备和服务端慢两天，避免触发 share-v1 的未来写入限制。
    a.advance(CDuration::days(2));
    srv.clock.advance(CDuration::days(2));
    a.call(Request::TrashItem(ItemIdRequest { item_id: auto_id }))
        .await;
    a.sync_ok().await;
    b.sync_ok().await;

    // 服务端和 B 走过 31 天：服务端按入库时间满 31 天生成墓碑，但 B 距加密 updated_at 只有 29 天
    srv.clock.advance(CDuration::days(31));
    b.advance(CDuration::days(31));
    srv.server.cleanup().await.unwrap();
    expect_error(b.sync().await, LocalErrorCode::RollbackDetected);
    assert!(
        !record_of(&b, auto_id).unwrap().purged,
        "未满 30 天必须保留本机数据"
    );

    // B 的时钟再过 1 天（距加密 updated_at 满 30 天），同步恢复正常并完成清理
    b.advance(CDuration::days(1));
    b.sync_ok().await;
    assert!(record_of(&b, auto_id).unwrap().purged);

    // 手动清空写的墓碑（purged=true + purged_at）：即使 B 的时钟比 A 慢 10 天也照常验证通过
    a.advance(CDuration::days(40));
    srv.clock.advance(CDuration::days(9));
    a.call(Request::TrashItem(ItemIdRequest { item_id: manual_id }))
        .await;
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: manual_id }))
            .await,
        Response::Ok
    );
    b.sync_ok().await;
    assert!(record_of(&b, manual_id).unwrap().purged);
}
