//! The formal session transport delegates to an existing process exit owner.
//! An acknowledgement is not a cleanup receipt: it is part of the session
//! protocol and retains the same ordering and reply policy.

use std::future::Future;

pub(crate) trait SessionExit: Sync {
    fn is_committed(&self) -> bool;
    fn request_quit(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn finish_committed_exit(&self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogoutAction {
    Ignore,
    Reply,
    QuitThenReply,
    QuitWithoutReply,
}

pub(super) fn logout_action(
    member: Option<&str>,
    xfce: bool,
    committed: impl FnOnce() -> bool,
) -> LogoutAction {
    match member {
        Some("QueryEndSession") => LogoutAction::Reply,
        Some("EndSession") => LogoutAction::QuitThenReply,
        // Xfce can request an individual client stop without ending the session.
        Some("Stop") if xfce && !committed() => LogoutAction::QuitWithoutReply,
        _ => LogoutAction::Ignore,
    }
}

pub(super) async fn request_session_quit(exit: &impl SessionExit) -> Result<(), String> {
    match exit.request_quit().await {
        // A simultaneous intent may already have committed the same exit.
        Err(error) if !exit.is_committed() => Err(error),
        _ => Ok(()),
    }
}

/// An unavailable desktop session API must not cancel a live logind listener,
/// and an unavailable logind must not cancel the desktop session listener.
pub(super) async fn run_session_legs<E>(
    logout: impl Future<Output = Result<(), E>>,
    shutdown: impl Future<Output = Result<(), E>>,
    mut report: impl FnMut(E),
) {
    let (logout, shutdown) = tokio::join!(logout, shutdown);
    for error in [logout, shutdown].into_iter().filter_map(Result::err) {
        report(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        future::{poll_fn, ready},
        pin::pin,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    #[test]
    fn consults_commit_only_for_xfce_stop_and_preserves_the_reply_policy() {
        let never = || panic!("this signal must not consult commit state");
        for xfce in [false, true] {
            assert_eq!(
                logout_action(Some("QueryEndSession"), xfce, never),
                LogoutAction::Reply
            );
            assert_eq!(
                logout_action(Some("EndSession"), xfce, never),
                LogoutAction::QuitThenReply
            );
            assert_eq!(
                logout_action(Some("CancelEndSession"), xfce, never),
                LogoutAction::Ignore
            );
            assert_eq!(logout_action(None, xfce, never), LogoutAction::Ignore);
        }
        assert_eq!(
            logout_action(Some("Stop"), false, never),
            LogoutAction::Ignore
        );
        assert_eq!(
            logout_action(Some("Stop"), true, || true),
            LogoutAction::Ignore
        );
        assert_eq!(
            logout_action(Some("Stop"), true, || false),
            LogoutAction::QuitWithoutReply,
        );
    }

    #[test]
    fn one_unavailable_listener_does_not_cancel_the_other() {
        for logout_fails_first in [false, true] {
            let released = Cell::new(false);
            let reports = RefCell::new(Vec::new());
            let leg = |unavailable, name| {
                let released = &released;
                poll_fn(move |_| {
                    if unavailable {
                        Poll::Ready(Err(name))
                    } else if released.get() {
                        Poll::Ready(Ok(()))
                    } else {
                        Poll::Pending
                    }
                })
            };
            let mut task = pin!(run_session_legs(
                leg(logout_fails_first, "logout"),
                leg(!logout_fails_first, "shutdown"),
                |error| reports.borrow_mut().push(error),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert_eq!(task.as_mut().poll(&mut cx), Poll::Pending);
            assert!(reports.borrow().is_empty());
            released.set(true);
            assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(()));
            let unavailable = if logout_fails_first {
                "logout"
            } else {
                "shutdown"
            };
            assert_eq!(reports.borrow().as_slice(), [unavailable]);
        }
    }

    #[test]
    fn reports_both_unavailable_interfaces_in_existing_order() {
        let reports = RefCell::new(Vec::new());
        let mut task = pin!(run_session_legs(
            ready(Err("logout")),
            ready(Err("shutdown")),
            |error| reports.borrow_mut().push(error),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(()));
        assert_eq!(reports.borrow().as_slice(), ["logout", "shutdown"]);
    }

    struct Fixture {
        result: Result<(), &'static str>,
        committed: AtomicBool,
        quit_calls: AtomicUsize,
        read_calls: AtomicUsize,
    }

    impl SessionExit for Fixture {
        fn is_committed(&self) -> bool {
            self.read_calls.fetch_add(1, Ordering::SeqCst);
            self.committed.load(Ordering::SeqCst)
        }

        async fn request_quit(&self) -> Result<(), String> {
            self.quit_calls.fetch_add(1, Ordering::SeqCst);
            self.result.map_err(str::to_owned)
        }
    }

    #[test]
    fn one_request_uses_the_same_owner_and_only_suppresses_a_committed_error() {
        for (result, committed, expected, reads) in [
            (Ok(()), false, Ok(()), 0),
            (Err("still draining"), false, Err("still draining"), 1),
            (Err("another request committed"), true, Ok(()), 1),
        ] {
            let exit = Fixture {
                result,
                committed: AtomicBool::new(committed),
                quit_calls: AtomicUsize::new(0),
                read_calls: AtomicUsize::new(0),
            };
            let mut future = pin!(request_session_quit(&exit));
            let mut cx = Context::from_waker(Waker::noop());
            assert_eq!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(expected.map_err(str::to_owned))
            );
            assert_eq!(exit.quit_calls.load(Ordering::SeqCst), 1);
            assert_eq!(exit.read_calls.load(Ordering::SeqCst), reads);
        }
    }
}
