//! Reads of the existing ring for the unlocked native Logs page and its copy action.

use super::{collect_search, ring, LogRecord};

const SEARCH_RESULTS_MAX: usize = 500;

pub(crate) struct LogRow {
    pub(crate) id: u64,
    pub(crate) timestamp: String,
    pub(crate) level: &'static str,
    pub(crate) message: String,
}

pub(crate) struct LogSnapshot {
    pub(crate) rows: Vec<LogRow>,
    pub(crate) redacted: bool,
    pub(crate) has_rows: bool,
    pub(crate) next_seq: u64,
    pub(crate) cleared_at: u64,
    pub(crate) pending: usize,
}

pub(crate) enum LogRead {
    Snapshot(LogSnapshot),
    Unchanged { cleared_at: u64, pending: usize },
}

/// Rows, stream cursor and the pending count describe the same retained-ring
/// observation. A failed read never implies an empty log history.
pub(crate) fn display_snapshot(
    redacted: bool,
    query: &str,
    level: &str,
    source: &str,
    paused_at: Option<u64>,
    previous: Option<&LogSnapshot>,
) -> Result<LogRead, &'static str> {
    let limit = if query.is_empty() {
        SEARCH_RESULTS_MAX
    } else {
        super::LOG_RING_CAP
    };
    let retained = ring().lock().map_err(|_| "log ring unavailable")?;
    let cleared_at = clear_boundary();
    let live_cursor = super::LOG_SEQ.load(std::sync::atomic::Ordering::Relaxed);
    let next_seq = paused_at.unwrap_or(live_cursor);
    let end = paused_at.map_or(retained.len(), |boundary| {
        retained.partition_point(|record| record.seq < boundary)
    });
    let pending = retained.len() - end;
    // A paused view keeps what it already displayed, even after ring eviction.
    // A criteria change drops the previous snapshot and rereads the frozen window.
    if previous.is_some_and(|shown| {
        paused_at.is_some() || (shown.next_seq == next_seq && shown.cleared_at == cleared_at)
    }) {
        return Ok(LogRead::Unchanged {
            cleared_at,
            pending,
        });
    }
    let records = collect_search(retained.range(..end), "", level, source, limit)?;
    drop(retained);
    Ok(LogRead::Snapshot(LogSnapshot {
        rows: display_rows(records, query, redacted),
        redacted,
        has_rows: end != 0,
        next_seq,
        cleared_at,
        pending,
    }))
}

fn display_rows(records: Vec<LogRecord>, query: &str, redact: bool) -> Vec<LogRow> {
    use polaris_stats_engine::log_presentation::{project_masked_log_text, LogMaskPolicy};

    records
        .into_iter()
        .rev()
        .filter_map(|record| {
            let level = if record.level == "trace" {
                "debug"
            } else {
                record.level
            };
            // This choice concerns addresses only. Secrets stay redacted in
            // both views, and the same text drives filtering and clipboard.
            let message = if redact {
                project_masked_log_text(&record.message, LogMaskPolicy::AlwaysMask)?.into_string()
            } else {
                polaris_stats_engine::redact_log_secrets(&record.message)
            };
            if !query.is_empty()
                && !level.contains(query)
                && !message.as_str().to_lowercase().contains(query)
            {
                return None;
            }
            Some(LogRow {
                id: record.seq,
                timestamp: ts_ms_to_iso(record.ts_ms),
                level,
                message,
            })
        })
        .take(SEARCH_RESULTS_MAX)
        .collect()
}

/// The exact boundary from the existing clear operation also applies to
/// already-published snapshots, including foreground views paused by the user.
pub(crate) fn clear_boundary() -> u64 {
    super::LOG_CLEAR_BOUNDARY.load(std::sync::atomic::Ordering::Acquire)
}

/// Render the same timestamp for a diagnostic text report or a structured row.
pub(crate) fn ts_ms_to_iso(ts_ms: u128) -> String {
    i64::try_from(ts_ms)
        .ok()
        .and_then(polaris_stats_engine::created_at_to_rfc3339)
        .unwrap_or_else(|| ts_ms.to_string())
}

/// Read only fresh Core rows, along with the exact retained cursor range and capacity.
#[cfg(desktop)]
pub(crate) fn dashboard_log_changes(
    since: u64,
) -> Result<(usize, std::ops::Range<u64>, Vec<LogRecord>), &'static str> {
    let retained = ring().lock().map_err(|_| "log ring unavailable")?;
    let next = super::LOG_SEQ.load(std::sync::atomic::Ordering::Relaxed);
    let first = retained.front().map_or(next, |record| record.seq);
    let mut fresh = retained
        .iter()
        .rev()
        .take_while(|record| record.seq >= since)
        .filter(|record| record.target == super::SING_BOX_TARGET)
        .cloned()
        .collect::<Vec<_>>();
    fresh.reverse();
    Ok((super::LOG_RING_CAP, first..next, fresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_search_returns_recent_safe_text_and_normalizes_trace_level() {
        let records = || {
            (1..=3)
                .map(|seq| LogRecord {
                    seq,
                    ts_ms: 1_700_000_000_000,
                    level: "trace",
                    target: "app".into(),
                    message: "Connecting to private.example.com".into(),
                })
                .collect()
        };
        let rows = display_rows(records(), "debug", true);
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(rows.iter().all(|row| row.level == "debug"
            && row.timestamp == "2023-11-14T22:13:20.000Z"
            && !row.message.as_str().contains("private.example.com")));
        assert!(display_rows(records(), "private.example.com", true).is_empty());
        let mut visible = records();
        visible[0]
            .message
            .push_str(" Authorization: Bearer private-test-secret");
        let visible = display_rows(visible, "private.example.com", false);
        assert_eq!(visible.len(), 3);
        assert!(visible
            .iter()
            .all(|r| r.message.contains("private.example.com")
                && !r.message.contains("private-test-secret")));
    }

    #[test]
    fn fallback_timestamp_is_unchanged() {
        assert_eq!(ts_ms_to_iso(u128::MAX), u128::MAX.to_string());
    }
}
