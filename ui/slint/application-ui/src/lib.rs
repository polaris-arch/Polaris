//! Shared Rust presentation boundary. Does not own a second config, Core,
//! subscription, session registry or persistent store. No renderer or OS deps.
pub mod desktop_cli;
pub mod home_adaptive;
pub mod mobile_chrome;
pub mod traffic_trend;
pub mod window_theme;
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

/// Read-only projection of authoritative saved vs runtime work. Draft
/// reset and backend Apply are different actions and are not inferred here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PendingApplication {
    #[default]
    Hidden,
    SavedNodes(u32),
    SavedConfig,
    NativeRetirement,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HomeStoppedFault {
    #[default]
    None,
    Generic,
    HelperRegistration,
}

/// In-memory projection of observations belonging to the existing Rust
/// owners; scoped to the active view, no writes to sources.
#[derive(Default)]
pub struct HomeApplicationState {
    phase: CorePhase,
    exit: ExitLabel,
    exit_scope: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    saved_stopped_exit: ExitLabel,
    stopped_generation: Option<u64>,
    stopped_fault: HomeStoppedFault,
    waiting_for_network: bool,
    traffic: traffic_trend::TrafficTrend,
    pending: PendingApplication,
    view_revision: u64,
}

impl HomeApplicationState {
    pub fn observe_core(&mut self, phase: CorePhase, exit: ExitLabel) {
        self.observe_core_status(phase, exit, false);
    }

    pub fn observe_core_status(
        &mut self,
        phase: CorePhase,
        exit: ExitLabel,
        waiting_for_network: bool,
    ) {
        let running = matches!(phase, CorePhase::Running(_));
        let waiting_for_network = running && waiting_for_network;
        let exit = if running { exit } else { ExitLabel::Unknown };
        self.traffic.observe_core(phase);
        self.exit_scope = None;
        self.stopped_generation = None;
        if self.phase != phase {
            self.saved_stopped_exit = ExitLabel::Unknown;
        }
        if phase != CorePhase::Stopped {
            self.stopped_fault = HomeStoppedFault::None;
        }
        if self.phase != phase
            || self.exit != exit
            || self.waiting_for_network != waiting_for_network
        {
            self.view_revision = self.view_revision.wrapping_add(1);
            self.phase = phase;
            self.exit = exit;
            self.waiting_for_network = waiting_for_network;
        }
    }

    /// Observe a stopped receipt from the same runtime as the render-time stamp.
    pub fn observe_owned_stopped(&mut self, generation: u64) {
        if self
            .stopped_generation
            .is_some_and(|previous| previous != generation)
        {
            self.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        }
        self.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        self.stopped_generation = Some(generation);
    }

    /// The scope does not own a runtime, relay or subscription. A producer
    /// may close it after a view was composed but before it can be rendered.
    pub fn bind_running_exit_scope(&mut self, scope: impl Fn() -> bool + Send + Sync + 'static) {
        if matches!(self.phase, CorePhase::Running(_)) && self.exit != ExitLabel::Unknown {
            self.exit_scope = Some(Box::new(scope));
        }
    }

    /// A different authoritative generation can only reject an old receipt.
    /// Unknown is not Stopped, and the stamp cannot establish a new run.
    /// Leave the independently sourced pending configuration alone.
    pub fn invalidate_replaced_run(&mut self, current_generation: u64) {
        let generation = match self.phase {
            CorePhase::Running(run) => Some(run.generation),
            CorePhase::Stopped => self.stopped_generation,
            _ => None,
        };
        if generation.is_some_and(|generation| generation != current_generation) {
            self.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        } else if self
            .exit_scope
            .as_ref()
            .is_some_and(|is_current| !is_current())
        {
            self.exit_scope = None;
            self.exit = ExitLabel::Unknown;
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// An explicitly saved caption is only valid while this receipt says
    /// stopped. The running exit remains the separately attested owner.
    pub fn observe_saved_stopped_exit(&mut self, saved: ExitLabel) {
        if self.phase == CorePhase::Stopped {
            self.observe_saved_config_exit(&saved);
        }
    }

    /// Mobile Home can also show the current saved choice while Core is in
    /// transition. It never substitutes for the observed running exit.
    pub fn observe_saved_config_exit(&mut self, saved: &ExitLabel) {
        if matches!(
            self.phase,
            CorePhase::Loading | CorePhase::Stopped | CorePhase::Starting
        ) && &self.saved_stopped_exit != saved
        {
            self.saved_stopped_exit.clone_from(saved);
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// Footer reason from the same authoritative Core status receipt. It
    /// does not change CorePhase, the saved exit, or measured values.
    pub fn observe_stopped_fault(&mut self, fault: HomeStoppedFault) {
        let fault = if self.phase == CorePhase::Stopped {
            fault
        } else {
            HomeStoppedFault::None
        };
        if self.stopped_fault != fault {
            self.stopped_fault = fault;
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    pub fn observe_pending(&mut self, pending: PendingApplication) {
        if self.pending != pending {
            self.pending = pending;
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// A moving candidate cannot be displayed as confirmed pending work.
    /// A separately verified native-retirement debt is not dismissed by
    /// an interruption or a new operation; a fresh authority must resolve it.
    pub fn invalidate_pending(&mut self) {
        if self.pending != PendingApplication::NativeRetirement {
            self.observe_pending(PendingApplication::Hidden);
        }
    }

    pub fn observe_rates(&mut self, sample: RateSample) {
        self.observe_rates_with_boundary(sample, false);
    }

    /// The existing status mailbox can coalesce frames while the window is busy.
    /// A discarded reprime is a chart boundary, not an unknown latest sample.
    pub fn observe_rates_with_boundary(&mut self, sample: RateSample, boundary_before: bool) {
        self.observe_rates_with_discontinuity(sample, boundary_before, false);
    }

    /// A true cumulative rollback clears older charts for this run only.
    /// The latest recovered receipt is still independently measured or unknown.
    pub fn observe_rates_with_discontinuity(
        &mut self,
        sample: RateSample,
        boundary_before: bool,
        clear_history: bool,
    ) {
        self.observe_status_with_discontinuity(sample, None, boundary_before, clear_history);
    }

    pub fn observe_status_with_discontinuity(
        &mut self,
        sample: RateSample,
        active_connections: Option<u32>,
        boundary_before: bool,
        clear_history: bool,
    ) {
        if self.traffic.observe_status_with_discontinuity(
            sample,
            active_connections,
            boundary_before,
            clear_history,
        ) {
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
        self.view_since_at_with_window(cursor, now_ms, false)
    }

    pub fn view_mobile_since_at(
        &self,
        cursor: &mut HomeViewCursor,
        now_ms: u64,
    ) -> Option<HomeViewModel> {
        self.view_since_at_with_window(cursor, now_ms, true)
    }

    fn view_since_at_with_window(
        &self,
        cursor: &mut HomeViewCursor,
        now_ms: u64,
        include_window: bool,
    ) -> Option<HomeViewModel> {
        let key = (
            self.view_revision,
            self.traffic.clock_key(now_ms),
            self.traffic.current_active_connections(now_ms),
        );
        if cursor.last == Some(key) {
            return None;
        }
        cursor.last = Some(key);
        Some(self.view_at(now_ms, include_window))
    }

    /// The latest receipt at its source timestamp, useful for frozen fixtures.
    pub fn view(&self) -> HomeViewModel {
        self.view_at(0, false)
    }

    fn view_at(&self, now_ms: u64, include_window: bool) -> HomeViewModel {
        let trend = self.traffic.view_with_window(now_ms, include_window);
        let traffic_axis_upper = (!trend.upload_path.is_empty() || !trend.download_path.is_empty())
            .then(|| display_rate(trend.scale_max_bps));
        HomeViewModel {
            label: match self.phase {
                CorePhase::Loading => PhaseLabel::Loading,
                CorePhase::Unavailable => PhaseLabel::Unavailable,
                CorePhase::Stopped => PhaseLabel::Stopped,
                CorePhase::Starting => PhaseLabel::Starting,
                CorePhase::Running(_) => PhaseLabel::Running,
            },
            exit: self.exit.clone(),
            saved_stopped_exit: self.saved_stopped_exit.clone(),
            stopped_fault: self.stopped_fault,
            waiting_for_network: self.waiting_for_network,
            pending: self.pending,
            upload_text: rate_text(trend.current.map(|rates| rates.upload_bps)),
            download_text: rate_text(trend.current.map(|rates| rates.download_bps)),
            active_connections: self.traffic.current_active_connections(now_ms),
            upload_path: trend.upload_path,
            download_path: trend.download_path,
            traffic_axis_upper,
            traffic_window: trend.window,
        }
    }
}

type ViewKey = (u64, Option<(u64, bool, usize)>, Option<u32>);

/// A renderer-specific receipt, recreated when the view is reopened.
#[derive(Default)]
pub struct HomeViewCursor {
    last: Option<ViewKey>,
}

fn rate_text(value: Option<u64>) -> String {
    value.map_or_else(|| "—".to_string(), |value| display_rate(u128::from(value)))
}

/// Match the existing Home chart's 1024-based fmtRate captions, including
/// the final TB unit. Only the caption rounds; chart geometry keeps exact bytes.
fn display_rate(bytes: u128) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B/s");
    }
    let mut unit = 1;
    let mut divisor = 1024;
    while unit < UNITS.len() - 1 && bytes >= divisor * 1024 {
        divisor *= 1024;
        unit += 1;
    }
    let whole = bytes / divisor;
    let precision = if whole >= 100 {
        0
    } else if whole >= 10 {
        1
    } else {
        2
    };
    let factor = 10_u128.pow(precision);
    // Decimal half-up for nonnegative values; don't run the u128 axis
    // through a lossy float (the widest ceiling may be above u64).
    let rounded = whole * factor + (bytes % divisor * factor + divisor / 2) / divisor;
    let name = UNITS[unit];
    if precision == 0 {
        format!("{rounded} {name}/s")
    } else {
        format!(
            "{}.{:0width$} {name}/s",
            rounded / factor,
            rounded % factor,
            width = precision as usize,
        )
    }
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
    pub saved_stopped_exit: ExitLabel,
    pub stopped_fault: HomeStoppedFault,
    pub waiting_for_network: bool,
    pub pending: PendingApplication,
    pub upload_text: String,
    pub download_text: String,
    pub active_connections: Option<u32>,
    pub upload_path: String,
    pub download_path: String,
    /// Same window/scale as the paths. None is not a measured axis.
    pub traffic_axis_upper: Option<String>,
    pub traffic_window: traffic_trend::TrafficWindow,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_stopped_caption_does_not_become_a_running_exit_or_survive_transition() {
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Named("stale running".into()));
        state.observe_saved_stopped_exit(ExitLabel::Named("saved".into()));
        assert_eq!(state.view().exit, ExitLabel::Unknown);
        assert_eq!(
            state.view().saved_stopped_exit,
            ExitLabel::Named("saved".into())
        );
        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("late saved".into()));
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
        state.observe_core(running(3, 90), ExitLabel::Named("actual".into()));
        assert_eq!(state.view().exit, ExitLabel::Named("actual".into()));
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
    }

    #[test]
    fn mobile_saved_choice_survives_transition_without_claiming_a_running_exit() {
        let mut state = HomeApplicationState::default();
        let saved = ExitLabel::Named("saved choice".into());
        for phase in [CorePhase::Loading, CorePhase::Stopped, CorePhase::Starting] {
            state.observe_core(phase, ExitLabel::Unknown);
            state.observe_saved_config_exit(&saved);
            let mut cursor = HomeViewCursor::default();
            let view = state.view_since_at(&mut cursor, 0).unwrap();
            assert_eq!(view.saved_stopped_exit, saved);
            assert_eq!(view.exit, ExitLabel::Unknown);
            state.observe_core(phase, ExitLabel::Unknown);
            state.observe_saved_config_exit(&saved);
            assert!(state.view_since_at(&mut cursor, 0).is_none());
        }

        state.observe_core(running(3, 90), ExitLabel::Unknown);
        state.observe_saved_config_exit(&saved);
        assert_eq!(state.view().exit, ExitLabel::Unknown);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
        let actual = ExitLabel::Named("confirmed exit".into());
        state.observe_core(running(3, 90), actual.clone());
        state.observe_saved_config_exit(&saved);
        assert_eq!(state.view().exit, actual);

        state.observe_core(CorePhase::Loading, ExitLabel::Unknown);
        let new_choice = ExitLabel::Named("new choice".into());
        state.observe_saved_config_exit(&new_choice);
        assert_eq!(state.view().saved_stopped_exit, new_choice);
        state.observe_saved_config_exit(&ExitLabel::Unknown);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);

        state.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        state.observe_saved_config_exit(&saved);
        assert_eq!(state.view().label, PhaseLabel::Unavailable);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
    }

    #[test]
    fn stopped_fault_repaints_without_erasing_saved_exit_and_cannot_spill_into_new_phase() {
        let mut state = HomeApplicationState::default();
        let mut view_cursor = HomeViewCursor::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("saved next choice".into()));
        assert_eq!(
            state
                .view_since_at(&mut view_cursor, 0)
                .unwrap()
                .stopped_fault,
            HomeStoppedFault::None
        );
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        let view = state.view_since_at(&mut view_cursor, 0).unwrap();
        assert_eq!(view.stopped_fault, HomeStoppedFault::Generic);
        assert_eq!(view.label, PhaseLabel::Stopped);
        assert_eq!(
            view.saved_stopped_exit,
            ExitLabel::Named("saved next choice".into())
        );
        assert_eq!(view.upload_text, "—");
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        assert!(state.view_since_at(&mut view_cursor, 0).is_none());
        state.observe_core_status(running(4, 5), ExitLabel::Direct, true);
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        assert_eq!(state.view().stopped_fault, HomeStoppedFault::None);
        assert!(state.view().waiting_for_network);
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        assert_eq!(state.view().stopped_fault, HomeStoppedFault::None);
    }

    #[test]
    fn home_render_discards_cached_exit_and_rates_on_owner_change_without_a_new_status() {
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        state.observe_core_status(running(3, 90), ExitLabel::Named("actual A".into()), true);
        state.observe_rates(rate(3, 1000, Some((0, 300))));
        state.observe_rates(rate(3, 2000, Some((100, 0))));
        state.observe_pending(PendingApplication::SavedNodes(2));

        let before = state.view_since_at(&mut cursor, 2000).unwrap();
        assert_eq!(before.download_text, "0 B/s");
        assert!(!before.upload_path.is_empty());
        assert!(before.traffic_axis_upper.is_some());
        state.invalidate_replaced_run(3);
        assert!(state.view_since_at(&mut cursor, 2000).is_none());
        assert_eq!(state.view(), before);

        state.invalidate_replaced_run(4);
        let invalidated = state.view_since_at(&mut cursor, 2000).unwrap();
        assert_eq!(invalidated.label, PhaseLabel::Unavailable);
        assert_eq!(invalidated.exit, ExitLabel::Unknown);
        assert_eq!(invalidated.saved_stopped_exit, ExitLabel::Unknown);
        assert_eq!(invalidated.upload_text, "—");
        assert_eq!(invalidated.download_text, "—");
        assert!(invalidated.upload_path.is_empty());
        assert!(invalidated.download_path.is_empty());
        assert_eq!(invalidated.traffic_axis_upper, None);
        assert!(!invalidated.waiting_for_network);
        assert_eq!(invalidated.pending, PendingApplication::SavedNodes(2));

        // A delayed successful projection may race its async handoff. Check
        // again at publication, without making generation 4 claim Running.
        state.observe_core(running(3, 90), ExitLabel::Named("late A".into()));
        state.observe_rates(rate(3, 2001, Some((400, 100))));
        state.invalidate_replaced_run(4);
        assert_eq!(state.view_since_at(&mut cursor, 2001), Some(invalidated));

        state.observe_core(running(4, 91), ExitLabel::Direct);
        state.observe_rates(rate(4, 2002, Some((0, 0))));
        state.invalidate_replaced_run(4);
        let after = state.view_since_at(&mut cursor, 2002).unwrap();
        assert_eq!(after.label, PhaseLabel::Running);
        assert_eq!(after.exit, ExitLabel::Direct);
        assert_eq!(after.download_text, "0 B/s");
        assert!(
            after.download_path.is_empty(),
            "first new-run point cannot join the old run"
        );
    }

    #[test]
    fn core_stamp_does_not_replace_a_confirmed_stopped_saved_exit_or_guess_a_running_one() {
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("saved".into()));
        state.observe_stopped_fault(HomeStoppedFault::HelperRegistration);
        let stopped = state.view();
        state.invalidate_replaced_run(9);
        assert_eq!(state.view(), stopped);
        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        let starting = state.view();
        state.invalidate_replaced_run(10);
        assert_eq!(state.view(), starting);
    }

    #[test]
    fn stopped_owner_stamp_rejects_cached_and_delayed_stopped_receipts() {
        let mut state = HomeApplicationState::default();
        state.observe_owned_stopped(0);
        state.observe_saved_stopped_exit(ExitLabel::Named("saved".into()));
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        state.observe_pending(PendingApplication::SavedConfig);
        state.invalidate_replaced_run(0);
        assert_eq!(state.view().label, PhaseLabel::Stopped);
        assert_eq!(state.view().stopped_fault, HomeStoppedFault::Generic);

        state.invalidate_replaced_run(1);
        assert_eq!(state.view().label, PhaseLabel::Unavailable);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
        assert_eq!(state.view().stopped_fault, HomeStoppedFault::None);
        assert_eq!(state.view().pending, PendingApplication::SavedConfig);

        state.observe_owned_stopped(0);
        state.invalidate_replaced_run(1);
        assert_eq!(state.view().label, PhaseLabel::Unavailable);
        state.observe_owned_stopped(1);
        state.observe_saved_stopped_exit(ExitLabel::Named("updated".into()));
        state.observe_owned_stopped(1);
        assert_eq!(
            state.view().saved_stopped_exit,
            ExitLabel::Named("updated".into())
        );
        state.observe_owned_stopped(2);
        assert_eq!(state.view().saved_stopped_exit, ExitLabel::Unknown);
        state.invalidate_replaced_run(2);
        assert_eq!(state.view().label, PhaseLabel::Stopped);
    }

    #[test]
    fn same_core_exit_scope_replacement_does_not_erase_rates_or_stopped_state() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        let epoch = Arc::new(AtomicBool::new(true));
        let scope = Arc::downgrade(&epoch);
        let mut state = HomeApplicationState::default();
        state.observe_core(running(9, 17), ExitLabel::Named("last exit".into()));
        state.bind_running_exit_scope(move || {
            scope
                .upgrade()
                .is_some_and(|live| live.load(Ordering::Acquire))
        });
        state.observe_rates(rate(9, 1, Some((0, 50))));
        state.observe_pending(PendingApplication::SavedConfig);
        state.invalidate_replaced_run(9);
        assert_eq!(state.view().exit, ExitLabel::Named("last exit".into()));
        let rates = state.view().download_text;
        epoch.store(false, Ordering::Release);
        state.invalidate_replaced_run(9);
        assert_eq!(state.view().label, PhaseLabel::Running);
        assert_eq!(state.view().exit, ExitLabel::Unknown);
        assert_eq!(state.view().download_text, rates);
        assert_eq!(state.view().pending, PendingApplication::SavedConfig);
        state.observe_core(running(9, 17), ExitLabel::Blocked);
        state.invalidate_replaced_run(9);
        assert_eq!(state.view().exit, ExitLabel::Blocked);
    }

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
        s.observe_status_with_discontinuity(rate(3, 9, Some((10, 20))), Some(7), false, false);
        s.observe_status_with_discontinuity(rate(2, 90, Some((11, 22))), Some(99), false, false);
        s.observe_status_with_discontinuity(rate(3, 8, Some((12, 24))), Some(99), false, false);
        s.observe_status_with_discontinuity(rate(3, 9, None), None, true, true);
        assert_eq!(s.view().upload_text, "10 B/s");
        assert_eq!(s.view().active_connections, Some(7));
    }
    #[test]
    fn core_identity_change_clears_prior_rates() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Unknown);
        s.observe_status_with_discontinuity(rate(3, 9, Some((10, 20))), Some(7), false, false);
        s.observe_core(running(4, 5), ExitLabel::Unknown);
        s.observe_status_with_discontinuity(rate(3, 10, Some((30, 40))), Some(99), false, false);
        assert_eq!(s.view().upload_text, "—");
        assert_eq!(s.view().active_connections, None);
        s.observe_rates(rate(4, 11, Some((50, 60))));
        assert_eq!(s.view().download_text, "60 B/s");
    }
    #[test]
    fn unmeasured_and_valid_zero_are_distinct() {
        let mut s = HomeApplicationState::default();
        s.observe_core(running(3, 4), ExitLabel::Unknown);
        s.observe_status_with_discontinuity(rate(3, 10, None), Some(0), true, false);
        assert_eq!(s.view().upload_text, "—");
        let mut cursor = HomeViewCursor::default();
        assert_eq!(
            s.view_since_at(&mut cursor, 2010)
                .unwrap()
                .active_connections,
            Some(0)
        );
        // Even with no measured chart points, expiry must publish a new caption.
        assert_eq!(
            s.view_since_at(&mut cursor, 2011)
                .unwrap()
                .active_connections,
            None
        );
        s.observe_status_with_discontinuity(rate(3, 2020, Some((0, 0))), Some(2), false, false);
        assert_eq!(s.view().upload_text, "0 B/s");
        assert_eq!(s.view().active_connections, Some(2));
        s.clear_unmeasured();
        s.observe_status_with_discontinuity(rate(3, 2019, Some((10, 20))), Some(9), false, false);
        assert_eq!(s.view().upload_text, "—");
        assert_eq!(s.view().active_connections, None);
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
    fn rate_caption_matches_current_home_units_precision_and_measured_zero() {
        for (bytes, expected) in [
            (0, "0 B/s"),
            (1023, "1023 B/s"),
            (1024, "1.00 KB/s"),
            (1152, "1.13 KB/s"),
            (10_496, "10.3 KB/s"),
            (102_912, "101 KB/s"),
            (1_048_575, "1024 KB/s"),
            (1_048_576, "1.00 MB/s"),
            (1_073_741_824, "1.00 GB/s"),
            (1_099_511_627_776, "1.00 TB/s"),
            (20_000_000_000_000_000_000, "18189894 TB/s"),
        ] {
            assert_eq!(display_rate(bytes), expected);
        }
        assert_eq!(rate_text(None), "—");
    }

    #[test]
    fn traffic_axis_only_describes_the_existing_visible_history_and_its_exact_scale() {
        let mut state = HomeApplicationState::default();
        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 9,
                pid: 1,
                started_at: 0,
            }),
            ExitLabel::Direct,
        );
        assert_eq!(state.view().traffic_axis_upper, None);
        state.observe_rates(RateSample {
            generation: 9,
            observed_at_ms: 1000,
            measured: Some((0, 0)),
        });
        assert_eq!(state.view().traffic_axis_upper, None);
        state.observe_rates(RateSample {
            generation: 9,
            observed_at_ms: 2000,
            measured: Some((0, 0)),
        });
        assert_eq!(
            state.view().traffic_axis_upper.as_deref(),
            Some("1.00 KB/s")
        );
        state.observe_rates(RateSample {
            generation: 9,
            observed_at_ms: 3000,
            measured: Some((17, u64::MAX)),
        });
        let mut cursor = HomeViewCursor::default();
        let observed = state.view_since_at(&mut cursor, 3000).unwrap();
        assert_eq!(
            observed.traffic_axis_upper.as_deref(),
            Some("18189894 TB/s")
        );
        assert!(!observed.upload_path.is_empty() && !observed.download_path.is_empty());
        let retained = state.view_since_at(&mut cursor, 5001).unwrap();
        assert_eq!(retained.download_text, "—");
        assert_eq!(retained.traffic_axis_upper, observed.traffic_axis_upper);
        let expired = state.view_since_at(&mut cursor, 64000).unwrap();
        assert_eq!(expired.traffic_axis_upper, None);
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
    fn wait_state_never_replaces_the_live_core_or_revives_an_unavailable_observation() {
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        state.observe_core_status(running(3, 4), ExitLabel::Direct, false);
        state.observe_rates(rate(3, 1000, Some((0, 0))));
        state.observe_rates(rate(3, 2000, Some((0, 0))));
        let before = state.view_since_at(&mut cursor, 2000).unwrap();
        assert!(!before.waiting_for_network);
        state.observe_core_status(running(3, 4), ExitLabel::Direct, true);
        let waiting = state.view_since_at(&mut cursor, 2000).unwrap();
        assert_eq!(waiting.label, PhaseLabel::Running);
        assert_eq!(waiting.exit, before.exit);
        assert!(waiting.waiting_for_network);
        assert_eq!(waiting.download_path, before.download_path);
        assert_eq!(waiting.download_text, "0 B/s");
        state.observe_core_status(running(3, 4), ExitLabel::Direct, true);
        assert!(state.view_since_at(&mut cursor, 2000).is_none());
        state.observe_core_status(running(3, 4), ExitLabel::Direct, false);
        assert!(
            !state
                .view_since_at(&mut cursor, 2000)
                .unwrap()
                .waiting_for_network
        );
        state.observe_core_status(CorePhase::Unavailable, ExitLabel::Direct, true);
        let unavailable = state.view_since_at(&mut cursor, 2000).unwrap();
        assert!(!unavailable.waiting_for_network);
        assert_eq!(unavailable.label, PhaseLabel::Unavailable);
        assert_eq!(unavailable.download_text, "—");
        state.observe_core_status(CorePhase::Stopped, ExitLabel::Unknown, true);
        assert!(
            !state
                .view_since_at(&mut cursor, 2000)
                .unwrap()
                .waiting_for_network
        );
    }

    #[test]
    fn authoritative_pending_notices_deduplicate_and_do_not_discard_native_debt() {
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        state.observe_pending(PendingApplication::SavedNodes(2));
        assert_eq!(
            state.view_since_at(&mut cursor, 0).unwrap().pending,
            PendingApplication::SavedNodes(2)
        );
        state.observe_pending(PendingApplication::SavedNodes(2));
        assert!(state.view_since_at(&mut cursor, 0).is_none());
        state.invalidate_pending();
        assert_eq!(
            state.view_since_at(&mut cursor, 0).unwrap().pending,
            PendingApplication::Hidden
        );

        state.observe_pending(PendingApplication::NativeRetirement);
        assert_eq!(
            state.view_since_at(&mut cursor, 0).unwrap().pending,
            PendingApplication::NativeRetirement
        );
        state.invalidate_pending();
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        assert_eq!(
            state.view_since_at(&mut cursor, 0).unwrap().pending,
            PendingApplication::NativeRetirement
        );
        // Only a fresh cleared projection resolves the independent debt.
        state.observe_pending(PendingApplication::Hidden);
        assert_eq!(
            state.view_since_at(&mut cursor, 0).unwrap().pending,
            PendingApplication::Hidden
        );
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
