#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum FrameOutcome {
    Unavailable = 0,
    Submitted = 1,
    Occluded = 2,
    Timeout = 3,
    Skipped = 4,
    Error = 5,
}

#[derive(Default)]
pub(crate) struct ViewportEpoch {
    latest: u64,
    mounted: bool,
    submitted: bool,
}

impl ViewportEpoch {
    pub(crate) fn begin(&mut self, epoch: u64) -> bool {
        if epoch <= self.latest {
            return false;
        }
        *self = Self {
            latest: epoch,
            ..Self::default()
        };
        true
    }

    pub(crate) fn mount(&mut self, epoch: u64) {
        assert_eq!(self.latest, epoch);
        self.mounted = true;
    }

    pub(crate) fn current(&self, epoch: u64) -> bool {
        self.mounted && self.latest == epoch
    }

    pub(crate) fn record(&mut self, epoch: u64, outcome: FrameOutcome) -> FrameOutcome {
        if !self.current(epoch) {
            return FrameOutcome::Unavailable;
        }
        match outcome {
            FrameOutcome::Submitted => self.submitted = true,
            FrameOutcome::Error => self.submitted = false,
            _ => {}
        }
        outcome
    }

    pub(crate) fn can_input(&self, epoch: u64, active: bool) -> bool {
        active && self.current(epoch) && self.submitted
    }

    pub(crate) fn retire(&mut self, epoch: u64) -> bool {
        if !self.current(epoch) {
            return false;
        }
        self.mounted = false;
        self.submitted = false;
        true
    }

    pub(crate) fn mounted_epoch(&self) -> Option<u64> {
        self.mounted.then_some(self.latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_focused_submitted_viewport_accepts_input() {
        let mut view = ViewportEpoch::default();
        assert!(!view.begin(0));
        assert!(view.begin(1));
        assert_eq!(
            view.record(1, FrameOutcome::Submitted),
            FrameOutcome::Unavailable
        );
        view.mount(1);
        for outcome in [
            FrameOutcome::Occluded,
            FrameOutcome::Timeout,
            FrameOutcome::Skipped,
            FrameOutcome::Error,
        ] {
            assert_eq!(view.record(1, outcome), outcome);
            assert!(!view.can_input(1, true));
        }
        assert_eq!(
            view.record(1, FrameOutcome::Submitted),
            FrameOutcome::Submitted
        );
        assert!(view.can_input(1, true));
        assert!(!view.can_input(1, false));
        // Dismissing UIKit chrome keeps the submitted viewport current.
        assert!(view.can_input(1, true));
        assert_eq!(view.record(1, FrameOutcome::Error), FrameOutcome::Error);
        assert!(!view.can_input(1, true));
    }

    #[test]
    fn zero_size_then_same_size_uses_new_epoch_and_rejects_stale_events() {
        let mut view = ViewportEpoch::default();
        assert!(view.begin(7));
        view.mount(7);
        view.record(7, FrameOutcome::Submitted);
        assert!(view.retire(7));
        assert!(!view.can_input(7, true));
        assert!(!view.begin(7));
        assert!(view.begin(8));
        view.mount(8);
        assert!(!view.retire(7));
        assert_eq!(view.mounted_epoch(), Some(8));
        assert_eq!(
            view.record(7, FrameOutcome::Submitted),
            FrameOutcome::Unavailable
        );
        assert!(!view.can_input(8, true));
        view.record(8, FrameOutcome::Submitted);
        assert!(view.can_input(8, true));
    }

    #[test]
    fn live_resize_requires_a_new_frame_and_ignores_previous_input() {
        let mut view = ViewportEpoch::default();
        assert!(view.begin(1));
        view.mount(1);
        view.record(1, FrameOutcome::Submitted);
        assert!(view.can_input(1, true));
        assert!(view.begin(2));
        assert!(!view.can_input(1, true));
        view.mount(2);
        assert!(!view.retire(1));
        assert!(!view.can_input(2, true));
        view.record(2, FrameOutcome::Submitted);
        assert!(!view.begin(2));
        assert!(view.can_input(2, true));
    }

    #[test]
    fn failed_new_mount_cannot_resurrect_old_epoch() {
        let mut view = ViewportEpoch::default();
        assert!(view.begin(1));
        view.mount(1);
        assert!(view.retire(1));
        assert!(view.begin(2));
        assert_eq!(view.mounted_epoch(), None);
        assert!(!view.begin(1));
        assert!(!view.begin(2));
        assert_eq!(
            view.record(2, FrameOutcome::Submitted),
            FrameOutcome::Unavailable
        );
        assert!(view.begin(3));
        view.mount(3);
        assert!(!view.can_input(3, true));
    }
}
