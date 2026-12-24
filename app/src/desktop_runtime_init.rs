//! One desktop process assembles its application runtime only once at a time.
//! This witness does not acquire the OS single-instance lease, admit a profile,
//! or own the window or startup jobs. The product uses its claim to assemble
//! one runtime and its matching exit coordinator before handing them to Slint.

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

/// The admitted runtime and its matching exit coordinator move together.
#[must_use = "publish this exact product runtime and its exit coordinator"]
pub(crate) struct PreparedDesktopProduct<'a, R, E> {
    permit: DesktopRuntimePermit<'a>,
    runtime: R,
    exit: E,
}

impl<R, E> PreparedDesktopProduct<'_, R, E> {
    /// Native hosts own the pair directly, with no framework-managed registry.
    #[cfg(any(desktop, test))]
    pub(crate) fn into_parts(self) -> (R, E) {
        self.permit.publish((self.runtime, self.exit))
    }
}

impl<'a> DesktopRuntimePermit<'a> {
    #[cfg(desktop)]
    pub(crate) fn start_product(
        self,
        workspace: crate::desktop_profile_transfer::InstalledDesktopWorkspace,
        executor: &tokio::runtime::Handle,
    ) -> Result<
        PreparedDesktopProduct<
            'a,
            crate::runtime::AppRuntime,
            crate::exit_lifecycle::ExitCleanupState,
        >,
        String,
    > {
        self.prepare_product(
            || crate::runtime::AppRuntime::start_admitted_desktop_product(workspace, executor),
            crate::exit_lifecycle::ExitCleanupState::default,
        )
    }

    fn prepare_product<R, E, Error>(
        self,
        build_runtime: impl FnOnce() -> Result<R, Error>,
        build_exit: impl FnOnce() -> E,
    ) -> Result<PreparedDesktopProduct<'a, R, E>, Error> {
        let runtime = build_runtime()?;
        let exit = build_exit();
        Ok(PreparedDesktopProduct {
            permit: self,
            runtime,
            exit,
        })
    }

    /// Publish the host's already constructed owner, not a window instance.
    pub(crate) fn publish<T>(self, managed_owner: T) -> T {
        self.slot.phase.store(PUBLISHED, Ordering::Release);
        managed_owner
    }
}

impl Drop for DesktopRuntimePermit<'_> {
    fn drop(&mut self) {
        // Only failed preparation may make the process claim available again.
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
        claim().unwrap().publish(());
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
        process.claim().unwrap().publish(());
        assert!(matches!(
            process.claim(),
            Err("desktop runtime is already initialized")
        ));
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
    fn product_boot_binds_one_exit_coordinator_to_the_published_runtime() {
        use std::cell::Cell;

        let process = DesktopPublication::new();
        let phase = Cell::new(0);
        let expected_runtime = Arc::new(());
        let expected_exit = Arc::new(());
        let prepared = process
            .claim()
            .unwrap()
            .prepare_product(
                || {
                    assert_eq!(phase.replace(1), 0);
                    assert!(process.claim().is_err());
                    Ok::<_, ()>(expected_runtime.clone())
                },
                || {
                    assert_eq!(phase.replace(2), 1);
                    assert!(process.claim().is_err());
                    expected_exit.clone()
                },
            )
            .unwrap();
        assert_eq!(phase.get(), 2);
        assert!(matches!(
            process.claim(),
            Err("desktop runtime initialization is already in progress")
        ));

        let (runtime, exit) = prepared.into_parts();
        assert!(Arc::ptr_eq(&runtime, &expected_runtime));
        assert!(Arc::ptr_eq(&exit, &expected_exit));
        assert_eq!(process.phase.load(Ordering::Acquire), PUBLISHED);
        assert!(process.claim().is_err());
    }

    #[test]
    fn failed_product_construction_never_creates_exit_state() {
        let process = DesktopPublication::new();
        let boot = process.claim().unwrap().prepare_product(
            || Err::<(), _>("runtime failed"),
            || panic!("no exit owner"),
        );
        assert!(matches!(boot, Err("runtime failed")));
        assert!(process.claim().is_ok());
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
                        process.claim().map(|permit| permit.publish(())).is_ok()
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
