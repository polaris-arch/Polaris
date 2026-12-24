//! The existing one-slot handoff from an iOS routing intent to its App owner.
use polaris_config_engine::user_config::ProxyMode;
use std::sync::{Mutex, PoisonError};

pub(super) struct QuickModeAdmission {
    waiting: Mutex<Option<ProxyMode>>,
}

impl QuickModeAdmission {
    pub(super) const fn new() -> Self {
        Self {
            waiting: Mutex::new(None),
        }
    }

    /// The final owner check and pending-mode replacement are one turn.
    /// A current owner consumes the request directly and clears old pending work.
    pub(super) fn admit<Owner>(
        &self,
        mode: ProxyMode,
        ready_owner: impl FnOnce() -> Option<Owner>,
    ) -> Option<Owner> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let owner = ready_owner();
        *waiting = owner.is_none().then_some(mode);
        owner
    }

    pub(super) fn take_pending(&self) -> Option<ProxyMode> {
        self.waiting.lock().ok().and_then(|mut mode| mode.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn cold_requests_replace_in_the_same_slot_and_drain_once() {
        let slot = QuickModeAdmission::new();
        assert_eq!(slot.take_pending(), None);
        for mode in [ProxyMode::Global, ProxyMode::Direct, ProxyMode::Smart] {
            assert!(slot.admit(mode, || None::<()>).is_none());
        }
        assert_eq!(slot.take_pending(), Some(ProxyMode::Smart));
        assert_eq!(slot.take_pending(), None);
    }

    #[test]
    fn warm_request_uses_the_exact_checked_owner_and_clears_an_older_mode() {
        let slot = QuickModeAdmission::new();
        assert!(slot.admit(ProxyMode::Global, || None::<()>).is_none());
        let exact = Cell::new(0);
        let ready = slot.admit(ProxyMode::Direct, || {
            assert!(
                slot.waiting.try_lock().is_err(),
                "lookup must own the handoff turn"
            );
            exact.set(exact.get() + 1);
            Some(&exact)
        });
        assert!(std::ptr::eq(ready.unwrap(), &exact));
        assert_eq!(exact.get(), 1);
        assert_eq!(slot.take_pending(), None);
    }
}
