//! Sources (DESIGN.md §3) and their items (§4): resolving a source URI to a
//! contract, picking the extractor, the timestamp chain, and subscriptions.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use clover_extract::classify::{self, Kind, Resolved};
use clover_extract::feed::{self, TsSource};
use clover_extract::{freenames, read, website, Doc};
use dioxus::prelude::*;
// app-level work (writes, lookups, saves) must outlive the view that started it
use dioxus::core::spawn_forever;
use clover_reader_core::source::Source;

use crate::marks::{self, Kept};
use crate::{local, node, util};

/// Linked pages whose dates one load looks up (DESIGN.md §4, step 3).
const PAGE_LOOKUPS: usize = 20;
/// A date this far ahead is shown but not sorted by (DESIGN.md §4).
const FUTURE_SLACK_MS: u64 = 24 * 3600 * 1000;

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Loading,
    Ready,
    /// Clearnet: listed, not fetched (clover-reader-bridge is not built, DESIGN.md §7).
    Clearnet,
    Failed(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub uri: String,
    pub doc: Doc,
    /// The date shown, and where it came from (DESIGN.md §4).
    pub ts: u64,
    pub ts_source: TsSource,
    pub updated: Option<u64>,
    /// What the timeline sorts by.
    pub sort_ts: u64,
    /// No longer in the feed: kept because it is starred.
    pub kept: bool,
}

impl Item {
    pub fn key(&self) -> &str {
        &self.doc.item_key
    }

    /// Unique across sources: for the URL.
    pub fn id(&self) -> String {
        format!("{}\u{1}{}", self.uri, self.doc.item_key)
    }

    pub fn title(&self) -> String {
        let t = self.doc.title.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
        // untitled posts (Mastodon, peeps): their first words
        let words: String = self.doc.text.split_whitespace().take(14).collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            "(untitled)".into()
        } else {
            words
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct FeedView {
    pub status: Status,
    pub title: String,
    /// The extractor kind (`clover_extract::kinds`).
    pub kind: Option<String>,
    pub contract: Option<String>,
    /// The feed file found or given inside a website.
    pub path: Option<String>,
    /// Every doc, for threads (native apps).
    pub docs: Vec<Doc>,
    /// What the timeline shows: top-level items, starred ones kept.
    pub items: Vec<Item>,
}

/// Source URI → what it holds.
pub static FEEDS: GlobalSignal<BTreeMap<String, FeedView>> = Global::new(BTreeMap::new);

thread_local! {
    /// Contract id → the sources reading it (to reload on change).
    static BY_CONTRACT: RefCell<BTreeMap<String, BTreeSet<String>>> = const { RefCell::new(BTreeMap::new()) };
    static RESOLVED: RefCell<Option<Resolved>> = const { RefCell::new(None) };
}

/// Loads `uri` unless it is loaded or loading.
pub fn ensure(uri: &str) {
    if !FEEDS.peek().contains_key(uri) {
        reload(uri);
    }
}

/// A subscribed contract changed: reload the sources reading it.
pub fn changed(contract: &str) -> bool {
    let uris = BY_CONTRACT.with(|b| b.borrow().get(contract).cloned());
    match uris {
        Some(uris) => {
            for u in uris {
                reload(&u);
            }
            true
        }
        None => false,
    }
}

pub fn reload(uri: &str) {
    {
        let mut feeds = FEEDS.write();
        let v = feeds.entry(uri.to_owned()).or_insert_with(|| FeedView {
            status: Status::Loading,
            title: String::new(),
            kind: None,
            contract: None,
            path: None,
            docs: vec![],
            items: vec![],
        });
        if v.status != Status::Ready {
            v.status = Status::Loading;
        }
    }
    let uri = uri.to_owned();
    spawn_forever(async move {
        let marks = marks::load(&uri).await;
        let result = match Source::parse(&uri) {
            Ok(Source::Clearnet { .. }) => {
                set(&uri, |v| {
                    v.status = Status::Clearnet;
                    v.items = items(&uri, &[], &marks);
                });
                return;
            }
            Ok(source) => fetch(&uri, source).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(f) => {
                let keys: Vec<String> = f.items.iter().map(|i| i.0.item_key.clone()).collect();
                marks::saw(&uri, &keys);
                let marks = marks::MARKS.peek().get(&uri).cloned().unwrap_or_default();
                let items = items(&uri, &f.items, &marks);
                let lookups = page_lookups(&items, &marks);
                set(&uri, |v| {
                    v.status = Status::Ready;
                    v.title = f.title;
                    v.kind = Some(f.kind);
                    v.contract = Some(f.contract);
                    v.path = f.path;
                    v.docs = f.docs;
                    v.items = items;
                });
                if !lookups.is_empty() {
                    page_dates(&uri, lookups).await;
                }
            }
            Err(e) => set(&uri, |v| v.status = Status::Failed(e)),
        }
    });
}

fn set(uri: &str, f: impl FnOnce(&mut FeedView)) {
    if let Some(v) = FEEDS.write().get_mut(uri) {
        f(v);
    }
}

struct Fetched {
    title: String,
    kind: String,
    contract: String,
    path: Option<String>,
    docs: Vec<Doc>,
    /// `(doc, ts_source, updated)` of the timeline's items.
    items: Vec<(Doc, Option<TsSource>, Option<u64>)>,
}

async fn fetch(uri: &str, source: Source) -> Result<Fetched, String> {
    let (contract, path) = match source {
        Source::Freenet { contract, path } => (contract, path),
        Source::Name { name, rest } => resolve_name(&name, rest).await?,
        Source::Clearnet { .. } => unreachable!("handled by the caller"),
    };
    BY_CONTRACT.with(|b| b.borrow_mut().entry(contract.clone()).or_default().insert(uri.to_owned()));
    let got = local::node()
        .get(node::instance_id(&contract)?, true, Some(false), 3)
        .await?
        .ok_or("not found on the network")?;
    let (code_hash, params) = got.code.ok_or("the node returned the state without its contract")?;
    let state = got.state;

    if let Some(path) = path {
        if !website::is_webapp(&state) {
            return Err(format!("{contract} is not a website, so it has no file {path}"));
        }
        let bytes = website::read_file(&state, &path)
            .map_err(|e| e.to_string())?
            .ok_or(format!("the site has no file {path}"))?;
        return from_feed(&bytes, &contract, Some(path));
    }
    let resolved = resolved_pointers().await;
    let kind = classify::classify(&contract, &code_hash, &state, &resolved, || Ok(None)).map_err(|e| e.to_string())?;
    match kind {
        Kind::Website => {
            let candidates = discovered(&contract, &state);
            for p in &candidates {
                if let Ok(Some(bytes)) = website::read_file(&state, p) {
                    if feed::is_feed(&bytes) {
                        if let Ok(f) = from_feed(&bytes, &contract, Some(p.clone())) {
                            return Ok(f);
                        }
                    }
                }
            }
            Err(format!("no feed found in this site (looked for {})", candidates.join(", ")))
        }
        Kind::Feed => from_feed(&state, &contract, None),
        kind => {
            let name = kind.name();
            let docs = read::read(name, &contract, &code_hash, &state, &params).map_err(|e| e.to_string())?;
            let title = docs
                .iter()
                .find(|d| d.kind == clover_extract::DocKind::Profile && !d.title.is_empty())
                .or_else(|| docs.iter().find(|d| d.kind == clover_extract::DocKind::Room && !d.title.is_empty()))
                .map(|d| d.title.clone())
                .unwrap_or_else(|| name.replace('-', " "));
            let items = docs
                .iter()
                .filter(|d| d.reply_to.is_none() && d.kind != clover_extract::DocKind::Profile && !d.text.trim().is_empty())
                .map(|d| (d.clone(), d.ts.map(|_| TsSource::Published), None))
                .collect();
            Ok(Fetched { title, kind: name.into(), contract, path: None, docs, items })
        }
    }
}

fn from_feed(bytes: &[u8], contract: &str, path: Option<String>) -> Result<Fetched, String> {
    let base = match &path {
        Some(p) => format!("freenet:{contract}/{p}"),
        None => format!("freenet:{contract}"),
    };
    let f = feed::parse(bytes, Some(&base)).map_err(|e| format!("not a readable feed: {e:#}"))?;
    Ok(Fetched {
        title: f.title,
        kind: clover_extract::kinds::FEED.into(),
        contract: contract.into(),
        path,
        docs: f.items.iter().map(|i| i.doc.clone()).collect(),
        items: f.items.into_iter().map(|i| (i.doc, i.ts_source, i.updated)).collect(),
    })
}

/// Where a site's feed may be: its `<link rel="alternate">`s, then the usual paths.
fn discovered(contract: &str, state: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    if let Ok(Some(html)) = website::read_file(state, "index.html") {
        for href in feed::discover(&String::from_utf8_lossy(&html)) {
            let own = [format!("freenet:{contract}/"), format!("/v1/contract/web/{contract}/")];
            let rel = own.iter().find_map(|p| href.strip_prefix(p.as_str())).map(str::to_owned).or_else(|| {
                (!href.contains(':')).then(|| href.trim_start_matches("./").trim_start_matches('/').to_owned())
            });
            if let Some(r) = rel.filter(|r| !r.is_empty()) {
                out.push(r);
            }
        }
    }
    for p in feed::COMMON_PATHS {
        if !out.iter().any(|o| o == p) {
            out.push(p.into());
        }
    }
    out
}

/// FreeNames: `name` → its owner's zone → the record (a sub-name if `rest`
/// starts with one, else the root) → contract, and what remains of the path.
async fn resolve_name(name: &str, rest: Option<String>) -> Result<(String, Option<String>), String> {
    let registry = local::node()
        .get(node::instance_id(&freenames::registry_id())?, false, None, 2)
        .await?
        .ok_or("the FreeNames registry is not on the network")?;
    let (_, owners) = freenames::extract_registry(&registry.state).map_err(|e| e.to_string())?;
    let owner = owners.iter().find(|(n, _)| n == name).map(|(_, o)| o.clone()).ok_or(format!("no FreeNames name {name}"))?;
    let zone_id = freenames::zone_id(&owner).map_err(|e| e.to_string())?;
    let zone = local::node()
        .get(node::instance_id(&zone_id)?, false, None, 2)
        .await?
        .ok_or(format!("{name}'s zone is not on the network"))?;
    let ex = freenames::extract_zone(&zone.state, name).map_err(|e| e.to_string())?;
    let target = |alias: &str| ex.aliases.iter().find(|a| a.name == alias).map(|a| a.target.clone());
    if let Some(r) = &rest {
        let (first, tail) = r.split_once('/').map_or((r.as_str(), None), |(f, t)| (f, Some(t.to_owned())));
        if let Some(t) = target(&format!("{name}/{first}")) {
            return Ok((t, tail.filter(|t| !t.is_empty())));
        }
    }
    let t = target(name).ok_or(format!("{name} points nowhere"))?;
    Ok((t, rest))
}

/// The code hashes River, Atlas and Delta's pointers name, looked up once.
async fn resolved_pointers() -> Resolved {
    if let Some(r) = RESOLVED.with(|r| r.borrow().clone()) {
        return r;
    }
    use clover_extract::{atlas, delta, river};
    use freenet_migrate::pointer::PointerFloor;
    let state = |id: &'static str| async move {
        let i = node::instance_id(id).ok()?;
        local::node().get(i, false, None, 1).await.ok().flatten().map(|g| g.state)
    };
    let mut r = Resolved::default();
    if let Some(s) = state(river::ROOM_POINTER_ID).await {
        r.river_room = river::room_code_hash_from_pointer(&s).ok();
    }
    if let Some(s) = state(atlas::INDEX_POINTER_ID).await {
        r.atlas_index = atlas::resolve_index_pointer(&s, PointerFloor::never_resolved())
            .ok()
            .map(|x| bs58::encode(x.code_hash).into_string());
    }
    if let Some(s) = state(delta::SITE_POINTER_ID).await {
        r.delta_site = delta::resolve_site_pointer(&s, PointerFloor::never_resolved())
            .ok()
            .map(|x| bs58::encode(x.code_hash).into_string());
    }
    RESOLVED.with(|c| *c.borrow_mut() = Some(r.clone()));
    r
}

/// The timeline's items: each with its date, where the date came from and
/// what it sorts by (DESIGN.md §4), plus starred items that left the feed.
fn items(uri: &str, fetched: &[(Doc, Option<TsSource>, Option<u64>)], marks: &marks::Marks) -> Vec<Item> {
    let now = util::now_ms();
    let present: BTreeSet<&str> = fetched.iter().map(|(d, _, _)| d.item_key.as_str()).collect();
    let mut out: Vec<Item> = fetched
        .iter()
        .map(|(doc, src, updated)| item(uri, doc.clone(), *src, *updated, marks, now, false))
        .collect();
    out.extend(
        marks
            .starred
            .values()
            .filter(|k| !present.contains(k.doc.item_key.as_str()))
            .map(|k| item(uri, k.doc.clone(), k.ts_source, k.updated, marks, now, true)),
    );
    out
}

fn item(uri: &str, doc: Doc, src: Option<TsSource>, updated: Option<u64>, m: &marks::Marks, now: u64, kept: bool) -> Item {
    let seen = m.seen.get(&doc.item_key).copied().unwrap_or(now);
    let (ts, ts_source) = match (doc.ts, src, m.page.get(&doc.item_key)) {
        (Some(t), Some(s), _) => (t, s),
        (Some(t), None, _) => (t, TsSource::Published),
        (None, _, Some(p)) => (*p, TsSource::Page),
        (None, _, None) => (seen, TsSource::Seen),
    };
    let sort_ts = if ts > now + FUTURE_SLACK_MS { seen } else { ts };
    Item { uri: uri.to_owned(), doc, ts, ts_source, updated, sort_ts, kept }
}

/// Undated items linking to a Freenet page whose date isn't known yet.
fn page_lookups(items: &[Item], m: &marks::Marks) -> Vec<(String, String, String)> {
    items
        .iter()
        .filter(|i| i.ts_source == TsSource::Seen && !m.page.contains_key(i.key()))
        .filter_map(|i| {
            let rest = i.doc.link.strip_prefix("freenet:")?.trim_start_matches('/');
            let (id, path) = rest.split_once('/').unwrap_or((rest, ""));
            if !clover_reader_core::source::is_contract_id(id) {
                return None;
            }
            let path = path.split(['?', '#']).next().unwrap_or("");
            let path = if path.is_empty() || path.ends_with('/') { format!("{path}index.html") } else { path.to_owned() };
            Some((i.key().to_owned(), id.to_owned(), path))
        })
        .take(PAGE_LOOKUPS)
        .collect()
}

/// Looks up linked pages' own dates (DESIGN.md §4, step 3), then re-dates.
async fn page_dates(uri: &str, lookups: Vec<(String, String, String)>) {
    let mut found = BTreeMap::new();
    let mut sites: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for (key, id, path) in lookups {
        if !sites.contains_key(&id) {
            let state = match node::instance_id(&id) {
                Ok(i) => local::node().get(i, false, None, 1).await.ok().flatten().map(|g| g.state),
                Err(_) => None,
            };
            sites.insert(id.clone(), state);
        }
        let Some(Some(state)) = sites.get(&id) else { continue };
        if let Ok(Some(html)) = website::read_file(state, &path) {
            if let Some(ts) = website::page_date(&String::from_utf8_lossy(&html)) {
                found.insert(key, ts);
            }
        }
    }
    if found.is_empty() {
        return;
    }
    marks::update(uri, |m| m.page.extend(found));
    let m = marks::MARKS.peek().get(uri).cloned().unwrap_or_default();
    let now = util::now_ms();
    set(uri, |v| {
        for i in v.items.iter_mut().filter(|i| i.ts_source == TsSource::Seen) {
            *i = item(uri, i.doc.clone(), None, i.updated, &m, now, i.kept);
        }
    });
}

/// Keeps a starred item whole (DESIGN.md §6).
pub fn star(item: &Item) {
    marks::toggle_star(&item.uri, Kept { doc: item.doc.clone(), ts_source: Some(item.ts_source), updated: item.updated });
}

/// The thread an item is in (native apps' replies), as `(doc, depth)`.
pub fn thread(uri: &str, key: &str) -> Vec<(Doc, usize)> {
    let feeds = FEEDS.read();
    let Some(v) = feeds.get(uri) else { return vec![] };
    read::thread(&v.docs, key).into_iter().map(|(d, depth)| (d.clone(), depth)).collect()
}

/// Every item of `uris`, newest first. One feed reached through several
/// sources (a site, and its feed file by path) shows its items once.
pub fn timeline(uris: &BTreeSet<String>) -> Vec<Item> {
    let feeds = FEEDS.read();
    let mut seen = BTreeSet::new();
    let mut all: Vec<Item> = vec![];
    for (uri, v) in uris.iter().filter_map(|u| Some((u, feeds.get(u)?))) {
        // what the source resolved to: the same contract and file is the same feed
        let feed = match (&v.contract, &v.path) {
            (Some(c), p) => format!("{c}/{}", p.as_deref().unwrap_or("")),
            (None, _) => uri.clone(),
        };
        for i in &v.items {
            if seen.insert((feed.clone(), i.key().to_owned())) {
                all.push(i.clone());
            }
        }
    }
    all.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts).then_with(|| a.id().cmp(&b.id())));
    all
}
