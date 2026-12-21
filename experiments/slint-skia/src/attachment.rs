//! UI lifetime contract, independent of Skia, Core and the platform window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachError {
    AlreadyAttached,
    SequenceExhausted,
}

/// One active UI lease, and at most one pending frame. A view's Drop never
/// owns process shutdown. Attach is exclusive until the exact prior lease is
/// released. The renderer never receives stale samples after a reopen.
#[derive(Debug)]
pub struct Attachment<T> {
    sequence: u64,
    active: Option<Lease>,
    latest: Option<T>,
}

impl<T> Default for Attachment<T> {
    fn default() -> Self {
        Self {
            sequence: 0,
            active: None,
            latest: None,
        }
    }
}

impl<T> Attachment<T> {
    pub fn attach(&mut self) -> Result<Lease, AttachError> {
        if self.active.is_some() {
            return Err(AttachError::AlreadyAttached);
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(AttachError::SequenceExhausted)?;
        let lease = Lease(self.sequence);
        self.active = Some(lease);
        Ok(lease)
    }

    pub fn detach(&mut self, lease: Lease) -> bool {
        if self.active != Some(lease) {
            return false;
        }
        self.active = None;
        self.latest = None;
        true
    }

    pub fn publish(&mut self, lease: Lease, frame: T) -> bool {
        if self.active != Some(lease) {
            return false;
        }
        self.latest = Some(frame);
        true
    }

    pub fn take_latest(&mut self, lease: Lease) -> Option<T> {
        if self.active != Some(lease) {
            return None;
        }
        self.latest.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_duplicate_attachment() {
        let mut view = Attachment::<u64>::default();
        let first = view.attach().unwrap();
        assert_eq!(view.attach(), Err(AttachError::AlreadyAttached));
        assert!(view.detach(first));
        assert_ne!(view.attach().unwrap(), first);
    }

    #[test]
    fn old_close_and_old_frame_have_no_effect_after_reopen() {
        let mut view = Attachment::default();
        let old = view.attach().unwrap();
        assert!(view.publish(old, 17));
        assert!(view.detach(old));
        let new = view.attach().unwrap();
        assert!(view.take_latest(new).is_none());
        assert!(!view.publish(old, 21));
        assert!(!view.detach(old));
        assert!(view.publish(new, 29));
        assert!(view.take_latest(old).is_none());
        assert_eq!(view.take_latest(new), Some(29));
    }

    #[test]
    fn latest_sample_wins_without_a_queue() {
        let mut view = Attachment::default();
        let lease = view.attach().unwrap();
        for frame in 0..1000 {
            assert!(view.publish(lease, frame));
        }
        assert_eq!(view.take_latest(lease), Some(999));
        assert_eq!(view.take_latest(lease), None);
    }
}
