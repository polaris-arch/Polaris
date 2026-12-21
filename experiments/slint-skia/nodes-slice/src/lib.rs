//! Read-only Nodes projection. A single upstream owner supplies published state,
//! already-filtered/ordered IDs, measurement truth and any rendered window.
//! This crate does not know routes, start probes, save config or own selection.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeExit<'a> {
    /// No confirmed runtime receipt; a saved choice must not stand in for it.
    Unknown,
    /// Owner explicitly observes no running selection.
    Inactive,
    /// Owner confirms a particular effective node, independent of saved intent.
    Confirmed(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailurePhase {
    Select,
    Connect,
    Warmup,
    Measure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Timeout,
    Transport,
    HttpStatus,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    MeasuredMs(u32),
    Failed {
        phase: FailurePhase,
        kind: FailureKind,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeObservation {
    NotMeasured,
    Checking {
        prior: Option<ProbeResult>,
    },
    Finished(ProbeResult),
    /// Run-level interruption is not a per-node failure.
    Interrupted {
        prior: Option<ProbeResult>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeAdmission {
    Allowed,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSnapshot<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub protocol: &'a str,
    pub source_label: Option<&'a str>,
    /// Supplied by the editing owner (effective entry absent on disk).
    pub pending_save: bool,
    pub probe_admission: ProbeAdmission,
    /// Only the measurement/correlation owner may publish observations.
    pub probe: ProbeObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Group,
    Filtered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodesSnapshot<'a> {
    pub nodes: &'a [NodeSnapshot<'a>],
    /// Complete logical result from existing query owner, not the render batch.
    pub ordered_visible_ids: &'a [&'a str],
    pub scope: Scope,
    pub saved_exit_id: Option<&'a str>,
    pub runtime_exit: RuntimeExit<'a>,
    pub batch_selected_ids: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderWindow {
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyReason {
    Group,
    Filtered,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionError {
    EmptyId,
    DuplicateNodeId(String),
    DuplicateVisibleId(String),
    UnknownVisibleId(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRow<'a> {
    pub node: &'a NodeSnapshot<'a>,
    pub is_saved_exit: bool,
    pub is_confirmed_runtime_exit: bool,
    pub batch_selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodesProjection<'a> {
    pub rows: Vec<NodeRow<'a>>,
    pub visible_count: usize,
    pub selected_visible_count: usize,
    pub empty: Option<EmptyReason>,
}

pub fn project_nodes<'a>(
    snapshot: &'a NodesSnapshot<'a>,
    window: RenderWindow,
) -> Result<NodesProjection<'a>, ProjectionError> {
    let mut by_id = HashMap::with_capacity(snapshot.nodes.len());
    for node in snapshot.nodes {
        if node.id.is_empty() {
            return Err(ProjectionError::EmptyId);
        }
        if by_id.insert(node.id, node).is_some() {
            return Err(ProjectionError::DuplicateNodeId(node.id.into()));
        }
    }
    let selected: HashSet<&str> = snapshot.batch_selected_ids.iter().copied().collect();
    let mut seen = HashSet::with_capacity(snapshot.ordered_visible_ids.len());
    let mut selected_visible_count = 0;
    let visible_count = snapshot.ordered_visible_ids.len();
    let start = window.offset.min(visible_count);
    let end = start.saturating_add(window.limit).min(visible_count);
    let mut rows = Vec::with_capacity(end - start);

    for (index, id) in snapshot.ordered_visible_ids.iter().copied().enumerate() {
        if !seen.insert(id) {
            return Err(ProjectionError::DuplicateVisibleId(id.into()));
        }
        let node = *by_id
            .get(id)
            .ok_or_else(|| ProjectionError::UnknownVisibleId(id.into()))?;
        let batch_selected = selected.contains(id);
        selected_visible_count += usize::from(batch_selected);
        if (start..end).contains(&index) {
            rows.push(NodeRow {
                node,
                is_saved_exit: snapshot.saved_exit_id == Some(id),
                is_confirmed_runtime_exit: snapshot.runtime_exit == RuntimeExit::Confirmed(id),
                batch_selected,
            });
        }
    }

    let empty = if visible_count == 0 {
        Some(match snapshot.scope {
            Scope::Group => EmptyReason::Group,
            Scope::Filtered => EmptyReason::Filtered,
        })
    } else if rows.is_empty() {
        Some(EmptyReason::Window)
    } else {
        None
    };
    Ok(NodesProjection {
        rows,
        visible_count,
        selected_visible_count,
        empty,
    })
}

#[cfg(test)]
mod contract_tests;
#[cfg(all(test, feature = "slint-contract"))]
mod render_tests;

/// Binding accepts already-localized labels. No production copy is established
/// in this crate and no label is used as a key in the renderer.
#[cfg(feature = "slint-contract")]
pub mod slint_panel {
    use super::NodeRow;
    use slint::SharedString;

    slint::include_modules!();

    /// Localized projections, not UI syntheses of owner states. Labels for
    /// each positive state are suppressed if that role has not been confirmed.
    pub struct RowCopy<'a> {
        pub source: &'a str,
        pub protocol: &'a str,
        pub status: &'a str,
        pub current: &'a str,
        pub saved: &'a str,
        pub pending: &'a str,
        pub batch: &'a str,
        pub status_tone: StatusTone,
    }

    pub enum StatusTone {
        Quiet,
        Positive,
        Caution,
        Accent,
        Error,
    }

    pub fn bind_row(row: &NodeRow<'_>, copy: RowCopy<'_>) -> NodeRowView {
        NodeRowView {
            id: SharedString::from(row.node.id),
            name: SharedString::from(row.node.name),
            source: SharedString::from(copy.source),
            protocol: SharedString::from(copy.protocol),
            status: SharedString::from(copy.status),
            current_label: label_if(row.is_confirmed_runtime_exit, copy.current),
            saved_label: label_if(row.is_saved_exit, copy.saved),
            pending_label: label_if(row.node.pending_save, copy.pending),
            batch_label: label_if(row.batch_selected, copy.batch),
            status_tone: match copy.status_tone {
                StatusTone::Quiet => 0,
                StatusTone::Positive => 1,
                StatusTone::Caution => 2,
                StatusTone::Accent => 3,
                StatusTone::Error => 4,
            },
            confirmed_runtime_exit: row.is_confirmed_runtime_exit,
            batch_selected: row.batch_selected,
        }
    }

    fn label_if(show: bool, value: &str) -> SharedString {
        if show {
            value.into()
        } else {
            SharedString::default()
        }
    }
}
