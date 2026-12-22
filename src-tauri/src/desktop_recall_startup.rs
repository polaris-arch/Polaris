//! Startup latch for the installed desktop window owner, not an instance lease.
use std::sync::Mutex;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Startup {
    #[default]
    Waiting,
    Pending,
    Ready,
    Blocked,
}

#[derive(Default)]
pub(crate) struct StartupRecall(Mutex<Startup>);

impl StartupRecall {
    /// Return true only when the current GUI owner can act on the request.
    pub(crate) fn request(&self) -> bool {
        let mut state = self.0.lock().expect("startup recall lock");
        match *state {
            Startup::Waiting | Startup::Pending => {
                *state = Startup::Pending;
                false
            }
            Startup::Ready => true,
            Startup::Blocked => false,
        }
    }

    /// Commit the setup outcome and consume at most one remembered recall.
    pub(crate) fn finish(&self, installed_owner: bool) -> bool {
        let mut state = self.0.lock().expect("startup recall lock");
        if matches!(*state, Startup::Ready | Startup::Blocked) {
            return false;
        }
        let replay = installed_owner && *state == Startup::Pending;
        *state = if installed_owner { Startup::Ready } else { Startup::Blocked };
        replay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_received_before_setup_are_delivered_once_after_ready() {
        let recall = StartupRecall::default();
        for _ in 0..8 {
            assert!(!recall.request());
        }
        assert!(recall.finish(true));
        assert!(!recall.finish(true));
        assert!(!recall.finish(false));
        assert!(recall.request());
    }

    #[test]
    fn running_without_an_early_request_does_not_reveal_a_window() {
        let recall = StartupRecall::default();
        assert!(!recall.finish(true));
        assert!(recall.request());
        assert!(recall.request());
    }

    #[test]
    fn blocked_setup_discards_the_pending_and_never_replays_it() {
        let recall = StartupRecall::default();
        assert!(!recall.request());
        assert!(!recall.finish(false));
        assert!(!recall.request());
        assert!(!recall.finish(true));
        assert!(!recall.request());
    }
}
