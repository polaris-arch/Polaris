//! The established application owner activates the post-host-ready startup
//! jobs once, independently of how often a window or Activity is recreated.
//! This plans registrations only: the host supplies all task implementations,
//! timers, permissions, and service/event adapters.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupJob {
    AutoConnect,
    CheckAppUpdate,
    ProbeExitIp,
    RegisterHelperCore,
}

#[derive(Clone, Copy)]
pub(crate) struct StartupJobPolicy {
    pub app_update_supported: bool,
    /// iOS performs its first probe only through startup reconciliation.
    pub independent_exit_probe: bool,
}

#[derive(Default)]
pub(crate) struct StartupJobOwner {
    armed: AtomicBool,
}

impl StartupJobOwner {
    /// Invoke only once the selected host is ready. A concurrent or reentrant
    /// host attach does not repeat any registration. The claim precedes
    /// callbacks and stays held even if a callback fails or panics, so a
    /// partially installed batch is never replayed against the same runtime.
    pub(crate) fn install_once(
        &self,
        policy: StartupJobPolicy,
        mut register: impl FnMut(StartupJob),
    ) -> bool {
        if self.armed.swap(true, Ordering::Relaxed) {
            return false;
        }
        register(StartupJob::AutoConnect);
        if policy.app_update_supported {
            register(StartupJob::CheckAppUpdate);
        }
        if policy.independent_exit_probe {
            register(StartupJob::ProbeExitIp);
        }
        register(StartupJob::RegisterHelperCore);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, Mutex};

    const FULL: StartupJobPolicy = StartupJobPolicy {
        app_update_supported: true,
        independent_exit_probe: true,
    };

    #[test]
    fn existing_host_registration_matrix_and_order_are_unchanged() {
        use StartupJob::*;
        for (updates, probe, expected) in [
            (
                true,
                true,
                vec![AutoConnect, CheckAppUpdate, ProbeExitIp, RegisterHelperCore],
            ),
            (
                true,
                false,
                vec![AutoConnect, CheckAppUpdate, RegisterHelperCore],
            ),
            (
                false,
                true,
                vec![AutoConnect, ProbeExitIp, RegisterHelperCore],
            ),
            (false, false, vec![AutoConnect, RegisterHelperCore]),
        ] {
            let mut actual = Vec::new();
            let owner = StartupJobOwner::default();
            assert!(owner.install_once(
                StartupJobPolicy {
                    app_update_supported: updates,
                    independent_exit_probe: probe,
                },
                |job| actual.push(job),
            ));
            assert_eq!(actual, expected);
            assert!(!owner.install_once(FULL, |_| panic!("window recreation must not reschedule")));
        }
    }

    #[test]
    fn reentrant_host_does_not_repeat_registrations() {
        let owner = StartupJobOwner::default();
        let mut receipts = 0;
        assert!(owner.install_once(FULL, |_| {
            receipts += 1;
            assert!(!owner.install_once(FULL, |_| panic!("must not reenter the plan")));
        }));
        assert_eq!(receipts, 4);
    }

    #[test]
    fn one_concurrent_host_caller_registers_the_startup_jobs() {
        let owner = StartupJobOwner::default();
        let start = Barrier::new(12);
        let jobs = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..12 {
                workers.push(scope.spawn(|| {
                    start.wait();
                    owner.install_once(FULL, |job| jobs.lock().unwrap().push(job))
                }));
            }
            let claims = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .filter(|claimed| *claimed)
                .count();
            assert_eq!(claims, 1);
        });
        assert_eq!(
            jobs.into_inner().unwrap(),
            [
                StartupJob::AutoConnect,
                StartupJob::CheckAppUpdate,
                StartupJob::ProbeExitIp,
                StartupJob::RegisterHelperCore,
            ],
        );
    }

    #[test]
    fn a_partially_registered_batch_is_not_replayed_after_panic() {
        let owner = StartupJobOwner::default();
        let mut registered = Vec::new();
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            owner.install_once(FULL, |job| {
                if job == StartupJob::CheckAppUpdate {
                    panic!("synthetic host registration failure");
                }
                registered.push(job);
            });
        }));
        assert!(error.is_err());
        assert_eq!(registered, [StartupJob::AutoConnect]);
        assert!(!owner.install_once(FULL, |_| panic!("must not replay a partial batch")));
    }
}
