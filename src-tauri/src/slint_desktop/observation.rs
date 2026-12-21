//! The exact typed mapping shared by the native desktop host and cold checks.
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlintRateObservation {
    Unmeasured,
    Timed {
        generation: u64,
        observed_at_ms: u64,
        measured: Option<(u64, u64)>,
    },
}

impl SlintRateObservation {
    pub(crate) fn from_timing(timing: Option<(u64, u64, bool)>, rates: (u64, u64)) -> Self {
        timing.map_or(Self::Unmeasured, |(generation, observed_at_ms, reprime)| {
            Self::Timed {
                generation,
                observed_at_ms,
                measured: (!reprime).then_some(rates),
            }
        })
    }
}

/// A runtime-attested outlet caption, never the saved selector intent.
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
    pub generation: u64,
    pub pid: u32,
    pub started_at: Option<u64>,
    pub actual_exit: Option<&'a str>,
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

    fn ready() -> DesktopStatusReceipt<'static> {
        DesktopStatusReceipt {
            running: true,
            starting: false,
            busy: false,
            generation: 4,
            pid: 42,
            started_at: Some(20),
            actual_exit: Some("observed-id"),
        }
    }

    fn no_lookup(_: &str) -> SlintExitLabel {
        panic!("this receipt must not resolve an exit")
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
    fn reprime_uses_the_session_stamp_but_never_claims_a_measured_zero() {
        assert_eq!(
            SlintRateObservation::from_timing(None, (0, 0)),
            SlintRateObservation::Unmeasured
        );
        assert_eq!(
            SlintRateObservation::from_timing(Some((4, 7, true)), (0, 0)),
            SlintRateObservation::Timed {
                generation: 4,
                observed_at_ms: 7,
                measured: None
            }
        );
        assert_eq!(
            SlintRateObservation::from_timing(Some((4, 8, false)), (0, 0)),
            SlintRateObservation::Timed {
                generation: 4,
                observed_at_ms: 8,
                measured: Some((0, 0))
            }
        );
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
