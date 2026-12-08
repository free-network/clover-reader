//! Sealing (DESIGN.md §5), after freewiki's private sites. Callers pass
//! randomness in (vault keys, ephemeral keys, nonces): this has no RNG.
//!
//! - A private collection's payload is `vault id 8 ‖ nonce 24 ‖ ciphertext`,
//!   XChaCha20-Poly1305 under `derive_key("clover-reader v1 collection key", V ‖ cid)`,
//!   with `params ‖ version BE ‖ visibility ‖ vault id` as associated data.
//! - A vault key is wrapped to a device's app key: X25519 between the app
//!   key's Montgomery form and a fresh ephemeral key, then XChaCha20-Poly1305
//!   under a BLAKE3-derived key.

use std::collections::BTreeMap;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ed25519_dalek::{SigningKey, VerifyingKey};

use crate::collection::PRIVATE;
use crate::devices::{Body, VaultId};
use crate::Key;

/// Vault id → vault key, as one device holds them.
pub type Keyring = BTreeMap<VaultId, [u8; 32]>;

pub fn vault_id(v: &[u8; 32]) -> VaultId {
    blake3::derive_key("clover-reader v1 vault id", v)[..8].try_into().expect("8 of 32")
}

fn aead(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

fn collection_key(v: &[u8; 32], cid: &[u8]) -> [u8; 32] {
    blake3::derive_key("clover-reader v1 collection key", &[v.as_slice(), cid].concat())
}

fn aad(params: &[u8], version: u64, id: &VaultId) -> Vec<u8> {
    [params, &version.to_be_bytes(), &[PRIVATE], id].concat()
}

/// Seals a collection payload for version `version` of the contract `params` (cid `cid`).
pub fn seal(params: &[u8], cid: &[u8], version: u64, v: &[u8; 32], nonce: [u8; 24], plain: &[u8]) -> Vec<u8> {
    let id = vault_id(v);
    let ct = aead(&collection_key(v, cid))
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad: &aad(params, version, &id) })
        .expect("XChaCha20-Poly1305 seals any length");
    [id.as_slice(), &nonce, &ct].concat()
}

/// Opens what [`seal`] made, if `ring` holds its vault key.
pub fn open(params: &[u8], cid: &[u8], version: u64, ring: &Keyring, sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() < 8 + 24 + 16 {
        return Err("sealed payload too short".into());
    }
    let id: VaultId = sealed[..8].try_into().expect("8 bytes");
    let v = ring.get(&id).ok_or("sealed under a vault key this device does not hold")?;
    aead(&collection_key(v, cid))
        .decrypt(XNonce::from_slice(&sealed[8..32]), Payload { msg: &sealed[32..], aad: &aad(params, version, &id) })
        .map_err(|_| "cannot open the payload".into())
}

fn wrap_key(shared: &MontgomeryPoint, epk: &[u8; 32], to: &Key) -> [u8; 32] {
    blake3::derive_key("clover-reader v1 vault key wrap", &[shared.as_bytes().as_slice(), epk, to].concat())
}

/// A `Wrap` record body sealing vault key `v` to app key `to`. `eph` and `nonce` are fresh.
pub fn wrap(v: &[u8; 32], to: &Key, eph: [u8; 32], nonce: [u8; 24]) -> Option<Body> {
    let their = VerifyingKey::from_bytes(to).ok()?.to_montgomery();
    let epk = MontgomeryPoint::mul_base_clamped(eph).to_bytes();
    let k = wrap_key(&their.mul_clamped(eph), &epk, to);
    let ct = aead(&k).encrypt(XNonce::from_slice(&nonce), v.as_slice()).ok()?;
    Some(Body::Wrap { to: *to, vault: vault_id(v), epk, nonce, ct })
}

/// Opens a wrap addressed to this device; checks the key against its id.
pub fn unwrap(vault: &VaultId, epk: &[u8; 32], nonce: &[u8; 24], ct: &[u8], app: &SigningKey) -> Option<[u8; 32]> {
    let me = app.verifying_key().to_bytes();
    let shared = MontgomeryPoint(*epk).mul_clamped(app.to_scalar_bytes());
    let k = wrap_key(&shared, epk, &me);
    let v: [u8; 32] = aead(&k).decrypt(XNonce::from_slice(nonce), ct).ok()?.try_into().ok()?;
    (vault_id(&v) == *vault).then_some(v)
}

/// Every vault key the devices state wraps to this device.
pub fn keyring(state: &crate::devices::State, app: &SigningKey) -> Keyring {
    state
        .wraps_to(&app.verifying_key().to_bytes())
        .iter()
        .filter_map(|(vault, epk, nonce, ct)| Some((*vault, unwrap(vault, epk, nonce, ct, app)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{Record, State};
    use crate::Params;
    use rand::rngs::OsRng;
    use rand::RngCore;

    fn rand32() -> [u8; 32] {
        let mut b = [0; 32];
        OsRng.fill_bytes(&mut b);
        b
    }

    #[test]
    fn seal_binds_contract_version_and_key() {
        let v = rand32();
        let ring = Keyring::from([(vault_id(&v), v)]);
        let s = seal(b"params", b"cid", 3, &v, [1; 24], b"hello");
        assert_eq!(open(b"params", b"cid", 3, &ring, &s).unwrap(), b"hello");
        assert!(open(b"other", b"cid", 3, &ring, &s).is_err());
        assert!(open(b"params", b"cid2", 3, &ring, &s).is_err());
        assert!(open(b"params", b"cid", 4, &ring, &s).is_err());
        assert!(open(b"params", b"cid", 3, &Keyring::new(), &s).is_err());
    }

    #[test]
    fn a_second_device_gets_the_vault_key() {
        use viso_auth::fixtures;
        let app_path = "/v1/contract/web/Clover1/";
        let persona = SigningKey::generate(&mut OsRng);
        let params = Params::new(persona.verifying_key().to_bytes(), app_path, crate::DEVICES).encode();
        let (a, b) = (SigningKey::generate(&mut OsRng), SigningKey::generate(&mut OsRng));
        let cert = |k: &SigningKey| fixtures::cert(&persona, k, app_path);
        let v = rand32();
        let mut s = State::default();
        s.insert(Record::sign(&params, Body::Device { cert: cert(&a) }, &a));
        s.insert(Record::sign(&params, Body::Vault { id: vault_id(&v), seq: 0 }, &a));
        s.insert(Record::sign(&params, wrap(&v, &a.verifying_key().to_bytes(), rand32(), [2; 24]).unwrap(), &a));
        // b joins and is wrapped to by a
        s.insert(Record::sign(&params, Body::Device { cert: cert(&b) }, &b));
        assert!(keyring(&s, &b).is_empty());
        for to in s.missing_wraps(&vault_id(&v)) {
            s.insert(Record::sign(&params, wrap(&v, &to, rand32(), [3; 24]).unwrap(), &a));
        }
        s.check(&params).unwrap();
        assert_eq!(keyring(&s, &b), Keyring::from([(vault_id(&v), v)]));
        assert_eq!(keyring(&s, &a), keyring(&s, &b));
        // a wrap that opens to another key than its id names is ignored
        let w = rand32();
        let Body::Wrap { epk, nonce, ct, .. } = wrap(&w, &b.verifying_key().to_bytes(), rand32(), [4; 24]).unwrap() else {
            unreachable!()
        };
        assert!(unwrap(&vault_id(&v), &epk, &nonce, &ct, &b).is_none());
    }
}
