use std::collections::{HashMap, HashSet};

use polaris_config_engine::user_config::server_config::{lands_in_endpoints, Protocol};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    append_bulk_import, append_normalized_server, apply_selection_fallback, ensure_server_id,
    normalize_bulk_import, normalized_add_server, prune_recent_server_ids_to_existing,
    remove_batch_manual_nodes, warp_credentials, warp_native, AppRuntime, ConfigManager,
    HotConfigEditOutcome, PreparedConfigEdit, StagedSaveOwner, UserConfig, DIRECT_SERVER_ID,
};
use crate::{
    commands::config::{
        discard_runtime_staged_settings, overlay_runtime_staged_settings,
        read_runtime_staged_settings, stage_runtime_server_edit,
    },
    runtime::config::{Decision, StagedSettingsDiscard, StagedSettingsError, StagedSettingsField},
    runtime::proxy::runtime_config::RuntimeApplyResult,
};

pub(crate) const NODE_EDIT_CONFLICT: &str = "The node list changed. Reload it before editing.";
pub(crate) const NODE_EDIT_PENDING: &str = "NODE_EDIT_PENDING";

pub(crate) enum ManualServerEdit {
    Add(Map<String, Value>),
    Duplicate {
        id: String,
        name: String,
    },
    Import(Vec<Value>),
    Update {
        id: String,
        patch: Map<String, Value>,
    },
    Delete {
        id: String,
        fallback: Option<String>,
    },
    DeleteSelected {
        ids: Vec<String>,
        fallback: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ManualServerEditStatus {
    Unchanged,
    SavedOffline,
    Applied,
    DurabilityPending,
    NativeCleanupUnknown,
    Pending,
    Staged,
}

impl ManualServerEditStatus {
    pub(crate) fn saved(offline: bool, receipt: Option<&RuntimeApplyResult>) -> Self {
        match receipt {
            _ if offline => Self::SavedOffline,
            Some(result) if result.status == "nativeCleanupUnknown" => Self::NativeCleanupUnknown,
            Some(result) if result.ok && result.durability_pending() => Self::DurabilityPending,
            Some(result) if result.ok && matches!(result.status, "applied" | "hotApplied") => {
                Self::Applied
            }
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ManualServerEditReceipt {
    pub affected: usize,
    pub status: ManualServerEditStatus,
    pub import: Option<ManualImportReceipt>,
    pub draft_discard_error: Option<StagedSettingsError>,
}

#[derive(Clone)]
pub(crate) struct BatchDraftRemoval {
    pub(crate) revision: u64,
    pub(crate) fields: Vec<StagedSettingsField>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ManualImportReceipt {
    pub skipped_warp: usize,
    pub endpoints: usize,
}

/// Prepare from the exact form revision. Never rebase a form over a newer
/// saved row or independently grant a restart or a connection interruption.
pub(crate) async fn edit_manual_server(
    state: &AppRuntime,
    expected_revision: u64,
    edit: ManualServerEdit,
    draft_removal: Option<BatchDraftRemoval>,
) -> Result<ManualServerEditReceipt, String> {
    let config = state.config();
    let running_slot_released =
        !matches!(&edit, ManualServerEdit::Import(_)) || state.proxy().warp_slot_released();
    let (affected, prepared, import, import_stage_revision) =
        prepare(config, expected_revision, edit, running_slot_released)?;
    let Some(edit) = prepared.filter(|edit| edit.previous != edit.candidate) else {
        return Ok(ManualServerEditReceipt {
            affected: 0,
            status: ManualServerEditStatus::Unchanged,
            import,
            draft_discard_error: None,
        });
    };
    let stage_revision = checked_node_stage_revision(state, &edit)?;
    if import_stage_revision.is_some_and(|revision| revision != stage_revision) {
        return Err(NODE_EDIT_CONFLICT.into());
    }
    let mut receipt = apply_checked_node_edit(state, &edit, stage_revision, draft_removal).await?;
    receipt.affected += affected;
    receipt.import = import;
    Ok(receipt)
}

fn staged_edit_error(error: StagedSettingsError) -> &'static str {
    match error {
        StagedSettingsError::Conflict => NODE_EDIT_CONFLICT,
        StagedSettingsError::Blocked => NODE_EDIT_PENDING,
        _ => "The node edit could not be staged.",
    }
}

/// Compare only the changed nodes, including references a newly edited row
/// would introduce. An unrelated field or node draft does not own this edit.
fn overlaps_node_draft(
    edit: &PreparedConfigEdit,
    effective: &Value,
    pending_ids: &HashSet<&str>,
) -> bool {
    fn rows(value: &Value) -> HashMap<&str, &Value> {
        value["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((row["id"].as_str()?, row)))
            .collect()
    }
    let previous = rows(&edit.previous);
    let candidate = rows(&edit.candidate);
    let effective_nodes = rows(effective);
    let blocked_dependency = |id| pending_ids.contains(id) && !effective_nodes.contains_key(id);
    pending_ids
        .iter()
        .any(|id| previous.get(id) != candidate.get(id))
        || candidate.iter().any(|(id, row)| {
            previous.get(id) != Some(row)
                && row["detour"].as_str().is_some_and(|target| {
                    pending_ids.contains(target)
                        && (!previous.contains_key(target) || blocked_dependency(target))
                })
        })
        || edit.previous["selectedServerId"] != edit.candidate["selectedServerId"]
            && edit.candidate["selectedServerId"]
                .as_str()
                .is_some_and(blocked_dependency)
        || effective["selectedServerId"] != edit.previous["selectedServerId"]
            && effective["selectedServerId"]
                .as_str()
                .is_some_and(|fallback| {
                    previous.contains_key(fallback) && !candidate.contains_key(fallback)
                })
}

pub(super) fn checked_node_stage_revision(
    state: &AppRuntime,
    edit: &PreparedConfigEdit,
) -> Result<u64, String> {
    let staged = read_runtime_staged_settings(state).map_err(staged_edit_error)?;
    let mask = state.config().staged_node_mask();
    if staged.legacy_pending || mask.pending && !mask.scope_known {
        return Err(NODE_EDIT_PENDING.into());
    }
    if !mask.node_ids.is_empty() {
        let mut effective = edit.previous.clone();
        let overlay =
            overlay_runtime_staged_settings(state, &mut effective).map_err(staged_edit_error)?;
        if overlay.revision != staged.revision {
            return Err(NODE_EDIT_CONFLICT.into());
        }
        if overlaps_node_draft(
            edit,
            &effective,
            &mask.node_ids.iter().map(String::as_str).collect(),
        ) {
            return Err(NODE_EDIT_PENDING.into());
        }
    }
    Ok(staged.revision)
}

pub(super) async fn apply_prepared_node_edit(
    state: &AppRuntime,
    edit: &PreparedConfigEdit,
) -> Result<ManualServerEditStatus, String> {
    let stage_revision = checked_node_stage_revision(state, edit)?;
    let receipt = apply_checked_node_edit(state, edit, stage_revision, None).await?;
    Ok(receipt.status)
}

async fn apply_checked_node_edit(
    state: &AppRuntime,
    edit: &PreparedConfigEdit,
    stage_revision: u64,
    draft_removal: Option<BatchDraftRemoval>,
) -> Result<ManualServerEditReceipt, String> {
    if draft_removal
        .as_ref()
        .is_some_and(|draft| draft.revision != stage_revision)
    {
        return Err(NODE_EDIT_CONFLICT.into());
    }
    let proxy = &state.proxy;
    let owner = StagedSaveOwner::capture(proxy, edit.revision);
    let outcome = Box::pin(proxy.apply_hot_config_edit_without_restart(edit))
        .await
        .map_err(|error| error.to_string())?;
    let mut affected = 0;
    let mut draft_discard_error = None;
    let status = match outcome {
        HotConfigEditOutcome::Saved {
            runtime_apply,
            saved_offline,
            ..
        } => {
            let status = ManualServerEditStatus::saved(saved_offline, runtime_apply.as_deref());
            if let Some(draft) = draft_removal {
                // A failed or rejected saved edit never consumes an in-memory draft.
                // After publishing, an unrelated concurrent draft revision still owns its contents.
                let count = draft.fields.len();
                match discard_runtime_staged_settings(
                    state,
                    draft.revision,
                    StagedSettingsDiscard::Fields(draft.fields),
                ) {
                    Ok(_) => affected = count,
                    Err(error) => draft_discard_error = Some(error),
                }
            }
            status
        }
        HotConfigEditOutcome::NeedsManual(_) => {
            let discard_additions = draft_removal
                .as_ref()
                .map_or(&[][..], |draft| draft.fields.as_slice());
            stage_runtime_server_edit(state, edit, stage_revision, owner, discard_additions)
                .map_err(staged_edit_error)?;
            affected = discard_additions.len();
            ManualServerEditStatus::Staged
        }
        HotConfigEditOutcome::Conflict => return Err(NODE_EDIT_CONFLICT.into()),
        HotConfigEditOutcome::BlockedByPending => return Err(NODE_EDIT_PENDING.into()),
        HotConfigEditOutcome::Retryable | HotConfigEditOutcome::HostOwnershipChanged(_) => {
            return Err("The runtime is busy. Try editing the node again.".into());
        }
        HotConfigEditOutcome::Rejected(_) => return Err("The Core rejected this node edit.".into()),
    };
    proxy.push_pending_changes();
    Ok(ManualServerEditReceipt {
        affected,
        status,
        import: None,
        draft_discard_error,
    })
}

type PreparedManualEdit = (
    usize,
    Option<PreparedConfigEdit>,
    Option<ManualImportReceipt>,
    Option<u64>,
);

fn prepare(
    config: &ConfigManager,
    revision: u64,
    edit: ManualServerEdit,
    running_slot_released: bool,
) -> Result<PreparedManualEdit, String> {
    // Parsing and protocol validation can use the whole import budget. Keep
    // them outside the writer, as in the legacy bulk transaction.
    let edit = match edit {
        ManualServerEdit::Import(rows) => ManualServerEdit::Import(normalize_bulk_import(rows)?),
        single => single,
    };
    let mut import = None;
    let mut import_stage_revision = None;
    let (affected, prepared) = config
        .prepare_config_edit(|cfg| {
            if config.saved_revision() != revision {
                return Decision::Skip(Err(NODE_EDIT_CONFLICT.into()));
            }
            let result = match edit {
                ManualServerEdit::Add(fields) => add(cfg, fields),
                ManualServerEdit::Duplicate { id, name } => duplicate(cfg, &id, &name),
                ManualServerEdit::Import(rows) => {
                    let (rows, receipt, stage_revision) =
                        match admit_import(config, cfg, rows, running_slot_released) {
                            Ok(admission) => admission,
                            Err(error) => return Decision::Skip(Err(error)),
                        };
                    import = Some(receipt);
                    import_stage_revision = stage_revision;
                    match append_bulk_import(cfg, rows) {
                        Decision::Write(result) | Decision::Skip(result) => result,
                    }
                }
                ManualServerEdit::Update { id, patch } => update(cfg, &id, patch),
                ManualServerEdit::Delete { id, fallback } => {
                    delete(cfg, HashSet::from([id.as_str()]), fallback.as_deref())
                }
                ManualServerEdit::DeleteSelected { ids, fallback } => {
                    super::mesh_native::remove_nodes(cfg, &ids, fallback.as_deref())
                }
            };
            match result {
                Ok(count) if count > 0 => Decision::Write(Ok(count)),
                unchanged_or_error => Decision::Skip(unchanged_or_error),
            }
        })
        .map_err(|error| error.to_string())?;
    Ok((affected?, prepared, import, import_stage_revision))
}

fn admit_import(
    config: &ConfigManager,
    saved: &Value,
    mut rows: Vec<Value>,
    running_slot_released: bool,
) -> Result<(Vec<Value>, ManualImportReceipt, Option<u64>), String> {
    let mut stage_revision = None;
    let mut slot_free = false;
    if running_slot_released
        && rows.iter().any(warp_native::is_warp)
        && warp_native::has_free_slot(saved)
    {
        let mut effective = saved.clone();
        let staged = config
            .overlay_staged_settings(&mut effective)
            .map_err(staged_edit_error)?;
        slot_free = warp_native::has_free_slot(&effective);
        stage_revision = slot_free.then_some(staged.revision);
    }
    let original = rows.len();
    rows.retain(|row| !warp_native::is_warp(row) || std::mem::take(&mut slot_free));
    let receipt = ManualImportReceipt {
        skipped_warp: original - rows.len(),
        endpoints: rows
            .iter()
            .filter(|row| {
                serde_json::from_value::<Protocol>(row["protocol"].clone())
                    .is_ok_and(lands_in_endpoints)
            })
            .count(),
    };
    Ok((rows, receipt, stage_revision))
}

fn add(cfg: &mut Value, fields: Map<String, Value>) -> Result<usize, String> {
    check_form_fields(&fields)?;
    let server = normalize_manual(ensure_server_id(Value::Object(fields)))?;
    append_candidate(cfg, &server)
}

pub(crate) fn cloneable_server(server: &Value) -> bool {
    super::ServerConfig::deserialize(server)
        .is_ok_and(|typed| !polaris_config_engine::warp::is_warp_server(&typed))
}

fn duplicate(cfg: &mut Value, id: &str, name: &str) -> Result<usize, String> {
    let mut sources = cfg["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["id"].as_str() == Some(id));
    let row = sources.next().ok_or(NODE_EDIT_CONFLICT)?;
    if sources.next().is_some() || id.is_empty() || name.trim().is_empty() || !cloneable_server(row)
    {
        return Err(NODE_EDIT_CONFLICT.into());
    }
    let mut candidate = row.clone();
    let fields = candidate.as_object_mut().ok_or(NODE_EDIT_CONFLICT)?;
    for key in [
        "id",
        "subscriptionId",
        "providerName",
        "createdAt",
        "updatedAt",
        "tailscaleCredentialIntent",
        super::mesh_native::SUBSCRIPTION_MESH_SOURCE,
    ] {
        fields.remove(key);
    }
    fields.insert("name".into(), Value::from(name.trim()));
    let tailscale = fields.get("protocol").and_then(Value::as_str) == Some("tailscale");
    if let Some(settings) = fields
        .get_mut("tailscaleSettings")
        .and_then(Value::as_object_mut)
    {
        for key in [
            "sourceTag",
            "retainedAuthKey",
            "retainedAuthKeyAvailable",
            "tailscaleCredentialRevision",
        ] {
            settings.remove(key);
        }
        if !tailscale {
            settings.remove("authKey");
        }
    }
    for key in [
        "tailscaleSettings",
        "wireguardSettings",
        "openconnectSettings",
        "openvpnClientSettings",
        "masqueClientSettings",
        "ikev2ClientSettings",
    ] {
        if let Some(settings) = fields.get_mut(key).and_then(Value::as_object_mut) {
            polaris_config_engine::builder::endpoints::strip_vpn_interface_fields(settings);
        }
    }
    polaris_store::validate_raw_mesh_inbound_policy(&candidate)
        .map_err(|error| error.to_string())?;
    let server = normalized_add_server(ensure_server_id(candidate))?;
    append_candidate(cfg, &server)
}

fn append_candidate(cfg: &mut Value, server: &Value) -> Result<usize, String> {
    match append_normalized_server(cfg, server) {
        Decision::Write(result) => result.map(|_| 1),
        Decision::Skip(result) => result.map(|_| 0),
    }
}

fn update(cfg: &mut Value, id: &str, patch: Map<String, Value>) -> Result<usize, String> {
    check_form_fields(&patch)?;
    let mut matches = cfg["servers"]
        .as_array_mut()
        .ok_or("The node list is unavailable.")?
        .iter_mut()
        .filter(|row| row["id"].as_str() == Some(id));
    let row = matches.next().ok_or("The node no longer exists.")?;
    if matches.next().is_some() {
        return Err(NODE_EDIT_CONFLICT.into());
    }
    check_update_target(row)?;
    let subscription_node = has_subscription(row);
    if subscription_node && patch.contains_key("bindInterface") {
        return Err("The node inherits its network interface policy.".into());
    }
    let mut merged = row.clone();
    // A different protocol starts with fresh credentials and options. Keep
    // the same metadata as the desktop and mobile node editors.
    if patch
        .get("protocol")
        .is_some_and(|next| next != &row["protocol"])
    {
        merged
            .as_object_mut()
            .expect("saved server object")
            .retain(|key, _| {
                matches!(
                    key.as_str(),
                    "id" | "createdAt" | "providerName" | "subscriptionId"
                )
            });
    }
    merge_fields(&mut merged, patch);
    if subscription_node {
        merged
            .as_object_mut()
            .ok_or(NODE_EDIT_CONFLICT)?
            .remove("bindInterface");
    }
    let candidate = normalize_node(merged)?;
    check_update_target(&candidate)?;
    if *row == candidate {
        return Ok(0);
    }
    *row = candidate;
    Ok(1)
}

fn delete(cfg: &mut Value, ids: HashSet<&str>, fallback: Option<&str>) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let servers = cfg["servers"]
        .as_array()
        .ok_or("The node list is unavailable.")?;
    for &id in &ids {
        let server = servers
            .iter()
            .find(|server| server["id"].as_str() == Some(id))
            .ok_or("A node in the deletion no longer exists.")?;
        check_manual_node(server)?;
    }
    let selected_removed = validate_delete_targets(cfg, &ids, fallback)?;
    let removed = remove_batch_manual_nodes(cfg, &ids);
    apply_selection_fallback(cfg, selected_removed, fallback);
    prune_recent_server_ids_to_existing(cfg);
    Ok(removed.len())
}

pub(in crate::commands) fn validate_delete_targets(
    cfg: &Value,
    ids: &HashSet<&str>,
    fallback: Option<&str>,
) -> Result<bool, String> {
    let current = serde_json::from_value::<UserConfig>(cfg.clone())
        .map_err(|_| "The saved node references could not be validated.")?;
    let referenced = current.effective_traffic_rules().iter().any(|rule| {
        let target = match &rule.effects {
            Some(effects) => effects
                .route
                .as_ref()
                .and_then(|route| route.target_server_id.as_deref()),
            None => rule.target_server_id.as_deref(),
        };
        target.is_some_and(|id| ids.contains(id))
    }) || current.app_rules.iter().any(|rule| {
        rule.target_server_id
            .as_deref()
            .is_some_and(|id| ids.contains(id))
    }) || current.servers.iter().any(|server| {
        !ids.contains(server.id.as_str())
            && server.detour.as_deref().is_some_and(|id| ids.contains(id))
    });
    if referenced {
        return Err("A routing rule or another node still uses this node.".into());
    }
    let selected = cfg["selectedServerId"].as_str();
    let selected_removed = selected.is_some_and(|id| ids.contains(id));
    let servers = cfg["servers"]
        .as_array()
        .ok_or("The node list is unavailable.")?;
    if selected.is_some_and(|id| {
        !polaris_config_engine::user_config::dns_constants::is_sentinel_selection(Some(id))
            && !servers
                .iter()
                .any(|server| server["id"].as_str() == Some(id))
    }) {
        return Err("Select an available exit before deleting nodes.".into());
    }
    if selected_removed {
        let explicit = fallback.ok_or("Confirm a replacement for the selected exit first.")?;
        if explicit != DIRECT_SERVER_ID
            && !servers.iter().any(|server| {
                server["id"].as_str() == Some(explicit)
                    && !ids.contains(explicit)
                    && crate::commands::subscription::is_viable_fallback_exit(server)
            })
        {
            return Err("The confirmed replacement exit is unavailable.".into());
        }
    }
    Ok(selected_removed)
}

fn check_form_fields(fields: &Map<String, Value>) -> Result<(), String> {
    if ["id", "subscriptionId", "providerName"]
        .iter()
        .any(|field| fields.contains_key(*field))
    {
        return Err("The editor cannot change node identity or subscription ownership.".into());
    }
    Ok(())
}

pub(crate) fn is_manual_node_editable(server: &Value) -> bool {
    check_manual_node(server).is_ok()
}

fn has_subscription(server: &Value) -> bool {
    server["subscriptionId"]
        .as_str()
        .is_some_and(|id| !id.is_empty())
}

fn check_manual_node(server: &Value) -> Result<(), String> {
    if has_subscription(server) {
        return Err("This node uses a dedicated editor.".into());
    }
    check_update_target(server)
}

fn check_update_target(server: &Value) -> Result<(), String> {
    use polaris_config_engine::user_config::server_config::Protocol;

    // is_ordinary_manual_server classifies the hot-apply scope. Protocols
    // with dedicated session editors remain outside this transaction.
    if server["id"].as_str().is_none_or(str::is_empty)
        || !serde_json::from_value::<Protocol>(server["protocol"].clone())
            .is_ok_and(|protocol| !matches!(protocol, Protocol::Wireguard | Protocol::Tailscale))
        || warp_credentials(server).is_some()
    {
        return Err("This node uses a dedicated editor.".into());
    }
    Ok(())
}

fn normalize_node(server: Value) -> Result<Value, String> {
    polaris_store::validate_raw_mesh_inbound_policy(&server).map_err(|error| match error {
        polaris_store::StoreError::Validation(reason) => reason,
        error => error.to_string(),
    })?;
    normalized_add_server(server)
}

fn normalize_manual(server: Value) -> Result<Value, String> {
    let server = normalize_node(server)?;
    check_manual_node(&server)?;
    Ok(server)
}

pub(crate) fn merge_fields(target: &mut Value, patch: Map<String, Value>) {
    let object = target
        .as_object_mut()
        .expect("the edited node is an object");
    for (key, value) in patch {
        match value {
            Value::Null => {
                object.remove(&key);
            }
            // Both are complete documents. Keep outbound nulls and drop
            // fields belonging to the previous inbound policy mode.
            Value::Object(fields)
                if !matches!(key.as_str(), "outbound" | "meshInboundPolicy")
                    && object.get(&key).is_some_and(Value::is_object) =>
            {
                merge_fields(object.get_mut(&key).expect("field exists"), fields);
            }
            _ => {
                object.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;
    use serde_json::json;

    fn nodes() -> Value {
        json!({
            "selectedServerId": "a",
            "servers": [
                {"id":"a","name":"A","protocol":"trojan","address":"a.test","port":443,"password":"test-password"},
                {"id":"b","name":"B","protocol":"trojan","address":"b.test","port":443,"password":"test-password"},
            ],
        })
    }

    #[test]
    fn ordinary_tunnel_edit_replaces_the_policy_and_keeps_specific_validation_errors() {
        let mut server = json!({
            "id": "oc", "name": "Company", "protocol": "openconnect",
            "address": "vpn.test", "port": 443,
            "openconnectSettings": {
                "server": "https://vpn.test", "username": "user", "password": "test", "flavor": "anyconnect"
            },
            "meshInboundPolicy": {"mode": "allowlist", "rules": [{
                "sourceCidrs": ["192.0.2.0/24"], "network": "tcp",
                "ports": ["443"], "target": "forward", "targetCidrs": ["198.51.100.0/24"]
            }]}
        });
        for (field, invalid, expected) in [
            ("sourceCidrs", "bad", "mesh-inbound-source-cidr-invalid"),
            ("ports", "65536", "mesh-inbound-port-invalid"),
            ("targetCidrs", "bad", "mesh-inbound-target-cidr-invalid"),
        ] {
            let mut candidate = server.clone();
            candidate["meshInboundPolicy"]["rules"][0][field] = json!([invalid]);
            assert_eq!(normalize_node(candidate).unwrap_err(), expected);
        }
        let mut cfg = json!({"servers": [server]});
        for policy in [
            json!({"mode": "block"}),
            json!({"mode": "services", "forward": true, "targetCidrs": ["198.51.100.0/24"]}),
            server["meshInboundPolicy"].clone(),
            Value::Null,
        ] {
            let patch = Map::from_iter([("meshInboundPolicy".into(), policy.clone())]);
            assert_eq!(update(&mut cfg, "oc", patch).unwrap(), 1);
            assert_eq!(cfg["servers"][0]["meshInboundPolicy"], policy);
        }
        assert!(cfg["servers"][0].get("meshInboundPolicy").is_none());
        server["protocol"] = json!("trojan");
        assert_eq!(
            normalize_node(server).unwrap_err(),
            "mesh-inbound-unsupported-protocol"
        );
    }

    #[test]
    fn duplicate_preserves_endpoint_fields_without_copying_node_ownership() {
        let original = json!({
            "id": "ts", "name": "Tailnet", "protocol": "tailscale",
            "subscriptionId": "provider", "providerName": "Provider",
            "tailscaleSettings": {
                "sourceTag": "old-session", "retainedAuthKey": {"authKey":"fixture","controlAuthority":"https://tailscale.test"},
                "retainedAuthKeyAvailable": true, "tailscaleCredentialRevision": "old-revision",
                "controlUrl": "https://tailscale.test", "routes": ["10.1.0.0/16"],
                "futureOption": {"enabled":true}, "reverseMesh": true,
            }
        });
        let mut config = json!({"servers": [original.clone()], "selectedServerId":"ts"});
        assert_eq!(duplicate(&mut config, "ts", "Tailnet copy"), Ok(1));
        let copy = &config["servers"][1];
        assert_ne!(copy["id"], original["id"]);
        assert_eq!(copy["name"], "Tailnet copy");
        assert_eq!(
            copy["tailscaleSettings"]["futureOption"],
            json!({"enabled":true})
        );
        assert_eq!(copy["tailscaleSettings"]["routes"], json!(["10.1.0.0/16"]));
        assert_eq!(
            copy["tailscaleSettings"]["controlUrl"],
            "https://tailscale.test"
        );
        for key in [
            "sourceTag",
            "retainedAuthKey",
            "retainedAuthKeyAvailable",
            "tailscaleCredentialRevision",
            "reverseMesh",
        ] {
            assert_ne!(
                copy["tailscaleSettings"].get(key),
                original["tailscaleSettings"].get(key)
            );
        }
        assert!(copy.get("subscriptionId").is_none());
        assert!(copy.get("providerName").is_none());
        assert_eq!(config["servers"][0], original);
        assert_eq!(config["selectedServerId"], "ts");
    }

    #[test]
    fn duplicate_uses_saved_wireguard_settings_and_rejects_the_warp_singleton() {
        let original = json!({
            "id":"wg", "name":"WG", "protocol":"wireguard", "address":"peer.test", "port":51820,
            "wireguardSettings": {"privateKey":"test-private", "peerPublicKey":"test-peer",
                "preSharedKey":"test-psk", "localAddress":["10.0.0.2/32"]},
        });
        let mut config = json!({"servers":[original.clone()]});
        assert_eq!(duplicate(&mut config, "wg", "WG copy"), Ok(1));
        assert_eq!(
            config["servers"][1]["wireguardSettings"],
            original["wireguardSettings"]
        );
        config["servers"][0]["address"] = "engage.cloudflareclient.com".into();
        let before = config.clone();
        assert!(duplicate(&mut config, "wg", "Second WARP").is_err());
        assert_eq!(config, before);
    }

    #[test]
    fn import_admits_only_one_warp_and_counts_the_rows_that_can_be_saved() {
        let dir = TestDir::new("polaris-native-import-warp-");
        let config = ConfigManager::new(dir.path().to_path_buf());
        let saved = config.load_full().unwrap();
        let revision = config.saved_revision();
        let warp = |name: &str| {
            json!({
                "name": name, "protocol": "wireguard", "address": "engage.cloudflareclient.com", "port": 51820,
                "wireguardSettings": {
                    "privateKey": "test-private", "peerPublicKey": "test-peer", "localAddress": ["10.0.0.2/32"],
                },
            })
        };
        let manual = nodes()["servers"][0].clone();
        let (affected, prepared, import, _) = prepare(
            &config,
            revision,
            ManualServerEdit::Import(vec![warp("first"), manual.clone(), warp("second")]),
            true,
        )
        .unwrap();
        assert_eq!(affected, 2);
        assert_eq!(
            import,
            Some(ManualImportReceipt {
                skipped_warp: 1,
                endpoints: 1
            })
        );
        let prepared = prepared.unwrap();
        assert!(prepared.candidate["servers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "first"));
        assert!(!prepared.candidate["servers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "second"));
        let stage_revision = config.staged_settings_revision().unwrap();
        config
            .stage_server_edit(&prepared, stage_revision, &[], || true)
            .unwrap();

        let (affected, prepared, import, _) = prepare(
            &config,
            revision,
            ManualServerEdit::Import(vec![warp("third"), manual]),
            true,
        )
        .unwrap();
        assert_eq!(affected, 1);
        assert_eq!(
            import,
            Some(ManualImportReceipt {
                skipped_warp: 1,
                endpoints: 0
            })
        );
        assert!(!prepared.unwrap().candidate["servers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "third"));

        let (affected, prepared, import, _) = prepare(
            &config,
            revision,
            ManualServerEdit::Import(vec![warp("fourth")]),
            true,
        )
        .unwrap();
        assert_eq!(affected, 0);
        assert!(prepared.is_none());
        assert_eq!(
            import,
            Some(ManualImportReceipt {
                skipped_warp: 1,
                endpoints: 0
            })
        );
        assert_eq!(config.load_full().unwrap(), saved);
    }

    #[test]
    fn existing_node_group_guards_every_member_and_its_replacement() {
        let dir = TestDir::new("polaris-native-node-draft-");
        let config = ConfigManager::new(dir.path().to_path_buf());
        let mut original = config.load_full().unwrap();
        original["servers"] = nodes()["servers"].clone();
        original["selectedServerId"] = json!("a");
        original["servers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"c","name":"C","protocol":"trojan","address":"c.test","port":443,"password":"test-password"}));
        config.save_full(&original).unwrap();
        let revision = config.saved_revision();
        let mut effective = original.clone();
        assert_eq!(
            delete(&mut effective, HashSet::from(["a", "b"]), Some("c")),
            Ok(2)
        );
        let ids = HashSet::from(["a", "b"]);
        let prepare_edit = |request| {
            prepare(&config, revision, request, true)
                .unwrap()
                .1
                .unwrap()
        };

        let second_member = prepare_edit(ManualServerEdit::Update {
            id: "b".into(),
            patch: json!({"name":"Changed"}).as_object().unwrap().clone(),
        });
        assert!(overlaps_node_draft(&second_member, &effective, &ids));

        let remove_replacement = prepare_edit(ManualServerEdit::Delete {
            id: "c".into(),
            fallback: None,
        });
        assert!(overlaps_node_draft(&remove_replacement, &effective, &ids));

        let edit_replacement = prepare_edit(ManualServerEdit::Update {
            id: "c".into(),
            patch: json!({"name":"Changed"}).as_object().unwrap().clone(),
        });
        assert!(!overlaps_node_draft(&edit_replacement, &effective, &ids));
    }

    #[test]
    fn edit_checks_the_published_revision_and_keeps_unsubmitted_fields() {
        let dir = TestDir::new("polaris-native-node-revision-");
        let config = ConfigManager::new(dir.path().to_path_buf());
        let mut original = config.load_full().unwrap();
        original["servers"] = nodes()["servers"].clone();
        original["servers"][0]["futureField"] = json!({"keep": true});
        config.save_full(&original).unwrap();
        let revision = config.saved_revision();
        let patch = || ManualServerEdit::Update {
            id: "a".into(),
            patch: json!({"name":"Renamed"}).as_object().unwrap().clone(),
        };
        let (affected, edit, _, _) = prepare(&config, revision, patch(), true).unwrap();
        assert_eq!(affected, 1);
        let edit = edit.unwrap();
        assert_eq!(edit.candidate["servers"][0]["name"], "Renamed");
        assert_eq!(
            edit.candidate["servers"][0]["futureField"],
            json!({"keep":true})
        );
        assert_eq!(edit.candidate["servers"][0]["password"], "test-password");
        assert_eq!(edit.candidate["servers"][1], edit.previous["servers"][1]);
        assert_eq!(config.saved_revision(), revision);

        original["servers"][0]["name"] = json!("Newer");
        config.save_full(&original).unwrap();
        assert_eq!(
            prepare(&config, revision, patch(), true).err().unwrap(),
            NODE_EDIT_CONFLICT
        );
        assert_eq!(config.load_full().unwrap()["servers"][0]["name"], "Newer");
    }

    #[test]
    fn subscription_node_edit_preserves_ownership_and_inherited_interface() {
        let mut config = nodes();
        config["servers"][0]["subscriptionId"] = json!("sub");
        config["servers"][0]["providerName"] = json!("Provider");
        config["servers"][0]["bindInterface"] = json!("old-node-override");
        let original = config.clone();
        for input in [
            json!({"subscriptionId": "other"}),
            json!({"providerName": "other"}),
            json!({"id": "other"}),
            json!({"bindInterface": "manual-override"}),
        ] {
            let patch = input.as_object().unwrap().clone();
            assert!(update(&mut config, "a", patch).is_err());
            assert_eq!(config, original);
        }
        let patch = json!({
            "name": "Renamed", "protocol": "vless", "port": 443, "address": "a.test",
            "uuid": "00000000-0000-4000-8000-000000000001",
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(update(&mut config, "a", patch), Ok(1));
        assert_eq!(config["servers"][0]["id"], "a");
        assert_eq!(config["servers"][0]["name"], "Renamed");
        assert_eq!(config["servers"][0]["protocol"], "vless");
        assert_eq!(config["servers"][0]["subscriptionId"], "sub");
        assert_eq!(config["servers"][0]["providerName"], "Provider");
        assert!(config["servers"][0].get("password").is_none());
        assert!(config["servers"][0].get("bindInterface").is_none());
        assert_eq!(config["servers"][1], original["servers"][1]);
        assert_eq!(config["selectedServerId"], original["selectedServerId"]);
    }

    #[test]
    fn selection_deletion_is_atomic_and_requires_an_explicit_viable_exit() {
        let mut config = nodes();
        let original = config.clone();
        assert!(delete(&mut config, HashSet::from(["a"]), None).is_err());
        assert!(delete(&mut config, HashSet::from(["a", "b"]), Some("b")).is_err());
        assert_eq!(config, original);
        assert_eq!(delete(&mut config, HashSet::from(["a"]), Some("b")), Ok(1));
        assert_eq!(config["selectedServerId"], "b");
        assert_eq!(config["servers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn deletion_rejects_other_node_dependencies_and_managed_members() {
        let mut config = nodes();
        config["servers"][1]["detour"] = json!("a");
        assert!(delete(&mut config, HashSet::from(["a"]), Some(DIRECT_SERVER_ID)).is_err());
        config["servers"][1]["subscriptionId"] = json!("sub");
        let original = config.clone();
        assert!(delete(
            &mut config,
            HashSet::from(["a", "b"]),
            Some(DIRECT_SERVER_ID),
        )
        .is_err());
        assert_eq!(config, original);
    }
}
