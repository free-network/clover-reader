//! The page (DESIGN.md §8): header, sidebar, timeline and reader,
//! collection and persona pages, adding sources, the account and backups.
//! Routes live in the URL's `#…`.

use std::collections::{BTreeMap, BTreeSet};

use clover_extract::feed::TsSource;
use dioxus::prelude::*;
// app-level work (writes, lookups, saves) must outlive the view that started it
use dioxus::core::spawn_forever;
use clover_reader_core::collection::Collection;
use clover_reader_core::source::Source;
use clover_reader_core::{Key, HOME, INDEX};
use serde::{Deserialize, Serialize};

use crate::feeds::{self, Item, Status, FEEDS};
use crate::identity::{self, IDENTITY};
use crate::marks::{self, MARKS};
use crate::store::{self, Content, COLLS};
use crate::{problem, rich, util, CONNECTED, HASH, PROBLEMS};

// ---- routes ----

#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    All,
    Starred,
    Source(String),
    Collection(String),
    Persona(Key),
    Account,
    Add,
}

/// `#<route>[&i=<item id>]`.
pub fn parse(hash: &str) -> (Route, Option<String>) {
    let mut parts = hash.split('&');
    let head = parts.next().unwrap_or("");
    let item = parts.find_map(|p| p.strip_prefix("i=")).map(util::decode_uri);
    let route = if let Some(u) = head.strip_prefix("s=") {
        Route::Source(util::decode_uri(u))
    } else if let Some(c) = head.strip_prefix("c=") {
        Route::Collection(c.to_owned())
    } else if let Some(p) = head.strip_prefix("p=").and_then(clover_reader_core::unhex).and_then(|b| b.try_into().ok()) {
        Route::Persona(p)
    } else {
        match head {
            "starred" => Route::Starred,
            "account" => Route::Account,
            "add" => Route::Add,
            _ => Route::All,
        }
    };
    (route, item)
}

/// The collection a route shows, so its sources load too.
pub fn route_collection(hash: &str) -> Option<String> {
    match parse(hash).0 {
        Route::Collection(id) => Some(id),
        Route::Persona(p) => Some(store::index_id(&p)),
        _ => None,
    }
}

fn route_hash(r: &Route) -> String {
    match r {
        Route::All => "all".into(),
        Route::Starred => "starred".into(),
        Route::Source(u) => format!("s={}", util::encode_uri(u)),
        Route::Collection(c) => format!("c={c}"),
        Route::Persona(p) => format!("p={}", util::hex(p)),
        Route::Account => "account".into(),
        Route::Add => "add".into(),
    }
}

fn go(r: &Route) {
    util::set_hash(&route_hash(r));
}

// ---- helpers ----

/// The title a collection gave the source (`given`, else any loaded one's),
/// else the feed's own, else the URI.
fn source_title(uri: &str, given: Option<&str>) -> String {
    given
        .map(str::to_owned)
        .filter(|t| !t.is_empty())
        .or_else(|| store::given_title(uri))
        .or_else(|| FEEDS.read().get(uri).map(|f| f.title.clone()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| uri.to_owned())
}

fn unread(uris: &BTreeSet<String>) -> usize {
    let marks = MARKS.read();
    feeds::timeline(uris)
        .iter()
        .filter(|i| !marks.get(&i.uri).is_some_and(|m| m.read.contains(i.key())))
        .count()
}

fn uris_of(roots: &[String]) -> BTreeSet<String> {
    store::sources(roots).into_keys().collect()
}

/// The user's collections to add a source to: `(cid, title)`, home first.
fn my_collections() -> Vec<(Vec<u8>, String)> {
    let mut out = vec![(HOME.to_vec(), "Home".to_string())];
    for (id, cid) in store::own() {
        let title = store::get(&id).map(|c| c.title()).unwrap_or_else(|| "…".into());
        out.push((cid, title));
    }
    out
}

fn run(fut: impl std::future::Future<Output = Result<(), String>> + 'static) {
    spawn_forever(async move {
        if let Err(e) = fut.await {
            problem(e);
        }
    });
}

// ---- layout ----

#[component]
pub fn Layout() -> Element {
    let (route, item) = parse(&HASH.read());
    rsx! {
        div { class: "app",
            Header {}
            Problems {}
            div { class: "body",
                Sidebar { route: route.clone() }
                main { class: "content",
                    match route.clone() {
                        Route::All => rsx! {
                            Timeline { title: "All items".to_string(), uris: uris_of(&store::my_roots()).into_iter().collect::<Vec<_>>(), starred: false, route: route.clone(), item: item.clone() }
                        },
                        Route::Starred => rsx! {
                            Timeline { title: "Starred".to_string(), uris: MARKS.read().iter().filter(|(_, m)| !m.starred.is_empty()).map(|(u, _)| u.clone()).collect::<Vec<_>>(), starred: true, route: route.clone(), item: item.clone() }
                        },
                        Route::Source(uri) => rsx! {
                            SourcePage { uri: uri.clone(), route: route.clone(), item: item.clone() }
                        },
                        Route::Collection(id) => rsx! {
                            CollectionPage { id: id.clone(), route: route.clone(), item: item.clone() }
                        },
                        Route::Persona(p) => rsx! { PersonaPage { persona: p } },
                        Route::Account => rsx! { AccountPage {} },
                        Route::Add => rsx! { AddPage {} },
                    }
                }
            }
        }
    }
}

#[component]
fn Header() -> Element {
    let me = IDENTITY.read().clone();
    let up = CONNECTED();
    rsx! {
        header { class: "header",
            a { class: "brand", href: "#all", "data-freenet-no-intercept": "true",
                // the Clover Reader mark: feed arcs in four directions
                svg { view_box: "0 0 64 64", fill: "none", stroke: "#f97316", stroke_width: "4", stroke_linecap: "round", "aria-hidden": "true",
                    circle { cx: "32", cy: "32", r: "4", fill: "#f97316", stroke: "none" }
                    path { d: "M32 20 A12 12 0 0 1 44 32" }
                    path { d: "M44 32 A12 12 0 0 1 32 44" }
                    path { d: "M32 44 A12 12 0 0 1 20 32" }
                    path { d: "M20 32 A12 12 0 0 1 32 20" }
                    path { d: "M38 10 A22 22 0 0 1 54 26" }
                    path { d: "M54 38 A22 22 0 0 1 38 54" }
                    path { d: "M26 54 A22 22 0 0 1 10 38" }
                    path { d: "M10 26 A22 22 0 0 1 26 10" }
                }
                "Clover Reader"
            }
            span { class: if up { "dot up" } else { "dot down" } }
            span { class: "status", if up { "Connected" } else { "Connecting…" } }
            span { class: "spacer" }
            match me {
                Some(me) => rsx! {
                    a { class: "me", href: "#p={util::hex(&me.persona)}", "data-freenet-no-intercept": "true",
                        Avatar { persona: me.persona }
                        span { "{identity::name(&me.persona)}" }
                    }
                    a { class: "link-button", href: "#account", "data-freenet-no-intercept": "true", "Account" }
                },
                None => rsx! {
                    button { class: "primary", r#type: "button", onclick: move |_| identity::sign_in(), "Sign in with Viso" }
                },
            }
        }
    }
}

#[component]
fn Avatar(persona: Key) -> Element {
    match identity::avatar(&persona) {
        Some(url) => rsx! { img { class: "avatar", src: "{url}", alt: "" } },
        None => rsx! { span { class: "avatar", style: "background: {util::color(&persona)}" } },
    }
}

#[component]
fn Problems() -> Element {
    let list = PROBLEMS.read().clone();
    rsx! {
        if !list.is_empty() {
            ul { class: "problems", role: "status",
                for (i, p) in list.into_iter().enumerate() {
                    li { key: "{i}",
                        span { "{p}" }
                        button { class: "link-button", r#type: "button", onclick: move |_| { PROBLEMS.write().remove(i); }, "Dismiss" }
                    }
                }
            }
        }
    }
}

#[component]
fn Sidebar(route: Route) -> Element {
    let me = IDENTITY.read().clone();
    let home = store::home();
    let own = store::own();
    let all = uris_of(&store::my_roots());
    let all_unread = unread(&all);
    let mut new_title = use_signal(String::new);
    let mut new_public = use_signal(|| false);
    let link = |r: Route, label: String, extra: Option<String>| {
        let class = if r == route { "nav active" } else { "nav" };
        rsx! {
            a { class: "{class}", href: "#{route_hash(&r)}", "data-freenet-no-intercept": "true",
                span { class: "nav-label", "{label}" }
                if let Some(x) = extra { span { class: "count", "{x}" } }
            }
        }
    };
    rsx! {
        nav { class: "sidebar",
            {link(Route::All, "All items".into(), (all_unread > 0).then(|| all_unread.to_string()))}
            {link(Route::Starred, "★ Starred".into(), None)}
            a { class: "nav add", href: "#add", "data-freenet-no-intercept": "true", "+ Add a source" }
            if me.is_some() {
                h3 { "Your collections" }
                if let Some(home_id) = store::home_id() {
                    {link(Route::Collection(home_id), "🔒 Home".into(), None)}
                }
                for (id, _) in own.iter() {
                    {
                        let c = store::get(id);
                        let title = c.as_ref().map(|c| c.title()).unwrap_or_default();
                        let icon = if c.as_ref().is_some_and(|c| c.is_public()) { "🌐" } else { "🔒" };
                        let n = unread(&uris_of(std::slice::from_ref(id)));
                        link(Route::Collection(id.clone()), format!("{icon} {title}"), (n > 0).then(|| n.to_string()))
                    }
                }
                form {
                    class: "new-collection",
                    onsubmit: move |e: FormEvent| {
                        e.prevent_default();
                        let (t, public) = (new_title(), new_public());
                        if t.trim().is_empty() {
                            return;
                        }
                        new_title.set(String::new());
                        new_public.set(false);
                        spawn_forever(async move {
                            match store::create(&t, public).await {
                                Ok(id) => go(&Route::Collection(id)),
                                Err(e) => problem(e),
                            }
                        });
                    },
                    input { r#type: "text", placeholder: "New collection", "aria-label": "New collection", value: "{new_title}", oninput: move |e| new_title.set(e.value()) }
                    button { r#type: "submit", "Create" }
                    label { title: "Anyone can read and follow it, and it can't be made private later",
                        input { r#type: "checkbox", checked: new_public(), onchange: move |e| new_public.set(e.checked()) }
                        " Public (can't be made private later)"
                    }
                }
                if let Some(h) = home.as_ref().filter(|h| !h.follows.is_empty()) {
                    h3 { "Following" }
                    for id in h.follows.iter() {
                        {
                            let title = store::get(id).map(|c| c.title()).unwrap_or_else(|| util::short(id));
                            let n = unread(&uris_of(std::slice::from_ref(id)));
                            link(Route::Collection(id.clone()), title, (n > 0).then(|| n.to_string()))
                        }
                    }
                }
            } else {
                p { class: "hint", "Sign in with Viso to keep collections. You can read sources and public collections without signing in." }
            }
        }
    }
}

// ---- timeline and reader ----

#[component]
fn Timeline(title: String, uris: Vec<String>, starred: bool, route: Route, item: Option<String>) -> Element {
    let set: BTreeSet<String> = uris.iter().cloned().collect();
    let mut items = feeds::timeline(&set);
    if starred {
        items.retain(|i| marks::is_starred(&i.uri, i.key()));
    }
    let loading = {
        let f = FEEDS.read();
        set.iter().filter(|u| f.get(*u).is_none_or(|v| v.status == Status::Loading)).count()
    };
    let selected = item.as_ref().and_then(|id| items.iter().find(|i| i.id() == *id).cloned());
    let base = route_hash(&route);
    let all_keys: Vec<(String, String)> = items.iter().map(|i| (i.uri.clone(), i.key().to_owned())).collect();
    let layout = if selected.is_some() { "timeline split" } else { "timeline" };
    rsx! {
        div { class: "{layout}",
            section { class: "items",
                div { class: "items-head",
                    h2 { "{title}" }
                    if loading > 0 { span { class: "hint", "loading {loading} sources…" } }
                    if !items.is_empty() {
                        button {
                            class: "link-button",
                            r#type: "button",
                            onclick: move |_| {
                                let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
                                for (u, k) in &all_keys {
                                    by.entry(u.clone()).or_default().push(k.clone());
                                }
                                for (u, ks) in by {
                                    marks::set_read(&u, &ks, true);
                                }
                            },
                            "Mark all read"
                        }
                    }
                }
                if items.is_empty() && loading == 0 {
                    p { class: "hint", if set.is_empty() { "Nothing to show yet: add a source." } else { "No items." } }
                }
                ul { class: "item-list",
                    for i in items.into_iter().take(500) {
                        ItemRow { key: "{i.id()}", item: i.clone(), href: format!("#{base}&i={}", util::encode_uri(&i.id())), active: selected.as_ref().is_some_and(|s| s.id() == i.id()) }
                    }
                }
            }
            if let Some(sel) = selected {
                Reader { key: "{sel.id()}", item: sel, close: format!("#{base}") }
            }
        }
    }
}

fn date_label(i: &Item) -> String {
    let when = util::ago(i.ts);
    match i.ts_source {
        TsSource::Published => when,
        TsSource::Updated => format!("{when} (updated)"),
        TsSource::Page => format!("{when} (page date)"),
        TsSource::Seen => format!("seen {when}"),
    }
}

#[component]
fn ItemRow(item: Item, href: String, active: bool) -> Element {
    let read = marks::is_read(&item.uri, item.key());
    let starred = marks::is_starred(&item.uri, item.key());
    let source = source_title(&item.uri, None);
    let class = format!("item-row{}{}", if read { " read" } else { "" }, if active { " active" } else { "" });
    let it = item.clone();
    rsx! {
        li { class: "{class}",
            a { class: "item-link", href: "{href}", "data-freenet-no-intercept": "true",
                span { class: "item-title", "{item.title()}" }
                span { class: "item-meta",
                    "{source} · {date_label(&item)}"
                    if item.updated.is_some_and(|u| u > item.ts + 60_000) { " · edited" }
                    if item.kept { " · no longer in the feed" }
                }
            }
            button {
                class: if starred { "star on" } else { "star" },
                r#type: "button",
                title: if starred { "Unstar" } else { "Star (keeps the item)" },
                onclick: move |_| feeds::star(&it),
                if starred { "★" } else { "☆" }
            }
        }
    }
}

#[component]
fn Reader(item: Item, close: String) -> Element {
    let uri = item.uri.clone();
    let key = item.key().to_owned();
    use_hook({
        let (uri, key) = (uri.clone(), key.clone());
        move || marks::set_read(&uri, &[key], true)
    });
    let thread = feeds::thread(&uri, &key);
    let replies: Vec<(clover_extract::Doc, usize)> = thread.into_iter().filter(|(d, _)| d.item_key != key).collect();
    let doc = item.doc.clone();
    let original = util::link_href(&doc.link);
    let author = doc.author.clone().filter(|a| !a.is_empty());
    let (u2, k2) = (uri.clone(), key.clone());
    rsx! {
        article { class: "reader",
            div { class: "reader-bar",
                a { class: "link-button", href: "{close}", "data-freenet-no-intercept": "true", "Close" }
                button { class: "link-button", r#type: "button", onclick: move |_| marks::set_read(&u2, std::slice::from_ref(&k2), false), "Mark unread" }
            }
            h2 { "{item.title()}" }
            p { class: "item-meta",
                a { href: "#s={util::encode_uri(&uri)}", "data-freenet-no-intercept": "true", "{source_title(&uri, None)}" }
                " · {date_label(&item)}"
                if let Some(a) = author { " · {a}" }
            }
            rich::Markdown { text: doc.text.clone() }
            if !doc.attachments.is_empty() {
                ul { class: "attachments",
                    for (n, a) in doc.attachments.iter().enumerate() {
                        li { key: "{n}",
                            match util::link_href(a) {
                                Some((url, web)) => rsx! { a { href: "{url}", target: "_blank", rel: "noopener noreferrer", "{a}" if web { " ↗" } } },
                                None => rsx! { span { "{a}" } },
                            }
                        }
                    }
                }
            }
            if let Some((url, web)) = original {
                p { a { class: "original", href: "{url}", target: "_blank", rel: "noopener noreferrer",
                    if web { "Open the original on the web ↗" } else { "Open the original" }
                } }
            }
            if !replies.is_empty() {
                h3 { "Replies" }
                ul { class: "replies",
                    for (d, depth) in replies {
                        li { key: "{d.item_key}", style: "margin-left: {(depth.saturating_sub(1)) * 16}px",
                            p { class: "item-meta", "{d.author.clone().unwrap_or_default()} · {d.ts.map(util::ago).unwrap_or_default()}" }
                            rich::Markdown { text: d.text.clone() }
                        }
                    }
                }
            }
        }
    }
}

// ---- sources ----

#[component]
fn SourcePage(uri: String, route: Route, item: Option<String>) -> Element {
    use_effect({
        let uri = uri.clone();
        move || feeds::ensure(&uri)
    });
    let view = FEEDS.read().get(&uri).cloned();
    let title = source_title(&uri, None);
    rsx! {
        div { class: "source-head",
            SourceStatus { uri: uri.clone() }
            button { class: "link-button", r#type: "button", onclick: { let u = uri.clone(); move |_| feeds::reload(&u) }, "Reload" }
            if let Some(v) = view.as_ref() {
                if let (Some(k), Some(c)) = (&v.kind, &v.contract) {
                    span { class: "hint", " {k} · {util::short(c)}" if let Some(p) = &v.path { "/{p}" } }
                }
            }
        }
        Timeline { title, uris: vec![uri.clone()], starred: false, route, item }
    }
}

/// A source in a collection's list; its owner can rename or remove it.
#[component]
fn SourceRow(cid: Vec<u8>, uri: String, title: Option<String>, mine: bool) -> Element {
    let mut renaming = use_signal(|| None::<String>);
    let shown = source_title(&uri, title.as_deref());
    rsx! {
        li {
            if let Some(name) = renaming() {
                form {
                    class: "rename",
                    onsubmit: {
                        let (cid, uri) = (cid.clone(), uri.clone());
                        move |e: FormEvent| {
                            e.prevent_default();
                            let (cid, uri, name) = (cid.clone(), uri.clone(), renaming().unwrap_or_default());
                            renaming.set(None);
                            run(async move { store::rename_source(&cid, &uri, Some(name)).await });
                        }
                    },
                    input { r#type: "text", "aria-label": "Source name", placeholder: "Empty: the feed's own title", value: "{name}", autofocus: true, oninput: move |e| renaming.set(Some(e.value())) }
                    button { class: "primary", r#type: "submit", "Save" }
                    button { r#type: "button", onclick: move |_| renaming.set(None), "Cancel" }
                }
            } else {
                a { href: "#s={util::encode_uri(&uri)}", "data-freenet-no-intercept": "true", "{shown}" }
            }
            " "
            SourceStatus { uri: uri.clone() }
            span { class: "hint uri", " {uri}" }
            if mine && renaming().is_none() {
                button { class: "link-button", r#type: "button",
                    onclick: { let t = title.clone().unwrap_or_else(|| shown.clone()); move |_| renaming.set(Some(t.clone())) },
                    "Rename"
                }
                button { class: "link-button", r#type: "button",
                    onclick: { let (cid, u) = (cid.clone(), uri.clone()); move |_| run({ let (cid, u) = (cid.clone(), u.clone()); async move { store::remove_source(&cid, &u).await } }) },
                    "Remove"
                }
            }
        }
    }
}

#[component]
fn SourceStatus(uri: String) -> Element {
    match FEEDS.read().get(&uri).map(|v| v.status.clone()) {
        None | Some(Status::Loading) => rsx! { span { class: "badge", "loading" } },
        Some(Status::Ready) => rsx! {},
        Some(Status::Clearnet) => rsx! { span { class: "badge warn", title: "Clearnet feeds are fetched only by clover-reader-bridge, which isn't built yet", "clearnet — not fetched" } },
        Some(Status::Failed(e)) => rsx! { span { class: "badge error", title: "{e}", "failed: {e}" } },
    }
}

// ---- collections ----

#[component]
fn CollectionPage(id: String, route: Route, item: Option<String>) -> Element {
    use_effect({
        let id = id.clone();
        move || store::watch(&id)
    });
    let Some(coll) = COLLS.read().get(&id).cloned() else {
        return rsx! { p { class: "hint", "Loading…" } };
    };
    let mine = coll.is_mine();
    let cid = coll.params.as_ref().map(|p| p.cid.clone()).unwrap_or_default();
    let owner = coll.params.as_ref().map(|p| p.persona);
    use_effect(move || {
        if let Some(o) = owner {
            identity::fetch_profile(o);
        }
    });
    let mut confirming = use_signal(|| false);
    let mut editing = use_signal(|| false);
    let home_follows = store::home().map(|h| h.follows).unwrap_or_default();
    let followed = home_follows.contains(&id);
    let signed_in = IDENTITY.read().is_some();
    let share = format!("{}#c={id}", util::base_url());
    let badge = coll.state.as_ref().and_then(|s| {
        let p = coll.params.as_ref()?;
        identity::badge_label(&p.persona, &s.cert, s.badge.as_ref()?)
    });
    let content = coll.open().cloned();
    rsx! {
        section { class: "collection",
            div { class: "collection-head",
                h2 {
                    if coll.is_public() { "🌐 " } else { "🔒 " }
                    "{coll.title()}"
                }
                if let Some(o) = owner {
                    a { class: "owner", href: "#p={util::hex(&o)}", "data-freenet-no-intercept": "true",
                        Avatar { persona: o }
                        "{identity::name(&o)}"
                    }
                }
                if let Some(b) = badge { span { class: "badge ok", title: "The owner proved being a person with Viso", "verified person ({b})" } }
            }
            match &coll.content {
                Content::Loading => rsx! { p { class: "hint", "Loading…" } },
                Content::Missing => rsx! { p { class: "hint", "The network doesn't hold this collection (yet)." } },
                Content::Sealed => rsx! { p { class: "hint", if mine { "Private, but sealed under another key: this should not happen; please report it." } else { "A private collection: only its owner can read it." } } },
                Content::Bad(e) => rsx! { p { class: "badge error", "{e}" } },
                Content::Open(_) => rsx! {},
            }
            if let Some(c) = content.clone() {
                if !c.description.is_empty() { p { class: "description", "{c.description}" } }
                div { class: "actions",
                    if coll.is_public() {
                        button { class: "link-button", r#type: "button", onclick: { let s = share.clone(); move |_| copy(&s) }, "Copy share link" }
                    }
                    if !mine && signed_in && coll.is_public() {
                        if followed {
                            button { r#type: "button", onclick: { let id = id.clone(); move |_| run({ let id = id.clone(); async move { store::unfollow(HOME, &id).await } }) }, "Unfollow" }
                        } else {
                            button { class: "primary", r#type: "button", onclick: { let id = id.clone(); move |_| run({ let id = id.clone(); async move { store::follow(HOME, &id).await } }) }, "Follow" }
                        }
                    }
                    if mine && cid != HOME && cid != INDEX {
                        button { r#type: "button", onclick: move |_| editing.toggle(), "Edit" }
                        if !coll.is_public() {
                            button { r#type: "button", onclick: move |_| confirming.set(true), "Make public…" }
                        }
                        button {
                            class: "danger",
                            r#type: "button",
                            onclick: {
                                let cid = cid.clone();
                                move |_| {
                                    if confirm("Delete this collection? A public one stays public, emptied.") {
                                        let cid = cid.clone();
                                        spawn_forever(async move {
                                            match store::delete(&cid).await {
                                                Ok(()) => go(&Route::All),
                                                Err(e) => problem(e),
                                            }
                                        });
                                    }
                                }
                            },
                            "Delete"
                        }
                    }
                }
                if editing() {
                    EditCollection { cid: cid.clone(), title: c.title.clone(), description: c.description.clone(), done: move |_| editing.set(false) }
                }
                if confirming() {
                    MakePublic { cid: cid.clone(), content: c.clone(), done: move |_| confirming.set(false) }
                }
                h3 { "Sources" }
                if c.sources.is_empty() { p { class: "hint", "No sources." } }
                ul { class: "source-list",
                    for s in c.sources.iter() {
                        SourceRow { key: "{s.uri}", cid: cid.clone(), uri: s.uri.clone(), title: s.title.clone(), mine }
                    }
                }
                if mine { AddSourceForm { into: Some(cid.clone()) } }
                h3 { "Follows" }
                if c.follows.is_empty() { p { class: "hint", "Follows no collections." } }
                ul { class: "follow-list",
                    for f in c.follows.iter() {
                        li { key: "{f}",
                            a { href: "#c={f}", "data-freenet-no-intercept": "true", "{store::get(f).map(|c| c.title()).unwrap_or_else(|| util::short(f))}" }
                            if mine {
                                button { class: "link-button", r#type: "button",
                                    onclick: { let (cid, f) = (cid.clone(), f.clone()); move |_| run({ let (cid, f) = (cid.clone(), f.clone()); async move { store::unfollow(&cid, &f).await } }) },
                                    "Unfollow"
                                }
                            }
                        }
                    }
                }
                if mine { FollowForm { into: cid.clone() } }
            }
        }
        Timeline { title: "Items".to_string(), uris: uris_of(std::slice::from_ref(&id)).into_iter().collect::<Vec<_>>(), starred: false, route, item }
    }
}

#[component]
fn EditCollection(cid: Vec<u8>, title: String, description: String, done: EventHandler<()>) -> Element {
    let mut t = use_signal(|| title.clone());
    let mut d = use_signal(|| description.clone());
    rsx! {
        form {
            class: "panel",
            onsubmit: move |e: FormEvent| {
                e.prevent_default();
                let (cid, t, d) = (cid.clone(), t(), d());
                // close now: the write may outlive this form
                done.call(());
                run(async move {
                    store::edit(&cid, |c| { c.title = t.trim().to_owned(); c.description = d.trim().to_owned(); }).await
                });
            },
            label { "Title" input { r#type: "text", value: "{t}", oninput: move |e| t.set(e.value()) } }
            label { "Description" textarea { value: "{d}", oninput: move |e| d.set(e.value()) } }
            button { class: "primary", r#type: "submit", "Save" }
            button { r#type: "button", onclick: move |_| done.call(()), "Cancel" }
        }
    }
}

/// The irreversible step (DESIGN.md §5 "Making a collection public"): shows
/// everything that becomes public, offers to drop follows of the user's own
/// private collections, then publishes.
#[component]
fn MakePublic(cid: Vec<u8>, content: Collection, done: EventHandler<()>) -> Element {
    let private_own: Vec<String> = store::own()
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| content.follows.contains(id) && store::get(id).is_some_and(|c| !c.is_public()))
        .collect();
    let mut drop = use_signal(|| true);
    let clearnet: Vec<String> =
        content.sources.iter().filter(|s| Source::parse(&s.uri).is_ok_and(|x| x.is_clearnet())).map(|s| s.uri.clone()).collect();
    rsx! {
        div { class: "panel warn",
            h3 { "Make \"{content.title}\" public?" }
            p { strong { "This can't be undone." } " Anyone with the link can read it, and copies stay on the network even if you delete it later. Earlier private versions stay encrypted." }
            p { "These become public:" }
            ul {
                li { "Title and description" }
                li { "{content.sources.len()} sources" }
                li { "{content.follows.len()} followed collections" }
            }
            if !clearnet.is_empty() {
                p { "Clearnet addresses that become public:" }
                ul { for u in clearnet.iter() { li { key: "{u}", code { "{u}" } } } }
            }
            if !private_own.is_empty() {
                label {
                    input { r#type: "checkbox", checked: drop(), onchange: move |e| drop.set(e.checked()) }
                    " Remove the {private_own.len()} follows of your own private collections (else their references are published)"
                }
            }
            button {
                class: "danger",
                r#type: "button",
                onclick: move |_| {
                    let cid = cid.clone();
                    let dropped = if drop() { private_own.clone() } else { vec![] };
                    // close now: the write may outlive this dialog
                    done.call(());
                    run(async move { store::make_public(&cid, &dropped).await });
                },
                "Make public for good"
            }
            button { r#type: "button", onclick: move |_| done.call(()), "Cancel" }
        }
    }
}

#[component]
fn AddSourceForm(into: Option<Vec<u8>>, #[props(default)] picked: Option<Signal<String>>) -> Element {
    let own = use_signal(String::new);
    let mut uri = picked.unwrap_or(own);
    let mut title = use_signal(String::new);
    let choices = my_collections();
    let mut target = use_signal(|| into.clone().unwrap_or_else(|| HOME.to_vec()));
    let parsed = Source::parse(&uri());
    rsx! {
        form {
            class: "add-source",
            onsubmit: move |e: FormEvent| {
                e.prevent_default();
                let (cid, u, t) = (target(), uri(), title());
                let t = Some(t.trim().to_owned()).filter(|t| !t.is_empty());
                // the form's own state changes now: the write may outlive the form
                uri.set(String::new());
                title.set(String::new());
                run(async move { store::add_source(&cid, &u, t).await });
            },
            input { r#type: "text", placeholder: "freenet:<contract>/feed.xml, freenet:<name>/…, or https://…", value: "{uri}", oninput: move |e| uri.set(e.value()) }
            input { r#type: "text", placeholder: "Title (optional)", value: "{title}", oninput: move |e| title.set(e.value()) }
            if into.is_none() {
                select {
                    onchange: move |e| { if let Some(c) = clover_reader_core::unhex(&e.value()) { target.set(c); } },
                    for (cid, t) in choices.iter() {
                        option { key: "{util::hex(cid)}", value: "{util::hex(cid)}", selected: *cid == target(), "{t}" }
                    }
                }
            }
            button { class: "primary", r#type: "submit", disabled: parsed.is_err(), "Add" }
            match (&parsed, uri().is_empty()) {
                (_, true) => rsx! {},
                (Ok(s), _) if s.is_clearnet() => rsx! { p { class: "hint", "A clearnet feed: it is kept in the collection but not fetched (the clearnet helper isn't built yet)." } },
                (Ok(s), _) if s.uri() != uri().trim() => rsx! { p { class: "hint", "Will be added as " code { "{s.uri()}" } } },
                (Ok(_), _) => rsx! {},
                (Err(e), _) => rsx! { p { class: "hint", "{e}" } },
            }
        }
    }
}

#[component]
fn FollowForm(into: Vec<u8>) -> Element {
    let mut link = use_signal(String::new);
    rsx! {
        form {
            class: "add-source",
            onsubmit: move |e: FormEvent| {
                e.prevent_default();
                let l = link();
                // a share link (…#c=<id>) or a bare id
                let id = l.rsplit("c=").next().unwrap_or(&l).trim().to_owned();
                let into = into.clone();
                link.set(String::new());
                run(async move { store::follow(&into, &id).await });
            },
            input { r#type: "text", placeholder: "Follow a collection: its share link or reference", value: "{link}", oninput: move |e| link.set(e.value()) }
            button { r#type: "submit", "Follow" }
        }
    }
}

/// The clover-search SDK, from clover-search's own web container on the same node.
const SEARCH_SDK: &str = "/v1/contract/web/933fpshxJ83kA3CAPRqLqqPJge1bbdbZtqLwDAfZsEvN/search.js";
/// The index types (`type:`) a source can be read from (DESIGN.md §3).
const FOLLOWABLE_TYPES: &str = "feed website freebird river radica asocial";

/// Search Freenet for sources (clover-search's `<clover-search>`, only followable
/// types); a picked result is its contract, `freenet:<contract>`.
#[component]
fn SearchSources(pick: EventHandler<String>) -> Element {
    let mut failed = use_signal(|| None::<String>);
    use_effect(move || {
        let mut js = document::eval(&format!(
            r#"try {{
                await import("{SEARCH_SDK}");
                document.getElementById("source-search").onSearchSelect = (hit) => {{ dioxus.send({{ contract: hit.contract }}); }};
            }} catch (e) {{ dioxus.send({{ error: String(e) }}); }}"#
        ));
        spawn(async move {
            while let Ok(v) = js.recv::<serde_json::Value>().await {
                match (v["contract"].as_str(), v["error"].as_str()) {
                    (Some(c), _) => pick.call(format!("freenet:{c}")),
                    (_, Some(e)) => failed.set(Some(e.to_owned())),
                    _ => {}
                }
            }
        });
    });
    rsx! {
        clover-search {
            id: "source-search",
            "types": FOLLOWABLE_TYPES,
            "placeholder": "Search Freenet for feeds, sites, Freebird authors, River rooms…",
            "limit": "8",
        }
        if let Some(e) = failed() {
            p { class: "hint", "Search is unavailable (clover-search didn't load: {e})." }
        }
    }
}

#[component]
fn AddPage() -> Element {
    let mut picked = use_signal(String::new);
    let signed_in = IDENTITY.read().is_some();
    rsx! {
        section { class: "panel",
            h2 { "Add a source" }
            SearchSources {
                pick: move |uri: String| {
                    if signed_in {
                        picked.set(uri);
                        // the form is below the results: bring it into view
                        document::eval("document.querySelector('.add-source input')?.focus()");
                    } else {
                        go(&Route::Source(uri));
                    }
                },
            }
            p { "A source is a feed or a Freenet app:" }
            ul {
                li { code { "freenet:<contract>/blog/feed.xml" } " — a feed file in a Freenet website" }
                li { code { "freenet:<contract>" } " — a website (its feed is found), a bare feed, or a Freebird, River, Radica or asocial contract" }
                li { code { "freenet:<name>/…" } " — the same through a FreeNames name" }
                li { code { "https://…" } " — a clearnet feed: kept, but not fetched yet" }
            }
            if signed_in {
                AddSourceForm { into: None, picked }
                h3 { "Follow a collection" }
                FollowForm { into: HOME.to_vec() }
            } else {
                p { "Sign in with Viso to keep sources in your collections. Without signing in, open one directly:" }
                OpenSource {}
            }
        }
    }
}

#[component]
fn OpenSource() -> Element {
    let mut uri = use_signal(String::new);
    rsx! {
        form {
            class: "add-source",
            onsubmit: move |e: FormEvent| {
                e.prevent_default();
                match Source::parse(&uri()) {
                    Ok(s) => go(&Route::Source(s.uri())),
                    Err(e) => problem(e),
                }
            },
            input { r#type: "text", placeholder: "freenet:…", value: "{uri}", oninput: move |e| uri.set(e.value()) }
            button { r#type: "submit", "Open" }
        }
    }
}

// ---- personas ----

#[component]
fn PersonaPage(persona: Key) -> Element {
    let index = store::index_id(&persona);
    use_effect({
        let index = index.clone();
        move || {
            identity::fetch_profile(persona);
            store::watch(&index);
        }
    });
    let coll = COLLS.read().get(&index).cloned();
    let list: Vec<String> = coll.as_ref().and_then(|c| c.open()).map(|c| c.follows.clone()).unwrap_or_default();
    let mine = IDENTITY.read().as_ref().is_some_and(|i| i.persona == persona);
    let follows = store::home().map(|h| h.follows).unwrap_or_default();
    rsx! {
        section { class: "persona",
            div { class: "collection-head",
                Avatar { persona }
                h2 { "{identity::name(&persona)}" }
            }
            p { class: "hint", "Public collections" if mine { " (yours: share this page's link)" } }
            match coll.map(|c| c.content) {
                None | Some(Content::Loading) => rsx! { p { class: "hint", "Loading…" } },
                Some(Content::Missing) => rsx! { p { class: "hint", "No public collections." } },
                _ => rsx! {},
            }
            ul { class: "follow-list",
                for id in list.iter() {
                    li { key: "{id}",
                        a { href: "#c={id}", "data-freenet-no-intercept": "true", "{store::get(id).map(|c| c.title()).unwrap_or_else(|| util::short(id))}" }
                        if !mine && IDENTITY.read().is_some() {
                            if follows.contains(id) {
                                button { class: "link-button", r#type: "button", onclick: { let id = id.clone(); move |_| run({ let id = id.clone(); async move { store::unfollow(HOME, &id).await } }) }, "Unfollow" }
                            } else {
                                button { class: "link-button", r#type: "button", onclick: { let id = id.clone(); move |_| run({ let id = id.clone(); async move { store::follow(HOME, &id).await } }) }, "Follow" }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---- account and backups ----

/// Read and starred marks: the only state that lives on this node alone.
#[derive(Serialize, Deserialize)]
struct Backup {
    clover_reader_backup: u32,
    marks: BTreeMap<String, marks::Marks>,
}

#[component]
fn AccountPage() -> Element {
    let Some(me) = IDENTITY.read().clone() else {
        return rsx! { p { class: "hint", "Sign in with Viso to see your account." } };
    };
    rsx! {
        section { class: "panel",
            h2 { "Account" }
            div { class: "collection-head",
                Avatar { persona: me.persona }
                strong { "{identity::name(&me.persona)}" }
                code { class: "hint", "{util::short(&util::hex(&me.persona))}" }
            }
            p { "Your private collections are encrypted with a key Viso derives for Clover Reader from your persona. Any node you sign in on with this persona can read them, and nobody else can." }
            p { class: "hint", "Your writes are signed with the app key Viso derived for Clover Reader, and authorized on {util::date(me.cert.ts)}." }
            h3 { "Read and starred marks" }
            p { "Marks stay on this node. Export them to move them to another node." }
            button {
                r#type: "button",
                onclick: move |_| {
                    spawn_forever(async move {
                        let marks = match marks::export().await {
                            Ok(m) => m,
                            Err(e) => return problem(e),
                        };
                        let b = Backup { clover_reader_backup: 1, marks };
                        match serde_json::to_string_pretty(&b) {
                            Ok(text) => {
                                if let Err(e) = util::download("clover-reader-marks.json", &text) {
                                    problem(e);
                                }
                            }
                            Err(e) => problem(e.to_string()),
                        }
                    });
                },
                "Export marks"
            }
            label { class: "link-button", r#for: "backup-import", " Import marks" }
            input {
                id: "backup-import",
                class: "visually-hidden",
                r#type: "file",
                accept: ".json,application/json",
                onchange: move |e: FormEvent| async move {
                    let Some(f) = e.files().into_iter().next() else { return };
                    let text = match f.read_string().await {
                        Ok(t) => t,
                        Err(err) => return problem(format!("unreadable file: {err}")),
                    };
                    if let Err(err) = import(&text).await {
                        problem(format!("import failed: {err}"));
                    }
                },
            }
            h3 { "Sign out" }
            p { class: "hint", "Forgets the sign-in on this node. Your collections stay on the network; signing in again opens them." }
            button { r#type: "button", onclick: move |_| { identity::sign_out(); go(&Route::All); }, "Sign out" }
        }
    }
}

async fn import(text: &str) -> Result<(), String> {
    let b: Backup = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if b.clover_reader_backup != 1 {
        return Err("not a Clover Reader marks file".into());
    }
    marks::import(b.marks).await
}

fn confirm(msg: &str) -> bool {
    util::window().confirm_with_message(msg).unwrap_or(false)
}

fn copy(text: &str) {
    let clip = util::window().navigator().clipboard();
    let _ = clip.write_text(text);
}
