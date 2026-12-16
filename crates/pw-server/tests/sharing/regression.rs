use super::*;

#[tokio::test]
async fn private_key_reserves_group_and_replayed_create_conflicts() {
    use ErrorCode::*;
    let f = ready().await;
    let g = uid(88);
    let mut key = record("group_key", g, 1);
    key["gk_version"] = json!(1);
    send(owner_write(&f, key_record_id(g), &key), 200).await;
    let mut link = record("share_link", g, 1);
    link["gk_version"] = json!(0);
    error(owner_write(&f, g, &link), Forbidden).await;
    let mut r = item(&f, 1);
    r["gk_version"] = json!(1);
    send(owner_write(&f, ITEM, &r), 200).await;
    let e = error(owner_write(&f, ITEM, &r), VersionConflict).await;
    assert_eq!(e["current_version"], 1);
}

#[tokio::test]
async fn downgraded_device_cannot_change_shared_state() {
    use ErrorCode::*;
    let f = ready().await;
    active(&f).await;
    error(f.get(S), Forbidden).await;
    error(f.get(S).header("X-PW-Features", "share-v10"), Forbidden).await;
    send(v1(f.get(S)), 200).await;
    let path = format!("{}/role", management(M));
    error(f.put(&path).json(&grant(M, "edit", 2, 2)), Forbidden).await;
    assert_eq!(owned(&f).await["members"][0]["role"], "read");
    error(
        f.post(&record_versions(ITEM)).json(&record("item", G, 1)),
        Forbidden,
    )
    .await;
    error(
        owner_write(&f, ITEM, &record("item", G, 1)),
        ShareStateChanged,
    )
    .await;
}

#[tokio::test]
async fn member_downloads_have_separate_rolling_limit_even_for_misses() {
    let f = ready().await;
    active(&f).await;
    let path = format!("/v1/shared/blobs/{}", uid(61));
    for _ in 0..60 {
        error(member(&f, M, "GET", &path), ErrorCode::NotFound).await;
    }
    error(member(&f, M, "GET", &path), ErrorCode::RateLimited).await;
    send(member(&f, M, "GET", PAGE), 200).await;
    error(f.get(&blob(uid(61))), ErrorCode::NotFound).await;
    f.clock.advance(Duration::minutes(1));
    error(member(&f, M, "GET", &path), ErrorCode::NotFound).await;
}

#[tokio::test]
async fn failed_blob_commit_never_publishes_a_file() {
    let f = ready().await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    // 延迟外键检查让 INSERT 成功、COMMIT 失败。
    db.execute_batch("CREATE TABLE fail_commit (id BLOB REFERENCES members(member_id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fail_upload AFTER INSERT ON blobs BEGIN INSERT INTO fail_commit VALUES(NEW.id); END;").unwrap();
    let id = uid(61);
    error(f.upload(id), ErrorCode::Internal).await;
    assert_eq!(
        std::fs::read_dir(f.dir.path().join("blobs"))
            .unwrap()
            .count(),
        0
    );
    db.execute_batch("DROP TRIGGER fail_upload").unwrap();
    send(f.upload(id), 200).await;
}

#[tokio::test]
async fn failed_member_blob_rename_leaves_no_staging_or_temp_file() {
    let f = ready().await;
    active(&f).await;
    editable(&f).await;
    let id = uid(62);
    let dir = f.dir.path().join("blobs");
    let path = dir.join(id.to_string());
    std::fs::write(&path, b"existing").unwrap();
    let upload = || {
        member(&f, M, "PUT", &format!("/v1/shared/blobs/{id}"))
            .header("content-type", "application/octet-stream")
            .body("fake")
    };
    error(upload(), ErrorCode::BlobExists).await;
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    for table in ["blobs", "shared_uploads"] {
        assert!(!db
            .prepare(&format!("SELECT 1 FROM {table}"))
            .unwrap()
            .exists([])
            .unwrap());
    }
    std::fs::remove_file(path).unwrap();
    send(upload(), 200).await;
}

// 在隔离进程里同时捕获服务端的 stdout 和 stderr，失败时也不回显捕获内容。
#[tokio::test]
async fn credentials_never_reach_logs() {
    const CHILD: &str = "PW_TEST_SHARE_LOG_CAPTURE";
    if std::env::var_os(CHILD).is_some() {
        let f = ready().await;
        active(&f).await;
        send(member(&f, M, "GET", PAGE), 200).await;
        error(member(&f, M, "GET", ACCOUNT), ErrorCode::Unauthorized).await;
        let mut bad = claim(&f, INV, M);
        bad["auth"] = json!("invalid-test-auth-marker");
        let response = error(
            f.post(&format!("{I}/{INV}/claim")).json(&bad),
            ErrorCode::BadRequest,
        )
        .await;
        assert!(!response.to_string().contains("invalid-test-auth-marker"));
        return;
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sharing::regression::credentials_never_reach_logs",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(result.status.success());
    let log = String::from_utf8_lossy(&result.stdout);
    assert!(log.contains("1 passed"));
    for secret in [
        token(M),
        encode_b64(&[9; 32]),
        "invalid-test-auth-marker".to_owned(),
    ] {
        assert!(
            !log.contains(&secret) && !String::from_utf8_lossy(&result.stderr).contains(&secret)
        );
    }
}

#[tokio::test]
async fn rejected_envelopes_and_failed_combined_write_leave_no_events() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    pending(&f, INV, M).await;
    let approve = |r: &Value| v1(f.post(&format!("{}/approve", management(M)))).json(r);
    error(approve(&grant(uid(99), "read", 2, 1)), BadRequest).await;
    send(approval(&f, M), 200).await;
    editable(&f).await;
    let before = send(member(&f, M, "GET", PAGE), 200).await;
    let mut r = item(&f, 1);
    r["blob_ids"] = json!([uid(70)]);
    error(edit(&f, ITEM, &r), NotFound).await;
    assert_eq!(before, send(member(&f, M, "GET", PAGE), 200).await);
    send(edit(&f, ITEM, &item(&f, 1)), 200).await;
    let mut bad = grant(M, "revoked", 2, 3);
    let data = pw_core::encoding::decode_b64(bad["ciphertext"].as_str().unwrap()).unwrap();
    let mut header: Value = serde_json::from_slice(&data).unwrap();
    header["enc"] = Value::Null;
    bad["ciphertext"] = json!(encode_b64(&serde_json::to_vec(&header).unwrap()));
    error(v1(f.delete(&management(M))).json(&bad), BadRequest).await;
    send(
        v1(f.put(&format!("{}/role", management(M)))).json(&grant(M, "read", 2, 3)),
        200,
    )
    .await;
    error(edit(&f, ITEM, &item(&f, 2)), ShareReadOnly).await;
}

#[tokio::test]
async fn reserved_member_ids_and_share_links_cannot_be_repurposed() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    pending(&f, INV, M).await;
    error(owner_write(&f, M, &item(&f, 1)), Forbidden).await;
    let mut forged = record("group_share", G, 1);
    forged["gk_version"] = json!(2);
    error(owner_write(&f, uid(60), &forged), Forbidden).await;
    let mut connection = record("share_link", G, 1);
    connection["gk_version"] = json!(0);
    error(owner_write(&f, G, &connection), Forbidden).await;
    let id = uid(71);
    for v in 1..=3 {
        let mut link = record("share_link", id, v);
        link["gk_version"] = json!(0);
        if v < 3 {
            send(owner_write(&f, id, &link), 200).await;
        } else {
            error(owner_write(&f, id, &link), Forbidden).await;
        }
    }
}

#[tokio::test]
async fn existing_vault_upgrades_twice_and_keeps_data() {
    let f = Fixture::ready().await;
    send(f.version(ITEM, 1, false, &[]), 200).await;
    let pending = f.enroll().await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    // 还原旧表结构，保留设备令牌摘要、已有记录和待配对申请。
    db.execute_batch(
        "ALTER TABLE account DROP COLUMN owner_sign;
        ALTER TABLE devices DROP COLUMN features;
        ALTER TABLE enrollments DROP COLUMN features;",
    )
    .unwrap();
    for _ in 0..2 {
        let upgraded = Server::open(
            f.dir.path(),
            f.clock.clone(),
            DeterministicRng::from_seed_u64(123),
        )
        .unwrap();
        assert_eq!(upgraded.devices(None).await.unwrap().devices.len(), 1);
        assert!(db
            .query_row(
                "SELECT owner_sign=0 AND features='' FROM account,devices",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }
    assert_eq!(send(f.poll(&pending), 200).await["status"], "pending");
    assert_eq!(
        send(f.get("/v1/changes?since=0"), 200).await["changes"][0]["record_id"],
        json!(ITEM)
    );
}

#[tokio::test]
async fn signed_setup_prevents_keyset_downgrade() {
    use ErrorCode::*;
    let mut f = Fixture::start().await;
    let code = f.server.init().await.unwrap();
    let init = || {
        f.post(SETUP)
            .header("X-PW-Owner-Sign", "1")
            .json(&setup(&code))
    };
    error(init(), Forbidden).await;
    let grant: SetupResponse = serde_json::from_value(send(v1(init()), 200).await).unwrap();
    f.token = grant.token;
    let a = send(f.get(ACCOUNT), 200).await;
    let update = || {
        f.put(ACCOUNT_KEYSET).json(&json!({"base_version":1,"kdf":a["kdf"],"salt":a["salt"],"keyset":{"version":2,"ciphertext":"AQID"}}))
    };
    error(v1(update()), Forbidden).await;
    error(update().header("X-PW-Owner-Sign", "1"), Forbidden).await;
    send(v1(update()).header("X-PW-Owner-Sign", "1"), 200).await;
}

#[tokio::test]
async fn expires_pending_and_open_and_limits_live_invitations() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    pending(&f, INV, M).await;
    for n in 100..119 {
        send(invite(&f, uid(n)), 200).await;
    }
    error(invite(&f, uid(119)), RateLimited).await;
    let path = format!("{I}/{}", uid(100));
    send(v1(f.delete(&path)), 200).await;
    error(f.get(&path), NotFound).await;
    send(invite(&f, uid(119)), 200).await;
    f.clock.advance(Duration::days(1));
    error(f.get(&format!("{I}/{}", uid(101))), NotFound).await;
    error(approval(&f, M), MemberState).await;
    let poll = || member(&f, M, "GET", &poll_path(INV));
    assert_eq!(send(poll(), 200).await["status"], "expired");
    error(poll(), RateLimited).await;
    assert_eq!(owned(&f).await["has_invite"], false);
    f.clock.advance(Duration::days(1));
    f.server.cleanup().await.unwrap();
    error(poll(), Unauthorized).await;
}

#[tokio::test]
async fn private_move_excluded_from_join_snapshot_and_legacy_cursor() {
    use ErrorCode::*;
    let f = ready().await;
    let other = uid(77);
    group(&f, other).await;
    let mut r = item(&f, 1);
    r["gk_version"] = json!(1);
    send(owner_write(&f, ITEM, &r), 200).await;
    let mut moved = item(&f, 2);
    moved["group_id"] = json!(other);
    moved["gk_version"] = json!(1);
    moved["item_key"] = json!({"base_version":1,"ciphertext":"BQYH"});
    send(owner_write(&f, ITEM, &moved), 200).await;
    active(&f).await;
    let mut back = item(&f, 3);
    back["item_key"] = json!({"base_version":2,"ciphertext":"BAUG"});
    error(owner_write(&f, ITEM, &back), Forbidden).await;
    error(
        f.post(&record_versions(ITEM)).json(&record("item", G, 3)),
        Forbidden,
    )
    .await;
    let p = send(member(&f, M, "GET", PAGE), 200).await;
    assert_eq!(p["changes"].as_array().unwrap().len(), 2);
    let legacy = send(f.get("/v1/changes?since=0"), 200).await;
    assert_eq!(legacy["next_seq"], p["joined_seq"]);
    assert!(legacy["changes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| !matches!(
            c["kind"].as_str(),
            Some("share_invite" | "group_share" | "share_link")
        )));
    let mut single = record("item_key", G, 1);
    single["gk_version"] = json!(2);
    error(owner_write(&f, uid(71), &single), ShareStateChanged).await;
    let mut gk = record("group_key", G, 3);
    gk["gk_version"] = json!(3);
    error(owner_write(&f, key_record_id(G), &gk), ShareStateChanged).await;
}

#[tokio::test]
async fn rotation_retains_active_members_and_trash_deadline() {
    use ErrorCode::*;
    let f = ready().await;
    active(&f).await;
    let other = uid(32);
    send(invite(&f, uid(21)), 200).await;
    pending(&f, uid(21), other).await;
    send(approval(&f, other), 200).await;
    let mut r = item(&f, 1);
    r["trashed"] = json!(true);
    send(owner_write(&f, ITEM, &r), 200).await;
    f.clock.advance(Duration::days(30));
    send(
        v1(f.delete(&management(other))).json(&grant(other, "revoked", 2, 2)),
        200,
    )
    .await;
    f.clock.advance(Duration::days(1));
    f.server.cleanup().await.unwrap();
    let b = batch(&f, 54).await;
    stage_group(&f, &b, 3).await;
    let mut share = record("group_share", G, 2);
    share["ciphertext"] = grant(M, "read", 3, 2)["ciphertext"].clone();
    stage(&f, &b, M, &share).await;
    let mut conflict = share.clone();
    conflict["ciphertext"] = grant(M, "edit", 3, 2)["ciphertext"].clone();
    error(
        v1(f.put(&format!("{b}/records/{M}"))).json(&conflict),
        RotationConflict,
    )
    .await;
    for (kind, id) in [("item_key", key_record_id(ITEM)), ("item", ITEM)] {
        let mut r = record(kind, G, 2);
        r["trashed"] = json!(true);
        stage(&f, &b, id, &r).await;
    }
    send(commit(&f, &b), 200).await;
    let p = send(member(&f, M, "GET", PAGE), 200).await;
    assert_eq!(p["gk_version"], 3);
    let changes = p["changes"].as_array().unwrap();
    let end: Vec<_> = changes[changes.len() - 4..]
        .iter()
        .map(|c| c["kind"].as_str().unwrap())
        .collect();
    assert_eq!(end, ["group_share", "group", "item_key", "item"]);
    assert!(changes.iter().all(|c| c["record_id"] != json!(other)));
    f.server.cleanup().await.unwrap();
    let p = send(member(&f, M, "GET", PAGE), 200).await;
    assert_eq!(p["purged"], json!([ITEM, key_record_id(ITEM)]));
}

#[tokio::test]
async fn concurrent_upload_reserves_and_releases_member_quota() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = ready().await;
    active(&f).await;
    editable(&f).await;
    let blob = |b| {
        member(&f, M, "PUT", &format!("/v1/shared/blobs/{b}"))
            .header("content-type", "application/octet-stream")
            .body("fake")
    };
    send(blob(uid(60)), 200).await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    db.execute("UPDATE blobs SET size=?", [MEMBER_STAGING_QUOTA - 4])
        .unwrap();
    let host = f.url.strip_prefix("http://").unwrap();
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    let headers=format!("PUT /v1/shared/blobs/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",uid(61),token(M));
    socket.write_all(headers.as_bytes()).await.unwrap();
    let mut ack = [0; 25];
    tokio::time::timeout(StdDuration::from_secs(5), socket.read_exact(&mut ack))
        .await
        .unwrap()
        .unwrap();
    assert!(ack.starts_with(b"HTTP/1.1 100"));
    error(blob(uid(62)), ErrorCode::InsufficientStorage).await;
    socket.shutdown().await.unwrap();
    socket.read_to_end(&mut Vec::new()).await.unwrap();
    send(blob(uid(62)), 200).await;
    f.clock.advance(Duration::days(1));
    f.server.cleanup().await.unwrap();
    send(blob(uid(63)), 200).await;
}
