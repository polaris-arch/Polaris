use std::sync::{Arc, Mutex, Weak};

pub(crate) type Wake = dyn Fn() + Send + Sync;

/// The OS Activity thread may only wake, not own or mutate the Rust UI.
pub(crate) struct WakeSlot(Mutex<Option<Weak<Wake>>>);

impl WakeSlot {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(crate) fn bind(&self, wake: &Arc<Wake>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(Arc::downgrade(wake));
        }
    }

    pub(crate) fn signal(&self) {
        let wake = self
            .0
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(Weak::upgrade));
        // Never call the platform waker while holding the registry mutex.
        if let Some(wake) = wake {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn absent_or_retired_owner_does_not_receive_signals() {
        let slot = WakeSlot::new();
        let called = Arc::new(AtomicUsize::new(0));
        let handler: Arc<Wake> = Arc::new({
            let called = called.clone();
            move || {
                called.fetch_add(1, Ordering::SeqCst);
            }
        });
        slot.signal();
        assert_eq!(called.load(Ordering::SeqCst), 0);
        slot.bind(&handler);
        slot.signal();
        assert_eq!(called.load(Ordering::SeqCst), 1);
        drop(handler);
        slot.signal();
        assert_eq!(called.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn latest_owner_is_woken_from_platform_thread() {
        let slot = WakeSlot::new();
        let old: Arc<Wake> = Arc::new(|| panic!("replacement must not wake retired UI"));
        let called = Arc::new(AtomicUsize::new(0));
        let current: Arc<Wake> = Arc::new({
            let called = called.clone();
            move || {
                called.fetch_add(1, Ordering::SeqCst);
            }
        });
        slot.bind(&old);
        slot.bind(&current);
        std::thread::scope(|s| {
            s.spawn(|| slot.signal());
        });
        assert_eq!(called.load(Ordering::SeqCst), 1);
    }
}
