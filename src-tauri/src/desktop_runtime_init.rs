//! One desktop process assembles its application runtime only once at a time.
//! This witness does not acquire the OS single-instance lease, admit a profile,
//! or own the runtime, window, or startup jobs.

use std::sync::atomic::{AtomicU8, Ordering};

const AVAILABLE: u8 = 0;
const ASSEMBLING: u8 = 1;
const PUBLISHED: u8 = 2;

struct DesktopPublication {
    phase: AtomicU8,
}

#[must_use = "retain the claim until the host publishes its actual runtime"]
pub(crate) struct DesktopRuntimePermit<'a> {
    slot: &'a DesktopPublication,
}

impl DesktopPublication {
    const fn new() -> Self {
        Self {
            phase: AtomicU8::new(AVAILABLE),
        }
    }

    fn claim(&self) -> Result<DesktopRuntimePermit<'_>, &'static str> {
        match self.phase.compare_exchange(
            AVAILABLE,
            ASSEMBLING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(DesktopRuntimePermit { slot: self }),
            Err(ASSEMBLING) => Err("desktop runtime initialization is already in progress"),
            Err(_) => Err("desktop runtime is already initialized"),
        }
    }
}

impl DesktopRuntimePermit<'_> {
    /// A refusal from the existing app registry means another runtime already
    /// owns that slot. Fail this setup without arming jobs or retrying assembly.
    pub(crate) fn confirm_managed(self, managed: bool) -> Result<(), &'static str> {
        self.publish(());
        if managed {
            Ok(())
        } else {
            Err("desktop application runtime is already managed")
        }
    }

    /// Publish the host's already constructed owner, not a window instance.
    pub(crate) fn publish<T>(self, managed_owner: T) -> T {
        self.slot.phase.store(PUBLISHED, Ordering::Release);
        managed_owner
    }
}

impl Drop for DesktopRuntimePermit<'_> {
    fn drop(&mut self) {
        // Failed preparation before publication did not occupy the registry.
        // A cold retry may claim again, but never after an owner was published.
        let _ = self.slot.phase.compare_exchange(
            ASSEMBLING,
            AVAILABLE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

static DESKTOP_PUBLICATION: DesktopPublication = DesktopPublication::new();

pub(crate) fn claim() -> Result<DesktopRuntimePermit<'static>, &'static str> {
    DESKTOP_PUBLICATION.claim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn both_desktop_consumers_share_the_same_process_claim() {
        let probe = claim().unwrap();
        assert!(matches!(
            claim(),
            Err("desktop runtime initialization is already in progress")
        ));
        drop(probe);
        assert!(claim().unwrap().confirm_managed(true).is_ok());
        assert!(claim().is_err());
    }

    #[test]
    fn prepublication_failure_can_be_retried_but_not_reentered() {
        let process = DesktopPublication::new();
        let permit = process.claim().unwrap();
        assert!(matches!(
            process.claim(),
            Err("desktop runtime initialization is already in progress")
        ));
        drop(permit);
        assert!(process.claim().unwrap().confirm_managed(true).is_ok());
        assert!(matches!(
            process.claim(),
            Err("desktop runtime is already initialized")
        ));
    }

    #[test]
    fn a_product_registry_refusal_never_admits_a_replacement() {
        let process = DesktopPublication::new();
        let result = process.claim().unwrap().confirm_managed(false);
        assert_eq!(
            result,
            Err("desktop application runtime is already managed")
        );
        assert!(process.claim().is_err());
    }

    #[test]
    fn isolated_publication_preserves_the_identical_owner_even_after_window_drop() {
        let process = DesktopPublication::new();
        let owner = Arc::new(String::from("synthetic owner; no window"));
        let weak = Arc::downgrade(&owner);
        let owner = process.claim().unwrap().publish(owner);
        assert!(Arc::ptr_eq(&owner, &weak.upgrade().unwrap()));
        drop(owner);
        assert!(weak.upgrade().is_none());
        assert!(process.claim().is_err());
        // A separate process has its own registry; this is not an OS lease.
        assert!(DesktopPublication::new().claim().is_ok());
    }

    #[test]
    fn concurrent_publishers_admit_only_one_assembler() {
        let process = DesktopPublication::new();
        let start = Barrier::new(12);
        let claims = std::thread::scope(|threads| {
            (0..12)
                .map(|_| {
                    threads.spawn(|| {
                        start.wait();
                        process
                            .claim()
                            .is_ok_and(|permit| permit.confirm_managed(true).is_ok())
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|thread| usize::from(thread.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(claims, 1);
        assert!(process.claim().is_err());
    }
}
