use super::*;
use serde_json::json;

// Tauri CLI 2.13.1 signer generate 两次，分别 signer sign 同一份假文件。
// 固定输入，不依赖测试机时间或随机数。两把测试私钥均已删除。
const KEY: &str = include_str!("../tests/fixtures/test.pub");
const SIG: &str = include_str!("../tests/fixtures/fixture1.bin.sig");
const WRONG_SIG: &str = include_str!("../tests/fixtures/fixture2.bin.sig");
const BODY: &[u8] = b"fake installer";
const NOW: &str = "2026-12-15T00:00:00Z";

fn manifest(version: &str) -> serde_json::Value {
    json!({
        "version": version, "notes": "更新说明", "pub_date": NOW,
        "platforms": {
            "windows-x86_64": {"url": format!("{PREFIX}v1/test.exe"), "signature":SIG},
            "linux-x86_64-deb": {"url": format!("{PREFIX}v1/test.deb"), "signature":SIG}
        }
    })
}

fn response(body: impl Into<reqwest::Body>) -> reqwest::Response {
    http::Response::new(body.into()).into()
}

async fn check_json(value: serde_json::Value, os: &str, arch: &str) -> UpdateInfo {
    check_with(
        "1.2.3",
        os,
        arch,
        NOW,
        "https://example.invalid/latest",
        async |url, timeout| {
            assert_eq!(url, "https://example.invalid/latest");
            assert_eq!(timeout, Duration::from_secs(15));
            Ok(response(value.to_string()))
        },
    )
    .await
}

#[tokio::test]
async fn stable_versions_and_platforms() {
    for version in ["1.2.2", "1.2.3", "1.2.3+build.2", "3.0.0-rc.1"] {
        let info = check_json(manifest(version), "windows", "x86_64").await;
        assert!(!info.available && info.asset().is_err() && info.error.is_none());
    }
    for (os, ext) in [("windows", "exe"), ("linux", "deb")] {
        let info = check_json(manifest("1.10.0"), os, "x86_64").await;
        assert!(info.asset().unwrap().url.ends_with(ext));
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            json!({
                "current":"1.2.3", "latest":"1.10.0", "available":true, "notes":"更新说明",
                "pub_date":NOW, "checked_at":NOW, "error":null
            })
        );
    }
    for (os, arch) in [("macos", "x86_64"), ("linux", "aarch64")] {
        let info = check_json(manifest("1.3.0"), os, arch).await;
        assert!(info.error.unwrap().contains("不支持自动更新"));
    }
}

#[tokio::test]
async fn reject_bad_manifest() {
    let mut value = manifest("1.3.0");
    value["platforms"]["windows-x86_64"]["url"] = json!("https://github.com/other/setup.exe");
    let mut missing = manifest("1.3.0");
    missing["platforms"]["windows-x86_64"]
        .as_object_mut()
        .unwrap()
        .remove("signature");
    let mut traversal = manifest("1.3.0");
    traversal["platforms"]["windows-x86_64"]["url"] = json!(format!("{PREFIX}%2e%2e/other"));
    for bad in [value, traversal, missing, manifest("nope"), json!(null)] {
        let info = check_json(bad, "windows", "x86_64").await;
        assert!(!info.available && info.error.is_some());
    }
    let info = check_with("1.0.0", "linux", "x86_64", NOW, MANIFEST, async |_, _| {
        Err("无法连接".into())
    })
    .await;
    assert!(!info.available);
    assert_eq!(info.error.as_deref(), Some("无法连接"));
}

#[tokio::test]
async fn only_verified_files_leave_download() {
    let tmp = tempfile::tempdir().unwrap();
    let info = check_json(manifest("1.3.0"), "linux", "x86_64").await;
    let mut asset = info.asset().unwrap().clone();
    let mut events = Vec::new();
    let verified = download_with(
        &asset,
        KEY,
        tmp.path(),
        |p| events.push(p),
        async |url, timeout| {
            assert_eq!(url, asset.url);
            assert_eq!(timeout, Duration::from_secs(600));
            Ok(response(BODY))
        },
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(verified.path()).unwrap(), BODY);
    assert_eq!(events.last().unwrap().stage, "verify");
    assert_eq!(events.last().unwrap().downloaded, 14);
    assert_eq!(events.last().unwrap().total, None);
    assert_eq!(verified.progress.stage, "install");
    assert!(events.iter().any(|p| p.stage == "download"));
    drop(verified);
    for (sig, bytes) in [
        (SIG, b"fake installeR".as_slice()),
        (WRONG_SIG, BODY),
        ("", BODY),
        ("!", BODY),
        ("YWJj", BODY),
    ] {
        asset.signature = sig.into();
        assert!(download_with(
            &asset,
            KEY,
            tmp.path(),
            |_| {},
            async |_, _| Ok(response(bytes))
        )
        .await
        .is_err());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
    let err = download_with(
        info.asset().unwrap(),
        "",
        tmp.path(),
        |_| {},
        async |_, _| panic!("空公钥不得下载"),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err, "这个版本没有内置更新公钥，不能自动更新");
    asset.signature = SIG.into();
    asset.url = "http://example.invalid/installer".into();
    assert!(download_with(
        &asset,
        KEY,
        tmp.path(),
        |_| {},
        async |_, _| panic!("不可信的地址不得下载")
    )
    .await
    .is_err());
}

#[tokio::test]
async fn reject_oversize_before_writing() {
    let mut written = Vec::new();
    let err = receive(response(BODY), 13, &mut written, |_| {})
        .await
        .unwrap_err();
    assert!(err.contains("过大"));
    assert!(written.is_empty());
    let info = check_json(json!("x".repeat(64 * 1024)), "linux", "x86_64").await;
    assert!(info.error.unwrap().contains("过大"));
    let info = check_json(manifest("1.3.0"), "windows", "x86_64").await;
    let tmp = tempfile::tempdir().unwrap();
    let err = download_with(
        info.asset().unwrap(),
        KEY,
        tmp.path(),
        |_| {},
        async |_, _| {
            Ok(http::Response::builder()
                .header("content-length", 200 * 1024 * 1024 + 1)
                .body(reqwest::Body::from(BODY))
                .unwrap()
                .into())
        },
    )
    .await
    .err()
    .unwrap();
    assert!(err.contains("过大"));
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    assert!(checked_size(200 * 1024 * 1024, 1, PACKAGE_LIMIT).is_err());
    assert!(checked_size(65535, 1, MANIFEST_LIMIT).is_ok());
    assert!(checked_size(65535, 2, MANIFEST_LIMIT).is_err());
}
