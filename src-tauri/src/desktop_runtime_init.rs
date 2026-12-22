//! One desktop process assembles its application runtime only once at a time.
//! This witness does not acquire the OS single-instance lease, admit a profile,
//! or own the window or startup jobs. The product uses its claim to assemble
//! one runtime and its matching exit coordinator before host registration.

use std::sync::atomic::{AtomicU8, Ordering};

const AVAILABLE: u8 = 0;
const ASSEMBLING: u8 = 1;
const PUBLISHED: u8 = 2;
const HANDOFF: u8 = 3;
const REFUSED: u8 = 4;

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
            Err(ASSEMBLING | HANDOFF) => {
                Err("desktop runtime initialization is already in progress")
            }
            Err(REFUSED) => Err("desktop product host registration failed"),
            Err(_) => Err("desktop runtime is already initialized"),
        }
    }
}

/// The only prepared product owner. While the host still needs to wire event
/// adapters, it may borrow the runtime, but cannot publish a replacement or
/// obtain an exit coordinator for a failed runtime installation.
#[must_use = "publish this exact product runtime and its exit coordinator"]
pub(crate) struct PreparedDesktopProduct<'a, R, E> {
    permit: DesktopRuntimePermit<'a>,
    runtime: R,
    exit: E,
}

impl<R, E> PreparedDesktopProduct<'_, R, E> {
    pub(crate) fn runtime(&self) -> &R {
        &self.runtime
    }

    /// Install the exact runtime before its matching exit coordinator. No
    /// listeners may start until both registrations have succeeded.
    pub(crate) fn publish_to(
        self,
        install_runtime: impl FnOnce(R) -> bool,
        install_exit: impl FnOnce(E) -> bool,
    ) -> Result<(), &'static str> {
        self.permit.publish_checked(|| {
            if !install_runtime(self.runtime) {
                return Err("desktop application runtime is already managed");
            }
            if !install_exit(self.exit) {
                return Err("desktop exit coordinator is already managed");
            }
            Ok(())
        })
    }
}

impl<'a> DesktopRuntimePermit<'a> {
    #[cfg(desktop)]
    pub(crate) fn start_product(
        self,
        workspace: crate::desktop_profile_transfer::InstalledDesktopWorkspace,
    ) -> Result<
        PreparedDesktopProduct<
            'a,
            crate::runtime::AppRuntime,
            crate::exit_lifecycle::ExitCleanupState,
        >,
        String,
    > {
        self.prepare_product(
            || crate::runtime::AppRuntime::start_admitted_desktop_product(workspace),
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

    /// Move the admitted owner into the selected product host while the
    /// assembly claim is still active. No caller-supplied success receipt.
    ///
    /// A registry refusal means a pre-existing owner, not permission to try
    /// another host or assemble again. Keep the slot occupied on both legs.
    fn publish_checked(
        self,
        install: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.slot.phase.store(HANDOFF, Ordering::Release);
        install()?;
        self.publish(());
        Ok(())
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
        if self.slot.phase.compare_exchange(
            ASSEMBLING,
            AVAILABLE,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) == Err(HANDOFF)
        {
            // The host may already hold the runtime, including on unwind.
            self.slot.phase.store(REFUSED, Ordering::Release);
        }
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
        assert!(claim().unwrap().publish_checked(|| Ok(())).is_ok());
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
        assert!(process.claim().unwrap().publish_checked(|| Ok(())).is_ok());
        assert!(matches!(
            process.claim(),
            Err("desktop runtime is already initialized")
        ));
    }

    #[test]
    fn product_handoff_moves_the_exact_owner_before_publishing() {
        let process = DesktopPublication::new();
        let owner = Box::new(String::from("already admitted"));
        let identity = std::ptr::from_ref(owner.as_ref());
        let mut registry = None;
        assert!(process
            .claim()
            .unwrap()
            .publish_checked(|| {
                assert!(matches!(
                    process.claim(),
                    Err("desktop runtime initialization is already in progress")
                ));
                assert_eq!(std::ptr::from_ref(owner.as_ref()), identity);
                registry = Some(owner);
                Ok(())
            })
            .is_ok());
        assert_eq!(std::ptr::from_ref(registry.as_deref().unwrap()), identity);
        assert!(matches!(
            process.claim(),
            Err("desktop runtime is already initialized")
        ));
    }

    #[test]
    fn a_product_registry_refusal_never_admits_a_replacement() {
        let process = DesktopPublication::new();
        let result = process.claim().unwrap().publish_checked(|| Err("refused"));
        assert_eq!(result, Err("refused"));
        assert!(matches!(
            process.claim(),
            Err("desktop product host registration failed")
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
        assert!(Arc::ptr_eq(prepared.runtime(), &expected_runtime));
        prepared
            .publish_to(
                |received_runtime| {
                    assert_eq!(phase.replace(3), 2);
                    assert!(Arc::ptr_eq(&received_runtime, &expected_runtime));
                    assert!(process.claim().is_err());
                    true
                },
                |received_exit| {
                    assert_eq!(phase.replace(4), 3);
                    assert!(Arc::ptr_eq(&received_exit, &expected_exit));
                    assert!(matches!(
                        process.claim(),
                        Err("desktop runtime initialization is already in progress")
                    ));
                    true
                },
            )
            .unwrap();
        assert_eq!(phase.get(), 4);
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
    fn refused_product_runtime_never_exposes_its_exit_state() {
        let process = DesktopPublication::new();
        let exit = Arc::new(());
        let weak_exit = Arc::downgrade(&exit);
        let boot = process
            .claim()
            .unwrap()
            .prepare_product(|| Ok::<_, ()>(()), || exit)
            .unwrap();
        assert_eq!(
            boot.publish_to(
                |()| false,
                |_| panic!("no exit installation after runtime refusal")
            ),
            Err("desktop application runtime is already managed")
        );
        assert!(weak_exit.upgrade().is_none());
        assert!(process.claim().is_err());
    }

    #[test]
    fn refused_exit_registration_does_not_admit_another_runtime() {
        let process = DesktopPublication::new();
        let boot = process
            .claim()
            .unwrap()
            .prepare_product(|| Ok::<_, ()>(Box::new(42)), || ())
            .unwrap();
        let mut runtime_registry = None;
        assert_eq!(
            boot.publish_to(
                |runtime| {
                    runtime_registry = Some(runtime);
                    true
                },
                |()| false,
            ),
            Err("desktop exit coordinator is already managed")
        );
        assert_eq!(runtime_registry.as_deref(), Some(&42));
        assert!(matches!(
            process.claim(),
            Err("desktop product host registration failed")
        ));
    }

    #[test]
    fn unwind_after_runtime_handoff_does_not_release_the_process_claim() {
        let process = DesktopPublication::new();
        let boot = process
            .claim()
            .unwrap()
            .prepare_product(|| Ok::<_, ()>(()), || ())
            .unwrap();
        assert!(std::panic::catch_unwind(|| {
            let _ = boot.publish_to(|()| true, |()| panic!("exit registration panicked"));
        })
        .is_err());
        assert!(matches!(
            process.claim(),
            Err("desktop product host registration failed")
        ));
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
                            .is_ok_and(|permit| permit.publish_checked(|| Ok(())).is_ok())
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
