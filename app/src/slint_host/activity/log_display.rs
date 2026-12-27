//! Display, search and copy use the same approved log snapshot.
use crate::logging::ui_read::{self, LogRead, LogSnapshot};

#[cfg(desktop)]
pub(super) fn desktop_time(stamp: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| stamp.to_owned())
}

#[derive(Default)]
pub(super) struct LogDisplay {
    snapshot: Option<LogSnapshot>,
    unavailable: bool,
    paused_at: Option<u64>,
    level: Option<i32>,
}

impl LogDisplay {
    pub(super) fn snapshot(&self) -> Option<&LogSnapshot> {
        self.snapshot.as_ref().filter(|_| !self.unavailable)
    }

    pub(super) fn paused_at(&self) -> Option<u64> {
        self.paused_at
    }

    pub(super) fn follow(&mut self, follow: bool) {
        if follow {
            self.paused_at = None;
        } else if self.paused_at.is_none() {
            self.paused_at = self.snapshot().map(|shown| shown.next_seq);
        }
    }

    pub(super) fn criteria_changed(&mut self) {
        self.snapshot = None;
    }

    pub(super) fn set_read_criteria(
        &mut self,
        preferred: i32,
        diagnostic: bool,
        redacted: bool,
    ) -> i32 {
        let level = if diagnostic { 0 } else { preferred };
        if self.level.replace(level) != Some(level)
            || self
                .snapshot
                .as_ref()
                .is_some_and(|shown| shown.redacted != redacted)
        {
            self.criteria_changed();
        }
        level
    }

    pub(super) fn read(
        &self,
        redacted: bool,
        query: &str,
        level: &str,
        source: &str,
    ) -> Result<LogRead, &'static str> {
        ui_read::display_snapshot(
            redacted,
            query,
            level,
            source,
            self.paused_at,
            self.snapshot.as_ref(),
        )
    }

    pub(super) fn update(&mut self, read: Result<LogRead, &'static str>) {
        self.unavailable = read.is_err();
        match read {
            Ok(LogRead::Snapshot(latest)) => self.snapshot = Some(latest),
            Ok(LogRead::Unchanged {
                cleared_at,
                pending,
            }) => {
                if let Some(shown) = self.snapshot.as_mut() {
                    shown.pending = pending;
                }
                self.apply_clear(cleared_at);
            }
            // Keep a paused snapshot for recovery but hide it while the source is unreadable.
            Err(_) => {}
        }
    }

    pub(super) fn apply_clear(&mut self, boundary: u64) {
        if let Some(shown) = self.snapshot.as_mut() {
            if shown.cleared_at < boundary {
                shown.cleared_at = boundary;
                shown.rows.retain(|row| row.id >= boundary);
                shown.has_rows = !shown.rows.is_empty();
            }
        }
    }

    pub(super) fn copy_text(&self, boundary: u64, redacted: bool) -> Option<String> {
        let text = self
            .snapshot()
            .filter(|shown| shown.redacted == redacted)?
            .rows
            .iter()
            .rev()
            .filter(|row| row.id >= boundary)
            .map(|row| {
                #[cfg(desktop)]
                let stamp = desktop_time(&row.timestamp);
                #[cfg(not(desktop))]
                let stamp = &row.timestamp;
                format!(
                    "[{}] {}: {}",
                    stamp,
                    row.level.to_uppercase(),
                    row.message.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::ui_read::LogRow;

    fn snapshot(next_seq: u64, ids: &[u64], cleared_at: u64, pending: usize) -> LogSnapshot {
        LogSnapshot {
            redacted: false,
            rows: ids
                .iter()
                .rev()
                .map(|id| LogRow {
                    id: *id,
                    timestamp: "fixture time".into(),
                    level: "info",
                    message: format!("fixture row {id}"),
                })
                .collect(),
            has_rows: !ids.is_empty(),
            next_seq,
            cleared_at,
            pending,
        }
    }

    #[test]
    fn pause_and_copy_use_the_confirmed_display_and_respect_the_clear_boundary() {
        let mut display = LogDisplay::default();
        display.follow(false);
        assert!(
            display.paused_at().is_none(),
            "a missing receipt cannot be frozen"
        );
        display.update(Ok(LogRead::Snapshot(snapshot(12, &[10, 11], 0, 0))));
        display.follow(false);
        assert_eq!(display.paused_at(), Some(12));
        display.update(Ok(LogRead::Unchanged {
            cleared_at: 0,
            pending: 1,
        }));
        let copy = display.copy_text(0, false).unwrap();
        assert!(copy.contains("fixture row 10\n[fixture time] INFO: fixture row 11"));
        assert!(!copy.contains("fixture row 12"));
        assert_eq!(display.snapshot().unwrap().pending, 1);
        assert!(display.copy_text(13, false).is_none());
        // A second scene can request redaction before the next view refresh.
        assert!(display.copy_text(0, true).is_none());

        display.update(Err("log ring unavailable"));
        assert!(display.snapshot().is_none());
        assert!(display.copy_text(0, false).is_none());
        assert_eq!(display.paused_at(), Some(12));
        display.update(Ok(LogRead::Unchanged {
            cleared_at: 0,
            pending: 2,
        }));
        assert_eq!(display.copy_text(0, false).as_deref(), Some(copy.as_str()));
        assert_eq!(display.snapshot().unwrap().pending, 2);

        display.update(Err("log ring unavailable"));
        display.apply_clear(13);
        display.update(Ok(LogRead::Unchanged {
            cleared_at: 13,
            pending: 1,
        }));
        assert!(display.snapshot().unwrap().rows.is_empty());
        display.follow(true);
        display.update(Ok(LogRead::Snapshot(snapshot(14, &[13], 13, 0))));
        assert!(display
            .copy_text(13, false)
            .unwrap()
            .ends_with("fixture row 13"));
    }

    #[test]
    fn an_explicit_new_filter_invalidates_the_visible_copy_without_resuming() {
        let mut display = LogDisplay::default();
        display.set_read_criteria(2, false, false);
        display.update(Ok(LogRead::Snapshot(snapshot(12, &[10, 11], 0, 0))));
        display.follow(false);
        display.criteria_changed();
        assert!(display.copy_text(0, false).is_none());
        assert_eq!(display.paused_at(), Some(12));
        display.update(Ok(LogRead::Snapshot(snapshot(12, &[11], 0, 2))));
        assert!(display
            .copy_text(0, false)
            .unwrap()
            .ends_with("fixture row 11"));
        assert_eq!(display.paused_at(), Some(12));

        display.update(Err("log ring unavailable"));
        display.set_read_criteria(2, false, true);
        let mut redacted = snapshot(12, &[10], 0, 3);
        redacted.redacted = true;
        display.update(Ok(LogRead::Snapshot(redacted)));
        assert!(display.copy_text(0, false).is_none());
        assert!(display
            .copy_text(0, true)
            .unwrap()
            .ends_with("fixture row 10"));
        assert_eq!(display.paused_at(), Some(12));
    }

    #[test]
    fn diagnostic_level_change_replaces_the_visible_snapshot_without_resuming() {
        let mut display = LogDisplay::default();
        assert_eq!(display.set_read_criteria(2, false, false), 2);
        display.update(Ok(LogRead::Snapshot(snapshot(12, &[11], 0, 0))));
        display.follow(false);
        assert_eq!(display.set_read_criteria(2, false, false), 2);
        assert!(display
            .copy_text(0, false)
            .unwrap()
            .ends_with("fixture row 11"));

        assert_eq!(display.set_read_criteria(2, true, false), 0);
        assert!(display.copy_text(0, false).is_none());
        display.update(Ok(LogRead::Snapshot(snapshot(12, &[11], 0, 1))));
        assert!(display
            .copy_text(0, false)
            .unwrap()
            .ends_with("fixture row 11"));

        assert_eq!(display.set_read_criteria(2, false, false), 2);
        assert!(display.copy_text(0, false).is_none());
        assert_eq!(display.paused_at(), Some(12));
    }
}
