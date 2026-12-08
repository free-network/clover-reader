//! Who is signed in (DESIGN.md §5 "Sign-in"). Sign-in asks Viso for this app's
//! secret (`key=v1`): the challenge's nonce is a one-time X25519 key, Viso
//! derives the secret from the persona and the app, makes it the app key (it
//! signs `wd1.<app key of the secret>.<our nonce>` for this app's URL, which
//! becomes the certificate) and returns the secret sealed to our key
//! (`#esk=…`). The same on every node of the persona, it is the app key and
//! gives the vault key private collections are sealed with. Profiles and badges
//! come from personas' Viso identity contracts. Kept in the delegate.

use std::collections::BTreeMap;

use dioxus::prelude::*;
// app-level work (writes, lookups, saves) must outlive the view that started it
use dioxus::core::spawn_forever;
use ed25519_dalek::SigningKey;
use clover_reader_core::{Badge, Cert, Credential, Key};
use serde::{Deserialize, Serialize};

use crate::{local, problem, util};

pub static IDENTITY: GlobalSignal<Option<Identity>> = Global::new(|| None);
/// Names and avatars by persona, from Viso profiles.
pub static PROFILES: GlobalSignal<BTreeMap<Key, Profile>> = Global::new(BTreeMap::new);

/// The Viso site's contract key (Viso's docs).
pub const VISO_SITE: &str = "GzHy3jnEtj26EoGqMsBpoawcY378hK9kp91rTcNYiAac";
/// Viso's identity contract code hash (viso-client `IDENTITY_CODE_HASH`).
const VISO_IDENTITY_CODE_HASH: &str = "3DWnYfkZE9BZrAjNNpSWcYKk5wJ3bhSHWfrjksfEztkg";
pub const STORE_KEY: &str = "identity";
const PENDING_KEY: &str = "signin-pending";

/// A signed-in persona on this node: its app key and Viso's proof for it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Identity {
    #[serde(with = "serde_bytes")]
    pub persona: Key,
    pub cert: Cert,
    /// Viso's secret for this persona and app (`key=v1`): the app key's secret.
    #[serde(with = "serde_bytes")]
    pub viso_secret: [u8; 32],
    /// A PoH or ghostkey badge, shown on public collections.
    pub badge: Option<Badge>,
}

impl Identity {
    /// The key that signs this persona's writes in this app, as Viso derived it.
    pub fn app_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.viso_secret)
    }

    /// The key private collections are sealed with (DESIGN.md §5).
    pub fn vault_key(&self) -> [u8; 32] {
        clover_reader_core::viso::vault_key(&self.viso_secret)
    }
}

#[derive(Clone, PartialEq, Default)]
pub struct Profile {
    pub name: String,
    pub avatar: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    /// The one-time X25519 secret Viso seals the app secret to.
    #[serde(with = "serde_bytes")]
    x25519: [u8; 32],
    base: String,
}

pub fn me() -> Option<Identity> {
    IDENTITY.read().clone()
}

/// A persona's display name: its profile's, else a short key.
pub fn name(k: &Key) -> String {
    PROFILES
        .read()
        .get(k)
        .map(|p| p.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| util::short(&util::hex(k)))
}

pub fn avatar(k: &Key) -> Option<String> {
    PROFILES.read().get(k).and_then(|p| p.avatar.clone())
}

/// Loads the stored identity, and finishes a sign-in Viso called back to.
pub async fn start() {
    match local::get::<Identity>(STORE_KEY).await {
        Ok(Some(id)) => set(Some(id)),
        Ok(None) => {}
        Err(e) => problem(format!("could not read the sign-in: {e}")),
    }
    let search = util::window().location().search().unwrap_or_default();
    let Ok(q) = web_sys::UrlSearchParams::new_with_str(&search) else { return };
    match q.get("viso").as_deref() {
        Some("ok") => {
            if let Err(e) = finish_sign_in(&q).await {
                problem(format!("sign-in failed: {e}"));
            }
        }
        Some("denied") => problem("sign-in cancelled in Viso".into()),
        _ => return,
    }
    // drop the callback's query from the address bar
    let l = util::window().location();
    // and the fragment, which held the sealed app secret
    let clean = l.pathname().unwrap_or_default();
    if let Ok(h) = util::window().history() {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&clean));
    }
    *crate::HASH.write() = String::new();
}

pub fn set(id: Option<Identity>) {
    let persona = id.as_ref().map(|i| i.persona);
    *IDENTITY.write() = id;
    crate::store::reopen();
    if let Some(p) = persona {
        fetch_profile(p);
    }
}

/// "Sign in with Viso", asking for this app's secret.
pub fn sign_in() {
    spawn_forever(async {
        let x25519: [u8; 32] = util::random();
        let epk = util::hex(&clover_reader_core::viso::epk(&x25519));
        // the nonce is our one-time key, which Viso's signature then covers; Viso
        // puts the app key it derives in place of the first part
        let challenge = format!("wd1.{epk}.{epk}");
        let base = util::base_url();
        let p = Pending { x25519, base: base.clone() };
        if let Err(e) = local::put(PENDING_KEY, &p).await {
            problem(format!("could not start the sign-in: {e}"));
            return;
        }
        let ret = util::encode_uri(&base);
        util::navigate(&format!(
            "{}/v1/contract/web/{VISO_SITE}/?connect=v1&challenge={challenge}&return={ret}&key=v1&epk={epk}",
            util::node_origin()
        ));
    });
}

async fn finish_sign_in(q: &web_sys::UrlSearchParams) -> Result<(), String> {
    let pending: Pending = local::get(PENDING_KEY).await?.ok_or("no sign-in was started here")?;
    let _ = local::delete(PENDING_KEY).await;
    let field = |k: &str| q.get(k).ok_or(format!("Viso's answer lacks {k}"));
    let challenge = field("challenge")?;
    let our_nonce = util::hex(&clover_reader_core::viso::epk(&pending.x25519));
    if !challenge.ends_with(&format!(".{our_nonce}")) {
        return Err("Viso answered another sign-in".into());
    }
    let ts: u64 = field("ts")?.parse().map_err(|_| "bad ts")?;
    if util::now_ms().abs_diff(ts) > 10 * 60 * 1000 {
        return Err("Viso's answer is stale".into());
    }
    let persona: Key = clover_reader_core::unhex(&field("pk")?.to_ascii_lowercase())
        .and_then(|b| b.try_into().ok())
        .ok_or("bad persona key")?;
    let cert = Cert { base: pending.base, challenge, ts, sig: field("sig")? };
    // Viso's app secret, sealed to our one-time key, in the fragment
    let hash = util::window().location().hash().unwrap_or_default();
    let esk = hash
        .trim_start_matches('#')
        .split('&')
        .find_map(|p| p.strip_prefix("esk="))
        .ok_or("Viso returned no app secret: this Viso is too old for Clover Reader")?;
    let viso_secret = clover_reader_core::viso::open_app_secret(&pending.x25519, esk, &cert.challenge)?;
    // the certificate delegates to the app key of the secret, for this app
    let k = viso_auth::owner_app_key(&persona, &util::app_path(), &cert)?;
    if k != SigningKey::from_bytes(&viso_secret).verifying_key() {
        return Err("Viso's certificate names another app key than its secret".into());
    }
    let id = Identity { persona, cert, viso_secret, badge: None };
    local::put(STORE_KEY, &id).await?;
    set(Some(id));
    Ok(())
}

/// Forgets the sign-in on this node. Collections stay on the network, and
/// signing in again with the persona opens them again.
pub fn sign_out() {
    *IDENTITY.write() = None;
    crate::store::reopen();
    spawn_forever(async {
        if let Err(e) = local::delete(STORE_KEY).await {
            problem(format!("could not forget the sign-in: {e}"));
        }
    });
}

/// GETs a persona's Viso identity contract: profile, avatar and, for the
/// signed-in persona, a badge.
pub fn fetch_profile(persona: Key) {
    if PROFILES.peek().contains_key(&persona) {
        return;
    }
    PROFILES.write().insert(persona, Profile::default());
    spawn_forever(async move {
        let Ok(pk) = ed25519_dalek::VerifyingKey::from_bytes(&persona) else { return };
        let Ok(params) = viso_core::to_cbor(&viso_core::state::IdentityParamsV1 { version: 1, pubkey: pk }) else {
            return;
        };
        let Ok(key) = freenet_stdlib::prelude::ContractKey::from_params(
            VISO_IDENTITY_CODE_HASH,
            freenet_stdlib::prelude::Parameters::from(params),
        ) else {
            return;
        };
        match local::node().get(*key.id(), false, None, 2).await {
            Ok(Some(got)) => viso_state(persona, &got.state),
            Ok(None) => {}
            Err(e) => web_sys::console::warn_1(&format!("Viso profile of {}: {e}", util::hex(&persona)).into()),
        }
    });
}

fn viso_state(persona: Key, bytes: &[u8]) {
    use viso_core::state::{check_slot, IdentityStateV1};
    let Ok(state) = viso_core::from_cbor::<IdentityStateV1>(bytes) else { return };
    let Ok(pk) = ed25519_dalek::VerifyingKey::from_bytes(&persona) else { return };
    if state.destroyed.is_some() {
        return;
    }
    let slot = |name: &str| {
        state
            .slots
            .get(name)
            .filter(|s| check_slot(s, name, &pk).is_ok() && !s.bytes.is_empty())
            .map(|s| s.bytes.clone())
    };
    let mut p = Profile::default();
    if let Some(b) = slot("profile") {
        #[derive(Deserialize)]
        struct P {
            name: String,
        }
        if let Ok(v) = viso_core::from_cbor::<P>(&b) {
            p.name = v.name.chars().take(64).collect();
        }
    }
    if let Some(b) = slot("avatar") {
        let mime = if b.starts_with(b"RIFF") { "image/webp" } else { "image/png" };
        p.avatar = util::blob_url(&b, mime);
    }
    PROFILES.write().insert(persona, p);

    let Some(mut me) = IDENTITY.peek().clone().filter(|i| i.persona == persona && i.badge.is_none()) else { return };
    // the first badge that checks out, as the collection contract checks it
    let badges = [slot("poh:github").map(Badge::Poh), slot("poh:google").map(Badge::Poh), slot("ghostkey").map(Badge::Ghostkey)];
    for badge in badges.into_iter().flatten() {
        let cred = Credential { persona, cert: me.cert.clone(), badge: badge.clone() };
        if cred.check(&util::app_path()).is_ok() {
            me.badge = Some(badge);
            *IDENTITY.write() = Some(me.clone());
            spawn_forever(async move {
                if let Err(e) = local::put(STORE_KEY, &me).await {
                    problem(format!("could not save the badge: {e}"));
                }
            });
            return;
        }
    }
}

/// A badge's label: "github", "google", "ghostkey".
pub fn badge_label(persona: &Key, cert: &Cert, badge: &Badge) -> Option<String> {
    let cred = Credential { persona: *persona, cert: cert.clone(), badge: badge.clone() };
    match cred.check(&util::app_path()).ok()?.proof {
        viso_auth::Proof::Poh { provider, .. } => Some(provider),
        viso_auth::Proof::Ghostkey { .. } => Some("ghostkey".into()),
    }
}
