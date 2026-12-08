//! A persona's devices contract (DESIGN.md §5 "Vault key and devices"): a
//! grow-only set of signed records. Merging is set union. Every rule only
//! asks whether some record exists, so adding records never makes a valid
//! state invalid and all peers converge.
//!
//! - `Device`: an app key joins, signed by itself, with the persona's Viso
//!   delegation for it.
//! - `Vault`: a device announces a vault key by id; the current one is the
//!   greatest `(seq, id)` announced by a device that is not revoked.
//! - `Wrap`: a device seals a vault key to another device's app key.
//! - `Revoke`: a device removes another. Only a device whose delegation is
//!   newer may revoke: a stolen device can't remove the ones that replaced it.
//!
//! Readers ignore every record signed by a revoked device.

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{decode, encode, Cert, Key, Params};

pub const MAX_RECORDS: usize = 2048;
pub const MAX_DEVICES: usize = 64;
/// A vault key's id: the first bytes of its BLAKE3 derivation.
pub type VaultId = [u8; 8];
const DOMAIN: &[u8] = b"clover-reader-devices-v1";

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Body {
    Device {
        cert: Cert,
    },
    Vault {
        id: VaultId,
        seq: u64,
    },
    Wrap {
        #[serde(with = "serde_bytes")]
        to: Key,
        vault: VaultId,
        #[serde(with = "serde_bytes")]
        epk: [u8; 32],
        #[serde(with = "serde_bytes")]
        nonce: [u8; 24],
        #[serde(with = "serde_bytes")]
        ct: Vec<u8>,
    },
    Revoke {
        #[serde(with = "serde_bytes")]
        app_key: Key,
    },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Record {
    /// The app key that signed it.
    #[serde(with = "serde_bytes")]
    pub by: Key,
    pub body: Body,
    #[serde(with = "serde_bytes")]
    pub sig: Vec<u8>,
}

fn message(params: &[u8], by: &Key, body: &Body) -> Vec<u8> {
    [DOMAIN, &(params.len() as u32).to_be_bytes(), params, by, &encode(body)].concat()
}

impl Record {
    pub fn sign(params: &[u8], body: Body, app: &SigningKey) -> Self {
        let by = app.verifying_key().to_bytes();
        let sig = app.sign(&message(params, &by, &body)).to_bytes().to_vec();
        Record { by, body, sig }
    }

    pub fn id(&self) -> [u8; 32] {
        *blake3::hash(&encode(self)).as_bytes()
    }

    fn check_sig(&self, params: &[u8]) -> Result<(), String> {
        let k = VerifyingKey::from_bytes(&self.by).map_err(|e| e.to_string())?;
        let sig = Signature::from_slice(&self.sig).map_err(|e| e.to_string())?;
        k.verify_strict(&message(params, &self.by, &self.body), &sig).map_err(|_| "bad record signature".into())
    }
}

/// The records, ordered by id.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    pub records: BTreeMap<[u8; 32], Record>,
}

impl State {
    pub fn encode(&self) -> Vec<u8> {
        encode(&self.records.values().collect::<Vec<_>>())
    }

    /// Decodes records without checking them.
    pub fn decode(b: &[u8]) -> Result<Self, String> {
        if b.is_empty() {
            return Ok(State::default());
        }
        let records: Vec<Record> = decode(b)?;
        Ok(State { records: records.into_iter().map(|r| (r.id(), r)).collect() })
    }

    pub fn insert(&mut self, r: Record) -> bool {
        self.records.insert(r.id(), r).is_none()
    }

    /// Adds every record of `other`.
    pub fn union(&mut self, other: State) {
        self.records.extend(other.records);
    }

    /// Each device's newest delegation timestamp.
    pub fn devices(&self) -> BTreeMap<Key, u64> {
        let mut d = BTreeMap::new();
        for r in self.records.values() {
            if let Body::Device { cert } = &r.body {
                let ts = d.entry(r.by).or_insert(cert.ts);
                *ts = (*ts).max(cert.ts);
            }
        }
        d
    }

    /// Checks every record against the contract's parameters.
    pub fn check(&self, raw_params: &[u8]) -> Result<(), String> {
        let p = Params::decode(raw_params)?;
        if self.records.len() > MAX_RECORDS {
            return Err("too many records".into());
        }
        let devices = self.devices();
        if devices.len() > MAX_DEVICES {
            return Err("too many devices".into());
        }
        for r in self.records.values() {
            r.check_sig(raw_params)?;
            match &r.body {
                Body::Device { cert } => {
                    if p.app_key(cert)?.to_bytes() != r.by {
                        return Err("a device record must be signed by the app key its delegation names".into());
                    }
                }
                body => {
                    let Some(by_ts) = devices.get(&r.by) else {
                        return Err("signed by an app key that is not a device".into());
                    };
                    match body {
                        Body::Revoke { app_key } => match devices.get(app_key) {
                            Some(ts) if by_ts > ts => {}
                            Some(_) => return Err("only a newer device may revoke".into()),
                            None => return Err("revokes an unknown device".into()),
                        },
                        Body::Wrap { ct, .. } if ct.len() != 48 => return Err("bad wrap".into()),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Hash of the record ids: what peers compare.
    pub fn summary(&self) -> Vec<u8> {
        if self.records.is_empty() {
            return vec![];
        }
        let mut h = blake3::Hasher::new();
        for id in self.records.keys() {
            h.update(id);
        }
        h.finalize().as_bytes().to_vec()
    }

    // ---- what readers see ----

    pub fn revoked(&self) -> BTreeSet<Key> {
        self.records
            .values()
            .filter_map(|r| match r.body {
                Body::Revoke { app_key } => Some(app_key),
                _ => None,
            })
            .collect()
    }

    /// Devices that are not revoked, with their newest delegation.
    pub fn active(&self) -> BTreeMap<Key, u64> {
        let revoked = self.revoked();
        self.devices().into_iter().filter(|(k, _)| !revoked.contains(k)).collect()
    }

    /// Records by devices that are not revoked.
    fn trusted(&self) -> impl Iterator<Item = &Record> {
        let active = self.active();
        self.records.values().filter(move |r| active.contains_key(&r.by))
    }

    /// The vault key to seal with now: the greatest `(seq, id)` announced.
    pub fn current_vault(&self) -> Option<(u64, VaultId)> {
        self.trusted()
            .filter_map(|r| match r.body {
                Body::Vault { id, seq } => Some((seq, id)),
                _ => None,
            })
            .max()
    }

    /// Wraps addressed to `to`, by trusted devices: `(vault, epk, nonce, ct)`.
    pub fn wraps_to(&self, to: &Key) -> Vec<(VaultId, [u8; 32], [u8; 24], Vec<u8>)> {
        self.trusted()
            .filter_map(|r| match &r.body {
                Body::Wrap { to: t, vault, epk, nonce, ct } if t == to => Some((*vault, *epk, *nonce, ct.clone())),
                _ => None,
            })
            .collect()
    }

    /// Active devices that hold no trusted wrap of `vault` yet.
    pub fn missing_wraps(&self, vault: &VaultId) -> Vec<Key> {
        let have: BTreeSet<Key> = self
            .trusted()
            .filter_map(|r| match &r.body {
                Body::Wrap { to, vault: v, .. } if v == vault => Some(*to),
                _ => None,
            })
            .collect();
        self.active().into_keys().filter(|k| !have.contains(k)).collect()
    }

    /// Whether a new vault key is due: there is none from a trusted device,
    /// or a revoked device holds the current one. A device that creates a
    /// vault wraps it to itself too, so "holds" means "has a wrap of it".
    pub fn needs_new_vault(&self) -> bool {
        let Some((_, id)) = self.current_vault() else { return true };
        let revoked = self.revoked();
        self.records
            .values()
            .any(|r| matches!(&r.body, Body::Wrap { to, vault, .. } if *vault == id && revoked.contains(to)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use viso_auth::fixtures;

    const APP: &str = "/v1/contract/web/Clover1/";

    fn cert_at(persona: &SigningKey, app: &SigningKey, ts: u64) -> Cert {
        fixtures::cert_at(persona, app, &format!("http://127.0.0.1:7509{APP}"), ts)
    }

    #[test]
    fn devices_join_and_newer_ones_revoke() {
        let persona = SigningKey::generate(&mut OsRng);
        let params = Params::new(persona.verifying_key().to_bytes(), APP, crate::DEVICES).encode();
        let (a, b) = (SigningKey::generate(&mut OsRng), SigningKey::generate(&mut OsRng));
        let mut s = State::default();
        s.insert(Record::sign(&params, Body::Device { cert: cert_at(&persona, &a, 100) }, &a));
        s.insert(Record::sign(&params, Body::Vault { id: [1; 8], seq: 0 }, &a));
        s.check(&params).unwrap();
        assert_eq!(s.current_vault(), Some((0, [1; 8])));

        // b joins; a wraps the vault to it
        s.insert(Record::sign(&params, Body::Device { cert: cert_at(&persona, &b, 200) }, &b));
        assert_eq!(s.missing_wraps(&[1; 8]).len(), 2);
        let wrap = Body::Wrap { to: b.verifying_key().to_bytes(), vault: [1; 8], epk: [0; 32], nonce: [0; 24], ct: vec![0; 48] };
        s.insert(Record::sign(&params, wrap, &a));
        s.check(&params).unwrap();
        assert_eq!(s.wraps_to(&b.verifying_key().to_bytes()).len(), 1);
        assert_eq!(s.missing_wraps(&[1; 8]), vec![a.verifying_key().to_bytes()]);

        // the older device can't revoke the newer one
        let mut bad = s.clone();
        bad.insert(Record::sign(&params, Body::Revoke { app_key: b.verifying_key().to_bytes() }, &a));
        assert!(bad.check(&params).is_err());

        // the newer one revokes the older: its records stop counting, and a rotation is due
        s.insert(Record::sign(&params, Body::Revoke { app_key: a.verifying_key().to_bytes() }, &b));
        s.check(&params).unwrap();
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.current_vault(), None, "a's vault no longer counts");
        assert!(s.wraps_to(&b.verifying_key().to_bytes()).is_empty());
        s.insert(Record::sign(&params, Body::Vault { id: [2; 8], seq: 1 }, &b));
        assert_eq!(s.current_vault(), Some((1, [2; 8])));
        assert!(!s.needs_new_vault());

        // round trip and union
        let back = State::decode(&s.encode()).unwrap();
        assert_eq!(back, s);
        let mut u = State::default();
        u.union(back);
        assert_eq!(u.summary(), s.summary());
    }

    #[test]
    fn strangers_and_forgeries_are_refused() {
        let persona = SigningKey::generate(&mut OsRng);
        let params = Params::new(persona.verifying_key().to_bytes(), APP, crate::DEVICES).encode();
        let a = SigningKey::generate(&mut OsRng);
        let stranger = SigningKey::generate(&mut OsRng);
        // a device record signed by a key its cert doesn't name
        let mut s = State::default();
        s.insert(Record::sign(&params, Body::Device { cert: cert_at(&persona, &a, 1) }, &stranger));
        assert!(s.check(&params).is_err());
        // a vault from a key that isn't a device
        let mut s = State::default();
        s.insert(Record::sign(&params, Body::Vault { id: [1; 8], seq: 0 }, &stranger));
        assert!(s.check(&params).is_err());
        // a tampered record
        let mut s = State::default();
        let mut r = Record::sign(&params, Body::Device { cert: cert_at(&persona, &a, 1) }, &a);
        r.sig[0] ^= 1;
        s.insert(r);
        assert!(s.check(&params).is_err());
    }

    #[test]
    fn a_wrap_to_a_revoked_device_forces_rotation() {
        let persona = SigningKey::generate(&mut OsRng);
        let params = Params::new(persona.verifying_key().to_bytes(), APP, crate::DEVICES).encode();
        let (a, b) = (SigningKey::generate(&mut OsRng), SigningKey::generate(&mut OsRng));
        let mut s = State::default();
        s.insert(Record::sign(&params, Body::Device { cert: cert_at(&persona, &a, 1) }, &a));
        s.insert(Record::sign(&params, Body::Device { cert: cert_at(&persona, &b, 2) }, &b));
        s.insert(Record::sign(&params, Body::Vault { id: [1; 8], seq: 0 }, &b));
        let wrap = Body::Wrap { to: a.verifying_key().to_bytes(), vault: [1; 8], epk: [0; 32], nonce: [0; 24], ct: vec![0; 48] };
        s.insert(Record::sign(&params, wrap, &b));
        assert!(!s.needs_new_vault());
        s.insert(Record::sign(&params, Body::Revoke { app_key: a.verifying_key().to_bytes() }, &b));
        assert!(s.needs_new_vault(), "a held the current vault key");
    }
}
