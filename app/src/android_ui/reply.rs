//! Replies from the installed Android Activity, including its system pickers.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        atomic::{AtomicI32, Ordering},
        Mutex,
    },
};
use tokio::sync::oneshot;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CommandError {
    #[error("the Android Activity is unavailable")]
    ActivityUnavailable,
    #[error("Android command IDs exhausted")]
    Exhausted,
    #[error("Android JNI transport failed: {0}")]
    Transport(String),
    #[error("Android command payload could not be serialized: {0}")]
    Request(serde_json::Error),
    #[error("Android command response could not be deserialized: {0}")]
    Response(serde_json::Error),
    #[error("Android returned both success and error")]
    InvalidReply,
    #[error(transparent)]
    Rejected(#[from] Rejection),
}

impl CommandError {
    pub(super) fn transport(error: impl fmt::Display) -> Self {
        Self::Transport(error.to_string())
    }
}

#[derive(Debug, Deserialize, thiserror::Error)]
pub(crate) struct Rejection {
    pub(crate) code: Option<String>,
    pub(crate) message: Option<String>,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(code) = &self.code {
            write!(f, "[{code}]")?;
            if self.message.is_some() {
                f.write_str(" - ")?;
            }
        }
        if let Some(message) = &self.message {
            f.write_str(message)?;
        }
        Ok(())
    }
}

pub(super) type Reply = Result<Option<String>, CommandError>;

static NEXT_ID: AtomicI32 = AtomicI32::new(0);
static PENDING: Mutex<BTreeMap<i32, oneshot::Sender<Reply>>> = Mutex::new(BTreeMap::new());

struct Pending(i32);

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.lock().unwrap().remove(&self.0);
    }
}

pub(super) async fn invoke<T: DeserializeOwned>(
    payload: impl Serialize,
    dispatch: impl FnOnce(i32, &str) -> Result<(), CommandError>,
) -> Result<T, CommandError> {
    let payload = serde_json::to_string(&payload).map_err(CommandError::Request)?;
    // A late callback can never settle a newer command, even after cancellation.
    let id = NEXT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| CommandError::Exhausted)?;
    let (send, receive) = oneshot::channel();
    PENDING.lock().unwrap().insert(id, send);
    let _pending = Pending(id);
    dispatch(id, &payload)?;
    let success = receive
        .await
        .map_err(|_| CommandError::ActivityUnavailable)??;
    serde_json::from_str(success.as_deref().unwrap_or("null")).map_err(CommandError::Response)
}

// Take ownership before decoding or waking the caller. A duplicate or late
// reply never touches JNI strings and cannot block the next request.
pub(super) fn complete(id: i32, response: impl FnOnce() -> Reply) {
    let sender = PENDING.lock().unwrap().remove(&id);
    if let Some(sender) = sender {
        let _ = sender.send(response());
    }
}

pub(super) fn decode(success: Option<String>, error: Option<String>) -> Reply {
    match (success, error) {
        (Some(_), Some(_)) => Err(CommandError::InvalidReply),
        (None, Some(error)) => Err(serde_json::from_str::<Rejection>(&error)
            .map(CommandError::Rejected)
            .unwrap_or_else(CommandError::Response)),
        (success, None) => Ok(success),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completes_typed_and_void_replies_once_and_preserves_rejection_codes() {
        let result: Vec<u32> = invoke((), |id, payload| {
            assert_eq!(payload, "null");
            complete(id, || decode(Some("[2,5]".into()), None));
            complete(id, || panic!("duplicate response was evaluated"));
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(result, [2, 5]);
        invoke::<()>((), |id, _| {
            complete(id, || decode(None, None));
            Ok(())
        })
        .await
        .unwrap();
        let error = invoke::<()>((), |id, _| {
            complete(id, || {
                decode(
                    None,
                    Some(r#"{"code":"RESULT_PENDING","message":"busy"}"#.into()),
                )
            });
            Ok(())
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "[RESULT_PENDING] - busy");
        assert!(matches!(error, CommandError::Rejected(rejection)
            if rejection.code.as_deref() == Some("RESULT_PENDING")));
    }

    #[tokio::test]
    async fn cancellation_and_failed_dispatch_release_the_original_request() {
        let (send, receive) = oneshot::channel();
        let task = tokio::spawn(invoke::<()>((), |id, _| {
            let _ = send.send(id);
            Ok(())
        }));
        let canceled = receive.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let mut failed = None;
        let result = invoke::<()>((), |id, _| {
            failed = Some(id);
            Err(CommandError::ActivityUnavailable)
        })
        .await;
        assert!(matches!(result, Err(CommandError::ActivityUnavailable)));
        invoke::<()>((), |current, _| {
            assert_ne!(current, canceled);
            assert_ne!(Some(current), failed);
            for id in [canceled, failed.unwrap()] {
                complete(id, || panic!("reply after cancellation or failed dispatch"));
            }
            complete(current, || decode(None, None));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn rejects_malformed_replies_without_hanging_or_panicking() {
        for (success, error) in [(Some("bad json"), None), (None, Some("[]bad"))] {
            let result = invoke::<()>((), |id, _| {
                complete(id, || {
                    decode(success.map(str::to_owned), error.map(str::to_owned))
                });
                Ok(())
            })
            .await;
            assert!(matches!(result, Err(CommandError::Response(_))));
        }
        assert!(matches!(
            decode(Some("null".into()), Some("{}".into())),
            Err(CommandError::InvalidReply)
        ));
    }
}
