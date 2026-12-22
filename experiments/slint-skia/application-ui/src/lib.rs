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
    traffic: traffic_trend::TrafficTrend,
    view_revision: u64,
}

impl HomeApplicationState {
    pub fn observe_core(&mut self, phase: CorePhase, exit: ExitLabel) {
        let exit = if matches!(phase, CorePhase::Running(_)) {
            exit
        } else {
            ExitLabel::Unknown
        };
        self.traffic.observe_core(phase);
        if self.phase != phase || self.exit != exit {
            self.view_revision = self.view_revision.wrapping_add(1);
            self.phase = phase;
            self.exit = exit;
        }
    }

    pub fn observe_rates(&mut self, sample: RateSample) {
        if self.traffic.observe_rates(sample) {
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// An unmeasured legacy observation clears the caption and breaks the
    /// next segment. A real measured zero is not treated as missing.
    pub fn clear_unmeasured(&mut self) {
        if self.traffic.clear_unmeasured() {
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// Format an owned snapshot at the latest receipt, without advancing time.
    /// Live hosts should use `view_since_at` so silence ages the visible timeline.
    pub fn view_since(&self, cursor: &mut Option<u64>) -> Option<HomeViewModel> {
        if *cursor == Some(self.view_revision) {
            return None;
        }
        *cursor = Some(self.view_revision);
        Some(self.view())
    }

    /// Use the same runtime clock as the source. Advancing the display does
    /// not insert samples, talk to the runtime, or change the active lease.
    pub fn view_since_at(&self, cursor: &mut HomeViewCursor, now_ms: u64) -> Option<HomeViewModel> {
        let key = (self.view_revision, self.traffic.clock_key(now_ms));
        if cursor.last == Some(key) {
            return None;
        }
        cursor.last = Some(key);
        Some(self.view_at(now_ms))
    }

    /// The latest receipt at its source timestamp, useful for frozen fixtures.
    pub fn view(&self) -> HomeViewModel {
        self.view_at(0)
    }

    fn view_at(&self, now_ms: u64) -> HomeViewModel {
        let trend = self.traffic.view(now_ms);
        HomeViewModel {
            label: match self.phase {
                CorePhase::Loading => PhaseLabel::Loading,
                CorePhase::Unavailable => PhaseLabel::Unavailable,
                CorePhase::Stopped => PhaseLabel::Stopped,
                CorePhase::Starting => PhaseLabel::Starting,
                CorePhase::Running(_) => PhaseLabel::Running,
            },
            exit: self.exit.clone(),
            upload_text: rate_text(trend.current.map(|rates| rates.upload_bps)),
            download_text: rate_text(trend.current.map(|rates| rates.download_bps)),
            upload_path: trend.upload_path,
            download_path: trend.download_path,
        }
    }
}

type ViewKey = (u64, Option<(u64, bool, usize)>);

/// A renderer-specific receipt, recreated when the view is reopened.
#[derive(Default)]
pub struct HomeViewCursor {
    last: Option<ViewKey>,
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
    pub upload_path: String,
    pub download_path: String,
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
    fn repeated_status_and_receipt_do_not_allocate_new_view_models() {
        let mut s = HomeApplicationState::default();
        let mut cursor = None;
        assert!(s.view_since(&mut cursor).is_some());
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 10, Some((0, 9))));
        assert!(s.view_since(&mut cursor).is_some());
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 10, Some((0, 9))));
        assert!(s.view_since(&mut cursor).is_none());
        // Same measured rates at a later timestamp advance the trend.
        s.observe_rates(rate(3, 11, Some((0, 9))));
        assert!(!s.view_since(&mut cursor).unwrap().download_path.is_empty());
        s.observe_rates(rate(3, 12, Some((0, 10))));
        assert_eq!(s.view_since(&mut cursor).unwrap().download_text, "10 B/s");
        assert!(s.view_since(&mut None).is_some()); // reopened renderer
    }
    #[test]
    fn live_home_chart_and_caption_share_the_observed_generation() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 1000, Some((0, 0))));
        s.observe_rates(rate(2, 2000, Some((400, 800))));
        assert!(s.view().download_path.is_empty());
        s.observe_rates(rate(3, 2000, Some((0, 0))));
        assert_eq!(s.view().download_text, "0 B/s");
        assert!(s.view().download_path.ends_with("300.00 100.00"));
        s.observe_rates(rate(3, 3000, None));
        assert_eq!(s.view().download_text, "—");
        s.observe_rates(rate(3, 4000, Some((5, 9))));
        s.observe_rates(rate(3, 5000, Some((5, 9))));
        assert_eq!(s.view().download_path.matches('M').count(), 2);
        s.observe_core(running(4, 5), ExitLabel::Direct);
        assert!(s.view().download_path.is_empty());
        assert_eq!(s.view().download_text, "—");
    }

    #[test]
    fn display_clock_expires_captions_and_history_without_fabricating_receipts() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Direct);
        s.observe_rates(rate(3, 1000, Some((1, 2))));
        s.observe_rates(rate(3, 2000, Some((2, 4))));
        let mut cursor = HomeViewCursor::default();
        assert_eq!(
            s.view_since_at(&mut cursor, 4000).unwrap().download_text,
            "4 B/s"
        );
        let stale = s.view_since_at(&mut cursor, 4001).unwrap();
        assert_eq!(stale.download_text, "—");
        assert!(!stale.download_path.is_empty());
        assert!(s.view_since_at(&mut cursor, 4100).is_none());
        assert!(s
            .view_since_at(&mut cursor, 61001)
            .unwrap()
            .download_path
            .is_empty());
        assert!(s
            .view_since_at(&mut cursor, 62001)
            .unwrap()
            .download_path
            .is_empty());
        assert!(s.view_since_at(&mut cursor, 80_000).is_none());
        // Rendering a quiet tail did not mutate the data.
        assert_eq!(s.view().download_text, "4 B/s");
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
