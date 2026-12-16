use super::*;
use serde_json::json;

// Tauri CLI 2.13.1 signer sign 同一份假文件，fixture1 带 --app-version 1.3.0。
// unversioned 与 fixture1 同钥，fixture2 用另一把测试钥匙。测试私钥均已删除。
const KEY: &str = include_str!("../tests/fixtures/test.pub");
const SIG: &str = include_str!("../tests/fixtures/fixture1.bin.sig");
const NO_VERSION: &str = include_str!("../tests/fixtures/unversioned.bin.sig");
const WRONG_SIG: &str = include_str!("../tests/fixtures/fixture2.bin.sig");
const BODY: &[u8] = b"fake installer";
const NOW: &str = "2026-12-15T00:00:00Z";

#[test]
fn repo_url_is_fixed_and_update_addresses_live_under_it() {
    assert_eq!(REPO_URL, "https://github.com/liu052100/1e9-PassWord");
    assert!(MANIFEST.starts_with(&format!("{REPO_URL}/releases/")));
    assert!(PREFIX.starts_with(&format!("{REPO_URL}/releases/")));
}

#[test]
fn built_in_public_key_is_valid_and_not_the_test_key() {
    assert!(require_public_key().is_ok());
    assert_ne!(UPDATE_PUBKEY.trim(), KEY.trim());
}

#[test]
fn progress_thresholds() {
    assert!(!report_due(256 * 1024 - 1, Duration::from_millis(99)));
    assert!(report_due(256 * 1024, Duration::ZERO));
    assert!(report_due(1, Duration::from_millis(100)));
}

#[test]
fn cleanup_only_expired_update_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    for name in ["pw-update-Abc123", "pw-update-not-ours", "other-Abc123"] {
        let dir = base.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(INSTALLER), BODY).unwrap();
    }
    let old = base.join("pw-update-Abc123");
    let changed = old.metadata().unwrap().modified().unwrap();
    let unrelated = base.join("pw-update-Def456");
    std::fs::write(&unrelated, BODY).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("other-Abc123"), base.join("pw-update-ABCxyz")).unwrap();
    cleanup(base, changed + Duration::from_secs(86400));
    assert!(old.join(INSTALLER).is_file());
    cleanup(base, changed + Duration::from_secs(86401));
    assert!(!old.exists());
    assert!(unrelated.is_file());
    assert!(base.join("pw-update-not-ours").join(INSTALLER).is_file());
    assert!(base.join("other-Abc123").join(INSTALLER).is_file());
}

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
    check_with("1.2.3", os, arch, NOW, None, async |url, timeout| {
        assert_eq!(url, MANIFEST);
        assert_eq!(timeout, Duration::from_secs(15));
        Ok(response(value.to_string()))
    })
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
async fn only_the_confirmed_release_can_be_downloaded() {
    let info = check_json(manifest("1.3.0"), "windows", "x86_64").await;
    assert!(info.confirmed_asset("1.3.0").is_ok());
    for version in ["1.2.4", "1.3.0+other", "1.4.0", "1.2.3", "2.0.0-rc.1"] {
        let changed = check_json(manifest(version), "windows", "x86_64").await;
        assert_eq!(
            changed.confirmed_asset("1.3.0").err().as_deref(),
            Some("发现的新版本已变化，请重新检查后再确认")
        );
    }
    let failed = check_json(json!(null), "windows", "x86_64").await;
    assert_eq!(failed.confirmed_asset("1.3.0").err(), failed.error);
}

#[tokio::test]
async fn reject_bad_manifest() {
    for path in ["../other", r"..\other", r"v1\..\other", "v1/../other"] {
        let mut bad = manifest("1.3.0");
        bad["platforms"]["windows-x86_64"]["url"] = json!(format!("{PREFIX}{path}"));
        assert!(
            check_json(bad, "windows", "x86_64").await.error.is_some(),
            "{path}"
        );
    }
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
    let info = check_with("1.0.0", "linux", "x86_64", NOW, None, async |_, _| {
        Err("无法连接".into())
    })
    .await;
    assert!(!info.available);
    assert_eq!(info.error.as_deref(), Some("无法连接"));
}

const MIRROR: &str = "https://vault.example.com/base///";
const MIRROR_MANIFEST: &str = "https://vault.example.com/base/updates/latest.json";
const MIRROR_PACKAGE: &str = "https://vault.example.com/base/updates/download/v1/test.deb";

#[tokio::test]
async fn fetch_both_manifests_and_use_the_mirror_only_when_github_fails() {
    for (github, mirror, expected, source) in [
        ("1.9.0", "1.10.0", "1.9.0", MANIFEST),
        ("1.10.0", "1.9.0", "1.10.0", MANIFEST),
        ("broken", "1.3.0", "1.3.0", MIRROR_MANIFEST),
        ("1.3.0", "1.3.0+build", "1.3.0", MANIFEST),
        ("1.3.0", "offline", "1.3.0", MANIFEST),
        ("offline", "1.3.0", "1.3.0", MIRROR_MANIFEST),
        ("1.3.0", "2.0.0-rc.1", "1.3.0", MANIFEST),
        ("1.3.0", "bad-url", "1.3.0", MANIFEST),
    ] {
        let started = std::cell::Cell::new(0);
        let info = check_with(
            "1.0.0",
            "linux",
            "x86_64",
            NOW,
            Some(MIRROR),
            async |url, _| {
                started.set(started.get() + 1);
                tokio::task::yield_now().await;
                assert_eq!(started.get(), 2);
                let version = match url {
                    MANIFEST => github,
                    MIRROR_MANIFEST => mirror,
                    _ => panic!("意外的清单地址"),
                };
                if version == "offline" {
                    return Err("连接失败".into());
                }
                let mut value = manifest(version);
                value["notes"] = json!(url);
                if version == "broken" {
                    value["version"] = json!("x");
                }
                if version == "bad-url" {
                    value["version"] = json!("9.0.0");
                    value["platforms"]["linux-x86_64-deb"]["url"] = json!(MIRROR_PACKAGE);
                }
                value["platforms"]["linux-x86_64-deb"]["mirror_url"] =
                    json!("https://example.invalid");
                Ok(response(value.to_string()))
            },
        )
        .await;
        assert_eq!(info.latest.as_deref(), Some(expected));
        assert_eq!(info.notes.as_deref(), Some(source));
        let asset = info.asset().unwrap();
        assert_eq!(asset.url, format!("{PREFIX}v1/test.deb"));
        assert_eq!(asset.mirror_url.as_deref(), Some(MIRROR_PACKAGE));
    }
    for mirror in [Err("镜像离线"), Ok("2.0.0-rc.1")] {
        let info = check_with(
            "1.0.0",
            "linux",
            "x86_64",
            NOW,
            Some(MIRROR),
            async |url, _| {
                if url == MANIFEST {
                    return Err("GitHub 离线".into());
                }
                Ok(response(manifest(mirror?).to_string()))
            },
        )
        .await;
        assert_eq!(info.error.as_deref(), Some("GitHub 离线"));
    }
}

#[tokio::test]
async fn ignore_invalid_mirror_roots() {
    for root in [
        "http://vault.example.com",
        "https://",
        "invalid",
        "https://vault.example.com/?a",
        "https://vault.example.com/#x",
    ] {
        let info = check_with(
            "1.0.0",
            "linux",
            "x86_64",
            NOW,
            Some(root),
            async |url, _| {
                assert_eq!(url, MANIFEST);
                Ok(response(manifest("1.3.0").to_string()))
            },
        )
        .await;
        assert!(info.asset().unwrap().mirror_url.is_none());
    }
}

#[tokio::test]
async fn download_from_mirror_and_github_at_once_and_keep_the_first_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let info = check_with(
        "1.0.0",
        "linux",
        "x86_64",
        NOW,
        Some(MIRROR),
        async |_, _| Ok(response(manifest("1.3.0").to_string())),
    )
    .await;
    // (镜像的表现, GitHub 的表现)；pending = 一直不返回，later = 稍后成功
    for (mirror, github) in [
        ("ok", "pending"),
        ("pending", "ok"),
        ("offline", "later"),
        ("404", "later"),
        ("short", "later"),
        ("tampered", "later"),
        ("later", "fail"),
        ("offline", "fail"),
        ("version", "version"),
    ] {
        let mut asset = info.asset().unwrap().clone();
        if mirror == "version" {
            asset.version = "1.4.0".into();
        }
        let calls = std::cell::RefCell::new(Vec::new());
        let mut events = Vec::new();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            download_with(
                &asset,
                KEY,
                tmp.path(),
                |p| events.push(p),
                async |url, _| {
                    calls.borrow_mut().push(url.to_owned());
                    let mode = if url == asset.url {
                        github
                    } else {
                        assert_eq!(url, MIRROR_PACKAGE);
                        mirror
                    };
                    match mode {
                        "pending" => std::future::pending().await,
                        "later" => {
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            Ok(response(BODY))
                        }
                        "fail" => Err("GitHub 不可用".into()),
                        "offline" => Err("无法连接更新服务器".into()),
                        "404" => Ok(http::Response::builder()
                            .status(404)
                            .body(reqwest::Body::from(BODY))
                            .unwrap()
                            .into()),
                        "short" => Ok(http::Response::builder()
                            .header("content-length", 15)
                            .body(reqwest::Body::from(BODY))
                            .unwrap()
                            .into()),
                        "tampered" => Ok(response("fake installeR")),
                        _ => Ok(response(BODY)),
                    }
                },
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("{mirror}/{github}: 没有等先完成的那一路"));
        assert_eq!(calls.borrow().len(), 2, "{mirror}/{github}: 两路都要发起");
        match (mirror, github) {
            ("offline", "fail") => assert_eq!(result.err().as_deref(), Some("GitHub 不可用")),
            ("version", _) => assert!(result.err().unwrap().contains("版本号")),
            _ => assert_eq!(std::fs::read(result.unwrap().path()).unwrap(), BODY),
        }
        // 只报下载进度，且不倒退
        assert!(events.iter().all(|p| p.stage == "download"));
        let downloads: Vec<_> = events.iter().map(|p| p.downloaded).collect();
        assert!(
            downloads.windows(2).all(|w| w[0] <= w[1]),
            "{mirror}/{github}"
        );
        // 输掉的那份和失败的都不留临时目录
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn signed_version_must_match_manifest_exactly() {
    let tmp = tempfile::tempdir().unwrap();
    for (version, sig, accepted) in [
        ("1.3.0", SIG, true),
        ("1.3.0", NO_VERSION, false),
        ("1.4.0", SIG, false),
        ("1.3.0+other", SIG, false),
    ] {
        let mut value = manifest(version);
        value["platforms"]["linux-x86_64-deb"]["signature"] = json!(sig);
        let info = check_json(value, "linux", "x86_64").await;
        let result = download_with(
            info.asset().unwrap(),
            KEY,
            tmp.path(),
            |_| {},
            async |_, _| Ok(response(BODY)),
        )
        .await;
        assert_eq!(result.is_ok(), accepted, "清单版本 {version}");
        drop(result);
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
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
    assert_eq!(
        events
            .iter()
            .filter(|p| p.stage == "download")
            .map(|p| p.downloaded)
            .collect::<Vec<_>>(),
        [0, 14]
    );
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
    for key in ["!", "YWJj"] {
        assert!(download_with(
            info.asset().unwrap(),
            key,
            tmp.path(),
            |_| {},
            async |_, _| panic!("公钥无效不得下载")
        )
        .await
        .is_err());
    }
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
async fn content_length_must_match_body() {
    for len in [13, 15] {
        let response = http::Response::builder()
            .header("content-length", len)
            .body(reqwest::Body::from(BODY))
            .unwrap()
            .into();
        assert!(receive(response, 100, tokio::io::sink(), |_| {})
            .await
            .is_err());
    }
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
