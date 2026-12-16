use super::*;
use crate::crypto::{open, seal, Aad, KdfParams};
use crate::encoding::encode_b64;
use crate::keys::{self, GroupKey};
use crate::model::{new_id, Group, Item, SecretString, Sensitivity};
use crate::rng::DeterministicRng;
use serde_json::{json, Value};

pub(super) fn fixture() -> (DeterministicRng, Identity, Pending, [u8; 32]) {
    let mut rng = DeterministicRng::from_seed_u64(456);
    let acct = crate::account::create_account("test", KdfParams::INSECURE_FAST_FOR_TESTS, &mut rng)
        .unwrap();
    let (_, id) = enable_sharing(&acct.info, "test", &acct.secret_key, &mut rng).unwrap();
    let nonce = invite_nonce(&mut rng);
    let context = InviteContext {
        inv: new_id(&mut rng),
        account_id: acct.info.account_id,
        group_id: new_id(&mut rng),
        role: Role::Read,
        expires_at: "2026-12-16T08:00:00Z".parse().unwrap(),
    };
    let card = Card {
        origin: "https://vault.example.com".into(),
        owner_name: "小张".into(),
        group_name: "项目".into(),
        owner_sign_pub: id.owner_sign.as_ref().unwrap().public(),
        commitment: commitment(context.inv, &nonce),
    };
    let pending = Pending {
        context,
        card,
        member_id: new_id(&mut rng),
        member_name: "小王".into(),
        keys: MemberKeys::generate(&mut rng),
        token: encode_b64(&[7; 32]).into(),
        secret: InviteSecret::generate(&mut rng),
        claimed: false,
        reveal: None,
    };
    (rng, id, pending, nonce)
}

fn claim(p: &Pending) -> Claim {
    let keys = derive_invite(&p.secret, p.context.inv).unwrap();
    sign_claim(
        &keys,
        &p.context,
        &p.keys,
        p.member_id,
        &p.member_name,
        &p.token,
    )
    .unwrap()
}

pub(super) fn grant(p: &Pending) -> Grant {
    Grant {
        context: GrantContext {
            account_id: p.context.account_id,
            group_id: p.context.group_id,
            member_id: p.member_id,
            version: 1,
        },
        recipient: claim(p).recipient,
        role: GrantRole::Active(p.context.role),
        gk_version: 2,
    }
}

#[test]
fn invite_vectors() {
    let s = InviteSecret::from_bytes(std::array::from_fn(|i| i as u8));
    let n = std::array::from_fn(|i| 32 + i as u8);
    let inv = "11111111-1111-4111-8111-111111111111".parse().unwrap();
    let keys = derive_invite(&s, inv).unwrap();
    assert_eq!(
        hex::encode(keys.auth_hash()),
        "bfa95ea0c6a4ac84b46ce32cd24f49e4ff31b97786eef72ed23d5ca0a2fa0e4f"
    );
    assert_eq!(
        hex::encode(commitment(inv, &n)),
        "c06a0f397f239318612b69251f2890acc5a324485a67bb9f12870a954849e363"
    );
    let bytes = invite::code_bytes(&s, inv, &n, &[2; 32], &[3; 32], &[1; 64]).unwrap();
    assert!(hex::encode(*bytes) == "f71fc5c8");
    assert!(invite::code_string(&bytes).expose() == "054600");
}

// 与 tests/vectors/share_v1.py 使用相同的固定假材料，期望值由 Python 独立生成。
pub(super) fn known_answers() -> (OwnerSign, Pending, Bytes32, Value) {
    let owner = OwnerSign([1; 32]);
    let nonce = std::array::from_fn(|i| 32 + i as u8);
    let context = InviteContext {
        inv: "11111111-1111-4111-8111-111111111111".parse().unwrap(),
        account_id: "22334455-6677-4899-aabb-ccddeeff0011".parse().unwrap(),
        group_id: "33445566-7788-49aa-bbcc-ddeeff001122".parse().unwrap(),
        role: Role::Edit,
        expires_at: "2026-12-16T08:00:00Z".parse().unwrap(),
    };
    let card = Card {
        origin: "https://vault.example.com".into(),
        owner_name: "小张".into(),
        group_name: "项目A".into(),
        owner_sign_pub: owner.public(),
        commitment: commitment(context.inv, &nonce),
    };
    let pending = Pending {
        context,
        card,
        member_id: "44556677-8899-4abb-8cdd-eeff00112233".parse().unwrap(),
        member_name: "小王".into(),
        keys: MemberKeys {
            enc: [2; 32],
            sign: [3; 32],
        },
        token: encode_b64(&[4; 32]).into(),
        secret: InviteSecret::from_bytes(std::array::from_fn(|i| i as u8)),
        claimed: true,
        reveal: None,
    };
    let expected = serde_json::from_str(include_str!("../../tests/vectors/share_v1.json")).unwrap();
    (owner, pending, nonce, expected)
}

#[test]
fn member_mac_and_claim_and_reveal_signatures_match_python() {
    let (owner, p, n, expected) = known_answers();
    let ctx = &p.context;
    let keys = derive_invite(&p.secret, ctx.inv).unwrap();
    let request = claim(&p);
    assert_eq!(hex::encode(request.mac), expected["member_mac"]);
    assert_eq!(hex::encode(request.signature), expected["claim_signature"]);
    let reveal = reveal_claim(&owner, &keys, ctx, &p.card, &request, &n).unwrap();
    assert_eq!(
        hex::encode(reveal.owner_signature),
        expected["owner_signature"]
    );
}

#[test]
fn card_mac_and_context_are_bound() {
    let (mut rng, _, p, _) = fixture();
    let ctx = &p.context;
    let k = derive_invite(&p.secret, ctx.inv).unwrap();
    let card = &p.card;
    let data = seal_card(&k, ctx, card, &mut rng).unwrap();
    assert_eq!(open_card(&k, ctx, &card.origin, &data).unwrap(), *card);
    assert!(open_card(&k, ctx, "https://another.example", &data).is_err());
    let other = derive_invite(&p.secret, new_id(&mut rng)).unwrap();
    assert!(open_card(&other, ctx, &card.origin, &data).is_err());
    for i in 0..5 {
        let mut c = ctx.clone();
        match i {
            0 => c.inv = new_id(&mut rng),
            1 => c.account_id = new_id(&mut rng),
            2 => c.group_id = new_id(&mut rng),
            3 => c.role = Role::Edit,
            _ => c.expires_at += chrono::Duration::seconds(1),
        }
        assert!(open_card(&k, &c, &card.origin, &data).is_err());
        assert!(verify_claim_signature(&c, &claim(&p)).is_err());
    }
    let mut altered = data.clone();
    altered[25] ^= 1;
    assert_ne!(card_hash(&altered), card_hash(&data));
    assert!(open_card(&k, ctx, &card.origin, &altered).is_err());
    let mut invalid = card.clone();
    invalid.owner_sign_pub = [0; 32];
    assert!(seal_card(&k, ctx, &invalid, &mut rng).is_err());
    for name in ["", " 中文", "a\nb", "张 ", &"好".repeat(43)] {
        invalid = card.clone();
        invalid.owner_name = name.into();
        assert!(seal_card(&k, ctx, &invalid, &mut rng).is_err());
        assert!(sign_claim(&k, ctx, &p.keys, p.member_id, name, &p.token).is_err());
    }
    let mut fractional = ctx.clone();
    fractional.expires_at += chrono::Duration::milliseconds(1);
    assert!(seal_card(&k, &fractional, card, &mut rng).is_err());
}

#[test]
fn reveal_rechecks_mac_signature_owner_and_commitment() {
    let (mut rng, id, p, n) = fixture();
    let owner = id.owner_sign.unwrap();
    let c = &p.context;
    let keys = derive_invite(&p.secret, c.inv).unwrap();
    let wrong = derive_invite(&InviteSecret::generate(&mut rng), c.inv).unwrap();
    let foreign = sign_claim(&wrong, c, &p.keys, p.member_id, &p.member_name, &p.token).unwrap();
    verify_claim_signature(c, &foreign).unwrap();
    assert!(reveal_claim(&owner, &keys, c, &p.card, &foreign, &n).is_err());
    let mut request = claim(&p);
    assert!(reveal_claim(&owner, &keys, c, &p.card, &request, &[0; 32]).is_err());
    let other = OwnerSign(random_array(&mut rng));
    assert!(reveal_claim(&other, &keys, c, &p.card, &request, &n).is_err());
    request.signature[0] ^= 1;
    assert!(reveal_claim(&owner, &keys, c, &p.card, &request, &n).is_err());
}

#[test]
fn claim_requires_signature_mac_commitment_and_matching_reveal() {
    let (mut rng, id, p, n) = fixture();
    let c = &p.context;
    let owner = id.owner_sign.unwrap();
    let k = derive_invite(&p.secret, c.inv).unwrap();
    let original = claim(&p);
    verify_claim_signature(c, &original).unwrap();
    verify_claim(&k, c, &original).unwrap();
    let reveal = reveal_claim(&owner, &k, c, &p.card, &original, &n).unwrap();
    let code =
        |card: &Card, claim: &Claim, r: &Reveal| verification_code(&p.secret, c, card, claim, r);
    let expected = code(&p.card, &original, &reveal).unwrap();
    assert_eq!(expected.len(), 6);
    assert_eq!(expected, code(&p.card, &claim(&p), &reveal).unwrap());
    let mut fake = Reveal {
        nonce: [0; 32],
        owner_signature: [0; 64],
    };
    assert!(code(&p.card, &original, &fake).is_err());
    fake.nonce = n;
    assert!(code(&p.card, &original, &fake).is_err());
    fake = reveal.clone();
    fake.nonce[0] ^= 1;
    assert!(code(&p.card, &original, &fake).is_err());
    let mut card = p.card.clone();
    card.commitment[0] ^= 1;
    assert!(code(&card, &original, &reveal).is_err());
    card = p.card.clone();
    card.owner_sign_pub = MemberKeys::generate(&mut rng).public().1;
    assert!(code(&card, &original, &reveal).is_err());
    let other = MemberKeys::generate(&mut rng);
    let replacement = sign_claim(&k, c, &other, p.member_id, &p.member_name, &p.token).unwrap();
    assert!(code(&p.card, &replacement, &reveal).is_err());
    let second = reveal_claim(&owner, &k, c, &p.card, &replacement, &n).unwrap();
    assert_ne!(expected, code(&p.card, &replacement, &second).unwrap());
    let wrong = derive_invite(&InviteSecret::generate(&mut rng), c.inv).unwrap();
    let valid_sig = sign_claim(&wrong, c, &p.keys, p.member_id, &p.member_name, &p.token).unwrap();
    verify_claim_signature(c, &valid_sig).unwrap();
    assert!(verify_claim(&k, c, &valid_sig).is_err());
    for i in 0..7 {
        let mut m = original.clone();
        match i {
            0 => m.recipient.member_id = new_id(&mut rng),
            1 => m.recipient.member_name.push('甲'),
            2 => m.recipient.member_enc = other.public().0,
            3 => m.recipient.member_sign = other.public().1,
            4 => m.token_hash[0] ^= 1,
            5 => m.mac[0] ^= 1,
            _ => m.signature[0] ^= 1,
        }
        assert!(verify_claim_signature(c, &m).is_err());
        assert!(verify_claim(&k, c, &m).is_err());
        assert!(code(&p.card, &m, &reveal).is_err());
    }
}

#[test]
fn valid_grant_must_match_the_pinned_recipient() {
    let (mut rng, id, p, _) = fixture();
    let owner = id.owner_sign.unwrap();
    let g = grant(&p);
    let gk = GroupKey::generate(&mut rng);
    let data = seal_group_share(&owner, &g, &gk, &mut rng).unwrap();
    let other = MemberKeys::generate(&mut rng).public();
    for i in 0..4 {
        let mut expected = g.recipient.clone();
        match i {
            0 => expected.member_name.push('甲'),
            1 => expected.member_id = new_id(&mut rng),
            2 => expected.member_enc = other.0,
            _ => expected.member_sign = other.1,
        }
        assert!(open_group_share(
            &owner.public(),
            &p.keys,
            &g.context,
            &expected,
            Some(Role::Read),
            &data
        )
        .is_err());
    }
}

#[test]
fn grant_checks_every_field_and_recipient_before_opening() {
    let (mut rng, id, p, _) = fixture();
    let owner = id.owner_sign.unwrap();
    let pk = owner.public();
    let g = grant(&p);
    let ctx = &g.context;
    let gk = GroupKey::generate(&mut rng);
    let data = seal_group_share(&owner, &g, &gk, &mut rng).unwrap();
    let expected = &g.recipient;
    let (verified, opened) =
        open_group_share(&pk, &p.keys, ctx, expected, Some(Role::Read), &data).unwrap();
    assert_eq!(verified, g);
    assert!(opened.as_bytes() == gk.as_bytes());
    let other = MemberKeys::generate(&mut rng);
    assert!(open_group_share(&pk, &other, ctx, expected, Some(Role::Read), &data).is_err());
    assert!(open_group_share(&pk, &p.keys, ctx, expected, Some(Role::Edit), &data).is_err());
    assert!(open_group_share(&pk, &p.keys, ctx, expected, None, &data).is_err());
    assert!(verify_group_share(&other.public().1, ctx, &data).is_err());
    let mut moved = *ctx;
    moved.group_id = new_id(&mut rng);
    assert!(verify_group_share(&pk, &moved, &data).is_err());
    let obj: Value = serde_json::from_slice(&data).unwrap();
    for field in ["member_enc", "member_sign", "enc"] {
        let mut bad = obj.clone();
        bad[field] = json!(encode_b64(&[0; 31]));
        assert!(matches!(
            verify_group_share(&pk, ctx, &serde_json::to_vec(&bad).unwrap()),
            Err(Error::KeyFormat(_))
        ));
    }
    for (field, value) in [
        ("account_id", json!(new_id(&mut rng))),
        ("group_id", json!(moved.group_id)),
        ("member_id", json!(new_id(&mut rng))),
        ("member_name", json!("另一人")),
        ("member_enc", json!(encode_b64(&other.public().0))),
        ("member_sign", json!(encode_b64(&other.public().1))),
        ("role", json!("edit")),
        ("gk_version", json!(3)),
        ("version", json!(2)),
        ("enc", json!(encode_b64(&[1; 32]))),
        ("ct", json!(encode_b64(&[1; 68]))),
        ("signature", json!(encode_b64(&[1; 64]))),
    ] {
        let mut altered = obj.clone();
        altered[field] = value;
        let mut external = *ctx;
        external.account_id = serde_json::from_value(altered["account_id"].clone()).unwrap();
        external.group_id = serde_json::from_value(altered["group_id"].clone()).unwrap();
        external.member_id = serde_json::from_value(altered["member_id"].clone()).unwrap();
        external.version = altered["version"].as_u64().unwrap();
        assert!(
            verify_group_share(&pk, &external, &serde_json::to_vec(&altered).unwrap()).is_err(),
            "{field}"
        );
    }
    let mut weak = g.clone();
    weak.recipient.member_enc = [0; 32];
    assert!(seal_group_share(&owner, &weak, &gk, &mut rng).is_err());
    assert!(sign_revocation(&owner, &g).is_err());
}

#[test]
fn grants_reject_rollback_skips_role_replay_and_resurrection() {
    let (mut rng, id, p, _) = fixture();
    let owner = id.owner_sign.unwrap();
    let gk = GroupKey::generate(&mut rng);
    let first = grant(&p);
    let mut edit = first.clone();
    edit.context.version = 2;
    edit.role = GrantRole::Active(Role::Edit);
    let mut down = edit.clone();
    down.context.version = 3;
    down.role = first.role;
    let mut rotate = down.clone();
    rotate.context.version = 4;
    rotate.gk_version += 1;
    let mut end = rotate.clone();
    end.context.version = 5;
    end.role = GrantRole::Revoked;
    let data = sign_revocation(&owner, &end).unwrap();
    assert_eq!(
        verify_group_share(&owner.public(), &end.context, &data).unwrap(),
        end
    );
    assert!(open_group_share(
        &owner.public(),
        &p.keys,
        &end.context,
        &end.recipient,
        None,
        &data
    )
    .is_err());
    assert!(seal_group_share(&owner, &end, &gk, &mut rng).is_err());
    let obj: Value = serde_json::from_slice(&data).unwrap();
    for field in ["ct", "enc"] {
        assert!(obj.get(field).is_none());
        for value in [Value::Null, json!("")] {
            let mut bad = obj.clone();
            bad[field] = value;
            assert!(verify_group_share(
                &owner.public(),
                &end.context,
                &serde_json::to_vec(&bad).unwrap()
            )
            .is_err());
        }
    }
    let list = |history: &[Grant]| {
        remaining_grants(first.context.account_id, first.context.group_id, history).map(|v| v.len())
    };
    assert_eq!(
        list(&[first.clone(), edit.clone(), down.clone(), rotate.clone()]).unwrap(),
        1
    );
    let mut history = vec![
        first.clone(),
        edit.clone(),
        down.clone(),
        rotate.clone(),
        end.clone(),
    ];
    assert_eq!(list(&history).unwrap(), 0);
    let mut resurrect = rotate.clone();
    resurrect.context.version = 6;
    history.push(resurrect);
    assert!(list(&history).is_err());
    assert!(list(&[first.clone(), down.clone()]).is_err());
    assert!(list(&[first.clone(), edit.clone(), down.clone(), edit.clone()]).is_err());
    assert!(list(&[first.clone(), edit.clone(), edit.clone()]).is_err());
    let mut swapped = edit.clone();
    swapped.recipient.member_sign = MemberKeys::generate(&mut rng).public().1;
    assert!(list(&[first.clone(), swapped]).is_err());
    let mut both = edit.clone();
    both.gk_version += 1;
    assert!(list(&[first.clone(), both]).is_err());
    let new = GroupKey::generate(&mut rng);
    let keys = std::slice::from_ref(&gk);
    check_group_key_change(&first, keys, &edit, &gk).unwrap();
    check_group_key_change(&down, keys, &rotate, &new).unwrap();
    assert!(check_group_key_change(&first, keys, &edit, &new).is_err());
    assert!(check_group_key_change(&down, keys, &rotate, &gk).is_err());
}

#[test]
fn rotation_cannot_reuse_any_earlier_generation() {
    let (mut rng, _, p, _) = fixture();
    let mut previous = grant(&p);
    previous.context.version = 3;
    previous.gk_version = 8;
    let mut next = previous.clone();
    next.context.version += 1;
    next.gk_version += 1;
    let history: [GroupKey; 3] = std::array::from_fn(|_| GroupKey::generate(&mut rng));
    let fresh = GroupKey::generate(&mut rng);
    assert!(check_group_key_change(&previous, &[], &next, &fresh).is_err());
    check_group_key_change(&previous, &history, &next, &fresh).unwrap();
    for old in &history {
        assert!(check_group_key_change(&previous, &history, &next, old).is_err());
    }
    next.gk_version = previous.gk_version;
    next.role = GrantRole::Active(Role::Edit);
    check_group_key_change(&previous, &history, &next, &history[2]).unwrap();
    assert!(check_group_key_change(&previous, &history, &next, &history[0]).is_err());
}

#[test]
fn amk_records_bind_location_and_resume_exact_claim() {
    let (mut rng, id, mut p, n) = fixture();
    let amk = &id.amk;
    let owner = id.owner_sign.unwrap();
    let a = p.context.account_id;
    let b = new_id(&mut rng);
    let join = new_id(&mut rng);
    let l = new_id(&mut rng);
    let inv = p.context.inv;
    let i = ShareInvite {
        inv,
        group_id: p.context.group_id,
        role: p.context.role,
        expires_at: p.context.expires_at,
        secret: p.secret.clone(),
        nonce: n,
        card_hash: [9; 32],
    };
    let data = seal_invite(amk, a, &i, &mut rng).unwrap();
    let restored = open_invite(amk, a, inv, &data).unwrap();
    assert!(restored.secret.as_bytes() == i.secret.as_bytes() && restored.nonce == n);
    assert!(open_invite(amk, b, inv, &data).is_err());
    assert!(open_invite(amk, a, join, &data).is_err());
    let before = claim(&p);
    let data = seal_pending(amk, b, join, &p, &mut rng).unwrap();
    assert!(open_pending(amk, a, join, &data).is_err());
    assert!(open_pending(amk, b, l, &data).is_err());
    let restored = open_pending(amk, b, join, &data).unwrap();
    assert!(!restored.claimed && restored.reveal.is_none());
    assert_eq!(claim(&restored), before);
    let keys = derive_invite(&p.secret, inv).unwrap();
    p.reveal = Some(reveal_claim(&owner, &keys, &p.context, &p.card, &before, &n).unwrap());
    assert!(seal_pending(amk, b, join, &p, &mut rng).is_err());
    p.claimed = true;
    let data = seal_pending(amk, b, join, &p, &mut rng).unwrap();
    let restored = open_pending(amk, b, join, &data).unwrap();
    let code = |v: &Pending| {
        verification_code(
            &v.secret,
            &v.context,
            &v.card,
            &claim(v),
            v.reveal.as_ref().unwrap(),
        )
        .unwrap()
    };
    assert_eq!(code(&p), code(&restored));
    let aad = Aad::raw(format!("1e9pw/v1/share-pending|{b}|{join}"));
    let pt = open(amk, &aad, &data).unwrap();
    let mut obj: Value = serde_json::from_slice(&pt).unwrap();
    assert_eq!(obj["expires_at"], "2026-12-16T08:00:00Z");
    for field in ["nonce", "owner_signature", "claimed", "member_sign_sk"] {
        let mut bad = obj.clone();
        bad.as_object_mut().unwrap().remove(field);
        let data = seal(amk, &aad, &serde_json::to_vec(&bad).unwrap(), &mut rng);
        assert!(open_pending(amk, b, join, &data).is_err());
    }
    obj["expires_at"] = json!("2026-12-16T08:00:00+00:00");
    let bad = seal(amk, &aad, &serde_json::to_vec(&obj).unwrap(), &mut rng);
    assert!(open_pending(amk, b, join, &bad).is_err());
    let active = ShareLink::Active(ActiveLink {
        origin: p.card.origin,
        account_id: a,
        group_id: p.context.group_id,
        member_id: p.member_id,
        member_name: p.member_name,
        owner_name: p.card.owner_name,
        owner_sign_pub: owner.public(),
        initial_role: p.context.role,
        joined_seq: 42,
        token: p.token,
        keys: p.keys,
    });
    let data = seal_link(amk, b, l, 1, &active, &mut rng).unwrap();
    let ShareLink::Active(link) = open_link(amk, b, l, 1, &data).unwrap() else {
        panic!()
    };
    assert_eq!(link.keys.public(), before.recipient.public());
    assert!(open_link(amk, b, join, 1, &data).is_err());
    assert!(open_link(amk, b, l, 2, &data).is_err());
    assert!(open_link(amk, a, l, 1, &data).is_err());
    assert!(seal_link(amk, b, l, 2, &active, &mut rng).is_err());
    let left = seal_link(amk, b, l, 2, &ShareLink::Left, &mut rng).unwrap();
    assert!(matches!(
        open_link(amk, b, l, 2, &left),
        Ok(ShareLink::Left)
    ));
    assert!(seal_link(amk, b, l, 1, &ShareLink::Left, &mut rng).is_err());
}

#[test]
fn rotation_preserves_content_and_separates_generations() {
    let (mut rng, id, p, _) = fixture();
    let (a, g, i) = (p.context.account_id, p.context.group_id, new_id(&mut rng));
    let group = Group::new("项目", Sensitivity::High);
    let mut item = Item::new("login", "样例", Sensitivity::High, p.context.expires_at, i);
    item.trashed = true;
    item.extra.insert("future".into(), json!(true));
    let (old, _, old_group) = rotate_group(&id.amk, a, g, 5, &group, &mut rng).unwrap();
    let (new, wrapped, new_group) = rotate_group(&id.amk, a, g, 6, &group, &mut rng).unwrap();
    let recovered = keys::unwrap_group_key(&id.amk, a, g, &wrapped).unwrap();
    assert!(keys::open_group(&recovered, a, g, 7, &new_group).unwrap() == group);
    assert!(keys::open_group(&old, a, g, 7, &new_group).is_err());
    assert!(keys::open_group(&new, a, g, 6, &old_group).is_err());
    let (w1, c1) = rotate_item(&old, a, g, i, 9, &item, &mut rng).unwrap();
    let (w2, c2) = rotate_item(&new, a, g, i, 10, &item, &mut rng).unwrap();
    let ik1 = keys::unwrap_item_key(&old, a, g, i, &w1).unwrap();
    let ik2 = keys::unwrap_item_key(&new, a, g, i, &w2).unwrap();
    assert!(keys::unwrap_item_key(&old, a, g, i, &w2).is_err());
    assert!(keys::open_item(&ik1, a, g, i, 11, &c2).is_err());
    assert!(keys::open_item(&ik2, a, g, i, 10, &c1).is_err());
    assert!(keys::open_item(&ik2, a, g, i, 11, &c2).unwrap() == item);
    assert!(rotate_group(&id.amk, a, g, u64::MAX, &group, &mut rng).is_err());
    assert!(rotate_item(&new, a, g, i, u64::MAX, &item, &mut rng).is_err());
}

#[test]
fn backup_checks_signed_grants_and_historical_key_pairs() {
    use crate::export::{ExportFile, ExportRecord, ExportVersion};
    use crate::record::{key_record_id, RecordKind as K};
    let (mut rng, _, mut p, _) = fixture();
    let fast = KdfParams::INSECURE_FAST_FOR_TESTS;
    let acct = crate::account::create_account("test", fast, &mut rng).unwrap();
    let (info, id) = enable_sharing(&acct.info, "test", &acct.secret_key, &mut rng).unwrap();
    let (a, g, i) = (info.account_id, p.context.group_id, new_id(&mut rng));
    p.context.account_id = a;
    let t = p.context.expires_at;
    let mut file = ExportFile::new(info, t, "test");
    let group = Group::new("项目", Sensitivity::High);
    let item = Item::new("login", "样例", Sensitivity::High, t, i);
    let (k1, w1, c1) = rotate_group(&id.amk, a, g, 0, &group, &mut rng).unwrap();
    let (k2, w2, c2) = rotate_group(&id.amk, a, g, 1, &group, &mut rng).unwrap();
    let (iw1, ic1) = rotate_item(&k1, a, g, i, 0, &item, &mut rng).unwrap();
    let (iw2, ic2) = rotate_item(&k2, a, g, i, 1, &item, &mut rng).unwrap();
    let signed =
        seal_group_share(id.owner_sign.as_ref().unwrap(), &grant(&p), &k2, &mut rng).unwrap();
    for (kind, record_id, versions) in [
        (K::GroupKey, key_record_id(g), vec![w1, w2]),
        (K::Group, g, vec![c1, c2]),
        (K::ItemKey, key_record_id(i), vec![iw1, iw2]),
        (K::Item, i, vec![ic1, ic2]),
        (K::GroupShare, p.member_id, vec![signed]),
    ] {
        file.records.push(ExportRecord {
            kind,
            record_id,
            group_id: g,
            trashed_at: None,
            purged: false,
            versions: versions
                .into_iter()
                .enumerate()
                .map(|(index, ct)| ExportVersion {
                    version: index as u64 + 1,
                    group_id: g,
                    ciphertext: ct.into(),
                    trashed: false,
                    device_id: None,
                    created_at: t,
                    blob_ids: vec![],
                })
                .collect(),
        });
    }
    file.seal_mac(&id.amk).unwrap();
    file.verify_restore(&id).unwrap();
    // 包装本身没有版本 AAD。旧包装仍能认证，但不能顶替现用的包装。
    for index in [0, 2] {
        let mut stale = file.clone();
        let versions = &mut stale.records[index].versions;
        versions[1].ciphertext = versions[0].ciphertext.clone();
        stale.seal_mac(&id.amk).unwrap();
        assert!(stale.verify_restore(&id).is_err());
        let mut swapped = file.clone();
        let versions = &mut swapped.records[index].versions;
        let (first, second) = versions.split_at_mut(1);
        std::mem::swap(&mut first[0].ciphertext, &mut second[0].ciphertext);
        swapped.seal_mac(&id.amk).unwrap();
        assert!(swapped.verify_restore(&id).is_err());
    }
    for index in 0..5 {
        let mut bad = file.clone();
        bad.records[index].versions[0].ciphertext.0[0] ^= 1;
        bad.seal_mac(&id.amk).unwrap();
        assert!(bad.verify_restore(&id).is_err());
    }
    file.records[4].versions[0].trashed = true;
    assert!(file.validate().is_err());
}

#[test]
fn owner_mac_matches_python_and_rejects_reencrypted_substitutions() {
    use crate::crypto::{hkdf_sha256, open_raw, seal_with_nonce};
    let (_, p, _, expected) = known_answers();
    let mut rng = DeterministicRng::from_seed_u64(7);
    let c = &p.context;
    let keys = derive_invite(&p.secret, c.inv).unwrap();
    let data = seal_card(&keys, c, &p.card, &mut rng).unwrap();
    let aad = format!(
        "1e9pw/v1/owner-card|{}|{}|{}",
        c.account_id, c.inv, c.group_id
    );
    let mut name = Zeroizing::new([0; 32]);
    hkdf_sha256(
        p.secret.as_bytes(),
        c.inv.as_bytes(),
        b"1e9pw/v1/share-invite-name",
        &mut name[..],
    )
    .unwrap();
    let pt = open_raw(&name, aad.as_bytes(), &data).unwrap();
    let card: Value = serde_json::from_slice(&pt).unwrap();
    let mac = decode_fixed::<32>(card["mac"].as_str().unwrap()).unwrap();
    assert_eq!(hex::encode(mac), expected["owner_mac"]);
    for (field, value) in [
        ("owner_name", json!("他人")),
        ("group_name", json!("其他组")),
        ("owner_sign_pub", json!(encode_b64(&p.keys.public().1))),
        ("commitment", json!(encode_b64(&[1; 32]))),
        ("mac", json!(encode_b64(&[2; 32]))),
        ("origin", json!("https://different.example.com")),
    ] {
        let mut altered = card.clone();
        altered[field] = value;
        let sealed = seal_with_nonce(
            &name,
            &random_array(&mut rng),
            aad.as_bytes(),
            &serde_json::to_vec(&altered).unwrap(),
        );
        assert!(
            open_card(&keys, c, altered["origin"].as_str().unwrap(), &sealed).is_err(),
            "{field}"
        );
    }
    let duplicate =
        String::from_utf8(pt.to_vec())
            .unwrap()
            .replacen('{', r#"{"owner_name":"小张","#, 1);
    let sealed = seal_with_nonce(
        &name,
        &random_array(&mut rng),
        aad.as_bytes(),
        duplicate.as_bytes(),
    );
    assert!(open_card(&keys, c, &p.card.origin, &sealed).is_err());
}

#[test]
fn only_byte_identical_retries_can_be_skipped() {
    let seen = Some((4, b"old".as_slice()));
    assert!(!check_share_version(seen, 4, b"old").unwrap());
    assert!(check_share_version(seen, 4, b"other").is_err());
    assert!(check_share_version(seen, 3, b"old").is_err());
    assert!(check_share_version(seen, 6, b"new").is_err());
    assert!(check_share_version(seen, 5, b"new").unwrap());
    assert!(check_share_version(None, 0, b"new").is_err());
    assert!(check_share_version(None, 6, b"snapshot").unwrap());
}

#[test]
fn rotation_reconciles_latest_verified_members_with_frozen_roster() {
    let (mut rng, _, p, _) = fixture();
    let one = grant(&p);
    let mut second = one.clone();
    second.recipient.member_id = new_id(&mut rng);
    second.context.member_id = second.recipient.member_id;
    let mut end = second.clone();
    end.context.version = 2;
    end.role = GrantRole::Revoked;
    let ctx = one.context;
    let history = [one.clone(), second.clone(), end];
    let members = [(ctx.member_id, Role::Read)];
    let check = |k, roster: &[(Uuid, Role)]| {
        rotation_recipients(ctx.account_id, ctx.group_id, k, &history, roster).map(|r| r.len())
    };
    assert_eq!(check(2, &members).unwrap(), 1);
    assert!(check(3, &members).is_err());
    assert!(check(2, &[]).is_err());
    assert!(check(2, &[(ctx.member_id, Role::Edit)]).is_err());
    assert!(check(2, &[members[0], (second.context.member_id, Role::Read)]).is_err());
    assert!(check(2, &[members[0], members[0]]).is_err());
}

#[test]
fn secrets_and_parse_errors_are_redacted() {
    let (_, id, p, n) = fixture();
    let keys = derive_invite(&p.secret, p.context.inv).unwrap();
    let i = ShareInvite {
        inv: p.context.inv,
        group_id: p.context.group_id,
        role: p.context.role,
        expires_at: p.context.expires_at,
        secret: p.secret.clone(),
        nonce: n,
        card_hash: [9; 32],
    };
    let token = SecretString::new("fake-secret-marker");
    let e = sign_claim(
        &keys,
        &p.context,
        &p.keys,
        p.member_id,
        &p.member_name,
        &token,
    )
    .unwrap_err();
    let text = format!("{p:?}{keys:?}{i:?}{id:?}{e:?}{e}");
    assert!(!text.contains(token.expose()) && !text.contains(p.token.expose()));
    for value in [
        p.secret.as_bytes(),
        &n,
        keys.auth(),
        id.amk.as_bytes(),
        &p.keys.enc,
        &p.keys.sign,
        &id.owner_sign.unwrap().0,
    ] {
        assert!(!text.contains(&encode_b64(value)) && !text.contains(&format!("{value:?}")));
    }
}
