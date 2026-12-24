//! Non-secret settings the user has submitted but has not saved.
use super::{
    deny_inside_projection, ConfigManager, PreparedConfigEdit, StagedNodeMask, StagedPendingMarker,
    STAGED_PENDING_FILE, STAGED_PENDING_VERSION,
};
use polaris_store::fs::{durable_remove, ConfigFs, StdFs};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

mod nodes;
use nodes::NodeEdit;
mod routing;
use routing::RoutingEdit;
pub(crate) use routing::StagedRoutingScope;

#[derive(Clone, Copy)]
pub(crate) enum RoutingPlacement<'a> {
    Prepared,
    DefaultFirst,
    BeforePending(&'a str),
    ReviseApplication(&'a str),
}

const VERSION: u8 = 2;
const NETWORK_PROFILES: &str = "networkProfiles";
const REGION_ROUTING: &str = "regionRouting";
const TRAFFIC_MODE: &str = "proxyMode";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StagedSettingsScope {
    Network,
    NetworkProfiles,
    RegionRouting,
    TrafficMode,
}

impl StagedSettingsScope {
    fn paths(self) -> &'static [&'static str] {
        match self {
            Self::Network => NETWORK_FIELDS,
            Self::NetworkProfiles => &[NETWORK_PROFILES],
            Self::RegionRouting => &[REGION_ROUTING],
            Self::TrafficMode => &[TRAFFIC_MODE],
        }
    }
}
const NETWORK_FIELDS: &[&str] = &[
    "mixedPort",
    "allowLan",
    "blockQuic",
    "tlsFragment",
    "interruptConnectionsOnSwitch",
    "enableIPv6",
    "webrtcLeakProtection",
    "blockBrowserDoh",
    "browserDohList",
    "fakeIpFilter",
    "fakeIpFilterList",
    "bypassLAN",
    "bypassLANList",
    "singboxDashboard",
    "speedTestUrl",
    "utlsPolicy",
    "networkInterfaces.direct",
    "networkInterfaces.proxy",
    "logLevel",
    "disableLogFile",
    "tunConfig.mtu",
    "tunConfig.autoRoute",
    "tunConfig.strictRoute",
    "tunConfig.udpNatType",
    "tunConfig.inboundExcludeCidrs",
    "tunConfig.neighborDomains",
    "tunConfig.macFilterMode",
    "tunConfig.macFilterList",
    "dnsConfig.takeoverSystemDns",
    "dnsConfig.optimisticCache",
    "dnsConfig.dnsTimeoutMs",
    "dnsConfig.domesticDns",
    "dnsConfig.foreignDns",
    "dnsConfig.nodeResolverSingle",
    "dnsConfig.nodeResolverPool",
    "dnsConfig.nodeResolverCustom",
    "dnsConfig.resolveNodeDomainsAhead",
    "dnsConfig.enableFakeIp",
    "dnsConfig.fakeIpTunAutoEnable",
    "dnsDefaults.unmatchedAction",
    "dnsDefaults.realQueryFallbackAction",
    "dnsDefaults.connectionResolution",
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct StagedSettingsField(String);

impl StagedSettingsField {
    pub(crate) fn path(&self) -> &str {
        &self.0
    }

    fn group(&self) -> Self {
        let path = match self.path() {
            "dnsConfig.fakeIpTunAutoEnable" | "dnsDefaults.unmatchedAction" => {
                "dnsConfig.enableFakeIp"
            }
            "dnsConfig.nodeResolverCustom" => "dnsConfig.nodeResolverPool",
            path => path,
        };
        Self(path.into())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StagedSettingsSnapshot {
    pub(crate) revision: u64,
    pub(crate) fields: Vec<StagedSettingsField>,
    pub(crate) legacy_pending: bool,
    node_labels: BTreeMap<StagedSettingsField, StagedNodeLabel>,
}

impl StagedSettingsSnapshot {
    pub(crate) fn node_label(&self, field: &StagedSettingsField) -> Option<&StagedNodeLabel> {
        self.node_labels.get(field)
    }

    pub(crate) fn clear_node_labels(&mut self) {
        self.node_labels.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagedNodeAction {
    Add,
    Edit,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedNodeLabel {
    pub(crate) action: StagedNodeAction,
    pub(crate) name: Option<String>,
    pub(crate) count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StagedSettingsDiscard {
    Field(StagedSettingsField),
    Fields(Vec<StagedSettingsField>),
    All,
    Legacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagedSettingsError {
    Conflict,
    Blocked,
    Unsupported,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedSettingsConflict {
    pub(crate) draft_revision: u64,
    pub(crate) saved_revision: u64,
    pub(crate) fields: Vec<StagedSettingsField>,
    node_labels: BTreeMap<StagedSettingsField, StagedNodeLabel>,
}

impl StagedSettingsConflict {
    pub(crate) fn node_label(&self, field: &StagedSettingsField) -> Option<&StagedNodeLabel> {
        self.node_labels.get(field)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedSettingsResolution {
    pub(crate) saved_revision: u64,
    pub(crate) use_mine: Vec<StagedSettingsField>,
}

pub(crate) enum StagedSettingsCommit {
    Empty,
    Conflict(StagedSettingsConflict),
    Saved {
        revision: u64,
        written: Option<(Value, Value)>,
        cleanup_pending: bool,
    },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
enum FieldValue {
    Missing,
    Present(Value),
}

impl FieldValue {
    fn read(document: &Value, path: &str) -> Self {
        path.split('.')
            .try_fold(document, |value, key| value.get(key))
            .map_or(Self::Missing, |value| Self::Present(value.clone()))
    }

    fn put(&self, document: &mut Value, path: &str) -> Result<(), StagedSettingsError> {
        let mut parent = document
            .as_object_mut()
            .ok_or(StagedSettingsError::Unsupported)?;
        let mut parts = path.split('.').peekable();
        while let Some(key) = parts.next() {
            if parts.peek().is_none() {
                match self {
                    Self::Missing => {
                        parent.remove(key);
                    }
                    Self::Present(value) => {
                        parent.insert(key.into(), value.clone());
                    }
                }
                return Ok(());
            }
            if matches!(self, Self::Missing) && !parent.contains_key(key) {
                return Ok(());
            }
            parent = parent
                .entry(key)
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or(StagedSettingsError::Unsupported)?;
        }
        Err(StagedSettingsError::Unsupported)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Change {
    previous: FieldValue,
    next: FieldValue,
}

pub(crate) struct StagedRoutingChecks<'a> {
    pub(crate) rules: Vec<&'a Value>,
    pub(crate) resource_removals: Vec<(&'a str, bool)>,
    pub(crate) dns_resources_changed: bool,
}

impl<'a> StagedRoutingChecks<'a> {
    fn collect(edits: impl Iterator<Item = &'a RoutingEdit> + Clone) -> Self {
        Self {
            rules: edits.clone().flat_map(RoutingEdit::touched_rules).collect(),
            dns_resources_changed: edits.clone().any(RoutingEdit::changes_dns_resources),
            resource_removals: edits.filter_map(RoutingEdit::removed_resources).collect(),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct StagedSettings {
    revision: u64,
    changes: BTreeMap<StagedSettingsField, Change>,
    legacy: Option<StagedNodeMask>,
    nodes: Vec<NodeEdit>,
    unavailable_nodes: BTreeSet<String>,
    routing: Vec<RoutingEdit>,
    unavailable_routing: bool,
}

fn is_false(v: &bool) -> bool {
    !v
}

#[derive(Serialize, Deserialize)]
struct SavedSettings {
    version: u8,
    changes: BTreeMap<StagedSettingsField, Change>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unavailable_nodes: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    unavailable_routing: bool,
}

impl StagedSettings {
    pub(super) fn load(dir: &Path, clean_exit: bool) -> Self {
        let path = dir.join(STAGED_PENDING_FILE);
        if clean_exit {
            if !StdFs.exists(&path) || durable_remove(&path).is_ok() {
                crate::clean_exit::take(dir);
            }
            return Self::default();
        }
        if !StdFs.exists(&path) {
            return Self::default();
        }
        let raw = StdFs.read_to_string(&path).ok();
        if let Some(saved) = raw
            .as_deref()
            .and_then(|text| serde_json::from_str::<SavedSettings>(text).ok())
            .filter(|saved| {
                saved.version == VERSION
                    && (!saved.changes.is_empty()
                        || !saved.unavailable_nodes.is_empty()
                        || saved.unavailable_routing)
                    && saved.changes.iter().all(|(field, change)| {
                        (NETWORK_FIELDS.contains(&field.path())
                            || matches!(
                                field.path(),
                                NETWORK_PROFILES | REGION_ROUTING | TRAFFIC_MODE
                            ))
                            && safe(field.path(), &change.previous)
                            && safe(field.path(), &change.next)
                    })
            })
        {
            let mut changes = saved.changes;
            if let Some(document) = StdFs
                .read_to_string(&dir.join("config.json"))
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            {
                // A crash after publication can leave a draft whose intent is
                // already on disk. Do not revive that mask before auto-connect.
                changes.retain(|field, change| {
                    FieldValue::read(&document, field.path()) != change.next
                });
                if changes.is_empty()
                    && saved.unavailable_nodes.is_empty()
                    && !saved.unavailable_routing
                {
                    let _ = durable_remove(&path);
                }
            }
            return Self {
                changes,
                unavailable_nodes: saved.unavailable_nodes,
                unavailable_routing: saved.unavailable_routing,
                ..Self::default()
            };
        }
        let marker = raw
            .as_deref()
            .and_then(|text| serde_json::from_str::<StagedPendingMarker>(text).ok())
            .filter(|marker| marker.version == STAGED_PENDING_VERSION);
        let scope_known = marker.is_some();
        Self::legacy(Some(StagedNodeMask {
            pending: true,
            scope_known,
            node_ids: marker.map(|marker| marker.node_ids).unwrap_or_default(),
        }))
    }

    pub(super) fn legacy(legacy: Option<StagedNodeMask>) -> Self {
        Self {
            legacy,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn set_legacy(&mut self, legacy: Option<StagedNodeMask>) -> bool {
        if !self.changes.is_empty()
            || !self.nodes.is_empty()
            || !self.unavailable_nodes.is_empty()
            || !self.routing.is_empty()
            || self.unavailable_routing
        {
            return false;
        }
        if self.legacy != legacy {
            self.revision = self.revision.saturating_add(1);
            self.legacy = legacy;
        }
        true
    }

    pub(super) fn pending(&self) -> bool {
        self.unavailable()
            || !self.changes.is_empty()
            || !self.nodes.is_empty()
            || !self.routing.is_empty()
    }

    fn unavailable(&self) -> bool {
        self.legacy.is_some() || !self.unavailable_nodes.is_empty() || self.unavailable_routing
    }

    fn node_ids(&self) -> BTreeSet<String> {
        self.nodes
            .iter()
            .flat_map(NodeEdit::ids)
            .map(str::to_owned)
            .chain(self.unavailable_nodes.iter().cloned())
            .collect()
    }

    pub(super) fn mask(&self) -> StagedNodeMask {
        self.legacy.clone().unwrap_or_else(|| StagedNodeMask {
            pending: self.pending(),
            scope_known: true,
            node_ids: self.node_ids(),
        })
    }

    fn routing_candidate(&self, saved: &Value) -> Result<Value, StagedSettingsError> {
        let mut effective = saved.clone();
        if let Some(profile) = self
            .changes
            .get(&StagedSettingsField(NETWORK_PROFILES.into()))
        {
            profile.next.put(&mut effective, NETWORK_PROFILES)?;
        }
        for node in &self.nodes {
            node.overlay(&mut effective)?;
        }
        for routed in &self.routing {
            routed.overlay(&mut effective)?;
        }
        Ok(effective)
    }

    fn snapshot(&self) -> StagedSettingsSnapshot {
        StagedSettingsSnapshot {
            revision: self.revision,
            fields: self
                .changes
                .keys()
                .map(StagedSettingsField::group)
                .chain(self.nodes.iter().map(NodeEdit::field))
                .chain(self.routing.iter().map(RoutingEdit::field))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            legacy_pending: self.unavailable(),
            node_labels: self
                .nodes
                .iter()
                .map(|edit| (edit.field(), edit.label()))
                .collect(),
        }
    }

    fn in_revision(&self, expected: u64) -> Result<(), StagedSettingsError> {
        if self.revision == expected {
            Ok(())
        } else {
            Err(StagedSettingsError::Conflict)
        }
    }

    fn persist(&self, dir: &Path) -> Result<(), StagedSettingsError> {
        let path = dir.join(STAGED_PENDING_FILE);
        let unavailable_nodes = self.node_ids();
        let unavailable_routing = self.unavailable_routing || !self.routing.is_empty();
        if self.changes.is_empty() && unavailable_nodes.is_empty() && !unavailable_routing {
            if StdFs.exists(&path) {
                durable_remove(&path).map_err(|_| StagedSettingsError::Failed)?;
            }
        } else {
            let content = serde_json::to_string(&SavedSettings {
                version: VERSION,
                changes: self.changes.clone(),
                unavailable_nodes,
                unavailable_routing,
            })
            .map_err(|_| StagedSettingsError::Failed)?;
            StdFs
                .write_atomic(&path, &content)
                .map_err(|_| StagedSettingsError::Failed)?;
        }
        Ok(())
    }

    fn publish(
        &mut self,
        dir: &Path,
        mut next: Self,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        if *self != next {
            next.revision = self
                .revision
                .checked_add(1)
                .ok_or(StagedSettingsError::Failed)?;
            next.persist(dir)?;
            *self = next;
        }
        Ok(self.snapshot())
    }
}

impl ConfigManager {
    /// A busy writer must not block the view or be mistaken for a clean draft.
    pub(crate) fn staged_settings_revision(&self) -> Option<u64> {
        self.staged_settings
            .try_read()
            .ok()
            .map(|draft| draft.revision)
    }

    pub(crate) fn staged_settings_snapshot(
        &self,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        self.staged_settings
            .read()
            .map(|staged| staged.snapshot())
            .map_err(|_| StagedSettingsError::Failed)
    }

    pub(crate) fn overlay_staged_settings(
        &self,
        saved: &mut Value,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        let staged = self
            .staged_settings
            .read()
            .map_err(|_| StagedSettingsError::Failed)?;
        for (field, change) in &staged.changes {
            change.next.put(saved, field.path())?;
        }
        for edit in &staged.nodes {
            edit.overlay(saved)?;
        }
        for edit in &staged.routing {
            edit.overlay(saved)?;
        }
        Ok(staged.snapshot())
    }

    pub(crate) fn accept_routing_settings_edit(
        &self,
        edit: &PreparedConfigEdit,
        expected: Option<u64>,
        scope: StagedRoutingScope,
        placement: RoutingPlacement<'_>,
        validate: impl FnOnce(&Value, &Value, StagedRoutingChecks<'_>) -> bool,
        admit: impl FnOnce() -> bool,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        deny_inside_projection("accept_routing_settings_edit");
        let incoming = RoutingEdit::from_prepared(
            scope,
            edit,
            matches!(placement, RoutingPlacement::DefaultFirst),
        )?;
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        if self.saved_revision() != edit.revision
            || self
                .load_full_under_write_lock()
                .map_err(|_| StagedSettingsError::Failed)?
                != edit.previous
            || self.saved_revision() != edit.revision
        {
            return Err(StagedSettingsError::Conflict);
        }
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        if let Some(expected) = expected {
            staged.in_revision(expected)?;
        }
        if staged.unavailable() || !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        if let RoutingPlacement::ReviseApplication(id) = placement {
            if expected.is_none()
                || scope != StagedRoutingScope::Application
                || incoming
                    .as_ref()
                    .is_some_and(|item| !item.is_application(id))
            {
                return Err(StagedSettingsError::Unsupported);
            }
            let index = staged
                .routing
                .iter()
                .position(|item| item.is_application(id))
                .ok_or(StagedSettingsError::Conflict)?;
            if staged
                .routing
                .iter()
                .any(|item| item.is_application(id) && item.conflicts_with(&edit.previous))
            {
                return Err(StagedSettingsError::Conflict);
            }
            let mut next = staged.clone();
            next.routing.retain(|item| !item.is_application(id));
            if let Some(incoming) = incoming {
                if next.routing.iter().any(|item| item.collides(&incoming)) {
                    return Err(StagedSettingsError::Conflict);
                }
                next.routing.insert(index, incoming);
            }
            let effective = next.routing_candidate(&edit.previous)?;
            let checks = StagedRoutingChecks::collect(next.routing.iter());
            if !validate(&edit.previous, &effective, checks) {
                return Err(StagedSettingsError::Conflict);
            }
            return staged.publish(&self.dir, next);
        }
        let Some(mut incoming) = incoming else {
            return Ok(staged.snapshot());
        };
        let mut effective = staged.routing_candidate(&edit.previous)?;
        if let RoutingPlacement::BeforePending(anchor) = placement {
            incoming.insert_before_pending(&edit.previous, &effective, anchor)?;
        }
        if staged.routing.iter().any(|old| old.collides(&incoming)) {
            return Err(StagedSettingsError::Conflict);
        }
        incoming.overlay(&mut effective)?;
        let checks =
            StagedRoutingChecks::collect(staged.routing.iter().chain(std::iter::once(&incoming)));
        if !validate(&edit.previous, &effective, checks) {
            return Err(StagedSettingsError::Conflict);
        }
        if expected.is_none() {
            return Ok(staged.snapshot());
        }
        let mut next = staged.clone();
        next.routing.push(incoming);
        staged.publish(&self.dir, next)
    }

    pub(crate) fn revise_staged_rule(
        &self,
        (saved, revision): (&Value, u64),
        expected: u64,
        scope: StagedRoutingScope,
        value: &Value,
        validate: impl FnOnce(&Value, &Value, StagedRoutingChecks<'_>) -> bool,
        admit: impl FnOnce() -> bool,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        deny_inside_projection("revise_staged_rule");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        if self.saved_revision() != revision
            || &self
                .load_full_under_write_lock()
                .map_err(|_| StagedSettingsError::Failed)?
                != saved
            || self.saved_revision() != revision
        {
            return Err(StagedSettingsError::Conflict);
        }
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        staged.in_revision(expected)?;
        if staged.unavailable() || !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        let mut next = staged.clone();
        for index in 0..next.routing.len() {
            let edit = &mut next.routing[index];
            if edit.revise_rule(scope, value, saved)?.is_none() {
                continue;
            }
            if edit.is_empty() {
                next.routing.remove(index);
            }
            let effective = next.routing_candidate(saved)?;
            let checks = StagedRoutingChecks::collect(next.routing.iter());
            if !validate(saved, &effective, checks) {
                return Err(StagedSettingsError::Conflict);
            }
            return staged.publish(&self.dir, next);
        }
        Err(StagedSettingsError::Conflict)
    }

    pub(crate) fn stage_settings_edit(
        &self,
        edit: &PreparedConfigEdit,
        expected: u64,
        scope: StagedSettingsScope,
        admit: impl FnOnce() -> bool,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        deny_inside_projection("stage_settings_edit");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        if self.saved_revision() != edit.revision
            || self
                .load_full_under_write_lock()
                .map_err(|_| StagedSettingsError::Failed)?
                != edit.previous
            || self.saved_revision() != edit.revision
        {
            return Err(StagedSettingsError::Conflict);
        }
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        staged.in_revision(expected)?;
        if staged.unavailable() || !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        let paths = scope.paths();
        if scope == StagedSettingsScope::NetworkProfiles
            && staged
                .changes
                .contains_key(&StagedSettingsField(NETWORK_PROFILES.into()))
        {
            return Err(StagedSettingsError::Conflict);
        }

        // Network settings prepare the displayed draft, including undo to D.
        // The scene editor submits a targeted change against D and must never
        // clear another settings page's entries.
        let mut expected_candidate = edit.previous.clone();
        let mut next = staged.clone();
        next.changes
            .retain(|field, _| !paths.contains(&field.path()));
        if scope == StagedSettingsScope::Network {
            for path in [NETWORK_PROFILES, REGION_ROUTING, TRAFFIC_MODE] {
                if let Some(change) = staged.changes.get(&StagedSettingsField(path.into())) {
                    if FieldValue::read(&edit.candidate, path) == change.next {
                        change.next.put(&mut expected_candidate, path)?;
                    }
                }
            }
            if edit.candidate["servers"] != edit.previous["servers"]
                || edit.candidate["selectedServerId"] != edit.previous["selectedServerId"]
            {
                for nodes in &staged.nodes {
                    nodes.overlay(&mut expected_candidate)?;
                }
            }
            if !staged.routing.is_empty() {
                let mut route_view = edit.previous.clone();
                for routing in &staged.routing {
                    routing.overlay(&mut route_view)?;
                }
                let projected = expected_candidate
                    .as_object_mut()
                    .ok_or(StagedSettingsError::Unsupported)?;
                for (key, value) in route_view
                    .as_object()
                    .ok_or(StagedSettingsError::Unsupported)?
                {
                    if edit.previous.get(key) != Some(value)
                        && edit.candidate.get(key) == Some(value)
                    {
                        projected.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        for &path in paths {
            let previous = FieldValue::read(&edit.previous, path);
            let value = FieldValue::read(&edit.candidate, path);
            let field = StagedSettingsField(path.into());
            if let Some(original) = staged
                .changes
                .get(&field)
                .filter(|original| previous != original.previous && previous != original.next)
            {
                if value != original.next {
                    return Err(StagedSettingsError::Conflict);
                }
                value.put(&mut expected_candidate, path)?;
                next.changes.insert(field, original.clone());
                continue;
            }
            if previous == value {
                continue;
            }
            if !safe(path, &previous) || !safe(path, &value) {
                return Err(StagedSettingsError::Unsupported);
            }
            value.put(&mut expected_candidate, path)?;
            next.changes.insert(
                field,
                Change {
                    previous,
                    next: value,
                },
            );
        }
        if expected_candidate != edit.candidate {
            return Err(StagedSettingsError::Unsupported);
        }
        staged.publish(&self.dir, next)
    }

    pub(crate) fn stage_server_edit(
        &self,
        edit: &PreparedConfigEdit,
        expected: u64,
        discard_additions: &[StagedSettingsField],
        admit: impl FnOnce() -> bool,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        deny_inside_projection("stage_server_edit");
        let incoming = NodeEdit::from_prepared(edit)?;
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        if self.saved_revision() != edit.revision
            || self
                .load_full_under_write_lock()
                .map_err(|_| StagedSettingsError::Failed)?
                != edit.previous
            || self.saved_revision() != edit.revision
        {
            return Err(StagedSettingsError::Conflict);
        }
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        staged.in_revision(expected)?;
        if staged.unavailable() || !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        let mut next = staged.clone();
        if !discard_additions.is_empty() {
            if discard_additions.iter().any(|field| {
                !next.nodes.iter().any(|draft| {
                    draft.field() == *field && draft.label().action == StagedNodeAction::Add
                })
            }) {
                return Err(StagedSettingsError::Conflict);
            }
            next.nodes
                .retain(|draft| !discard_additions.contains(&draft.field()));
        }
        if next.nodes.iter().any(|existing| {
            incoming.iter().any(|next| {
                existing.affects_dependency(next, &edit.previous)
                    || next.affects_dependency(existing, &edit.previous)
            })
        }) {
            return Err(StagedSettingsError::Conflict);
        }
        next.nodes.extend(incoming);
        staged.publish(&self.dir, next)
    }

    pub(crate) fn discard_staged_settings(
        &self,
        expected: u64,
        discard: StagedSettingsDiscard,
        admit: impl FnOnce() -> bool,
    ) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        staged.in_revision(expected)?;
        if !admit() || staged.unavailable() && discard != StagedSettingsDiscard::Legacy {
            return Err(StagedSettingsError::Blocked);
        }
        let mut next = staged.clone();
        match discard {
            StagedSettingsDiscard::Legacy => {
                next.legacy = None;
                next.unavailable_nodes.clear();
                next.unavailable_routing = false;
            }
            StagedSettingsDiscard::All => {
                next.changes.clear();
                next.nodes.clear();
                next.routing.clear();
            }
            StagedSettingsDiscard::Field(field) => {
                next.changes.retain(|path, _| path.group() != field);
                next.nodes.retain(|edit| edit.field() != field);
                next.routing.retain(|edit| edit.field() != field);
            }
            StagedSettingsDiscard::Fields(fields) => {
                let available: BTreeSet<_> = staged.snapshot().fields.into_iter().collect();
                if fields.iter().any(|field| !available.contains(field)) {
                    return Err(StagedSettingsError::Conflict);
                }
                let discard: BTreeSet<_> = fields.into_iter().collect();
                next.changes
                    .retain(|path, _| !discard.contains(&path.group()));
                next.nodes.retain(|edit| !discard.contains(&edit.field()));
                next.routing.retain(|edit| !discard.contains(&edit.field()));
            }
        }
        staged.publish(&self.dir, next)
    }
    pub(crate) fn commit_staged_settings(
        &self,
        expected: u64,
        resolution: Option<StagedSettingsResolution>,
        normalize: impl FnOnce(&Value, &mut Value),
        validate_delete: impl FnOnce(&Value, &HashSet<&str>, Option<&str>) -> bool,
        validate_routing: impl FnOnce(&Value, &Value, StagedRoutingChecks<'_>) -> bool,
        admit: impl Fn() -> bool,
    ) -> Result<StagedSettingsCommit, StagedSettingsError> {
        deny_inside_projection("commit_staged_settings");
        let _writer = self
            .write_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        let previous = self
            .load_full_under_write_lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        let saved_revision = self.saved_revision();
        let mut staged = self
            .staged_settings
            .write()
            .map_err(|_| StagedSettingsError::Failed)?;
        staged.in_revision(expected)?;
        if staged.unavailable() || !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        if !staged.pending() {
            return Ok(StagedSettingsCommit::Empty);
        }
        let overlap = staged
            .changes
            .iter()
            .filter_map(|(field, change)| {
                let disk = FieldValue::read(&previous, field.path());
                (disk != change.previous && disk != change.next).then(|| field.group())
            })
            .chain(
                staged
                    .nodes
                    .iter()
                    .filter(|edit| edit.conflicts_with(&previous))
                    .map(NodeEdit::field),
            )
            .chain(
                staged
                    .routing
                    .iter()
                    .filter(|edit| edit.conflicts_with(&previous))
                    .map(RoutingEdit::field),
            )
            .collect::<BTreeSet<_>>();
        let accepted = resolution.filter(|resolution| {
            resolution.saved_revision == saved_revision
                && resolution
                    .use_mine
                    .iter()
                    .all(|field| overlap.contains(field))
        });
        if !overlap.is_empty() && accepted.is_none() {
            let node_labels = staged
                .nodes
                .iter()
                .filter_map(|edit| {
                    let field = edit.field();
                    overlap.contains(&field).then(|| (field, edit.label()))
                })
                .collect();
            return Ok(StagedSettingsCommit::Conflict(StagedSettingsConflict {
                draft_revision: expected,
                saved_revision,
                fields: overlap.into_iter().collect(),
                node_labels,
            }));
        }
        let mut next = previous.clone();
        for (field, change) in &staged.changes {
            let group = field.group();
            if !overlap.contains(&group)
                || accepted
                    .as_ref()
                    .is_some_and(|r| r.use_mine.contains(&group))
            {
                change.next.put(&mut next, field.path())?;
            }
        }
        let applied = staged
            .nodes
            .iter()
            .filter(|edit| {
                let field = edit.field();
                !overlap.contains(&field)
                    || accepted
                        .as_ref()
                        .is_some_and(|r| r.use_mine.contains(&field))
            })
            .collect::<Vec<_>>();
        for edit in &applied {
            edit.overlay(&mut next)?;
        }
        let routing = staged.routing.iter().filter(|edit| {
            let field = edit.field();
            !overlap.contains(&field)
                || accepted
                    .as_ref()
                    .is_some_and(|r| r.use_mine.contains(&field))
        });
        for edit in routing.clone() {
            edit.overlay(&mut next)?;
        }
        if !validate_routing(&previous, &next, StagedRoutingChecks::collect(routing)) {
            return Err(StagedSettingsError::Conflict);
        }
        nodes::validate_apply(&applied, &previous, &next, validate_delete)?;
        let cleared = StagedSettings {
            revision: staged.revision,
            ..StagedSettings::default()
        };
        if next == previous {
            staged.publish(&self.dir, cleared)?;
            return Ok(StagedSettingsCommit::Saved {
                revision: saved_revision,
                written: None,
                cleanup_pending: false,
            });
        }
        normalize(&previous, &mut next);
        let next = self
            .canonicalize_untrusted_under_write_lock(&next)
            .map_err(|_| StagedSettingsError::Failed)?;
        let _deletions = self
            .deferred_delete_lock
            .lock()
            .map_err(|_| StagedSettingsError::Failed)?;
        if !admit() {
            return Err(StagedSettingsError::Blocked);
        }
        let current = self
            .save_canonical_deferred_cleanup_locked(&previous, next, &[], |_| {})
            .map_err(|_| StagedSettingsError::Failed)?;
        let cleanup_pending = staged.publish(&self.dir, cleared).is_err();
        Ok(StagedSettingsCommit::Saved {
            revision: self.saved_revision(),
            written: Some((previous, current)),
            cleanup_pending,
        })
    }
}

fn safe(path: &str, value: &FieldValue) -> bool {
    let FieldValue::Present(value) = value else {
        return true;
    };
    match path {
        NETWORK_PROFILES => safe_network_profiles(value),
        TRAFFIC_MODE => matches!(value.as_str(), Some("smart" | "global" | "direct")),
        REGION_ROUTING => {
            value.is_null()
                || value.as_object().is_some_and(|fields| {
                    fields.len() == 3
                        && value["enabled"].is_boolean()
                        && value["reverse"].is_boolean()
                        && value["region"].as_str().is_some_and(|id| {
                            id.len() == 2 && id.bytes().all(|byte| byte.is_ascii_lowercase())
                        })
                })
        }
        "dnsConfig.domesticDns" | "dnsConfig.foreignDns" => value.as_str().is_some_and(safe_dns),
        "dnsConfig.nodeResolverCustom" => value.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row.as_object().is_some_and(|row| {
                    row.len() == 2
                        && row.get("id").and_then(Value::as_str).is_some_and(safe_name)
                        && row
                            .get("spec")
                            .and_then(Value::as_str)
                            .is_some_and(safe_dns)
                })
            })
        }),
        "dnsConfig.nodeResolverSingle" | "networkInterfaces.direct" | "networkInterfaces.proxy" => {
            value.as_str().is_some_and(safe_name)
        }
        "dnsConfig.nodeResolverPool" => value
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row.as_str().is_some_and(safe_name))),
        "speedTestUrl" => value.as_str().is_some_and(|text| {
            reqwest::Url::parse(text).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && matches!(url.path(), "/" | "/generate_204" | "/gen_204")
            })
        }),
        "utlsPolicy" => value.as_str().is_some_and(|value| {
            matches!(value, "follow" | "default")
                || polaris_config_engine::user_config::utls::SUPPORTED_PROFILES.contains(&value)
        }),
        "logLevel" => {
            serde_json::from_value::<polaris_config_engine::user_config::LogLevel>(value.clone())
                .is_ok()
        }
        "browserDohList"
        | "fakeIpFilterList"
        | "bypassLANList"
        | "tunConfig.inboundExcludeCidrs" => value.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row.as_str()
                    .is_some_and(|text| !text.contains(['@', '?', '#']))
            })
        }),
        "tunConfig.udpNatType" => matches!(
            value.as_str(),
            Some("fullCone" | "restrictedCone" | "portRestrictedCone")
        ),
        "tunConfig.neighborDomains" | "tunConfig.macFilterList" => {
            use polaris_config_engine::user_config::neighbor::{
                is_valid_mac_address, is_valid_neighbor_domain,
            };

            let validate = if path == "tunConfig.neighborDomains" {
                is_valid_neighbor_domain
            } else {
                is_valid_mac_address
            };
            value
                .as_array()
                .is_some_and(|rows| rows.iter().all(|row| validate(row.as_str())))
        }
        "tunConfig.macFilterMode" => matches!(value.as_str(), Some("include" | "exclude")),
        "dnsDefaults.connectionResolution" => {
            matches!(value.as_str(), Some("preserveDomain" | "dnsRules"))
        }
        "webrtcLeakProtection" => matches!(value.as_str(), Some("off" | "proxy" | "block")),
        "dnsDefaults.unmatchedAction" => safe_dns_policy_action(value, true, true),
        "dnsDefaults.realQueryFallbackAction" => safe_dns_policy_action(value, false, false),
        "mixedPort" | "tunConfig.mtu" | "dnsConfig.dnsTimeoutMs" => value.is_number(),
        _ => value.is_boolean(),
    }
}

fn safe_dns_policy_action(value: &Value, allow_group: bool, allow_hosts: bool) -> bool {
    let Some(action) = value.as_object() else {
        return false;
    };
    match value["type"].as_str() {
        Some("server") => action.len() == 2 && value["serverId"].as_str().is_some(),
        Some("reject") => {
            action.len() == 1
                || action.len() == 2 && matches!(value["method"].as_str(), Some("default" | "drop"))
        }
        Some("fakeIp") if allow_group => action.len() == 1,
        Some("group") if allow_group => action.len() == 2 && value["groupId"].as_str().is_some(),
        Some("hostsFirst") if allow_hosts => {
            action.len() == 3
                && value["hostsServerId"].as_str().is_some()
                && safe_dns_policy_action(&value["fallback"], true, false)
        }
        _ => false,
    }
}

fn safe_name(text: &str) -> bool {
    text.len() <= 128
        && !text.contains(['@', '?', '#', '/', '\\'])
        && !text.chars().any(char::is_control)
}

fn safe_dns(text: &str) -> bool {
    use polaris_config_engine::user_config::dns_spec::parse_dns_server_spec;
    if text.len() > 512 || text.contains(['@', '?', '#', '%', '\\']) {
        return false;
    }
    parse_dns_server_spec(Some(text)).is_some_and(|parsed| {
        parsed
            .path
            .as_deref()
            .is_none_or(|path| path == "/dns-query")
            && parsed
                .server
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_'))
    })
}

fn safe_network_profiles(value: &Value) -> bool {
    use polaris_config_engine::user_config::network_profile::{is_valid_wifi_ssid, NetworkProfile};
    value.as_array().is_some_and(|rows| {
        rows.iter().all(|row| {
            let Ok(profile) = serde_json::from_value::<NetworkProfile>(row.clone()) else {
                return false;
            };
            !profile.id.trim().is_empty()
                && profile
                    .criteria
                    .ssids
                    .iter()
                    .all(|ssid| is_valid_wifi_ssid(ssid))
                && row.as_object().is_some_and(|row| {
                    row.keys()
                        .all(|key| matches!(key.as_str(), "id" | "name" | "enabled" | "match"))
                        && row.get("match").is_none_or(|criteria| {
                            criteria
                                .as_object()
                                .is_some_and(|criteria| criteria.keys().all(|key| key == "ssids"))
                        })
                })
        })
    })
}

pub(crate) fn sync_traffic_rules_projection(config: &mut Value) {
    let traffic = config
        .get("trafficRules")
        .or_else(|| config.get("policyRules"))
        .or_else(|| config.get("customRules"))
        .and_then(Value::as_array)
        .cloned();
    let Some(traffic) = traffic else {
        return;
    };
    if let Some(root) = config.as_object_mut() {
        root.insert("trafficRules".to_string(), Value::Array(traffic.clone()));
        root.insert("policyRules".to_string(), Value::Array(traffic.clone()));
        root.insert("customRules".to_string(), Value::Array(traffic));
        root.insert("configSchemaVersion".to_string(), Value::from(4));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::config::Decision;
    use serde_json::json;

    #[test]
    fn network_stage_survives_window_owner_and_reopen_without_writing_the_saved_value() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let saved = config.current().unwrap();
        let desired = !saved["blockQuic"].as_bool().unwrap_or(false);
        let (_, edit) = config
            .prepare_config_edit(|cfg| {
                cfg["blockQuic"] = json!(desired);
                Decision::Write(())
            })
            .unwrap();
        let edit = edit.unwrap();
        let result = config
            .stage_settings_edit(&edit, 0, StagedSettingsScope::Network, || true)
            .unwrap();
        assert_eq!(
            result.fields.first().map(StagedSettingsField::path),
            Some("blockQuic")
        );
        assert_eq!(config.current().unwrap(), saved);
        assert!(config.has_staged_pending());
        assert!(config.staged_node_mask().scope_known);
        assert!(config.staged_node_mask().node_ids.is_empty());
        assert_eq!(
            config.discard_staged_settings(0, StagedSettingsDiscard::All, || true),
            Err(StagedSettingsError::Conflict)
        );
        drop(config);

        let config = ConfigManager::new(dir.path().into());
        let mut effective = config.current().unwrap();
        let recovered = config.overlay_staged_settings(&mut effective).unwrap();
        assert!(!recovered.legacy_pending);
        assert_eq!(effective["blockQuic"], desired);
        config
            .discard_staged_settings(recovered.revision, StagedSettingsDiscard::All, || true)
            .unwrap();
        assert!(!ConfigManager::new(dir.path().into()).has_staged_pending());
    }

    #[test]
    fn staged_dns_and_lan_fields_replay_and_discard_independently() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let saved = config.current().unwrap();
        let (_, edit) = config
            .prepare_config_edit(|cfg| {
                cfg["dnsDefaults"]["connectionResolution"] = json!("dnsRules");
                cfg["dnsDefaults"]["realQueryFallbackAction"] =
                    json!({"type":"reject","method":"default"});
                cfg["tunConfig"]["neighborDomains"] = json!([".lan"]);
                cfg["tunConfig"]["macFilterMode"] = json!("exclude");
                cfg["tunConfig"]["macFilterList"] = json!(["02:11:22:33:44:55"]);
                Decision::Write(())
            })
            .unwrap();
        let staged = config
            .stage_settings_edit(&edit.unwrap(), 0, StagedSettingsScope::Network, || true)
            .unwrap();
        assert_eq!(staged.fields.len(), 5);
        let (_, next) = config
            .prepare_config_edit(|cfg| {
                config.overlay_staged_settings(cfg).unwrap();
                cfg["tunConfig"]["neighborDomains"] = json!([".lan", ".home.arpa"]);
                Decision::Write(())
            })
            .unwrap();
        config
            .stage_settings_edit(
                &next.unwrap(),
                staged.revision,
                StagedSettingsScope::Network,
                || true,
            )
            .unwrap();
        assert_eq!(config.current().unwrap(), saved);
        drop(config);

        let recovered = ConfigManager::new(dir.path().into());
        let mut effective = recovered.current().unwrap();
        let staged = recovered.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["dnsDefaults"]["connectionResolution"], "dnsRules");
        assert_eq!(
            effective["dnsDefaults"]["realQueryFallbackAction"]["type"],
            "reject"
        );
        assert_eq!(
            effective["tunConfig"]["neighborDomains"],
            json!([".lan", ".home.arpa"])
        );
        assert_eq!(effective["tunConfig"]["macFilterMode"], "exclude");
        assert_eq!(
            effective["tunConfig"]["macFilterList"],
            json!(["02:11:22:33:44:55"])
        );
        recovered
            .discard_staged_settings(
                staged.revision,
                StagedSettingsDiscard::Field(StagedSettingsField("tunConfig.macFilterMode".into())),
                || true,
            )
            .unwrap();
        let mut effective = recovered.current().unwrap();
        let staged = recovered.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(staged.fields.len(), 4);
        assert_eq!(
            effective["tunConfig"]["macFilterMode"],
            saved["tunConfig"]["macFilterMode"]
        );
        assert_eq!(
            effective["tunConfig"]["macFilterList"],
            json!(["02:11:22:33:44:55"])
        );
        assert_eq!(
            effective["tunConfig"]["neighborDomains"],
            json!([".lan", ".home.arpa"])
        );
        assert_eq!(effective["dnsDefaults"]["connectionResolution"], "dnsRules");
        assert_eq!(
            effective["dnsDefaults"]["realQueryFallbackAction"]["type"],
            "reject"
        );
    }

    #[test]
    fn credential_rotation_is_not_written_to_the_draft_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let (_, edit) = config
            .prepare_config_edit(|cfg| {
                cfg["clashApiSecret"] = json!("not-a-real-credential");
                Decision::Write(())
            })
            .unwrap();
        assert_eq!(
            config.stage_settings_edit(&edit.unwrap(), 0, StagedSettingsScope::Network, || true),
            Err(StagedSettingsError::Unsupported)
        );
        assert!(!dir.path().join(STAGED_PENDING_FILE).exists());
    }

    #[test]
    fn legacy_marker_requires_an_explicit_discard() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(STAGED_PENDING_FILE), "").unwrap();
        let config = ConfigManager::new(dir.path().into());
        let stage = config.staged_settings_snapshot().unwrap();
        assert!(stage.legacy_pending);
        assert!(!config.staged_node_mask().scope_known);
        assert_eq!(
            config.discard_staged_settings(stage.revision, StagedSettingsDiscard::All, || true),
            Err(StagedSettingsError::Blocked)
        );
        let reset = config
            .discard_staged_settings(stage.revision, StagedSettingsDiscard::Legacy, || true)
            .unwrap();
        assert!(!reset.legacy_pending);
        assert!(!config.has_staged_pending());
    }

    #[test]
    fn save_rebases_independent_fields_and_requires_current_conflict_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let mut saved = config.current().unwrap();
        saved["mixedPort"] = json!(18880);
        config.save_full(&saved).unwrap();
        let (_, edit) = config
            .prepare_config_edit(|cfg| {
                cfg["mixedPort"] = json!(18881);
                cfg["blockQuic"] = json!(true);
                Decision::Write(())
            })
            .unwrap();
        let stage = config
            .stage_settings_edit(&edit.unwrap(), 0, StagedSettingsScope::Network, || true)
            .unwrap();

        let mut changed = config.current().unwrap();
        changed["mixedPort"] = json!(18882);
        changed["logLevel"] = json!("debug");
        config.save_full(&changed).unwrap();
        let StagedSettingsCommit::Conflict(conflict) = config
            .commit_staged_settings(
                stage.revision,
                None,
                |_, _| {},
                |_, _, _| true,
                |_, _, _| true,
                || true,
            )
            .unwrap()
        else {
            panic!("mixed port overlap must ask for a decision")
        };
        assert_eq!(conflict.fields.len(), 1);
        assert_eq!(conflict.fields[0].path(), "mixedPort");
        assert_eq!(config.current().unwrap()["mixedPort"], 18882);

        changed["mixedPort"] = json!(18883);
        config.save_full(&changed).unwrap();
        let stale = StagedSettingsResolution {
            saved_revision: conflict.saved_revision,
            use_mine: conflict.fields,
        };
        let StagedSettingsCommit::Conflict(current) = config
            .commit_staged_settings(
                stage.revision,
                Some(stale),
                |_, _| {},
                |_, _, _| true,
                |_, _, _| true,
                || true,
            )
            .unwrap()
        else {
            panic!("new saved revision requires a new decision")
        };
        let use_disk = StagedSettingsResolution {
            saved_revision: current.saved_revision,
            use_mine: Vec::new(),
        };
        assert!(matches!(
            config
                .commit_staged_settings(
                    stage.revision,
                    Some(use_disk),
                    |_, _| {},
                    |_, _, _| true,
                    |_, _, _| true,
                    || true
                )
                .unwrap(),
            StagedSettingsCommit::Saved {
                cleanup_pending: false,
                ..
            }
        ));
        let saved = config.current().unwrap();
        assert_eq!(saved["mixedPort"], 18883);
        assert_eq!(saved["logLevel"], "debug");
        assert_eq!(saved["blockQuic"], true);
        assert!(!config.has_staged_pending());
    }

    #[test]
    fn scene_staging_retains_unrelated_network_entries() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let desired = !config.current().unwrap()["blockQuic"]
            .as_bool()
            .unwrap_or(false);
        let (_, network) = config
            .prepare_config_edit(|cfg| {
                cfg["blockQuic"] = json!(desired);
                Decision::Write(())
            })
            .unwrap();
        let staged = config
            .stage_settings_edit(&network.unwrap(), 0, StagedSettingsScope::Network, || true)
            .unwrap();
        let (_, scene) = config
            .prepare_config_edit(|cfg| {
                cfg["networkProfiles"] = json!([{
                    "id": "fixture", "name": "Fixture", "enabled": true,
                    "match": { "ssids": ["Fixture WiFi"] }
                }]);
                Decision::Write(())
            })
            .unwrap();
        let scene = scene.unwrap();
        let staged = config
            .stage_settings_edit(
                &scene,
                staged.revision,
                StagedSettingsScope::NetworkProfiles,
                || true,
            )
            .unwrap();
        assert_eq!(
            staged
                .fields
                .iter()
                .map(StagedSettingsField::path)
                .collect::<Vec<_>>(),
            ["blockQuic", NETWORK_PROFILES]
        );
        assert_eq!(
            config.stage_settings_edit(
                &scene,
                staged.revision,
                StagedSettingsScope::NetworkProfiles,
                || true
            ),
            Err(StagedSettingsError::Conflict)
        );
        let mut effective = config.current().unwrap();
        config.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["networkProfiles"][0]["id"], "fixture");
        assert_eq!(effective["blockQuic"], desired);
    }

    #[test]
    fn region_settings_replace_their_own_draft_and_recover_with_network_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let saved = config.current().unwrap();
        let desired = saved["blockQuic"].as_bool() != Some(true);
        let prepare_region = |id: &str, reverse: bool| {
            config
                .prepare_config_edit(|cfg| {
                    cfg[REGION_ROUTING] =
                        json!({"enabled": true, "region": id, "reverse": reverse});
                    Decision::Write(())
                })
                .unwrap()
                .1
                .unwrap()
        };
        let stage = config
            .stage_settings_edit(
                &prepare_region("ir", false),
                0,
                StagedSettingsScope::RegionRouting,
                || true,
            )
            .unwrap();
        let (_, network) = config
            .prepare_config_edit(|cfg| {
                config.overlay_staged_settings(cfg).unwrap();
                cfg["blockQuic"] = json!(desired);
                Decision::Write(())
            })
            .unwrap();
        let stage = config
            .stage_settings_edit(
                &network.unwrap(),
                stage.revision,
                StagedSettingsScope::Network,
                || true,
            )
            .unwrap();
        let stage = config
            .stage_settings_edit(
                &prepare_region("ru", true),
                stage.revision,
                StagedSettingsScope::RegionRouting,
                || true,
            )
            .unwrap();
        let (_, mode) = config
            .prepare_config_edit(|cfg| {
                cfg[TRAFFIC_MODE] = json!("global");
                Decision::Write(())
            })
            .unwrap();
        let stage = config
            .stage_settings_edit(
                &mode.unwrap(),
                stage.revision,
                StagedSettingsScope::TrafficMode,
                || true,
            )
            .unwrap();
        assert_eq!(
            stage
                .fields
                .iter()
                .map(StagedSettingsField::path)
                .collect::<Vec<_>>(),
            ["blockQuic", TRAFFIC_MODE, REGION_ROUTING]
        );
        assert_eq!(
            config.current().unwrap()[REGION_ROUTING],
            saved[REGION_ROUTING]
        );

        let recovered = ConfigManager::new(dir.path().into());
        let mut effective = recovered.current().unwrap();
        recovered.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["blockQuic"], desired);
        assert_eq!(effective[TRAFFIC_MODE], "global");
        assert_eq!(
            effective[REGION_ROUTING],
            json!({"enabled": true, "region": "ru", "reverse": true})
        );
    }

    #[test]
    fn cold_owner_never_recovers_edits_already_committed_before_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let mut saved = config.current().unwrap();
        let desired = !saved["blockQuic"].as_bool().unwrap_or(false);
        let (_, edit) = config
            .prepare_config_edit(|cfg| {
                cfg["blockQuic"] = json!(desired);
                Decision::Write(())
            })
            .unwrap();
        config
            .stage_settings_edit(&edit.unwrap(), 0, StagedSettingsScope::Network, || true)
            .unwrap();
        saved["blockQuic"] = json!(desired);
        // Simulates a crash between the successful durable commit and draft cleanup.
        config.save_full(&saved).unwrap();
        assert!(dir.path().join(STAGED_PENDING_FILE).exists());
        drop(config);

        let recovered = ConfigManager::new(dir.path().into());
        assert!(!recovered.has_staged_pending());
        assert!(!dir.path().join(STAGED_PENDING_FILE).exists());
    }

    fn manual_node(id: &str) -> Value {
        json!({
            "id": id, "name": id, "protocol": "trojan", "address": "fixture.test",
            "port": 443, "password": "synthetic-stage-password"
        })
    }

    #[test]
    fn imported_nodes_are_individually_revertible_and_the_file_has_no_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let mut saved = config.current().unwrap();
        saved["servers"] = json!([]);
        config.save_full(&saved).unwrap();
        let (_, edit) = config
            .prepare_config_edit(|value| {
                value["servers"] =
                    Value::Array(vec![manual_node("stage-a"), manual_node("stage-b")]);
                Decision::Write(())
            })
            .unwrap();
        let draft = config
            .stage_server_edit(&edit.unwrap(), 0, &[], || true)
            .unwrap();
        assert_eq!(draft.fields.len(), 2);
        assert_eq!(draft.node_label(&draft.fields[0]).unwrap().name, None);
        assert_eq!(
            draft.node_label(&draft.fields[0]).unwrap().action,
            StagedNodeAction::Add
        );
        assert_eq!(
            config.staged_node_mask().node_ids,
            BTreeSet::from(["stage-a".into(), "stage-b".into()])
        );
        assert!(config.current().unwrap()["servers"]
            .as_array()
            .unwrap()
            .is_empty());
        let marker = std::fs::read_to_string(dir.path().join(STAGED_PENDING_FILE)).unwrap();
        assert!(marker.contains("stage-a"));
        assert!(!marker.contains("synthetic-stage-password"));
        config
            .discard_staged_settings(
                draft.revision,
                StagedSettingsDiscard::Field(draft.fields[0].clone()),
                || true,
            )
            .unwrap();
        let mut effective = config.current().unwrap();
        config.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["servers"][0]["id"], "stage-b");
        assert_eq!(effective["servers"].as_array().unwrap().len(), 1);
        drop(config);

        let recovered = ConfigManager::new(dir.path().into());
        assert_eq!(
            recovered.staged_node_mask().node_ids,
            BTreeSet::from(["stage-b".into()])
        );
        let mut effective = recovered.current().unwrap();
        let summary = recovered.overlay_staged_settings(&mut effective).unwrap();
        assert!(summary.legacy_pending);
        assert!(effective["servers"].as_array().unwrap().is_empty());
        assert!(matches!(
            recovered.commit_staged_settings(
                summary.revision,
                None,
                |_, _| {},
                |_, _, _| true,
                |_, _, _| true,
                || true
            ),
            Err(StagedSettingsError::Blocked)
        ));
    }

    #[test]
    fn mixed_node_removal_replaces_only_confirmed_drafts_after_admission() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let mut saved = config.current().unwrap();
        saved["servers"] = json!([manual_node("saved")]);
        config.save_full(&saved).unwrap();

        let (_, additions) = config
            .prepare_config_edit(|value| {
                value["servers"]
                    .as_array_mut()
                    .unwrap()
                    .extend([manual_node("draft"), manual_node("keep-draft")]);
                Decision::Write(())
            })
            .unwrap();
        let draft = config
            .stage_server_edit(&additions.unwrap(), 0, &[], || true)
            .unwrap();
        let chosen = draft.fields[0].clone();
        assert_eq!(chosen.path(), "servers/draft");

        let (_, deletion) = config
            .prepare_config_edit(|value| {
                value["servers"] = json!([]);
                Decision::Write(())
            })
            .unwrap();
        let deletion = deletion.unwrap();

        assert_eq!(
            config.stage_server_edit(
                &deletion,
                draft.revision,
                std::slice::from_ref(&chosen),
                || false
            ),
            Err(StagedSettingsError::Blocked)
        );
        assert_eq!(config.staged_settings_snapshot().unwrap(), draft);
        assert_eq!(config.current().unwrap()["servers"][0]["id"], "saved");

        let receipt = config
            .stage_server_edit(&deletion, draft.revision, &[chosen], || true)
            .unwrap();
        assert_eq!(receipt.revision, draft.revision + 1);
        assert_eq!(
            receipt.fields,
            [
                StagedSettingsField("servers/keep-draft".into()),
                StagedSettingsField("servers/saved".into()),
            ]
        );
        let mut effective = config.current().unwrap();
        config.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["servers"], json!([manual_node("keep-draft")]));
    }

    #[test]
    fn deletion_and_replacement_are_one_atomic_draft() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let mut saved = config.current().unwrap();
        saved["servers"] = Value::Array(vec![manual_node("first"), manual_node("second")]);
        saved["selectedServerId"] = json!("first");
        config.save_full(&saved).unwrap();
        let (_, edit) = config
            .prepare_config_edit(|value| {
                value["servers"].as_array_mut().unwrap().remove(0);
                value["selectedServerId"] = json!("second");
                Decision::Write(())
            })
            .unwrap();
        let draft = config
            .stage_server_edit(&edit.unwrap(), 0, &[], || true)
            .unwrap();
        assert_eq!(draft.fields.len(), 1);
        let mut effective = config.current().unwrap();
        config.overlay_staged_settings(&mut effective).unwrap();
        assert_eq!(effective["selectedServerId"], "second");
        assert!(matches!(
            config.commit_staged_settings(
                draft.revision,
                None,
                |_, _| {},
                |_, ids, fallback| {
                    assert_eq!(ids, &HashSet::from(["first"]));
                    assert_eq!(fallback, Some("second"));
                    false
                },
                |_, _, _| true,
                || true,
            ),
            Err(StagedSettingsError::Conflict)
        ));
        assert_eq!(config.current().unwrap()["selectedServerId"], "first");
        config
            .discard_staged_settings(
                draft.revision,
                StagedSettingsDiscard::Field(draft.fields[0].clone()),
                || true,
            )
            .unwrap();
        assert!(!config.has_staged_pending());
    }

    #[test]
    fn editing_a_network_setting_over_the_shared_view_preserves_the_routing_draft() {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigManager::new(dir.path().into());
        let saved = config.current().unwrap();
        let app_enabled = !saved["appRoutingEnabled"].as_bool().unwrap_or(false);
        let (_, route_edit) = config
            .prepare_config_edit(|candidate| {
                candidate["appRoutingEnabled"] = json!(app_enabled);
                Decision::Write(())
            })
            .unwrap();
        let route_stage = config
            .accept_routing_settings_edit(
                &route_edit.unwrap(),
                Some(0),
                StagedRoutingScope::Application,
                RoutingPlacement::Prepared,
                |_, _, _| true,
                || true,
            )
            .unwrap();
        let mut draft = saved.clone();
        config.overlay_staged_settings(&mut draft).unwrap();
        let block_quic = !draft["blockQuic"].as_bool().unwrap_or(false);
        let (_, settings_edit) = config
            .prepare_config_edit(|candidate| {
                *candidate = draft;
                candidate["blockQuic"] = json!(block_quic);
                Decision::Write(())
            })
            .unwrap();
        let stage = config
            .stage_settings_edit(
                &settings_edit.unwrap(),
                route_stage.revision,
                StagedSettingsScope::Network,
                || true,
            )
            .unwrap();
        assert_eq!(
            stage
                .fields
                .iter()
                .map(StagedSettingsField::path)
                .collect::<Vec<_>>(),
            ["appRoutingEnabled", "blockQuic"]
        );
        assert_eq!(config.current().unwrap(), saved);
    }
}
