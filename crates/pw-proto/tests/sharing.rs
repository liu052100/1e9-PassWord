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
        "mac": encode_b64(&[3; 32]), "signature": encode_b64(&[4; 64])
    });
    for field in ["member_enc", "member_sign", "mac", "signature"] {
        let mut invalid = claim.clone();
        invalid[field] = json!("AQ");
        assert!(serde_json::from_value::<ShareClaim>(invalid).is_err());
    }
    let mut request = claim.clone();
    request["auth"] = json!("dummy-secret");
    let decoded = wire::<ClaimInviteRequest>(request);
    assert!(!format!("{decoded:?}").contains("dummy-secret"));
    wire::<ClaimInviteResponse>(json!({"poll_secret":"dummy-secret"}));
    for status in ["pending", "rejected"] {
        wire::<ClaimStatus>(json!({"status":status}));
    }
    for result in [
        json!({"status":"approved","member_id":ID,"token":"dummy-secret"}),
        json!({"status":"approved","member_id":ID}),
    ] {
        let decoded = wire::<ClaimStatus>(result);
        assert!(!format!("{decoded:?}").contains("dummy-secret"));
    }
    wire::<ShareGrant>(json!({"role":"read","gk_version":2,"base_version":1,"ciphertext":"AQ"}));
    wire::<ListSharesResponse>(
        json!({"groups":[{"group_id":ID,"gk_version":1,"rotation_id":ID,"members":[
        {"member_id":ID,"member_name":"小王","role":"read","status":"active","joined_at":TIME,"last_sync_at":null,"share_version":1}
    ],"pending":[{"inv":ID,"role":"edit","expires_at":TIME,"claim":claim}]}]}),
    );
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
        wire::<PutVersionRequest<ShareKind>>(
            json!({"kind":kind,"group_id":ID,"base_version":0,"version":1,
            "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[]}),
        );
    }
    wire::<SharedWriteRequest>(
        json!({"gk_version":1,"kind":"item","group_id":ID,"base_version":0,"version":1,
            "ciphertext":"AQ","trashed":false,"purged":false,"blob_ids":[],"item_key":{"base_version":0,"ciphertext":"Ag"}}),
    );
    wire::<SharedChangesResponse>(
        json!({"joined_seq":9,"gk_version":1,"rotating":false,"changes":[{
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
        json!({"type":"share_approve","group_id":ID,"member_id":ID,"code":"000123"}),
        json!({"type":"share_reject","group_id":ID,"member_id":ID}),
        json!({"type":"share_set_role","group_id":ID,"member_id":ID,"role":"edit"}),
        json!({"type":"share_remove","group_id":ID,"member_id":ID}),
        json!({"type":"share_join","action":"preview","url":"dummy-secret","member_name":"我"}),
        json!({"type":"share_join","action":"accept","join_id":ID}),
        json!({"type":"share_join_status","join_id":ID}),
        json!({"type":"share_leave","link_id":ID}),
    ] {
        let decoded = wire::<Request>(req.clone());
        assert_eq!(req["type"], decoded.name());
        assert!(!decoded.works_while_locked());
        assert!(!format!("{decoded:?}").contains("dummy-secret"));
    }
    let link =
        wire::<Response>(json!({"type":"share_invited","url":"dummy-secret","expires_at":TIME}));
    assert!(!format!("{link:?}").contains("dummy-secret"));
    wire::<Response>(
        json!({"type":"share_list","groups":[{"group_id":ID,"rotating":false,"members":[],"pending":[
        {"member_id":ID,"member_name":"我","role":"read","expires_at":TIME,"code":"000123"}]}]}),
    );
    wire::<Response>(
        json!({"type":"share_join_state","status":"preview","join_id":ID,
        "owner_name":"我","group_name":"项目","role":"edit","code":"000123","expires_at":TIME}),
    );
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
    status["shared_groups"] = json!([{"group_id":ID,"link_id":ID,"role":"read","rotating":false,"last_sync_at":TIME,"error":null}]);
    let info: StatusInfo = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(info).unwrap()["shared_groups"],
        status["shared_groups"]
    );
}
