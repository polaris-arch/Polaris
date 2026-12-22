//! One process entry may assemble and publish the existing Android UI runtime.
//! This is not a profile, service admission, callback registry, or UI-ready signal.

use std::sync::atomic::{AtomicU8, Ordering};

const UNCLAIMED: u8 = 0;
const CLAIMED: u8 = 1;
const PUBLISHED: u8 = 2;
const ABANDONED: u8 = 3;

struct InitWitness {
    phase: AtomicU8,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InitRefusal {
    InProgress,
    Published,
    Abandoned,
}

#[must_use = "dropping the permit retires this process's incomplete initialization"]
pub(crate) struct InitPermit<'a>(&'a InitWitness);

impl InitWitness {
    const fn new() -> Self {
        Self {
            phase: AtomicU8::new(UNCLAIMED),
        }
    }

    fn claim(&self) -> Result<InitPermit<'_>, InitRefusal> {
        match self
            .phase
            .compare_exchange(UNCLAIMED, CLAIMED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Ok(InitPermit(self)),
            Err(CLAIMED) => Err(InitRefusal::InProgress),
            Err(PUBLISHED) => Err(InitRefusal::Published),
            Err(_) => Err(InitRefusal::Abandoned),
        }
    }
}

impl InitPermit<'_> {
    /// Call only with the existing owner's actual publication receipt.
    pub(crate) fn publish(self, managed: bool) -> Result<(), &'static str> {
        if !managed {
            return Err("Android product runtime is already managed");
        }
        self.0.phase.store(PUBLISHED, Ordering::Release);
        Ok(())
    }
}

impl Drop for InitPermit<'_> {
    fn drop(&mut self) {
        // A partial Bootstrap can already have registered native callbacks.
        // Never restart it in the same process. A cold process has a fresh slot.
        let _ =
            self.0
                .phase
                .compare_exchange(CLAIMED, ABANDONED, Ordering::AcqRel, Ordering::Acquire);
    }
}

#[cfg(target_os = "android")]
static PRODUCT_INIT: InitWitness = InitWitness::new();

#[cfg(target_os = "android")]
pub(crate) fn claim() -> Result<InitPermit<'static>, InitRefusal> {
    PRODUCT_INIT.claim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_publication_blocks_later_entries() {
        let process = InitWitness::new();
        let permit = process.claim().unwrap();
        assert!(matches!(process.claim(), Err(InitRefusal::InProgress)));
        permit.publish(true).unwrap();
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }

    #[test]
    fn publisher_refusal_and_dropped_bootstrap_are_distinct_from_publication() {
        let managed_elsewhere = InitWitness::new();
        assert!(managed_elsewhere.claim().unwrap().publish(false).is_err());
        assert!(matches!(
            managed_elsewhere.claim(),
            Err(InitRefusal::Abandoned)
        ));

        let setup_failed = InitWitness::new();
        drop(setup_failed.claim().unwrap());
        assert!(matches!(setup_failed.claim(), Err(InitRefusal::Abandoned)));

        let new_process = InitWitness::new();
        assert!(new_process.claim().unwrap().publish(true).is_ok());
    }

    #[test]
    fn competing_entries_create_only_one_authorized_publisher() {
        let process = InitWitness::new();
        let barrier = std::sync::Barrier::new(16);
        let claims = std::thread::scope(|threads| {
            (0..16)
                .map(|_| {
                    threads.spawn(|| {
                        barrier.wait();
                        process
                            .claim()
                            .is_ok_and(|permit| permit.publish(true).is_ok())
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|attempt| usize::from(attempt.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(claims, 1);
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }
}
