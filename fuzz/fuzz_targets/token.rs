//! Bearer tokens as macrofiche verifies them (`macrofiche-auth`). Two
//! ways in: the bytes as a whole token, and the bytes as a header and
//! claims that a fixed org key signs, so the claims' checks behind the
//! signature are reached. Properties: nothing panics; a token taken is
//! one the rules allow (an org's key, alive now, at most an hour ahead,
//! known scopes, a repo claim where a scope needs one); the
//! `Authorization` forms are read without panicking.
#![no_main]

use std::sync::OnceLock;

use base64::Engine as _;
use libfuzzer_sys::fuzz_target;
use macrofiche_auth::{bearer, verify, Keyring, PublicKey, Scope};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};

const NOW: i64 = 1_790_000_000;

fn key() -> &'static (EcdsaKeyPair, Keyring) {
    static K: OnceLock<(EcdsaKeyPair, Keyring)> = OnceLock::new();
    K.get_or_init(|| {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let mut ring = Keyring::default();
        ring.add("fragment-dev", vec![PublicKey { kid: Some("k1".into()), point: pair.public_key().as_ref().to_vec() }]);
        (pair, ring)
    })
}

fuzz_target!(|data: &[u8]| {
    let (pair, ring) = key();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let Some((&mode, rest)) = data.split_first() else { return };
    let token = if mode & 1 == 0 {
        let Ok(t) = std::str::from_utf8(rest) else { return };
        let _ = bearer(Some(t));
        let _ = macrofiche::smart::credentials(Some(t));
        t.to_string()
    } else {
        // header ‖ 0xff ‖ claims, signed with the org's key
        let (h, c) = match rest.iter().position(|b| *b == 0xff) {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (&br#"{"alg":"ES256","typ":"JWT","kid":"k1"}"#[..], rest),
        };
        let signed = format!("{}.{}", b64.encode(h), b64.encode(c));
        let sig = pair.sign(&ring::rand::SystemRandom::new(), signed.as_bytes()).unwrap();
        format!("{signed}.{}", b64.encode(sig.as_ref()))
    };
    if let Ok(c) = verify(ring, &token, NOW) {
        assert_eq!(c.org, "fragment-dev");
        assert!(c.exp > NOW && c.exp - NOW <= macrofiche_contract::limits::TOKEN_TTL_S_MAX);
        if c.scopes.iter().any(|s| *s != Scope::OrgRead) {
            assert!(c.repo.as_deref().is_some_and(|r| !r.is_empty()));
        }
    }
});
