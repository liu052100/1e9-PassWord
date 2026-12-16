use super::*;
use rand_core::{Infallible, TryCryptoRng, TryRng};

#[test]
fn grant_and_revocation_messages_match_python() {
    let (owner, p, _, expected) = super::super::tests::known_answers();
    let mut g = super::super::tests::grant(&p);
    g.gk_version = 0x0102_0304_0506_0708;
    g.context.version = 257;
    let enc: Bytes32 = std::array::from_fn(|i| i as u8);
    let ct: Vec<u8> = (32..100).collect();
    assert_eq!(
        hex::encode(g.message(&enc, &ct).unwrap()),
        expected["grant_message"]
    );
    let active: Envelope = parse_json(&g.signed(&owner, Some((enc, ct))).unwrap()).unwrap();
    assert_eq!(hex::encode(active.signature), expected["grant_signature"]);
    g.context.version += 1;
    g.role = GrantRole::Revoked;
    assert_eq!(
        hex::encode(g.message(&[], &[]).unwrap()),
        expected["revocation_message"]
    );
    let revoked: Envelope = parse_json(&sign_revocation(&owner, &g).unwrap()).unwrap();
    assert_eq!(
        hex::encode(revoked.signature),
        expected["revocation_signature"]
    );
}

// RFC 9180 A.2.1：发送接口从 ikmE 派生临时钥匙。
#[test]
fn hpke_rfc9180_a_2_1() {
    struct Once(Option<Vec<u8>>);
    impl TryRng for Once {
        type Error = Infallible;
        fn try_next_u32(&mut self) -> Result<u32, Infallible> {
            unreachable!()
        }
        fn try_next_u64(&mut self) -> Result<u64, Infallible> {
            unreachable!()
        }
        fn try_fill_bytes(&mut self, buf: &mut [u8]) -> Result<(), Infallible> {
            buf.copy_from_slice(&self.0.take().unwrap());
            Ok(())
        }
    }
    impl TryCryptoRng for Once {}
    let mut rng = Once(Some(
        hex::decode("909a9b35d3dc4713a5e72a4da274b55d3d3821a37e5d099e74a647db583a904b").unwrap(),
    ));
    let ikm =
        hex::decode("1ac01f181fdf9f352797655161c58b75c656a6cc2716dcb66372da835542e1df").unwrap();
    let (sk, pk) = X25519HkdfSha256::derive_keypair(&ikm);
    let info = b"Ode on a Grecian Urn";
    let aad = b"Count-0";
    let pt = b"Beauty is truth, truth beauty";
    let (enc, ct) = hpke_seal(&pk.to_bytes().into(), info, aad, pt, &mut rng).unwrap();
    assert!(rng.0.is_none());
    assert_eq!(
        hex::encode(enc),
        "1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a"
    );
    assert_eq!(hex::encode(&ct),"1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db21993c62ce81883d2dd1b51a28");
    assert!(hpke_open(&sk, &enc, info, aad, &ct).unwrap().as_slice() == pt);
    assert!(hpke_open(&sk, &[0; 32], info, aad, &ct).is_err());
}

#[test]
fn hpke_binds_every_byte_of_info_and_aad() {
    let (mut rng, _, p, _) = super::super::tests::fixture();
    let g = super::super::tests::grant(&p);
    let (info, aad) = g.hpke_context().unwrap();
    let c = &g.context;
    assert_eq!(
        info,
        format!(
            "1e9pw/v1/group-share|{}|{}|{}|2",
            c.account_id, c.group_id, c.member_id
        )
    );
    assert_eq!(
        aad,
        format!(
            "1e9pw/v1/group-share-aad|{}|{}|{}|2|1|read",
            c.account_id, c.group_id, c.member_id
        )
    );
    let (enc, ct) = hpke_seal(
        &g.recipient.member_enc,
        info.as_bytes(),
        aad.as_bytes(),
        b"test",
        &mut rng,
    )
    .unwrap();
    let sk = p.keys.private_key();
    for pos in 0..info.len() + aad.len() {
        let mut i = info.as_bytes().to_vec();
        let mut a = aad.as_bytes().to_vec();
        if pos < i.len() {
            i[pos] ^= 1;
        } else {
            a[pos - i.len()] ^= 1;
        }
        assert!(hpke_open(&sk, &enc, &i, &a, &ct).is_err());
    }
}
