//! Sealing private collections (DESIGN.md §5). Callers pass the nonce in:
//! this has no RNG.
//!
//! A private collection's payload is `vault id 8 ‖ nonce 24 ‖ ciphertext`,
//! XChaCha20-Poly1305 under `derive_key("clover-reader v1 collection key", V ‖ cid)`
//! with `params ‖ version BE ‖ visibility ‖ vault id` as associated data. V is
//! the persona's vault key ([`crate::viso::vault_key`]); its id says which key a
//! payload needs, so a wrong key is reported as such.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::collection::PRIVATE;

/// A vault key's id: the first bytes of its BLAKE3 derivation.
pub type VaultId = [u8; 8];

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

/// Opens what [`seal`] made with vault key `v`.
pub fn open(params: &[u8], cid: &[u8], version: u64, v: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() < 8 + 24 + 16 {
        return Err("sealed payload too short".into());
    }
    if sealed[..8] != vault_id(v) {
        return Err("sealed under another vault key".into());
    }
    let id: VaultId = sealed[..8].try_into().expect("8 bytes");
    aead(&collection_key(v, cid))
        .decrypt(XNonce::from_slice(&sealed[8..32]), Payload { msg: &sealed[32..], aad: &aad(params, version, &id) })
        .map_err(|_| "cannot open the payload".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_binds_contract_version_and_key() {
        let v = [5u8; 32];
        let s = seal(b"params", b"cid", 3, &v, [1; 24], b"hello");
        assert_eq!(open(b"params", b"cid", 3, &v, &s).unwrap(), b"hello");
        assert!(open(b"other", b"cid", 3, &v, &s).is_err());
        assert!(open(b"params", b"cid2", 3, &v, &s).is_err());
        assert!(open(b"params", b"cid", 4, &v, &s).is_err());
        assert_eq!(open(b"params", b"cid", 3, &[6; 32], &s).unwrap_err(), "sealed under another vault key");
    }
}
