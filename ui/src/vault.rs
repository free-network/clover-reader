//! The persona's vault keys and devices (DESIGN.md §5 "Vault key and
//! devices"). On every change of the devices contract this device:
//! joins (a `Device` record), opens the wraps addressed to it, makes a new
//! vault key when there is none or a revoked device holds the current one,
//! and wraps every vault key it holds to every active device that lacks it.

use dioxus::prelude::*;
use clover_reader_core::devices::{Body, Record, State as Devices};
use clover_reader_core::seal::{self, Keyring};
use clover_reader_core::{Params, DEVICES};

use crate::identity::{self, Identity};
use crate::{local, node, problem, store, util};

pub static KEYRING: GlobalSignal<Keyring> = Global::new(Keyring::new);
pub static DEVICES_STATE: GlobalSignal<Option<Devices>> = Global::new(|| None);
/// The network holds the devices contract (so writes update it).
static EXISTS: GlobalSignal<bool> = Global::new(|| false);

pub static DEVICES_WASM: &[u8] = include_bytes!("../contracts/clover_reader_devices_contract.wasm");
const KEYRING_KEY: &str = "vault";

pub fn params(me: &Identity) -> Vec<u8> {
    Params::new(me.persona, &util::app_path(), DEVICES).encode()
}

pub fn id(me: &Identity) -> String {
    node::contract_key(DEVICES_WASM, &params(me)).id().to_string()
}

/// The key to seal with now, if this device holds it.
pub fn current() -> Option<[u8; 32]> {
    let (_, vid) = DEVICES_STATE.read().as_ref()?.current_vault()?;
    KEYRING.read().get(&vid).copied()
}

/// Loads the stored keyring and the devices contract, then reconciles.
pub async fn start(me: Identity) {
    match local::get::<Vec<(Vec<u8>, Vec<u8>)>>(KEYRING_KEY).await {
        Ok(Some(pairs)) => {
            let ring: Keyring = pairs
                .into_iter()
                .filter_map(|(k, v)| Some((k.try_into().ok()?, v.try_into().ok()?)))
                .collect();
            KEYRING.write().extend(ring);
            // collections that arrived before the keyring can be opened now
            store::reopen();
        }
        Ok(None) => {}
        Err(e) => problem(format!("could not read the vault keys: {e}")),
    }
    let key = node::contract_key(DEVICES_WASM, &params(&me));
    match local::node().get(*key.id(), false, Some(true), 3).await {
        Ok(got) => {
            *EXISTS.write() = got.is_some();
            received(got.map(|g| g.state).unwrap_or_default(), true).await;
        }
        Err(e) => problem(format!("could not load your devices: {e}")),
    }
}

/// A devices state arrived (from a GET or a notification).
pub async fn received(bytes: Vec<u8>, from_network: bool) {
    let Some(me) = identity::me() else { return };
    let incoming = match Devices::decode(&bytes) {
        Ok(s) => s,
        Err(e) => return problem(format!("your devices contract is unreadable: {e}")),
    };
    if from_network && !bytes.is_empty() {
        if incoming.check(&params(&me)).is_err() {
            return problem("your devices contract holds an invalid state".into());
        }
        *EXISTS.write() = true;
    }
    let mut state = DEVICES_STATE.peek().clone().unwrap_or_default();
    state.union(incoming);
    *DEVICES_STATE.write() = Some(state);
    reconcile(me).await;
}

async fn reconcile(me: Identity) {
    let Some(mut state) = DEVICES_STATE.peek().clone() else { return };
    let raw = params(&me);
    let app = me.app_key();
    let my_key = app.verifying_key().to_bytes();
    let mut added = vec![];

    if !state.devices().contains_key(&my_key) {
        let r = Record::sign(&raw, Body::Device { cert: me.cert.clone() }, &app);
        state.insert(r.clone());
        added.push(r);
    }
    // this device was revoked: it may not write vault records any more
    let revoked = state.revoked().contains(&my_key);

    let mut ring = KEYRING.peek().clone();
    let opened = seal::keyring(&state, &app);
    let ring_grew = opened.keys().any(|k| !ring.contains_key(k));
    ring.extend(opened);

    if !revoked {
        if state.needs_new_vault() {
            let v: [u8; 32] = util::random();
            let seq = state
                .records
                .values()
                .filter_map(|r| match r.body {
                    Body::Vault { seq, .. } => Some(seq + 1),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            let r = Record::sign(&raw, Body::Vault { id: seal::vault_id(&v), seq }, &app);
            state.insert(r.clone());
            added.push(r);
            ring.insert(seal::vault_id(&v), v);
        }
        // every vault key this device holds, to every active device lacking it
        for (vid, v) in &ring {
            for to in state.missing_wraps(vid) {
                if let Some(body) = seal::wrap(v, &to, util::random(), util::random()) {
                    let r = Record::sign(&raw, body, &app);
                    state.insert(r.clone());
                    added.push(r);
                }
            }
        }
    }

    if ring_grew || *KEYRING.peek() != ring {
        *KEYRING.write() = ring.clone();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = ring.iter().map(|(k, v)| (k.to_vec(), v.to_vec())).collect();
        if let Err(e) = local::put(KEYRING_KEY, &pairs).await {
            problem(format!("could not save the vault keys: {e}"));
        }
        store::reopen();
    }
    if !added.is_empty() {
        *DEVICES_STATE.write() = Some(state.clone());
        write(&me, &state).await;
    }
    // collections sealed under an older vault key move to the current one
    store::reseal().await;
}

async fn write(me: &Identity, state: &Devices) {
    let raw = params(me);
    let key = node::contract_key(DEVICES_WASM, &raw);
    let r = if *EXISTS.peek() {
        local::node().update(key, state.encode()).await
    } else {
        local::node().put(DEVICES_WASM, raw, state.encode()).await
    };
    match r {
        Ok(()) => *EXISTS.write() = true,
        Err(e) => problem(format!("could not save your devices: {e}")),
    }
}

/// Revokes another device: only one with an older delegation than ours.
pub async fn revoke(app_key: clover_reader_core::Key) {
    let Some(me) = identity::me() else { return };
    let Some(mut state) = DEVICES_STATE.peek().clone() else { return };
    let r = Record::sign(&params(&me), Body::Revoke { app_key }, &me.app_key());
    state.insert(r);
    if let Err(e) = state.check(&params(&me)) {
        return problem(format!("cannot revoke that device: {e}"));
    }
    *DEVICES_STATE.write() = Some(state.clone());
    write(&me, &state).await;
    reconcile(me).await;
}

/// The vault keys, for an export file.
pub fn export() -> Vec<(String, String)> {
    KEYRING.read().iter().map(|(k, v)| (util::hex(k), util::hex(v))).collect()
}

/// Adds vault keys from an export file.
pub async fn import(keys: Vec<(String, String)>) -> Result<(), String> {
    let mut ring = KEYRING.peek().clone();
    for (k, v) in keys {
        let v: [u8; 32] = clover_reader_core::unhex(&v).and_then(|b| b.try_into().ok()).ok_or("bad vault key")?;
        if util::hex(&seal::vault_id(&v)) != k {
            return Err("a vault key does not match its id".into());
        }
        ring.insert(seal::vault_id(&v), v);
    }
    *KEYRING.write() = ring.clone();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = ring.iter().map(|(k, v)| (k.to_vec(), v.to_vec())).collect();
    local::put(KEYRING_KEY, &pairs).await?;
    store::reopen();
    if let Some(me) = identity::me() {
        reconcile(me).await;
    }
    Ok(())
}
