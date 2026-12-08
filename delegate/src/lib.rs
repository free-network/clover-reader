//! clover-reader's delegate (DESIGN.md §6): a key-value store in the node's
//! secret storage, one namespace per calling web app. It holds what a page
//! in the web container cannot (it has no storage): the app key, the Viso
//! credential, the vault keys, read marks and first-seen times.
//!
//! The message types are shared with the UI (no default features).

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Request {
    Get { key: String },
    Put { key: String, #[serde(with = "serde_bytes")] value: Vec<u8> },
    Delete { key: String },
    /// freenet-migrate's export for a successor delegate: every secret of the
    /// calling web app. Answered with [`Response::Exported`].
    Export { source_generation: u32 },
}

/// Where an [`Request::Export`] answer is routed (it carries no key of its own).
pub const EXPORT_KEY: &str = "\u{0}export";

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Response {
    Value { key: String, value: Option<serde_bytes::ByteBuf> },
    Stored { key: String },
    Deleted { key: String },
    /// CBOR `freenet_migrate::ExportedSecrets`; keys keep the caller's `origin ‖ 0` prefix.
    Exported { #[serde(with = "serde_bytes")] payload: Vec<u8> },
    Error(String),
}

pub const MAX_KEY: usize = 128;
pub const MAX_VALUE: usize = 256 * 1024;

/// The node's secret storage, or a map in tests.
pub trait Secrets {
    fn get(&self, key: &[u8]) -> Option<Vec<u8>>;
    fn set(&mut self, key: &[u8], value: &[u8]) -> bool;
    fn remove(&mut self, key: &[u8]);
}

/// Handles one request from the web app `origin` (its contract id bytes).
pub fn handle(store: &mut impl Secrets, origin: &[u8], req: Request) -> Response {
    let key = match &req {
        Request::Get { key } | Request::Put { key, .. } | Request::Delete { key } => key.clone(),
        Request::Export { .. } => return Response::Error("exports are answered by the delegate entry point".into()),
    };
    if key.is_empty() || key.len() > MAX_KEY {
        return Response::Error(format!("bad key {key:?}"));
    }
    // origin ‖ 0 ‖ key: apps cannot read each other's entries.
    let secret = [origin, &[0], key.as_bytes()].concat();
    match req {
        Request::Get { .. } => Response::Value { key, value: store.get(&secret).map(serde_bytes::ByteBuf::from) },
        Request::Put { value, .. } if value.len() > MAX_VALUE => Response::Error("value too large".into()),
        Request::Put { value, .. } => {
            if store.set(&secret, &value) {
                Response::Stored { key }
            } else {
                Response::Error("the node refused to store it".into())
            }
        }
        Request::Delete { .. } => {
            store.remove(&secret);
            Response::Deleted { key }
        }
        Request::Export { .. } => unreachable!("answered above"),
    }
}

pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = vec![];
    ciborium::ser::into_writer(v, &mut out).expect("CBOR into a Vec");
    out
}

pub fn decode<T: serde::de::DeserializeOwned>(b: &[u8]) -> Result<T, String> {
    ciborium::de::from_reader(b).map_err(|e| e.to_string())
}

#[cfg(feature = "delegate")]
mod entry {
    #![allow(unexpected_cfgs)]
    use super::*;
    use freenet_stdlib::prelude::*;

    struct Host<'a>(&'a mut DelegateCtx);

    impl freenet_migrate::SecretStore for Host<'_> {
        fn list_secrets(&self, prefix: &[u8]) -> Vec<Vec<u8>> {
            self.0.list_secrets(prefix)
        }
        fn get_secret(&self, key: &[u8]) -> Option<Vec<u8>> {
            self.0.get_secret(key)
        }
        fn has_secret(&self, key: &[u8]) -> bool {
            self.0.has_secret(key)
        }
        fn set_secret(&mut self, key: &[u8], value: &[u8]) -> bool {
            self.0.set_secret(key, value)
        }
    }

    impl Secrets for Host<'_> {
        fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
            self.0.get_secret(key)
        }
        fn set(&mut self, key: &[u8], value: &[u8]) -> bool {
            self.0.set_secret(key, value)
        }
        fn remove(&mut self, key: &[u8]) {
            let _ = self.0.remove_secret(key);
        }
    }

    pub struct CloverReaderDelegate;

    /// freenet-migrate's export of the calling web app's slice (`origin ‖ 0 ‖ *`),
    /// for a successor delegate. Only the same web app may ask.
    pub(crate) fn export<S: freenet_migrate::SecretStore>(store: &S, app: &ContractInstanceId, source_generation: u32) -> Response {
        let scope = freenet_migrate::ExportScope::Prefix([app.as_bytes(), &[0]].concat());
        let req = freenet_migrate::ExportRequest { source_generation };
        let origin = MessageOrigin::WebApp(*app);
        match freenet_migrate::handle_export_request(
            store,
            Some(&origin),
            &freenet_migrate::OriginPolicy::SameWebApp(*app),
            &scope,
            &req,
        ) {
            Ok(out) => match out.into_iter().next() {
                Some(OutboundDelegateMsg::ApplicationMessage(m)) => Response::Exported { payload: m.payload },
                _ => Response::Error("the export produced nothing".into()),
            },
            Err(e) => Response::Error(format!("export failed: {e}")),
        }
    }

    #[delegate]
    impl DelegateInterface for CloverReaderDelegate {
        fn process(
            ctx: &mut DelegateCtx,
            _parameters: Parameters<'static>,
            origin: Option<MessageOrigin>,
            message: InboundDelegateMsg,
        ) -> Result<Vec<OutboundDelegateMsg>, DelegateError> {
            let InboundDelegateMsg::ApplicationMessage(msg) = message else {
                return Ok(vec![]);
            };
            // Only web apps, each in its own namespace; no inter-delegate calls.
            let Some(MessageOrigin::WebApp(app)) = origin else {
                return Err(DelegateError::Other("clover-reader's delegate serves web apps only".into()));
            };
            if msg.processed {
                return Err(DelegateError::Other("already processed".into()));
            }
            let req: Request = decode(&msg.payload).map_err(DelegateError::Deser)?;
            let resp = match req {
                Request::Export { source_generation } => export(&Host(ctx), &app, source_generation),
                req => handle(&mut Host(ctx), app.as_bytes(), req),
            };
            let out = ApplicationMessage::new(encode(&resp))
                .with_context(DelegateContext::default())
                .processed(true);
            Ok(vec![OutboundDelegateMsg::ApplicationMessage(out)])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Map(HashMap<Vec<u8>, Vec<u8>>);

    impl Secrets for Map {
        fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
            self.0.get(key).cloned()
        }
        fn set(&mut self, key: &[u8], value: &[u8]) -> bool {
            self.0.insert(key.to_vec(), value.to_vec());
            true
        }
        fn remove(&mut self, key: &[u8]) {
            self.0.remove(key);
        }
    }

    #[test]
    fn apps_have_their_own_namespace() {
        let mut m = Map::default();
        let put = Request::Put { key: "app-key".into(), value: vec![1, 2, 3] };
        assert_eq!(handle(&mut m, b"rss", put), Response::Stored { key: "app-key".into() });
        let get = || Request::Get { key: "app-key".into() };
        assert_eq!(
            handle(&mut m, b"rss", get()),
            Response::Value { key: "app-key".into(), value: Some(vec![1, 2, 3].into()) }
        );
        assert_eq!(handle(&mut m, b"other", get()), Response::Value { key: "app-key".into(), value: None });
        handle(&mut m, b"rss", Request::Delete { key: "app-key".into() });
        assert_eq!(handle(&mut m, b"rss", get()), Response::Value { key: "app-key".into(), value: None });
        assert!(matches!(handle(&mut m, b"rss", Request::Get { key: String::new() }), Response::Error(_)));
    }

    impl freenet_migrate::SecretStore for Map {
        fn list_secrets(&self, prefix: &[u8]) -> Vec<Vec<u8>> {
            self.0.keys().filter(|k| k.starts_with(prefix)).cloned().collect()
        }
        fn get_secret(&self, key: &[u8]) -> Option<Vec<u8>> {
            self.0.get(key).cloned()
        }
        fn has_secret(&self, key: &[u8]) -> bool {
            self.0.contains_key(key)
        }
        fn set_secret(&mut self, key: &[u8], value: &[u8]) -> bool {
            self.0.insert(key.to_vec(), value.to_vec());
            true
        }
    }

    /// A successor delegate can take this one's secrets: the calling app's
    /// slice, and nothing of another app's.
    #[test]
    fn exports_the_callers_slice_for_a_successor() {
        use freenet_stdlib::prelude::ContractInstanceId;
        let (app, other) = (ContractInstanceId::new([1; 32]), ContractInstanceId::new([2; 32]));
        let mut m = Map::default();
        let put = |k: &str| Request::Put { key: k.into(), value: k.as_bytes().to_vec() };
        handle(&mut m, app.as_bytes(), put("identity"));
        handle(&mut m, app.as_bytes(), put("m:abc"));
        handle(&mut m, other.as_bytes(), put("secret-of-another-app"));
        let Response::Exported { payload } = entry::export(&m, &app, 1) else { panic!("no export") };
        let exported: freenet_migrate::ExportedSecrets = decode(&payload).unwrap();
        assert_eq!(exported.source_generation, 1);
        let mut keys: Vec<Vec<u8>> = exported.secrets.iter().map(|(k, _)| k.clone()).collect();
        keys.sort();
        let prefixed = |k: &str| [app.as_bytes(), &[0], k.as_bytes()].concat();
        assert_eq!(keys, vec![prefixed("identity"), prefixed("m:abc")]);
        // the request type the successor sends
        let req = Request::Export { source_generation: 1 };
        assert_eq!(decode::<Request>(&encode(&req)).unwrap(), req);
    }

    #[test]
    fn messages_round_trip() {
        let r = Request::Put { key: "k".into(), value: vec![9] };
        assert_eq!(decode::<Request>(&encode(&r)).unwrap(), r);
    }
}
