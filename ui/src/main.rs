#![allow(non_snake_case)]
//! clover-reader's web app (DESIGN.md): feeds from Freenet contracts, grouped
//! in private and public collections, served by the user's own node.

#[cfg(target_arch = "wasm32")]
mod feeds;
/// Predecessor contract and delegate generations (ui/legacy.toml).
#[cfg(target_arch = "wasm32")]
mod lineage {
    include!(concat!(env!("OUT_DIR"), "/lineage.rs"));

    // The first version with a predecessor delegate must import its secrets
    // (freenet_migrate::migrate_delegate_secrets, the export this delegate
    // answers): wire that in identity::start before registering one.
    const _: () = assert!(
        DELEGATE_LINEAGE.is_empty(),
        "a predecessor delegate is registered: wire freenet_migrate::migrate_delegate_secrets (DESIGN.md §5 Upgrades)"
    );
}
#[cfg(target_arch = "wasm32")]
mod identity;
#[cfg(target_arch = "wasm32")]
mod local;
#[cfg(target_arch = "wasm32")]
mod marks;
#[cfg(target_arch = "wasm32")]
mod node;
#[cfg(target_arch = "wasm32")]
mod rich;
#[cfg(target_arch = "wasm32")]
mod store;
#[cfg(target_arch = "wasm32")]
mod util;
#[cfg(target_arch = "wasm32")]
mod views;

#[cfg(target_arch = "wasm32")]
pub use app::*;

#[cfg(target_arch = "wasm32")]
fn main() {
    console_error_panic_hook::set_once();
    dioxus::launch(app::App);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("clover-reader-ui runs in the browser: build it with `dx build -p clover-reader-ui` (see README.md)");
    std::process::exit(2);
}

#[cfg(target_arch = "wasm32")]
mod app {
    use dioxus::prelude::*;
    use futures::channel::mpsc;
    use futures::StreamExt;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;

    use crate::identity::IDENTITY;
    use crate::node::Event;
    use crate::{feeds, identity, local, store, util, views};

    /// The Clover mark on its dark tile (the logo), for the tab.
    pub const FAVICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'%3E%3Crect width='64' height='64' rx='14' fill='%231b1b1f'/%3E%3Ccircle cx='32' cy='32' r='4.5' fill='%23f97316'/%3E%3Cpath d='M32 20A12 12 0 0 1 44 32M44 32A12 12 0 0 1 32 44M32 44A12 12 0 0 1 20 32M20 32A12 12 0 0 1 32 20M38 10A22 22 0 0 1 54 26M54 38A22 22 0 0 1 38 54M26 54A22 22 0 0 1 10 38M10 26A22 22 0 0 1 26 10' fill='none' stroke='%23f97316' stroke-width='5' stroke-linecap='round'/%3E%3C/svg%3E";

    pub static CONNECTED: GlobalSignal<bool> = Global::new(|| false);
    /// What went wrong, newest last (shown until dismissed).
    pub static PROBLEMS: GlobalSignal<Vec<String>> = Global::new(Vec::new);
    /// The page's `#…`: the route.
    pub static HASH: GlobalSignal<String> = Global::new(util::hash);

    /// Reports a problem to the user (and the console).
    pub fn problem(msg: String) {
        web_sys::console::warn_1(&msg.clone().into());
        let mut p = PROBLEMS.write();
        if !p.contains(&msg) {
            p.push(msg);
        }
    }

    #[component]
    pub fn App() -> Element {
        use_hook(|| {
            let (tx, mut rx) = mpsc::unbounded::<Event>();
            local::node().keep_connected(tx);
            spawn(async move {
                while let Some(e) = rx.next().await {
                    dispatch(e).await;
                }
            });
            // hash changes come from a browser callback: hand them over to the runtime
            let (htx, mut hrx) = mpsc::unbounded::<String>();
            let cb = Closure::<dyn FnMut()>::new(move || {
                let _ = htx.unbounded_send(util::hash());
            });
            util::window().set_onhashchange(Some(cb.as_ref().unchecked_ref()));
            cb.forget();
            spawn(async move {
                while let Some(h) = hrx.next().await {
                    *HASH.write() = h;
                }
            });
            spawn(identity::start());
            // the node's shell page shows the tab: give it our name and icon
            util::shell_message("title", "title", "Clover Reader");
            util::shell_message("favicon", "href", FAVICON);
        });

        // watch what the user's collections reach (home first), and load their sources
        let persona = use_memo(|| IDENTITY.read().as_ref().map(|i| i.persona));
        use_effect(move || {
            let mut roots = store::my_roots();
            if let Some(id) = views::route_collection(&HASH.read()) {
                roots.push(id);
            }
            if persona().is_some() {
                spawn(store::ensure_home());
            }
            store::watch_reachable(&roots);
            for uri in store::sources(&roots).into_keys() {
                feeds::ensure(&uri);
            }
        });

        rsx! {
            document::Stylesheet { href: asset!("/assets/main.css") }
            document::Link { rel: "icon", href: FAVICON }
            views::Layout {}
        }
    }

    async fn dispatch(e: Event) {
        match e {
            Event::Status(up) => *CONNECTED.write() = up,
            Event::State { id, state } => {
                if !store::received(&id, &state) {
                    feeds::changed(&id);
                }
            }
            Event::Changed { id } => {
                feeds::changed(&id);
            }
        }
    }
}
