//! Source URIs (DESIGN.md §3).
//!
//! ```text
//! freenet:<contract>/<path>   a file in a web container
//! freenet:<contract>          a contract: a bare feed or a native app
//! freenet:<name>/<rest>       FreeNames: `<rest>` starts with a sub-name if
//!                             the zone has one by that label, else it is the path
//! https://…, http://…         clearnet (fetched only by clover-reader-bridge, not built)
//! http(s)://<host>/v1/contract/web/<contract>/<path>, /v1/contract/web/…
//!                             a node's gateway: read as freenet:<contract>/<path>
//! ```

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Source {
    Freenet { contract: String, path: Option<String> },
    Name { name: String, rest: Option<String> },
    Clearnet { url: String },
}

/// Whether `s` is a base58 contract id (32 bytes).
pub fn is_contract_id(s: &str) -> bool {
    bs58::decode(s).into_vec().is_ok_and(|b| b.len() == 32)
}

fn split(rest: &str) -> (&str, Option<String>) {
    let rest = rest.trim_start_matches('/');
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    match rest.split_once('/') {
        Some((first, path)) => {
            let path = path.trim_matches('/');
            (first, (!path.is_empty()).then(|| path.to_owned()))
        }
        None => (rest, None),
    }
}

/// A link into some node's web gateway (`http(s)://<host>/v1/contract/web/<id>/…`,
/// or the path alone): the host is just the node it was copied from, so it is
/// the Freenet contract, read through the reader's own node.
fn gateway(uri: &str) -> Option<Source> {
    let lower = uri.to_ascii_lowercase();
    let path = if lower.starts_with("https://") || lower.starts_with("http://") {
        let after = &uri[uri.find("://")? + 3..];
        &after[after.find('/')?..]
    } else {
        uri
    };
    let rest = ["/v1/contract/web/", "/v2/contract/web/"].iter().find_map(|p| path.strip_prefix(p))?;
    let (contract, path) = split(rest);
    is_contract_id(contract).then(|| Source::Freenet { contract: contract.to_owned(), path })
}

impl Source {
    pub fn parse(uri: &str) -> Result<Source, String> {
        let uri = uri.trim();
        if let Some(s) = gateway(uri) {
            return Ok(s);
        }
        let lower = uri.to_ascii_lowercase();
        if lower.starts_with("https://") || lower.starts_with("http://") {
            if uri.len() > 2048 || uri.contains(char::is_whitespace) {
                return Err("not a URL".into());
            }
            return Ok(Source::Clearnet { url: uri.to_owned() });
        }
        let rest = if lower.starts_with("freenet:") {
            &uri[8..]
        } else if lower.starts_with("fn:") {
            &uri[3..]
        } else if is_contract_id(split(uri).0) {
            // a bare contract id, with or without a path
            uri
        } else {
            return Err("expected freenet:…, fn:… or https://…".into());
        };
        let (first, path) = split(rest);
        if first.is_empty() {
            return Err("missing a contract id or name".into());
        }
        if is_contract_id(first) {
            Ok(Source::Freenet { contract: first.to_owned(), path })
        } else if first.len() < 64
            && first.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            Ok(Source::Name { name: first.to_owned(), rest: path })
        } else {
            Err(format!("{first:?} is neither a contract id nor a FreeNames name"))
        }
    }

    /// The canonical URI.
    pub fn uri(&self) -> String {
        let with = |head: String, tail: &Option<String>| match tail {
            Some(p) => format!("{head}/{p}"),
            None => head,
        };
        match self {
            Source::Freenet { contract, path } => with(format!("freenet:{contract}"), path),
            Source::Name { name, rest } => with(format!("freenet:{name}"), rest),
            Source::Clearnet { url } => url.clone(),
        }
    }

    pub fn is_clearnet(&self) -> bool {
        matches!(self, Source::Clearnet { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "122f6AR7PyF8d8mhczuNQM4xrLtBf5t8g2iB7PEVT7KC";

    #[test]
    fn parses_and_prints() {
        let cases = [
            (format!("freenet:{ID}/blog/feed.xml"), Source::Freenet { contract: ID.into(), path: Some("blog/feed.xml".into()) }),
            (format!("freenet:{ID}"), Source::Freenet { contract: ID.into(), path: None }),
            (format!("{ID}/feed.xml"), Source::Freenet { contract: ID.into(), path: Some("feed.xml".into()) }),
            ("freenet:scobru/blog/rss.xml".into(), Source::Name { name: "scobru".into(), rest: Some("blog/rss.xml".into()) }),
            ("fn:scobru".into(), Source::Name { name: "scobru".into(), rest: None }),
            ("https://example.com/feed".into(), Source::Clearnet { url: "https://example.com/feed".into() }),
        ];
        for (uri, want) in cases {
            let got = Source::parse(&uri).unwrap();
            assert_eq!(got, want, "{uri}");
            assert_eq!(Source::parse(&got.uri()).unwrap(), want);
        }
        assert_eq!(Source::parse(&format!("freenet://{ID}/x/?q#f")).unwrap().uri(), format!("freenet:{ID}/x"));
        for bad in ["", "ftp://x", "freenet:", "freenet:Not_A_Name", "javascript:alert(1)"] {
            assert!(Source::parse(bad).is_err(), "{bad}");
        }
        assert!(Source::parse("https://e.com/x").unwrap().is_clearnet());
    }

    #[test]
    fn gateway_links_are_freenet_sources() {
        let want = Source::Freenet { contract: ID.into(), path: Some("index.xml".into()) };
        for uri in [
            format!("http://127.0.0.1:7509/v1/contract/web/{ID}/index.xml"),
            format!("https://gw.example/v1/contract/web/{ID}/index.xml?x=1#y"),
            format!("/v1/contract/web/{ID}/index.xml"),
            format!("  http://localhost:50509/v2/contract/web/{ID}/index.xml "),
        ] {
            assert_eq!(Source::parse(&uri).unwrap(), want, "{uri}");
        }
        assert_eq!(
            Source::parse(&format!("http://127.0.0.1:7509/v1/contract/web/{ID}/")).unwrap(),
            Source::Freenet { contract: ID.into(), path: None }
        );
        // not a contract id: an ordinary web address
        assert!(Source::parse("https://e.com/v1/contract/web/nope/feed.xml").unwrap().is_clearnet());
    }
}
