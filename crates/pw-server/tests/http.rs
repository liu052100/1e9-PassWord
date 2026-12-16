use pw_core::{chrono::Duration, clock::ManualClock, rng::DeterministicRng, uuid::Uuid};
use pw_proto::api::{limits::*, paths::*, *};
use pw_server::{Config, Server};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{process::Command, sync::Arc, time::Duration as StdDuration};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[path = "sharing/mod.rs"]
mod sharing;

struct Fixture {
    url: String,
    client: Client,
    server: Server,
    clock: Arc<ManualClock>,
    token: DeviceToken,
    task: tokio::task::JoinHandle<()>,
    dir: TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn test_device() -> Value {
    json!({"name":"test device","platform":"linux"})
}

fn setup(code: &str) -> Value {
    json!({"setup_code":code, "account_id":Uuid::from_u128(1), "device":test_device(),
        "salt":"AAAAAAAAAAAAAAAAAAAAAA", "kdf":{"alg":"argon2id","m_kib":64,"t":1,"p":1},
        "keyset":{"version":1,"ciphertext":"AQID"}})
}

async fn send(req: RequestBuilder, status: u16) -> Value {
    let response = req.send().await.unwrap_or_else(|_| panic!("HTTP 请求失败"));
    assert_eq!(response.status().as_u16(), status);
    let body: Value = response.json().await.unwrap();
    if status >= 400 {
        let err: ErrorResponse = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(err.error.code.http_status(), status);
    }
    body
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with(Config::default()).await
    }

    async fn start_with(config: Config) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::from_unix(2_000_000_000));
        let server = Server::open_with(
            dir.path(),
            config,
            clock.clone(),
            DeterministicRng::from_seed_u64(42),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let serving = server.clone();
        let task = tokio::spawn(async move { serving.serve(listener).await.unwrap() });
        Self {
            url,
            client: Client::builder().no_proxy().build().unwrap(),
            server,
            clock,
            token: DeviceToken(String::new()),
            task,
            dir,
        }
    }

    async fn ready() -> Self {
        Self::ready_with(Config::default()).await
    }

    async fn ready_with(config: Config) -> Self {
        let mut f = Self::start_with(config).await;
        let code = f.server.init().await.unwrap();
        f.initialize(&code).await;
        f
    }

    async fn initialize(&mut self, code: &str) {
        let grant: SetupResponse =
            serde_json::from_value(send(self.post(SETUP).json(&setup(code)), 200).await).unwrap();
        self.token = grant.token;
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.url))
            .bearer_auth(self.token.expose())
    }
    fn post(&self, path: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.url))
            .bearer_auth(self.token.expose())
    }
    fn put(&self, path: &str) -> RequestBuilder {
        self.client
            .put(format!("{}{path}", self.url))
            .bearer_auth(self.token.expose())
    }
    fn delete(&self, path: &str) -> RequestBuilder {
        self.client
            .delete(format!("{}{path}", self.url))
            .bearer_auth(self.token.expose())
    }
    async fn enroll(&self) -> CreateEnrollmentResponse {
        serde_json::from_value(
            send(
                self.client
                    .post(format!("{}{ENROLLMENTS}", self.url))
                    .json(&test_device()),
                200,
            )
            .await,
        )
        .unwrap()
    }
    fn poll(&self, e: &CreateEnrollmentResponse) -> RequestBuilder {
        self.client
            .get(format!("{}{}", self.url, enrollment(e.enrollment_id)))
            .header(pw_proto::api::headers::POLL_SECRET, &e.poll_secret)
    }
    fn version(&self, id: Uuid, version: u64, trash: bool, ids: &[Uuid]) -> RequestBuilder {
        self.post(&record_versions(id)).json(&json!({
            "kind":"item","group_id":Uuid::from_u128(99),"base_version":version-1,
            "version":version,"ciphertext":"AQID","trashed":trash,"blob_ids":ids
        }))
    }
    /// 彻底删除：写一版墓碑。
    fn purge(&self, id: Uuid, version: u64) -> RequestBuilder {
        self.post(&record_versions(id)).json(&json!({
            "kind":"item","group_id":Uuid::from_u128(99),"base_version":version-1,
            "version":version,"ciphertext":"BwgJ","trashed":true,"blob_ids":[],"purged":true
        }))
    }
    fn upload(&self, id: Uuid) -> RequestBuilder {
        self.put(&blob(id))
            .header("Content-Type", "application/octet-stream")
            .body("fake-blob")
    }
    fn cli(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_pw-server"))
            .env("PW_SERVER_DATA_DIR", self.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }
}

#[tokio::test]
async fn setup_expires_and_is_single_use() {
    let mut f = Fixture::start().await;
    assert_eq!(send(f.get(HEALTH), 200).await["ok"], true);
    send(f.get(ACCOUNT), 401).await;
    let code = f.server.init().await.unwrap();
    f.clock.advance(Duration::seconds(SETUP_CODE_TTL_SECS));
    send(f.post(SETUP).json(&setup(&code)), 400).await;
    f.server.cleanup().await.unwrap();
    let code = f.server.init().await.unwrap();
    send(f.post(SETUP).json(&setup("wrong")), 400).await;
    f.initialize(&code).await;
    assert_eq!(
        pw_proto::b64::decode_b64(f.token.expose()).unwrap().len(),
        32
    );
    send(f.post(SETUP).json(&setup(&code)), 409).await;
    assert!(f.server.init().await.is_err());
}

#[tokio::test]
async fn keyset_compare_and_swap() {
    let f = Fixture::ready().await;
    let account = send(f.get(ACCOUNT), 200).await;
    assert!(account.get("setup_code").is_none());
    let mut update = json!({
        "base_version":1,"kdf":account["kdf"],"salt":account["salt"],
        "keyset":{"version":2,"ciphertext":"BAUG"}
    });
    send(f.put(ACCOUNT_KEYSET).json(&update), 200).await;
    assert_eq!(
        send(f.put(ACCOUNT_KEYSET).json(&update), 409).await["current_version"],
        2
    );
    update["base_version"] = json!(2);
    send(f.put(ACCOUNT_KEYSET).json(&update), 409).await;
    assert_eq!(send(f.get(ACCOUNT), 200).await["keyset"], update["keyset"]);
}

#[tokio::test]
async fn pairing_one_time_grant_and_revocation() {
    let f = Fixture::ready().await;
    let e = f.enroll().await;
    assert!(e.pairing_code.len() == 6 && e.pairing_code.bytes().all(|b| b.is_ascii_digit()));
    let pending = send(f.get(ENROLLMENTS), 200).await;
    assert_eq!(pending["enrollments"][0]["id"], json!(e.enrollment_id));
    assert!(pending["enrollments"][0].get("pairing_code").is_none());
    let poll_with = |secret: &str| {
        f.client
            .get(format!("{}{}", f.url, enrollment(e.enrollment_id)))
            .header(pw_proto::api::headers::POLL_SECRET, secret)
    };
    send(poll_with("wrong"), 404).await;
    // 旧写法（凭据放查询串）不再被接受。
    send(
        f.client.get(format!(
            "{}{}?poll_secret={}",
            f.url,
            enrollment(e.enrollment_id),
            e.poll_secret
        )),
        400,
    )
    .await;
    let approve = || f.post(&enrollment_approve(e.enrollment_id));
    let wrong = if e.pairing_code == "000000" {
        "000001"
    } else {
        "000000"
    };
    send(approve().json(&json!({"pairing_code":wrong})), 400).await;
    assert_eq!(send(f.poll(&e), 200).await["status"], "pending");
    send(approve().json(&json!({"pairing_code":e.pairing_code})), 200).await;
    let head = f
        .client
        .head(f.poll(&e).build().unwrap().url().clone())
        .send()
        .await;
    assert!(head
        .unwrap_or_else(|_| panic!("HEAD 请求失败"))
        .status()
        .is_client_error());
    let (a, b) = tokio::join!(send(f.poll(&e), 200), send(f.poll(&e), 200));
    assert!(a.get("token").is_some() ^ b.get("token").is_some());
    let grant: TokenGrant =
        serde_json::from_value(if a.get("token").is_some() { a } else { b }).unwrap();
    let list = || {
        f.client
            .get(format!("{}{DEVICES}", f.url))
            .bearer_auth(grant.token.expose())
    };
    let devices: ListDevicesResponse = serde_json::from_value(send(list(), 200).await).unwrap();
    assert_eq!(devices.devices.len(), 2);
    assert!(devices
        .devices
        .iter()
        .any(|d| d.is_current && d.id == grant.device_id));
    send(f.delete(&device(grant.device_id)), 200).await;
    send(list(), 401).await;
    assert!(send(f.poll(&e), 200).await.get("token").is_none());
    assert_eq!(
        send(f.get(DEVICES), 200).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn rejection_and_expiration() {
    let f = Fixture::ready().await;
    let e = f.enroll().await;
    send(f.post(&enrollment_reject(e.enrollment_id)), 200).await;
    assert_eq!(send(f.poll(&e), 200).await["status"], "rejected");
    send(
        f.post(&enrollment_approve(e.enrollment_id))
            .json(&json!({"pairing_code":e.pairing_code})),
        403,
    )
    .await;
    let p = f.enroll().await;
    f.clock.advance(Duration::seconds(ENROLLMENT_TTL_SECS));
    send(f.poll(&p), 404).await;
    send(
        f.post(&enrollment_approve(p.enrollment_id))
            .json(&json!({"pairing_code":p.pairing_code})),
        404,
    )
    .await;
    f.server.cleanup().await.unwrap();
    assert_eq!(
        send(f.get(ENROLLMENTS), 200).await["enrollments"],
        json!([])
    );
}

#[tokio::test]
async fn enroll_limit_tracks_proxy_client() {
    let f = Fixture::ready().await;
    let join = |ip: &str| {
        f.post(ENROLLMENTS)
            .header("X-Forwarded-For", ip)
            .json(&test_device())
    };
    for _ in 0..ENROLLMENTS_PER_IP_PER_10_MIN {
        send(join("192.0.2.1"), 200).await;
    }
    send(join("192.0.2.1"), 429).await;
    send(join("192.0.2.2"), 200).await;
    f.clock.advance(Duration::minutes(10));
    send(join("192.0.2.1"), 200).await;
}

#[tokio::test]
async fn device_limit() {
    let f = Fixture::ready().await;
    for _ in 0..DEVICE_REQUESTS_PER_MINUTE {
        send(f.get(DEVICES), 200).await;
    }
    send(f.get(ACCOUNT), 429).await;
    f.clock.advance(Duration::minutes(1));
    send(f.get(ACCOUNT), 200).await;
}

#[tokio::test]
async fn paged_history_conflict_and_purge_cursor() {
    let f = Fixture::ready().await;
    let id = Uuid::from_u128(5);
    let (a, b) = tokio::join!(
        f.version(id, 1, false, &[]).send(),
        f.version(id, 1, false, &[]).send()
    );
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    send(f.purge(id, 2), 409).await;
    assert_eq!(
        send(f.version(id, 3, false, &[]), 409).await["current_version"],
        1
    );
    let moved = f.post(&record_versions(id)).json(&json!({
        "kind":"item","group_id":Uuid::from_u128(100),"base_version":1,
        "version":2,"ciphertext":"BAUG"
    }));
    send(moved, 200).await;
    let other = Uuid::from_u128(6);
    let last = send(f.version(other, 1, true, &[]), 200).await;
    let page = |since: u64| f.get(&format!("{CHANGES}?since={since}&limit=2"));
    let first = send(page(0), 200).await;
    assert_eq!(first["more"], true);
    assert_eq!(first["changes"][0]["version"], 1);
    assert_eq!(first["changes"][1]["version"], 2);
    assert_eq!(first["changes"][0]["group_id"], json!(Uuid::from_u128(99)));
    assert_eq!(first["changes"][1]["group_id"], json!(Uuid::from_u128(100)));
    assert_eq!(first["changes"][1]["seq"], first["next_seq"]);
    let next = send(page(first["next_seq"].as_u64().unwrap()), 200).await;
    assert_eq!(next["next_seq"], last["seq"]);
    assert_eq!(next["more"], false);
    send(f.purge(other, 2), 200).await;
    let purge = send(page(last["seq"].as_u64().unwrap()), 200).await;
    assert_eq!(purge["purged"], json!([other]));
    let tomb = &purge["changes"][0];
    assert_eq!(purge["changes"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&tomb["record_id"], &tomb["version"], &tomb["purged"]),
        (&json!(other), &json!(2), &json!(true))
    );
    assert_eq!(tomb["ciphertext"], "BwgJ");
    let seq = purge["next_seq"].as_u64().unwrap();
    assert!(seq > last["seq"].as_u64().unwrap());
    let empty = send(page(seq), 200).await;
    assert_eq!(empty["purged"], json!([]));
    assert_eq!(empty["next_seq"], seq);
    assert_eq!(send(page(0), 200).await["more"], true);
    // 墓碑之后不再接受写入，旧的第 1 版也已删除。
    send(f.version(other, 1, false, &[]), 403).await;
    send(f.version(other, 3, false, &[]), 403).await;
    send(f.purge(other, 3), 403).await;
    let all = send(f.get(&format!("{CHANGES}?since=0")), 200).await;
    let versions: Vec<_> = all["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["record_id"] == json!(other))
        .map(|c| c["version"].as_u64().unwrap())
        .collect();
    assert_eq!(versions, [2]);
}

// 墓碑版本只能是回收站里条目的下一版，不能带附件，不能用于分组或钥匙记录。
#[tokio::test]
async fn purge_version_rules() {
    let f = Fixture::ready().await;
    let id = Uuid::from_u128(50);
    send(f.purge(id, 1), 409).await;
    send(f.version(id, 1, true, &[]), 200).await;
    let bad = |patch: Value| {
        let mut body = json!({
            "kind":"item","group_id":Uuid::from_u128(99),"base_version":1,
            "version":2,"ciphertext":"BwgJ","trashed":true,"blob_ids":[],"purged":true
        });
        for (k, v) in patch.as_object().unwrap() {
            body[k] = v.clone();
        }
        f.post(&record_versions(id)).json(&body)
    };
    send(bad(json!({"kind":"group"})), 400).await;
    send(bad(json!({"trashed":false})), 400).await;
    send(bad(json!({"blob_ids":[Uuid::from_u128(1)]})), 400).await;
    send(f.purge(id, 3), 409).await;
    send(f.purge(id, 2), 200).await;

    // 分组不能进回收站；已有记录不能改 kind 冒充 item 变成墓碑
    let gid = Uuid::from_u128(51);
    let put_group = |v: u64, kind: &str, trashed: bool, purged: bool| {
        f.post(&record_versions(gid)).json(&json!({
            "kind":kind,"group_id":gid,"base_version":v-1,
            "version":v,"ciphertext":"AQID","trashed":trashed,"blob_ids":[],"purged":purged
        }))
    };
    send(put_group(1, "group", true, false), 400).await;
    send(put_group(1, "group_key", true, false), 400).await;
    send(put_group(1, "group", false, false), 200).await;
    send(put_group(2, "item", true, false), 400).await;
}

// 条目变墓碑时，条目钥匙记录跟着变墓碑（先条目后钥匙）；只有钥匙到期不动。
#[tokio::test]
async fn item_key_is_buried_with_its_item() {
    let f = Fixture::ready().await;
    let key = |id: Uuid, v: u64, trash: bool| {
        f.post(&record_versions(pw_core::record::key_record_id(id)))
            .json(&json!({
                "kind":"item_key","group_id":Uuid::from_u128(99),"base_version":v-1,
                "version":v,"ciphertext":"AQID","trashed":trash
            }))
    };
    let [manual, auto, lone] = [60, 61, 62].map(Uuid::from_u128);
    for id in [manual, auto, lone] {
        send(f.version(id, 1, false, &[]), 200).await;
        send(key(id, 1, false), 200).await;
    }
    send(f.version(manual, 2, true, &[]), 200).await;
    send(key(manual, 2, true), 200).await;
    send(f.version(auto, 2, true, &[]), 200).await;
    send(key(auto, 2, true), 200).await;
    send(key(lone, 2, true), 200).await;
    let before = send(f.get(&format!("{CHANGES}?since=0")), 200).await["next_seq"]
        .as_u64()
        .unwrap();
    send(f.purge(manual, 3), 200).await;
    f.clock.advance(Duration::days(31));
    f.server.cleanup().await.unwrap();
    let page = send(f.get(&format!("{CHANGES}?since={before}")), 200).await;
    let got: Vec<_> = page["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["record_id"].as_str().unwrap().to_string(),
                c["version"].as_u64().unwrap(),
                c["purged"].as_bool().unwrap(),
            )
        })
        .collect();
    let k = |id: Uuid| pw_core::record::key_record_id(id).to_string();
    assert_eq!(
        got,
        [
            (manual.to_string(), 3, true),
            (k(manual), 2, true),
            (auto.to_string(), 2, true),
            (k(auto), 2, true),
        ]
    );
    assert_eq!(
        page["purged"],
        json!([
            manual,
            pw_core::record::key_record_id(manual),
            auto,
            pw_core::record::key_record_id(auto)
        ])
    );
    send(key(manual, 3, false), 403).await;
    send(key(lone, 3, false), 200).await;

    // 分页时条目墓碑和它的钥匙墓碑不会被拆开（这一页因此多一条）。
    let first = send(f.get(&format!("{CHANGES}?since={before}&limit=1")), 200).await;
    assert_eq!(first["changes"].as_array().unwrap().len(), 2);
    assert_eq!(first["more"], true);
    let rest = send(
        f.get(&format!("{CHANGES}?since={}&limit=2", first["next_seq"])),
        200,
    )
    .await;
    assert_eq!(rest["changes"].as_array().unwrap().len(), 2);
    assert_eq!(rest["more"], true, "后面还有钥匙记录的新版本");
}

fn changes_since(f: &Fixture, seq: &Value) -> RequestBuilder {
    f.get(&format!("{CHANGES}?since={seq}"))
}

#[tokio::test]
async fn immutable_blobs_and_timed_cleanup() {
    let f = Fixture::ready().await;
    let [private, shared, orphan, deleted, kept] = [11, 12, 13, 14, 15].map(Uuid::from_u128);
    for id in [private, shared, orphan] {
        send(f.upload(id), 200).await;
    }
    send(f.upload(shared).body("replacement"), 409).await;
    let download = || f.get(&blob(shared)).send();
    assert_eq!(
        download().await.unwrap().bytes().await.unwrap(),
        "fake-blob"
    );
    send(f.version(deleted, 1, false, &[private, shared]), 200).await;
    send(f.version(deleted, 2, true, &[]), 200).await;
    send(f.version(kept, 1, true, &[shared]), 200).await;
    send(f.version(kept, 2, false, &[]), 200).await;
    f.clock.advance(Duration::days(1) + Duration::seconds(1));
    f.server.cleanup().await.unwrap();
    send(f.get(&blob(orphan)), 404).await;
    assert!(f
        .dir
        .path()
        .join("blobs")
        .join(private.to_string())
        .exists());
    f.clock.advance(Duration::days(29) - Duration::seconds(2));
    f.server.cleanup().await.unwrap();
    let changes = || f.get(&format!("{CHANGES}?since=0"));
    assert_eq!(
        send(changes(), 200).await["changes"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    // 满 30 天后再多等一天（容忍设备时钟偏差）才清理。
    f.clock.advance(Duration::seconds(1));
    f.server.cleanup().await.unwrap();
    assert_eq!(send(changes(), 200).await["purged"], json!([]));
    f.clock.advance(Duration::days(1));
    f.server.cleanup().await.unwrap();
    let after = send(changes(), 200).await;
    assert_eq!(after["purged"], json!([deleted]));
    // 被删的条目只剩最后一版作墓碑，不再引用附件。
    let changes = after["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    let tomb = changes.last().unwrap();
    assert_eq!(
        (
            &tomb["record_id"],
            &tomb["version"],
            &tomb["purged"],
            &tomb["trashed"]
        ),
        (&json!(deleted), &json!(2), &json!(true), &json!(true))
    );
    assert_eq!(tomb["blob_ids"], json!([]));
    // 墓碑不会被再次清理。
    let seq = after["next_seq"].clone();
    f.clock.advance(Duration::days(40));
    f.server.cleanup().await.unwrap();
    assert_eq!(
        send(changes_since(&f, &seq), 200).await["changes"],
        json!([])
    );
    send(f.get(&blob(private)), 404).await;
    assert!(!f
        .dir
        .path()
        .join("blobs")
        .join(private.to_string())
        .exists());
    assert_eq!(download().await.unwrap().status(), 200);
}

#[tokio::test]
async fn operator_cli_shares_live_database() {
    let mut f = Fixture::start().await;
    f.clock.set(pw_core::chrono::Utc::now());
    let code = f.cli(&["init"]);
    f.initialize(code.trim()).await;
    let e = f.enroll().await;
    f.cli(&["device", "approve", &e.pairing_code]);
    let result = send(f.poll(&e), 200).await;
    let id = result["device_id"].as_str().unwrap();
    assert!(f.cli(&["device", "ls"]).contains(id));
    f.cli(&["device", "revoke", id]);
    assert!(!f.cli(&["device", "ls"]).contains(id));
    assert!(f.cli(&["stats"]).contains("records"));
}

#[tokio::test]
async fn errors_and_storage_do_not_leak_credentials() {
    use sha2::{Digest, Sha256};
    let f = Fixture::ready().await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    let stored: [u8; 32] = db
        .query_row("SELECT digest FROM devices", [], |row| row.get(0))
        .unwrap();
    assert!(stored == <[u8; 32]>::from(Sha256::digest(f.token.expose())));
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let err = send(f.get(&format!("{CHANGES}?since=private-marker")), 400).await;
    assert!(!err.to_string().contains("private-marker"));
    send(
        f.version(Uuid::from_u128(8), 1, false, &[Uuid::from_u128(44)]),
        404,
    )
    .await;
    send(f.version(Uuid::from_u128(8), 1, false, &[]), 200).await;
}

#[tokio::test]
async fn oversized_blob_rejected_before_reading_body() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = Fixture::ready().await;
    let host = f.url.strip_prefix("http://").unwrap();
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    let header=format!("PUT {} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        blob(Uuid::from_u128(1)),f.token.expose(),MAX_BLOB_UPLOAD+1);
    socket.write_all(header.as_bytes()).await.unwrap();
    let mut response = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        socket.read_to_string(&mut response),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(response.starts_with("HTTP/1.1 413") && response.contains("payload_too_large"));
}

// 评审补充：每个需要令牌的接口，不带令牌或带错令牌都是 401，且不会被路由合并漏掉。
#[tokio::test]
async fn protected_routes_require_token() {
    let f = Fixture::ready().await;
    let id = Uuid::from_u128(7);
    let routes = [
        ("GET", ENROLLMENTS.to_string()),
        ("POST", enrollment_approve(id)),
        ("POST", enrollment_reject(id)),
        ("GET", DEVICES.to_string()),
        ("DELETE", device(id)),
        ("GET", ACCOUNT.to_string()),
        ("PUT", ACCOUNT_KEYSET.to_string()),
        ("POST", record_versions(id)),
        ("GET", format!("{CHANGES}?since=0")),
        ("PUT", blob(id)),
        ("GET", blob(id)),
    ];
    for (method, path) in routes {
        let url = format!("{}{path}", f.url);
        let method = method.parse().unwrap();
        for auth in [None, Some("Bearer AAAA"), Some("Basic AAAA")] {
            let mut req = f.client.request(reqwest::Method::clone(&method), &url);
            if let Some(value) = auth {
                req = req.header("Authorization", value);
            }
            send(req, 401).await;
        }
    }
}

// 评审补充：IPv6 同一 /64 共用一个计数；同时待批准的加入请求有全局上限。
#[tokio::test]
async fn enrollment_flood_is_bounded() {
    let f = Fixture::ready().await;
    let join = |ip: String| {
        f.client
            .post(format!("{}{ENROLLMENTS}", f.url))
            .header("X-Forwarded-For", ip)
            .json(&test_device())
    };
    for i in 0..ENROLLMENTS_PER_IP_PER_10_MIN {
        send(join(format!("2001:db8:0:1::{:x}", i + 1)), 200).await;
    }
    send(join("2001:db8:0:1:ffff::1".into()), 429).await;
    let mut created = ENROLLMENTS_PER_IP_PER_10_MIN;
    let mut net = 2;
    while created < pw_server::MAX_PENDING_ENROLLMENTS {
        send(join(format!("2001:db8:0:{net:x}::1")), 200).await;
        created += 1;
        net += 1;
    }
    send(join("192.0.2.200".into()), 429).await;
    let pending = send(f.get(ENROLLMENTS), 200).await;
    assert_eq!(
        pending["enrollments"].as_array().unwrap().len(),
        pw_server::MAX_PENDING_ENROLLMENTS as usize
    );
    f.clock.advance(Duration::seconds(ENROLLMENT_TTL_SECS));
    send(join("192.0.2.201".into()), 200).await;
}

// 评审补充：limit 的边界与 JSON 请求体上限。
#[tokio::test]
async fn changes_limit_and_json_body_limit() {
    let f = Fixture::ready().await;
    send(f.get(&format!("{CHANGES}?since=0&limit=0")), 400).await;
    let id = Uuid::from_u128(9);
    for v in 1..=(MAX_CHANGES_LIMIT as u64 + 1) {
        if v % 500 == 0 {
            f.clock.advance(Duration::minutes(1));
        }
        send(f.version(id, v, false, &[]), 200).await;
    }
    f.clock.advance(Duration::minutes(1));
    let page = send(f.get(&format!("{CHANGES}?since=0&limit=100000")), 200).await;
    assert_eq!(
        page["changes"].as_array().unwrap().len(),
        MAX_CHANGES_LIMIT as usize
    );
    assert_eq!(page["more"], true);
    let page = send(f.get(&format!("{CHANGES}?since=0")), 200).await;
    assert_eq!(
        page["changes"].as_array().unwrap().len(),
        DEFAULT_CHANGES_LIMIT as usize
    );
    let big = "A".repeat(2 * 1024 * 1024);
    let req = f.post(&record_versions(Uuid::from_u128(10))).json(&json!({
        "kind":"item","group_id":Uuid::from_u128(99),"base_version":0,
        "version":1,"ciphertext":big
    }));
    send(req, 413).await;
}

// 评审补充：附件文件暂时删不掉时，彻底删除仍然成功，其他文件照常删除，下一轮补删。
#[tokio::test]
async fn purge_succeeds_when_a_blob_file_is_stuck() {
    let f = Fixture::ready().await;
    let [stuck, normal] = [21, 22].map(Uuid::from_u128);
    let [a, b] = [31, 32].map(Uuid::from_u128);
    let blobs = f.dir.path().join("blobs");
    send(f.upload(stuck), 200).await;
    send(f.upload(normal), 200).await;
    send(f.version(a, 1, false, &[stuck]), 200).await;
    send(f.version(a, 2, true, &[]), 200).await;
    send(f.version(b, 1, false, &[normal]), 200).await;
    send(f.version(b, 2, true, &[]), 200).await;
    // 目录无法用 remove_file 删除，两个平台都会报非 NotFound 的错误。
    std::fs::remove_file(blobs.join(stuck.to_string())).unwrap();
    std::fs::create_dir(blobs.join(stuck.to_string())).unwrap();
    send(f.purge(a, 3), 200).await;
    send(f.purge(a, 4), 403).await;
    send(f.get(&blob(stuck)), 404).await;
    send(f.purge(b, 3), 200).await;
    assert!(!blobs.join(normal.to_string()).exists());
    assert!(f.server.cleanup().await.is_err());
    std::fs::remove_dir(blobs.join(stuck.to_string())).unwrap();
    f.server.cleanup().await.unwrap();
    send(f.upload(stuck), 200).await;
}

// 不需要令牌的接口和令牌不对的请求，同一 IP 每分钟最多 60 次，超出 429。
#[tokio::test]
async fn anonymous_requests_are_rate_limited() {
    let f = Fixture::ready().await;
    let health = |ip: &str| {
        f.client
            .get(format!("{}{HEALTH}", f.url))
            .header("X-Forwarded-For", ip.to_string())
    };
    for _ in 0..UNAUTHENTICATED_REQUESTS_PER_IP_PER_MINUTE {
        send(health("192.0.2.10"), 200).await;
    }
    send(health("192.0.2.10"), 429).await;
    let poll = f
        .client
        .get(format!("{}{}", f.url, enrollment(Uuid::from_u128(1))))
        .header(pw_proto::api::headers::POLL_SECRET, "x")
        .header("X-Forwarded-For", "192.0.2.10");
    send(poll, 429).await;
    send(health("192.0.2.11"), 200).await;
    // 令牌不对的请求也计数。
    let bad = |ip: &str| {
        f.client
            .get(format!("{}{DEVICES}", f.url))
            .bearer_auth("not-a-token")
            .header("X-Forwarded-For", ip.to_string())
    };
    for _ in 0..UNAUTHENTICATED_REQUESTS_PER_IP_PER_MINUTE {
        send(bad("192.0.2.12"), 401).await;
    }
    send(bad("192.0.2.12"), 429).await;
    send(health("192.0.2.12"), 429).await;
    // 有效令牌不受未认证额度影响。
    send(f.get(DEVICES).header("X-Forwarded-For", "192.0.2.12"), 200).await;
    // 同一路径上的公开 POST 加了未认证限频，不能连带到需要令牌的 GET。
    send(
        f.get(ENROLLMENTS).header("X-Forwarded-For", "192.0.2.12"),
        200,
    )
    .await;
    f.clock.advance(Duration::minutes(1));
    send(health("192.0.2.10"), 200).await;
    send(health("192.0.2.12"), 200).await;
}

async fn raw(f: &Fixture, head: &str, body: &[u8], stall: StdDuration) -> (String, StdDuration) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = f.url.strip_prefix("http://").unwrap();
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    let started = std::time::Instant::now();
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    tokio::time::sleep(stall).await;
    let mut response = Vec::new();
    tokio::time::timeout(
        StdDuration::from_secs(10),
        socket.read_to_end(&mut response),
    )
    .await
    .expect("服务端没有按时断开")
    .ok();
    (String::from_utf8_lossy(&response).into(), started.elapsed())
}

// 请求头迟迟不发完时直接断开连接。
#[tokio::test]
async fn slow_headers_are_cut_off() {
    let f = Fixture::start_with(Config {
        header_read_timeout: StdDuration::from_millis(300),
        ..Config::default()
    })
    .await;
    let (_, elapsed) = raw(
        &f,
        "GET /v1/health HTTP/1.1\r\nHost: x\r\n",
        b"",
        StdDuration::ZERO,
    )
    .await;
    assert!(elapsed < StdDuration::from_secs(5));
    send(f.get(HEALTH), 200).await;
}

// 普通请求的请求体迟迟不发完时返回 408。
#[tokio::test]
async fn slow_json_body_times_out() {
    let f = Fixture::start_with(Config {
        request_timeout: StdDuration::from_millis(300),
        ..Config::default()
    })
    .await;
    let head = "POST /v1/setup HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n";
    let (response, elapsed) = raw(&f, head, b"{\"setup", StdDuration::ZERO).await;
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    assert!(response.contains("request_timeout"));
    assert!(elapsed < StdDuration::from_secs(5));
    send(f.get(HEALTH), 200).await;
}

fn blob_files(f: &Fixture) -> usize {
    std::fs::read_dir(f.dir.path().join("blobs"))
        .unwrap()
        .count()
}

// 附件上传：中途停顿太久、或整体太慢，都返回 408 并删掉临时文件。
#[tokio::test]
async fn slow_uploads_time_out() {
    let f = Fixture::ready_with(Config {
        body_idle_timeout: StdDuration::from_millis(300),
        ..Config::default()
    })
    .await;
    let id = Uuid::from_u128(1);
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\n\r\n",
        blob(id),
        f.token.expose()
    );
    let (response, _) = raw(&f, &head, b"0123456789", StdDuration::ZERO).await;
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    assert!(response.contains("request_timeout"));
    send(f.get(&blob(id)), 404).await;
    assert_eq!(blob_files(&f), 0);

    let f = Fixture::ready_with(Config {
        body_idle_timeout: StdDuration::from_secs(30),
        blob_timeout: StdDuration::from_millis(500),
        ..Config::default()
    })
    .await;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = f.url.strip_prefix("http://").unwrap();
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\n\r\n",
        blob(id),
        f.token.expose()
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    // 每 100 毫秒发一个字节，发 4 个后停：没触发空闲超时，但 500 毫秒的总时限先到。
    // 停写后再读，避免服务端关连接时我们还在写，导致连接被重置、响应丢失。
    for _ in 0..4 {
        socket.write_all(b"x").await.unwrap();
        tokio::time::sleep(StdDuration::from_millis(100)).await;
    }
    let mut response = Vec::new();
    let _ =
        tokio::time::timeout(StdDuration::from_secs(5), socket.read_to_end(&mut response)).await;
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    send(f.get(&blob(id)), 404).await;
    assert_eq!(blob_files(&f), 0);
}

// 附件总量达到上限时返回 507 insufficient_storage；彻底删除腾出空间后可以再传。
#[tokio::test]
async fn blob_quota_is_enforced() {
    let f = Fixture::ready_with(Config {
        blob_quota: 20,
        ..Config::default()
    })
    .await;
    let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
    send(f.upload(a), 200).await; // 9 字节
    send(f.upload(b), 200).await; // 18 字节
    let full = send(f.upload(c), 507).await;
    assert_eq!(full["error"]["code"], "insufficient_storage");
    // 没有 Content-Length（分块发送）时按实际收到的字节判断。
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        blob(c),
        f.token.expose()
    );
    let (response, _) = raw(
        &f,
        &head,
        b"a\r\n0123456789\r\n0\r\n\r\n",
        StdDuration::ZERO,
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 507"), "{response}");
    send(f.get(&blob(c)), 404).await;
    assert_eq!(blob_files(&f), 2);
    let record_id = Uuid::from_u128(40);
    send(f.version(record_id, 1, false, &[a]), 200).await;
    send(f.version(record_id, 2, true, &[]), 200).await;
    send(f.purge(record_id, 3), 200).await;
    send(f.upload(c), 200).await;
    assert!(f.cli(&["stats"]).contains("blob_bytes=18"));
}
