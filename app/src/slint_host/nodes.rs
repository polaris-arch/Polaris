//! A viewport keeps only the display-safe catalog and the checked measurement
//! projection for the matching config publication and running generation.
mod invalid;
mod list;
pub(super) use list::NodeListSort;
pub(super) mod measurement;
mod tailnet;

use super::{
    actions,
    catalog::{SlintSavedNode, SlintSavedNodes},
    locale_catalog,
    mesh_evidence::{MeshEvidenceView, NodeRouteEvidence},
    node_presentation::node_flag,
    services::Services,
    view::Owner,
    words,
};
use crate::{
    commands::config::{config_version, overlay_runtime_staged_settings, project_unlocked_ui_view},
    i18n::Lang,
    runtime::{
        measurement_ledger::display::native::{Measurement, MeasurementSnapshot, NodeMeasurements},
        view_preferences::{compare_nodes, NodeSort},
        AppRuntime,
    },
};
use polaris_config_engine::{
    builder::InvalidNode,
    user_config::{
        auto_select::AutoSelectTarget,
        dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID},
    },
};
use polaris_slint_desktop_surface::{
    binding::publish_home_controls, pages::PageIntent, ApplicationPage, Dashboard,
    HomeNodeControls, NodeListLabels, NodeRowView, NodeScope, PageStatus, RoutingChoices,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

/// A scope request refreshes the entire view. Let the editor that received the
/// save result finish before that refresh borrows the editor again.
pub(super) fn reveal_added_scope(ui: &Dashboard, scope: String, feedback: Option<String>) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_page() != ApplicationPage::Nodes
            || ui.get_privacy_covered()
            || ui.get_subscription_editor_open()
            || ui.get_node_editor_model().open
        {
            return;
        }
        ui.invoke_node_scope_requested(scope.into());
        if let Some(message) = feedback {
            ui.set_action_feedback(message.into());
        }
    });
}

pub(super) struct NodeSelection<'a> {
    pub status: &'a crate::runtime::proxy::ProxyStatus,
    pub allowed: bool,
    pub pending: Option<Arc<HashSet<String>>>,
    pub measuring: &'a [String],
}

#[derive(Default)]
pub(super) struct NodeView {
    catalog: Option<SlintSavedNodes>,
    effective_catalog: Option<SlintSavedNodes>,
    scope: String,
    locate_requested: bool,
    search: String,
    // Reuse matches across measurement updates, never the addresses themselves.
    address_hits: Option<HashSet<String>>,
    protocol_filter: String,
    home_picker: HomePicker,
    block_in_direct: bool,
    saved_special_exit: Option<&'static str>,
    list_sort: NodeListSort,
    sort: NodeSort,
    version: String,
    pub(super) revision: u64,
    generation: Option<u64>,
    confirmed: Option<String>,
    ios_epoch: Option<String>,
    ios_read_only: bool,
    ios_pool: bool,
    selectable: bool,
    pending_selection: Option<Arc<HashSet<String>>>,
    auto_choices: HashMap<String, AutoSelectTarget>,
    confirmed_auto: BTreeMap<AutoSelectTarget, String>,
    auto_checked_at: Option<Instant>,
    failed_subscriptions: HashMap<String, Value>,
    current_latency_expires_at: Option<u64>,
    measuring: bool,
    pub(super) starting_current_test: bool,
    measuring_sort_latency: Option<u32>,
    awaiting_snapshot: Vec<String>,
    stoppable: Option<String>,
    all_measurable: Vec<String>,
    group_measurable: Vec<String>,
    read: Option<JoinHandle<()>>,
    snapshots: Option<
        tokio::sync::oneshot::Receiver<Result<MeasurementSnapshot, actions::PageActionError>>,
    >,
    display: Option<MeasurementSnapshot>,
    refresh_at: Option<Instant>,
    dirty: bool,
    tailnet_badges: tailnet::TailnetBadges,
    invalid_nodes: Option<Arc<[InvalidNode]>>,
    tunnel_health: Option<&'static str>,
}

#[derive(Default)]
struct HomePicker {
    query: String,
    address_hits: Option<HashSet<String>>,
    open_groups: HashMap<String, bool>,
    locate_on_open: bool,
    measurable: Vec<String>,
}

impl HomePicker {
    fn toolbar_visible(node_count: usize, mobile: bool) -> bool {
        mobile || node_count >= 8
    }

    fn matching(&self, query: &str, node: &SlintSavedNode) -> bool {
        query.is_empty()
            || node.name.to_lowercase().contains(query)
            || node.protocol.to_ascii_lowercase().contains(query)
            || self
                .address_hits
                .as_ref()
                .is_some_and(|ids| ids.contains(&node.id))
    }

    fn group_open(&mut self, id: &str, contains_current: bool, searching: bool) -> bool {
        let open = self
            .open_groups
            .entry(id.to_owned())
            .or_insert(contains_current);
        // The first running snapshot can arrive after we built the group headers.
        if self.locate_on_open && contains_current {
            *open = true;
        }
        searching || *open
    }

    fn take_reveal(&mut self, rows: &[NodeRowView]) -> Option<usize> {
        if !self.locate_on_open {
            return None;
        }
        // Scope IDs can also be literal server IDs. Use the real row's selection.
        let index = rows
            .iter()
            .position(|row| row.selection_already_current && !row.auto_choice)?;
        self.locate_on_open = false;
        Some(index)
    }
}

fn special_exit_label(id: &str, lang: Lang) -> Option<&'static str> {
    let key = match id {
        DIRECT_SERVER_ID => "targetDirect",
        BLOCK_SERVER_ID => "targetBlock",
        _ => return None,
    };
    Some(words(lang, "rules", key))
}

pub(super) struct AutoScopeRequest {
    target: AutoSelectTarget,
    revision: u64,
    config_version: String,
}

pub(super) async fn select_auto_scope(
    runtime: &AppRuntime,
    request: AutoScopeRequest,
    lang: Lang,
) -> Result<&'static str, &'static str> {
    let current = project_unlocked_ui_view(|| {
        let saved = runtime
            .config()
            .with_current(|config| {
                runtime.config().saved_revision() == request.revision
                    && config_version(config) == request.config_version
                    && config["autoSelectEnabled"].as_bool() == Some(true)
            })
            .unwrap_or(false);
        Ok::<_, ()>(saved.then_some(()))
    });
    if current != Ok(Some(())) {
        return Err(words(lang, "autoSelect", "loadFailed"));
    }
    actions::select_auto_scope(runtime, request.target, lang).await
}

pub(super) fn set_auto_scope_busy(ui: &Dashboard, busy: bool) {
    let mut controls = ui.get_home_node_controls();
    controls.auto_selection_busy = busy;
    ui.set_home_node_controls(controls);
}

impl NodeView {
    fn cancel_measurement_read(&mut self) {
        if let Some(task) = self.read.take() {
            task.abort();
        }
        self.snapshots = None;
        self.refresh_at = None;
    }

    pub(super) fn release(&mut self) {
        self.cancel_measurement_read();
        self.measuring_sort_latency = None;
        self.dirty |= !self.awaiting_snapshot.is_empty();
        self.awaiting_snapshot = Vec::new();
        self.tailnet_badges.clear();
        self.address_hits = None;
        self.home_picker.address_hits = None;
        self.dirty |= self.pending_selection.take().is_some();
    }

    pub(super) fn auto_scope_request(
        &self,
        ui: &Dashboard,
        runtime: &AppRuntime,
        page: ApplicationPage,
        id: &str,
    ) -> Option<AutoScopeRequest> {
        if ui.get_privacy_covered()
            || ui.get_home_node_controls().auto_selection_busy
            || !self.selectable
            || runtime.config().saved_revision() != self.revision
        {
            return None;
        }
        match page {
            ApplicationPage::Home if ui.get_home_context_active() && ui.get_home_picker_open() => {}
            ApplicationPage::Nodes
                if ui.get_page() == page
                    && ui.get_node_status() == PageStatus::Ready
                    && ui.get_node_select_enabled()
                    && !ui.get_node_identity_conflicted()
                    && !ui.get_node_batch().active
                    && !ui.get_node_editor_model().open
                    && !ui.get_subscription_editor_open()
                    && !ui.get_mesh_editor_open()
                    && !ui.get_taildrop_open()
                    && ui
                        .get_node_auto_choices()
                        .iter()
                        .any(|choice| choice.id.as_str() == id) => {}
            _ => return None,
        }
        Some(AutoScopeRequest {
            target: self.auto_choices.get(id)?.clone(),
            revision: self.revision,
            config_version: self.version.clone(),
        })
    }

    fn measurement_pool_block(&self) -> Option<(&'static str, &'static str)> {
        if !self.ios_read_only || self.ios_pool {
            self.display
                .is_none()
                .then_some(("measurement", "unavailable"))
        } else if self.ios_epoch.is_none() {
            Some(("prerequisite", "readyUnknown"))
        } else if self.confirmed.is_some() {
            Some(("nodes", "speedTestOnlyActive"))
        } else {
            Some(("home", "nativeReconnectRequired"))
        }
    }

    pub(super) fn measurement_scope(
        &self,
        intent: &PageIntent,
        ui: &Dashboard,
    ) -> Option<Vec<String>> {
        if self.measuring || self.stoppable.is_some() {
            return None;
        }
        let observed_current =
            self.ios_epoch.is_some() && matches!(intent, PageIntent::MeasureCurrentNode(_));
        if !observed_current && self.measurement_pool_block().is_some() {
            return None;
        }
        match intent {
            PageIntent::MeasureCurrentNode(id)
                if !id.is_empty()
                    && ui.get_home_context_active()
                    && ui.get_home_node_controls().current_measurable_id.as_str() == id =>
            {
                Some(vec![id.clone()])
            }
            PageIntent::MeasureNode(id)
                if !id.is_empty()
                    && ui
                        .get_node_measurable_ids()
                        .iter()
                        .any(|value| value.as_str() == id) =>
            {
                Some(vec![id.clone()])
            }
            PageIntent::MeasureSelectedNodes(ids) if !ids.is_empty() => {
                let visible = super::node_editor::measurement_ids(ui, ids);
                (visible.len() == ids.len()).then_some(visible)
            }
            PageIntent::MeasureVisibleNodes(ids)
                if !ids.is_empty()
                    && ui.get_page() == ApplicationPage::Nodes
                    && !ui.get_node_identity_conflicted() =>
            {
                let visible = super::node_editor::measurement_ids(ui, ids);
                (visible.len() == ids.len()).then_some(visible)
            }
            PageIntent::MeasureNodeGroup(scope)
                if *scope == self.scope && !self.group_measurable.is_empty() =>
            {
                Some(self.group_measurable.clone())
            }
            // Only the desktop picker has a filtered test button. On iOS a picker
            // may have opened after the home action while VPN consent was pending.
            PageIntent::MeasureAllNodes
                if cfg!(desktop) && ui.get_home_context_active() && ui.get_home_picker_open() =>
            {
                (!self.home_picker.measurable.is_empty())
                    .then(|| self.home_picker.measurable.clone())
            }
            PageIntent::MeasureAllNodes if !self.all_measurable.is_empty() => {
                Some(self.all_measurable.clone())
            }
            _ => None,
        }
    }

    #[cfg(target_os = "ios")]
    pub(super) fn observed_speed_test(
        &self,
        intent: &PageIntent,
    ) -> Option<crate::commands::speedtest::ObservedSpeedTest> {
        if matches!(intent, PageIntent::CheckNetwork) {
            return None;
        }
        Some(crate::commands::speedtest::ObservedSpeedTest {
            generation: self.generation?,
            epoch: self.ios_epoch.clone()?,
            current_only: matches!(intent, PageIntent::MeasureCurrentNode(_)),
        })
    }

    pub(super) fn begin_measurement(&mut self, requested: &[String]) {
        self.measuring = true;
        // A periodic read can see a new sample before even the first busy frame.
        self.measuring_sort_latency = match requested {
            [id] => {
                let current = self.confirmed.as_ref() == Some(id);
                let value = self.display.as_ref().and_then(|d| d.rows.get(id));
                fresh_latency_ms(
                    value.map(|row| row_reading(row, current)),
                    crate::runtime::subscription_scheduler::now_ms(),
                )
            }
            _ => None,
        };
        self.awaiting_snapshot = Vec::new();
        self.dirty = true;
    }

    pub(super) fn finish_measurement(&mut self, requested: Vec<String>) {
        self.measuring = false;
        self.starting_current_test = false;
        // Discard any read started before the terminal event. Keep the affected
        // labels in progress until the ledger answers, even if its value is unchanged.
        self.cancel_measurement_read();
        self.awaiting_snapshot = requested;
        self.dirty = true;
    }

    fn receive_measurements(&mut self, next: Option<MeasurementSnapshot>) {
        self.dirty |= !self.awaiting_snapshot.is_empty() || self.display != next;
        self.awaiting_snapshot = Vec::new();
        self.display = next;
    }

    pub(super) fn locate_current(&mut self) {
        self.locate_requested = true;
        self.set_search(String::new());
        self.protocol_filter.clear();
    }

    pub(super) fn set_search(&mut self, text: String) {
        self.search = text;
        self.address_hits = None;
        self.dirty = true;
    }

    pub(super) fn open_home_picker(&mut self) {
        self.home_picker = HomePicker {
            locate_on_open: true,
            ..Default::default()
        };
        self.dirty = true;
    }

    pub(super) fn search_home_picker(&mut self, query: &str) {
        if !query.trim().is_empty() {
            self.home_picker.locate_on_open = false;
        }
        self.home_picker.query = query.to_owned();
        self.home_picker.address_hits = None;
        self.dirty = true;
    }

    pub(super) fn toggle_home_picker_group(&mut self, id: &str) {
        if self.home_picker.query.trim().is_empty() {
            if let Some(open) = self.home_picker.open_groups.get_mut(id) {
                *open = !*open;
                self.home_picker.locate_on_open = false;
                self.dirty = true;
            }
        }
    }

    pub(super) fn selection_name(&self, id: &str, lang: Lang) -> String {
        if let Some(label) = special_exit_label(id, lang) {
            return label.to_owned();
        }
        self.catalog
            .as_ref()
            .and_then(|catalog| catalog.nodes.iter().find(|node| node.id == id))
            .map(|node| node.name.clone())
            .unwrap_or_default()
    }

    pub(super) fn set_scope(&mut self, scope: String) {
        self.scope = scope;
        self.dirty = true;
    }

    pub(super) fn refresh_subscription_failures(&mut self, services: &Services) {
        let failures = services.subscription_failures();
        if self.failed_subscriptions != failures {
            self.failed_subscriptions = failures;
            self.dirty = true;
        }
    }

    pub(super) fn set_protocol_filter(&mut self, protocol: String) {
        self.protocol_filter = protocol.to_ascii_lowercase();
        self.dirty = true;
    }

    pub(super) fn set_list_sort(&mut self, sort: NodeListSort) {
        // Desktop latency uses the Home/tray preference. Keep the toolbar's
        // previous local order when the shared preference later turns off.
        #[cfg(desktop)]
        if sort == NodeListSort::Latency {
            return;
        }
        self.list_sort = sort;
        self.dirty = true;
    }

    fn page_sort(&self) -> NodeListSort {
        #[cfg(desktop)]
        if self.sort == NodeSort::Latency {
            return NodeListSort::Latency;
        }
        self.list_sort
    }

    pub(super) fn change_sort(
        &mut self,
        runtime: &AppRuntime,
        by_latency: bool,
    ) -> Result<(), String> {
        let sort = if by_latency {
            NodeSort::Latency
        } else {
            NodeSort::Name
        };
        runtime.view_preferences.set_node_sort(sort)?;
        self.sort = runtime.view_preferences.node_sort();
        self.dirty = true;
        Ok(())
    }

    pub(super) fn invalidate_catalog(&mut self) {
        self.catalog = None;
        self.effective_catalog = None;
    }

    pub(super) fn show_catalog(&mut self, runtime: &AppRuntime) {
        self.dirty = true;
        // Only reuse the saved projection. Reading a draft can temporarily
        // fail during a privacy transition, so retry it when the page returns.
        if self.catalog.is_some()
            && self.effective_catalog.is_none()
            && !runtime.config().has_staged_pending()
        {
            return;
        }
        self.address_hits = None;
        self.home_picker.address_hits = None;
        let previous = self.version.clone();
        self.catalog = runtime
            .config()
            .with_current(|saved| {
                self.revision = runtime.config().saved_revision();
                self.version = config_version(saved);
                self.block_in_direct = saved["proxyMode"].as_str() == Some("direct");
                self.saved_special_exit = (saved["selectionIntent"]["mode"].as_str()
                    != Some("auto"))
                .then(|| saved["selectedServerId"].as_str())
                .flatten()
                .and_then(|id| match id {
                    DIRECT_SERVER_ID => Some(DIRECT_SERVER_ID),
                    BLOCK_SERVER_ID => Some(BLOCK_SERVER_ID),
                    _ => None,
                });
                self.tailnet_badges.bind_saved(saved);
                SlintSavedNodes::project(saved)
            })
            .ok()
            .flatten();
        if self.catalog.is_none() || previous != self.version {
            self.confirmed_auto.clear();
            self.auto_checked_at = None;
            self.release();
            self.display = None;
        }
        self.effective_catalog = self.catalog.as_ref().and_then(|saved| {
            if runtime.config().staged_node_mask().node_ids.is_empty() {
                return None;
            }
            let (mut effective, revision) = runtime.config().published_config()?;
            if revision != self.revision || config_version(&effective) != self.version {
                return None;
            }
            overlay_runtime_staged_settings(runtime, &mut effective).ok()?;
            SlintSavedNodes::project(&effective).filter(|effective| effective != saved)
        });
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &tokio::runtime::Handle,
        lang: Lang,
        selection: NodeSelection<'_>,
        (mesh_evidence, mesh_evidence_changed): (&MeshEvidenceView, bool),
    ) {
        let status = selection.status;
        self.dirty |= mesh_evidence_changed;
        let runtime = super::view::runtime(owner);
        let invalid_nodes = runtime
            .proxy()
            .invalid_nodes_for_generation(status.main_generation);
        if self.invalid_nodes != invalid_nodes {
            self.invalid_nodes = invalid_nodes;
            self.dirty = true;
        }
        let observes_tunnel_health = (ui.get_page() == ApplicationPage::Home
            && ui.get_home_context_active())
            || (ui.get_page() == ApplicationPage::Nodes && self.scope == "mesh");
        let tunnel_health = (observes_tunnel_health && status.running)
            .then(|| {
                runtime
                    .proxy()
                    .home_mesh_tunnel_health(status.main_generation)
            })
            .flatten()
            .map(|key| words(lang, "home", key));
        if self.tunnel_health != tunnel_health {
            self.tunnel_health = tunnel_health;
            self.dirty = true;
        }
        let stoppable = crate::commands::speedtest::stoppable_speed_test();
        if stoppable != self.stoppable {
            self.stoppable = stoppable;
            self.dirty = true;
        }
        let sort = super::view::runtime(owner).view_preferences.node_sort();
        if sort != self.sort {
            self.sort = sort;
            self.dirty = true;
        }
        let ready = !status.starting && !status.lifecycle_busy;
        #[cfg(desktop)]
        let actual = (ready && status.running)
            .then(|| {
                runtime
                    .proxy()
                    .published_native_home_exit(status.main_generation)
            })
            .flatten();
        #[cfg(desktop)]
        let actual = {
            let warning = actual
                .as_ref()
                .filter(|_| {
                    ui.get_page() == ApplicationPage::Home
                        && ui.get_home_context_active()
                        && !ui.get_node_identity_conflicted()
                })
                .and_then(|sample| {
                    runtime
                        .proxy()
                        .desktop_home_ts_exit_warning(status.main_generation, sample)
                });
            super::mesh::MeshView::publish_ts_exit_warning(ui, &runtime, warning);
            actual.map(|(id, _)| id)
        };
        #[cfg(mobile)]
        let actual = (ready && status.running)
            .then(|| status.actual_server_id.clone())
            .flatten();
        #[cfg(target_os = "ios")]
        let (actual, ios_epoch, ios_pool) = if !status.running && ready {
            match super::view::runtime(owner)
                .proxy()
                .ios_measurement_status(status.main_generation)
            {
                Some(proof) => (proof.server_id, Some(proof.epoch), proof.pool),
                None => (None, None, false),
            }
        } else {
            (actual, None, false)
        };
        #[cfg(not(target_os = "ios"))]
        let (ios_epoch, ios_pool): (Option<String>, bool) = (None, false);
        let generation = (status.running || ios_epoch.is_some()).then_some(status.main_generation);
        let selectable = selection.allowed && ios_epoch.is_none();
        let ios_read_only = cfg!(target_os = "ios") && !status.running && ready && !selectable;
        if self.ios_read_only != ios_read_only || self.ios_pool != ios_pool {
            self.ios_read_only = ios_read_only;
            self.ios_pool = ios_pool;
            self.dirty = true;
        }
        if self.selectable != selectable {
            self.selectable = selectable;
            self.dirty = true;
        }
        if generation != self.generation || ios_epoch != self.ios_epoch {
            self.confirmed_auto.clear();
            self.auto_checked_at = None;
            self.ios_epoch = ios_epoch;
            self.release();
            self.display = None;
            self.generation = generation;
            self.dirty = true;
        }
        if actual != self.confirmed {
            self.confirmed = actual;
            self.dirty = true;
        }
        if self.pending_selection != selection.pending {
            self.pending_selection = selection.pending;
            self.dirty = true;
        }
        if self.read.as_ref().is_some_and(|task| task.is_finished()) {
            self.read = None;
            let next = self
                .snapshots
                .take()
                .and_then(|mut rx| rx.try_recv().ok())
                .and_then(Result::ok)
                .filter(|snapshot| {
                    snapshot.config_version == self.version
                        && snapshot.generation == self.generation
                        && snapshot.ios_epoch == self.ios_epoch
                });
            self.receive_measurements(next);
        }
        if self.read.is_none() && self.refresh_at.is_none_or(|at| Instant::now() >= at) {
            let (send, result) = tokio::sync::oneshot::channel();
            self.snapshots = Some(result);
            let reader = owner.clone();
            self.read = Some(executor.spawn(async move {
                let _ = send.send(actions::read_measurements(reader).await);
            }));
            self.refresh_at = Some(Instant::now() + Duration::from_secs(5));
        }
        if (ui.get_home_picker_open() || ui.get_page() == ApplicationPage::Nodes)
            && ready
            && status.running
            && self
                .catalog
                .as_ref()
                .is_some_and(|catalog| catalog.auto.enabled)
            && self
                .auto_checked_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.auto_checked_at = Some(Instant::now());
            let snapshot = super::view::runtime(owner)
                .proxy()
                .native_auto_cached_status();
            let confirmed = if snapshot.generation == status.main_generation {
                snapshot
                    .native_auto_groups
                    .into_iter()
                    .filter(|group| group.confirmed)
                    .filter_map(|group| Some((group.target, group.actual_server_id?)))
                    .collect()
            } else {
                BTreeMap::new()
            };
            if confirmed != self.confirmed_auto {
                self.confirmed_auto = confirmed;
                self.dirty = true;
            }
        }
        let now = crate::runtime::subscription_scheduler::now_ms();
        if self
            .current_latency_expires_at
            .is_some_and(|expires_at| expires_at <= now)
        {
            self.dirty = true;
        }
        self.dirty |= self.tailnet_badges.refresh(
            ui,
            owner,
            executor,
            &super::view::runtime(owner),
            status,
            self.revision,
        );
        if self.dirty {
            self.publish(ui, &runtime, lang, mesh_evidence, selection.measuring);
            self.dirty = false;
        }
    }

    fn matching_addresses(
        &self,
        runtime: &AppRuntime,
        query: &str,
        include_staged: bool,
    ) -> Option<HashSet<String>> {
        // Addresses stay inside this unlocked Rust read. Only matching IDs
        // reach the list projection, including when an address is staged.
        let read = || {
            if include_staged && !runtime.config().staged_node_mask().node_ids.is_empty() {
                let (mut effective, revision) = runtime.config().published_config()?;
                if revision != self.revision || config_version(&effective) != self.version {
                    return None;
                }
                overlay_runtime_staged_settings(runtime, &mut effective).ok()?;
                return Some(address_matches(&effective, query));
            }
            runtime
                .config()
                .with_current(|saved| {
                    (config_version(saved) == self.version).then(|| address_matches(saved, query))
                })
                .ok()
                .flatten()
        };
        project_unlocked_ui_view(|| Ok::<_, ()>(read()))
            .ok()
            .flatten()
    }

    fn publish(
        &mut self,
        ui: &Dashboard,
        runtime: &AppRuntime,
        lang: Lang,
        mesh_evidence: &MeshEvidenceView,
        measuring: &[String],
    ) {
        self.current_latency_expires_at = None;
        let catalog = locale_catalog(lang);
        let locate = std::mem::take(&mut self.locate_requested);
        ui.set_node_search(self.search.as_str().into());
        let (previous, next) = if cfg!(mobile) {
            ("mobileGroupsPrevious", "mobileGroupsNext")
        } else {
            ("previousSubscriptions", "nextSubscriptions")
        };
        let list_labels = NodeListLabels {
            previous_groups: words(lang, "nodes", previous).into(),
            next_groups: words(lang, "nodes", next).into(),
            close_search: words(lang, "common", "closeSearch").into(),
            empty_search_hint: words(lang, "connections", "emptySearchHint").into(),
            locate: words(lang, "nodes", "locate").into(),
            locate_hint: words(lang, "nodes", "locateCurrentHint").into(),
            sort: words(lang, "nodes", "sortBy").into(),
            sort_action: words(lang, "mobileConnections", "sort").into(),
            speed_group: catalog["nodes"]["speedScope"]["group"]
                .as_str()
                .unwrap_or_default()
                .into(),
            speed_all: words(lang, "common", "all").into(),
            speed_group_action: catalog["nodes"]["speedScope"]["groupAction"]
                .as_str()
                .unwrap_or_default()
                .into(),
            speed_visible_hint: words(lang, "nodes", "testVisibleHint").into(),
            speed_stop: words(lang, "common", "stop").into(),
            protocol: words(lang, "nodes", "mobileProtocolFilter").into(),
            view: catalog["nodes"]["view"]["aria"]
                .as_str()
                .unwrap_or_default()
                .into(),
            cards: catalog["appPolicy"]["view"]["cards"]
                .as_str()
                .unwrap_or_default()
                .into(),
            list: catalog["appPolicy"]["view"]["list"]
                .as_str()
                .unwrap_or_default()
                .into(),
            ..Default::default()
        };
        #[cfg(desktop)]
        let list_labels = NodeListLabels {
            desktop_copy_link: words(lang, "nodes", "copyLink").into(),
            desktop_duplicate: words(lang, "nodes", "clone").into(),
            desktop_edit: words(lang, "common", "edit").into(),
            desktop_measure: words(lang, "nodes", "speedTest").into(),
            desktop_current: words(lang, "nodes", "useCurrent").into(),
            ..list_labels
        };
        ui.set_node_list_labels(list_labels);
        let Some(saved) = self.catalog.as_ref() else {
            ui.set_node_status(PageStatus::Unavailable);
            ui.set_node_rows(ModelRc::default());
            ui.set_node_has_route_badges(false);
            ui.set_node_scopes(ModelRc::default());
            ui.set_node_has_subscriptions(false);
            ui.set_node_auto_choices(ModelRc::default());
            ui.set_node_locate_id(SharedString::default());
            ui.set_node_measurable_ids(ModelRc::default());
            ui.set_node_measure_enabled(false);
            ui.set_node_list_sort_options(RoutingChoices::default());
            ui.set_node_protocol_options(RoutingChoices::default());
            ui.set_node_list_sort(0);
            ui.set_node_protocol_filter(0);
            self.auto_choices.clear();
            publish_home_controls(
                ui,
                HomeNodeControls {
                    auto_selection_busy: ui.get_home_node_controls().auto_selection_busy,
                    all_measurement_notice: words(lang, "measurement", "unavailable").into(),
                    group_measurement_notice: words(lang, "measurement", "unavailable").into(),
                    ..Default::default()
                },
            );
            return;
        };
        let scope_labels = &locale_catalog(lang)["autoSelect"]["scopeLabels"];
        ui.set_node_has_subscriptions(!saved.subscriptions.is_empty());
        let local = scope_labels["manual"].as_str().unwrap_or_default();
        let mesh = scope_labels["mesh"].as_str().unwrap_or_default();
        let subscriptions: HashMap<_, _> = saved
            .subscriptions
            .iter()
            .enumerate()
            .map(|(index, s)| (s.id.as_str(), index + 2))
            .collect();
        let group_names = [local, mesh]
            .into_iter()
            .chain(saved.subscriptions.iter().map(|s| s.name.as_str()))
            .collect::<Vec<_>>();
        let mut picker_groups = vec![Vec::new(); group_names.len()];
        let mut scopes = vec![
            NodeScope {
                id: "all".into(),
                label: words(lang, "common", "all").into(),
                ..Default::default()
            },
            NodeScope {
                id: "manual".into(),
                label: local.into(),
                ..Default::default()
            },
            NodeScope {
                id: "mesh".into(),
                label: mesh.into(),
                ..Default::default()
            },
        ];
        scopes.extend(saved.subscriptions.iter().map(|s| {
            let mut scope = NodeScope {
                id: format!("sub:{}", s.id).into(),
                label: s.name.as_str().into(),
                ..Default::default()
            };
            if let Some(frame) = self.failed_subscriptions.get(&s.id) {
                scope.failure = words(lang, "nodes", "subUpdateFailed").into();
                scope.failure_short = words(lang, "nodes", "subUpdateFailedShort").into();
                scope.failure_detail = super::subscriptions::failure_detail(lang, frame).into();
            }
            scope
        }));
        let search = self.search.trim().to_lowercase();
        if !search.is_empty()
            && ui.get_page() == ApplicationPage::Nodes
            && self.address_hits.is_none()
        {
            self.address_hits = self.matching_addresses(runtime, &search, true);
        }
        let picker_open = ui.get_home_picker_open() && ui.get_home_context_active();
        if !picker_open {
            self.home_picker = HomePicker::default();
        }
        let picker_toolbar = HomePicker::toolbar_visible(saved.nodes.len(), cfg!(mobile));
        if !picker_toolbar {
            self.home_picker.query.clear();
            self.home_picker.address_hits = None;
        }
        let picker_query = self.home_picker.query.trim().to_lowercase();
        let picker_searching = !picker_query.is_empty();
        if picker_searching && self.home_picker.address_hits.is_none() {
            self.home_picker.address_hits =
                self.matching_addresses(runtime, &picker_query, cfg!(mobile));
        }
        let invalid_by_id = self
            .invalid_nodes
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|entry| (entry.id.as_str(), entry.reason))
            .collect::<HashMap<_, _>>();
        let membership = |node: &SlintSavedNode| {
            let sub = node.subscription_id.as_deref().filter(|id| !id.is_empty());
            match sub.and_then(|id| subscriptions.get_key_value(id)) {
                Some((id, index)) => (Some(*id), *index),
                None => (None, usize::from(node.endpoint)),
            }
        };
        // Locate in the effective catalog. A staged removal must not redirect
        // to a different node, even one with the same display name.
        let current_id = if self.generation.is_some() {
            self.confirmed.as_deref()
        } else if self.selectable {
            saved.saved_exit_id.as_deref()
        } else {
            None
        };
        let target = current_id.and_then(|id| {
            self.effective_catalog
                .as_ref()
                .unwrap_or(saved)
                .nodes
                .iter()
                .find(|node| node.id == id)
        });
        let previous_locate = ui.get_node_locate_id();
        let next_scope = list::display_scope(
            &self.scope,
            &scopes,
            // Scope zero is All. Group names and scopes follow the same order.
            target.map(|node| {
                (
                    scopes[1 + membership(node).1].id.as_str(),
                    previous_locate.as_str() != node.id,
                )
            }),
            saved.auto.enabled && saved.auto.selected.is_some(),
            locate,
        );
        if next_scope != self.scope {
            self.scope = next_scope.to_owned();
        }
        ui.set_node_locate_id(
            target
                .map(|node| node.id.as_str())
                .unwrap_or_default()
                .into(),
        );
        let in_scope = |sub, group| {
            (self.scope != "manual" || group == 0)
                && (self.scope != "mesh" || group == 1)
                && self
                    .scope
                    .strip_prefix("sub:")
                    .is_none_or(|id| Some(id) == sub)
        };
        let matches_filters = |node: &SlintSavedNode, source: &str| {
            list::matches(
                &search,
                &self.protocol_filter,
                &node.name,
                &node.protocol,
                (self.scope == "all").then_some(source),
                self.address_hits
                    .as_ref()
                    .is_some_and(|ids| ids.contains(&node.id)),
            )
        };
        let effective_by_id = self.effective_catalog.as_ref().map(|catalog| {
            catalog
                .nodes
                .iter()
                .map(|node| (node.id.as_str(), node))
                .collect::<HashMap<_, _>>()
        });
        let node_page = ui.get_page() == ApplicationPage::Nodes;
        // Home shares the catalog and measurements, but its picker has its own rows.
        let route_evidence = node_page
            .then(|| mesh_evidence.node_evidence(self.revision, &self.version, self.generation))
            .flatten();
        let staged = route_evidence.map(|_| runtime.config().staged_node_mask());
        let mut visible = Vec::new();
        let mut group_counts = vec![0usize; group_names.len()];
        let mut protocols = BTreeSet::new();
        let mut active_group_has_nodes = false;
        let mut page_auto_choices = Vec::new();
        // The picker and batch scope are independent from the Nodes page filter.
        let mut choices = Vec::with_capacity(if !picker_open {
            3 // Direct, Block and the optional global Auto choice.
        } else {
            saved.nodes.len() + group_names.len() + 2
        });
        self.auto_choices.clear();
        let current_label = |current| -> SharedString {
            if current {
                words(lang, "nodes", "currentExit").into()
            } else {
                "".into()
            }
        };
        let saved_label = |selected| -> SharedString {
            if selected {
                words(lang, "common", "saved").into()
            } else {
                "".into()
            }
        };
        let block_reason = if self.block_in_direct {
            words(lang, "home", "blockExitUnavailableInDirect")
        } else {
            ""
        };
        let picker_current = if self.generation.is_some() {
            self.confirmed.as_deref()
        } else {
            self.saved_special_exit.or(saved.saved_exit_id.as_deref())
        };
        for id in [DIRECT_SERVER_ID, BLOCK_SERVER_ID] {
            let current = self.confirmed.as_deref() == Some(id);
            choices.push(NodeRowView {
                id: id.into(),
                name: words(
                    lang,
                    "home",
                    if id == DIRECT_SERVER_ID {
                        "routingDirect"
                    } else {
                        "routingBlock"
                    },
                )
                .into(),
                selection_already_current: picker_current == Some(id),
                confirmed_runtime_exit: current,
                current_label: current_label(current),
                saved_label: saved_label(self.saved_special_exit == Some(id)),
                invalid_reason: if id == BLOCK_SERVER_ID && self.block_in_direct {
                    block_reason.into()
                } else {
                    SharedString::default()
                },
                ..Default::default()
            });
        }
        if !saved.auto.groups.is_empty() {
            let choice = home_auto_choice(
                &mut self.auto_choices,
                &self.confirmed_auto,
                saved,
                lang,
                AutoSelectTarget::Global,
                "auto:global".into(),
            );
            if self.scope == "all" {
                page_auto_choices.push(choice.clone());
            }
            choices.push(picker_auto_choice(choice, lang));
        }
        self.home_picker.measurable.clear();
        self.all_measurable.clear();
        self.group_measurable.clear();
        let pool_block = self.measurement_pool_block();
        let mut current_measurable_id = SharedString::default();
        let mut current_block = None;
        let connect_first = cfg!(target_os = "android") && self.generation.is_none();
        let mut current_display_name = SharedString::default();
        let mut current_display_latency = SharedString::default();
        let mut current_display_latency_tone = 0;
        let mut current_display_checking = false;
        let mut current_display_protocol = SharedString::default();
        let now = crate::runtime::subscription_scheduler::now_ms();
        let testing = measuring
            .iter()
            .chain(&self.awaiting_snapshot)
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let single_mobile_test = testing.len() == 1 && ui.get_viewport().mobile;
        for node in &saved.nodes {
            let display_node = effective_by_id.as_ref().map_or(Some(node), |effective| {
                effective.get(node.id.as_str()).copied()
            });
            let current = self.confirmed.as_ref() == Some(&node.id);
            let saved_choice = saved.saved_exit_id.as_ref() == Some(&node.id);
            let measurement_block = node.measurement_block_reason(self.generation.is_some());
            let measurable = measurement_block.is_none();
            // An attached iOS tunnel may only prove the current exit. Even its row in
            // the catalog uses the candidate pool, unlike the dedicated home action.
            let allowed = pool_block.is_none() && measurable;
            let checking = measurable && testing.contains(node.id.as_str());
            if allowed && display_node.is_some() {
                self.all_measurable.push(node.id.clone());
            }
            if (current && measurable && (allowed || self.ios_epoch.is_some()))
                || (!connect_first
                    && allowed
                    && self.generation.is_none()
                    && self.selectable
                    && saved_choice)
            {
                current_measurable_id = node.id.as_str().into();
            }
            // Counting a group or a test scope doesn't need a reading or a formatted label.
            let measurement_row = || self.display.as_ref()?.rows.get(&node.id);
            let status = |reading| {
                if measurable {
                    latency(reading, self.display.is_some(), now, lang)
                } else {
                    (words(lang, "measurement", "notIncluded").into(), 0)
                }
            };
            // While stopping, the live generation can outlast its confirmed exit.
            // The saved caption keeps its own decoration, never the old measurement.
            let shown = picker_current == Some(node.id.as_str());
            let saved_fallback = cfg!(mobile) && picker_current.is_none() && saved_choice;
            if shown || saved_fallback {
                current_display_name = node.name.as_str().into();
                current_display_protocol = picker_protocol(&node.protocol);
                // A confirmed iOS current-exit request can precede the first VPN status.
                current_display_checking = self.starting_current_test
                    && measurable
                    && matches!(measuring, [id] if id == &node.id);
            }
            if shown || (saved_fallback && current_display_checking) {
                current_block = measurement_block;
                let reading = measurement_row()
                    .map(|row| row_reading(row, current))
                    .filter(|_| measurable);
                match reading {
                    _ if checking => {
                        current_display_latency =
                            words(lang, "mobileHome", "latencyChecking").into();
                    }
                    Some(
                        Measurement::Measured { expires_at, .. }
                        | Measurement::Failed { expires_at, .. },
                    ) if *expires_at > now => {
                        let (label, tone) = status(reading);
                        current_display_latency = label;
                        // Home distinguishes slow but successful replies from failures.
                        current_display_latency_tone =
                            if fresh_latency_ms(reading, now).is_some_and(|ms| ms >= 300) {
                                2
                            } else {
                                tone
                            };
                        self.current_latency_expires_at = Some(*expires_at);
                    }
                    _ if cfg!(desktop) => current_display_latency = status(reading).0,
                    _ => {}
                }
            }
            let picker_node = if cfg!(mobile) {
                display_node
            } else {
                Some(node)
            };
            if let Some(picker_node) = picker_node
                .filter(|node| picker_open && self.home_picker.matching(&picker_query, node))
            {
                if cfg!(desktop) && allowed && display_node.is_some() {
                    self.home_picker.measurable.push(node.id.clone());
                }
                let picker_group = membership(picker_node).1;
                let mut picker = node_row(
                    picker_node,
                    lang,
                    group_names[picker_group],
                    current,
                    saved_choice,
                    desktop_flag(picker_node),
                );
                picker.protocol = picker_protocol(&picker_node.protocol);
                picker.selection_already_current = picker_current == Some(node.id.as_str());
                picker.saved_label = saved_label(saved_choice);
                // A measurement of the current exit is not a candidate measurement,
                // even when both rows refer to the same saved node.
                let candidate = measurement_row().map(|row| &row.candidate);
                let (candidate_status, candidate_tone) = if checking {
                    (words(lang, "mobileHome", "latencyChecking").into(), 0)
                } else {
                    status(candidate)
                };
                picker.status = candidate_status;
                picker.status_tone = candidate_tone;
                if let Some(reason) = invalid_by_id.get(node.id.as_str()) {
                    picker.invalid_label = words(lang, "nodes", "nodeInvalid").into();
                    picker.invalid_reason = invalid::text(lang, reason).into();
                }
                let candidate_ms = fresh_latency_ms(candidate.filter(|_| measurable), now);
                picker_groups[picker_group].push((picker, candidate_ms));
            }

            let Some(display_node) = display_node else {
                continue;
            };
            let (sub, group) = membership(display_node);
            group_counts[group] += 1;
            if !in_scope(sub, group) {
                continue;
            }
            active_group_has_nodes = true;
            // Group measurement uses the selected subscription or local group.
            // Page filters narrow the visible rows and batch selection only.
            if allowed && self.scope != "all" {
                self.group_measurable.push(node.id.clone());
            }
            let source = group_names[group];
            protocols.insert(display_node.protocol.to_ascii_lowercase());
            if !node_page || !matches_filters(display_node, source) {
                continue;
            }
            let (tailnet_label, tailnet_live) = self.tailnet_badges.label(&node.id, lang);
            let mut row = node_row(
                display_node,
                lang,
                source,
                current,
                saved_choice,
                card_flag(display_node, sub),
            );
            #[cfg(desktop)]
            {
                row.desktop_copy_link = node.card_actions.copy_link;
                row.desktop_duplicate = node.card_actions.duplicate;
                row.desktop_edit = node.card_actions.edit;
                row.desktop_hide_more = !node.card_actions.more;
            }
            row.selection_already_current =
                saved.auto.selected.is_none() && (saved_choice || current);
            if let Some(pending) = &self.pending_selection {
                if pending.contains(&node.id) {
                    row.selection_apply_label = words(lang, "nodes", "useConfirmApply").into();
                } else {
                    row.select_directly_with_action = cfg!(desktop);
                }
            }
            let latency_ms = if single_mobile_test && checking {
                // Move the row only when its new value is also visible.
                row.status = words(lang, "nodes", "speedTesting").into();
                self.measuring_sort_latency
            } else {
                let measurement = measurement_row().map(|row| row_reading(row, current));
                (row.status, row.status_tone) = if cfg!(desktop) && !measurable {
                    (words(lang, "nodes", "speedTestNotApplicable").into(), 0)
                } else {
                    status(measurement)
                };
                row.measurement_detail = measurement_block.map_or_else(
                    || match measurement {
                        Some(Measurement::Skipped(reason)) => {
                            measurement::skipped_detail(lang, reason)
                        }
                        _ => SharedString::default(),
                    },
                    |key| words(lang, "nodes", key).into(),
                );
                fresh_latency_ms(measurement.filter(|_| measurable), now)
            };
            if display_node.mesh_routes {
                let evidence = route_evidence.filter(|_| {
                    !staged.as_ref().is_some_and(|mask| {
                        mask.pending && (!mask.scope_known || mask.node_ids.contains(&node.id))
                    })
                });
                set_mesh_route_badge(&mut row, evidence, lang);
            }
            row.tailnet_label = tailnet_label.into();
            row.tailnet_live = tailnet_live;
            if let Some(reason) = invalid_by_id.get(node.id.as_str()) {
                row.invalid_label = words(lang, "nodes", "nodeInvalid").into();
                row.invalid_reason = invalid::text(lang, reason).into();
            }
            // Pool readiness controls activation, not whether the row has a test button.
            visible.push((row, latency_ms, measurable));
        }
        if let Some(effective) = &self.effective_catalog {
            let saved_ids = saved
                .nodes
                .iter()
                .map(|node| node.id.as_str())
                .collect::<HashSet<_>>();
            for node in effective
                .nodes
                .iter()
                .filter(|node| !saved_ids.contains(node.id.as_str()))
            {
                let (sub, group) = membership(node);
                group_counts[group] += 1;
                let source = group_names[group];
                if cfg!(mobile) && picker_open && self.home_picker.matching(&picker_query, node) {
                    // Draft rows are visible only. Switching still checks the saved revision,
                    // and the measurable IDs are collected from saved nodes above.
                    let mut picker = staged_node_row(node, lang, source, None);
                    picker.protocol = picker_protocol(&node.protocol);
                    picker_groups[group].push((picker, None));
                }
                if !in_scope(sub, group) {
                    continue;
                }
                active_group_has_nodes = true;
                protocols.insert(node.protocol.to_ascii_lowercase());
                if node_page && matches_filters(node, source) {
                    let mut row = staged_node_row(node, lang, source, card_flag(node, sub));
                    row.status = words(lang, "measurement", "notIncluded").into();
                    row.measurement_detail =
                        words(lang, "nodes", "speedTestBlockedStagedOnly").into();
                    if node.mesh_routes {
                        set_mesh_route_badge(&mut row, None, lang);
                    }
                    visible.push((row, None, false));
                }
            }
        }
        let page_sort = self.page_sort();
        // With staged edits the effective list, not the saved list plus a
        // draft tail, defines import order and the tie order of every sort.
        let positions = self
            .effective_catalog
            .as_ref()
            .filter(|_| node_page)
            .map(|effective| {
                effective
                    .nodes
                    .iter()
                    .enumerate()
                    .map(|(index, node)| (node.id.as_str(), index))
                    .collect::<HashMap<_, _>>()
            });
        if page_sort != NodeListSort::Default || positions.is_some() {
            visible.sort_by(|(left, left_ms, _), (right, right_ms, _)| {
                page_sort
                    .compare(
                        (left.name.as_str(), left.protocol.as_str(), *left_ms),
                        (right.name.as_str(), right.protocol.as_str(), *right_ms),
                    )
                    .then_with(|| {
                        positions
                            .as_ref()
                            .map_or(std::cmp::Ordering::Equal, |positions| {
                                positions
                                    .get(left.id.as_str())
                                    .cmp(&positions.get(right.id.as_str()))
                            })
                    })
            });
        }
        let compare = |left: &NodeRowView, left_ms, right: &NodeRowView, right_ms| {
            compare_nodes(
                self.sort,
                (left.name.as_str(), left_ms),
                (right.name.as_str(), right_ms),
            )
        };
        let (rows, measurable): (Vec<_>, Vec<_>) = visible
            .into_iter()
            .map(|(row, _, measurable)| {
                let action = if measurable {
                    row.id.clone()
                } else {
                    SharedString::default()
                };
                (row, action)
            })
            .unzip();
        let picker_catalog = if cfg!(mobile) {
            self.effective_catalog.as_ref().unwrap_or(saved)
        } else {
            saved
        };
        let picker_current_group = picker_current.and_then(|id| {
            picker_catalog
                .nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| membership(node).1)
        });
        let mut picker_has_match = false;
        for (index, (label, mut rows)) in group_names.into_iter().zip(picker_groups).enumerate() {
            let has_match = !rows.is_empty();
            let group_id = scopes[index + 1].id.as_str();
            let open = picker_open
                && self.home_picker.group_open(
                    group_id,
                    picker_current_group == Some(index),
                    picker_searching,
                );
            picker_has_match |= has_match;
            if has_match {
                choices.push(NodeRowView {
                    id: group_id.into(),
                    name: label.into(),
                    status: rows.len().to_string().into(),
                    group_heading: true,
                    group_open: open,
                    ..Default::default()
                });
            }
            if !saved.auto.groups.is_empty() {
                let (target, id) = match index {
                    0 => (AutoSelectTarget::Manual, "auto:manual".into()),
                    1 => (AutoSelectTarget::Mesh, "auto:mesh".into()),
                    _ => {
                        let subscription_id = &saved.subscriptions[index - 2].id;
                        (
                            AutoSelectTarget::Subscription {
                                subscription_id: subscription_id.clone(),
                            },
                            format!("auto:subscription:{subscription_id}"),
                        )
                    }
                };
                if saved.auto.groups.contains(&target) {
                    let choice = home_auto_choice(
                        &mut self.auto_choices,
                        &self.confirmed_auto,
                        saved,
                        lang,
                        target,
                        id,
                    );
                    let at_top = index == 0 && saved.auto.manual_at_top();
                    if group_id == self.scope || (at_top && self.scope == "all") {
                        page_auto_choices.push(choice.clone());
                    }
                    if (at_top && !picker_searching) || (open && has_match) {
                        choices.push(picker_auto_choice(choice, lang));
                    }
                }
            }
            if open {
                rows.sort_by(|(left, left_ms), (right, right_ms)| {
                    compare(left, *left_ms, right, *right_ms)
                });
                choices.extend(rows.into_iter().map(|(row, _)| row));
            }
        }
        let picker_reveal = self.home_picker.take_reveal(&choices);
        let sort_label = words(lang, "home", "sortByLatency");
        let sort_latency = self.sort == NodeSort::Latency;
        let busy = self.measuring || self.stoppable.is_some();
        // The current exit and the full pool can be unavailable for different reasons.
        let current_measurement_notice = if connect_first {
            words(lang, "mobileHome", "connectToTest")
        } else if !current_measurable_id.is_empty() {
            ""
        } else if self.ios_read_only && self.ios_epoch.is_none() {
            words(lang, "prerequisite", "readyUnknown")
        } else if let Some(reason) = current_block {
            words(lang, "nodes", reason)
        } else if current_display_name.is_empty() || (self.ios_read_only && !self.ios_pool) {
            words(lang, "nodes", "speedTestNoActiveExit")
        } else {
            ""
        };
        let measurement_notice = |scope: &[String]| match pool_block {
            Some((section, key)) => words(lang, section, key),
            None if scope.is_empty() => words(lang, "nodes", "noTestableNodes"),
            None => "",
        };
        let current_controls = ui.get_home_node_controls();
        let mut choices = ModelRc::new(VecModel::from(choices));
        if picker_open {
            retain_node_rows(&current_controls.choices, &mut choices);
        } else if current_controls.choices.iter().eq(choices.iter()) {
            // A dismissed mobile picker can still draw the previous model while retiring.
            choices = current_controls.choices.clone();
        }
        let controls = HomeNodeControls {
            sort_label: if picker_toolbar { sort_label } else { "" }.into(),
            sort_latency,
            // An observed iOS tunnel may expose its catalog without granting exit writes.
            picker_enabled: self.selectable || self.ios_read_only,
            picker_title: words(
                lang,
                "home",
                if self.ios_read_only {
                    "nodesMenuReadOnly"
                } else {
                    "nodesMenu"
                },
            )
            .into(),
            latency_label: words(lang, "home", "latencyShort").into(),
            manage_label: words(lang, "home", "manageNodesArrow").into(),
            picker_search_label: if picker_toolbar {
                words(lang, "home", "searchNodesPlaceholder")
            } else {
                ""
            }
            .into(),
            picker_query: self.home_picker.query.as_str().into(),
            picker_empty_label: if picker_open && !picker_has_match {
                if cfg!(mobile) {
                    words(lang, "mobileHome", "noMatchingNode")
                } else {
                    words(lang, "nodes", "emptyFiltered")
                }
            } else {
                ""
            }
            .into(),
            picker_searching,
            block_reason: block_reason.into(),
            ios_read_only: self.ios_read_only,
            current_measurement_notice: current_measurement_notice.into(),
            all_measurement_notice: measurement_notice(&self.all_measurable).into(),
            group_measurement_notice: measurement_notice(&self.group_measurable).into(),
            picker_reveal: picker_reveal.map_or(0, |index| (index + 1) as i32),
            choices,
            current_measurable_id,
            current_display_flag: if cfg!(mobile) && !current_display_name.is_empty() {
                node_flag(&current_display_name)
                    .unwrap_or_else(super::node_presentation::fallback_flag)
            } else {
                Default::default()
            },
            current_display_name,
            current_display_address: if cfg!(desktop) {
                match picker_current {
                    Some(DIRECT_SERVER_ID) => words(lang, "home", "directExitAddr").into(),
                    Some(BLOCK_SERVER_ID) => words(lang, "home", "blockExitAddr").into(),
                    Some(id) => project_unlocked_ui_view(|| {
                        runtime.config().with_current(|saved| {
                            if runtime.config().saved_revision() != self.revision {
                                return None;
                            }
                            let node = saved["servers"]
                                .as_array()?
                                .iter()
                                .find(|node| node["id"].as_str() == Some(id))?;
                            Some(exit_address(node))
                        })
                    })
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                    None => SharedString::default(),
                }
            } else {
                SharedString::default()
            },
            current_display_latency,
            current_display_latency_tone,
            current_display_checking,
            current_display_protocol,
            tunnel_health: self.tunnel_health.unwrap_or_default().into(),
            measure_all_enabled: if cfg!(desktop) && picker_open {
                !self.home_picker.measurable.is_empty()
            } else {
                !self.all_measurable.is_empty()
            },
            measurement_busy: busy,
            stoppable_run: self.stoppable.as_deref().unwrap_or_default().into(),
            stop_label: words(lang, "common", "stop").into(),
            measure_group_label: if self.group_measurable.is_empty() {
                ""
            } else {
                words(lang, "nodes", "testGroup")
            }
            .into(),
            auto_selection_busy: current_controls.auto_selection_busy,
        };
        if current_controls != controls {
            publish_home_controls(ui, controls);
        }
        // Keep an active filter visible even after changing to a group that
        // contains no nodes of that protocol.
        if !self.protocol_filter.is_empty() {
            protocols.insert(self.protocol_filter.clone());
        }
        let (protocol_ids, protocol_labels): (Vec<_>, Vec<_>) = std::iter::once((
            SharedString::default(),
            locale_catalog(lang)["nodes"]["filter"]["allProto"]
                .as_str()
                .unwrap_or_default()
                .into(),
        ))
        .chain(protocols.into_iter().map(|id| {
            let label = SharedString::from(id.as_str());
            (label.clone(), label)
        }))
        .unzip();
        let protocol_index = protocol_ids
            .iter()
            .position(|id| id.as_str() == self.protocol_filter)
            .unwrap_or_default() as i32;
        ui.set_node_protocol_options(choices_model(protocol_ids, protocol_labels));
        ui.set_node_protocol_filter(protocol_index);

        let mut sort_index = 0;
        let (sort_ids, sort_labels): (Vec<_>, Vec<_>) = NodeListSort::OPTIONS
            .into_iter()
            .enumerate()
            .map(|(index, sort)| {
                if sort == page_sort {
                    sort_index = index as i32;
                }
                let label = locale_catalog(lang)["nodes"]["sort"][sort.label()]
                    .as_str()
                    .unwrap_or_default();
                (SharedString::from(sort.id()), SharedString::from(label))
            })
            .unzip();
        ui.set_node_list_sort_options(choices_model(sort_ids, sort_labels));
        ui.set_node_list_sort(sort_index);

        ui.set_node_scope(self.scope.as_str().into());
        let total = self.effective_catalog.as_ref().unwrap_or(saved).nodes.len();
        for (scope, count) in scopes
            .iter_mut()
            .zip(std::iter::once(total).chain(group_counts))
        {
            if cfg!(mobile) || count > 0 || scope.id == "mesh" {
                scope.count = count.to_string().into();
            }
        }
        if !ui.get_node_scopes().iter().eq(scopes.iter().cloned()) {
            ui.set_node_scopes(ModelRc::new(VecModel::from(scopes)));
        }
        if !active_group_has_nodes {
            page_auto_choices.clear();
        }
        if !ui
            .get_node_auto_choices()
            .iter()
            .eq(page_auto_choices.iter().cloned())
        {
            ui.set_node_auto_choices(ModelRc::new(VecModel::from(page_auto_choices)));
        }
        ui.set_node_summary(format!("{} / {total}", rows.len()).into());
        ui.set_node_empty(
            words(
                lang,
                "nodes",
                if !self.search.is_empty() || !self.protocol_filter.is_empty() {
                    "emptyFiltered"
                } else if self.scope.starts_with("sub:") {
                    "emptySub"
                } else if self.scope == "mesh" {
                    "meshEmpty"
                } else {
                    "empty"
                },
            )
            .into(),
        );
        let reveal = if locate {
            rows.iter()
                .position(|row| Some(row.id.as_str()) == current_id)
        } else {
            None
        };
        ui.set_node_has_route_badges(rows.iter().any(|row| !row.mesh_route_label.is_empty()));
        let current_rows = ui.get_node_rows();
        let mut rows = ModelRc::new(VecModel::from(rows));
        retain_node_rows(&current_rows, &mut rows);
        if current_rows != rows {
            ui.set_node_rows(rows);
        }
        if let Some(index) = reveal {
            ui.set_node_reveal_index(index as i32);
        }
        ui.set_node_measure_visible_label(
            if pool_block.is_none() && measurable.iter().any(|id| !id.is_empty()) {
                words(lang, "nodes", "testVisible").into()
            } else {
                SharedString::default()
            },
        );
        ui.set_node_measurable_ids(ModelRc::new(VecModel::from(measurable)));
        ui.set_node_measure_enabled(pool_block.is_none() && !busy);
        ui.set_node_search_enabled(true);
        ui.set_node_status(PageStatus::Ready);
    }
}

impl Drop for NodeView {
    fn drop(&mut self) {
        self.release();
    }
}

fn retain_node_rows(current: &ModelRc<NodeRowView>, next: &mut ModelRc<NodeRowView>) {
    // The picker mixes concrete nodes, group headings and automatic choices.
    super::retain_rows_by(current, next, |a, b| {
        a.id == b.id && a.group_heading == b.group_heading && a.auto_choice == b.auto_choice
    });
}

fn choices_model(ids: Vec<SharedString>, labels: Vec<SharedString>) -> RoutingChoices {
    RoutingChoices {
        ids: ModelRc::new(VecModel::from(ids)),
        labels: ModelRc::new(VecModel::from(labels)),
    }
}

fn exit_address(node: &Value) -> SharedString {
    let address = node["address"].as_str().unwrap_or_default().trim();
    if address.is_empty() {
        return node["tailscaleSettings"]["exitNode"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("—")
            .into();
    }
    let port = node["port"]
        .as_u64()
        .filter(|port| *port != 0)
        .map(|port| port.to_string());
    super::activity::connection_display::endpoint(address, port.as_deref()).into()
}

fn address_matches(config: &Value, query: &str) -> HashSet<String> {
    config["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let id = node["id"].as_str()?;
            let address = node["address"].as_str()?;
            address
                .to_lowercase()
                .contains(query)
                .then(|| id.to_owned())
        })
        .collect()
}

fn desktop_flag(node: &SlintSavedNode) -> Option<slint::Image> {
    if cfg!(desktop) {
        node_flag(&node.name)
    } else {
        None
    }
}

// The picker shows flags by name. Cards exclude mesh nodes and the local mesh group.
fn card_flag(node: &SlintSavedNode, subscription: Option<&str>) -> Option<slint::Image> {
    if node.mesh_routes || (node.endpoint && subscription.is_none()) {
        return None;
    }
    desktop_flag(node)
}

fn node_row(
    node: &SlintSavedNode,
    lang: Lang,
    source: &str,
    current: bool,
    saved_choice: bool,
    flag: Option<slint::Image>,
) -> NodeRowView {
    NodeRowView {
        has_flag: flag.is_some(),
        flag: flag.unwrap_or_default(),
        id: node.id.as_str().into(),
        name: node.name.as_str().into(),
        protocol: displayed_node_protocol(&node.protocol).into(),
        transport: node.transport.clone(),
        source: source.into(),
        endpoint_label: if node.local_only && !cfg!(desktop) {
            words(lang, "nodes", "lanOnly")
        } else if node.endpoint && !current {
            words(lang, "nodes", "exitCapableBadge")
        } else {
            ""
        }
        .into(),
        #[cfg(desktop)]
        lan_only_label: if node.local_only {
            words(lang, "nodes", "lanOnly").into()
        } else {
            SharedString::default()
        },
        #[cfg(desktop)]
        lan_only_detail: if node.local_only {
            words(lang, "nodes", "lanOnlyHint").into()
        } else {
            SharedString::default()
        },
        current_label: if current {
            words(
                lang,
                "nodes",
                if node.local_only {
                    "selectedChoice"
                } else {
                    "currentExit"
                },
            )
        } else {
            ""
        }
        .into(),
        saved_label: if saved_choice && !current {
            words(lang, "common", "saved")
        } else {
            ""
        }
        .into(),
        confirmed_runtime_exit: current,
        ..Default::default()
    }
}

fn staged_node_row(
    node: &SlintSavedNode,
    lang: Lang,
    source: &str,
    flag: Option<slint::Image>,
) -> NodeRowView {
    let mut row = node_row(node, lang, source, false, false, flag);
    row.pending_label = words(lang, "home", "stagedOnlyBadge").into();
    row
}

fn set_mesh_route_badge(row: &mut NodeRowView, evidence: Option<&NodeRouteEvidence>, lang: Lang) {
    let (label, detail, blocked) =
        NodeRouteEvidence::node_badge(evidence, row.id.as_str(), lang, cfg!(mobile));
    row.mesh_route_label = label.into();
    row.mesh_route_detail = detail.into();
    row.mesh_route_blocked = blocked;
}

fn home_auto_choice(
    targets: &mut HashMap<String, AutoSelectTarget>,
    confirmed: &BTreeMap<AutoSelectTarget, String>,
    saved: &SlintSavedNodes,
    lang: Lang,
    target: AutoSelectTarget,
    id: String,
) -> NodeRowView {
    let actual = confirmed
        .get(&target)
        .and_then(|actual| saved.nodes.iter().find(|node| &node.id == actual));
    let status = actual.map_or_else(
        || words(lang, "autoSelect", "pendingNode").to_owned(),
        |node| format!("{} · {}", node.name, words(lang, "autoSelect", "tcpNode")),
    );
    let selected = saved.auto.selected.as_ref() == Some(&target);
    let name = saved.auto.label(lang, &target);
    targets.insert(id.clone(), target);
    NodeRowView {
        id: id.into(),
        name: name.into(),
        status: status.into(),
        auto_choice: true,
        confirmed_runtime_exit: selected,
        ..Default::default()
    }
}

fn picker_auto_choice(mut choice: NodeRowView, lang: Lang) -> NodeRowView {
    if choice.confirmed_runtime_exit {
        choice.selection_already_current = true;
        choice.saved_label = words(lang, "common", "saved").into();
        choice.confirmed_runtime_exit = false;
    }
    choice
}

fn displayed_node_protocol(protocol: &str) -> &str {
    match protocol {
        "wireguard" => "WireGuard",
        "tailscale" => "Tailscale",
        "naive" => "Naive",
        "hysteria" => "Hysteria",
        _ => super::node_editor::protocol_title(protocol).unwrap_or(protocol),
    }
}

fn picker_protocol(protocol: &str) -> SharedString {
    match protocol {
        "masque-client" => "MASQUE".into(),
        "ikev2-client" => "IKEv2".into(),
        _ if cfg!(mobile) => displayed_node_protocol(protocol).into(),
        _ => protocol.to_ascii_uppercase().into(),
    }
}

fn row_reading(row: &NodeMeasurements, current: bool) -> &Measurement {
    if current {
        &row.current
    } else {
        &row.candidate
    }
}

fn fresh_latency_ms(value: Option<&Measurement>, now: u64) -> Option<u32> {
    match value {
        Some(Measurement::Measured {
            milliseconds,
            expires_at,
        }) if *expires_at > now => Some(*milliseconds),
        _ => None,
    }
}

fn latency(
    value: Option<&Measurement>,
    readable: bool,
    now: u64,
    lang: Lang,
) -> (SharedString, i32) {
    let key = match value {
        Some(Measurement::Measured {
            milliseconds,
            expires_at,
        }) if *expires_at > now => {
            let tone = match milliseconds {
                0..=79 => 1,
                80..=149 => 3,
                150..=299 => 2,
                _ => 4,
            };
            return (format!("{milliseconds} ms").into(), tone);
        }
        Some(Measurement::Failed {
            timed_out,
            expires_at,
        }) if *expires_at > now => {
            return (
                if *timed_out {
                    words(lang, "nodes", "timeout")
                } else {
                    words(lang, "measurement", "failed")
                }
                .into(),
                4,
            )
        }
        Some(Measurement::Expired | Measurement::Failed { .. } | Measurement::Measured { .. }) => {
            "expired"
        }
        Some(Measurement::Skipped(_)) => "notIncluded",
        Some(Measurement::Paused) => "paused",
        None if !readable => "unavailable",
        Some(Measurement::Unconfirmed) => "unavailable",
        None | Some(Measurement::Unmeasured) => "unmeasured",
    };
    (words(lang, "measurement", key).into(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn latency_tones_follow_production_boundaries_and_expiry() {
        for (milliseconds, tone) in [
            (0, 1),
            (79, 1),
            (80, 3),
            (149, 3),
            (150, 2),
            (299, 2),
            (300, 4),
        ] {
            let sample = Measurement::Measured {
                milliseconds,
                expires_at: 42,
            };
            assert_eq!(latency(Some(&sample), true, 41, Lang::EnUS).1, tone);
            assert_eq!(latency(Some(&sample), true, 42, Lang::EnUS).1, 0);
        }
        let timeout = Measurement::Failed {
            timed_out: true,
            expires_at: 42,
        };
        assert_eq!(latency(Some(&timeout), true, 41, Lang::EnUS).1, 4);
        assert_eq!(latency(None, true, 41, Lang::EnUS).1, 0);
    }

    #[test]
    fn node_row_refresh_preserves_instances_only_for_the_same_rows_in_order() {
        let heading = NodeRowView {
            id: "mesh".into(),
            group_heading: true,
            ..Default::default()
        };
        let node = NodeRowView {
            id: "mesh".into(),
            status: "79 ms".into(),
            ..Default::default()
        };
        let current = ModelRc::new(VecModel::from(vec![heading.clone(), node.clone()]));
        let updated = NodeRowView {
            status: "95 ms".into(),
            ..node
        };
        let mut next = ModelRc::new(VecModel::from(vec![heading.clone(), updated.clone()]));
        retain_node_rows(&current, &mut next);
        assert_eq!(current, next);
        assert_eq!(current.row_data(1).unwrap().status, "95 ms");

        let mut reordered = ModelRc::new(VecModel::from(vec![updated, heading]));
        retain_node_rows(&current, &mut reordered);
        assert_ne!(current, reordered);
        assert!(current.row_data(0).unwrap().group_heading);
        assert!(!reordered.row_data(0).unwrap().group_heading);
    }

    #[test]
    fn home_picker_searches_the_saved_node_and_preserves_group_choices() {
        assert!(!HomePicker::toolbar_visible(7, false));
        assert!(HomePicker::toolbar_visible(8, false));
        assert!(HomePicker::toolbar_visible(0, true));

        let config = json!({
            "subscriptions": [],
            "servers": [
                {"id":"match", "name":"Paris North", "address":"hidden.example", "protocol":"wireguard"}
            ]
        });
        let saved = SlintSavedNodes::project(&config).unwrap();
        let node = &saved.nodes[0];
        let mut picker = HomePicker {
            address_hits: Some(address_matches(&config, "hidden")),
            ..Default::default()
        };
        assert!(picker.matching("hidden", node));
        picker.address_hits = None;
        assert!(!picker.matching("hidden", node));
        assert!(picker.matching("paris", node));
        assert!(picker.matching("wire", node));
        assert!(!picker.matching("bogus", node));

        assert!(picker.group_open("sub:current", true, false));
        assert!(!picker.group_open("sub:other", false, false));
        assert!(picker.group_open("sub:other", false, true));
        assert!(!picker.group_open("sub:other", true, false));
        assert!(picker.group_open("sub:current", false, false));
        assert!(picker.group_open("sub:late", false, true));
        assert!(!picker.group_open("sub:late", false, false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn changing_page_reuses_the_catalog_until_a_configuration_publication() {
        let dir = crate::test_support::TestDir::new("node-catalog-");
        let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
        runtime.config().load_full().unwrap();
        let mut view = NodeView::default();
        let fixture = json!({"subscriptions": [], "servers": [
            {"id":"local", "name":"Local", "address":"127.0.0.1", "port":1080, "protocol":"socks"}
        ]});
        view.catalog = SlintSavedNodes::project(&fixture);
        view.release();
        view.show_catalog(&runtime);
        assert_eq!(view.selection_name("local", Lang::EnUS), "Local");
        assert!(view.dirty);
        runtime
            .config()
            .set_staged_pending_snapshot(true, Some(vec!["local".into()]));
        view.show_catalog(&runtime);
        assert!(view.selection_name("local", Lang::EnUS).is_empty());
        runtime.config().set_staged_pending(false);
        view.catalog = SlintSavedNodes::project(&fixture);
        view.invalidate_catalog();
        view.show_catalog(&runtime);
        assert!(view.selection_name("local", Lang::EnUS).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn measurement_waits_for_the_new_ledger_without_redisplaying_the_old_sample() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let dir = crate::test_support::TestDir::new("node-reading-");
        let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
        runtime.config().load_full().unwrap();
        let mut view = NodeView::default();
        view.scope = "all".into();
        view.list_sort = NodeListSort::Latency;
        view.catalog = SlintSavedNodes::project(
            &json!({"selectedServerId":"local","subscriptions": [], "servers": [
                {"id":"local", "name":"Local", "address":"127.0.0.1", "port":1080, "protocol":"socks"},
                {"id":"other", "name":"Other", "address":"127.0.0.1", "port":1081, "protocol":"socks"}
            ]}),
        );
        let sample = |milliseconds| MeasurementSnapshot {
            config_version: String::new(),
            generation: Some(1),
            ios_epoch: None,
            rows: BTreeMap::from([
                (
                    "local".into(),
                    NodeMeasurements {
                        candidate: Measurement::Unmeasured,
                        current: Measurement::Measured {
                            milliseconds,
                            expires_at: u64::MAX,
                        },
                    },
                ),
                (
                    "other".into(),
                    NodeMeasurements {
                        candidate: Measurement::Measured {
                            milliseconds: 120,
                            expires_at: u64::MAX,
                        },
                        current: Measurement::Unmeasured,
                    },
                ),
            ]),
        };
        let publish = |view: &mut NodeView, ids: &[String]| {
            view.publish(&ui, &runtime, Lang::EnUS, &MeshEvidenceView::default(), ids);
            ui.get_home_node_controls()
                .current_display_latency
                .to_string()
        };
        ui.set_page(ApplicationPage::Nodes);
        let row = || {
            ui.get_node_rows()
                .iter()
                .find(|row| row.id.as_str() == "local")
                .unwrap()
        };
        let first_id = || ui.get_node_rows().row_data(0).unwrap().id;
        let ids = vec!["local".to_owned()];
        let checking = words(Lang::EnUS, "mobileHome", "latencyChecking");
        // Only the consented single request may mark the saved choice before connection.
        view.starting_current_test = true;
        view.begin_measurement(&ids);
        for targets in [vec!["other".into()], vec!["local".into(), "other".into()]] {
            publish(&mut view, &targets);
            assert!(!ui.get_home_node_controls().current_display_checking);
        }
        assert_eq!(publish(&mut view, &ids), checking);
        assert!(ui.get_home_node_controls().current_display_checking);
        view.finish_measurement(Vec::new());
        assert!(!view.starting_current_test);

        view.generation = Some(1);
        view.confirmed = Some("local".into());
        view.receive_measurements(Some(sample(79)));
        assert_eq!(publish(&mut view, &[]), "79 ms");
        let testing = words(Lang::EnUS, "nodes", "speedTesting");
        publish(&mut view, &ids);
        assert_eq!(row().status, "79 ms");
        assert!(!ui.get_home_node_controls().current_display_checking);
        let mut viewport = ui.get_viewport();
        viewport.mobile = true;
        ui.set_viewport(viewport);
        for targets in [vec!["other".into()], vec!["local".into(), "other".into()]] {
            publish(&mut view, &targets);
            assert_eq!(row().status, "79 ms");
        }
        for first_before_test in ["local", "other"] {
            assert_eq!(first_id(), first_before_test);
            let published = ui.get_node_rows();
            view.begin_measurement(&ids);
            // The probe pool can persist the new value before the first busy frame.
            view.receive_measurements(Some(sample(160)));
            assert_eq!(publish(&mut view, &ids), checking);
            assert_eq!(row().status, testing);
            assert_eq!(row().status_tone, 0);
            assert_eq!(first_id(), first_before_test);
            assert_eq!(ui.get_node_rows(), published);
            view.pending_selection = Some(Arc::new(HashSet::from(["local".to_string()])));
            view.finish_measurement(ids.clone());
            assert!(view.pending_selection.is_some());
            assert_eq!(publish(&mut view, &[]), checking);
            assert_eq!(row().status, testing);
            assert_eq!(first_id(), first_before_test);
            view.dirty = false;
            view.receive_measurements(Some(sample(160)));
            assert!(view.dirty);
            assert_eq!(publish(&mut view, &[]), "160 ms");
            assert_eq!(row().status, "160 ms");
            assert_eq!(row().status_tone, 2);
            assert_eq!(first_id(), "other");
        }
        view.begin_measurement(&ids);
        publish(&mut view, &ids);
        view.finish_measurement(Vec::new());
        publish(&mut view, &[]);
        assert_eq!(row().status, "160 ms");
        view.finish_measurement(ids);
        view.receive_measurements(None);
        assert_ne!(publish(&mut view, &[]), checking);
        view.finish_measurement(vec!["local".into()]);
        view.release();
        assert!(view.awaiting_snapshot.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn node_lightning_keeps_its_slot_while_the_pool_is_unavailable() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        ui.set_page(ApplicationPage::Nodes);
        let dir = crate::test_support::TestDir::new("node-lightning-");
        let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
        runtime.config().load_full().unwrap();
        let mut view = NodeView::default();
        view.scope = "all".into();
        view.catalog = SlintSavedNodes::project(&json!({"subscriptions": [], "servers": [
            {"id":"local", "name":"Local", "address":"127.0.0.1", "port":1080, "protocol":"socks"},
            {"id":"wg", "name":"Workshop Mesh", "protocol":"wireguard",
             "wireguardSettings":{"allowInternet":false,"allowedIPs":["198.51.100.0/24"]}}
        ]}));
        view.ios_read_only = true;
        view.display = Some(MeasurementSnapshot {
            config_version: String::new(),
            generation: None,
            ios_epoch: None,
            rows: Default::default(),
        });
        let intent = PageIntent::MeasureNode("local".into());
        for ready in [false, true, false] {
            view.ios_pool = ready;
            view.publish(&ui, &runtime, Lang::EnUS, &MeshEvidenceView::default(), &[]);
            assert_eq!(
                ui.get_node_measurable_ids().row_data(0).as_deref(),
                Some("local")
            );
            assert_eq!(ui.get_node_measure_enabled(), ready);
            assert_eq!(view.measurement_scope(&intent, &ui).is_some(), ready);
            let wg = ui.get_node_rows().row_data(1).unwrap();
            assert_eq!(wg.id, "wg");
            assert_eq!(wg.endpoint_label, "Exit");
            assert_eq!(wg.lan_only_label, "LAN Only");
            assert!(!wg.lan_only_detail.is_empty());
            assert_eq!(wg.transport, "udp · wg");
            assert_eq!(wg.status, "Not testable");
            assert!(!wg.measurement_detail.is_empty());
            assert_eq!(
                ui.get_node_measurable_ids().row_data(1).as_deref(),
                Some("")
            );
            assert!(view
                .measurement_scope(&PageIntent::MeasureNode("wg".into()), &ui)
                .is_none());
        }
    }

    #[test]
    fn observed_pool_uses_the_session_and_exit_separately() {
        let mut view = NodeView::default();
        assert_eq!(
            view.measurement_pool_block(),
            Some(("measurement", "unavailable"))
        );
        view.display = Some(MeasurementSnapshot {
            config_version: String::new(),
            generation: None,
            ios_epoch: None,
            rows: Default::default(),
        });
        assert_eq!(view.measurement_pool_block(), None);
        view.ios_read_only = true;
        assert_eq!(
            view.measurement_pool_block(),
            Some(("prerequisite", "readyUnknown"))
        );
        view.ios_epoch = Some("attached".into());
        assert_eq!(
            view.measurement_pool_block(),
            Some(("home", "nativeReconnectRequired"))
        );
        view.confirmed = Some("current".into());
        assert_eq!(
            view.measurement_pool_block(),
            Some(("nodes", "speedTestOnlyActive"))
        );
        view.ios_pool = true;
        assert_eq!(view.measurement_pool_block(), None);
        view.display = None;
        assert_eq!(
            view.measurement_pool_block(),
            Some(("measurement", "unavailable"))
        );
    }

    #[test]
    fn home_picker_reveals_the_first_confirmed_exit_once_even_with_a_scope_id() {
        let mut view = NodeView::default();
        view.open_home_picker();
        let scope = NodeRowView {
            id: "auto:manual".into(),
            auto_choice: true,
            selection_already_current: true,
            ..Default::default()
        };
        let mut rows = vec![scope];
        assert!(!view.home_picker.group_open("manual", false, false));
        assert_eq!(view.home_picker.take_reveal(&rows), None);
        assert!(view.home_picker.group_open("manual", true, false));
        rows.push(NodeRowView {
            id: "auto:manual".into(),
            selection_already_current: true,
            ..Default::default()
        });
        assert_eq!(view.home_picker.take_reveal(&rows), Some(1));
        assert_eq!(view.home_picker.take_reveal(&rows), None);

        view.open_home_picker();
        assert!(view.home_picker.group_open("manual", true, false));
        view.toggle_home_picker_group("manual");
        assert!(!view.home_picker.group_open("manual", true, false));
        assert_eq!(view.home_picker.take_reveal(&rows), None);
        view.open_home_picker();
        view.search_home_picker("query");
        view.search_home_picker("");
        assert_eq!(view.home_picker.take_reveal(&rows), None);
    }

    #[test]
    fn home_picker_searches_staged_rows_and_labels_their_pending_state() {
        let saved = json!({
            "subscriptions": [],
            "servers": [{"id":"kept", "name":"Paris", "address":"old.example", "protocol":"wireguard"}]
        });
        let effective = json!({
            "subscriptions": [],
            "servers": [
                {"id":"kept", "name":"Madrid", "address":"edited.example", "protocol":"wireguard"},
                {"id":"added", "name":"🇮🇹 Rome", "address":"new.example", "protocol":"tailscale"}
            ]
        });
        let effective_nodes = SlintSavedNodes::project(&effective).unwrap();
        let [edited, added] = effective_nodes.nodes.as_slice() else {
            panic!("expected the edited and staged-only nodes");
        };
        let mut picker = HomePicker {
            address_hits: Some(address_matches(&effective, "edited.example")),
            ..Default::default()
        };
        assert!(picker.matching("edited.example", edited));
        picker.address_hits = None;
        assert!(picker.matching("madrid", edited));
        assert!(!picker.matching("paris", edited));
        assert!(address_matches(&saved, "new.example").is_empty());
        picker.address_hits = Some(address_matches(&effective, "new.example"));
        assert!(!picker.matching("new.example", edited));
        assert!(picker.matching("new.example", added));
        picker.address_hits = None;
        assert!(picker.matching("tailscale", added));

        let row = staged_node_row(added, Lang::EnUS, "Mesh", card_flag(added, None));
        assert_eq!(row.id.as_str(), "added");
        assert!(!row.has_flag);
        assert_eq!(
            row.pending_label.as_str(),
            words(Lang::EnUS, "home", "stagedOnlyBadge")
        );
        assert!(!row.confirmed_runtime_exit);
        assert!(!row.selection_already_current);
        assert!(row.saved_label.is_empty());
    }

    #[cfg(desktop)]
    #[test]
    fn endpoint_flags_follow_the_card_group_without_changing_the_home_picker() {
        let saved = SlintSavedNodes::project(&json!({
            "subscriptions": [],
            "servers": [
                {"id":"ts","name":"🇯🇵 Tokyo","protocol":"tailscale"},
                {"id":"oc","name":"🇯🇵 Tokyo","protocol":"openconnect"},
                {"id":"proxy","name":"🇯🇵 Tokyo","protocol":"socks"}
            ]
        }))
        .unwrap();
        let [mesh, endpoint, proxy] = &saved.nodes[..] else {
            panic!()
        };
        assert!(desktop_flag(mesh).is_some());
        assert!(card_flag(mesh, Some("sub")).is_none());
        assert!(card_flag(endpoint, None).is_none());
        assert!(card_flag(endpoint, Some("sub")).is_some());
        assert!(card_flag(proxy, None).is_some());
    }

    #[test]
    fn home_shows_the_selected_endpoint_or_tailnet_exit() {
        let v6 = json!({"address":"2001:db8::1", "port":443});
        assert_eq!(exit_address(&v6).as_str(), "[2001:db8::1]:443");
        let ts = json!({"tailscaleSettings":{"exitNode":"office"}});
        assert_eq!(exit_address(&ts).as_str(), "office");
    }
}
