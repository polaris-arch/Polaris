//! Read-only Core management presentation. There is no polling, connection
//! cache, lease, or alternative runtime owner in this projection.
use crate::{CorePhase, CoreRun, HomeApplicationState, PhaseLabel};

/// Input from a completed active-connection census bound to a whole Core run.
/// A missing receipt is not an empty census. The caller owns the observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionCountReceipt {
    pub run: CoreRun,
    pub active: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreManagementView {
    pub phase: PhaseLabel,
    pub waiting_for_network: bool,
    pub upload: String,
    pub download: String,
    pub active_connections: Option<u32>,
}

pub fn project(
    home: &HomeApplicationState,
    now_ms: u64,
    count: Option<ConnectionCountReceipt>,
) -> CoreManagementView {
    let view = home.view_at(now_ms);
    let accepting = matches!(home.phase, CorePhase::Running(_)) && !view.waiting_for_network;
    let active_connections = match (home.phase, count) {
        (CorePhase::Running(current), Some(receipt)) if accepting && receipt.run == current => {
            Some(receipt.active)
        }
        _ => None,
    };
    CoreManagementView {
        phase: view.label,
        waiting_for_network: view.waiting_for_network,
        upload: if accepting {
            view.upload_text
        } else {
            super::rate_text(None)
        },
        download: if accepting {
            view.download_text
        } else {
            super::rate_text(None)
        },
        active_connections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExitLabel, RateSample};

    const RUN: CoreRun = CoreRun {
        generation: 7,
        pid: 42,
        started_at: 130,
    };

    #[test]
    fn receipt_requires_every_run_field() {
        let mut home = HomeApplicationState::default();
        home.observe_core(CorePhase::Running(RUN), ExitLabel::Direct);
        for run in [
            CoreRun {
                generation: 8,
                ..RUN
            },
            CoreRun { pid: 43, ..RUN },
            CoreRun {
                started_at: 131,
                ..RUN
            },
        ] {
            assert_eq!(
                project(
                    &home,
                    1_000,
                    Some(ConnectionCountReceipt { run, active: 500 })
                )
                .active_connections,
                None
            );
        }
        assert_eq!(project(&home, 1_000, None).active_connections, None);
        assert_eq!(
            project(
                &home,
                1_000,
                Some(ConnectionCountReceipt {
                    run: RUN,
                    active: 0
                })
            )
            .active_connections,
            Some(0)
        );
    }

    #[test]
    fn existing_home_owns_rate_format_and_aging_and_panel_fails_closed_without_network() {
        let mut home = HomeApplicationState::default();
        home.observe_core(CorePhase::Running(RUN), ExitLabel::Direct);
        let count = Some(ConnectionCountReceipt {
            run: RUN,
            active: 4,
        });
        let not_measured = project(&home, 1_000, count);
        assert_eq!((&*not_measured.upload, &*not_measured.download), ("—", "—"));
        assert_eq!(not_measured.active_connections, Some(4));
        home.observe_rates(RateSample {
            generation: RUN.generation,
            observed_at_ms: 1_000,
            measured: Some((1024, 0)),
        });
        let measured = project(&home, 1_000, count);
        assert_eq!(
            (&*measured.upload, &*measured.download),
            ("1.00 KB/s", "0 B/s")
        );
        let aged = project(&home, 3_001, None);
        assert_eq!((&*aged.upload, &*aged.download), ("—", "—"));
        assert_eq!(aged.active_connections, None);

        home.observe_core_status(CorePhase::Running(RUN), ExitLabel::Direct, true);
        let disconnected = project(&home, 1_000, count);
        assert!(disconnected.waiting_for_network);
        assert_eq!((&*disconnected.upload, &*disconnected.download), ("—", "—"));
        assert_eq!(disconnected.active_connections, None);

        for (phase, label) in [
            (CorePhase::Loading, PhaseLabel::Loading),
            (CorePhase::Unavailable, PhaseLabel::Unavailable),
            (CorePhase::Stopped, PhaseLabel::Stopped),
            (CorePhase::Starting, PhaseLabel::Starting),
        ] {
            home.observe_core(phase, ExitLabel::Unknown);
            let inactive = project(&home, 1_000, count);
            assert_eq!(inactive.phase, label);
            assert_eq!((&*inactive.upload, &*inactive.download), ("—", "—"));
            assert_eq!(inactive.active_connections, None);
        }
    }
}
