//! Browser odds and ends.

use wasm_bindgen::JsCast;

pub fn now_ms() -> u64 {
    js_sys::Date::now() as u64
}

pub fn window() -> web_sys::Window {
    web_sys::window().expect("a browser window")
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("the browser's RNG");
    b
}

pub fn hex(b: &[u8]) -> String {
    clover_reader_core::hex(b)
}

/// `origin + pathname`: what a Viso sign-in is bound to.
pub fn base_url() -> String {
    let l = window().location();
    format!("{}{}", node_origin(), l.pathname().unwrap_or_default())
}

/// The node's origin. The page's sandbox makes `location.origin` "null", so
/// take it from the URL.
pub fn node_origin() -> String {
    window()
        .location()
        .href()
        .ok()
        .and_then(|h| web_sys::Url::new(&h).ok())
        .map(|u| u.origin())
        .unwrap_or_default()
}

/// `/v1/contract/web/<id>/`: what this app's Viso delegations name.
pub fn app_path() -> String {
    let path = window().location().pathname().unwrap_or_default();
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["", v, "contract", "web", id, ..] => format!("/{v}/contract/web/{id}/"),
        _ => path,
    }
}

pub async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms)
            .expect("setTimeout");
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// An object URL for bytes the browser will show or save.
pub fn blob_url(bytes: &[u8], mime: &str) -> Option<String> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

/// Saves `text` as file `name` (the shell's sandbox allows downloads).
pub fn download(name: &str, text: &str) -> Result<(), String> {
    let url = blob_url(text.as_bytes(), "application/json").ok_or("cannot make the file")?;
    let doc = window().document().ok_or("no document")?;
    let a: web_sys::HtmlElement = doc.create_element("a").map_err(|e| format!("{e:?}"))?.unchecked_into();
    let _ = a.set_attribute("href", &url);
    let _ = a.set_attribute("download", name);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

fn in_shell() -> Option<web_sys::Window> {
    let w = window();
    let top = w.parent().ok().flatten()?;
    (!js_sys::Object::is(&top, &w)).then_some(top)
}

/// Tells the node's shell page (the iframe's parent) something: `title`,
/// `favicon` (a `data:` or `https:` URL) or `hash`. `None` outside the shell.
pub fn shell_message(kind: &str, field: &str, value: &str) -> Option<()> {
    let parent = in_shell()?;
    let msg = js_sys::Object::new();
    js_sys::Reflect::set(&msg, &"__freenet_shell__".into(), &true.into()).ok()?;
    js_sys::Reflect::set(&msg, &"type".into(), &kind.into()).ok()?;
    js_sys::Reflect::set(&msg, &field.into(), &value.into()).ok()?;
    parent.post_message(&msg, "*").ok()
}

/// Leaves for `url`: inside the Freenet shell's iframe the shell navigates.
pub fn navigate(url: &str) {
    if shell_message("navigate", "href", url).is_none() {
        let _ = window().location().set_href(url);
    }
}

/// The page's `#…`, without the `#`.
pub fn hash() -> String {
    let h = window().location().hash().unwrap_or_default();
    h.strip_prefix('#').unwrap_or(&h).to_owned()
}

/// Sets our `#…` and, inside the shell, the address bar's.
pub fn set_hash(h: &str) {
    let _ = window().location().set_hash(h);
    let _ = shell_message("hash", "hash", &format!("#{h}"));
}

pub fn encode_uri(s: &str) -> String {
    String::from(js_sys::encode_uri_component(s))
}

pub fn decode_uri(s: &str) -> String {
    js_sys::decode_uri_component(s).map(String::from).unwrap_or_else(|_| s.to_owned())
}

/// "3 h ago" style, or a date.
pub fn ago(ts: u64) -> String {
    let now = now_ms();
    if ts > now + 60_000 {
        return date(ts);
    }
    let s = (now.saturating_sub(ts)) / 1000;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        86_400..=604_799 => format!("{} d ago", s / 86_400),
        _ => date(ts),
    }
}

pub fn date(ts: u64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64));
    String::from(d.to_locale_date_string("default", &wasm_bindgen::JsValue::UNDEFINED))
}

/// A short form of a key or id.
pub fn short(s: &str) -> String {
    s.chars().take(8).collect::<String>() + "…"
}

/// A hue for a persona key: the avatar when there is none.
pub fn color(k: &[u8; 32]) -> String {
    let h = u16::from_le_bytes([k[0], k[1]]) % 360;
    format!("hsl({h}, 55%, 50%)")
}

/// Where a link goes: Freenet links to the node, web links outside.
pub fn link_href(link: &str) -> Option<(String, bool)> {
    let l = link.trim();
    let lower = l.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some((l.to_owned(), true));
    }
    let rest = l.strip_prefix("freenet:").or_else(|| l.strip_prefix("freenet://"))?;
    let rest = rest.trim_start_matches('/');
    let (id, _) = rest.split_once('/').unwrap_or((rest, ""));
    clover_reader_core::source::is_contract_id(id).then(|| (format!("{}/v1/contract/web/{rest}", node_origin()), false))
}
