//! Collections (DESIGN.md §5): every collection contract this page watches,
//! opened when it can be, and the signed (and sealed) writes to the user's own.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dioxus::prelude::*;
use futures::lock::Mutex;
use clover_reader_core::collection::{self, Collection, SourceEntry, PRIVATE, PUBLIC};
use clover_reader_core::{seal, Params, HOME, INDEX};

use crate::identity::{self, Identity};
use crate::{local, node, problem, util, vault};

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

/// Contract id (base58) → collection.
pub static COLLS: GlobalSignal<BTreeMap<String, Coll>> = Global::new(BTreeMap::new);

thread_local! {
    /// Writes one at a time: each starts from the state the last one left.
    static WRITING: std::rc::Rc<Mutex<()>> = std::rc::Rc::new(Mutex::new(()));
}

pub fn id_of(raw_params: &[u8]) -> String {
    node::contract_key(COLLECTION_WASM, raw_params).id().to_string()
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

/// The user's own collections other than home: `(id, cid)`.
pub fn own() -> Vec<(String, Vec<u8>)> {
    let (Some(home), Some(me)) = (home(), identity::me()) else { return vec![] };
    home.own
        .iter()
        .filter_map(|h| clover_reader_core::unhex(h))
        .map(|cid| (id_of(&params_for(&me.persona, &cid)), cid))
        .collect()
}

/// Starts watching collection `id`. Without `raw` params, they come with the
/// contract code (followed collections are known by id only).
pub fn watch(id: &str, raw: Option<Vec<u8>>) {
    let params = raw.as_deref().and_then(|r| Params::decode(r).ok());
    if let Some(c) = COLLS.peek().get(id) {
        // first watched by id only (and not found): take the params now known
        if c.params.is_none() && params.is_some() {
            if let Some(c) = COLLS.write().get_mut(id) {
                c.params = params;
                c.raw = raw.unwrap_or_default();
            }
        }
        return;
    }
    COLLS.write().insert(
        id.to_owned(),
        Coll { params, raw: raw.clone().unwrap_or_default(), state: None, content: Content::Loading },
    );
    let id = id.to_owned();
    spawn(async move {
        let instance = match node::instance_id(&id) {
            Ok(i) => i,
            Err(e) => return set_content(&id, Content::Bad(e)),
        };
        match local::node().get(instance, raw.is_none(), Some(true), 3).await {
            Ok(None) => set_content(&id, Content::Missing),
            Ok(Some(got)) => {
                if let Some((code_hash, p)) = got.code {
                    let ours = freenet_stdlib::prelude::ContractCode::from(COLLECTION_WASM.to_vec()).hash_str();
                    if code_hash != ours {
                        return set_content(&id, Content::Bad("not an clover-reader collection".into()));
                    }
                    let params = Params::decode(&p).ok();
                    if let Some(c) = COLLS.write().get_mut(&id) {
                        c.params = params;
                        c.raw = p;
                    }
                }
                received(&id, &got.state);
            }
            Err(e) => set_content(&id, Content::Bad(e)),
        }
    });
}

fn set_content(id: &str, content: Content) {
    if let Some(c) = COLLS.write().get_mut(id) {
        c.content = content;
    }
}

/// A collection state arrived; false if `id` isn't a watched collection.
pub fn received(id: &str, bytes: &[u8]) -> bool {
    let Some(coll) = COLLS.peek().get(id).cloned() else { return false };
    if bytes.is_empty() {
        if coll.state.is_none() {
            set_content(id, Content::Missing);
        }
        return true;
    }
    let incoming = match collection::State::decode_valid(&coll.raw, bytes) {
        Ok(s) => s,
        Err(e) => {
            set_content(id, Content::Bad(format!("invalid state: {e}")));
            return true;
        }
    };
    let state = collection::merge(coll.state.clone(), incoming);
    let content = open(&coll.raw, coll.params.as_ref(), &state);
    if let Some(c) = COLLS.write().get_mut(id) {
        c.state = Some(state);
        c.content = content;
    }
    true
}

fn open(raw: &[u8], params: Option<&Params>, state: &collection::State) -> Content {
    let plain = if state.is_public() {
        state.payload.clone()
    } else {
        let Some(p) = params else { return Content::Sealed };
        let mine = identity::me().is_some_and(|me| me.persona == p.persona);
        if !mine {
            return Content::Sealed;
        }
        match seal::open(raw, &p.cid, state.version, &vault::KEYRING.peek(), &state.payload) {
            Ok(b) => b,
            Err(_) => return Content::Sealed,
        }
    };
    match Collection::decode(&plain) {
        Ok(c) => Content::Open(c),
        Err(e) => Content::Bad(format!("unreadable collection: {e}")),
    }
}

/// Opens private collections again (the keyring changed).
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

/// Moves the user's private collections sealed under an older vault key to
/// the current one (after a rotation).
pub async fn reseal() {
    let Some(current) = vault::current() else { return };
    let current_id = seal::vault_id(&current);
    let mine: Vec<(Vec<u8>, Coll)> = COLLS
        .peek()
        .values()
        .filter(|c| c.is_mine() && c.state.as_ref().is_some_and(|s| !s.is_public()))
        .filter_map(|c| Some((c.params.as_ref()?.cid.clone(), c.clone())))
        .collect();
    for (cid, c) in mine {
        let sealed_under = c.state.as_ref().and_then(|s| s.payload.get(..8).map(|b| b.to_vec()));
        if sealed_under.as_deref() != Some(current_id.as_slice()) {
            if let Some(content) = c.open().cloned() {
                if let Err(e) = write(&cid, PRIVATE, content).await {
                    problem(format!("could not move \"{}\" to the new vault key: {e}", c.title()));
                }
            }
        }
    }
}

/// Signs (and seals, if private) `content` as the next version of the
/// user's collection `cid`, and sends it.
pub async fn write(cid: &[u8], visibility: u8, content: Collection) -> Result<(), String> {
    let lock = WRITING.with(|w| w.clone());
    let _guard = lock.lock().await;
    let me: Identity = identity::me().ok_or("sign in first")?;
    let raw = params_for(&me.persona, cid);
    let id = id_of(&raw);
    watch(&id, Some(raw.clone()));
    let held = COLLS.peek().get(&id).and_then(|c| c.state.clone());
    debug_assert!(COLLS.peek().get(&id).is_some_and(|c| c.params.is_some()));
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
        let v = vault::current().ok_or("this device doesn't hold your vault key yet")?;
        seal::seal(&raw, cid, version, &v, util::random(), &plain)
    };
    let badge = if visibility == PUBLIC { me.badge.clone() } else { None };
    let state = collection::State::sign(&raw, version, me.cert.clone(), visibility, payload, badge, &me.app_key());
    let bytes = state.encode();
    let exists = held.is_some();
    // apply locally first, so the next edit starts from it
    received(&id, &bytes);
    let r = if exists {
        local::node().update(node::contract_key(COLLECTION_WASM, &raw), bytes).await
    } else {
        local::node().put(COLLECTION_WASM, raw, bytes).await
    };
    r.map_err(|e| format!("could not save \"{}\": {e}", content.title))
}

/// Edits the user's collection `cid`, keeping its visibility.
pub async fn edit(cid: &[u8], f: impl FnOnce(&mut Collection)) -> Result<(), String> {
    let raw = my_params(cid).ok_or("sign in first")?;
    let c = get(&id_of(&raw));
    let (mut content, visibility) = match &c {
        Some(c) => match &c.content {
            Content::Open(content) => (content.clone(), if c.is_public() { PUBLIC } else { PRIVATE }),
            Content::Missing => (Collection { v: 1, ..Default::default() }, if cid == INDEX { PUBLIC } else { PRIVATE }),
            Content::Loading => return Err("still loading; try again in a moment".into()),
            Content::Sealed => return Err("this device can't open it yet (waiting for your vault key)".into()),
            Content::Bad(e) => return Err(e.clone()),
        },
        None => (Collection { v: 1, ..Default::default() }, if cid == INDEX { PUBLIC } else { PRIVATE }),
    };
    f(&mut content);
    write(cid, visibility, content).await
}

/// Creates the home collection if the network has none (first sign-in).
pub async fn ensure_home() {
    let Some(raw) = my_params(HOME) else { return };
    let id = id_of(&raw);
    watch(&id, Some(raw));
    let missing = matches!(get(&id).map(|c| c.content), Some(Content::Missing));
    if missing && vault::current().is_some() {
        if let Err(e) = edit(HOME, |c| c.title = "Home".into()).await {
            problem(format!("could not create your home collection: {e}"));
        }
    }
}

/// A new private collection, listed in home. Returns its contract id.
pub async fn create(title: &str) -> Result<String, String> {
    let cid: [u8; 16] = util::random();
    let content = Collection { v: 1, title: title.trim().to_owned(), ..Default::default() };
    write(&cid, PRIVATE, content).await?;
    edit(HOME, |h| h.own.push(util::hex(&cid))).await?;
    Ok(id_of(&my_params(&cid).ok_or("sign in first")?))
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

pub async fn remove_source(cid: &[u8], uri: &str) -> Result<(), String> {
    edit(cid, |c| c.sources.retain(|s| s.uri != uri)).await
}

pub async fn follow(into: &[u8], id: &str) -> Result<(), String> {
    node::instance_id(id)?;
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
        if !COLLS.peek().contains_key(&id) {
            // our own come with known params; others by id
            let mine = [HOME.to_vec(), INDEX.to_vec()]
                .into_iter()
                .chain(own().into_iter().map(|(_, cid)| cid))
                .find(|cid| my_params(cid).is_some_and(|p| id_of(&p) == id));
            watch(&id, mine.and_then(|cid| my_params(&cid)));
        }
    }
}

/// Every source in the collections reachable from `roots`, with the
/// collections listing it: uri → (title, collection ids).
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
