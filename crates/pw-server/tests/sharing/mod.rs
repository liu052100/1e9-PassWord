use super::*;
mod regression;
use ed25519_dalek::{Signer, SigningKey};
use pw_core::{clock::Clock, encoding::encode_b64, record::key_record_id};
use sha2::{Digest, Sha256};

const I: &str = "/v1/shares/invites";
const S: &str = "/v1/shares";
const PAGE: &str = "/v1/shared/changes?since=0";
const G: Uuid = uid(10);
const INV: Uuid = uid(20);
const M: Uuid = uid(30);
const ITEM: Uuid = uid(40);
const fn uid(n: u128) -> Uuid {
    Uuid::from_u128(0x11111111_1111_4111_8111_000000000000 + n)
}
fn v1(r: RequestBuilder) -> RequestBuilder {
    r.header("X-PW-Features", "test, share-v1 , other")
}
fn token(m: Uuid) -> String {
    encode_b64(&[m.as_bytes()[15]; 32])
}
fn member(f: &Fixture, m: Uuid, verb: &str, path: &str) -> RequestBuilder {
    f.client
        .request(verb.parse().unwrap(), format!("{}{path}", f.url))
        .bearer_auth(token(m))
}
fn management(m: Uuid) -> String {
    format!("{S}/{G}/members/{m}")
}
fn poll_path(inv: Uuid) -> String {
    format!("{S}/claims/{inv}")
}
fn record(kind: &str, g: Uuid, v: u64) -> Value {
    json!({"kind":kind,"group_id":g,"base_version":v-1,"version":v,"ciphertext":"AQID","trashed":false,"purged":false,"blob_ids":[]})
}
fn item(f: &Fixture, v: u64) -> Value {
    let mut r = record("item", G, v);
    r["gk_version"] = json!(2);
    r["updated_at"] = json!(f.clock.now());
    if v == 1 {
        r["item_key"] = json!({"base_version":0,"ciphertext":"BAUG"});
    }
    r
}
fn owner_write(f: &Fixture, id: Uuid, r: &Value) -> RequestBuilder {
    v1(f.post(&record_versions(id))).json(r)
}
fn edit(f: &Fixture, id: Uuid, r: &Value) -> RequestBuilder {
    member(f, M, "POST", &format!("/v1/shared/records/{id}/versions")).json(r)
}
async fn error(r: RequestBuilder, code: ErrorCode) -> Value {
    let e = send(r, code.http_status()).await;
    assert_eq!(e["error"]["code"], code.as_str());
    assert_eq!(
        e.get("current_version").is_some(),
        code == ErrorCode::VersionConflict
    );
    e
}
async fn enable(f: &Fixture) {
    let a = send(f.get(ACCOUNT), 200).await;
    send(v1(f.put(ACCOUNT_KEYSET)).header("X-PW-Owner-Sign","1").json(&json!({
        "base_version":1,"kdf":a["kdf"],"salt":a["salt"],"keyset":{"version":2,"ciphertext":"AQID"}
    })),200).await;
}
async fn group(f: &Fixture, g: Uuid) {
    for (id, kind) in [(key_record_id(g), "group_key"), (g, "group")] {
        let mut r = record(kind, g, 1);
        r["gk_version"] = json!(1);
        send(owner_write(f, id, &r), 200).await;
    }
}
async fn ready() -> Fixture {
    let f = Fixture::ready().await;
    enable(&f).await;
    group(&f, G).await;
    f
}
fn invite(f: &Fixture, inv: Uuid) -> RequestBuilder {
    v1(f.post(I)).json(
        &json!({"inv":inv,"account_id":Uuid::from_u128(1),"group_id":G,"role":"read",
        "expires_at":f.clock.now()+Duration::days(1),"owner_card":"AQID","share_invite":"BAUG",
        "auth_hash":encode_b64(&Sha256::digest([9;32]))}),
    )
}
async fn owned(f: &Fixture) -> Value {
    send(v1(f.get(S)), 200).await["groups"][0].clone()
}
async fn batch(f: &Fixture, n: u128) -> String {
    let rot = owned(f).await["rotation_id"].as_str().unwrap().to_owned();
    format!("{S}/{G}/rotations/{rot}/batches/{}", uid(n))
}
async fn stage(f: &Fixture, b: &str, id: Uuid, r: &Value) {
    send(v1(f.put(&format!("{b}/records/{id}"))).json(r), 200).await;
}
async fn stage_group(f: &Fixture, b: &str, k: u64) {
    stage(f, b, G, &record("group", G, k)).await;
    stage(f, b, key_record_id(G), &record("group_key", G, k)).await;
}
fn commit(f: &Fixture, b: &str) -> RequestBuilder {
    v1(f.post(&format!("{b}/commit")))
}
async fn open(f: &Fixture) {
    send(invite(f, INV), 200).await;
    let b = batch(f, 50).await;
    stage_group(f, &b, 2).await;
    send(commit(f, &b), 200).await;
}
fn claim(f: &Fixture, inv: Uuid, m: Uuid) -> Value {
    let sk = SigningKey::from_bytes(&[7; 32]);
    let pk = sk.verifying_key().to_bytes();
    let hash = Sha256::digest([m.as_bytes()[15]; 32]);
    let name = "成员";
    let a = Uuid::from_u128(1);
    let message = [
        b"1e9pw/v1/share-claim".as_slice(),
        inv.as_bytes(),
        a.as_bytes(),
        G.as_bytes(),
        &[1],
        &(f.clock.now() + Duration::days(1))
            .timestamp()
            .to_be_bytes(),
        m.as_bytes(),
        &[4; 32],
        &pk,
        &(name.len() as u32).to_be_bytes(),
        name.as_bytes(),
        &hash,
        &[5; 32],
    ]
    .concat();
    json!({"auth":encode_b64(&[9;32]),"member_id":m,"member_name":name,"member_enc":encode_b64(&[4;32]),
        "member_sign":encode_b64(&pk),"token_hash":encode_b64(&hash),"mac":encode_b64(&[5;32]),
        "signature":encode_b64(&sk.sign(&message).to_bytes())})
}
fn reveal(c: &Value) -> Value {
    json!({"member_id":c["member_id"],"signature":c["signature"],"nonce":encode_b64(&[8;32]),"owner_signature":encode_b64(&[8;64])})
}
fn grant(m: Uuid, role: &str, k: u64, v: u64) -> Value {
    let mut envelope = json!({"account_id":Uuid::from_u128(1),"member_id":m,"group_id":G,"member_name":"成员",
        "member_enc":encode_b64(&[4;32]),"member_sign":encode_b64(&SigningKey::from_bytes(&[7;32]).verifying_key().to_bytes()),
        "role":role,"version":v,"gk_version":k,"signature":encode_b64(&[2;64])});
    let mut r = json!({"gk_version":k,"base_version":v-1});
    if role != "revoked" {
        envelope["enc"] = json!(encode_b64(&[v as u8; 32]));
        envelope["ct"] = json!(encode_b64(&[3; 64]));
        r["role"] = json!(role);
    }
    r["ciphertext"] = json!(encode_b64(&serde_json::to_vec(&envelope).unwrap()));
    r
}
fn approval(f: &Fixture, m: Uuid) -> RequestBuilder {
    v1(f.post(&format!("{}/approve", management(m)))).json(&grant(m, "read", 2, 1))
}
async fn pending(f: &Fixture, inv: Uuid, m: Uuid) {
    let c = claim(f, inv, m);
    send(f.post(&format!("{I}/{inv}/claim")).json(&c), 200).await;
    send(
        v1(f.put(&format!("{I}/{inv}/reveal"))).json(&reveal(&c)),
        200,
    )
    .await;
}
async fn active(f: &Fixture) {
    open(f).await;
    pending(f, INV, M).await;
    send(approval(f, M), 200).await;
}
async fn editable(f: &Fixture) {
    send(
        v1(f.put(&format!("{}/role", management(M)))).json(&grant(M, "edit", 2, 2)),
        200,
    )
    .await;
}

#[tokio::test]
async fn device_features_and_pairing() {
    use ErrorCode::*;
    let f = Fixture::ready().await;
    let health = f.get(HEALTH).send().await.unwrap();
    assert_eq!(health.headers()["x-pw-features"], "share-v1");
    assert_eq!(
        f.get("/s").send().await.unwrap().text().await.unwrap(),
        "请复制整条链接，在 1e9-PassWord 里点『加入共享』"
    );
    let old = f.enroll().await;
    let late = f.enroll().await;
    send(
        f.post(&enrollment_approve(late.enrollment_id))
            .json(&json!({"pairing_code":late.pairing_code})),
        200,
    )
    .await;
    let other = f.enroll().await;
    send(
        f.post(&enrollment_approve(other.enrollment_id))
            .json(&json!({"pairing_code":other.pairing_code})),
        200,
    )
    .await;
    let t = send(f.poll(&other), 200).await;
    enable(&f).await;
    group(&f, G).await;
    error(v1(f.poll(&late)), ShareV1Required).await;
    error(
        v1(f.post(&enrollment_approve(old.enrollment_id)))
            .json(&json!({"pairing_code":old.pairing_code})),
        ShareV1Required,
    )
    .await;
    assert!(f.server.approve(None, old.pairing_code).await.is_err());
    error(f.post(ENROLLMENTS).json(&test_device()), ShareV1Required).await;
    let new: CreateEnrollmentResponse =
        serde_json::from_value(send(v1(f.post(ENROLLMENTS)).json(&test_device()), 200).await)
            .unwrap();
    let approve = || {
        f.post(&enrollment_approve(new.enrollment_id))
            .json(&json!({"pairing_code":new.pairing_code}))
    };
    error(approve(), ShareV1Required).await;
    send(v1(approve()), 200).await;
    error(f.poll(&new), ShareV1Required).await;
    send(v1(f.poll(&new)), 200).await;
    let outdated = error(invite(&f, INV), DevicesOutdated).await;
    assert_eq!(outdated["devices"][0]["id"], t["device_id"]);
    let get = || {
        f.client
            .get(format!("{}{ACCOUNT}", f.url))
            .bearer_auth(t["token"].as_str().unwrap())
    };
    send(v1(get()), 200).await;
    send(get().header("X-PW-Features", "share-v10"), 200).await;
    error(invite(&f, INV), DevicesOutdated).await;
    send(v1(get()), 200).await;
    send(invite(&f, INV), 200).await;
}

#[tokio::test]
async fn first_rotation_cancel_expire_and_hidden_cursor() {
    use ErrorCode::*;
    let f = ready().await;
    send(invite(&f, INV), 200).await;
    let b = batch(&f, 50).await;
    stage_group(&f, &b, 2).await;
    let mut r = item(&f, 1);
    r["gk_version"] = json!(1);
    error(owner_write(&f, ITEM, &r), GroupRotating).await;
    error(
        f.post(&record_versions(ITEM)).json(&record("item", G, 1)),
        Forbidden,
    )
    .await;
    for _ in 0..2 {
        send(v1(f.delete(&format!("{I}/{INV}"))), 200).await;
    }
    error(commit(&f, &b), RotationConflict).await;
    error(f.get(&format!("{I}/{INV}")), NotFound).await;
    send(invite(&f, uid(21)), 200).await;
    let b = batch(&f, 51).await;
    stage_group(&f, &b, 2).await;
    f.clock.advance(Duration::days(1));
    error(commit(&f, &b), RotationConflict).await;
    assert!(owned(&f).await["rotation_id"].is_null());
    let l = uid(100);
    let mut link = record("share_link", l, 1);
    link["gk_version"] = json!(0);
    send(owner_write(&f, l, &link), 200).await;
    let p = send(f.get("/v1/changes?since=2&limit=1"), 200).await;
    assert_eq!(p["changes"], json!([]));
    assert_eq!(p["next_seq"], 5);
    assert_eq!(p["more"], false);
    let p = send(v1(f.get("/v1/changes?since=0")), 200).await;
    assert_eq!(p["changes"].as_array().unwrap().len(), 5);
    send(owner_write(&f, ITEM, &r), 200).await;
    let p = send(f.get("/v1/changes?since=1&limit=1"), 200).await;
    assert_eq!(p["next_seq"], 5);
    assert_eq!(p["more"], true);
}

#[tokio::test]
async fn claim_body_auth_signature_and_ip_limits() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    let path = format!("{I}/{INV}");
    let card = f.get(&path).send().await.unwrap();
    assert_eq!(card.headers()["cache-control"], "no-store");
    assert!(card
        .json::<Value>()
        .await
        .unwrap()
        .get("auth_hash")
        .is_none());
    let request = || f.post(&format!("{path}/claim"));
    let c = claim(&f, INV, M);
    let mut body = serde_json::to_vec(&c).unwrap();
    body.resize(MAX_CLAIM_BODY, b' ');
    let mut large = body.clone();
    large.push(b' ');
    error(
        request()
            .header("content-type", "application/json")
            .body(large),
        PayloadTooLarge,
    )
    .await;
    for key in ["auth", "token_hash"] {
        let mut bad = c.clone();
        bad[key] = json!(encode_b64(&[0; 32]));
        let e = error(request().json(&bad), NotFound).await;
        assert!(!e.to_string().contains(bad[key].as_str().unwrap()));
    }
    let req = || {
        request()
            .header("content-type", "application/json")
            .body(body.clone())
    };
    let (a, b) = tokio::join!(req().send(), req().send());
    let mut statuses = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    error(request().json(&c), RateLimited).await;
    error(f.get(&path), MemberState).await;
    error(v1(f.delete(&path)), MemberState).await;
    f.clock.advance(Duration::minutes(10));
    error(request().json(&c), MemberState).await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    let digest: Vec<u8> = db
        .query_row("SELECT token_hash FROM members", [], |r| r.get(0))
        .unwrap();
    assert!(digest == Sha256::digest([30; 32]).as_slice());
}

#[tokio::test]
async fn reveal_mismatch_retries_wrong_code_and_status_retention() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    let c = claim(&f, INV, M);
    send(f.post(&format!("{I}/{INV}/claim")).json(&c), 200).await;
    let poll = || member(&f, M, "GET", &poll_path(INV));
    assert_eq!(send(poll(), 200).await["status"], "waiting_owner");
    error(approval(&f, M), MemberState).await;
    let put = |r: &Value| v1(f.put(&format!("{I}/{INV}/reveal"))).json(r);
    let mut bad = reveal(&c);
    bad["signature"] = json!(encode_b64(&[0; 64]));
    error(put(&bad), MemberState).await;
    for _ in 0..2 {
        send(put(&reveal(&c)), 200).await;
    }
    bad = reveal(&c);
    bad["nonce"] = json!(encode_b64(&[0; 32]));
    error(put(&bad), MemberState).await;
    f.clock.advance(Duration::seconds(2));
    assert_eq!(send(poll(), 200).await["status"], "pending");
    for _ in 0..5 {
        send(v1(f.post(&format!("{}/wrong-code", management(M)))), 200).await;
    }
    assert_eq!(owned(&f).await["pending"][0]["failed_attempts"], 5);
    error(approval(&f, M), MemberState).await;
    send(v1(f.post(&format!("{}/reject", management(M)))), 200).await;
    f.clock.advance(Duration::seconds(2));
    assert_eq!(send(poll(), 200).await["status"], "rejected");
    f.clock.advance(Duration::days(1));
    error(poll(), Unauthorized).await;
}

#[tokio::test]
async fn cancel_and_approval_are_serialized() {
    let f = ready().await;
    open(&f).await;
    pending(&f, INV, M).await;
    let (a, b) = tokio::join!(
        approval(&f, M).send(),
        member(&f, M, "DELETE", &poll_path(INV)).send()
    );
    let mut statuses = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    let status = send(member(&f, M, "GET", &poll_path(INV)), 200).await;
    assert_eq!(
        status["status"] == "approved",
        owned(&f).await["members"].as_array().unwrap().len() == 1
    );
}

#[tokio::test]
async fn combined_write_permissions_generation_time_and_tombstones() {
    use ErrorCode::*;
    let f = ready().await;
    let mut r = item(&f, 1);
    error(
        owner_write(&f, ITEM, &record("item", G, 1)),
        ShareStateChanged,
    )
    .await;
    let mut missing = r.clone();
    missing.as_object_mut().unwrap().remove("item_key");
    missing["gk_version"] = json!(1);
    error(owner_write(&f, ITEM, &missing), ShareStateChanged).await;
    let stale = error(owner_write(&f, ITEM, &r), GkStale).await;
    assert_eq!(stale["current_gk_version"], 1);
    active(&f).await;
    error(member(&f, M, "GET", ACCOUNT), Unauthorized).await;
    error(f.get(PAGE), Unauthorized).await;
    error(edit(&f, ITEM, &r), ShareReadOnly).await;
    editable(&f).await;
    r["group_id"] = json!(uid(90));
    error(edit(&f, ITEM, &r), Forbidden).await;
    r = item(&f, 1);
    r["purged"] = json!(true);
    error(edit(&f, ITEM, &r), Forbidden).await;
    r = item(&f, 1);
    r["updated_at"] = json!(f.clock.now() + Duration::seconds(301));
    error(edit(&f, ITEM, &r), BadRequest).await;
    r = item(&f, 1);
    r["ai_readable"] = json!(true);
    error(edit(&f, ITEM, &r), Forbidden).await;
    send(edit(&f, ITEM, &item(&f, 1)), 200).await;
    let mut trash = item(&f, 2);
    trash["trashed"] = json!(true);
    error(edit(&f, ITEM, &trash), ShareStateChanged).await;
    trash["item_key"] = json!({"base_version":1,"ciphertext":"AQID"});
    error(edit(&f, ITEM, &trash), Forbidden).await;
    trash["item_key"]["ciphertext"] = json!("BAUG");
    let seq = send(edit(&f, ITEM, &trash), 200).await["seq"].clone();
    let mut tomb = record("item", G, 3);
    tomb["purged"] = json!(true);
    tomb["trashed"] = json!(true);
    tomb["gk_version"] = json!(2);
    send(owner_write(&f, ITEM, &tomb), 200).await;
    let page = send(
        member(
            &f,
            M,
            "GET",
            &format!("/v1/shared/changes?since={seq}&limit=1"),
        ),
        200,
    )
    .await;
    assert_eq!(page["purged"], json!([ITEM, key_record_id(ITEM)]));
    error(edit(&f, ITEM, &item(&f, 1)), Forbidden).await;
}

#[tokio::test]
async fn snapshot_before_paging_blob_boundaries_and_quota() {
    use ErrorCode::*;
    let f = ready().await;
    open(&f).await;
    let [old, current, staged, private] = [uid(61), uid(62), uid(63), uid(64)];
    for b in [old, current, private] {
        send(f.upload(b), 200).await;
    }
    for (v, b) in [(1, old), (2, current)] {
        let mut r = item(&f, v);
        r["blob_ids"] = json!([b]);
        send(owner_write(&f, ITEM, &r), 200).await;
    }
    group(&f, uid(80)).await;
    pending(&f, INV, M).await;
    send(approval(&f, M), 200).await;
    let blob = |verb: &str, b| member(&f, M, verb, &format!("/v1/shared/blobs/{b}"));
    let upload = |b| {
        blob("PUT", b)
            .header("content-type", "application/octet-stream")
            .body("fake")
    };
    error(upload(staged), ShareReadOnly).await;
    editable(&f).await;
    for b in [old, private] {
        error(blob("GET", b), NotFound).await;
    }
    assert_eq!(blob("GET", current).send().await.unwrap().status(), 200);
    send(upload(staged), 200).await;
    error(blob("GET", staged), NotFound).await;
    let db = rusqlite::Connection::open(f.dir.path().join("vault.db")).unwrap();
    db.execute(
        "UPDATE blobs SET size=? WHERE id=?",
        rusqlite::params![MEMBER_STAGING_QUOTA, staged],
    )
    .unwrap();
    error(upload(uid(66)), InsufficientStorage).await;
    let mut r = item(&f, 3);
    r["blob_ids"] = json!([private]);
    error(edit(&f, ITEM, &r), NotFound).await;
    r["blob_ids"] = json!([staged]);
    error(owner_write(&f, ITEM, &r), Forbidden).await;
    let seq = send(edit(&f, ITEM, &r), 200).await["seq"].clone();
    send(upload(uid(66)), 200).await;
    let mut since = json!(0);
    let mut versions = vec![];
    let mut authors = vec![];
    loop {
        let page = send(
            member(
                &f,
                M,
                "GET",
                &format!("/v1/shared/changes?since={since}&limit=1"),
            ),
            200,
        )
        .await;
        let c = &page["changes"][0];
        assert_eq!(c["group_id"], json!(G));
        assert!(matches!(
            c["kind"].as_str().unwrap(),
            "group" | "item" | "item_key" | "group_share"
        ));
        if c["kind"] == "item" {
            versions.push(c["version"].as_u64().unwrap());
        }
        if c["kind"] == "group_share" {
            assert_eq!(c["record_id"], json!(M));
        }
        authors.extend(page["member_seqs"].as_array().unwrap().iter().cloned());
        since = page["next_seq"].clone();
        if page["more"] == false {
            break;
        }
    }
    assert_eq!(versions, [2, 3]);
    assert_eq!(authors, [seq]);
    assert!(owned(&f).await["members"][0]["last_sync_at"].is_string());
}

#[tokio::test]
async fn leave_requires_revocation_and_complete_single_batch() {
    use ErrorCode::*;
    let f = ready().await;
    active(&f).await;
    send(member(&f, M, "DELETE", &format!("{S}/me/{G}")), 200).await;
    error(member(&f, M, "GET", PAGE), Unauthorized).await;
    let b = batch(&f, 51).await;
    let other = batch(&f, 52).await;
    stage_group(&f, &b, 3).await;
    stage_group(&f, &b, 3).await;
    let mut revoke = record("group_share", G, 2);
    revoke["ciphertext"] = grant(M, "revoked", 2, 2)["ciphertext"].clone();
    stage(&f, &other, M, &revoke).await;
    let before = send(v1(f.get("/v1/changes?since=0")), 200).await;
    error(commit(&f, &b), RotationConflict).await;
    assert_eq!(before, send(v1(f.get("/v1/changes?since=0")), 200).await);
    send(v1(f.delete(&other)), 200).await;
    send(v1(f.delete(&other)), 200).await;
    error(
        v1(f.put(&format!("{other}/records/{M}"))).json(&revoke),
        RotationConflict,
    )
    .await;
    error(commit(&f, &other), RotationConflict).await;
    stage(&f, &b, M, &revoke).await;
    send(commit(&f, &b), 200).await;
    error(v1(f.delete(&other)), RotationConflict).await;
    error(commit(&f, &b), RotationConflict).await;
    let after = send(
        v1(f.get(&format!("/v1/changes?since={}", before["next_seq"]))),
        200,
    )
    .await;
    assert_eq!(after["changes"][0]["kind"], "group_share");
    assert_eq!(owned(&f).await["gk_version"], 3);
}

#[tokio::test]
async fn remove_then_emergency_revoke_replaces_rotation() {
    use ErrorCode::*;
    let f = ready().await;
    active(&f).await;
    let m = uid(31);
    send(invite(&f, uid(21)), 200).await;
    pending(&f, uid(21), m).await;
    send(approval(&f, m), 200).await;
    send(
        v1(f.delete(&management(M))).json(&grant(M, "revoked", 2, 2)),
        200,
    )
    .await;
    error(member(&f, M, "GET", PAGE), Unauthorized).await;
    assert_eq!(
        send(member(&f, m, "GET", PAGE), 200).await["rotating"],
        true
    );
    let b = batch(&f, 53).await;
    stage_group(&f, &b, 3).await;
    let list = f.cli(&["share", "ls"]);
    assert!(list.contains(&m.to_string()) && !list.contains(&token(m)));
    f.cli(&["share", "revoke", &m.to_string()]);
    error(member(&f, m, "GET", PAGE), Unauthorized).await;
    error(commit(&f, &b), RotationConflict).await;
    assert_ne!(batch(&f, 53).await, b);
}
