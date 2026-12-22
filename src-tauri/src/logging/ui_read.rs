//! Read-only projection of the existing in-memory diagnostics ring.
//!
//! There is no subscriber, window, file access, or Core client here. A caller
//! still owns page authorization, lifetime and cursor publication. The sink has
//! already removed credentials, but a foreground Logs surface must separately
//! apply the product's domain/IP display and copy-redaction policy. Do not use
//! this internal source as evidence that a new host may display logs.

use std::collections::VecDeque;

use serde::Serialize;

use super::{collect_search, ring, snapshot_with_cursor, LogRecord};

const LIVE_BATCH_MAX: usize = 500;
const SEARCH_RESULTS_MAX: usize = 500;

/// Same field values and wire names through both snapshot and live adapters.
#[derive(Serialize)]
pub(crate) struct UiLogRow {
    #[serde(rename = "_id")]
    id: u64,
    timestamp: String,
    level: &'static str,
    message: String,
    source: String,
}

impl From<LogRecord> for UiLogRow {
    fn from(record: LogRecord) -> Self {
        Self {
            id: record.seq,
            timestamp: ts_ms_to_iso(record.ts_ms),
            level: if record.level == "trace" {
                "debug"
            } else {
                record.level
            },
            message: record.message,
            source: record.target,
        }
    }
}

/// The next cursor comes from the same ring lock as the retained rows.
pub(crate) struct LogHydration {
    pub(crate) rows: Vec<UiLogRow>,
    pub(crate) next_seq: u64,
}

pub(crate) fn hydrate(limit: Option<usize>) -> LogHydration {
    let (records, next_seq) = snapshot_with_cursor(limit);
    LogHydration {
        rows: records.into_iter().map(UiLogRow::from).collect(),
        next_seq,
    }
}

/// A live batch may suppress old rows but must consume their sequence range.
pub(crate) struct LogDelta {
    pub(crate) rows: Vec<UiLogRow>,
    pub(crate) next_seq: u64,
    pub(crate) dropped: usize,
}

struct CapturedDelta {
    records: Vec<LogRecord>,
    next_seq: u64,
    dropped: usize,
}

fn capture_delta(ring: &VecDeque<LogRecord>, from_seq: u64, cap: usize) -> CapturedDelta {
    // The writer assigns sequence numbers while holding the ring lock. Iteration
    // follows that order even when the deque's storage wraps.
    let start = ring.partition_point(|record| record.seq < from_seq);
    let total = ring.len() - start;
    let dropped = total.saturating_sub(cap);
    let next_seq = if total == 0 {
        from_seq
    } else {
        ring.back()
            .expect("nonempty suffix must have a last record")
            .seq
            + 1
    };
    // Don't clone rows that the view budget will immediately discard.
    let records = ring.iter().skip(start + dropped).cloned().collect();
    CapturedDelta {
        records,
        next_seq,
        dropped,
    }
}

pub(crate) fn delta(from_seq: u64) -> LogDelta {
    let captured = {
        let Ok(retained) = ring().lock() else {
            return LogDelta {
                rows: Vec::new(),
                next_seq: from_seq,
                dropped: 0,
            };
        };
        capture_delta(&retained, from_seq, LIVE_BATCH_MAX)
    };
    LogDelta {
        rows: captured.records.into_iter().map(UiLogRow::from).collect(),
        next_seq: captured.next_seq,
        dropped: captured.dropped,
    }
}

pub(crate) fn search(
    query: &str,
    min_level: &str,
    source: &str,
    limit: Option<usize>,
) -> Result<Vec<UiLogRow>, &'static str> {
    let limit = limit.unwrap_or(SEARCH_RESULTS_MAX).min(SEARCH_RESULTS_MAX);
    let records = {
        let retained = ring().lock().map_err(|_| "log ring unavailable")?;
        collect_search(&retained, query, min_level, source, limit)?
    };
    Ok(records.into_iter().map(UiLogRow::from).collect())
}

/// Render the same timestamp for a diagnostic text report or a structured row.
pub(crate) fn ts_ms_to_iso(ts_ms: u128) -> String {
    i64::try_from(ts_ms)
        .ok()
        .and_then(polaris_stats_engine::created_at_to_rfc3339)
        .unwrap_or_else(|| ts_ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: u64) -> LogRecord {
        LogRecord {
            seq,
            ts_ms: 1_700_000_000_000,
            level: "trace",
            target: "app".to_owned(),
            message: "inert fixture".to_owned(),
        }
    }

    #[test]
    fn live_tail_consumes_entire_range_and_keeps_newest_budget() {
        let retained: VecDeque<_> = (40..560).map(row).collect();
        let read = capture_delta(&retained, 43, LIVE_BATCH_MAX);
        assert_eq!(read.next_seq, 560);
        assert_eq!(read.dropped, 17);
        assert_eq!(read.records.len(), 500);
        assert_eq!(read.records.first().unwrap().seq, 60);
        assert_eq!(read.records.last().unwrap().seq, 559);
        let duplicate = capture_delta(&retained, read.next_seq, LIVE_BATCH_MAX);
        assert!(duplicate.records.is_empty());
        assert_eq!(duplicate.next_seq, 560);
        assert_eq!(duplicate.dropped, 0);
    }

    #[test]
    fn stale_or_future_cursor_never_forges_retained_rows() {
        let retained: VecDeque<_> = [101, 102, 104].into_iter().map(row).collect();
        let stale = capture_delta(&retained, 3, 10);
        // Rows evicted by the authoritative ring weren't part of this UI batch.
        assert_eq!(stale.dropped, 0);
        assert_eq!(
            stale.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [101, 102, 104]
        );
        assert_eq!(stale.next_seq, 105);
        let future = capture_delta(&retained, 150, 10);
        assert!(future.records.is_empty());
        assert_eq!(future.next_seq, 150);
        let empty = capture_delta(&VecDeque::new(), 160, 10);
        assert!(empty.records.is_empty());
        assert_eq!(empty.next_seq, 160);
    }

    #[test]
    fn zero_budget_still_consumes_owned_rows() {
        let retained: VecDeque<_> = (8..11).map(row).collect();
        let read = capture_delta(&retained, 9, 0);
        assert!(read.records.is_empty());
        assert_eq!((read.next_seq, read.dropped), (11, 2));
    }

    #[test]
    fn wrapped_ring_preserves_id_order_and_matches_legacy_projection() {
        let mut retained = VecDeque::with_capacity(4);
        for seq in 40..50 {
            if retained.len() == 4 {
                retained.pop_front();
            }
            retained.push_back(row(seq));
        }
        let read = capture_delta(&retained, 46, 2);
        assert_eq!((read.next_seq, read.dropped), (50, 2));
        assert_eq!(
            read.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [48, 49]
        );
        let projected =
            serde_json::to_value(UiLogRow::from(read.records.into_iter().next().unwrap())).unwrap();
        assert_eq!(
            projected,
            serde_json::json!({
                "_id": 48,
                "timestamp": "2023-11-14T22:13:20.000Z",
                "level": "debug",
                "message": "inert fixture",
                "source": "app",
            })
        );
    }

    #[test]
    fn fallback_timestamp_is_unchanged() {
        assert_eq!(ts_ms_to_iso(u128::MAX), u128::MAX.to_string());
    }
}
