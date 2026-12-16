//! 导入 1Password `.1pux`（pw-import 解析 + agent 加密写入）。导出文件在测试里用代码生成，全是假数据。

use super::*;
use serde_json::json;
use std::io::Write;

pub(super) fn fake_1pux(path: &std::path::Path) {
    let export = json!({"accounts": [{"vaults": [
        {"attrs": {"name": "个人"}, "items": [
            {"uuid": "a", "categoryUuid": "001",
             "overview": {"title": "假邮箱", "url": "https://mail.example.invalid", "tags": ["导入"]},
             "details": {"loginFields": [
                {"value": "fake-user", "designation": "username", "fieldType": "T", "name": "u"},
                {"value": "fake-import-pass", "designation": "password", "fieldType": "P", "name": "p"}]}},
            {"uuid": "b", "categoryUuid": "003", "state": "archived",
             "overview": {"title": "假旧笔记"}, "details": {"notesPlain": "旧内容"}}
        ]},
        {"attrs": {"name": "公司"}, "items": [
            {"uuid": "c", "categoryUuid": "006", "overview": {"title": "假合同"},
             "details": {"documentAttributes": {"fileName": "合同.pdf", "documentId": "D1"}}}
        ]}
    ]}]});
    let f = std::fs::File::create(path).unwrap();
    let mut z = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("export.data", o).unwrap();
    z.write_all(export.to_string().as_bytes()).unwrap();
    z.start_file("files/D1__合同.pdf", o).unwrap();
    z.write_all(b"%PDF-fake-contract").unwrap();
    z.finish().unwrap();
}

#[tokio::test]
async fn import_1pux_writes_groups_items_attachments_and_trash() {
    let d = Dev::new(31);
    d.init_local().await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let home = d.dir.path().join("home");
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&home), 0o700);
        for f in ["secret-key", "vault.db", "vault.db-wal", "vault.db-shm"] {
            assert_eq!(mode(&home.join(f)), 0o600, "{f}");
        }
    }
    let file = d.dir.path().join("fake.1pux");
    fake_1pux(&file);

    // 只有 CLI 和桌面能导入
    for ch in [Channel::Mcp, Channel::Browser] {
        expect_denied(
            d.call_as(
                ch,
                Request::Import1pux(ImportRequest {
                    path: file.to_string_lossy().into_owned(),
                }),
            )
            .await,
            DeniedReason::ChannelNotAllowed,
        );
    }
    let report = match d
        .call(Request::Import1pux(ImportRequest {
            path: file.to_string_lossy().into_owned(),
        }))
        .await
    {
        Response::ImportReport(r) => r,
        other => panic!("导入失败：{other:?}"),
    };
    assert_eq!(report.vaults.len(), 2);
    assert_eq!(report.vaults[0].items, 2);
    assert_eq!(report.vaults[1].items, 1);
    assert_eq!(report.attachments, 1);
    assert_eq!(report.converted_to_note, 1);
    // 同名分组“个人”直接复用；“公司”新建且高敏感
    assert_eq!(report.vaults[0].group_id, d.default_group().await);
    let company = d.group_named("公司").await;
    assert_eq!(report.vaults[1].group_id, company);

    // 条目和值
    let titles = d.titles().await;
    assert!(titles.contains(&"假邮箱".to_string()));
    assert!(titles.contains(&"假合同".to_string()));
    assert!(!titles.contains(&"假旧笔记".to_string()));
    let items = match d.call(Request::List(ListRequest::default())).await {
        Response::Items(l) => l.items,
        other => panic!("{other:?}"),
    };
    let mail = items.iter().find(|i| i.title == "假邮箱").unwrap();
    assert_eq!(mail.tags, vec!["导入"]);
    let vals = d.reveal_all(mail.id).await;
    assert!(vals.iter().any(|(_, v)| v == "fake-import-pass"));
    let contract = items.iter().find(|i| i.title == "假合同").unwrap();
    assert_eq!(contract.sensitivity, Sensitivity::High);
    // 归档的进了回收站
    let trash = match d
        .call(Request::List(ListRequest {
            trashed: true,
            ..Default::default()
        }))
        .await
    {
        Response::Items(l) => l.items,
        other => panic!("{other:?}"),
    };
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].title, "假旧笔记");
    // 附件能解出原文
    let detail = d.item(contract.id).await;
    assert_eq!(detail.attachments.len(), 1);
    let out = d.dir.path().join("out.pdf");
    let original = d.dir.path().join("original");
    std::fs::write(&original, b"unchanged").unwrap();
    std::fs::hard_link(&original, &out).unwrap();
    let save = Request::SaveAttachment(SaveAttachmentRequest {
        item_id: contract.id,
        blob_id: detail.attachments[0].blob_id,
        path: out.to_string_lossy().into_owned(),
    });
    expect_error(d.call(save.clone()).await, LocalErrorCode::Io);
    assert!(std::fs::read(&original).unwrap() == b"unchanged");
    assert!(std::fs::read(&out).unwrap() == b"unchanged");
    std::fs::remove_file(&out).unwrap();
    assert_eq!(d.call(save).await, Response::Ok);
    assert_eq!(std::fs::read(&out).unwrap(), b"%PDF-fake-contract");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600, "解密出来的附件必须只有本人能读");
    }

    // 坏文件：参数错误，不写库
    let bad = d.dir.path().join("bad.1pux");
    std::fs::write(&bad, b"not a zip").unwrap();
    expect_error(
        d.call(Request::Import1pux(ImportRequest {
            path: bad.to_string_lossy().into_owned(),
        }))
        .await,
        LocalErrorCode::InvalidRequest,
    );
    expect_error(
        d.call(Request::Import1pux(ImportRequest {
            path: d
                .dir
                .path()
                .join("none.1pux")
                .to_string_lossy()
                .into_owned(),
        }))
        .await,
        LocalErrorCode::Io,
    );
}

#[tokio::test]
async fn browser_cannot_import() {
    let d = Dev::new(32);
    d.init_local().await;
    expect_denied(
        d.call_as(
            Channel::Browser,
            Request::Import1pux(ImportRequest {
                path: d.dir.path().join("missing").to_string_lossy().into_owned(),
            }),
        )
        .await,
        DeniedReason::ChannelNotAllowed,
    );
}

#[tokio::test]
async fn late_failure_rolls_back_groups_items_and_blobs() {
    let d = Dev::new(33);
    d.init_local().await;
    let file = d.dir.path().join("fake.1pux");
    fake_1pux(&file);
    let db = rusqlite::Connection::open(d.dir.path().join("home/vault.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_last BEFORE INSERT ON versions
        WHEN NEW.kind='item' AND EXISTS (SELECT 1 FROM blobs)
        BEGIN SELECT RAISE(ABORT,'test'); END;",
    )
    .unwrap();
    let request = Request::Import1pux(ImportRequest {
        path: file.to_string_lossy().into_owned(),
    });
    expect_error(d.call(request.clone()).await, LocalErrorCode::Io);
    assert!(d.titles().await.is_empty());
    let groups = d.call(Request::ListGroups).await;
    assert!(matches!(groups, Response::Groups(g) if g.groups.len() == 1));
    let count: i64 = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM blobs) +
        (SELECT COUNT(*) FROM versions WHERE kind IN ('item','item_key'))",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    db.execute_batch("DROP TRIGGER fail_last").unwrap();
    assert!(matches!(d.call(request).await, Response::ImportReport(r) if r.attachments == 1));
    assert_eq!(d.titles().await.len(), 2);
}

#[tokio::test]
async fn failed_attachment_import_rolls_back_the_whole_batch() {
    let d = Dev::new(130);
    d.init_local().await;
    let file = d.dir.path().join("synthetic.1pux");
    fake_1pux(&file);
    let conn = rusqlite::Connection::open(d.agent.config().paths.home.join("vault.db")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_blob BEFORE INSERT ON blobs
        BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;",
    )
    .unwrap();
    let result = d
        .call(Request::Import1pux(ImportRequest {
            path: file.to_string_lossy().into_owned(),
        }))
        .await;
    expect_error(result, LocalErrorCode::Io);
    assert!(d.titles().await.is_empty());
    d.lock().await;
    d.unlock().await;
    assert!(d.titles().await.is_empty());
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM versions WHERE kind IN ('item','item_key')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}
