//! Item text as Markdown drawn with our own elements (clover-ui's reader):
//! no HTML is ever injected. Freenet links and images go to the node; web
//! links open outside, and web images are links (the node's CSP blocks them).

use clover_extract::rich::{self, Md};
use dioxus::prelude::*;

use crate::util;

#[component]
pub fn Markdown(text: String) -> Element {
    let nodes = rich::markdown(&text);
    rsx! {
        div { class: "item-text", MdNodes { nodes } }
    }
}

#[component]
fn MdNodes(nodes: Vec<Md>) -> Element {
    rsx! {
        for (i, node) in nodes.into_iter().enumerate() {
            MdNode { key: "{i}", node }
        }
    }
}

#[component]
fn MdNode(node: Md) -> Element {
    match node {
        Md::Text(t) => rsx! { "{t}" },
        Md::Code(t) => rsx! { code { "{t}" } },
        Md::Break => rsx! { br {} },
        Md::Rule => rsx! { hr {} },
        Md::Image { src, alt } => rsx! { Image { src, alt } },
        Md::El { tag, href, start, children } => {
            let inner = rsx! { MdNodes { nodes: children } };
            match tag {
                "p" => rsx! { p { {inner} } },
                "h1" | "h2" => rsx! { h3 { {inner} } },
                "h3" | "h4" | "h5" | "h6" => rsx! { h4 { {inner} } },
                "blockquote" => rsx! { blockquote { {inner} } },
                "pre" => rsx! { pre { {inner} } },
                "ul" => rsx! { ul { {inner} } },
                "ol" => rsx! { ol { start: start.unwrap_or(1) as i64, {inner} } },
                "li" => rsx! { li { {inner} } },
                "em" => rsx! { em { {inner} } },
                "strong" => rsx! { strong { {inner} } },
                "del" => rsx! { del { {inner} } },
                "table" => rsx! { table { {inner} } },
                "thead" => rsx! { thead { {inner} } },
                "tr" => rsx! { tr { {inner} } },
                "td" => rsx! { td { {inner} } },
                "a" => match href.as_deref().and_then(util::link_href) {
                    Some((url, web)) => rsx! {
                        a {
                            href: "{url}",
                            target: "_blank",
                            rel: if web { "noopener noreferrer" } else { "noopener" },
                            title: if web { "Opens outside Freenet" } else { "" },
                            {inner}
                        }
                    },
                    None => rsx! { span { {inner} } },
                },
                _ => rsx! { div { {inner} } },
            }
        }
    }
}

/// A Freenet image loads on click (from the node); a web image is a link.
#[component]
pub fn Image(src: String, alt: String) -> Element {
    let mut shown = use_signal(|| false);
    if src.starts_with("data:image/") {
        return rsx! { img { class: "item-image", src: "{src}", alt: "{alt}" } };
    }
    match util::link_href(&src) {
        Some((url, false)) if shown() => rsx! { img { class: "item-image", src: "{url}", alt: "{alt}" } },
        Some((_, false)) => rsx! {
            button { class: "image-button", r#type: "button", onclick: move |_| shown.set(true),
                "Show image" if !alt.is_empty() { ": {alt}" }
            }
        },
        Some((url, true)) => rsx! {
            a { class: "image-link", href: "{url}", target: "_blank", rel: "noopener noreferrer",
                title: "Opens outside Freenet", "Image on the web: {alt} ↗"
            }
        },
        None => rsx! { span { class: "image-link", "[image: {alt}]" } },
    }
}
