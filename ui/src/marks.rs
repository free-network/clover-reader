//! Per-source marks kept in the delegate (DESIGN.md §6): read and starred
//! items, first-seen times, linked pages' dates, and starred items' content
//! (so a starred item outlives its feed's window).

use std::collections::{BTreeMap, BTreeSet};

use clover_extract::feed::TsSource;
use clover_extract::Doc;
use dioxus::prelude::*;
// app-level work (writes, lookups, saves) must outlive the view that started it
use dioxus::core::spawn_forever;
use serde::{Deserialize, Serialize};

use crate::{local, problem, util};

/// First-seen times are dropped this long after their item left the feed.
const FORGET_AFTER_MS: u64 = 90 * 24 * 3600 * 1000;
/// The list of sources with marks, for export.
const INDEX_KEY: &str = "marks";

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Marks {
    pub read: BTreeSet<String>,
    pub starred: BTreeMap<String, Kept>,
    /// Item key → when this reader first saw it (unix ms).
    pub seen: BTreeMap<String, u64>,
    /// Item key → when it was first missing from the feed.
    pub gone: BTreeMap<String, u64>,
    /// Item key → its linked Freenet page's date (DESIGN.md §4, step 3).
    pub page: BTreeMap<String, u64>,
}

/// A starred item, kept whole.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Kept {
    pub doc: Doc,
    pub ts_source: Option<TsSource>,
    pub updated: Option<u64>,
}

/// Source URI → its marks, as loaded.
pub static MARKS: GlobalSignal<BTreeMap<String, Marks>> = Global::new(BTreeMap::new);

fn key(uri: &str) -> String {
    format!("m:{}", util::hex(&blake3::hash(uri.as_bytes()).as_bytes()[..12]))
}

/// Loads a source's marks once.
pub async fn load(uri: &str) -> Marks {
    if let Some(m) = MARKS.peek().get(uri) {
        return m.clone();
    }
    let m = match local::get::<Marks>(&key(uri)).await {
        Ok(m) => m.unwrap_or_default(),
        Err(e) => {
            problem(format!("could not read the marks of {uri}: {e}"));
            Marks::default()
        }
    };
    MARKS.write().entry(uri.to_owned()).or_insert(m).clone()
}

/// Changes a source's marks and stores them.
pub fn update(uri: &str, f: impl FnOnce(&mut Marks)) {
    let m = {
        let mut all = MARKS.write();
        let m = all.entry(uri.to_owned()).or_default();
        f(m);
        m.clone()
    };
    let uri = uri.to_owned();
    spawn_forever(async move {
        if let Err(e) = local::put(&key(&uri), &m).await {
            problem(format!("could not save the marks of {uri}: {e}"));
        }
        remember(&uri).await;
    });
}

async fn remember(uri: &str) {
    let mut list: BTreeSet<String> = local::get(INDEX_KEY).await.ok().flatten().unwrap_or_default();
    if list.insert(uri.to_owned()) {
        if let Err(e) = local::put(INDEX_KEY, &list).await {
            problem(format!("could not save the marks index: {e}"));
        }
    }
}

/// Records which items a fetch saw: first-seen times for new ones, and
/// forgets those gone for [`FORGET_AFTER_MS`] (unless starred).
pub fn saw(uri: &str, keys: &[String]) {
    let now = util::now_ms();
    let current = MARKS.peek().get(uri).cloned().unwrap_or_default();
    let present: BTreeSet<&String> = keys.iter().collect();
    let new = keys.iter().any(|k| !current.seen.contains_key(k));
    let leaving = current.seen.keys().any(|k| !present.contains(k) && !current.gone.contains_key(k));
    let back = current.gone.keys().any(|k| present.contains(k));
    let stale = current.gone.values().any(|t| now.saturating_sub(*t) > FORGET_AFTER_MS);
    if !(new || leaving || back || stale) {
        return;
    }
    update(uri, |m| {
        for k in keys {
            m.seen.entry(k.clone()).or_insert(now);
        }
        let absent: Vec<String> = m.seen.keys().filter(|k| !present.contains(k)).cloned().collect();
        for k in absent {
            m.gone.entry(k).or_insert(now);
        }
        m.gone.retain(|k, _| !present.contains(k));
        let forget: Vec<String> =
            m.gone.iter().filter(|(_, t)| now.saturating_sub(**t) > FORGET_AFTER_MS).map(|(k, _)| k.clone()).collect();
        for k in forget {
            if !m.starred.contains_key(&k) {
                m.seen.remove(&k);
                m.read.remove(&k);
                m.page.remove(&k);
            }
            m.gone.remove(&k);
        }
    });
}

pub fn is_read(uri: &str, item: &str) -> bool {
    MARKS.read().get(uri).is_some_and(|m| m.read.contains(item))
}

pub fn is_starred(uri: &str, item: &str) -> bool {
    MARKS.read().get(uri).is_some_and(|m| m.starred.contains_key(item))
}

pub fn set_read(uri: &str, items: &[String], read: bool) {
    let all = MARKS.peek().get(uri).cloned().unwrap_or_default();
    if items.iter().all(|i| all.read.contains(i) == read) {
        return;
    }
    update(uri, |m| {
        for i in items {
            if read {
                m.read.insert(i.clone());
            } else {
                m.read.remove(i);
            }
        }
    });
}

pub fn toggle_star(uri: &str, kept: Kept) {
    let key = kept.doc.item_key.clone();
    update(uri, |m| {
        if m.starred.remove(&key).is_none() {
            m.starred.insert(key, kept);
        }
    });
}

/// Every source's marks, for an export file.
pub async fn export() -> Result<BTreeMap<String, Marks>, String> {
    let list: BTreeSet<String> = local::get(INDEX_KEY).await?.unwrap_or_default();
    let mut out = BTreeMap::new();
    for uri in list {
        out.insert(uri.clone(), load(&uri).await);
    }
    Ok(out)
}

pub async fn import(all: BTreeMap<String, Marks>) -> Result<(), String> {
    for (uri, m) in all {
        local::put(&key(&uri), &m).await?;
        MARKS.write().insert(uri.clone(), m);
        remember(&uri).await;
    }
    Ok(())
}
