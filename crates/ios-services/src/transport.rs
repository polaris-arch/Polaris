//! Host-neutral request and event delivery to the process's UIKit services.
use serde::{de::DeserializeOwned, Serialize};
use std::{
    collections::HashMap,
    ffi::{c_char, CStr, CString},
    fmt,
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock, PoisonError,
    },
};
use tokio::sync::oneshot;

type Delivery = Result<serde_json::Value, InvokeError>;
type Pending = Box<dyn FnOnce(Delivery) + Send>;
type Event = Arc<dyn Fn(&CStr) + Send + Sync>;

static OWNER: OnceLock<NonZeroUsize> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn pending() -> &'static Mutex<HashMap<u64, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<u64, Pending>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

fn channels() -> &'static Mutex<HashMap<u64, Event>> {
    static CHANNELS: OnceLock<Mutex<HashMap<u64, Event>>> = OnceLock::new();
    CHANNELS.get_or_init(Default::default)
}

extern "C" {
    fn polaris_ios_initialize_services() -> usize;
    fn polaris_ios_dispatch_service(
        owner: usize,
        request: u64,
        command: *const c_char,
        payload: *const c_char,
        reply: extern "C" fn(u64, bool, *const c_char),
        event: extern "C" fn(u64, *const c_char),
    );
}

pub(super) fn initialize() -> Result<(), String> {
    // The Swift bootstrap rejects calls off the main thread. The address
    // belongs to the process's Swift owner and survives scene replacement.
    let owner = NonZeroUsize::new(unsafe { polaris_ios_initialize_services() })
        .ok_or("iOS native services must be initialized on the UIKit main thread")?;
    if *OWNER.get_or_init(|| owner) != owner {
        return Err("iOS native services returned a different owner".into());
    }
    Ok(())
}

pub(super) fn require_services() -> Result<(), String> {
    service_owner().map(|_| ()).map_err(|err| err.to_string())
}

fn service_owner() -> Result<NonZeroUsize, InvokeError> {
    OWNER
        .get()
        .copied()
        .ok_or_else(|| InvokeError::Transport("iOS VPN service is not initialized".into()))
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct Rejection {
    pub(super) code: Option<String>,
    pub(super) message: Option<String>,
}

#[derive(Debug)]
pub(super) enum InvokeError {
    Rejected(Rejection),
    Transport(String),
}

impl InvokeError {
    fn malformed(error: serde_json::Error) -> Self {
        Self::Transport(format!("failed to deserialize response: {error}"))
    }
}

impl fmt::Display for InvokeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(message) => f.write_str(message),
            Self::Rejected(rejection) => {
                if let Some(code) = &rejection.code {
                    write!(f, "[{code}]")?;
                    if rejection.message.is_some() {
                        f.write_str(" - ")?;
                    }
                }
                if let Some(message) = &rejection.message {
                    f.write_str(message)?;
                }
                Ok(())
            }
        }
    }
}

struct PendingReply(u64);

impl Drop for PendingReply {
    fn drop(&mut self) {
        let retired = pending()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
        drop(retired);
    }
}

fn dispatch(
    command: &str,
    payload: serde_json::Value,
    receive: impl FnOnce(Delivery) + Send + 'static,
) -> Result<PendingReply, InvokeError> {
    let owner = service_owner()?;
    let command = CString::new(command)
        .map_err(|_| InvokeError::Transport("iOS command contains a NUL".into()))?;
    let payload = serde_json::to_vec(&payload)
        .map_err(|error| InvokeError::Transport(format!("failed to serialize payload: {error}")))?;
    let payload = CString::new(payload)
        .map_err(|_| InvokeError::Transport("iOS request payload contains a NUL".into()))?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    pending()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, Box::new(receive));
    // Swift copies the two C strings synchronously and queues the actual
    // operation. Reply and event payloads are borrowed for their callbacks.
    unsafe {
        polaris_ios_dispatch_service(
            owner.get(),
            id,
            command.as_ptr(),
            payload.as_ptr(),
            receive_reply,
            receive_event,
        );
    }
    Ok(PendingReply(id))
}

extern "C" fn receive_reply(id: u64, success: bool, payload: *const c_char) {
    let receive = pending()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    if let Some(receive) = receive {
        let result = if payload.is_null() {
            Err(InvokeError::Transport("iOS response is missing".into()))
        } else {
            let bytes = unsafe { CStr::from_ptr(payload) }.to_bytes();
            if success {
                serde_json::from_slice(bytes).map_err(InvokeError::malformed)
            } else {
                match serde_json::from_slice(bytes) {
                    Ok(rejection) => Err(InvokeError::Rejected(rejection)),
                    Err(error) => Err(InvokeError::malformed(error)),
                }
            }
        };
        // Remove the reply before calling the receiver. Duplicate callbacks
        // are harmless, and a receiver may issue another native request.
        receive(result);
    }
}

pub(super) async fn invoke<T: DeserializeOwned>(
    command: &str,
    payload: serde_json::Value,
) -> Result<T, InvokeError> {
    let (sender, receiver) = oneshot::channel();
    let _pending = dispatch(command, payload, move |reply| {
        let _ = sender.send(reply);
    })?;
    let reply = receiver
        .await
        .map_err(|_| InvokeError::Transport("iOS response channel closed".into()))??;
    serde_json::from_value(reply).map_err(InvokeError::malformed)
}

pub(super) fn invoke_blocking<T: DeserializeOwned>(
    command: &str,
    payload: serde_json::Value,
) -> Result<T, InvokeError> {
    let (sender, receiver) = mpsc::channel();
    let _pending = dispatch(command, payload, move |reply| {
        let _ = sender.send(reply);
    })?;
    let reply = receiver
        .recv()
        .map_err(|_| InvokeError::Transport("iOS response channel closed".into()))??;
    serde_json::from_value(reply).map_err(InvokeError::malformed)
}

/// An event subscription lives only while its Rust owner holds this handle.
#[derive(Serialize)]
pub(super) struct Channel(u64);

impl Channel {
    pub(super) fn new(receive: impl Fn(&CStr) + Send + Sync + 'static) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        channels()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, Arc::new(receive));
        Self(id)
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let retired = channels()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
        drop(retired);
    }
}

extern "C" fn receive_event(id: u64, payload: *const c_char) {
    let receive = channels()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
        .cloned();
    if let Some(receive) = receive.filter(|_| !payload.is_null()) {
        receive(unsafe { CStr::from_ptr(payload) });
    }
}
