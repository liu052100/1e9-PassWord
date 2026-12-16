use pw_proto::{api::*, b64::encode_b64, local::*};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const TIME: &str = "2026-12-15T08:00:00Z";

fn wire<T: DeserializeOwned + Serialize>(value: Value) -> T {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert!(serde_json::to_value(&decoded).unwrap() == value);
    decoded
}

#[test]
fn invitations_and_grants() {
    let card = json!({"inv":ID,"account_id":ID,"group_id":ID,"role":"edit","expires_at":TIME,"owner_card":"AQ"});
    wire::<InviteCard>(card.clone());
    let mut create = card;
    create["auth_hash"] = json!(encode_b64(&[1; 32]));
    create["share_invite"] = json!("Aw");
    wire::<CreateInviteRequest>(create);
    let claim = json!({
        "member_id": ID, "member_name": "小王",
        "member_enc": encode_b64(&[1; 32]), "member_sign": encode_b64(&[2; 32]),
        "token_hash":encode_b64(&[5;32]), "mac": encode_b64(&[3; 32]), "signature": encode_b64(&[4; 64])
    });
    for field in [
        "member_enc",
        "member_sign",
        "token_hash",
        "mac",
        "signature",
    ] {
        let mut invalid = claim.clone();
        invalid[field] = json!("AQ");
        assert!(serde_json::from_value::<ShareClaim>(invalid).is_err());
    }
    let mut missing_hash = claim.clone();
    missing_hash.as_object_mut().unwrap().remove("token_hash");
    assert!(serde_json::from_value::<ShareClaim>(missing_hash).is_err());
    let mut request = claim.clone();
    request["auth"] = json!("dummy-secret");
    let decoded = wire::<ClaimInviteRequest>(request);
    assert!(!format!("{decoded:?}").contains("dummy-secret"));
    wire::<Ack>(json!({"ok":true}));
    for status in ["waiting_owner", "rejected", "cancelled", "expired"] {
        wire::<ClaimStatus>(json!({"status":status}));
    }
    let nonce = encode_b64(&[6; 32]);
    wire::<RevealClaimRequest>(
        json!({"member_id":ID,"signature":claim["signature"],"nonce":nonce,"owner_signature":encode_b64(&[7;64])}),
    );
    wire::<ClaimStatus>(
        json!({"status":"pending","nonce":nonce,"owner_signature":encode_b64(&[7;64])}),
    );
    for bad in [
        json!({"status":"pending"}),
        json!({"status":"pending","nonce":"AQ","owner_signature":encode_b64(&[7;64])}),
    ] {
        assert!(serde_json::from_value::<ClaimStatus>(bad).is_err());
    }
    assert_eq!(limits::MAX_CLAIM_BODY, 4096);
    wire::<ClaimStatus>(json!({"status":"approved","member_id":ID}));
    assert!(serde_json::from_value::<ClaimStatus>(
        json!({"status":"approved","member_id":ID,"token":"dummy-secret"})
    )
    .is_err());
    wire::<ShareRevocation>(json!({"gk_version":2,"base_version":1,"ciphertext":"AQ"}));
    assert!(
        serde_json::from_value::<ShareRevocation>(json!({"gk_version":2,"base_version":1}))
            .is_err()
    );
    assert!(serde_json::from_value::<ShareRole>(json!("revoked")).is_err());
    wire::<ShareGrant>(json!({"role":"read","gk_version":2,"base_version":1,"ciphertext":"AQ"}));
    wire::<ListSharesResponse>(
        json!({"groups":[{"group_id":ID,"gk_version":2,"rotation_id":ID,"has_invite":true,"invites":[{"inv":ID,"role":"edit","expires_at":TIME,"state":"preparing"}],"members":[
        {"member_id":ID,"member_name":"小王","role":"read","status":"active","joined_at":TIME,"last_sync_at":null,"share_version":1}
    ],"pending":[{"inv":ID,"role":"edit","expires_at":TIME,"claim":claim,"owner_card":"AQ","failed_attempts":0}]}]}),
    );
    let pending = wire::<PendingClaim>(json!({
        "inv":ID,"role":"edit","expires_at":TIME,"claim":claim,"owner_card":"AQ","failed_attempts":5,
        "reveal":{"member_id":ID,"signature":claim["signature"],"nonce":nonce,"owner_signature":encode_b64(&[7;64])}
    }));
    assert_eq!(pending.failed_attempts, 5);
    assert_eq!(pending.reveal.unwrap().signature, pending.claim.signature);
    assert!(serde_json::from_str::<ShareRole>(r#""admin""#).is_err());
}

#[test]
fn records_and_snapshot() {
    for kind in [
        "group",
        "group_key",
        "item",
        "item_key",
        "group_share",
        "share_link",
        "share_invite",
    ] {
        let record = wire::<PutVersionRequest>(
            json!({"kind":kind,"group_id":ID,"base_version":0,"version":1,
            "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[]}),
        );
        let share_kind: ShareKind = record.kind;
        assert_eq!(share_kind.as_str(), kind);
    }
    let _: pw_core::share::Role = ShareRole::Read;
    assert_eq!(ShareKind::Item, pw_core::record::RecordKind::Item);
    assert!(serde_json::from_value::<ShareKind>(json!("other")).is_err());
    assert_eq!(limits::MEMBER_STAGING_QUOTA, 512 * 1024 * 1024);
    wire::<SharedWriteRequest>(
        json!({"gk_version":2,"updated_at":TIME,"kind":"item","group_id":ID,"base_version":0,"version":1,
            "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[],"item_key":{"base_version":0,"ciphertext":"Ag"}}),
    );
    let paired = wire::<SharedWriteRequest>(
        json!({"gk_version":1,"updated_at":TIME,"kind":"item","group_id":ID,"base_version":4,"version":5,
        "ciphertext":"AQ","trashed":true,"purged":false,"blob_ids":[],"item_key":{"base_version":1,"ciphertext":"Ag"}}),
    );
    assert_eq!(paired.item_key.unwrap().base_version, 1);
    assert_eq!(paired.record.base_version, 4);
    let mut link = json!({"gk_version":0,"kind":"share_link","group_id":ID,"base_version":0,
        "version":1,"ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[]});
    wire::<SharedWriteRequest>(link.clone());
    link.as_object_mut().unwrap().remove("gk_version");
    assert!(serde_json::from_value::<SharedWriteRequest>(link).is_err());
    wire::<SharedChangesResponse>(
        json!({"joined_seq":9,"member_seqs":[10],"gk_version":2,"rotating":false,"changes":[{
        "seq":10,"record_id":ID,"kind":"item","group_id":ID,"version":2,
        "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[],"device_id":ID,"created_at":TIME
    }],"purged":[],"next_seq":10,"more":false}),
    );
    wire::<SharedChangesResponse>(
        json!({"joined_seq":9,"member_seqs":[],"gk_version":2,"rotating":false,"changes":[{
        "seq":9,"record_id":ID,"kind":"group_share","group_id":ID,"version":1,
        "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[],"device_id":ID,"created_at":TIME
    }],"purged":[],"next_seq":9,"more":false}),
    );
}

#[test]
fn local_management_is_locked_and_redacted() {
    for req in [
        json!({"type":"share_invite","group_id":ID,"role":"read","owner_name":"我","current_password":"dummy-secret"}),
        json!({"type":"share_list"}),
        json!({"type":"share_invite_cancel","group_id":ID,"inv":ID}),
        json!({"type":"share_joins"}),
        json!({"type":"share_leave","link_id":ID,"force_local":true}),
        json!({"type":"share_approve","group_id":ID,"member_id":ID,"code":"000123"}),
        json!({"type":"share_reject","group_id":ID,"member_id":ID}),
        json!({"type":"share_set_role","group_id":ID,"member_id":ID,"role":"edit"}),
        json!({"type":"share_remove","group_id":ID,"member_id":ID}),
        json!({"type":"share_join","action":"preview","url":"dummy-secret","member_name":"我"}),
        json!({"type":"share_join","action":"accept","join_id":ID}),
        json!({"type":"share_join_status","join_id":ID}),
        json!({"type":"share_join","action":"cancel","join_id":ID}),
        json!({"type":"share_rotation","group_id":ID,"rotation_id":ID,"action":"abort"}),
        json!({"type":"share_rotation","group_id":ID,"rotation_id":ID,"action":"retry"}),
        json!({"type":"share_leave","link_id":ID}),
    ] {
        let decoded = wire::<Request>(req.clone());
        assert_eq!(req["type"], decoded.name());
        assert!(!decoded.works_while_locked());
        assert!(!format!("{decoded:?}").contains("dummy-secret"));
        assert!(!format!("{decoded:?}").contains("000123"));
    }
    let link =
        wire::<Response>(json!({"type":"share_invited","url":"dummy-secret","expires_at":TIME}));
    assert!(!format!("{link:?}").contains("dummy-secret"));
    wire::<Response>(
        json!({"type":"share_list","groups":[{"group_id":ID,"rotation_id":ID,"blocked_item_id":ID,"awaiting_invites":[ID],"confirm_recipients":[],"invites":[{"inv":ID,"role":"read","expires_at":TIME,"state":"open"}],"members":[],"pending":[
        {"member_id":ID,"member_name":"我","role":"read","expires_at":TIME,"status":"reject_only"}]}],"sharing_enabled":true}),
    );
    // 旧版 agent 不带 sharing_enabled，按未启用解析，桌面退回到被拒后再要密码
    let old: ShareList = serde_json::from_value(json!({"groups":[]})).unwrap();
    assert!(!old.sharing_enabled);
    assert!(serde_json::from_value::<Request>(
        json!({"type":"share_approve","group_id":ID,"member_id":ID})
    )
    .is_err());
    assert!(serde_json::from_value::<SharePending>(json!({
        "member_id":ID,"member_name":"我","role":"read","expires_at":TIME,"status":"reject_only","code":"000123"
    }))
    .is_err());
    let mut state = json!({"type":"share_join_state","status":"preview","join_id":ID,
        "owner_name":"我","group_name":"项目","role":"edit","expires_at":TIME});
    for status in [
        "preview",
        "submitting",
        "waiting_owner",
        "failed",
        "cancelled",
        "rejected",
        "expired",
    ] {
        state["status"] = json!(status);
        wire::<Response>(state.clone());
        let mut future = state.clone();
        future["future_field"] = json!(true);
        future["code"] = json!("000123");
        let decoded: Response = serde_json::from_value(future).unwrap();
        assert!(serde_json::to_value(decoded).unwrap() == state);
    }
    state["status"] = json!("pending");
    assert!(serde_json::from_value::<Response>(state.clone()).is_err());
    state["code"] = json!("000123");
    let pending = wire::<Response>(state.clone());
    state.as_object_mut().unwrap().remove("type");
    let joins = wire::<Response>(json!({"type":"share_joins","joins":[state]}));
    assert!(!format!("{joins:?}").contains("000123"));
    assert!(!format!("{pending:?}").contains("000123"));
    wire::<Response>(
        json!({"type":"share_join_state","status":"approved","join_id":ID,
        "owner_name":"我","group_name":"项目","role":"read","link_id":ID,"expires_at":TIME}),
    );
}

#[test]
fn old_and_shared_group_views() {
    let mut group = json!({"id":ID,"name":"项目","icon":"","default_sensitivity":"normal","item_count":2,"version":4});
    assert!(wire::<GroupSummary>(group.clone()).shared_from.is_none());
    group["shared_from"] = json!({"link_id":ID,"owner_name":"小王","role":"read","rotating":false});
    wire::<Response>(json!({"type":"groups","groups":[group]}));
    let mut status = json!({"agent_version":"0.1.0","initialized":true,"locked":false});
    let old: StatusInfo = serde_json::from_value(status.clone()).unwrap();
    assert!(old.shared_groups.is_empty());
    status["shared_groups"] = json!([{"group_id":ID,"link_id":ID,"role":"read","rotating":false,"local_only":true,"last_sync_at":TIME,"error":null}]);
    let info: StatusInfo = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(info).unwrap()["shared_groups"],
        status["shared_groups"]
    );
}

#[test]
fn sharing_errors_are_not_record_versions() {
    let devices = json!([{"id":ID,"name":"旧设备","platform":"linux","created_at":TIME,"last_seen_at":null,"is_current":false}]);
    for code in [
        "group_rotating",
        "gk_stale",
        "share_state_changed",
        "member_state",
        "devices_outdated",
        "rotation_conflict",
    ] {
        let mut value = json!({"error":{"code":code,"message":""}});
        if code == "gk_stale" {
            value["current_gk_version"] = json!(3);
        }
        if code == "devices_outdated" {
            value["devices"] = devices.clone();
        }
        let err = wire::<ErrorResponse>(value);
        assert_eq!(err.error.code.http_status(), 409);
        assert!(err.current_version.is_none());
        assert_eq!(err.current_gk_version.is_some(), code == "gk_stale");
        assert_eq!(err.devices.is_empty(), code != "devices_outdated");
    }
    assert_eq!(ErrorCode::parse("share_v1_required").http_status(), 403);
    assert_eq!(ErrorCode::parse("share_read_only").http_status(), 403);
    wire::<Response>(
        json!({"type":"error","code":"devices_outdated","devices":devices,"message":""}),
    );
    for code in [
        "reunlock_required",
        "group_rotating",
        "move_incomplete",
        "rotation_blocked",
        "devices_outdated",
    ] {
        assert!(!matches!(
            LocalErrorCode::parse(code),
            LocalErrorCode::Other(_)
        ));
        wire::<Response>(json!({"type":"error","code":code,"message":""}));
    }
    for reason in ["share_read_only", "owner_required"] {
        wire::<Response>(json!({"type":"denied","reason":reason,"message":""}));
    }
}
