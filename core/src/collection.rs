//! A collection contract's state (DESIGN.md §5): one signed, versioned
//! payload, private (sealed) or public (plain CBOR).
//!
//! States are totally ordered by `(visibility, version, sig)`, and a merge
//! keeps the greater one. Public sorts above private, so once any public
//! state exists every peer ends up with a public one, whatever order states
//! arrive in, and no private state can replace it: private → public is one way.

use std::cmp::Ordering;

use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::{Deserialize, Serialize};

use crate::{decode, encode, Badge, Cert, Credential, Params};

pub const PRIVATE: u8 = 0;
pub const PUBLIC: u8 = 1;
/// Payload cap (DESIGN.md §5): about 5000 sources.
pub const MAX_PAYLOAD: usize = 512 * 1024;
const DOMAIN: &[u8] = b"clover-reader-collection-v1";

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct State {
    pub version: u64,
    /// The owner persona's Viso delegation to the app key that signed this.
    pub cert: Cert,
    pub visibility: u8,
    #[serde(with = "serde_bytes")]
    pub payload: Vec<u8>,
    /// Shown to followers as "verified person"; checked, never required.
    pub badge: Option<Badge>,
    #[serde(with = "serde_bytes")]
    pub sig: Vec<u8>,
}

/// What a collection holds (DESIGN.md §5 "Payload").
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Collection {
    pub v: u32,
    pub title: String,
    pub description: String,
    pub sources: Vec<SourceEntry>,
    /// Followed collections, as [`crate::CollectionRef`]s (`<persona hex>.<cid hex>`).
    pub follows: Vec<String>,
    /// The persona's other collections' `cid`s (hex); home only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SourceEntry {
    /// A source URI (`crate::source`).
    pub uri: String,
    pub title: Option<String>,
    /// Unix ms.
    pub added: u64,
}

fn message(params: &[u8], version: u64, visibility: u8, payload: &[u8], badge: &Option<Badge>) -> Vec<u8> {
    let badge = encode(badge);
    [DOMAIN, params, &version.to_be_bytes(), &[visibility], &(badge.len() as u32).to_be_bytes(), &badge, payload]
        .concat()
}

impl State {
    /// Signs a state for `params` with `app` (delegated by `cert`).
    pub fn sign(
        params: &[u8],
        version: u64,
        cert: Cert,
        visibility: u8,
        payload: Vec<u8>,
        badge: Option<Badge>,
        app: &SigningKey,
    ) -> Self {
        let sig = app.sign(&message(params, version, visibility, &payload, &badge)).to_bytes().to_vec();
        State { version, cert, visibility, payload, badge, sig }
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Decodes and checks a state against its contract's parameters.
    pub fn decode_valid(params: &[u8], b: &[u8]) -> Result<Self, String> {
        let s: State = decode(b)?;
        s.check(params)?;
        Ok(s)
    }

    /// The owner signed it (through a Viso delegation for this app), it is
    /// within limits, and its badge, if any, is the owner's.
    pub fn check(&self, raw_params: &[u8]) -> Result<(), String> {
        let p = Params::decode(raw_params)?;
        if self.visibility > PUBLIC {
            return Err("unknown visibility".into());
        }
        if self.payload.len() > MAX_PAYLOAD {
            return Err("payload too large".into());
        }
        let app = p.app_key(&self.cert)?;
        let sig = Signature::from_slice(&self.sig).map_err(|e| e.to_string())?;
        app.verify_strict(&message(raw_params, self.version, self.visibility, &self.payload, &self.badge), &sig)
            .map_err(|_| "bad signature".to_string())?;
        if let Some(badge) = &self.badge {
            Credential { persona: p.persona, cert: self.cert.clone(), badge: badge.clone() }.check(&p.app_path)?;
        }
        Ok(())
    }

    /// The merge order: visibility (public above private), then version,
    /// then signature, so every peer picks the same state.
    pub fn order(&self, other: &State) -> Ordering {
        (self.visibility, self.version, &self.sig).cmp(&(other.visibility, other.version, &other.sig))
    }

    pub fn is_public(&self) -> bool {
        self.visibility == PUBLIC
    }
}

/// The summary peers exchange: `visibility ‖ version BE ‖ sig`, or empty.
pub fn summary(state: Option<&State>) -> Vec<u8> {
    match state {
        Some(s) => [&[s.visibility][..], &s.version.to_be_bytes(), &s.sig].concat(),
        None => vec![],
    }
}

/// Whether `s` is newer than what a peer with `summary` holds.
pub fn newer_than(s: &State, summary: &[u8]) -> bool {
    if summary.len() < 9 {
        return true;
    }
    let theirs = (summary[0], u64::from_be_bytes(summary[1..9].try_into().expect("8 bytes")), &summary[9..]);
    (s.visibility, s.version, s.sig.as_slice()) > theirs
}

/// The state a merge keeps: the greater of the two.
pub fn merge(a: Option<State>, b: State) -> State {
    match a {
        Some(a) if a.order(&b) != Ordering::Less => a,
        _ => b,
    }
}

impl Collection {
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    pub fn decode(b: &[u8]) -> Result<Self, String> {
        decode(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use viso_auth::fixtures;

    const APP: &str = "/v1/contract/web/Clover1/";

    fn setup() -> (SigningKey, SigningKey, Vec<u8>, Cert) {
        let persona = SigningKey::generate(&mut OsRng);
        let app = SigningKey::generate(&mut OsRng);
        let params = Params::new(persona.verifying_key().to_bytes(), APP, &[7; 16]).encode();
        let cert = fixtures::cert(&persona, &app, APP);
        (persona, app, params, cert)
    }

    #[test]
    fn owner_signed_states_check() {
        let (persona, app, params, cert) = setup();
        let s = State::sign(&params, 1, cert.clone(), PRIVATE, vec![1, 2], None, &app);
        State::decode_valid(&params, &s.encode()).unwrap();

        // another app key without a delegation
        let stranger = SigningKey::generate(&mut OsRng);
        let forged = State::sign(&params, 1, cert.clone(), PRIVATE, vec![1, 2], None, &stranger);
        assert!(forged.check(&params).is_err());
        // a delegation for another app
        let other_cert = fixtures::cert(&persona, &app, "/v1/contract/web/Other/");
        assert!(State::sign(&params, 1, other_cert, PRIVATE, vec![], None, &app).check(&params).is_err());
        // another persona's contract
        let theirs = Params::new([3; 32], APP, &[7; 16]).encode();
        assert!(s.check(&theirs).is_err());
        // tampering
        let mut t = s.clone();
        t.payload = vec![9];
        assert!(t.check(&params).is_err());
        let mut t = s.clone();
        t.visibility = PUBLIC;
        assert!(t.check(&params).is_err());
        let big = State::sign(&params, 1, cert, PRIVATE, vec![0; MAX_PAYLOAD + 1], None, &app);
        assert!(big.check(&params).is_err());
    }

    #[test]
    fn public_is_one_way_whatever_the_order() {
        let (_, app, params, cert) = setup();
        let private5 = State::sign(&params, 5, cert.clone(), PRIVATE, vec![5], None, &app);
        let public6 = State::sign(&params, 6, cert.clone(), PUBLIC, vec![6], None, &app);
        let private7 = State::sign(&params, 7, cert.clone(), PRIVATE, vec![7], None, &app);
        let public8 = State::sign(&params, 8, cert, PUBLIC, vec![8], None, &app);

        // every arrival order converges on the greatest public state
        let all = [&private5, &public6, &private7, &public8];
        let orders: [[usize; 4]; 4] = [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1], [1, 3, 0, 2]];
        for o in orders {
            let mut held: Option<State> = None;
            for i in o {
                held = Some(merge(held, all[i].clone()));
            }
            assert_eq!(held.unwrap(), public8);
        }
        // a private state never replaces a public one, even with a higher version
        assert_eq!(merge(Some(public6.clone()), private7.clone()), public6);
        assert!(!newer_than(&private7, &summary(Some(&public6))));
        assert!(newer_than(&public6, &summary(Some(&private7))));
        assert!(newer_than(&public6, &summary(None)));
    }

    #[test]
    fn badges_are_the_owners() {
        let (persona, app, params, cert) = setup();
        let (iss, kp) = fixtures::issuer("github:age1y:2026", "github");
        let pk = persona.verifying_key().to_bytes();
        let badge = Badge::Poh(fixtures::slot(&iss, &kp, &pk));
        // Viso's pinned issuers don't know the test issuer: the badge is refused.
        let s = State::sign(&params, 1, cert, PUBLIC, vec![], Some(badge), &app);
        assert!(s.check(&params).is_err());
        let s = State { badge: Some(Badge::Poh(vec![])), ..s };
        assert!(s.check(&params).is_err());
    }
}
