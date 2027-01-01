//! View-local projection of already measured native rates. No polling clock,
//! rate calculation, Core subscription, wall clock, or persisted history.
use crate::{CorePhase, CoreRun, RateSample};
use std::{collections::VecDeque, fmt::Write, sync::Arc};

pub const WINDOW_MS: u64 = 60_000;
pub const MAX_SAMPLE_GAP_MS: u64 = 2_000;
const MAX_POINTS: usize = 256; // Bound the view even if delivery gets unusually dense.
const WIDTH: f64 = 300.0;
const HEIGHT: f64 = 100.0;

#[derive(Default)]
pub struct TrafficTrend {
    run: Option<CoreRun>,
    latest_at_ms: Option<u64>,
    latest_is_measured: bool,
    active_connections: Option<u32>,
    break_before_next: bool,
    points: VecDeque<Point>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Point {
    at: u64,
    up: u64,
    down: u64,
    break_before: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrafficTrendView {
    pub upload_path: String,
    pub download_path: String,
    /// A shared scale, wider than u64 because a readable ceiling may exceed the largest rate.
    pub scale_max_bps: u128,
    pub current: Option<CurrentRates>,
    pub(crate) window: TrafficWindow,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrafficWindow {
    end_ms: u64,
    points: Arc<[Point]>,
}

impl TrafficWindow {
    /// One position per second including both ends. Only a requested position is formatted.
    pub fn reading_count(&self) -> usize {
        if self.points.is_empty() {
            0
        } else {
            (WINDOW_MS / 1000 + 1) as usize
        }
    }

    pub fn reading(&self, position: usize) -> Option<(f32, String, String)> {
        let age_ms = (WINDOW_MS / 1000).checked_sub(position as u64)? * 1000;
        let upper = self
            .points
            .partition_point(|point| self.end_ms - point.at > age_ms);
        let point = [upper.checked_sub(1), Some(upper)]
            .into_iter()
            .flatten()
            .filter_map(|index| self.points.get(index))
            .min_by_key(|point| (self.end_ms - point.at).abs_diff(age_ms))?;
        let actual_age_ms = self.end_ms - point.at;
        if actual_age_ms.abs_diff(age_ms) > 500 {
            return None;
        }
        Some((
            (WINDOW_MS - actual_age_ms) as f32 / WINDOW_MS as f32,
            crate::display_rate(u128::from(point.up)),
            crate::display_rate(u128::from(point.down)),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CurrentRates {
    /// In the source's monotonic domain; never a wall time or arrival time.
    pub observed_at_ms: u64,
    pub upload_bps: u64,
    pub download_bps: u64,
}

impl TrafficTrend {
    pub fn observe_core(&mut self, phase: CorePhase) {
        let run = match phase {
            CorePhase::Running(run) => Some(run),
            _ => None,
        };
        if run != self.run {
            *self = Self {
                run,
                ..Self::default()
            };
        }
    }

    #[cfg(test)]
    fn observe_rates(&mut self, sample: RateSample) -> bool {
        self.observe_rates_with_boundary(sample, false)
    }

    #[cfg(test)]
    fn observe_rates_with_boundary(&mut self, sample: RateSample, boundary_before: bool) -> bool {
        self.observe_status_with_discontinuity(sample, None, boundary_before, false)
    }

    /// Returns whether this receipt passed the current run and monotonic fences.
    pub(crate) fn observe_status_with_discontinuity(
        &mut self,
        sample: RateSample,
        active_connections: Option<u32>,
        boundary_before: bool,
        clear_history: bool,
    ) -> bool {
        if self.run.is_none_or(|r| r.generation != sample.generation)
            || self
                .latest_at_ms
                .is_some_and(|at| sample.observed_at_ms <= at)
        {
            return false;
        }
        self.latest_at_ms = Some(sample.observed_at_ms);
        if clear_history {
            self.points.clear();
        }
        if let Some((up, down)) = sample.measured {
            self.points.push_back(Point {
                at: sample.observed_at_ms,
                up,
                down,
                break_before: self.break_before_next || boundary_before,
            });
            self.latest_is_measured = true;
            self.break_before_next = false;
        } else {
            self.clear_unmeasured();
        }
        // A reprime has a valid count even without a rate delta.
        self.active_connections = active_connections;
        while self.points.len() > MAX_POINTS
            || self
                .points
                .front()
                .is_some_and(|p| sample.observed_at_ms - p.at > WINDOW_MS)
        {
            self.points.pop_front();
        }
        true
    }

    /// An unattributed observation invalidates the current caption and splits
    /// the next segment, but must not erase legitimate samples still in window.
    pub fn clear_unmeasured(&mut self) -> bool {
        let had_connections = self.active_connections.take().is_some();
        let changed = self.latest_is_measured || had_connections;
        self.latest_is_measured = false;
        self.break_before_next = true;
        changed
    }

    pub(crate) fn current_active_connections(&self, display_end_ms: u64) -> Option<u32> {
        let observed_at_ms = self.latest_at_ms?;
        self.active_connections
            .filter(|_| display_end_ms.saturating_sub(observed_at_ms) <= MAX_SAMPLE_GAP_MS)
    }

    /// Redraw about once per second during silence, immediately at the caption
    /// expiry boundary and when the remaining history leaves the viewport.
    /// Revisions also change on each accepted timed receipt.
    pub(crate) fn clock_key(&self, display_end_ms: u64) -> Option<(u64, bool, usize)> {
        let last = self.points.back()?;
        let end = display_end_ms.max(self.latest_at_ms.unwrap_or_default());
        let age = end - last.at;
        let first_visible = self.points.partition_point(|p| end - p.at > WINDOW_MS);
        if first_visible == self.points.len() {
            Some((WINDOW_MS / 1_000 + 1, false, first_visible))
        } else {
            Some((
                age / 1_000,
                self.latest_is_measured && age <= MAX_SAMPLE_GAP_MS,
                first_visible,
            ))
        }
    }

    /// The display time must be in the native observation's monotonic domain.
    /// It only moves the viewport/expiry forward; it never synthesizes a rate.
    pub fn view(&self, display_end_ms: u64) -> TrafficTrendView {
        self.view_with_window(display_end_ms, false)
    }

    pub(crate) fn view_with_window(
        &self,
        display_end_ms: u64,
        include_window: bool,
    ) -> TrafficTrendView {
        let end = display_end_ms.max(self.latest_at_ms.unwrap_or_default());
        let points: Vec<_> = self
            .points
            .iter()
            .copied()
            .filter(|p| end - p.at <= WINDOW_MS)
            .collect();
        let max = scale(
            points
                .iter()
                .map(|p| p.up.max(p.down))
                .max()
                .unwrap_or_default(),
        );
        let current = points
            .last()
            .filter(|p| self.latest_is_measured && end - p.at <= MAX_SAMPLE_GAP_MS)
            .map(|p| CurrentRates {
                observed_at_ms: p.at,
                upload_bps: p.up,
                download_bps: p.down,
            });
        let mut up = String::new();
        let mut down = String::new();
        // A timed reprime/legacy gap or >2s without samples starts a new subpath.
        for span in points.chunk_by(|a, b| !b.break_before && b.at - a.at <= MAX_SAMPLE_GAP_MS) {
            if span.len() >= 2 {
                append_path(&mut up, span, end, max, |p| p.up);
                append_path(&mut down, span, end, max, |p| p.down);
            }
        }
        TrafficTrendView {
            upload_path: up,
            download_path: down,
            scale_max_bps: max,
            current,
            window: if include_window && !points.is_empty() {
                TrafficWindow {
                    end_ms: end,
                    points: points.into(),
                }
            } else {
                TrafficWindow::default()
            },
        }
    }
}

fn scale(peak: u64) -> u128 {
    if peak == 0 {
        return 1024;
    }
    let base = 10_u128.pow(peak.ilog10());
    [base, base * 2, base * 5, base * 10]
        .into_iter()
        .find(|v| *v >= u128::from(peak))
        .unwrap()
}

fn append_path(
    path: &mut String,
    span: &[Point],
    end: u64,
    max: u128,
    rate: impl Fn(Point) -> u64,
) {
    let coordinates = |i: usize| {
        let sample = span[i.min(span.len() - 1)];
        // Subtract before projecting: exact millisecond differences even for
        // large uptime, full 60-second span even when uptime is <60 seconds.
        let x = (WINDOW_MS - (end - sample.at)) as f64 / WINDOW_MS as f64 * WIDTH;
        let y = HEIGHT * (1.0 - rate(sample) as f64 / max as f64);
        (x, y.clamp(0.0, HEIGHT))
    };
    let (x, y) = coordinates(0);
    if !path.is_empty() {
        path.push(' ');
    }
    write!(path, "M {x:.2} {y:.2}").unwrap();
    for i in 0..span.len() - 1 {
        let (x0, y0) = coordinates(i.saturating_sub(1));
        let (x1, y1) = coordinates(i);
        let (x2, y2) = coordinates(i + 1);
        let (x3, y3) = coordinates(i + 2);
        let c1x = (x1 + (x2 - x0) / 6.0).clamp(x1, x2);
        let c1y = (y1 + (y2 - y0) / 6.0).clamp(0.0, HEIGHT);
        let c2x = (x2 - (x3 - x1) / 6.0).clamp(c1x, x2);
        let c2y = (y2 - (y3 - y1) / 6.0).clamp(0.0, HEIGHT);
        write!(
            path,
            " C {c1x:.2} {c1y:.2}, {c2x:.2} {c2y:.2}, {x2:.2} {y2:.2}"
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(generation: u64, pid: u64) -> CorePhase {
        CorePhase::Running(CoreRun {
            generation,
            pid,
            started_at: 4,
        })
    }

    fn sample(at: u64, measured: Option<(u64, u64)>) -> RateSample {
        RateSample {
            generation: 8,
            observed_at_ms: at,
            measured,
        }
    }

    fn running() -> TrafficTrend {
        let mut state = TrafficTrend::default();
        state.observe_core(run(8, 1));
        state
    }

    #[test]
    fn zero_is_a_measured_value_and_not_an_empty_first_sample() {
        let mut state = running();
        state.observe_rates(sample(1000, None));
        assert!(state.view(1000).current.is_none());
        state.observe_rates(sample(2000, Some((0, 0))));
        let first = state.view(2000);
        assert_eq!(first.current.unwrap().download_bps, 0);
        assert!(first.download_path.is_empty()); // A single point is not a curve.
        state.observe_rates(sample(3000, Some((0, 0))));
        let zero = state.view(3000);
        assert_eq!(zero.scale_max_bps, 1024);
        assert!(zero.download_path.starts_with("M 295.00 100.00"));
        assert!(zero.download_path.ends_with("300.00 100.00"));
    }

    #[test]
    fn mobile_reading_uses_observed_points_and_leaves_gaps_empty() {
        let mut state = running();
        state.observe_rates(sample(1_000, Some((1, 2_048))));
        state.observe_rates(sample(2_250, Some((0, 0))));
        state.observe_rates(sample(3_000, None));
        state.observe_rates(sample(5_000, Some((4, 8))));
        let view = state.view_with_window(5_000, true);
        assert_eq!(view.window.reading_count(), 61);
        assert_eq!(
            view.window.reading(56),
            Some((56.0 / 60.0, "1 B/s".into(), "2.00 KB/s".into()))
        );
        assert_eq!(
            view.window.reading(57),
            Some((57.25 / 60.0, "0 B/s".into(), "0 B/s".into()))
        );
        assert_eq!(view.window.reading(58), None);
        assert_eq!(view.window.reading(59), None);
        assert_eq!(
            view.window.reading(60),
            Some((1.0, "4 B/s".into(), "8 B/s".into()))
        );
        assert_eq!(view.window.reading(61), None);
        assert_eq!(state.view(5_000).window.reading_count(), 0);
        assert_eq!(
            state.view_with_window(65_001, true).window.reading_count(),
            0
        );
    }

    #[test]
    fn reprime_and_silence_create_separate_segments() {
        let mut state = running();
        for (at, value) in [
            (1000, Some((4, 6))),
            (2000, Some((4, 6))),
            (2500, None),
            (3000, Some((4, 6))),
            (4000, Some((4, 6))),
            (6001, Some((4, 6))),
            (7001, Some((4, 6))),
        ] {
            state.observe_rates(sample(at, value));
        }
        let v = state.view(7001);
        assert_eq!(v.download_path.matches('M').count(), 3);
        assert_eq!(v.upload_path.matches('C').count(), 3);
        state.clear_unmeasured();
        assert!(state.view(7100).current.is_none());
        assert_eq!(state.view(7100).download_path.matches('M').count(), 3);
        state.observe_rates(sample(8000, Some((4, 6))));
        state.observe_rates(sample(9000, Some((4, 6))));
        assert_eq!(state.view(9000).download_path.matches('M').count(), 4);
    }

    #[test]
    fn coalesced_reset_breaks_only_an_accepted_point_without_hiding_its_measured_zero() {
        let mut state = running();
        state.observe_rates(sample(1000, Some((4, 6))));
        state.observe_rates(sample(1250, Some((4, 6))));
        assert!(!state.observe_rates_with_boundary(sample(1250, Some((99, 99))), true));
        assert!(!state.observe_rates_with_boundary(
            RateSample {
                generation: 7,
                ..sample(1300, Some((99, 99)))
            },
            true
        ));
        state.observe_rates(sample(1500, Some((4, 6))));
        assert_eq!(state.view(1500).download_path.matches('C').count(), 2);
        assert!(state.observe_rates_with_boundary(sample(1750, Some((0, 0))), true));
        assert_eq!(state.view(1750).current.unwrap().download_bps, 0);
        state.observe_rates(sample(2000, Some((0, 0))));
        assert_eq!(state.view(2000).download_path.matches('M').count(), 2);
        assert_eq!(state.view(2000).download_path.matches('C').count(), 3);
    }

    #[test]
    fn silent_source_expires_current_then_history_without_adding_points() {
        let mut state = running();
        state.observe_rates(sample(90_000, Some((1, 201))));
        state.observe_rates(sample(91_000, Some((2, 20))));
        assert_eq!(state.view(93_000).current.unwrap().observed_at_ms, 91_000);
        let stale = state.view(93_001);
        assert!(stale.current.is_none());
        assert_eq!(stale.scale_max_bps, 500);
        assert!(!stale.download_path.ends_with("300.00 96.00"));
        assert_eq!(stale.download_path.matches('C').count(), 1);
        assert!(state.view(151_001).download_path.is_empty());
    }

    #[test]
    fn confirmed_counter_rollback_clears_old_window_only_after_receipt_admission() {
        let mut state = running();
        state.observe_rates(sample(1000, Some((10, 15))));
        state.observe_rates(sample(2000, Some((20, 30))));
        let before = state.view(2000);
        assert!(!before.download_path.is_empty());

        let stale = RateSample {
            generation: 7,
            ..sample(3000, None)
        };
        assert!(!state.observe_status_with_discontinuity(stale, None, true, true));
        assert!(!state.observe_status_with_discontinuity(sample(2000, None), None, true, true));
        assert_eq!(state.view(2000), before);

        // Coalesced real zero is still measured, but isolated from old history.
        assert!(state.observe_status_with_discontinuity(
            sample(3000, Some((0, 0))),
            None,
            true,
            true,
        ));
        assert_eq!(state.view(3000).current.unwrap().download_bps, 0);
        assert!(state.view(3000).download_path.is_empty());
        state.observe_rates(sample(4000, Some((5, 5))));
        let after = state.view(4000);
        assert_eq!(after.scale_max_bps, 5);
        assert_eq!(after.download_path.matches('C').count(), 1);
    }

    #[test]
    fn generations_duplicates_and_out_of_order_receipts_cannot_advance_view() {
        let mut state = running();
        state.observe_rates(sample(1000, Some((10, 20))));
        state.observe_rates(sample(1000, None));
        state.observe_rates(sample(999, Some((99, 99))));
        state.observe_rates(RateSample {
            generation: 7,
            ..sample(3000, Some((99, 99)))
        });
        assert_eq!(state.view(1000).current.unwrap().download_bps, 20);
        state.observe_core(run(8, 1));
        assert!(state.view(1000).current.is_some());
        state.observe_core(run(8, 2));
        assert!(state.view(1000).current.is_none());
        state.observe_rates(sample(1002, Some((1, 2))));
        state.observe_core(CorePhase::Stopped);
        state.observe_rates(sample(1004, Some((1, 2))));
        assert!(state.view(1004).current.is_none());
    }

    #[test]
    fn true_time_spacing_and_no_plot_overflow_at_large_values() {
        let mut state = running();
        let end = u64::MAX - 10;
        for at in [end - 1600, end - 600, end] {
            state.observe_rates(sample(at, Some((u64::MAX, 1))));
        }
        let v = state.view(end);
        assert_eq!(v.scale_max_bps, 20_000_000_000_000_000_000);
        assert!(v.upload_path.starts_with("M 292.00 7.77"));
        assert!(v.upload_path.contains("297.00 7.77"));
        assert!(v.upload_path.ends_with("300.00 7.77"));
        assert!(!v.upload_path.contains("NaN"));
    }

    #[test]
    fn history_has_a_hard_cap_even_for_dense_receipts() {
        let mut state = running();
        for at in 0..500 {
            state.observe_rates(sample(at, Some((1, 2))));
        }
        assert_eq!(state.points.len(), MAX_POINTS);
        assert_eq!(
            state.view(499).download_path.matches('C').count(),
            MAX_POINTS - 1
        );
    }
}
