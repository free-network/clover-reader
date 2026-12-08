//! The local node's WebSocket API, as clover-ui talks to it: freenet-stdlib's
//! browser `WebApi`, the URL from the page's own location, the auth token the
//! node injects, reconnecting in the background, and GETs retried when the
//! connection drops. On top: PUT, UPDATE, subscriptions and the delegate.
//!
//! Nothing here touches Dioxus signals: subscription notifications and the
//! connection status go out as [`Event`]s, which `main` drains inside the
//! Dioxus runtime.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use freenet_stdlib::client_api::{
    ClientError, ClientRequest, ContractError, ContractRequest, ContractResponse, DelegateRequest,
    ErrorKind, HostResponse, RequestError, WebApi,
};
use freenet_stdlib::prelude::*;
use futures::channel::{mpsc, oneshot};
use futures::future::{select, Either};
use futures::lock::Mutex;
use clover_reader_delegate::{Request, Response};
use wasm_bindgen::JsValue;

use crate::util::sleep;

const CONNECT_TIMEOUT_MS: i32 = 5_000;
/// Above the node's 60 s operation TTL, as in River.
const OP_TIMEOUT_MS: i32 = 90_000;
const RECONNECT_MIN_MS: i32 = 1_000;
const RECONNECT_MAX_MS: i32 = 30_000;
const DELEGATE_TIMEOUT_MS: i32 = 15_000;
const AUTH_TOKEN_INVALID: &str = "AUTH_TOKEN_INVALID";

static DELEGATE_WASM: &[u8] = include_bytes!("../contracts/clover_reader_delegate.wasm");

/// What the rest of the app hears about.
pub enum Event {
    Status(bool),
    /// A subscribed contract's new state.
    State { id: String, state: Vec<u8> },
    /// A subscribed contract changed by a delta in its own format: GET it again.
    Changed { id: String },
}

/// A GET's answer: the state, and the code hash (base58) and parameters when asked for.
#[derive(Clone)]
pub struct Got {
    pub state: Vec<u8>,
    pub code: Option<(String, Vec<u8>)>,
}

#[derive(Clone)]
enum Failure {
    NotFound,
    Retry(String),
    Final(String),
}

type GetReply = oneshot::Sender<Result<Got, Failure>>;
type WriteReply = oneshot::Sender<Result<(), String>>;
type DelegateReply = oneshot::Sender<Result<Response, String>>;

#[derive(Default)]
struct Shared {
    gets: RefCell<HashMap<ContractInstanceId, Vec<GetReply>>>,
    writes: RefCell<HashMap<ContractInstanceId, Vec<WriteReply>>>,
    delegate: RefCell<BTreeMap<String, Vec<DelegateReply>>>,
    register_ack: RefCell<Option<oneshot::Sender<()>>>,
    /// Subscribed contracts; `true` when deltas are whole states (ours).
    subscribed: RefCell<HashMap<ContractInstanceId, bool>>,
    current: Cell<u64>,
    lost: Cell<bool>,
    events: RefCell<Option<mpsc::UnboundedSender<Event>>>,
    reconnect: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Shared {
    fn emit(&self, e: Event) {
        if let Some(tx) = &*self.events.borrow() {
            let _ = tx.unbounded_send(e);
        }
    }

    fn answer_get(&self, id: &ContractInstanceId, r: Result<Got, Failure>) -> bool {
        let replies = self.gets.borrow_mut().remove(id).unwrap_or_default();
        let any = !replies.is_empty();
        for reply in replies {
            let _ = reply.send(r.clone());
        }
        any
    }

    fn answer_write(&self, id: &ContractInstanceId, r: Result<(), String>) {
        for reply in self.writes.borrow_mut().remove(id).unwrap_or_default() {
            let _ = reply.send(r.clone());
        }
    }

    fn answer_delegate(&self, r: Response) {
        let key = match &r {
            Response::Value { key, .. } | Response::Stored { key } | Response::Deleted { key } => Some(key.clone()),
            Response::Exported { .. } => Some(clover_reader_delegate::EXPORT_KEY.to_owned()),
            Response::Error(_) => None,
        };
        let mut waiting = self.delegate.borrow_mut();
        // an error carries no key: it answers the oldest waiter
        let key = key.or_else(|| waiting.keys().next().cloned());
        let Some(key) = key else { return };
        let Some(replies) = waiting.get_mut(&key) else { return };
        let reply = replies.remove(0);
        if replies.is_empty() {
            waiting.remove(&key);
        }
        let _ = reply.send(Ok(r));
    }

    fn fail_all(&self, reason: &str, retry: bool) {
        for (_, replies) in self.gets.borrow_mut().drain() {
            for r in replies {
                let _ = r.send(Err(if retry { Failure::Retry(reason.into()) } else { Failure::Final(reason.into()) }));
            }
        }
        for (_, replies) in self.writes.borrow_mut().drain() {
            for r in replies {
                let _ = r.send(Err(reason.into()));
            }
        }
        for (_, replies) in std::mem::take(&mut *self.delegate.borrow_mut()) {
            for r in replies {
                let _ = r.send(Err(reason.into()));
            }
        }
        self.register_ack.borrow_mut().take();
    }

    fn delivered(&self, id: &ContractInstanceId, state: &[u8]) {
        self.emit(Event::State { id: id.to_string(), state: state.to_vec() });
    }

    fn on_result(&self, result: Result<HostResponse, ClientError>) {
        match result {
            Ok(HostResponse::ContractResponse(ContractResponse::GetResponse { key, contract, state })) => {
                let got = Got {
                    state: state.as_ref().to_vec(),
                    code: contract.map(|c| (c.key().encoded_code_hash(), c.params().as_ref().to_vec())),
                };
                // a resubscription's answer has no waiter: it is news
                if !self.answer_get(key.id(), Ok(got.clone())) {
                    self.delivered(key.id(), &got.state);
                }
            }
            Ok(HostResponse::ContractResponse(ContractResponse::NotFound { instance_id })) => {
                self.answer_get(&instance_id, Err(Failure::NotFound));
            }
            Ok(HostResponse::ContractResponse(ContractResponse::PutResponse { key })) => {
                self.answer_write(key.id(), Ok(()))
            }
            Ok(HostResponse::ContractResponse(ContractResponse::UpdateResponse { key, .. })) => {
                self.answer_write(key.id(), Ok(()))
            }
            Ok(HostResponse::ContractResponse(ContractResponse::UpdateNotification { key, update })) => {
                let whole = self.subscribed.borrow().get(key.id()).copied().unwrap_or(false);
                match update {
                    UpdateData::State(s) => self.delivered(key.id(), s.as_ref()),
                    UpdateData::StateAndDelta { state, .. } => self.delivered(key.id(), state.as_ref()),
                    UpdateData::Delta(d) if whole => self.delivered(key.id(), d.as_ref()),
                    _ => self.emit(Event::Changed { id: key.id().to_string() }),
                }
            }
            Ok(HostResponse::DelegateResponse { values, .. }) => {
                // the registration's answer carries no values (as in River)
                if values.is_empty() {
                    if let Some(ack) = self.register_ack.borrow_mut().take() {
                        let _ = ack.send(());
                    }
                }
                for v in values {
                    if let OutboundDelegateMsg::ApplicationMessage(m) = v {
                        match clover_reader_delegate::decode::<Response>(&m.payload) {
                            Ok(r) => self.answer_delegate(r),
                            Err(e) => web_sys::console::warn_1(&e.into()),
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(e) => match e.kind() {
                // a node that never saw the contract says so as an error
                ErrorKind::RequestError(RequestError::ContractError(ContractError::MissingContract { key })) => {
                    self.answer_get(key, Err(Failure::NotFound));
                }
                ErrorKind::RequestError(RequestError::ContractError(ContractError::Get { key, cause })) => {
                    self.answer_get(key.id(), Err(Failure::Retry(cause.to_string())));
                }
                ErrorKind::RequestError(RequestError::ContractError(
                    ContractError::Put { key, cause } | ContractError::Update { key, cause },
                )) => self.answer_write(key.id(), Err(format!("the node refused it: {cause}"))),
                ErrorKind::RequestError(RequestError::DelegateError(d)) => {
                    let reason = format!("the node reported: {d}");
                    for (_, replies) in std::mem::take(&mut *self.delegate.borrow_mut()) {
                        for r in replies {
                            let _ = r.send(Err(reason.clone()));
                        }
                    }
                    self.register_ack.borrow_mut().take();
                }
                _ => {
                    let e = e.to_string();
                    let msg = if e.contains(AUTH_TOKEN_INVALID) {
                        "the node no longer accepts this page's auth token (did it restart?); reload the page".into()
                    } else {
                        format!("the node reported: {e}")
                    };
                    self.fail_all(&msg, !e.contains(AUTH_TOKEN_INVALID));
                }
            },
        }
    }
}

pub fn delegate_key() -> DelegateKey {
    delegate().key().clone()
}

fn delegate() -> Delegate<'static> {
    let code = DelegateCode::from(DELEGATE_WASM.to_vec());
    let params = Parameters::from(Vec::<u8>::new());
    Delegate::from((&code, &params))
}

#[derive(Default)]
pub struct Node {
    api: Mutex<Option<WebApi>>,
    shared: Rc<Shared>,
    registered: Cell<u64>,
}

impl Node {
    /// Connects now and again whenever the connection is lost (1 s, doubling
    /// to 30 s between tries). Events go to `events`.
    pub fn keep_connected(self: &Rc<Self>, events: mpsc::UnboundedSender<Event>) {
        *self.shared.events.borrow_mut() = Some(events);
        let weak = Rc::downgrade(self);
        let running = Rc::new(Cell::new(false));
        let start: Rc<dyn Fn()> = Rc::new(move || {
            if running.replace(true) {
                return;
            }
            let (weak, running) = (weak.clone(), running.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let mut delay = 0;
                loop {
                    if delay > 0 {
                        sleep(delay).await;
                    }
                    let Some(node) = weak.upgrade() else { break };
                    let mut api = node.api.lock().await;
                    if node.ensure_connected(&mut api).await.is_ok() {
                        break;
                    }
                    delay = (delay * 2).clamp(RECONNECT_MIN_MS, RECONNECT_MAX_MS);
                }
                running.set(false);
            });
        });
        *self.shared.reconnect.borrow_mut() = Some(start.clone());
        start();
    }

    /// GET `id`; `None` if the network doesn't have it. A dropped connection
    /// or a failed lookup is tried again (`tries` in all, 1 s, 2 s, … apart),
    /// a "not found" too, since a contract may take a moment to be found.
    /// With `subscribe`, later changes arrive as events; `whole` says this
    /// contract's deltas are whole states.
    pub async fn get(
        &self,
        id: ContractInstanceId,
        with_code: bool,
        subscribe: Option<bool>,
        tries: u32,
    ) -> Result<Option<Got>, String> {
        if let Some(whole) = subscribe {
            self.shared.subscribed.borrow_mut().insert(id, whole);
        }
        let mut delay = RECONNECT_MIN_MS;
        for attempt in 1..=tries.max(1) {
            match self.get_once(id, with_code, subscribe.is_some()).await {
                Ok(got) => return Ok(Some(got)),
                Err(Failure::NotFound) if attempt == tries.max(1) => return Ok(None),
                Err(Failure::Retry(m)) if attempt == tries.max(1) => return Err(m),
                Err(Failure::Final(m)) => return Err(m),
                Err(_) => {
                    sleep(delay).await;
                    delay = (delay * 2).min(RECONNECT_MAX_MS);
                }
            }
        }
        unreachable!("the loop returns on its last try")
    }

    async fn get_once(&self, id: ContractInstanceId, with_code: bool, subscribe: bool) -> Result<Got, Failure> {
        let (tx, rx) = oneshot::channel();
        {
            let mut api = self.api.lock().await;
            self.ensure_connected(&mut api).await.map_err(Failure::Retry)?;
            self.shared.gets.borrow_mut().entry(id).or_default().push(tx);
            let req = ClientRequest::ContractOp(ContractRequest::Get {
                key: id,
                return_contract_code: with_code,
                subscribe,
                blocking_subscribe: false,
            });
            if let Err(e) = self.send(&mut api, req).await {
                self.shared.gets.borrow_mut().remove(&id);
                return Err(Failure::Retry(e));
            }
        }
        match select(rx, Box::pin(sleep(OP_TIMEOUT_MS))).await {
            Either::Left((Ok(r), _)) => r,
            Either::Left((Err(_), _)) => Err(Failure::Retry("the request was dropped".into())),
            Either::Right(_) => Err(Failure::Final(format!("no answer from the node within {} s", OP_TIMEOUT_MS / 1000))),
        }
    }

    /// PUT a new contract with its first state, subscribed (our contracts: deltas are whole states).
    pub async fn put(&self, wasm: &[u8], params: Vec<u8>, state: Vec<u8>) -> Result<(), String> {
        let code = ContractCode::from(wasm.to_vec());
        let contract = ContractContainer::from(ContractWasmAPIVersion::V1(WrappedContract::new(
            Arc::new(code),
            Parameters::from(params),
        )));
        let key = contract.key();
        self.shared.subscribed.borrow_mut().insert(*key.id(), true);
        self.write(
            *key.id(),
            ClientRequest::ContractOp(ContractRequest::Put {
                contract,
                state: WrappedState::new(state),
                related_contracts: Default::default(),
                subscribe: true,
                blocking_subscribe: false,
            }),
        )
        .await
    }

    /// UPDATE `key` with a whole state (our contracts take one as a delta).
    pub async fn update(&self, key: ContractKey, state: Vec<u8>) -> Result<(), String> {
        let id = *key.id();
        self.write(id, ClientRequest::ContractOp(ContractRequest::Update { key, data: UpdateData::State(state.into()) }))
            .await
    }

    async fn write(&self, id: ContractInstanceId, req: ClientRequest<'static>) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut api = self.api.lock().await;
            self.ensure_connected(&mut api).await?;
            self.shared.writes.borrow_mut().entry(id).or_default().push(tx);
            if let Err(e) = self.send(&mut api, req).await {
                self.shared.writes.borrow_mut().remove(&id);
                return Err(e);
            }
        }
        match select(rx, Box::pin(sleep(OP_TIMEOUT_MS))).await {
            Either::Left((Ok(r), _)) => r,
            Either::Left((Err(_), _)) => Err("the request was dropped".into()),
            Either::Right(_) => Err(format!("no answer from the node within {} s", OP_TIMEOUT_MS / 1000)),
        }
    }

    /// Asks the delegate, registering it first on each connection and
    /// waiting for the node's confirmation (freenet/river#709).
    pub async fn delegate(&self, req: Request) -> Result<Response, String> {
        let key = match &req {
            Request::Get { key } | Request::Put { key, .. } | Request::Delete { key } => key.clone(),
            Request::Export { .. } => clover_reader_delegate::EXPORT_KEY.to_owned(),
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut api = self.api.lock().await;
            self.ensure_connected(&mut api).await?;
            let conn = self.shared.current.get();
            if self.registered.get() != conn {
                let (ack_tx, ack_rx) = oneshot::channel();
                *self.shared.register_ack.borrow_mut() = Some(ack_tx);
                let register = ClientRequest::DelegateOp(DelegateRequest::RegisterDelegate {
                    delegate: DelegateContainer::Wasm(DelegateWasmAPIVersion::V1(delegate())),
                    // ignored: the node derives the storage key itself
                    cipher: [0; 32],
                    nonce: [0; 24],
                });
                self.send(&mut api, register).await?;
                match select(ack_rx, Box::pin(sleep(DELEGATE_TIMEOUT_MS))).await {
                    Either::Left((Ok(()), _)) => self.registered.set(conn),
                    Either::Left((Err(_), _)) => return Err("the node refused clover-reader's delegate".into()),
                    Either::Right(_) => return Err("the node did not confirm clover-reader's delegate".into()),
                }
            }
            self.shared.delegate.borrow_mut().entry(key.clone()).or_default().push(tx);
            let msg = ClientRequest::DelegateOp(DelegateRequest::ApplicationMessages {
                key: delegate_key(),
                params: Parameters::from(Vec::<u8>::new()),
                inbound: vec![InboundDelegateMsg::ApplicationMessage(ApplicationMessage::new(clover_reader_delegate::encode(&req)))],
            });
            if let Err(e) = self.send(&mut api, msg).await {
                self.shared.delegate.borrow_mut().remove(&key);
                return Err(e);
            }
        }
        match select(rx, Box::pin(sleep(DELEGATE_TIMEOUT_MS))).await {
            Either::Left((Ok(Ok(Response::Error(e))), _)) => Err(e),
            Either::Left((Ok(r), _)) => r,
            Either::Left((Err(_), _)) => Err("the delegate request was dropped".into()),
            Either::Right(_) => Err("the delegate did not answer".into()),
        }
    }

    async fn ensure_connected(&self, api: &mut Option<WebApi>) -> Result<(), String> {
        if api.is_none() || self.shared.lost.get() {
            *api = None;
            *api = Some(self.connect().await?);
            // resubscribe after a reconnect: the answers come back as events
            let ids: Vec<ContractInstanceId> = self.shared.subscribed.borrow().keys().copied().collect();
            for id in ids {
                let req = ClientRequest::ContractOp(ContractRequest::Get {
                    key: id,
                    return_contract_code: false,
                    subscribe: true,
                    blocking_subscribe: false,
                });
                self.send(api, req).await?;
            }
        }
        Ok(())
    }

    async fn send(&self, api: &mut Option<WebApi>, req: ClientRequest<'static>) -> Result<(), String> {
        let api = api.as_mut().ok_or("not connected to the node")?;
        api.send(req).await.map_err(|e| {
            self.shared.lost.set(true);
            format!("sending to the node failed: {e}")
        })
    }

    async fn connect(&self) -> Result<WebApi, String> {
        let (url, host) = websocket_url()?;
        let socket =
            web_sys::WebSocket::new(&url).map_err(|_| format!("could not open a WebSocket to the node at {host}"))?;
        let conn = self.shared.current.get() + 1;
        self.shared.current.set(conn);
        self.shared.lost.set(false);

        let (open_tx, open_rx) = oneshot::channel::<bool>();
        let open_tx = Rc::new(RefCell::new(Some(open_tx)));
        let on_result = {
            let shared = self.shared.clone();
            move |r| shared.on_result(r)
        };
        let on_error = {
            let shared = self.shared.clone();
            let open_tx = open_tx.clone();
            move |e: freenet_stdlib::client_api::Error| {
                if let Some(tx) = open_tx.borrow_mut().take() {
                    let _ = tx.send(false);
                }
                if shared.current.get() == conn {
                    shared.lost.set(true);
                    shared.emit(Event::Status(false));
                    shared.fail_all(&format!("lost the connection to the node ({e})"), true);
                    let reconnect = shared.reconnect.borrow().clone();
                    if let Some(r) = reconnect {
                        r();
                    }
                }
            }
        };
        let api = WebApi::start(socket.clone(), on_result, on_error, move || {
            if let Some(tx) = open_tx.borrow_mut().take() {
                let _ = tx.send(true);
            }
        });
        // stdlib's onerror reads ErrorEvent fields off a plain Event and
        // throws; the close event that follows reports the failure (as River).
        socket.set_onerror(None);
        let failed = match select(open_rx, Box::pin(sleep(CONNECT_TIMEOUT_MS))).await {
            Either::Left((Ok(true), _)) => {
                self.shared.emit(Event::Status(true));
                return Ok(api);
            }
            Either::Left(_) => "closed the connection before it opened".to_owned(),
            Either::Right(_) => format!("did not answer within {} s", CONNECT_TIMEOUT_MS / 1000),
        };
        self.shared.lost.set(true);
        self.shared.emit(Event::Status(false));
        Err(format!("could not connect to the Freenet node at {host}: it {failed}. Is the node running?"))
    }
}

/// `ws[s]://<page host>/v1/contract/command?encodingProtocol=native[&authToken=…]`, and the host.
fn websocket_url() -> Result<(String, String), String> {
    let window = web_sys::window().ok_or("no window")?;
    let location = window.location();
    let host = location.host().map_err(|_| "cannot read the page's host")?;
    let scheme = match location.protocol().as_deref() {
        Ok("https:") => "wss:",
        _ => "ws:",
    };
    let mut url = format!("{scheme}//{host}/v1/contract/command?encodingProtocol=native");
    if let Some(token) = js_sys::Reflect::get(&window, &JsValue::from_str("__FREENET_AUTH_TOKEN__"))
        .ok()
        .and_then(|t| t.as_string())
    {
        url += &format!("&authToken={token}");
    }
    Ok((url, host))
}

/// A contract instance id from its base58 form.
pub fn instance_id(id: &str) -> Result<ContractInstanceId, String> {
    ContractInstanceId::try_from(id.to_owned()).map_err(|e| format!("bad contract id {id:?}: {e}"))
}

/// The key of our contract `wasm` with `params`.
pub fn contract_key(wasm: &[u8], params: &[u8]) -> ContractKey {
    let code = ContractCode::from(wasm.to_vec());
    ContractKey::from_params(code.hash_str(), Parameters::from(params.to_vec())).expect("a code hash")
}
