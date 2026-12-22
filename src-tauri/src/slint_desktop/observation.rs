//! The exact typed mapping shared by the native desktop host and cold checks.
use crate::runtime::proxy::code;

/// Exact desktop identity from a confirmed running receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlintDesktopRun {
    pub generation: u64,
    pub pid: u32,
    pub started_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlintHomeObservation {
    Unavailable,
    Stopped {
        generation: u64,
    },
    Starting,
    Running {
        run: SlintDesktopRun,
        exit: SlintExitLabel,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SlintStoppedFault {
    #[default]
    None,
    Generic,
    HelperRegistration,
}

/// The existing runtime observation plus the independently confirmed lack
/// of a default network route. No config, diagnostic text, IP, or interface
/// identifiers cross the native Home boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlintHomeSnapshot {
    pub core: SlintHomeObservation,
    pub waiting_for_network: bool,
    /// Footer-only truth; a stopped failure does not change exit or rate ownership.
    pub stopped_fault: SlintStoppedFault,
    runtime_node: SlintRuntimeNodeSelection,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SlintRuntimeNodeSelection {
    #[default]
    Unconfirmed,
    Inactive,
    Confirmed {
        run: SlintDesktopRun,
        id: String,
    },
}

impl SlintHomeSnapshot {
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            core: SlintHomeObservation::Unavailable,
            waiting_for_network: false,
            stopped_fault: SlintStoppedFault::None,
            runtime_node: SlintRuntimeNodeSelection::Unconfirmed,
        }
    }

    pub(super) fn discard_runtime_exit(&mut self) {
        if let SlintHomeObservation::Running { exit, .. } = &mut self.core {
            *exit = SlintExitLabel::Unknown;
            self.runtime_node = SlintRuntimeNodeSelection::Unconfirmed;
        }
    }

    /// Same status receipt as Home; a saved selector is never substituted.
    pub fn runtime_node(&self) -> &SlintRuntimeNodeSelection {
        &self.runtime_node
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlintRateObservation {
    Unmeasured,
    Timed {
        generation: u64,
        observed_at_ms: u64,
        measured: Option<(u64, u64)>,
        boundary_before: bool,
        clear_history: bool,
    },
}

impl SlintRateObservation {
    pub(crate) fn from_timing(
        timing: Option<(u64, u64, bool)>,
        rates: (u64, u64),
        boundary_before: bool,
        counter_rebase: Option<(u64, u64)>,
    ) -> Self {
        if let Some((generation, observed_at_ms, reprime)) = timing {
            return Self::Timed {
                generation,
                observed_at_ms,
                measured: (!reprime).then_some(rates),
                boundary_before,
                clear_history: counter_rebase
                    .is_some_and(|(owner, at)| owner == generation && at <= observed_at_ms),
            };
        }
        if let Some((generation, observed_at_ms)) = counter_rebase {
            // The latest unavailable frame cannot revive a rate or erase a
            // genuine rollback it replaced in the same-generation mailbox.
            return Self::Timed {
                generation,
                observed_at_ms,
                measured: None,
                boundary_before: true,
                clear_history: true,
            };
        }
        Self::Unmeasured
    }
}

/// Outlet caption text. Its enclosing Runtime or Saved read determines
/// provenance; this enum never grants runtime selection authority.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SlintExitLabel {
    #[default]
    Unknown,
    Direct,
    Blocked,
    Named(String),
}

pub(super) struct DesktopStatusReceipt<'a> {
    pub running: bool,
    pub starting: bool,
    pub busy: bool,
    pub network_offline: bool,
    pub generation: u64,
    pub pid: u32,
    pub started_at: Option<u64>,
    pub actual_exit: Option<&'a str>,
    pub error_code: Option<&'a str>,
    pub terminal_fault_generation: Option<u64>,
}

/// Matches the Web StatusBar's terminal-error axis. This receives only
/// owner-provided structured codes, never diagnostic text or guessed causes.
fn has_terminal_error(error_code: Option<&str>) -> bool {
    const STOP_AUTH_CANCELLED: &str = "STOP_AUTH_CANCELLED";
    error_code.is_some_and(|raw| {
        !raw.is_empty() && !matches!(raw, code::HELPER_GATE_ABORTED | STOP_AUTH_CANCELLED)
    })
}

/// The status receipt and the catalog/name read are separate: a new Core
/// can claim ownership in between. Never present that receipt as current.
/// The generation reads are the existing atomic stamp, not a second status
/// snapshot; no generation/config locks are held across caption resolution.
pub(super) fn project_current_home_snapshot(
    status: Option<DesktopStatusReceipt<'_>>,
    current_generation: impl Fn() -> u64,
    resolve_exit: impl FnOnce(&str) -> SlintExitLabel,
) -> SlintHomeSnapshot {
    let Some(status) = status.filter(|status| status.generation == current_generation()) else {
        return SlintHomeSnapshot::unavailable();
    };
    let generation = status.generation;
    let projected = project_home_snapshot(Some(status), resolve_exit);
    if generation == current_generation() {
        projected
    } else {
        SlintHomeSnapshot::unavailable()
    }
}

fn project_home_snapshot(
    status: Option<DesktopStatusReceipt<'_>>,
    resolve_exit: impl FnOnce(&str) -> SlintExitLabel,
) -> SlintHomeSnapshot {
    let network_offline = status.as_ref().is_some_and(|status| status.network_offline);
    let actual = status.as_ref().and_then(|status| status.actual_exit);
    let error_code = status.as_ref().and_then(|status| status.error_code);
    let fault_generation = status.as_ref().and_then(|status| status.terminal_fault_generation);
    let core = project_home(status, resolve_exit);
    let stopped_fault = match core {
        SlintHomeObservation::Stopped { generation }
            if error_code == Some(code::HELPER_USER_REGISTRATION_FAILED) =>
        {
            if generation != 0 && fault_generation == Some(generation) {
                SlintStoppedFault::HelperRegistration
            } else {
                SlintStoppedFault::None
            }
        }
        SlintHomeObservation::Stopped { .. } if has_terminal_error(error_code) => {
            SlintStoppedFault::Generic
        }
        _ => SlintStoppedFault::None,
    };
    let runtime_node = match (&core, actual) {
        (SlintHomeObservation::Stopped { .. }, _) => SlintRuntimeNodeSelection::Inactive,
        (SlintHomeObservation::Running { run, exit }, Some(id))
            if !id.trim().is_empty()
                && !matches!(exit, SlintExitLabel::Direct | SlintExitLabel::Blocked) =>
        {
            // A removed/renamed saved row can leave Home without a display
            // name. The runtime owner's receipt still has its confirmed ID;
            // the catalog consumer must not synthesize a row for it.
            SlintRuntimeNodeSelection::Confirmed {
                run: *run,
                id: id.to_owned(),
            }
        }
        _ => SlintRuntimeNodeSelection::Unconfirmed,
    };
    // Waiting for network is not a different Core phase or Stop. A stale
    // flag on a transitioning or incomplete status must not replace that phase.
    let waiting_for_network =
        network_offline && matches!(core, SlintHomeObservation::Running { .. });
    SlintHomeSnapshot {
        stopped_fault,
        core,
        waiting_for_network,
        runtime_node,
    }
}

pub(super) fn project_home(
    status: Option<DesktopStatusReceipt<'_>>,
    resolve_exit: impl FnOnce(&str) -> SlintExitLabel,
) -> SlintHomeObservation {
    let Some(status) = status else {
        return SlintHomeObservation::Unavailable;
    };
    if status.starting && !status.running {
        return SlintHomeObservation::Starting;
    }
    if status.busy || status.starting {
        return SlintHomeObservation::Unavailable;
    }
    if !status.running {
        return SlintHomeObservation::Stopped {
            generation: status.generation,
        };
    }
    let Some(started_at) = status.started_at.filter(|started| *started > 0) else {
        return SlintHomeObservation::Unavailable;
    };
    if status.pid == 0 || status.generation == 0 {
        return SlintHomeObservation::Unavailable;
    }
    SlintHomeObservation::Running {
        run: SlintDesktopRun {
            generation: status.generation,
            pid: status.pid,
            started_at,
        },
        exit: status
            .actual_exit
            .map_or(SlintExitLabel::Unknown, resolve_exit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_fault_is_only_from_a_confirmed_stopped_structured_receipt() {
        for (code, fault) in [
            (None, false),
            (Some(""), false),
            (Some(code::HELPER_GATE_ABORTED), false),
            (Some("STOP_AUTH_CANCELLED"), false),
            (Some(code::STARTUP_FAILED), true),
            (Some(code::PROCESS_EXITED), true),
        ] {
            let data = project_home_snapshot(
                Some(DesktopStatusReceipt {
                    running: false,
                    error_code: code,
                    ..ready()
                }),
                |_| SlintExitLabel::Unknown,
            );
            assert!(matches!(data.core, SlintHomeObservation::Stopped { .. }));
            let fault = if fault {
                SlintStoppedFault::Generic
            } else {
                SlintStoppedFault::None
            };
            assert_eq!(data.stopped_fault, fault, "{code:?}");
        }
        for data in [
            project_home_snapshot(
                Some(DesktopStatusReceipt {
                    running: false,
                    starting: true,
                    error_code: Some(code::STARTUP_FAILED),
                    ..ready()
                }),
                |_| SlintExitLabel::Unknown,
            ),
            project_home_snapshot(
                Some(DesktopStatusReceipt {
                    running: false,
                    busy: true,
                    error_code: Some(code::STARTUP_FAILED),
                    ..ready()
                }),
                |_| SlintExitLabel::Unknown,
            ),
            project_home_snapshot(
                Some(DesktopStatusReceipt {
                    error_code: Some(code::PROCESS_EXITED),
                    ..ready()
                }),
                |_| SlintExitLabel::Unknown,
            ),
            SlintHomeSnapshot::unavailable(),
        ] {
            assert_eq!(data.stopped_fault, SlintStoppedFault::None);
        }
    }

    #[test]
    fn helper_registration_reason_requires_its_own_nonzero_stopped_generation() {
        use SlintStoppedFault::{HelperRegistration, None as NoFault};
        for (generation, owner, running, starting, busy, expected) in [
            (4, Some(4), false, false, false, HelperRegistration),
            (5, Some(4), false, false, false, NoFault),
            (4, None, false, false, false, NoFault),
            (4, Some(5), false, false, false, NoFault),
            (0, Some(0), false, false, false, NoFault),
            (4, Some(4), true, false, false, NoFault),
            (4, Some(4), false, true, false, NoFault),
            (4, Some(4), false, false, true, NoFault),
        ] {
            let data = project_home_snapshot(
                Some(DesktopStatusReceipt {
                    running, starting, busy, generation,
                    terminal_fault_generation: owner,
                    error_code: Some(code::HELPER_USER_REGISTRATION_FAILED),
                    ..ready()
                }),
                |_| SlintExitLabel::Unknown,
            );
            assert_eq!(data.stopped_fault, expected);
        }
    }

    #[test]
    fn runtime_node_is_from_the_exact_ready_receipt_and_never_the_saved_choice() {
        let confirmed =
            project_home_snapshot(Some(ready()), |_| SlintExitLabel::Named("Shown".into()));
        assert_eq!(
            confirmed.runtime_node(),
            &SlintRuntimeNodeSelection::Confirmed {
                run: SlintDesktopRun {
                    generation: 4,
                    pid: 42,
                    started_at: 20
                },
                id: "observed-id".into(),
            }
        );
        assert_eq!(
            project_home_snapshot(Some(ready()), |_| SlintExitLabel::Unknown).runtime_node(),
            confirmed.runtime_node(),
        );
        for phase in [
            DesktopStatusReceipt {
                starting: true,
                ..ready()
            },
            DesktopStatusReceipt {
                busy: true,
                ..ready()
            },
            DesktopStatusReceipt {
                generation: 0,
                ..ready()
            },
            DesktopStatusReceipt { pid: 0, ..ready() },
        ] {
            assert_eq!(
                project_home_snapshot(Some(phase), |_| SlintExitLabel::Named("stale".into()))
                    .runtime_node(),
                &SlintRuntimeNodeSelection::Unconfirmed
            );
        }
        assert_eq!(
            project_home_snapshot(
                Some(DesktopStatusReceipt {
                    running: false,
                    ..ready()
                }),
                |_| SlintExitLabel::Named("stale".into())
            )
            .runtime_node(),
            &SlintRuntimeNodeSelection::Inactive,
        );
        assert_eq!(
            project_home_snapshot(Some(ready()), |_| SlintExitLabel::Direct).runtime_node(),
            &SlintRuntimeNodeSelection::Unconfirmed
        );
        assert_eq!(
            project_home_snapshot(Some(ready()), |_| SlintExitLabel::Blocked).runtime_node(),
            &SlintRuntimeNodeSelection::Unconfirmed
        );
    }

    fn ready() -> DesktopStatusReceipt<'static> {
        DesktopStatusReceipt {
            running: true,
            starting: false,
            busy: false,
            network_offline: false,
            generation: 4,
            pid: 42,
            started_at: Some(20),
            actual_exit: Some("observed-id"),
            error_code: None,
            terminal_fault_generation: None,
        }
    }

    fn no_lookup(_: &str) -> SlintExitLabel {
        panic!("this receipt must not resolve an exit")
    }

    #[test]
    fn stale_core_status_never_resolves_or_advertises_a_current_outlet() {
        for status in [
            ready(),
            DesktopStatusReceipt { running: false, ..ready() },
        ] {
            assert_eq!(
                project_current_home_snapshot(Some(status), || 5, no_lookup),
                SlintHomeSnapshot::unavailable(),
            );
        }
        assert_eq!(
            project_current_home_snapshot(None, || panic!("no receipt needs no fence"), no_lookup),
            SlintHomeSnapshot::unavailable(),
        );
    }

    #[test]
    fn generation_replacement_during_catalog_read_discards_the_entire_old_receipt() {
        let current = std::cell::Cell::new(4);
        let status = DesktopStatusReceipt { network_offline: true, ..ready() };
        assert_eq!(
            project_current_home_snapshot(Some(status), || current.get(), |id| {
                assert_eq!(id, "observed-id");
                current.set(5);
                SlintExitLabel::Named("formerly confirmed".into())
            }),
            SlintHomeSnapshot::unavailable(),
        );
    }

    #[test]
    fn stable_confirmed_none_starting_and_cold_zero_keep_the_original_model() {
        let cases = [
            (true, false, false, 4, Some("observed-id"), SlintExitLabel::Named("Current".into())),
            (true, false, false, 4, None, SlintExitLabel::Unknown),
            (true, false, false, 4, Some("direct"), SlintExitLabel::Direct),
            (true, false, false, 4, Some("block"), SlintExitLabel::Blocked),
            (false, true, true, 4, None, SlintExitLabel::Unknown),
            (false, false, false, 0, None, SlintExitLabel::Unknown),
        ];
        for (running, starting, busy, generation, actual_exit, caption) in cases {
            let status = || DesktopStatusReceipt {
                running, starting, busy, generation, actual_exit, ..ready()
            };
            assert_eq!(
                project_current_home_snapshot(Some(status()), || generation, |_| caption.clone()),
                project_home_snapshot(Some(status()), |_| caption),
            );
        }
    }

    #[test]
    fn absence_busy_and_conflicting_receipts_are_not_stopped() {
        assert_eq!(
            project_home(None, no_lookup),
            SlintHomeObservation::Unavailable
        );
        let states = [
            DesktopStatusReceipt {
                busy: true,
                ..ready()
            },
            DesktopStatusReceipt {
                starting: true,
                ..ready()
            },
            DesktopStatusReceipt {
                running: false,
                busy: true,
                ..ready()
            },
        ];
        for state in states {
            assert_eq!(
                project_home(Some(state), no_lookup),
                SlintHomeObservation::Unavailable
            );
        }
    }

    #[test]
    fn starting_and_stopped_do_not_advertise_outlets() {
        let starting = DesktopStatusReceipt {
            running: false,
            starting: true,
            busy: true,
            ..ready()
        };
        assert_eq!(
            project_home(Some(starting), no_lookup),
            SlintHomeObservation::Starting
        );
        let stopped = DesktopStatusReceipt {
            running: false,
            pid: 0,
            started_at: None,
            ..ready()
        };
        assert_eq!(
            project_home(Some(stopped), no_lookup),
            SlintHomeObservation::Stopped { generation: 4 }
        );
    }

    #[test]
    fn network_wait_requires_an_authoritative_running_receipt() {
        let running = project_home_snapshot(Some(ready()), |_| SlintExitLabel::Direct);
        let offline = project_home_snapshot(
            Some(DesktopStatusReceipt {
                network_offline: true,
                ..ready()
            }),
            |_| SlintExitLabel::Direct,
        );
        assert_eq!(offline.core, running.core);
        assert!(!running.waiting_for_network);
        assert!(offline.waiting_for_network);
        for incomplete in [
            DesktopStatusReceipt {
                network_offline: true,
                running: false,
                ..ready()
            },
            DesktopStatusReceipt {
                network_offline: true,
                running: false,
                starting: true,
                ..ready()
            },
            DesktopStatusReceipt {
                network_offline: true,
                busy: true,
                ..ready()
            },
            DesktopStatusReceipt {
                network_offline: true,
                pid: 0,
                ..ready()
            },
        ] {
            assert!(!project_home_snapshot(Some(incomplete), no_lookup).waiting_for_network);
        }
        assert_eq!(
            project_home_snapshot(None, no_lookup),
            SlintHomeSnapshot::unavailable()
        );
    }

    #[test]
    fn reprime_uses_the_session_stamp_but_never_claims_a_measured_zero() {
        assert_eq!(
            SlintRateObservation::from_timing(None, (0, 0), false, None),
            SlintRateObservation::Unmeasured
        );
        assert_eq!(
            SlintRateObservation::from_timing(Some((4, 7, true)), (0, 0), false, None),
            SlintRateObservation::Timed {
                generation: 4,
                observed_at_ms: 7,
                measured: None,
                boundary_before: false,
                clear_history: false,
            }
        );
        assert_eq!(
            SlintRateObservation::from_timing(Some((4, 8, false)), (0, 0), true, None),
            SlintRateObservation::Timed {
                generation: 4,
                observed_at_ms: 8,
                measured: Some((0, 0)),
                boundary_before: true,
                clear_history: false,
            }
        );
    }

    #[test]
    fn a_real_counter_rollback_survives_recovered_and_unavailable_latest_frames() {
        for (timing, rates, stamp, expected_stamp, expected_rate, clear_history) in [
            (Some((4, 7, true)), (0, 0), Some((4, 7)), (4, 7), None, true),
            (Some((4, 8, false)), (0, 0), Some((4, 7)), (4, 8), Some((0, 0)), true),
            (None, (0, 0), Some((4, 7)), (4, 7), None, true),
            (Some((5, 8, false)), (2, 3), Some((4, 7)), (5, 8), Some((2, 3)), false),
        ] {
            assert_eq!(
                SlintRateObservation::from_timing(timing, rates, true, stamp),
                SlintRateObservation::Timed {
                    generation: expected_stamp.0,
                    observed_at_ms: expected_stamp.1,
                    measured: expected_rate,
                    boundary_before: true,
                    clear_history,
                }
            );
        }
    }

    #[test]
    fn running_requires_complete_identity_and_uses_only_the_observed_outlet() {
        let incomplete = [
            DesktopStatusReceipt {
                generation: 0,
                ..ready()
            },
            DesktopStatusReceipt { pid: 0, ..ready() },
            DesktopStatusReceipt {
                started_at: None,
                ..ready()
            },
        ];
        for state in incomplete {
            assert_eq!(
                project_home(Some(state), no_lookup),
                SlintHomeObservation::Unavailable
            );
        }
        assert_eq!(
            project_home(Some(ready()), |id| {
                assert_eq!(id, "observed-id");
                SlintExitLabel::Named("Observed".into())
            }),
            SlintHomeObservation::Running {
                run: SlintDesktopRun {
                    generation: 4,
                    pid: 42,
                    started_at: 20
                },
                exit: SlintExitLabel::Named("Observed".into())
            }
        );
    }
}
