//! Native projection of the existing mesh route report. The window asks for a
//! read only while the corresponding product surface is visible.
use std::collections::HashMap;

use polaris_config_engine::builder::endpoint_routes::{
    MeshRouteCandidate, MeshRouteConfigSource, MeshRouteCoverage, MeshRouteLoadEvidence,
    MeshRouteResolution, MeshRouteScope, MeshRouteSource, MeshRouteUnknownReason,
};
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, MeshEvidenceModel, MeshEvidenceRow, MeshEvidenceSection,
    RoutingMeshWarnings,
};
use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{
    locale_catalog,
    view::{runtime, Owner},
    words,
};
use crate::{
    commands::config::{read_runtime_mesh_route_report, SavedMeshRouteReport},
    i18n::{self, Lang},
    runtime::AppRuntime,
};

mod rules;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReadContext {
    saved: u64,
    generation: u64,
    started_at: Option<u64>,
    route_revision: Option<u64>,
    ready: bool,
}

impl ReadContext {
    fn capture(state: &AppRuntime) -> Self {
        let proxy = state.proxy();
        let status = proxy.status();
        let generation = proxy.core_generation();
        Self {
            saved: state.config().saved_revision(),
            generation,
            started_at: status.start_time,
            route_revision: status.mesh_route_source_revision,
            ready: status.running
                && status.main_generation == generation
                && status.start_time.is_some()
                && !status.starting
                && !proxy.core_lifecycle_busy(),
        }
    }
}

#[derive(Default)]
pub(super) struct MeshEvidenceView {
    requested: Option<ReadContext>,
    pending: Option<oneshot::Receiver<Option<NodeRouteEvidence>>>,
    evidence: Option<NodeRouteEvidence>,
    painted: Option<(Lang, bool, bool, bool)>,
}

impl MeshEvidenceView {
    pub(super) fn request_refresh(&mut self) {
        if self.pending.is_none() {
            self.requested = None;
        }
    }

    // Replacing a receiver also invalidates a late reply if the same context returns.
    fn next_read(
        &mut self,
        context: ReadContext,
    ) -> Option<oneshot::Sender<Option<NodeRouteEvidence>>> {
        if self.requested == Some(context) {
            let result = self.pending.as_mut()?.try_recv();
            match result {
                Ok(evidence) => {
                    self.evidence = evidence;
                    self.pending = None;
                    if self.evidence.is_some() {
                        return None;
                    }
                    // The worker observed a context change between two UI ticks.
                }
                Err(oneshot::error::TryRecvError::Empty) => return None,
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending = None;
                    return None;
                }
            }
        }
        self.evidence = None;
        self.painted = None;
        self.requested = Some(context);
        let (tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        Some(tx)
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        visible: bool,
    ) -> bool {
        let diagnostics = visible
            && ((ui.get_page() == ApplicationPage::Nodes && ui.get_mesh_editor_open())
                || super::network_settings::visible(ui)
                || ui.get_routing_mesh_evidence_active());
        let node_cards = visible
            && ui.get_page() == ApplicationPage::Nodes
            && !ui.get_taildrop_open()
            && !ui.get_node_editor_model().open
            && !ui.get_subscription_editor_open();
        let state = runtime(owner);
        let context = (diagnostics || node_cards).then(|| ReadContext::capture(&state));
        let Some(context) = context.filter(|context| diagnostics || context.ready) else {
            self.requested = None;
            self.pending = None;
            self.evidence = None;
            let previous = self.painted.take();
            if previous.is_some_and(|(_, _, _, diagnostics)| diagnostics) {
                ui.set_mesh_route_evidence(MeshEvidenceModel::default());
                ui.set_routing_mesh_warnings(RoutingMeshWarnings::default());
            }
            return previous.is_some();
        };

        let previously_diagnostics = self
            .painted
            .is_some_and(|(_, _, _, diagnostics)| diagnostics);
        if let Some(mut tx) = self.next_read(context) {
            let owner = owner.clone();
            executor.spawn(async move {
                let state = runtime(&owner);
                let report = tokio::select! {
                    biased;
                    () = tx.closed() => return,
                    report = read_runtime_mesh_route_report(&state) => report,
                };
                let saved = state.config().current().ok();
                let evidence = (ReadContext::capture(&state) == context)
                    .then(|| NodeRouteEvidence::bind(report, saved.as_ref(), context));
                let _ = tx.send(evidence);
            });
        }

        let lang = i18n::runtime_lang(Some(&state));
        let loading = self.pending.is_some();
        let paint = (lang, loading, self.evidence.is_some(), diagnostics);
        let changed = self.painted != Some(paint);
        self.painted = Some(paint);
        if changed && diagnostics {
            ui.set_mesh_route_evidence(project(lang, self.evidence.as_ref(), loading));
            ui.set_routing_mesh_warnings(
                self.evidence
                    .as_ref()
                    .and_then(|evidence| evidence.rule_warnings.as_ref())
                    .map_or_else(RoutingMeshWarnings::default, |warnings| {
                        warnings.model(lang)
                    }),
            );
        } else if previously_diagnostics && !diagnostics {
            ui.set_mesh_route_evidence(MeshEvidenceModel::default());
            ui.set_routing_mesh_warnings(RoutingMeshWarnings::default());
        }
        changed
    }

    pub(super) fn node_evidence(
        &self,
        saved: u64,
        config_version: &str,
        generation: Option<u64>,
    ) -> Option<&NodeRouteEvidence> {
        let context = self.requested.filter(|context| {
            context.ready && context.saved == saved && Some(context.generation) == generation
        })?;
        let evidence = self.evidence.as_ref()?;
        (evidence.same_saved_context
            && evidence.bound.report.snapshot.run_generation == Some(context.generation)
            && evidence.bound.matching_saved_config_version.as_deref() == Some(config_version))
        .then_some(evidence)
    }
}

pub(super) struct NodeRouteEvidence {
    bound: SavedMeshRouteReport,
    ready: bool,
    same_saved_context: bool,
    names: HashMap<String, String>,
    rule_warnings: Option<rules::RuleWarnings>,
}

impl NodeRouteEvidence {
    fn bind(bound: SavedMeshRouteReport, saved: Option<&Value>, context: ReadContext) -> Self {
        let snapshot = &bound.report.snapshot;
        let ready = context.ready
            && snapshot.scope == MeshRouteScope::Applied
            && snapshot.config_source == MeshRouteConfigSource::Running
            && snapshot
                .config_version
                .as_ref()
                .is_some_and(|version| !version.is_empty())
            && snapshot.run_generation == Some(context.generation)
            && !snapshot.snapshot_stale
            && matches!(
                snapshot.load_evidence,
                MeshRouteLoadEvidence::StartupReady | MeshRouteLoadEvidence::RuntimeCommitted
            );
        // The owner compares the route digest, including the internal mesh
        // ledger. A displayed configuration hash alone cannot establish this.
        let same_saved_context =
            ready && saved.is_some() && bound.matching_saved_config_version.is_some();
        let names = if same_saved_context {
            saved
                .and_then(|config| config["servers"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|server| {
                    Some((
                        server["id"].as_str()?.to_owned(),
                        server["name"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        } else {
            HashMap::new()
        };
        let rule_warnings =
            rules::RuleWarnings::classify(context.saved, saved, &bound.report, same_saved_context);
        Self {
            bound,
            ready,
            same_saved_context,
            names,
            rule_warnings,
        }
    }

    fn name<'a>(&'a self, server_id: &'a str) -> &'a str {
        self.names
            .get(server_id)
            .filter(|name| !name.is_empty())
            .map_or(server_id, String::as_str)
    }

    // An empty desktop label represents a complete result without a blocker.
    pub(super) fn node_badge(
        evidence: Option<&Self>,
        server_id: &str,
        lang: Lang,
        mobile: bool,
    ) -> (&'static str, String, bool) {
        let mobile_copy = || &locale_catalog(lang)["mobileMeshRouteEvidence"];
        let summary = |key| leaf(&mobile_copy()["summary"], key);
        let unknown_hint = || words(lang, "nodes", "meshRouteUnknownHint").to_owned();
        let unknown = || {
            (
                if mobile {
                    summary("unknown")
                } else {
                    words(lang, "nodes", "meshRouteUnknown")
                },
                unknown_hint(),
                false,
            )
        };
        let Some(evidence) = evidence else {
            return unknown();
        };
        let report = &evidence.bound.report;
        let complete = report.total_candidate_count == report.snapshot.candidates.len()
            && report.results.len() == report.snapshot.candidates.len()
            && report.unknown_reasons.is_empty();
        if mobile && !complete {
            return unknown();
        }
        let Some((index, candidate)) = report
            .snapshot
            .candidates
            .iter()
            .enumerate()
            .find(|(_, candidate)| candidate.server_id == server_id)
        else {
            return if mobile {
                (
                    summary("absent"),
                    leaf(mobile_copy(), "layerBoundary").into(),
                    false,
                )
            } else if complete {
                Default::default()
            } else {
                unknown()
            };
        };
        let Some(result) = report
            .results
            .get(index)
            .filter(|result| candidate.generated && result.server_id == server_id)
        else {
            return unknown();
        };
        let incomplete = !candidate.unknown_reasons.is_empty()
            || !result.unknown_reasons.is_empty()
            || result.coverage == MeshRouteCoverage::Unknown
            || result.effective.is_none()
            || result.blocked_by.iter().any(|block| !block.confirmed);
        // Keep a positive mobile summary only for complete, bound results.
        // No requested ranges and zero remaining ranges are different states.
        if mobile {
            if incomplete {
                return unknown();
            }
            if result.requested.is_empty() {
                return (
                    summary("noRequested"),
                    leaf(mobile_copy(), "noRequested").into(),
                    false,
                );
            }
            if contains_bootstrap(result) {
                return if result.blocked_by.is_empty() {
                    unknown()
                } else {
                    (summary("bootstrapOverlap"), unknown_hint(), false)
                };
            }
            if result.coverage == MeshRouteCoverage::Full && result.blocked_by.is_empty() {
                return (
                    summary("full"),
                    leaf(&mobile_copy()["coverage"], "full").into(),
                    false,
                );
            }
        } else if contains_bootstrap(result) {
            return unknown();
        }
        let mut cidrs = Vec::new();
        let mut owners = Vec::new();
        for block in result.blocked_by.iter().filter(|block| block.confirmed) {
            if !cidrs.contains(&block.cidr.as_str()) {
                cidrs.push(block.cidr.as_str());
            }
            let owner = evidence.name(&block.server_id);
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
        if cidrs.is_empty() {
            return if !incomplete && result.coverage == MeshRouteCoverage::Full {
                Default::default()
            } else {
                unknown()
            };
        }
        let mut detail = words(lang, "nodes", "meshRouteBlockedHint")
            .replace("{{cidrs}}", &cidrs.join(", "))
            .replace("{{by}}", &owners.join(", "));
        if incomplete {
            detail.push(' ');
            detail.push_str(words(lang, "nodes", "meshRouteIncomplete"));
        }
        let label = if mobile {
            summary(coverage_key(Some(result.coverage)))
        } else {
            words(lang, "nodes", "meshRouteBlocked")
        };
        (label, detail, true)
    }
}

fn project(lang: Lang, evidence: Option<&NodeRouteEvidence>, loading: bool) -> MeshEvidenceModel {
    let copy = &locale_catalog(lang)["mobileMeshRouteEvidence"];
    let text = |key| leaf(copy, key);
    let mesh_copy = &locale_catalog(lang)["settings"]["tun"]["meshEvidence"];
    let mut model = MeshEvidenceModel {
        title: text("title").into(),
        refresh_label: words(lang, "common", "refresh").into(),
        loading,
        ..Default::default()
    };
    let Some(evidence) = evidence.filter(|_| !loading) else {
        model.status = if loading {
            leaf(mesh_copy, "loading")
        } else {
            text("unavailable")
        }
        .into();
        return model;
    };

    let report = &evidence.bound.report;
    let snapshot = &report.snapshot;
    model.matches_saved_configuration = evidence.same_saved_context;
    model.stale = snapshot.snapshot_stale;
    model.status = if model.stale {
        leaf(&copy["scope"], "previous")
    } else if evidence.ready && evidence.same_saved_context {
        leaf(&copy["scope"], "applied")
    } else if evidence.ready {
        leaf(&copy["scope"], "unmatchedConfig")
    } else if snapshot.config_source == MeshRouteConfigSource::Running {
        leaf(&copy["scope"], "pending")
    } else {
        text("unavailable")
    }
    .into();
    let mut notes = Vec::new();
    let mut help = Vec::new();
    if snapshot.config_source == MeshRouteConfigSource::Running {
        help.push(text("layerBoundary"));
        notes.push(leaf(&copy["load"], load_key(snapshot.load_evidence)).into());
    }
    if report.total_candidate_count != snapshot.candidates.len()
        || !report.unknown_reasons.is_empty()
        || report.results.len() != snapshot.candidates.len()
    {
        let mut warning = text("incomplete").to_string();
        for reason in &report.unknown_reasons {
            warning.push('\n');
            warning.push_str(leaf(&copy["reason"], reason_key(*reason)));
        }
        model.incomplete = warning.into();
    } else if evidence.ready && snapshot.candidates.is_empty() {
        notes.push(leaf(&copy["summary"], "empty").into());
    }
    if evidence.ready {
        if let Some(owner) = snapshot.dns_owner_server_id.as_deref() {
            notes
                .push(format!("{} · {}", leaf(mesh_copy, "dnsOwner"), evidence.name(owner)).into());
            help.push(text("singleDns"));
        }
        if !snapshot.preceding_exceptions.is_empty() {
            help.push(text("precedingExceptions"));
        }
    }
    model.scope_help = help.join("\n").into();
    model.scope_notes = ModelRc::new(VecModel::from(notes));
    model.rows = ModelRc::new(VecModel::from(
        snapshot
            .candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                let resolution = report
                    .results
                    .get(index)
                    .filter(|entry| entry.server_id == candidate.server_id);
                project_row(copy, evidence, candidate, resolution, index)
            })
            .collect::<Vec<_>>(),
    ));
    model
}

fn project_row(
    copy: &Value,
    evidence: &NodeRouteEvidence,
    candidate: &MeshRouteCandidate,
    result: Option<&MeshRouteResolution>,
    index: usize,
) -> MeshEvidenceRow {
    let text = |key| leaf(copy, key);
    let bootstrap = result.is_some_and(contains_bootstrap);
    let loaded = evidence.ready && candidate.generated && !bootstrap;
    let status = if !candidate.generated {
        text("notGenerated")
    } else if !loaded {
        leaf(
            &copy["summary"],
            if bootstrap { "unknown" } else { "pending" },
        )
    } else {
        leaf(
            &copy["coverage"],
            coverage_key(result.map(|entry| entry.coverage)),
        )
    };
    let mut sections = Vec::new();
    let mut add = |title: &str, lines: Vec<SharedString>| {
        if !lines.is_empty() {
            sections.push(MeshEvidenceSection {
                title: leaf(copy, title).into(),
                lines: ModelRc::new(VecModel::from(lines)),
            });
        }
    };
    let requested = result.map_or_else(Vec::new, |entry| {
        entry
            .requested
            .iter()
            .map(|range| {
                format!(
                    "{} · {}",
                    range.cidr,
                    leaf(&copy["source"], source_key(range.source))
                )
                .into()
            })
            .collect()
    });
    add(
        "requested",
        if requested.is_empty() {
            vec![text("noRequested").into()]
        } else {
            requested
        },
    );
    let effective = result
        .and_then(|entry| entry.effective.as_ref())
        .filter(|_| !bootstrap && !evidence.bound.report.snapshot.snapshot_stale);
    let ranges = match effective {
        None => vec![text("effectiveUnknown").into()],
        Some(cidrs) if cidrs.is_empty() => vec![text(if loaded {
            "zeroEffective"
        } else {
            "zeroCalculated"
        })
        .into()],
        Some(cidrs) => cidrs.iter().map(|cidr| cidr.as_str().into()).collect(),
    };
    add(
        if loaded {
            "loadedRanges"
        } else {
            "calculatedRanges"
        },
        ranges,
    );
    if let Some(entry) = result {
        let blockers = entry
            .blocked_by
            .iter()
            .map(|block| {
                let label = text(if loaded && block.confirmed {
                    "blockedConfirmed"
                } else {
                    "blockedCandidate"
                });
                format!(
                    "{} · {}",
                    block.cidr,
                    label.replace("{{node}}", evidence.name(&block.server_id))
                )
                .into()
            })
            .collect();
        add("blockedTitle", blockers);
        let mut reasons: Vec<SharedString> = entry
            .unknown_reasons
            .iter()
            .map(|reason| leaf(&copy["reason"], reason_key(*reason)).into())
            .collect();
        reasons.extend(
            entry
                .invalid
                .iter()
                .map(|cidr| format!("{} · {}", text("invalid"), cidr).into()),
        );
        if !entry.excluded_catch_all.is_empty() {
            reasons.push(
                text("catchAllExcluded")
                    .replace("{{cidrs}}", &entry.excluded_catch_all.join(", "))
                    .into(),
            );
        }
        add("uncertainReasons", reasons);
    }
    add(
        "configured",
        candidate
            .configured_cidrs
            .iter()
            .map(|cidr| cidr.as_str().into())
            .collect(),
    );
    add(
        "observed",
        candidate
            .observed_hosts
            .iter()
            .map(|cidr| cidr.as_str().into())
            .collect(),
    );
    MeshEvidenceRow {
        key: format!("{}:{}", candidate.server_id, index).into(),
        server_id: candidate.server_id.as_str().into(),
        title: evidence.name(&candidate.server_id).into(),
        status: status.into(),
        sections: ModelRc::new(VecModel::from(sections)),
    }
}

fn contains_bootstrap(result: &MeshRouteResolution) -> bool {
    result
        .requested
        .iter()
        .any(|cidr| cidr.source == MeshRouteSource::Bootstrap)
}

fn leaf<'a>(copy: &'a Value, key: &str) -> &'a str {
    copy[key].as_str().unwrap_or_default()
}

fn coverage_key(coverage: Option<MeshRouteCoverage>) -> &'static str {
    match coverage {
        Some(MeshRouteCoverage::Full) => "full",
        Some(MeshRouteCoverage::Partial) => "partial",
        Some(MeshRouteCoverage::None) => "none",
        Some(MeshRouteCoverage::Unknown) | None => "unknown",
    }
}

fn load_key(load: MeshRouteLoadEvidence) -> &'static str {
    match load {
        MeshRouteLoadEvidence::StartupReady => "startupReady",
        MeshRouteLoadEvidence::RuntimeCommitted => "runtimeCommitted",
        MeshRouteLoadEvidence::FileWrittenUnacknowledged => "fileWrittenUnacknowledged",
        MeshRouteLoadEvidence::LoadFailed => "loadFailed",
        MeshRouteLoadEvidence::Unknown => "unknown",
    }
}

fn source_key(source: MeshRouteSource) -> &'static str {
    match source {
        MeshRouteSource::Declared => "declared",
        MeshRouteSource::Observed => "observed",
        MeshRouteSource::Retained => "retained",
        MeshRouteSource::Bootstrap => "bootstrap",
        MeshRouteSource::Opaque => "opaque",
    }
}

fn reason_key(reason: MeshRouteUnknownReason) -> &'static str {
    match reason {
        MeshRouteUnknownReason::OpaqueMatchSet => "opaqueMatchSet",
        MeshRouteUnknownReason::EarlierOpaqueMatchSet => "earlierOpaqueMatchSet",
        MeshRouteUnknownReason::InvalidCidr => "invalidCidr",
        MeshRouteUnknownReason::InputLimitExceeded => "inputLimitExceeded",
        MeshRouteUnknownReason::ResourceLimitExceeded => "resourceLimitExceeded",
        MeshRouteUnknownReason::SnapshotStale => "snapshotStale",
        MeshRouteUnknownReason::FileReadFailed => "fileReadFailed",
        MeshRouteUnknownReason::FileParseFailed => "fileParseFailed",
        MeshRouteUnknownReason::FileLoadUnacknowledged => "fileLoadUnacknowledged",
        MeshRouteUnknownReason::RunningArtifactUnavailable => "runningArtifactMissing",
        MeshRouteUnknownReason::GenerationFailed => "generationFailed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_config_engine::builder::endpoint_routes::{
        resolve_mesh_route_snapshot, ForceRouteLeg, MeshRouteSnapshot, SourcedCidr,
    };
    use slint::Model;

    const CONTEXT: ReadContext = ReadContext {
        saved: 3,
        generation: 7,
        started_at: Some(11),
        route_revision: None,
        ready: true,
    };

    fn bound(
        load_evidence: MeshRouteLoadEvidence,
        stale: bool,
        matched: bool,
    ) -> SavedMeshRouteReport {
        let candidate = |id: &str| MeshRouteCandidate {
            server_id: id.into(),
            tag: id.into(),
            leg: ForceRouteLeg::Inline,
            generated: true,
            generation_reason: None,
            engaged_reason: "test".into(),
            configured_cidrs: vec!["192.0.2.0/24".into()],
            observed_hosts: Vec::new(),
            referenced_file: None,
            match_cidrs: Some(vec![SourcedCidr {
                cidr: "192.0.2.0/24".into(),
                source: MeshRouteSource::Declared,
            }]),
            unknown_reasons: Vec::new(),
        };
        let snapshot = MeshRouteSnapshot {
            scope: MeshRouteScope::Applied,
            config_source: MeshRouteConfigSource::Running,
            config_version: Some("running-config".into()),
            run_generation: Some(CONTEXT.generation),
            sampled_at_ms: 17,
            load_evidence,
            snapshot_stale: stale,
            dns_owner_server_id: None,
            preceding_exceptions: Vec::new(),
            candidates: vec![candidate("first"), candidate("later")],
        };
        SavedMeshRouteReport {
            report: resolve_mesh_route_snapshot(snapshot),
            matching_saved_config_version: matched.then(|| "saved-config".into()),
        }
    }

    fn displayed(bound: SavedMeshRouteReport, context: ReadContext) -> MeshEvidenceModel {
        let saved = serde_json::json!({"servers": [{"id": "later", "name": "Saved node name"}]});
        project(
            Lang::EnUS,
            Some(&NodeRouteEvidence::bind(bound, Some(&saved), context)),
            false,
        )
    }

    #[test]
    fn a_pending_report_cannot_delay_or_replace_a_newer_read() {
        let mut view = MeshEvidenceView::default();
        let first = view.next_read(CONTEXT).unwrap();
        view.request_refresh();
        assert!(view.next_read(CONTEXT).is_none());
        let revised = ReadContext {
            route_revision: Some(2),
            ..CONTEXT
        };
        let second = view.next_read(revised).unwrap();
        assert!(first.is_closed());
        let restarted = ReadContext {
            generation: CONTEXT.generation + 1,
            ..revised
        };
        let third = view.next_read(restarted).unwrap();
        assert!(second.is_closed());
        assert!(third.send(None).is_ok());
        let retry = view.next_read(restarted).unwrap();
        assert!(view.next_read(restarted).is_none());
        assert!(!retry.is_closed());
    }

    #[test]
    fn mobile_summary_includes_clear_and_zero_coverage_results() {
        let lang = Lang::EnUS;
        let copy = &locale_catalog(lang)["mobileMeshRouteEvidence"]["summary"];
        let bound = bound(MeshRouteLoadEvidence::RuntimeCommitted, false, true);
        let mut evidence = NodeRouteEvidence::bind(bound, Some(&serde_json::json!({})), CONTEXT);
        let badge =
            |e: &NodeRouteEvidence, id| NodeRouteEvidence::node_badge(Some(e), id, lang, true).0;
        assert_eq!(badge(&evidence, "first"), leaf(copy, "full"));
        assert_eq!(badge(&evidence, "later"), leaf(copy, "none"));
        evidence.bound.report.results[1].requested.clear();
        assert_eq!(badge(&evidence, "later"), leaf(copy, "noRequested"));
        assert_eq!(badge(&evidence, "missing"), leaf(copy, "absent"));
        evidence.bound.report.total_candidate_count += 1;
        assert_eq!(badge(&evidence, "first"), leaf(copy, "unknown"));
    }

    #[test]
    fn applied_route_uses_the_same_saved_context_and_producer_results() {
        let model = displayed(
            bound(MeshRouteLoadEvidence::RuntimeCommitted, false, true),
            CONTEXT,
        );
        let copy = &locale_catalog(Lang::EnUS)["mobileMeshRouteEvidence"];
        assert_eq!(model.status.as_str(), leaf(&copy["scope"], "applied"));
        let later = model.rows.row_data(1).unwrap();
        assert_eq!(later.title.as_str(), "Saved node name");
        assert_eq!(later.status.as_str(), leaf(&copy["coverage"], "none"));
        let loaded = later.sections.row_data(1).unwrap();
        assert_eq!(loaded.title.as_str(), leaf(copy, "loadedRanges"));
        assert_eq!(
            loaded.lines.row_data(0).unwrap().as_str(),
            leaf(copy, "zeroEffective")
        );
    }

    #[test]
    fn node_badge_only_projects_confirmed_ranges_for_its_saved_running_context() {
        let saved = serde_json::json!({"servers": [{"id": "first", "name": "Office VPN"}]});
        let mut report = bound(MeshRouteLoadEvidence::RuntimeCommitted, false, true);
        let overlapping_ranges = &mut report.report.results[1].blocked_by;
        let mut unconfirmed = overlapping_ranges[0].clone();
        unconfirmed.cidr = "198.51.100.0/24".into();
        unconfirmed.confirmed = false;
        overlapping_ranges.push(unconfirmed);
        let view = MeshEvidenceView {
            requested: Some(CONTEXT),
            evidence: Some(NodeRouteEvidence::bind(report, Some(&saved), CONTEXT)),
            ..Default::default()
        };
        let lang = Lang::EnUS;
        let evidence = view.node_evidence(CONTEXT.saved, "saved-config", Some(CONTEXT.generation));
        let (label, detail, blocked) =
            NodeRouteEvidence::node_badge(evidence, "later", lang, false);
        assert_eq!(label, words(lang, "nodes", "meshRouteBlocked"));
        assert!(blocked && detail.contains("192.0.2.0/24") && detail.contains("Office VPN"));
        assert!(detail.ends_with(words(lang, "nodes", "meshRouteIncomplete")));
        assert!(!detail.contains("198.51.100.0/24"));
        assert_eq!(
            NodeRouteEvidence::node_badge(evidence, "first", lang, false),
            ("", String::new(), false)
        );
        for evidence in [
            view.node_evidence(CONTEXT.saved, "other-config", Some(CONTEXT.generation)),
            view.node_evidence(CONTEXT.saved + 1, "saved-config", Some(CONTEXT.generation)),
            view.node_evidence(CONTEXT.saved, "saved-config", Some(CONTEXT.generation + 1)),
        ] {
            let (label, _, blocked) = NodeRouteEvidence::node_badge(evidence, "later", lang, false);
            assert_eq!(label, words(lang, "nodes", "meshRouteUnknown"));
            assert!(!blocked);
        }
    }

    #[test]
    fn running_receipt_for_different_saved_context_is_reference_only() {
        let model = displayed(
            bound(MeshRouteLoadEvidence::RuntimeCommitted, false, false),
            CONTEXT,
        );
        let copy = &locale_catalog(Lang::EnUS)["mobileMeshRouteEvidence"];
        assert_eq!(
            model.status.as_str(),
            leaf(&copy["scope"], "unmatchedConfig")
        );
        let later = model.rows.row_data(1).unwrap();
        assert_eq!(later.title.as_str(), "later");
    }

    #[test]
    fn stale_generation_and_absent_receipt_do_not_claim_zero_ranges() {
        let copy = &locale_catalog(Lang::EnUS)["mobileMeshRouteEvidence"];
        for (load, stale, generation) in [
            (
                MeshRouteLoadEvidence::RuntimeCommitted,
                true,
                CONTEXT.generation,
            ),
            (
                MeshRouteLoadEvidence::RuntimeCommitted,
                false,
                CONTEXT.generation + 1,
            ),
            (
                MeshRouteLoadEvidence::FileWrittenUnacknowledged,
                false,
                CONTEXT.generation,
            ),
        ] {
            let model = displayed(
                bound(load, stale, false),
                ReadContext {
                    generation,
                    ..CONTEXT
                },
            );
            let row = model.rows.row_data(1).unwrap();
            assert_eq!(row.status.as_str(), leaf(&copy["summary"], "pending"));
            let ranges = row.sections.row_data(1).unwrap();
            assert_eq!(ranges.title.as_str(), leaf(copy, "calculatedRanges"));
            assert_ne!(
                ranges.lines.row_data(0).unwrap().as_str(),
                leaf(copy, "zeroEffective")
            );
        }
    }
}
