//! Shared Rust presentation boundary. Does not own a second config, Core,
//! subscription, session registry or persistent store. No renderer or OS deps.
pub mod home_adaptive;
pub mod mobile_chrome;
pub mod traffic_trend;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreRun {
    pub generation: u64,
    pub pid: u64,
    pub started_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CorePhase {
    #[default]
    Loading,
    Unavailable,
    Stopped,
    Starting,
    Running(CoreRun),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExitLabel {
    #[default]
    Unknown,
    Direct,
    Blocked,
    Named(String),
}

#[derive(Clone, Copy, Debug)]
pub struct RateSample {
    pub generation: u64,
    pub observed_at_ms: u64,
    pub measured: Option<(u64, u64)>,
}

/// In-memory projection of observations belonging to the existing Rust
/// owners; scoped to the active view, no writes to sources.
#[derive(Default)]
pub struct HomeApplicationState {
    phase: CorePhase,
    exit: ExitLabel,
    sample: Option<RateSample>,
    view_revision: u64,
}

impl HomeApplicationState {
    pub fn observe_core(&mut self, phase: CorePhase, exit: ExitLabel) {
        let exit = if matches!(phase, CorePhase::Running(_)) {
            exit
        } else {
            ExitLabel::Unknown
        };
        if self.phase != phase {
            self.sample = None;
        }
        if self.phase != phase || self.exit != exit {
            self.view_revision = self.view_revision.wrapping_add(1);
            self.phase = phase;
            self.exit = exit;
        }
    }

    pub fn observe_rates(&mut self, sample: RateSample) {
        let CorePhase::Running(run) = self.phase else {
            return;
        };
        if sample.generation != run.generation
            || self
                .sample
                .is_some_and(|current| sample.observed_at_ms <= current.observed_at_ms)
        {
            return;
        }
        if self.sample.and_then(|current| current.measured) != sample.measured {
            self.view_revision = self.view_revision.wrapping_add(1);
        }
        self.sample = Some(sample);
    }

    /// Legacy snapshot with no attributable sample is not zero. The relay
    /// already fences stale streams before this snapshot reaches the view.
    pub fn clear_unmeasured(&mut self) {
        if let Some(sample) = &mut self.sample {
            if sample.measured.take().is_some() {
                self.view_revision = self.view_revision.wrapping_add(1);
            }
        }
    }

    /// Format an owned snapshot only when presentation changed. The cursor is
    /// per consumer; later consumers can always reread the current model.
    pub fn view_since(&self, cursor: &mut Option<u64>) -> Option<HomeViewModel> {
        if *cursor == Some(self.view_revision) {
            return None;
        }
        *cursor = Some(self.view_revision);
        Some(self.view())
    }

    pub fn view(&self) -> HomeViewModel {
        let rates = self.sample.and_then(|sample| sample.measured);
        HomeViewModel {
            label: match self.phase {
                CorePhase::Loading => PhaseLabel::Loading,
                CorePhase::Unavailable => PhaseLabel::Unavailable,
                CorePhase::Stopped => PhaseLabel::Stopped,
                CorePhase::Starting => PhaseLabel::Starting,
                CorePhase::Running(_) => PhaseLabel::Running,
            },
            exit: self.exit.clone(),
            upload_text: rate_text(rates.map(|(up, _)| up)),
            download_text: rate_text(rates.map(|(_, down)| down)),
        }
    }
}

fn rate_text(value: Option<u64>) -> String {
    value.map_or_else(|| "—".to_string(), |value| format!("{value} B/s"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseLabel {
    Loading,
    Unavailable,
    Stopped,
    Starting,
    Running,
}

/// Renderer never receives process identity, IDs, config or raw statistics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeViewModel {
    pub label: PhaseLabel,
    pub exit: ExitLabel,
    pub upload_text: String,
    pub download_text: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn running(generation: u64, pid: u64) -> CorePhase {
        CorePhase::Running(CoreRun {
            generation,
            pid,
            started_at: 42,
        })
    }
    fn rate(generation: u64, observed_at_ms: u64, measured: Option<(u64, u64)>) -> RateSample {
        RateSample {
            generation,
            observed_at_ms,
            measured,
        }
    }
    #[test]
    fn delayed_or_out_of_order_stats_cannot_overwrite_good_data() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Unknown);
        s.observe_rates(rate(3, 9, Some((10, 20))));
        s.observe_rates(rate(2, 90, Some((11, 22))));
        s.observe_rates(rate(3, 8, Some((12, 24))));
        s.observe_rates(rate(3, 9, None));
        assert_eq!(s.view().upload_text, "10 B/s");
    }
    #[test]
    fn core_identity_change_clears_prior_rates() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Unknown);
        s.observe_rates(rate(3, 9, Some((10, 20))));
        s.observe_core(running(4, 5), ExitLabel::Unknown);
        s.observe_rates(rate(3, 10, Some((30, 40))));
        assert_eq!(s.view().upload_text, "—");
        s.observe_rates(rate(4, 11, Some((50, 60))));
        assert_eq!(s.view().download_text, "60 B/s");
    }
    #[test]
    fn unmeasured_and_valid_zero_are_distinct() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Unknown);
        s.observe_rates(rate(3, 10, None));
        assert_eq!(s.view().upload_text, "—");
        s.observe_rates(rate(3, 11, Some((0, 0))));
        assert_eq!(s.view().upload_text, "0 B/s");
        s.clear_unmeasured();
        s.observe_rates(rate(3, 9, Some((10, 20))));
        assert_eq!(s.view().upload_text, "—");
    }
    #[test]
    fn repeated_status_and_same_rates_do_not_allocate_new_view_models() {
        let mut s = HomeApplicationState::default();
        let mut cursor = None;
        assert!(s.view_since(&mut cursor).is_some());
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 10, Some((0, 9))));
        assert!(s.view_since(&mut cursor).is_some());
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 11, Some((0, 9))));
        assert!(s.view_since(&mut cursor).is_none());
        s.observe_rates(rate(3, 12, Some((0, 10))));
        assert_eq!(s.view_since(&mut cursor).unwrap().download_text, "10 B/s");
        assert!(s.view_since(&mut None).is_some()); // reopened renderer
    }
    #[test]
    fn outlet_changes_do_not_clear_current_rates_but_stopping_removes_the_outlet() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 10, Some((0, 9))));
        s.observe_core(running(3, 4), ExitLabel::Blocked);
        assert_eq!(s.view().download_text, "9 B/s");
        assert_eq!(s.view().exit, ExitLabel::Blocked);
        s.observe_core(CorePhase::Stopped, ExitLabel::Named("stale".into()));
        assert_eq!(s.view().exit, ExitLabel::Unknown);
        assert_eq!(s.view().download_text, "—");
    }
}
