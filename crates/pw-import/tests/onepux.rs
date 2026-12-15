//! 用代码生成假的 .1pux（zip）测试导入。所有值都是编造的假数据。

use pw_core::chrono::{TimeZone, Utc};
use pw_core::model::{FieldKind, Item, Sensitivity};
use pw_core::rng::DeterministicRng;
use pw_core::uuid::Uuid;
use pw_import::{parse_1pux, parse_1pux_reader, ImportBundle, ImportError, ImportOptions};
use serde_json::{json, Value};
use std::io::{Cursor, Write};

fn make_zip(export: &Value, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        z.start_file("export.attributes", opts).unwrap();
        z.write_all(br#"{"version":3,"description":"1Password Unencrypted Export"}"#)
            .unwrap();
        z.start_file("export.data", opts).unwrap();
        z.write_all(serde_json::to_string(export).unwrap().as_bytes())
            .unwrap();
        for (name, data) in files {
            z.start_file(*name, opts).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }
    buf.into_inner()
}

fn opts() -> ImportOptions {
    ImportOptions {
        now: Utc.with_ymd_and_hms(2026, 12, 14, 8, 0, 0).unwrap(),
        device_id: Uuid::nil(),
    }
}

fn parse(bytes: Vec<u8>) -> (ImportBundle, pw_import::ImportReport) {
    let mut rng = DeterministicRng::from_seed_u64(7);
    parse_1pux_reader(Cursor::new(bytes), opts(), &mut rng).unwrap()
}

fn field<'a>(item: &'a Item, label: &str) -> &'a pw_core::model::Field {
    item.fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("{} 里没有字段 {label}", item.title))
}

fn val(item: &Item, label: &str) -> String {
    field(item, label).value.expose().to_string()
}

fn find<'a>(b: &'a ImportBundle, title: &str) -> &'a pw_import::ImportItem {
    b.groups
        .iter()
        .flat_map(|g| &g.items)
        .find(|i| i.item.title == title)
        .unwrap_or_else(|| panic!("没有条目 {title}"))
}

fn sample_export() -> Value {
    json!({
      "accounts": [{
        "attrs": {"accountName": "假账户", "name": "假用户", "email": "fake@example.invalid", "uuid": "ACC1"},
        "vaults": [
          {
            "attrs": {"uuid": "V1", "name": "个人", "type": "P"},
            "items": [
              {
                "uuid": "I-login", "categoryUuid": "001", "state": "active",
                "createdAt": 1_700_000_000, "updatedAt": 1_700_100_000,
                "overview": {
                  "title": "假 GitHub", "url": "https://github.example.invalid/login",
                  "urls": [
                    {"label": "", "url": "https://github.example.invalid/login"},
                    {"label": "备用", "url": "https://gh2.example.invalid"}
                  ],
                  "tags": ["开发", "工作"]
                },
                "details": {
                  "loginFields": [
                    {"value": "fake-user", "name": "username", "fieldType": "T", "designation": "username"},
                    {"value": "fake-pass-1", "name": "password", "fieldType": "P", "designation": "password"},
                    {"value": "fake-pin", "name": "pin", "fieldType": "P"}
                  ],
                  "notesPlain": "假备注",
                  "sections": [{
                    "title": "", "name": "add more",
                    "fields": [
                      {"title": "一次性密码", "id": "TOTP_1", "value": {"totp": "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP"}},
                      {"title": "恢复邮箱", "id": "e1", "value": {"email": {"email_address": "rec@example.invalid", "provider": null}}},
                      {"title": "关联", "id": "r1", "value": {"reference": "I-other"}},
                      {"title": "空的", "id": "x", "value": {"string": ""}}
                    ]
                  }],
                  "passwordHistory": [{"value": "fake-old-pass", "time": 1_600_000_000}]
                }
              },
              {
                "uuid": "I-pw", "categoryUuid": "005",
                "overview": {"title": "假路由器密码"},
                "details": {"password": "fake-router-pw"}
              },
              {
                "uuid": "I-note", "categoryUuid": "003",
                "overview": {"title": "假笔记"},
                "details": {"notesPlain": "第一行\n第二行"}
              },
              {
                "uuid": "I-card", "categoryUuid": "002",
                "overview": {"title": "假信用卡"},
                "details": {
                  "notesPlain": "卡片备注",
                  "sections": [{"title": "", "fields": [
                    {"title": "持卡人", "id": "cardholder", "value": {"string": "张三"}},
                    {"title": "卡号", "id": "ccnum", "value": {"creditCardNumber": "4111111111111111"}},
                    {"title": "CVV", "id": "cvv", "value": {"concealed": "123"}},
                    {"title": "有效期", "id": "expiry", "value": {"monthYear": 202_912}},
                    {"title": "类型", "id": "type", "value": {"creditCardType": "visa"}}
                  ]}]
                }
              },
              {
                "uuid": "I-id", "categoryUuid": "004",
                "overview": {"title": "假身份"},
                "details": {"sections": [{"title": "身份", "fields": [
                  {"title": "姓名", "id": "firstname", "value": {"string": "李四"}},
                  {"title": "生日", "id": "birthdate", "value": {"date": 946_684_800}},
                  {"title": "地址", "id": "address", "value": {"address": {"street": "假街 1 号", "city": "假城", "state": "", "zip": "000000", "country": "cn"}}},
                  {"title": "电话", "id": "phone", "value": {"phone": "000-0000"}}
                ]}]}
              },
              {
                "uuid": "I-arch", "categoryUuid": "001", "state": "archived",
                "overview": {"title": "假归档登录"},
                "details": {"loginFields": [{"value": "old-user", "designation": "username", "fieldType": "T", "name": "u"}]}
              },
              {
                "uuid": "I-unknown", "categoryUuid": "777",
                "overview": {"title": "假未知类别"},
                "details": {"sections": [{"title": "", "fields": [
                  {"title": "奇怪字段", "id": "w", "value": {"futureType": {"a": 1}}},
                  {"title": "秘密", "id": "s", "value": {"concealed": "fake-unknown-secret"}}
                ]}]}
              }
            ]
          },
          {
            "attrs": {"uuid": "V2", "name": "公司", "type": "E"},
            "items": [
              {
                "uuid": "I-api", "categoryUuid": "112",
                "overview": {"title": "假 OpenAI", "tags": ["ai"]},
                "details": {"sections": [{"title": "", "fields": [
                  {"title": "username", "id": "username", "value": {"string": "fake-org"}},
                  {"title": "credential", "id": "credential", "value": {"concealed": "sk-fake-123456"}},
                  {"title": "type", "id": "type", "value": {"menu": "OpenAI"}},
                  {"title": "expires", "id": "expires", "value": {"date": 1_798_761_600}}
                ]}]}
              },
              {
                "uuid": "I-db", "categoryUuid": "102",
                "overview": {"title": "假测试库"},
                "details": {"sections": [{"title": "", "fields": [
                  {"title": "type", "id": "database_type", "value": {"menu": "mysql"}},
                  {"title": "server", "id": "hostname", "value": {"string": "db.example.invalid"}},
                  {"title": "port", "id": "port", "value": {"string": "3306"}},
                  {"title": "database", "id": "database", "value": {"string": "testdb"}},
                  {"title": "username", "id": "username", "value": {"string": "fake-db-user"}},
                  {"title": "password", "id": "password", "value": {"concealed": "fake-db-pass"}}
                ]}]}
              },
              {
                "uuid": "I-srv", "categoryUuid": "110",
                "overview": {"title": "假服务器"},
                "details": {"sections": [{"title": "", "fields": [
                  {"title": "URL", "id": "url", "value": {"string": "10.0.0.1"}},
                  {"title": "username", "id": "username", "value": {"string": "root"}},
                  {"title": "password", "id": "password", "value": {"concealed": "fake-srv-pass"}}
                ]}]}
              },
              {
                "uuid": "I-ssh", "categoryUuid": "114",
                "overview": {"title": "假 SSH"},
                "details": {"sections": [{"title": "", "fields": [
                  {"title": "private key", "id": "private_key", "value": {"sshKey": {
                    "privateKey": "-----BEGIN OPENSSH PRIVATE KEY-----\nFAKE\n-----END OPENSSH PRIVATE KEY-----\n",
                    "metadata": {"publicKey": "ssh-ed25519 AAAAFAKE", "fingerprint": "SHA256:fake", "keyType": "ed25519"}
                  }}}
                ]}]}
              },
              {
                "uuid": "I-doc", "categoryUuid": "006",
                "overview": {"title": "假文档"},
                "details": {
                  "documentAttributes": {"fileName": "合同.pdf", "documentId": "DOC1", "decryptedSize": 9},
                  "sections": [{"title": "", "fields": [
                    {"title": "扫描件", "id": "f", "value": {"file": {"fileName": "scan.png", "documentId": "DOC2", "decryptedSize": 4}}},
                    {"title": "丢失的", "id": "g", "value": {"file": {"fileName": "lost.txt", "documentId": "NOPE"}}}
                  ]}]
                }
              }
            ]
          }
        ]
      },
      {
        "attrs": {"name": "第二个账户", "uuid": "ACC2"},
        "vaults": [{
          "attrs": {"uuid": "V3", "name": "个人"},
          "items": [
            {"uuid": "I-trash", "categoryUuid": "003", "trashed": true,
             "overview": {"title": "假已删除笔记"}, "details": {"notesPlain": "x"}}
          ]
        }]
      }]
    })
}

#[test]
fn full_import() {
    let bytes = make_zip(
        &sample_export(),
        &[
            ("files/DOC1__合同.pdf", b"%PDF-fake"),
            ("files/DOC2__scan.png", b"\x89PNG"),
        ],
    );
    let (b, r) = parse(bytes);

    // ---- 报告 ----
    assert_eq!(r.vaults.len(), 3);
    assert_eq!(r.vaults[0].name, "个人");
    assert_eq!(r.vaults[0].items, 7);
    assert_eq!(r.vaults[0].trashed, 1);
    assert_eq!(r.vaults[1].name, "公司");
    assert_eq!(r.vaults[1].items, 5);
    assert_eq!(r.vaults[1].attachments, 2);
    assert_eq!(r.vaults[2].name, "个人 (2)");
    assert_eq!(r.vaults[2].items, 1);
    assert_eq!(r.vaults[2].trashed, 1);
    assert_eq!(r.total_items(), 13);
    assert_eq!(r.attachments, 2);
    let converted: Vec<_> = r
        .converted_to_note
        .iter()
        .map(|c| c.title.as_str())
        .collect();
    assert_eq!(
        converted,
        vec!["假信用卡", "假身份", "假未知类别", "假文档"]
    );
    assert!(r.converted_to_note[2].category.contains("777"));
    // 跳过：旧密码历史、引用字段、找不到的附件
    assert_eq!(r.skipped.len(), 3, "{:?}", r.skipped);
    assert!(r.skipped.iter().any(|s| s.what.contains("旧密码")));
    assert!(r.skipped.iter().any(|s| s.what.contains("关联")));
    assert!(r.skipped.iter().any(|s| s.what.contains("lost.txt")));
    // 报告里没有任何值
    let report_json = serde_json::to_string(&r).unwrap();
    for secret in [
        "fake-pass-1",
        "fake-old-pass",
        "4111111111111111",
        "sk-fake",
        "FAKE",
    ] {
        assert!(!report_json.contains(secret), "报告里出现了 {secret}");
    }
    // 转成本机通道格式
    let gids = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
    let p = r.to_proto(&gids);
    assert_eq!(p.vaults[1].group_id, gids[1]);
    assert_eq!(p.vaults[0].items, 7);
    assert_eq!(p.converted_to_note, 4);
    assert_eq!(p.attachments, 2);
    assert_eq!(p.warnings.len(), 4 + 3);

    // ---- 分组 ----
    assert_eq!(b.groups.len(), 3);
    assert_eq!(b.groups[1].group.name, "公司");
    assert_eq!(b.groups[1].group.default_sensitivity, Sensitivity::High);
    assert_eq!(b.groups[0].group.default_sensitivity, Sensitivity::Normal);
    assert_eq!(b.item_count(), 13);
    assert_eq!(b.attachment_count(), 2);

    // ---- 登录 ----
    let login = &find(&b, "假 GitHub").item;
    assert_eq!(login.template, "login");
    assert_eq!(val(login, "用户名"), "fake-user");
    assert_eq!(val(login, "密码"), "fake-pass-1");
    assert_eq!(field(login, "密码").kind, FieldKind::Password);
    assert_eq!(val(login, "网址"), "https://github.example.invalid/login");
    assert_eq!(login.urls, vec!["https://gh2.example.invalid"]);
    assert!(val(login, "一次性验证码").starts_with("otpauth://"));
    assert_eq!(field(login, "一次性验证码").kind, FieldKind::Totp);
    assert_eq!(field(login, "pin").kind, FieldKind::Password);
    assert_eq!(field(login, "恢复邮箱").kind, FieldKind::Email);
    assert_eq!(val(login, "恢复邮箱"), "rec@example.invalid");
    assert!(!login.fields.iter().any(|f| f.label == "空的"));
    assert_eq!(login.notes, "假备注");
    assert_eq!(login.tags, vec!["开发", "工作"]);
    assert_eq!(login.created_at.timestamp(), 1_700_000_000);
    assert_eq!(login.updated_at.timestamp(), 1_700_100_000);
    assert!(!login.trashed);
    // 字段编号互不相同
    let mut ids: Vec<_> = login.fields.iter().map(|f| f.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), login.fields.len());

    // ---- 密码类别 ----
    let pw = &find(&b, "假路由器密码").item;
    assert_eq!(pw.template, "login");
    assert_eq!(val(pw, "密码"), "fake-router-pw");

    // ---- 安全笔记 ----
    let note = &find(&b, "假笔记").item;
    assert_eq!(note.template, "secure_note");
    assert_eq!(val(note, "正文"), "第一行\n第二行");
    assert!(note.notes.is_empty());

    // ---- 信用卡：转安全笔记，字段都在 ----
    let card = find(&b, "假信用卡");
    assert_eq!(card.category, "信用卡");
    let card = &card.item;
    assert_eq!(card.template, "secure_note");
    assert_eq!(val(card, "正文"), "卡片备注");
    assert_eq!(val(card, "持卡人"), "张三");
    assert_eq!(field(card, "卡号").kind, FieldKind::Password);
    assert_eq!(val(card, "卡号"), "4111111111111111");
    assert_eq!(field(card, "CVV").kind, FieldKind::Password);
    assert_eq!(val(card, "有效期"), "2029-12");
    assert_eq!(val(card, "类型"), "visa");

    // ---- 身份 ----
    let ident = &find(&b, "假身份").item;
    assert_eq!(field(ident, "生日").kind, FieldKind::Date);
    assert_eq!(val(ident, "生日"), "2000-01-01");
    assert_eq!(field(ident, "地址").kind, FieldKind::Multiline);
    assert_eq!(val(ident, "地址"), "假街 1 号\n假城\n000000\ncn");
    assert_eq!(val(ident, "电话"), "000-0000");

    // ---- 归档 → 回收站 ----
    assert!(find(&b, "假归档登录").item.trashed);
    assert!(find(&b, "假已删除笔记").item.trashed);

    // ---- 未知类别：不丢字段 ----
    let unk = &find(&b, "假未知类别").item;
    assert_eq!(unk.template, "secure_note");
    assert_eq!(val(unk, "秘密"), "fake-unknown-secret");
    assert!(val(unk, "奇怪字段").contains("\"a\""));

    // ---- API 凭据 ----
    let api = &find(&b, "假 OpenAI").item;
    assert_eq!(api.template, "api_key");
    assert_eq!(api.sensitivity, Sensitivity::High);
    assert_eq!(val(api, "密钥"), "sk-fake-123456");
    assert_eq!(val(api, "所属平台"), "OpenAI");
    assert_eq!(val(api, "到期日"), "2027-01-01");
    assert_eq!(val(api, "username"), "fake-org");
    assert_eq!(api.tags, vec!["ai"]);

    // ---- 数据库 ----
    let db = &find(&b, "假测试库").item;
    assert_eq!(db.template, "database");
    assert_eq!(val(db, "主机"), "db.example.invalid");
    assert_eq!(val(db, "端口"), "3306");
    assert_eq!(val(db, "库名"), "testdb");
    assert_eq!(val(db, "用户名"), "fake-db-user");
    assert_eq!(val(db, "密码"), "fake-db-pass");
    assert_eq!(val(db, "type"), "mysql");

    // ---- 服务器 ----
    let srv = &find(&b, "假服务器").item;
    assert_eq!(srv.template, "server");
    assert_eq!(val(srv, "主机"), "10.0.0.1");
    assert_eq!(val(srv, "用户名"), "root");
    assert_eq!(val(srv, "密码"), "fake-srv-pass");

    // ---- SSH ----
    let ssh = &find(&b, "假 SSH").item;
    assert_eq!(ssh.template, "ssh_key");
    assert_eq!(field(ssh, "私钥").kind, FieldKind::SshPrivateKey);
    assert!(val(ssh, "私钥").contains("FAKE"));
    assert_eq!(val(ssh, "公钥"), "ssh-ed25519 AAAAFAKE");
    assert_eq!(val(ssh, "指纹"), "SHA256:fake");

    // ---- 附件 ----
    let doc = find(&b, "假文档");
    assert_eq!(doc.attachments.len(), 2);
    assert_eq!(doc.attachments[0].name, "合同.pdf");
    assert_eq!(&doc.attachments[0].data[..], b"%PDF-fake");
    assert_eq!(doc.attachments[1].name, "scan.png");
    assert_eq!(&doc.attachments[1].data[..], b"\x89PNG");
    assert!(doc.item.attachments.is_empty());
    // Debug 不打印附件内容
    assert!(!format!("{:?}", doc.attachments[0]).contains("PDF"));
}

#[test]
fn parse_from_path_works() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake.1pux");
    std::fs::write(&path, make_zip(&sample_export(), &[])).unwrap();
    let (b, r) = parse_1pux(&path).unwrap();
    assert_eq!(b.item_count(), 13);
    // 附件都不在 → 都记为跳过
    assert_eq!(r.attachments, 0);
    assert!(r.skipped.iter().filter(|s| s.what.contains("附件")).count() == 3);
}

#[test]
fn errors() {
    let mut rng = DeterministicRng::from_seed_u64(1);
    // 不是 zip
    let e = parse_1pux_reader(Cursor::new(b"not a zip".to_vec()), opts(), &mut rng).unwrap_err();
    assert!(matches!(e, ImportError::Zip(_)));
    // 缺 export.data
    let mut buf = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        z.start_file("other.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }
    let e = parse_1pux_reader(Cursor::new(buf.into_inner()), opts(), &mut rng).unwrap_err();
    assert!(matches!(e, ImportError::MissingExportData));
    // JSON 坏了：错误里不带内容
    let mut buf = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        z.start_file("export.data", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"{\"accounts\": [\"fake-secret-in-json")
            .unwrap();
        z.finish().unwrap();
    }
    let e = parse_1pux_reader(Cursor::new(buf.into_inner()), opts(), &mut rng).unwrap_err();
    assert!(matches!(e, ImportError::Format(_)));
    assert!(!e.to_string().contains("fake-secret"));
    // 没有 accounts
    let e =
        parse_1pux_reader(Cursor::new(make_zip(&json!({}), &[])), opts(), &mut rng).unwrap_err();
    assert!(matches!(e, ImportError::Format(_)));
}

#[test]
fn empty_vault_and_missing_titles() {
    let export = json!({"accounts": [{"vaults": [
        {"attrs": {"name": ""}, "items": []},
        {"attrs": {"name": "空标题"}, "items": [{"categoryUuid": "003", "overview": {}, "details": {}}]}
    ]}]});
    let (b, r) = parse(make_zip(&export, &[]));
    assert_eq!(r.vaults[0].name, "未命名保险库");
    assert_eq!(r.vaults[0].items, 0);
    assert_eq!(b.groups[1].items[0].item.title, "（无标题）");
    // 没时间时用注入的 now
    assert_eq!(
        b.groups[1].items[0].item.created_at,
        Utc.with_ymd_and_hms(2026, 12, 14, 8, 0, 0).unwrap()
    );
}

#[test]
fn unknown_structures_duplicate_names_and_attachment_identity() {
    let export = json!({"accounts":[{"vaults":[
        {"attrs":{"name":"A"},"items":[{"categoryUuid":"999","details":{
            "sections":[{"fields":[
                {"title":"组合","value":{"future":1,"other":2}},
                {"title":"数组","value":[1,2]},
                {"title":"附件","value":{"file":{"documentId":"D1","fileName":"..\\file"}}}
            ]}],
            "documentAttributes":{"documentId":"D","fileName":"other"}
        }}]},
        {"attrs":{"name":"A (2)"},"items":[]},
        {"attrs":{"name":"A"},"items":[]}
    ]}]});
    let (b, r) = parse(make_zip(&export, &[("files/D1__file", b"fake")]));
    assert_ne!(r.vaults[1].name, r.vaults[2].name);
    assert_eq!(r.attachments, 1);
    assert_eq!(r.skipped.len(), 1);
    let item = &b.groups[0].items[0];
    assert_eq!(item.attachments[0].name, "file");
    let combined = val(&item.item, "组合");
    assert!(combined.contains("future") && combined.contains("other"));
    assert_eq!(val(&item.item, "数组"), "[1,2]");
}

#[test]
fn invalid_containers_fail_before_reporting_success() {
    for export in [
        json!({"accounts":[{"vaults":{}}]}),
        json!({"accounts":[{"vaults":[{"items":{}}]}]}),
        json!({"accounts":[{"vaults":[{"items":[null]}]}]}),
        json!({"accounts":[{"vaults":[{"items":[{"details":{"sections":[{"fields":{}}]}}]}]}]}),
    ] {
        let mut rng = DeterministicRng::from_seed_u64(7);
        assert!(matches!(
            parse_1pux_reader(Cursor::new(make_zip(&export, &[])), opts(), &mut rng),
            Err(ImportError::Format(_))
        ));
    }
}

#[test]
fn excessive_archive_entries_are_rejected() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    z.start_file("export.data", o).unwrap();
    z.write_all(br#"{"accounts":[]}"#).unwrap();
    for n in 0..10000 {
        z.start_file(format!("files/{n}"), o).unwrap();
    }
    let mut rng = DeterministicRng::from_seed_u64(7);
    assert!(parse_1pux_reader(z.finish().unwrap(), opts(), &mut rng).is_err());
}

#[test]
fn oversized_central_directory_is_rejected() {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    z.start_file("export.data", o).unwrap();
    z.write_all(br#"{"accounts":[]}"#).unwrap();
    let padding = "x".repeat(60_000);
    for n in 0..282 {
        z.start_file(format!("files/{n}{padding}"), o).unwrap();
    }
    let mut rng = DeterministicRng::from_seed_u64(7);
    assert!(matches!(
        parse_1pux_reader(z.finish().unwrap(), opts(), &mut rng),
        Err(ImportError::Format(_))
    ));
}
