//! Authority for the pending connection census and bounded closed history.

use std::collections::HashSet;

use polaris_config_engine::builder::is_probe_pool_inbound_tag;
use polaris_stats_engine::{
    trim_connection, ClosedConnectionEntry, ConnectionEventType, ConnectionsClosedSnapshot,
    ConnectionsDetailChange, SingBoxConnectionEvents, StatsAggregator,
};

use super::relay::now_ns;
use super::MAX_CLOSED_HISTORY;

/// 已结束连接的独立有界历史环。
///
/// 活跃表收到 CLOSED 后会立即删行；历史不能塞回那张表，否则拓扑、活动数和关闭动作都会被幽灵记录
/// 污染。这里最多保留 1000 条，按结束时间新到旧排列。连接流重订时 sing-box 的 reset 只重放它自己的
/// 短历史环，不能拿这份不完整重放覆盖 Polaris 已积累的 1000 条会话历史；reset 因此按 ID 合并并向
/// 保留已确认的历史。`cutoff_ns` 是用户清空时的水位，确保已清过的旧记录不会借重放重新出现。
#[derive(Debug, Default)]
pub(crate) struct ClosedHistory {
    pub(super) entries: Vec<ClosedConnectionEntry>,
    cutoff_ns: i64,
    core_generation: Option<u64>,
    observed_epoch: Option<String>,
    /// 仅同一核的 reset 回放可继承已冻结身份，换核后旧历史仍显示但不作身份来源。
    identity_ids_from_core: HashSet<String>,
}

impl ClosedHistory {
    #[cfg(desktop)]
    pub(crate) fn entries(&self) -> &[ClosedConnectionEntry] {
        &self.entries
    }

    pub(super) fn snapshot(&self, at: u64) -> ConnectionsClosedSnapshot {
        ConnectionsClosedSnapshot {
            connections: self.entries.clone(),
            at,
        }
    }

    #[cfg(any(mobile, test))]
    pub(super) fn matches_source(&self, observed_epoch: Option<&str>) -> bool {
        self.observed_epoch.as_deref() == observed_epoch
    }

    pub(super) fn clear(&mut self, cutoff_ns: i64) {
        self.entries.clear();
        self.identity_ids_from_core.clear();
        self.cutoff_ns = self.cutoff_ns.max(cutoff_ns);
    }

    pub(super) fn set_core_generation(&mut self, generation: u64) {
        if self.core_generation != Some(generation) {
            self.identity_ids_from_core.clear();
            self.core_generation = Some(generation);
        }
    }

    pub(super) fn set_stream_source(&mut self, generation: u64, observed_epoch: Option<&str>) {
        self.set_core_generation(generation);
        if self.observed_epoch.as_deref() != observed_epoch {
            // The provider may outlive multiple host-side proofs in one main
            // generation. A new proof starts with its own Core replay.
            self.observed_epoch = observed_epoch.map(str::to_owned);
            self.entries.clear();
            self.identity_ids_from_core.clear();
        }
    }

    /// Retain closed entries before the census discards their active identity.
    pub(crate) fn apply_events(
        &mut self,
        events: &SingBoxConnectionEvents,
        active: &StatsAggregator,
    ) {
        let mut changed = false;
        for event in &events.events {
            if let Some(entry) = self.closed_entry(event, active) {
                changed |= self.record_entry(entry);
            }
        }
        if changed {
            self.sort_and_bound();
        }
    }

    fn closed_entry(
        &self,
        event: &polaris_stats_engine::SingBoxConnectionEvent,
        active: &StatsAggregator,
    ) -> Option<ClosedConnectionEntry> {
        let payload_closed_at = event
            .connection
            .as_ref()
            .map_or(0, |connection| connection.closed_at);
        let reported_closed_at = event.closed_at.max(payload_closed_at);
        // Core 以 UnixMilli 下发 closedAt；历史水位与前端按纳秒处理。
        let closed_at = if reported_closed_at > 0 {
            reported_closed_at.saturating_mul(1_000_000)
        } else if event.kind == ConnectionEventType::Closed {
            now_ns()
        } else {
            return None;
        };
        if closed_at <= self.cutoff_ns {
            return None;
        }
        let entry = event
            .connection
            .as_ref()
            .filter(|connection| !is_probe_pool_inbound_tag(&connection.inbound))
            .map(|connection| {
                let mut entry = trim_connection(connection);
                let frozen = active.entry(&connection.id).or_else(|| {
                    self.identity_ids_from_core
                        .contains(&connection.id)
                        .then(|| {
                            self.entries
                                .iter()
                                .find(|old| old.entry.id == connection.id)
                                .map(|old| &old.entry)
                        })
                        .flatten()
                });
                if let Some(frozen) = frozen {
                    entry.rule_id.clone_from(&frozen.rule_id);
                    entry.rule_name.clone_from(&frozen.rule_name);
                    if entry.native_detail.is_none() || entry.native_detail == frozen.native_detail
                    {
                        entry.native_detail.clone_from(&frozen.native_detail);
                    }
                }
                entry
            })
            .or_else(|| active.entry(&event.id).cloned())?;
        (!entry.id.is_empty()).then_some(ClosedConnectionEntry { entry, closed_at })
    }

    fn record_entry(&mut self, next: ClosedConnectionEntry) -> bool {
        let id = next.entry.id.clone();
        if next.entry.rule_name.is_some() {
            self.identity_ids_from_core.insert(id.clone());
        } else {
            self.identity_ids_from_core.remove(&id);
        }
        let old_at = self.entries.iter().position(|old| old.entry.id == id);
        if let Some(at) = old_at {
            if self.entries[at] == next {
                return false;
            }
            self.entries.remove(at);
        }
        self.entries.push(next);
        true
    }

    fn sort_and_bound(&mut self) {
        self.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.closed_at));
        self.entries.truncate(MAX_CLOSED_HISTORY);
        let present: HashSet<_> = self
            .entries
            .iter()
            .map(|entry| entry.entry.id.as_str())
            .collect();
        self.identity_ids_from_core
            .retain(|id| present.contains(id.as_str()));
    }
}

/// Holds the trimmed census of a single subscription until its completion frame.
pub(super) struct PendingConnectionSnapshot {
    active: StatsAggregator,
    closed: Vec<ClosedConnectionEntry>,
}

impl PendingConnectionSnapshot {
    pub(super) fn new(active: &StatsAggregator) -> Self {
        Self {
            active: active.empty_connection_snapshot(),
            closed: Vec::new(),
        }
    }

    pub(super) fn append(
        &mut self,
        events: &SingBoxConnectionEvents,
        active: &StatsAggregator,
        history: Option<&ClosedHistory>,
    ) -> bool {
        if let Some(history) = history {
            for entry in events
                .events
                .iter()
                .filter_map(|event| history.closed_entry(event, active))
            {
                if self.closed.len() == MAX_CLOSED_HISTORY {
                    return false;
                }
                self.closed.push(entry);
            }
        }
        self.active.append_connection_snapshot(&events.events);
        true
    }

    pub(super) fn commit(
        self,
        active: &mut StatsAggregator,
        history: Option<&mut ClosedHistory>,
    ) -> ConnectionsDetailChange {
        if let Some(history) = history {
            for entry in self.closed {
                if entry.closed_at > history.cutoff_ns {
                    history.record_entry(entry);
                }
            }
            history.sort_and_bound();
        }
        active.replace_connection_snapshot(self.active)
    }
}
