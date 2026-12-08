//! The node, and what this device keeps in clover-reader's delegate (DESIGN.md §6).

use std::rc::Rc;

use clover_reader_delegate::{Request, Response};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::node::Node;

thread_local! {
    static NODE: Rc<Node> = Rc::new(Node::default());
}

pub fn node() -> Rc<Node> {
    NODE.with(Rc::clone)
}

/// A stored value, CBOR-decoded; `None` if absent.
pub async fn get<T: DeserializeOwned>(key: &str) -> Result<Option<T>, String> {
    match node().delegate(Request::Get { key: key.into() }).await? {
        Response::Value { value: Some(v), .. } => {
            clover_reader_core::decode(&v).map(Some).map_err(|e| format!("stored {key} is unreadable: {e}"))
        }
        Response::Value { value: None, .. } => Ok(None),
        other => Err(format!("unexpected answer from the delegate: {other:?}")),
    }
}

pub async fn put<T: Serialize>(key: &str, value: &T) -> Result<(), String> {
    let value = clover_reader_core::encode(value);
    if value.len() > clover_reader_delegate::MAX_VALUE {
        return Err(format!("{key} is too large to store ({} bytes)", value.len()));
    }
    match node().delegate(Request::Put { key: key.into(), value }).await? {
        Response::Stored { .. } => Ok(()),
        other => Err(format!("could not store {key}: {other:?}")),
    }
}

pub async fn delete(key: &str) -> Result<(), String> {
    node().delegate(Request::Delete { key: key.into() }).await.map(|_| ())
}
