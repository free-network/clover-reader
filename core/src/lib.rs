//! clover-reader's shared model (DESIGN.md §3, §5): collections and the rules
//! the collection contract enforces, and source URIs. Feature `client` adds
//! sealing and opening Viso's app secret, which only clients need.

pub mod collection;
pub mod source;

#[cfg(feature = "client")]
pub mod seal;
#[cfg(feature = "client")]
pub mod viso;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use viso_auth::{Badge, Cert, Credential};

/// An Ed25519 public key (a persona or an app key).
pub type Key = [u8; 32];

/// A collection contract's parameters: the owner persona, the app its Viso
/// delegations are bound to, and which of its collections this is.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Params {
    #[serde(with = "serde_bytes")]
    pub persona: Key,
    /// `/v1/contract/web/<web container id>/`.
    pub app_path: String,
    /// A collection id: 16 random bytes, or [`HOME`] or [`INDEX`].
    #[serde(with = "serde_bytes")]
    pub cid: Vec<u8>,
}

/// The always-private collection holding a persona's own follows and collection list.
pub const HOME: &[u8] = b"home";
/// The always-public collection listing a persona's public collections.
pub const INDEX: &[u8] = b"index";
pub const MAX_CID: usize = 32;
pub const MAX_APP_PATH: usize = 256;

impl Params {
    pub fn new(persona: Key, app_path: &str, cid: &[u8]) -> Self {
        Params { persona, app_path: app_path.into(), cid: cid.to_vec() }
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    pub fn decode(b: &[u8]) -> Result<Self, String> {
        let p: Params = decode(b)?;
        if p.cid.is_empty() || p.cid.len() > MAX_CID || p.app_path.len() > MAX_APP_PATH {
            return Err("bad parameters".into());
        }
        if encode(&p) != b {
            return Err("parameters are not canonical".into());
        }
        Ok(p)
    }

    /// The app key `cert` delegates to for this persona and app.
    pub fn app_key(&self, cert: &Cert) -> Result<ed25519_dalek::VerifyingKey, String> {
        viso_auth::owner_app_key(&self.persona, &self.app_path, cert)
    }
}

/// A collection as other collections and links name it: its owner and `cid`
/// (`<persona hex>.<cid hex>`). Not its contract id, which changes whenever the
/// contract code does; the id is derived from this and the current code hash
/// (DESIGN.md §5 "Upgrades").
#[derive(Clone, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct CollectionRef {
    pub persona: Key,
    pub cid: Vec<u8>,
}

impl CollectionRef {
    pub fn parse(s: &str) -> Result<Self, String> {
        let (p, c) = s.trim().split_once('.').ok_or("expected <persona hex>.<collection id hex>")?;
        let persona: Key = unhex(p).and_then(|b| b.try_into().ok()).ok_or("bad persona key")?;
        let cid = unhex(c).filter(|c| !c.is_empty() && c.len() <= MAX_CID).ok_or("bad collection id")?;
        Ok(CollectionRef { persona, cid })
    }

    pub fn params(&self, app_path: &str) -> Params {
        Params::new(self.persona, app_path, &self.cid)
    }
}

impl std::fmt::Display for CollectionRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", hex(&self.persona), hex(&self.cid))
    }
}

pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = vec![];
    ciborium::ser::into_writer(v, &mut out).expect("CBOR into a Vec");
    out
}

pub fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T, String> {
    ciborium::de::from_reader(b).map_err(|e| e.to_string())
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_refs_round_trip() {
        let r = CollectionRef { persona: [0xab; 32], cid: HOME.to_vec() };
        let s = r.to_string();
        assert_eq!(s, format!("{}.686f6d65", "ab".repeat(32)));
        assert_eq!(CollectionRef::parse(&s).unwrap(), r);
        for bad in ["", "ab.cd", "zz.686f6d65", &format!("{}.", "ab".repeat(32))] {
            assert!(CollectionRef::parse(bad).is_err(), "{bad}");
        }
    }
}
