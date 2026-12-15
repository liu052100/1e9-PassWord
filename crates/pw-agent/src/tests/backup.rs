//! 自动备份：时机（解锁时距上次 ≥ 24 小时；有修改时最多每小时一次）、保留份数、恢复后数据一致。

use super::*;
use pw_core::chrono::Duration as CDuration;

async fn backups(d: &Dev) -> Vec<BackupInfo> {
    match d.call(Request::BackupList).await {
        Response::Backups(l) => l.backups,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn automatic_backup_timing() {
    let d = Dev::new(40);
    d.init_local().await;
    // 从没备份过：第一次例行检查就备份
    d.agent.tick().await;
    assert_eq!(backups(&d).await.len(), 1);
    // 没有修改：再怎么检查都不备份
    d.advance(CDuration::hours(5));
    d.agent.tick().await;
    assert_eq!(backups(&d).await.len(), 1);

    // 有修改：距上次不到 1 小时不备份，满 1 小时备份
    d.create_login("改动", "x").await;
    d.advance(CDuration::minutes(1));
    d.agent.tick().await;
    assert_eq!(
        backups(&d).await.len(),
        2,
        "距上次已超过 1 小时，有修改就备份"
    );
    d.rename(d.create_login("再改", "y").await, "再改2").await;
    d.advance(CDuration::minutes(30));
    d.agent.tick().await;
    assert_eq!(backups(&d).await.len(), 2, "不到 1 小时不备份");
    d.advance(CDuration::minutes(31));
    d.agent.tick().await;
    assert_eq!(backups(&d).await.len(), 3);

    // 解锁：距上次不到 24 小时不备份；满 24 小时备份（即使没修改）
    d.lock().await;
    d.advance(CDuration::hours(23));
    d.unlock().await;
    assert_eq!(backups(&d).await.len(), 3);
    d.lock().await;
    d.advance(CDuration::hours(2));
    d.unlock().await;
    assert_eq!(backups(&d).await.len(), 4);
    let s = d.status().await;
    assert_eq!(
        s.last_backup_at,
        Some(pw_core::clock::Clock::now(&*d.clock))
    );
    assert!(s.backup_error.is_none());

    // 锁定时不备份（没有钥匙）
    d.create_login("锁前改", "z").await;
    d.lock().await;
    d.advance(CDuration::hours(30));
    d.agent.tick().await;
    d.unlock().await; // 解锁时补上
    assert_eq!(backups(&d).await.len(), 5);

    // 关掉自动备份
    match d
        .call(Request::BackupConfig(BackupConfigRequest {
            enabled: Some(false),
            ..Default::default()
        }))
        .await
    {
        Response::BackupSettings(s) => assert!(!s.enabled),
        other => panic!("{other:?}"),
    }
    d.create_login("关掉后", "w").await;
    d.advance(CDuration::hours(48));
    d.agent.tick().await;
    assert_eq!(backups(&d).await.len(), 5);
}

#[tokio::test]
async fn keep_count_is_enforced() {
    let d = Dev::new(41);
    d.init_local().await;
    let dir = d.dir.path().join("自选备份目录");
    match d
        .call(Request::BackupConfig(BackupConfigRequest {
            enabled: None,
            dir: Some(dir.to_string_lossy().into_owned()),
            keep: Some(3),
        }))
        .await
    {
        Response::BackupSettings(s) => assert_eq!(s.keep, 3),
        other => panic!("{other:?}"),
    }
    expect_error(
        d.call(Request::BackupConfig(BackupConfigRequest {
            keep: Some(0),
            ..Default::default()
        }))
        .await,
        LocalErrorCode::InvalidRequest,
    );
    let mut made = Vec::new();
    for _ in 0..5 {
        d.advance(CDuration::seconds(1));
        match d.call(Request::BackupNow).await {
            Response::BackupDone(b) => made.push(b.path),
            other => panic!("{other:?}"),
        }
    }
    let list = backups(&d).await;
    assert_eq!(list.len(), 3);
    // 留下最新的 3 份，新的在前
    let kept: Vec<String> = list.iter().map(|b| b.path.clone()).collect();
    let mut expect: Vec<String> = made[2..].to_vec();
    expect.reverse();
    assert_eq!(kept, expect);
    // 目录里只有这 3 个备份文件（不碰别的文件）
    std::fs::write(dir.join("别人的文件.txt"), b"x").unwrap();
    match d
        .call(Request::BackupConfig(BackupConfigRequest {
            keep: Some(1),
            ..Default::default()
        }))
        .await
    {
        Response::BackupSettings(_) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(backups(&d).await.len(), 1);
    assert!(dir.join("别人的文件.txt").exists());
    // 同一秒内备份两次不会覆盖
    d.call(Request::BackupConfig(BackupConfigRequest {
        keep: Some(10),
        ..Default::default()
    }))
    .await;
    d.call(Request::BackupNow).await;
    d.call(Request::BackupNow).await;
    assert_eq!(backups(&d).await.len(), 3);
}

#[tokio::test]
async fn restore_gives_identical_data() {
    let a = Dev::new(42);
    let sk = a.init_local().await;
    let x = a.create_login("邮箱", "p1").await;
    a.rename(x, "邮箱（改）").await;
    let y = a
        .create("高敏感", "p2", Some(Sensitivity::High), false)
        .await;
    let z = a.create_login("回收站里的", "p3").await;
    a.call(Request::TrashItem(ItemIdRequest { item_id: z }))
        .await;
    let file = a.dir.path().join("附件.bin");
    std::fs::write(&file, [7u8; 300]).unwrap();
    a.call(Request::AddAttachment(AddAttachmentRequest {
        item_id: x,
        path: file.to_string_lossy().into_owned(),
        name: Some("附件.bin".into()),
    }))
    .await;
    let path = match a.call(Request::BackupNow).await {
        Response::BackupDone(b) => b.path,
        other => panic!("{other:?}"),
    };

    // 新机器（空库）恢复
    let b = Dev::new(43);
    // 错的主密码：不写库
    expect_error(
        b.call(Request::BackupRestore(BackupRestoreRequest {
            path: path.clone(),
            password: Some("wrong".into()),
            secret_key: Some(sk.as_str().into()),
        }))
        .await,
        LocalErrorCode::UnlockFailed,
    );
    assert!(!b.status().await.initialized);
    match b
        .call(Request::BackupRestore(BackupRestoreRequest {
            path: path.clone(),
            password: Some(PASSWORD.into()),
            secret_key: Some(sk.as_str().into()),
        }))
        .await
    {
        Response::Restored(r) => {
            assert_eq!(r.blobs, 1);
        }
        other => panic!("恢复失败：{other:?}"),
    }
    assert_eq!(b.status().await.mode, Some(Mode::Local));
    assert_eq!(a.titles().await, b.titles().await);
    for id in [x, y] {
        assert_eq!(a.history_titles(id).await, b.history_titles(id).await);
        assert_eq!(a.reveal_all(id).await, b.reveal_all(id).await);
        let (ia, ib) = (a.item(id).await, b.item(id).await);
        assert_eq!(ia.summary, ib.summary);
        assert_eq!(ia.attachments, ib.attachments);
    }
    assert_eq!(a.history_titles(z).await, b.history_titles(z).await);
    // 附件内容一致
    let blob = b.item(x).await.attachments[0].blob_id;
    let out = b.dir.path().join("取回.bin");
    assert_eq!(
        b.call(Request::SaveAttachment(SaveAttachmentRequest {
            item_id: x,
            blob_id: blob,
            path: out.to_string_lossy().into_owned(),
        }))
        .await,
        Response::Ok
    );
    assert_eq!(std::fs::read(&out).unwrap(), vec![7u8; 300]);
    // 恢复后锁定再用同一主密码解锁
    b.lock().await;
    b.unlock().await;
    assert_eq!(a.titles().await, b.titles().await);

    // 已有条目的库不能恢复
    expect_error(
        a.call(Request::BackupRestore(BackupRestoreRequest {
            path: path.clone(),
            password: Some(PASSWORD.into()),
            secret_key: None,
        }))
        .await,
        LocalErrorCode::InvalidRequest,
    );

    // 被改过的备份文件：MAC 不对，拒绝
    let mut bytes = std::fs::read(&path).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    let pos = text.find("\"ciphertext\":\"").unwrap() + 20;
    bytes[pos] = if bytes[pos] == b'A' { b'B' } else { b'A' };
    let bad = a.dir.path().join("bad.1e9pw");
    std::fs::write(&bad, &bytes).unwrap();
    let c = Dev::new(44);
    let r = c
        .call(Request::BackupRestore(BackupRestoreRequest {
            path: bad.to_string_lossy().into_owned(),
            password: Some(PASSWORD.into()),
            secret_key: Some(sk.as_str().into()),
        }))
        .await;
    assert!(matches!(r, Response::Error(_)), "{r:?}");
    assert!(!c.status().await.initialized);
}

#[tokio::test]
async fn retention_ignores_unrelated_suffixes_and_mac_failure_keeps_empty_vault() {
    let a = Dev::new(84);
    let sk = a.init_local().await;
    a.create_login("first", "fake").await;
    let Response::BackupDone(info) = a.call(Request::BackupNow).await else {
        panic!()
    };
    let p = std::path::Path::new(&info.path);
    let other = p
        .parent()
        .unwrap()
        .join("1e9pw-backup-20261214T080000Z-manual.1e9pw");
    std::fs::write(&other, b"keep").unwrap();
    assert_eq!(backups(&a).await.len(), 1);
    assert!(other.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in [(p, 0o600), (p.parent().unwrap(), 0o700)] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
    }
    let mut file = pw_core::export::ExportFile::from_json(&std::fs::read(p).unwrap()).unwrap();
    file.records.pop();
    file.validate().unwrap();
    let bad = a.dir.path().join("bad");
    std::fs::write(&bad, file.to_json().unwrap()).unwrap();
    let b = Dev::new(85);
    let old = b.init_local().await;
    let group = b.default_group().await;
    let r = b
        .call(Request::BackupRestore(BackupRestoreRequest {
            path: bad.to_string_lossy().into_owned(),
            password: Some(PASSWORD.into()),
            secret_key: Some(sk.into()),
        }))
        .await;
    assert!(expect_error(r, LocalErrorCode::InvalidRequest)
        .message
        .contains("完整性校验失败"));
    b.lock().await;
    b.unlock().await;
    assert_eq!(b.default_group().await, group);
    let Response::EmergencyKit(kit) = b.call(Request::EmergencyKit).await else {
        panic!()
    };
    assert!(kit.secret_key.expose() == old);
}

#[tokio::test]
async fn failed_secret_install_does_not_replace_database() {
    let a = Dev::new(100);
    let sk = a.init_local().await;
    a.create_login("new", "fake").await;
    let Response::BackupDone(info) = a.call(Request::BackupNow).await else {
        panic!()
    };
    let b = Dev::new(101);
    b.init_local().await;
    let original = b.status().await.account_id;
    let group = b.default_group().await;
    let collision = b
        .agent
        .config()
        .paths
        .secret_key_file()
        .with_extension("pending");
    std::fs::create_dir(&collision).unwrap();
    let result = b
        .call(Request::BackupRestore(BackupRestoreRequest {
            path: info.path,
            password: Some(PASSWORD.into()),
            secret_key: Some(sk.into()),
        }))
        .await;
    assert!(matches!(result, Response::Error(_)));
    assert_eq!(original, b.status().await.account_id);
    b.lock().await;
    b.unlock().await;
    assert_eq!(group, b.default_group().await);
    assert!(b.titles().await.is_empty());
}

#[tokio::test]
async fn pending_key_is_installed_on_restart_after_commit() {
    let d = Dev::new(120);
    d.init_local().await;
    let path = d.agent.config().paths.secret_key_file();
    let pending = path.with_extension("pending");
    std::fs::rename(&path, &pending).unwrap();
    crate::agent::lock(&d.agent.store)
        .meta_set("restore_pending", "1")
        .unwrap();
    let Dev { dir, agent, .. } = d;
    drop(agent);
    let d = Dev::in_dir(121, dir);
    assert!(path.exists() && !pending.exists());
    d.unlock().await;
}

#[tokio::test]
async fn rejected_backup_config_preserves_enabled_setting() {
    let d = Dev::new(127);
    d.init_local().await;
    expect_error(
        d.call(Request::BackupConfig(BackupConfigRequest {
            dir: Some(" ".into()),
            enabled: Some(false),
            keep: None,
        }))
        .await,
        LocalErrorCode::InvalidRequest,
    );
    assert!(d.agent.backup_settings().unwrap().enabled);
}

/// 本地模式也用墓碑：立即清空写墓碑、满 30 天清理留最后一版；备份带上墓碑，恢复后墓碑仍在、条目不复活。
#[tokio::test]
async fn local_tombstones_survive_backup_and_restore() {
    use crate::agent::lock;
    let a = Dev::new(44);
    let sk = a.init_local().await;
    let now_id = a.create_login("立即清空", "fake-1").await;
    let old_id = a.create_login("满 30 天", "fake-2").await;
    a.create_login("留着", "fake-3").await;
    for id in [now_id, old_id] {
        a.call(Request::TrashItem(ItemIdRequest { item_id: id }))
            .await;
    }
    assert_eq!(
        a.call(Request::PurgeItem(ItemIdRequest { item_id: now_id }))
            .await,
        Response::Ok
    );
    a.advance(pw_core::chrono::Duration::days(31));
    assert_eq!(a.agent.sweep_trash().unwrap(), 1);
    for (id, versions) in [(now_id, 3), (old_id, 2)] {
        let store = lock(&a.agent.store);
        let r = store.record(id).unwrap().unwrap();
        assert!(r.purged);
        assert_eq!(r.latest, versions);
        assert_eq!(store.versions(id).unwrap().len(), 1, "只留墓碑");
        let key = store
            .record(pw_core::record::key_record_id(id))
            .unwrap()
            .unwrap();
        assert!(key.purged);
    }
    // 立即清空写的墓碑不含原来的内容
    let tomb = lock(&a.agent.store).latest(now_id).unwrap().unwrap();
    let opened = {
        let st = lock(&a.agent.state);
        let store = lock(&a.agent.store);
        st.as_ref().unwrap().open_tombstone(&store, &tomb).unwrap()
    };
    assert!(opened.purged && opened.title.is_empty() && opened.fields.is_empty());
    assert_eq!(a.titles().await, vec!["留着".to_string()]);

    let path = match a.call(Request::BackupNow).await {
        Response::BackupDone(b) => b.path,
        other => panic!("{other:?}"),
    };
    let file = pw_core::export::ExportFile::from_json(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(file.records.iter().filter(|r| r.purged).count(), 4);

    let b = Dev::new(45);
    assert!(matches!(
        b.call(Request::BackupRestore(BackupRestoreRequest {
            path,
            password: Some(PASSWORD.into()),
            secret_key: Some(sk.as_str().into()),
        }))
        .await,
        Response::Restored(_)
    ));
    assert_eq!(b.titles().await, vec!["留着".to_string()]);
    for id in [now_id, old_id] {
        assert!(lock(&b.agent.store).record(id).unwrap().unwrap().purged);
    }
}
