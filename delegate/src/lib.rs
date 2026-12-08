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
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Response {
    Value { key: String, value: Option<serde_bytes::ByteBuf> },
    Stored { key: String },
    Deleted { key: String },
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
            let resp = handle(&mut Host(ctx), app.as_bytes(), req);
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

    #[test]
    fn messages_round_trip() {
        let r = Request::Put { key: "k".into(), value: vec![9] };
        assert_eq!(decode::<Request>(&encode(&r)).unwrap(), r);
    }
}
