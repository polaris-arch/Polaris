use std::{collections::VecDeque, sync::Arc};

use polaris_stats_engine::log_presentation::{project_masked_log_text, LogMaskPolicy};

pub(super) const LOG_DISPLAY_LIMIT: usize = 1000;
pub(super) const REMOTE_LOG_CAPACITY: usize = 3000;

pub(super) fn visible_log_tail<T>(matches: &[T]) -> &[T] {
    &matches[matches.len().saturating_sub(LOG_DISPLAY_LIMIT)..]
}

#[derive(Clone)]
pub(super) struct LogLine {
    pub(super) title: Arc<str>,
    pub(super) level: &'static str,
}

impl LogLine {
    pub(super) fn masked(title: &str, level: &'static str) -> Option<Self> {
        Some(Self {
            title: project_masked_log_text(title, LogMaskPolicy::AlwaysMask)?
                .as_str()
                .into(),
            level,
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct LogRows {
    pub(super) capacity: usize,
    pub(super) lines: Arc<[LogLine]>,
}

impl PartialEq for LogRows {
    fn eq(&self, other: &Self) -> bool {
        self.capacity == other.capacity
            && (Arc::ptr_eq(&self.lines, &other.lines)
                || (self.lines.is_empty() && other.lines.is_empty()))
    }
}

impl Eq for LogRows {}

#[derive(Default)]
pub(super) struct LocalLogs {
    revision: u64,
    cursor: u64,
    entries: VecDeque<(u64, LogLine)>,
    snapshot: Option<LogRows>,
}

impl LocalLogs {
    pub(super) fn read(&mut self, boundary: super::CoreLogReset) -> Option<LogRows> {
        if self.revision != boundary.revision {
            self.revision = boundary.revision;
            self.cursor = boundary.cursor;
            self.entries.clear();
            self.snapshot = None;
        }
        let (capacity, retained, additions) =
            crate::logging::ui_read::dashboard_log_changes(self.cursor.max(boundary.cursor))
                .ok()?;
        Some(self.apply_delta(capacity, retained, additions))
    }

    fn apply_delta(
        &mut self,
        capacity: usize,
        retained: std::ops::Range<u64>,
        additions: Vec<crate::logging::LogRecord>,
    ) -> LogRows {
        self.cursor = retained.end;
        let mut changed = false;
        while self
            .entries
            .front()
            .is_some_and(|(sequence, _)| *sequence < retained.start)
        {
            self.entries.pop_front();
            changed = true;
        }
        for record in additions {
            if let Some(line) = LogLine::masked(&record.message, record.level) {
                self.entries.push_back((record.seq, line));
                changed = true;
            }
        }
        if changed {
            self.snapshot = None;
        }
        let rows = self.snapshot.get_or_insert_with(|| LogRows {
            capacity,
            lines: self.entries.iter().map(|(_, line)| line.clone()).collect(),
        });
        rows.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::LogRecord;

    fn record(seq: u64, message: &str) -> LogRecord {
        LogRecord {
            seq,
            ts_ms: 0,
            level: "info",
            target: crate::logging::SING_BOX_TARGET.into(),
            message: message.into(),
        }
    }

    #[test]
    fn local_projection_reuses_lines_and_follows_actual_ring_eviction() {
        let mut logs = LocalLogs::default();
        let first = logs.apply_delta(2000, 3..5, vec![record(3, "one"), record(4, "two")]);
        let no_change = logs.apply_delta(2000, 3..5, vec![]);
        assert!(Arc::ptr_eq(&first.lines, &no_change.lines));

        let next = logs.apply_delta(2000, 4..7, vec![record(6, "three")]);
        assert_eq!(next.capacity, 2000);
        assert_eq!(next.lines.len(), 2);
        assert!(Arc::ptr_eq(&first.lines[1].title, &next.lines[0].title));
        assert_eq!(next.lines[1].title.as_ref(), "three");

        let empty = logs.apply_delta(2000, 7..7, vec![]);
        assert!(empty.lines.is_empty());
    }
}
