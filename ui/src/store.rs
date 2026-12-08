//! Collections (DESIGN.md §5): every collection contract this page watches,
//! opened when it can be, and the signed (and sealed) writes to the user's own.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dioxus::prelude::*;
// app-level work (writes, lookups, saves) must outlive the view that started it
use dioxus::core::spawn_forever;
use futures::lock::Mutex;
use clover_reader_core::collection::{self, Collection, SourceEntry, PRIVATE, PUBLIC};
use clover_reader_core::{seal, CollectionRef, Params, HOME, INDEX};

use crate::identity::{self, Identity};
use crate::{local, node, problem, util};

pub static COLLECTION_WASM: &[u8] = include_bytes!("../contracts/clover_reader_collection_contract.wasm");
/// How deep followed collections' own follows are resolved (DESIGN.md §5).
pub const FOLLOW_DEPTH: usize = 3;

#[derive(Clone, PartialEq, Debug)]
pub enum Content {
    Loading,
    /// The network doesn't hold it (yet).
    Missing,
    Open(Collection),
    /// Private, and this device can't open it.
    Sealed,
    Bad(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Coll {
    pub params: Option<Params>,
    pub raw: Vec<u8>,
    pub state: Option<collection::State>,
    pub content: Content,
}

impl Coll {
    pub fn open(&self) -> Option<&Collection> {
        match &self.content {
            Content::Open(c) => Some(c),
            _ => None,
        }
    }

    pub fn is_public(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.is_public())
    }

    pub fn is_mine(&self) -> bool {
        let me = identity::IDENTITY.read();
        matches!((&*me, &self.params), (Some(me), Some(p)) if p.persona == me.persona && p.app_path == util::app_path())
    }

    pub fn title(&self) -> String {
        match (&self.content, &self.params) {
            (Content::Open(c), _) if !c.title.is_empty() => c.title.clone(),
            (_, Some(p)) if p.cid == HOME => "Home".into(),
            (_, Some(p)) if p.cid == INDEX => format!("{}'s public collections", identity::name(&p.persona)),
            (Content::Sealed, _) => "Private collection".into(),
            (Content::Loading, _) => "Loading…".into(),
            _ => "Untitled collection".into(),
        }
    }
}

/// Collection reference (`<persona hex>.<cid hex>`, [`CollectionRef`]) → collection.
/// References, not contract ids, name collections everywhere in the app and in
/// follows and links: ids change with the contract code (DESIGN.md §5 "Upgrades").
pub static COLLS: GlobalSignal<BTreeMap<String, Coll>> = Global::new(BTreeMap::new);

thread_local! {
    /// Writes one at a time: each starts from the state the last one left.
    static WRITING: std::rc::Rc<Mutex<()>> = std::rc::Rc::new(Mutex::new(()));
    /// Contract id → reference, for the node's notifications.
    static BY_CONTRACT: std::cell::RefCell<BTreeMap<String, String>> = const { std::cell::RefCell::new(BTreeMap::new()) };
}

/// The reference of the collection with these parameters.
pub fn id_of(raw_params: &[u8]) -> String {
    let p = Params::decode(raw_params).expect("parameters we encoded");
    CollectionRef { persona: p.persona, cid: p.cid }.to_string()
}

/// A reference's parameters, for this app.
pub fn params_of(r: &str) -> Result<Vec<u8>, String> {
    Ok(CollectionRef::parse(r)?.params(&util::app_path()).encode())
}

/// A reference's contract key under the current collection contract code.
fn contract_key(r: &str) -> Result<freenet_stdlib::prelude::ContractKey, String> {
    Ok(node::contract_key(COLLECTION_WASM, &params_of(r)?))
}

pub fn params_for(persona: &clover_reader_core::Key, cid: &[u8]) -> Vec<u8> {
    Params::new(*persona, &util::app_path(), cid).encode()
}

pub fn my_params(cid: &[u8]) -> Option<Vec<u8>> {
    identity::me().map(|me| params_for(&me.persona, cid))
}

pub fn home_id() -> Option<String> {
    my_params(HOME).map(|p| id_of(&p))
}

pub fn index_id(persona: &clover_reader_core::Key) -> String {
    id_of(&params_for(persona, INDEX))
}

pub fn get(id: &str) -> Option<Coll> {
    COLLS.read().get(id).cloned()
}

pub fn home() -> Option<Collection> {
    COLLS.read().get(&home_id()?)?.open().cloned()
}

/// The user's own collections other than home: `(reference, cid)`.
pub fn own() -> Vec<(String, Vec<u8>)> {
    let (Some(home), Some(me)) = (home(), identity::me()) else { return vec![] };
    home.own
        .iter()
        .filter_map(|h| clover_reader_core::unhex(h))
        .map(|cid| (id_of(&params_for(&me.persona, &cid)), cid))
        .collect()
}

/// Starts watching the collection with reference `r`. One the current contract
/// doesn't hold yet is looked for under the predecessor contracts
/// ([`carry_forward`]).
pub fn watch(r: &str) {
    if COLLS.peek().contains_key(r) {
        return;
    }
    let (raw, key) = match params_of(r).and_then(|raw| Ok((raw.clone(), contract_key(r)?))) {
        Ok(x) => x,
        Err(e) => {
            COLLS.write().insert(r.to_owned(), Coll { params: None, raw: vec![], state: None, content: Content::Bad(e) });
            return;
        }
    };
    BY_CONTRACT.with(|b| b.borrow_mut().insert(key.id().to_string(), r.to_owned()));
    COLLS.write().insert(
        r.to_owned(),
        Coll { params: Params::decode(&raw).ok(), raw: raw.clone(), state: None, content: Content::Loading },
    );
    let r = r.to_owned();
    spawn_forever(async move {
        match local::node().get(*key.id(), false, Some(true), 3).await {
            Ok(None) => {
                set_content(&r, Content::Missing);
                carry_forward(&r, raw).await;
            }
            Ok(Some(got)) => {
                apply(&r, &got.state);
            }
            Err(e) => set_content(&r, Content::Bad(e)),
        }
    });
}

/// freenet-migrate's backward probe (DESIGN.md §5 "Upgrades"): a collection
/// missing under the current contract may live under a predecessor's. The
/// newest one found is merged in and PUT under the current key; its owner's
/// signature covers the parameters, not the code, so it stays valid.
async fn carry_forward(r: &str, raw: Vec<u8>) {
    use freenet_migrate::{migrate_contract, Outcome, ProbeAnswer, ProbeIo, ProbeStateOps, SelectionPolicy};

    struct Ops(Vec<u8>);
    impl ProbeStateOps for Ops {
        type State = Option<collection::State>;
        fn decode(&self, bytes: &[u8]) -> Option<Self::State> {
            collection::State::decode_valid(&self.0, bytes).ok().map(Some)
        }
        fn is_real(&self, state: &Self::State) -> bool {
            state.is_some()
        }
        fn merge_with_local(&self, recovered: Self::State, local: &Self::State) -> Self::State {
            match recovered {
                Some(r) => Some(collection::merge(local.clone(), r)),
                None => local.clone(),
            }
        }
    }
    struct Io;
    impl ProbeIo for Io {
        type Error = String;
        async fn get(&mut self, id: freenet_stdlib::prelude::ContractInstanceId) -> Result<ProbeAnswer, String> {
            Ok(match local::node().get(id, false, None, 1).await {
                Ok(Some(got)) => ProbeAnswer::State(got.state),
                Ok(None) => ProbeAnswer::Absent,
                // silence is not absence: the probe retries on a later load
                Err(_) => ProbeAnswer::Unknown,
            })
        }
    }

    let params = freenet_stdlib::prelude::Parameters::from(raw.clone());
    let outcome = migrate_contract(
        Ops(raw.clone()),
        &mut Io,
        None,
        &params,
        crate::lineage::CONTRACT_LINEAGE,
        SelectionPolicy::NewestFirstWins,
    )
    .await;
    if let Ok(Outcome::Recovered { merged: Some(state), .. }) = outcome {
        let bytes = state.encode();
        apply(r, &bytes);
        if let Err(e) = local::node().put(COLLECTION_WASM, raw, bytes).await {
            problem(format!("could not carry a collection over to the current contract: {e}"));
        }
    }
}

fn set_content(id: &str, content: Content) {
    if let Some(c) = COLLS.write().get_mut(id) {
        c.content = content;
    }
}

/// A state the node sent for contract `contract_id`; false if it isn't a watched collection.
pub fn received(contract_id: &str, bytes: &[u8]) -> bool {
    match BY_CONTRACT.with(|b| b.borrow().get(contract_id).cloned()) {
        Some(r) => {
            apply(&r, bytes);
            true
        }
        None => false,
    }
}

/// Merges a state into collection `r` and opens it.
fn apply(r: &str, bytes: &[u8]) {
    let Some(coll) = COLLS.peek().get(r).cloned() else { return };
    if bytes.is_empty() {
        if coll.state.is_none() {
            set_content(r, Content::Missing);
        }
        return;
    }
    let incoming = match collection::State::decode_valid(&coll.raw, bytes) {
        Ok(s) => s,
        Err(e) => return set_content(r, Content::Bad(format!("invalid state: {e}"))),
    };
    let state = collection::merge(coll.state.clone(), incoming);
    let content = open(&coll.raw, coll.params.as_ref(), &state);
    if let Some(c) = COLLS.write().get_mut(r) {
        c.state = Some(state);
        c.content = content;
    }
}

fn open(raw: &[u8], params: Option<&Params>, state: &collection::State) -> Content {
    let plain = if state.is_public() {
        state.payload.clone()
    } else {
        let Some(p) = params else { return Content::Sealed };
        let Some(me) = identity::me().filter(|me| me.persona == p.persona) else {
            return Content::Sealed;
        };
        match seal::open(raw, &p.cid, state.version, &me.vault_key(), &state.payload) {
            Ok(b) => b,
            Err(_) => return Content::Sealed,
        }
    };
    match Collection::decode(&plain) {
        Ok(c) => Content::Open(c),
        Err(e) => Content::Bad(format!("unreadable collection: {e}")),
    }
}

/// Opens or closes private collections again (the sign-in changed).
pub fn reopen() {
    let colls: Vec<(String, Coll)> = COLLS.peek().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (id, c) in colls {
        if let Some(state) = &c.state {
            let content = open(&c.raw, c.params.as_ref(), state);
            if content != c.content {
                set_content(&id, content);
            }
        }
    }
}

/// Signs (and seals, if private) `content` as the next version of the
/// user's collection `cid`, and sends it.
pub async fn write(cid: &[u8], visibility: u8, content: Collection) -> Result<(), String> {
    let lock = WRITING.with(|w| w.clone());
    let _guard = lock.lock().await;
    write_locked(cid, visibility, content).await
}

async fn write_locked(cid: &[u8], visibility: u8, content: Collection) -> Result<(), String> {
    let me: Identity = identity::me().ok_or("sign in first")?;
    let raw = params_for(&me.persona, cid);
    let id = id_of(&raw);
    watch(&id);
    let held = COLLS.peek().get(&id).and_then(|c| c.state.clone());
    if held.as_ref().is_some_and(|s| s.is_public()) && visibility == PRIVATE {
        return Err("a public collection can't be made private again".into());
    }
    // ponytail: last writer wins per collection; versions from the clock keep
    // two devices' writes ordered by time.
    let version = held.as_ref().map_or(0, |s| s.version + 1).max(util::now_ms());
    let plain = content.encode();
    let payload = if visibility == PUBLIC {
        plain
    } else {
        seal::seal(&raw, cid, version, &me.vault_key(), util::random(), &plain)
    };
    let badge = if visibility == PUBLIC { me.badge.clone() } else { None };
    let state = collection::State::sign(&raw, version, me.cert.clone(), visibility, payload, badge, &me.app_key());
    let bytes = state.encode();
    let exists = held.is_some();
    // apply locally first, so the next edit starts from it
    apply(&id, &bytes);
    let r = if exists {
        local::node().update(node::contract_key(COLLECTION_WASM, &raw), bytes).await
    } else {
        local::node().put(COLLECTION_WASM, raw, bytes).await
    };
    r.map_err(|e| format!("could not save \"{}\": {e}", content.title))
}

/// Edits the user's collection `cid`, keeping its visibility. Holds the write
/// lock from reading to writing, so concurrent edits don't drop each other's
/// changes; an edit that changes nothing writes nothing.
pub async fn edit(cid: &[u8], f: impl FnOnce(&mut Collection)) -> Result<(), String> {
    let lock = WRITING.with(|w| w.clone());
    let _guard = lock.lock().await;
    let raw = my_params(cid).ok_or("sign in first")?;
    let id = id_of(&raw);
    watch(&id);
    // a collection still being looked up: wait for it (a missing one takes a few retries)
    for _ in 0..300 {
        if !matches!(get(&id).map(|c| c.content), Some(Content::Loading)) {
            break;
        }
        util::sleep(100).await;
    }
    let c = get(&id);
    let (mut content, visibility) = match &c {
        Some(c) => match &c.content {
            Content::Open(content) => (content.clone(), if c.is_public() { PUBLIC } else { PRIVATE }),
            Content::Missing => (Collection { v: 1, ..Default::default() }, if cid == INDEX { PUBLIC } else { PRIVATE }),
            Content::Loading => return Err("the network did not answer in 30 s; try again".into()),
            Content::Sealed => return Err("it is sealed under another key: sign in with the persona that owns it".into()),
            Content::Bad(e) => return Err(e.clone()),
        },
        None => (Collection { v: 1, ..Default::default() }, if cid == INDEX { PUBLIC } else { PRIVATE }),
    };
    let before = content.clone();
    f(&mut content);
    if content == before && c.as_ref().is_some_and(|c| c.state.is_some()) {
        return Ok(());
    }
    write_locked(cid, visibility, content).await
}

/// Creates the home collection if the network has none (first sign-in).
pub async fn ensure_home() {
    let Some(raw) = my_params(HOME) else { return };
    let id = id_of(&raw);
    watch(&id);
    let missing = matches!(get(&id).map(|c| c.content), Some(Content::Missing));
    if missing {
        if let Err(e) = edit(HOME, |c| c.title = "Home".into()).await {
            problem(format!("could not create your home collection: {e}"));
        }
    }
}

/// A new collection, listed in home, and in index if public. Returns its reference.
pub async fn create(title: &str, public: bool) -> Result<String, String> {
    let cid: [u8; 16] = util::random();
    let id = id_of(&my_params(&cid).ok_or("sign in first")?);
    let content = Collection { v: 1, title: title.trim().to_owned(), ..Default::default() };
    write(&cid, if public { PUBLIC } else { PRIVATE }, content).await?;
    edit(HOME, |h| h.own.push(util::hex(&cid))).await?;
    if public {
        edit(INDEX, |i| i.follows.push(id.clone())).await?;
    }
    Ok(id)
}

/// Makes the user's collection `cid` public, for good, and lists it in index.
pub async fn make_public(cid: &[u8], drop_follows: &[String]) -> Result<(), String> {
    let id = id_of(&my_params(cid).ok_or("sign in first")?);
    let mut content = get(&id).and_then(|c| c.open().cloned()).ok_or("the collection isn't open")?;
    content.follows.retain(|f| !drop_follows.contains(f));
    write(cid, PUBLIC, content).await?;
    edit(INDEX, |i| {
        if !i.follows.contains(&id) {
            i.follows.push(id.clone());
        }
    })
    .await
}

/// Deletes the user's collection `cid`: an empty tombstone (public stays
/// public), removed from home and index.
pub async fn delete(cid: &[u8]) -> Result<(), String> {
    let id = id_of(&my_params(cid).ok_or("sign in first")?);
    let public = get(&id).is_some_and(|c| c.is_public());
    let tombstone = Collection { v: 1, title: String::new(), ..Default::default() };
    write(cid, if public { PUBLIC } else { PRIVATE }, tombstone).await?;
    let hex = util::hex(cid);
    edit(HOME, |h| h.own.retain(|o| *o != hex)).await?;
    if public {
        edit(INDEX, |i| i.follows.retain(|f| *f != id)).await?;
    }
    Ok(())
}

pub async fn add_source(cid: &[u8], uri: &str, title: Option<String>) -> Result<(), String> {
    let source = clover_reader_core::source::Source::parse(uri)?;
    let uri = source.uri();
    edit(cid, |c| {
        if !c.sources.iter().any(|s| s.uri == uri) {
            c.sources.push(SourceEntry { uri, title, added: util::now_ms() });
        }
    })
    .await
}

/// Renames a source in collection `cid`; `None` (or blank) goes back to the feed's own title.
pub async fn rename_source(cid: &[u8], uri: &str, title: Option<String>) -> Result<(), String> {
    let title = title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    edit(cid, |c| {
        if let Some(s) = c.sources.iter_mut().find(|s| s.uri == uri) {
            s.title = title;
        }
    })
    .await
}

/// The title a collection gives `uri` (the first loaded one that names it).
pub fn given_title(uri: &str) -> Option<String> {
    COLLS.read().values().filter_map(|c| c.open()).find_map(|c| {
        c.sources.iter().find(|s| s.uri == uri).and_then(|s| s.title.clone()).filter(|t| !t.is_empty())
    })
}

pub async fn remove_source(cid: &[u8], uri: &str) -> Result<(), String> {
    edit(cid, |c| c.sources.retain(|s| s.uri != uri)).await
}

/// Follows collection `id` (a reference) from the user's collection `into`.
pub async fn follow(into: &[u8], id: &str) -> Result<(), String> {
    let id = &CollectionRef::parse(id)?.to_string();
    edit(into, |c| {
        if !c.follows.iter().any(|f| f == id) {
            c.follows.push(id.to_owned());
        }
    })
    .await
}

pub async fn unfollow(from: &[u8], id: &str) -> Result<(), String> {
    edit(from, |c| c.follows.retain(|f| f != id)).await
}

/// Collections reachable from `roots` through follows, up to
/// [`FOLLOW_DEPTH`] steps, each once (cycles stop): `(id, depth)`.
pub fn reachable(roots: &[String]) -> Vec<(String, usize)> {
    let colls = COLLS.read();
    let mut seen: BTreeSet<String> = roots.iter().cloned().collect();
    let mut queue: VecDeque<(String, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    let mut out = vec![];
    while let Some((id, depth)) = queue.pop_front() {
        out.push((id.clone(), depth));
        if depth >= FOLLOW_DEPTH {
            continue;
        }
        if let Some(c) = colls.get(&id).and_then(|c| c.open()) {
            for f in &c.follows {
                if seen.insert(f.clone()) {
                    queue.push_back((f.clone(), depth + 1));
                }
            }
        }
    }
    out
}

/// The user's roots: home and their own collections.
pub fn my_roots() -> Vec<String> {
    home_id().into_iter().chain(own().into_iter().map(|(id, _)| id)).collect()
}

/// Watches everything reachable from `roots` (call again as collections arrive).
pub fn watch_reachable(roots: &[String]) {
    for (id, _) in reachable(roots) {
        watch(&id);
    }
}

/// Every source in the collections reachable from `roots`, with the
/// collections listing it: uri → (title, collection references).
pub fn sources(roots: &[String]) -> BTreeMap<String, (Option<String>, Vec<String>)> {
    let reach = reachable(roots);
    let colls = COLLS.read();
    let mut out: BTreeMap<String, (Option<String>, Vec<String>)> = BTreeMap::new();
    for (id, _) in reach {
        if let Some(c) = colls.get(&id).and_then(|c| c.open()) {
            for s in &c.sources {
                let e = out.entry(s.uri.clone()).or_default();
                if e.0.is_none() {
                    e.0 = s.title.clone();
                }
                e.1.push(id.clone());
            }
        }
    }
    out
}
