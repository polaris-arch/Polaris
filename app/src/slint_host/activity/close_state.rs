//! A successful close receipt can precede the table update carrying its removal.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

use super::{ActivityWrite, CloseKind};
use crate::logging::ui_lease::LogPrivacyStamp;

const CLOSE_READBACK_WINDOW: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct CloseState {
    pending: HashSet<String>,
    acknowledged: HashMap<String, Instant>,
    receipts: Vec<(Vec<String>, oneshot::Receiver<Vec<String>>)>,
    all_receipt: Option<oneshot::Receiver<()>>,
}

impl CloseState {
    pub(super) fn begin_all(
        &mut self,
        generation: u64,
        privacy: LogPrivacyStamp,
    ) -> Option<ActivityWrite> {
        self.drain(Instant::now());
        if self.all_receipt.is_some() {
            return None;
        }
        let (complete, receipt) = oneshot::channel();
        self.all_receipt = Some(receipt);
        Some(ActivityWrite::CloseAll {
            generation,
            privacy,
            complete,
        })
    }

    pub(super) fn begin(
        &mut self,
        generation: u64,
        ids: Vec<String>,
        kind: CloseKind,
    ) -> Option<ActivityWrite> {
        self.drain(Instant::now());
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| !self.acknowledged.contains_key(id) && self.pending.insert(id.clone()))
            .collect();
        if ids.is_empty() {
            return None;
        }
        let (complete, receipt) = oneshot::channel();
        self.receipts.push((ids.clone(), receipt));
        Some(ActivityWrite::Close {
            generation,
            ids,
            kind,
            complete,
        })
    }

    pub(super) fn drain(&mut self, now: Instant) {
        if self.all_receipt.as_mut().is_some_and(|receipt| {
            !matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty))
        }) {
            self.all_receipt = None;
        }
        self.acknowledged.retain(|_, deadline| *deadline > now);
        self.receipts.retain_mut(|(ids, receive)| {
            match receive.try_recv() {
                Ok(confirmed) => {
                    self.acknowledged.extend(
                        confirmed
                            .into_iter()
                            .map(|id| (id, now + CLOSE_READBACK_WINDOW)),
                    );
                }
                Err(oneshot::error::TryRecvError::Empty) => return true,
                Err(oneshot::error::TryRecvError::Closed) => {}
            }
            for id in ids {
                self.pending.remove(id);
            }
            false
        });
    }

    pub(super) fn excludes(&self, id: &str) -> bool {
        self.acknowledged.contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_all_waits_for_the_bulk_receipt_without_hiding_rows() {
        let mut state = CloseState::default();
        let privacy = LogPrivacyStamp::new(1, false);
        let Some(ActivityWrite::CloseAll { complete, .. }) = state.begin_all(9, privacy) else {
            panic!("bulk operation is available");
        };
        assert!(state.begin_all(9, privacy).is_none());
        complete.send(()).unwrap();
        assert!(!state.excludes("a"));
        assert!(state.begin_all(9, privacy).is_some());
    }

    #[test]
    fn only_acknowledged_rows_hide_and_failed_rows_can_be_retried() {
        let mut state = CloseState::default();
        let ActivityWrite::Close { complete, .. } = state
            .begin(
                9,
                vec!["confirmed".into(), "failed".into()],
                CloseKind::Filtered,
            )
            .unwrap()
        else {
            unreachable!()
        };
        assert!(state
            .begin(9, vec!["failed".into()], CloseKind::One)
            .is_none());
        assert!(!state.excludes("confirmed"));
        let now = Instant::now();
        complete.send(vec!["confirmed".into()]).unwrap();
        state.drain(now);
        assert!(state.excludes("confirmed"));
        assert!(!state.excludes("failed"));
        assert!(state
            .begin(9, vec!["failed".into()], CloseKind::One)
            .is_some());
        state.drain(now + CLOSE_READBACK_WINDOW);
        assert!(!state.excludes("confirmed"));
    }
}
