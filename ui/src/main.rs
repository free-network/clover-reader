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
