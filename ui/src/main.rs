#![allow(non_snake_case)]
//! clover-reader's web app (DESIGN.md): feeds from Freenet contracts, grouped
//! in private and public collections, served by the user's own node.

#[cfg(target_arch = "wasm32")]
mod feeds;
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
mod vault;
#[cfg(target_arch = "wasm32")]
mod views;

#[cfg(target_arch = "wasm32")]
pub use app::*;

#[cfg(target_arch = "wasm32")]
fn main() {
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
    use crate::{feeds, identity, local, store, util, vault, views};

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

        // a signed-in persona: its devices and vault keys, then its home
        let persona = use_memo(|| IDENTITY.read().as_ref().map(|i| (i.persona, i.app_secret)));
        use_effect(move || {
            if persona().is_some() {
                if let Some(me) = identity::me() {
                    spawn(vault::start(me));
                }
            }
        });
        // watch what the user's collections reach, and load their sources
        use_effect(move || {
            let _ = vault::KEYRING.read();
            let _ = vault::DEVICES_STATE.read();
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
                if identity::me().is_some_and(|me| vault::id(&me) == id) {
                    vault::received(state, true).await;
                } else if !store::received(&id, &state) {
                    feeds::changed(&id);
                }
            }
            Event::Changed { id } => {
                feeds::changed(&id);
            }
        }
    }
}
