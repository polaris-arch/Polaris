//! One process entry may assemble and publish the existing Android UI runtime.
//! This is not a profile, service admission, callback registry, or UI-ready signal.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use crate::runtime::AppRuntime;

/// The published owner lends a synchronous reference, never a second runtime
/// or a renderer handle. A reader cannot choose a different provider.
pub(crate) type RuntimeBorrow = fn(&mut dyn FnMut(&AppRuntime));

const UNCLAIMED: u8 = 0;
const CLAIMED: u8 = 1;
const PUBLISHED: u8 = 2;
const ABANDONED: u8 = 3;

struct InitWitness {
    phase: AtomicU8,
    borrow: OnceLock<RuntimeBorrow>,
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
            borrow: OnceLock::new(),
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

    fn with_runtime<R>(&self, use_runtime: impl FnOnce(&AppRuntime) -> R) -> Option<R> {
        if self.phase.load(Ordering::Acquire) != PUBLISHED {
            return None;
        }
        let borrow = self.borrow.get()?;
        let mut callback = Some(use_runtime);
        let mut result = None;
        borrow(&mut |runtime| {
            if let Some(callback) = callback.take() {
                result = Some(callback(runtime));
            }
        });
        result
    }
}

impl InitPermit<'_> {
    /// Move the admitted owner into the selected registry while this permit
    /// still owns the process claim. Only a successful installation allows
    /// subsequent callbacks to borrow that owner.
    pub(crate) fn publish_to<T>(
        self,
        owner: T,
        install: impl FnOnce(T) -> bool,
        borrow: RuntimeBorrow,
    ) -> Result<(), &'static str> {
        if !install(owner) {
            return Err("Android product runtime is already managed");
        }
        self.0
            .borrow
            .set(borrow)
            .map_err(|_| "Android product runtime borrow is already installed")?;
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

/// A native window may borrow only after the process has actually published
/// its single runtime. It never receives a reference that escapes this call.
#[cfg(target_os = "android")]
pub(crate) fn with_published_runtime<R>(use_runtime: impl FnOnce(&AppRuntime) -> R) -> Option<R> {
    PRODUCT_INIT.with_runtime(use_runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static BORROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn unavailable_runtime(_visit: &mut dyn FnMut(&AppRuntime)) {
        BORROWS.with(|count| count.set(count.get() + 1));
    }

    #[test]
    fn runtime_provider_is_never_consulted_before_publication_or_after_failure() {
        let process = InitWitness::new();
        assert_eq!(process.with_runtime(|_| panic!("unpublished")), None::<()>);
        let permit = process.claim().unwrap();
        assert_eq!(process.with_runtime(|_| panic!("in progress")), None::<()>);
        assert!(permit
            .publish_to((), |()| false, unavailable_runtime)
            .is_err());
        assert_eq!(process.with_runtime(|_| panic!("abandoned")), None::<()>);
        assert_eq!(BORROWS.with(std::cell::Cell::get), 0);

        let new_process = InitWitness::new();
        new_process
            .claim()
            .unwrap()
            .publish_to((), |()| true, unavailable_runtime)
            .unwrap();
        assert_eq!(
            new_process.with_runtime(|_| panic!("no managed state")),
            None::<()>
        );
        assert_eq!(BORROWS.with(std::cell::Cell::get), 1);
    }

    #[test]
    fn successful_publication_blocks_later_entries() {
        let process = InitWitness::new();
        let permit = process.claim().unwrap();
        assert!(matches!(process.claim(), Err(InitRefusal::InProgress)));
        permit
            .publish_to((), |()| true, unavailable_runtime)
            .unwrap();
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
    }

    #[test]
    fn publisher_refusal_and_dropped_bootstrap_are_distinct_from_publication() {
        let managed_elsewhere = InitWitness::new();
        assert!(managed_elsewhere
            .claim()
            .unwrap()
            .publish_to((), |()| false, unavailable_runtime)
            .is_err());
        assert!(matches!(
            managed_elsewhere.claim(),
            Err(InitRefusal::Abandoned)
        ));

        let setup_failed = InitWitness::new();
        drop(setup_failed.claim().unwrap());
        assert!(matches!(setup_failed.claim(), Err(InitRefusal::Abandoned)));

        let new_process = InitWitness::new();
        assert!(new_process
            .claim()
            .unwrap()
            .publish_to((), |()| true, unavailable_runtime)
            .is_ok());
    }

    #[test]
    fn installation_consumes_the_same_owner_while_publication_is_unavailable() {
        let process = InitWitness::new();
        let owner = Box::new(73u8);
        let address = std::ptr::from_ref(owner.as_ref());
        let mut installed = None;

        process
            .claim()
            .unwrap()
            .publish_to(
                owner,
                |owner| {
                    assert!(matches!(process.claim(), Err(InitRefusal::InProgress)));
                    assert_eq!(
                        process.with_runtime(|_| panic!("premature read")),
                        None::<()>
                    );
                    assert_eq!(std::ptr::from_ref(owner.as_ref()), address);
                    installed = Some(owner);
                    true
                },
                unavailable_runtime,
            )
            .unwrap();

        assert_eq!(installed.as_deref(), Some(&73));
        assert!(matches!(process.claim(), Err(InitRefusal::Published)));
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
                        process.claim().is_ok_and(|permit| {
                            permit
                                .publish_to((), |()| true, unavailable_runtime)
                                .is_ok()
                        })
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
