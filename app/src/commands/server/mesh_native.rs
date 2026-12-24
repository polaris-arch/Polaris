//! Versioned edits of saved userspace mesh nodes and explicit Tailscale actions.
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use polaris_config_engine::user_config::{
    effective_view::{
        retained_tailscale_auth_key, tailscale_control_authority, tailscale_credential_revision,
    },
    server_config::{mesh_inbound_policy_shape_ok, validate_mesh_inbound_policy, ServerConfig},
    tailscale_control_url_reject,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{
    append_normalized_server, apply_selection_fallback, cancel_tailscale_login_for_runtime,
    commit_server_edit, ensure_server_id, is_manual_node_editable, logout_tailscale_core,
    manual_edit::{apply_prepared_node_edit, checked_node_stage_revision},
    normalized_add_server, prune_recent_server_ids_to_existing, remove_batch_manual_nodes,
    save_tailscale_login_profile, server_update_core, tailscale_login_core,
    tailscale_state_exists_at, validate_delete_targets, AppRuntime, ConfigDecision,
    ManualServerEditStatus, PreparedConfigEdit, StagedSaveOwner, TailscaleProfileSave,
};
use crate::{
    response::ApiResponse,
    runtime::{
        proxy::{ExpectedCoreStopRequest, ExpectedCoreStopResult, ProxyStatus},
        tailscale_login_core::{AuthUrlEmitter, LoginMode, LoginRequest},
    },
};

const CONFLICT: &str = "The mesh node changed. Reopen it before editing.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MeshProtocol {
    WireGuard,
    Tailscale,
    Warp,
}

impl MeshProtocol {
    pub(crate) fn from_row(row: &Value) -> Option<Self> {
        if row["subscriptionId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
            || row["providerName"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        {
            return None;
        }
        Self::protocol(row)
    }

    pub(crate) fn from_subscription(row: &Value) -> Option<Self> {
        row["subscriptionId"].as_str().filter(|id| !id.is_empty())?;
        Self::protocol(row).filter(|protocol| *protocol != Self::Warp)
    }

    fn protocol(row: &Value) -> Option<Self> {
        match row["protocol"].as_str() {
            Some("wireguard") => serde_json::from_value::<ServerConfig>(row.clone())
                .ok()
                .map(|server| {
                    if polaris_config_engine::warp::is_warp_server(&server) {
                        Self::Warp
                    } else {
                        Self::WireGuard
                    }
                }),
            Some("tailscale") => Some(Self::Tailscale),
            _ => None,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::WireGuard | Self::Warp => "wireguard",
            Self::Tailscale => "tailscale",
        }
    }

    fn settings_key(self) -> &'static str {
        match self {
            Self::WireGuard | Self::Warp => "wireguardSettings",
            Self::Tailscale => "tailscaleSettings",
        }
    }
}

pub(crate) enum MeshEdit {
    Save {
        id: String,
        protocol: MeshProtocol,
        fields: Map<String, Value>,
        settings: Map<String, Value>,
        clear_credential_revision: Option<String>,
    },
    Remove {
        ids: Vec<String>,
        fallback: Option<String>,
    },
}

pub(crate) async fn edit(
    state: &AppRuntime,
    revision: u64,
    edit: MeshEdit,
) -> Result<ManualServerEditStatus, String> {
    edit_mesh(state, revision, edit, false).await
}

pub(crate) async fn remove_for_warp_reregistration(
    state: &AppRuntime,
    revision: u64,
    id: String,
    fallback: Option<String>,
) -> Result<ManualServerEditStatus, String> {
    edit_mesh(
        state,
        revision,
        MeshEdit::Remove {
            ids: vec![id],
            fallback,
        },
        true,
    )
    .await
}

async fn edit_mesh(
    state: &AppRuntime,
    revision: u64,
    edit: MeshEdit,
    reregister: bool,
) -> Result<ManualServerEditStatus, String> {
    let config = state.config();
    let (outcome, prepared) = config
        .prepare_config_edit(|cfg| {
            if config.saved_revision() != revision {
                return ConfigDecision::Skip(Err(CONFLICT.into()));
            }
            if reregister && !matches!(
                &edit,
                MeshEdit::Remove { ids, .. } if matches!(
                    ids.as_slice(),
                    [id] if find(cfg, id).is_ok_and(|row| MeshProtocol::from_row(row) == Some(MeshProtocol::Warp))
                )
            ) {
                return ConfigDecision::Skip(Err(CONFLICT.into()));
            }
            match prepare(cfg, edit) {
                Ok(true) => ConfigDecision::Write(Ok(())),
                result => ConfigDecision::Skip(result.map(|_| ())),
            }
        })
        .map_err(|error| match error {
            polaris_store::StoreError::Validation(reason)
                if matches!(
                    reason.as_str(),
                    "credentialRevisionChanged" | "invalidCredentialIntent"
                ) =>
            {
                reason
            }
            error => error.to_string(),
        })?;
    outcome?;
    let Some(prepared) = prepared else {
        return Ok(ManualServerEditStatus::Unchanged);
    };
    if reregister {
        return commit_warp_reregistration_removal(state, &prepared).await;
    }
    apply_prepared_node_edit(state, &prepared).await
}

async fn commit_warp_reregistration_removal(
    state: &AppRuntime,
    prepared: &PreparedConfigEdit,
) -> Result<ManualServerEditStatus, String> {
    checked_node_stage_revision(state, prepared)?;
    let proxy = state.proxy();
    let owner = StagedSaveOwner::capture(proxy, prepared.revision);
    let saved = if proxy.status().running {
        proxy
            .commit_manual_resource_edit(prepared, owner)
            .await
            .map_err(|error| error.to_string())?
            .ok_or(CONFLICT)?;
        ManualServerEditStatus::Pending
    } else {
        proxy
            .commit_idle_mesh_edit(prepared, owner)
            .await
            .map_err(|error| error.to_string())?
            .ok_or(CONFLICT)?;
        ManualServerEditStatus::SavedOffline
    };
    proxy.push_pending_changes();
    Ok(saved)
}

pub(crate) fn is_batch_node_removable(row: &Value) -> bool {
    is_manual_node_editable(row) || MeshProtocol::from_row(row).is_some()
}

pub(super) fn remove_nodes(
    config: &mut Value,
    ids: &[String],
    fallback: Option<&str>,
) -> Result<usize, String> {
    let requested = ids.iter().map(String::as_str).collect::<HashSet<_>>();
    for id in &requested {
        if !is_batch_node_removable(find_unique_node(config, id)?) {
            return Err("A selected node is owned by a subscription.".into());
        }
    }
    let selected = validate_delete_targets(config, &requested, fallback)?;
    let removed = remove_batch_manual_nodes(config, &requested);
    apply_selection_fallback(config, selected, fallback);
    prune_recent_server_ids_to_existing(config);
    Ok(removed.len())
}

fn prepare(config: &mut Value, edit: MeshEdit) -> Result<bool, String> {
    match edit {
        MeshEdit::Remove { ids, fallback } => {
            remove_nodes(config, &ids, fallback.as_deref()).map(|affected| affected != 0)
        }
        MeshEdit::Save {
            id,
            protocol,
            fields,
            settings,
            clear_credential_revision,
        } => {
            let original = if id.is_empty() {
                None
            } else {
                let saved = find_unique_node(config, &id)?;
                let subscription = MeshProtocol::from_subscription(saved);
                if subscription.or_else(|| MeshProtocol::from_row(saved)) != Some(protocol) {
                    return Err(CONFLICT.into());
                }
                if subscription.is_some() {
                    if clear_credential_revision.is_some() {
                        return Err("invalidCredentialIntent".into());
                    }
                    if fields.is_empty() && settings.is_empty() {
                        return Ok(false);
                    }
                }
                Some(saved)
            };
            let changes_detour = fields.contains_key("detour");
            let mut candidate = merge(protocol, original, fields, settings)?;
            if (protocol == MeshProtocol::Warp || changes_detour)
                && !super::warp_native::valid_detour(
                    config,
                    &id,
                    candidate["detour"].as_str().unwrap_or_default(),
                )
            {
                return Err("mesh-detour-unavailable".into());
            }
            if let Some(expected) = clear_credential_revision {
                if protocol != MeshProtocol::Tailscale || original.is_none() || expected.is_empty()
                {
                    return Err("invalidCredentialIntent".into());
                }
                // The ordinary config writer consumes this under the same save lock.
                // It checks the exact target, issuer and credential revision.
                candidate["tailscaleCredentialIntent"] = json!({
                    "action": "clear",
                    "expectedCredentialRevision": expected,
                });
            }
            if original == Some(&candidate) {
                return Ok(false);
            }
            match original {
                None => match append_normalized_server(config, &candidate) {
                    ConfigDecision::Write(result) => result.map(|_| true),
                    ConfigDecision::Skip(result) => result.map(|_| false),
                },
                Some(_) => {
                    let row = config["servers"]
                        .as_array_mut()
                        .and_then(|nodes| {
                            nodes.iter_mut().find(|row| row["id"].as_str() == Some(&id))
                        })
                        .ok_or(CONFLICT)?;
                    *row = candidate;
                    Ok(true)
                }
            }
        }
    }
}

pub(crate) fn find<'a>(config: &'a Value, id: &str) -> Result<&'a Value, &'static str> {
    let row = find_unique_node(config, id)?;
    if MeshProtocol::from_row(row).is_none() {
        return Err(CONFLICT);
    }
    Ok(row)
}

pub(crate) fn find_subscription<'a>(
    config: &'a Value,
    id: &str,
) -> Option<(&'a Value, MeshProtocol)> {
    let row = find_unique_node(config, id).ok()?;
    Some((row, MeshProtocol::from_subscription(row)?))
}

fn find_unique_node<'a>(config: &'a Value, id: &str) -> Result<&'a Value, &'static str> {
    let mut rows = config["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["id"].as_str() == Some(id));
    if let Some(row) = rows.next() {
        if rows.next().is_none() {
            return Ok(row);
        }
    }
    Err(CONFLICT)
}

pub(in crate::commands) fn merge(
    protocol: MeshProtocol,
    original: Option<&Value>,
    fields: Map<String, Value>,
    settings: Map<String, Value>,
) -> Result<Value, String> {
    let subscription = original.filter(|row| MeshProtocol::from_subscription(row).is_some());
    if subscription.is_some()
        && (fields
            .keys()
            .any(|key| !subscription_field_editable(protocol, true, key))
            || settings
                .keys()
                .any(|key| !subscription_field_editable(protocol, false, key)))
    {
        return Err(
            "The mesh editor cannot change subscription credentials or interface policy.".into(),
        );
    }
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name"
                | "address"
                | "port"
                | "onDemand"
                | "bindInterface"
                | "meshInboundPolicy"
                | "detour"
        )
    }) || settings.keys().any(|key| {
        matches!(
            key.as_str(),
            "reverseMesh" | "system" | "retainedAuthKey" | "warpDevice"
        )
    }) || settings.contains_key("authKey")
        && (original.is_some() || protocol != MeshProtocol::Tailscale)
    {
        return Err(
            "The mesh editor cannot change credentials, system access or ownership.".into(),
        );
    }
    if protocol == MeshProtocol::Warp
        && (original.is_none()
            || fields.contains_key("meshInboundPolicy")
            || settings
                .keys()
                .any(|key| !matches!(key.as_str(), "mtu" | "workers" | "persistentKeepalive")))
    {
        return Err("This node uses a dedicated editor.".into());
    }
    let settings_key = protocol.settings_key();
    let mut candidate = original
        .cloned()
        .unwrap_or_else(|| json!({"protocol": protocol.key()}));
    let object = candidate.as_object_mut().ok_or(CONFLICT)?;
    let edited_fields = subscription.map(|_| fields.keys().cloned().collect::<Vec<_>>());
    let edited_settings = subscription.map(|_| {
        settings
            .keys()
            .filter(|key| source_owned_setting(protocol, key))
            .cloned()
            .collect::<Vec<_>>()
    });
    patch(object, fields);
    if subscription.is_some() {
        object.remove("bindInterface");
    }
    if !settings.is_empty() || !object.contains_key(settings_key) {
        let entry = object.entry(settings_key).or_insert_with(|| json!({}));
        let values = entry.as_object_mut().ok_or(CONFLICT)?;
        patch(values, settings);
    }
    if let Some(saved) = object.get_mut(settings_key).and_then(Value::as_object_mut) {
        polaris_config_engine::builder::endpoints::strip_vpn_interface_fields(saved);
        if protocol == MeshProtocol::Warp {
            for key in ["allowedIPs", "allowInternet", "alwaysRouteSubnets"] {
                saved.remove(key);
            }
        }
    }
    if let Some(policy) = candidate.get("meshInboundPolicy") {
        if !mesh_inbound_policy_shape_ok(policy) {
            return Err("mesh-inbound-source-cidr-invalid".into());
        }
    }
    if protocol == MeshProtocol::Tailscale {
        if let Some(url) = candidate[settings_key]["controlUrl"].as_str() {
            if tailscale_control_url_reject(url).is_some() {
                return Err("invalidControlUrl".into());
            }
        }
    }
    let candidate = ensure_server_id(candidate);
    let typed: ServerConfig = serde_json::from_value(candidate.clone())
        .map_err(|_| "The mesh node is incomplete or its fields are invalid.")?;
    let candidate_protocol = if subscription.is_some() {
        MeshProtocol::from_subscription(&candidate)
    } else {
        MeshProtocol::from_row(&candidate)
    };
    if candidate_protocol != Some(protocol) {
        return Err("This node uses a dedicated editor.".into());
    }
    validate_mesh_inbound_policy(&typed)?;
    let mut candidate = normalized_add_server(candidate)?;
    if let (Some(original), Some(fields), Some(settings)) =
        (subscription, edited_fields, edited_settings)
    {
        SubscriptionMeshSource::read(original, protocol).record(
            original,
            &mut candidate,
            protocol.settings_key(),
            fields,
            settings,
        );
    }
    Ok(candidate)
}

pub(in crate::commands) const SUBSCRIPTION_MESH_SOURCE: &str = "subscriptionMeshSource";

/// The subscription importer has no source value for these local preferences
/// and rejects active credentials, listener, and advertisement settings.
pub(in crate::commands) const TAILSCALE_SUBSCRIPTION_LOCAL_SETTINGS: &[&str] = &[
    "authKey",
    "allowInternet",
    "alwaysRouteSubnets",
    "routes",
    "resolveByName",
    "acceptDefaultResolvers",
    "advertiseRoutes",
    "advertiseTags",
    "sshServer",
    "relayServerPort",
    "listenPort",
];

fn source_owned_setting(protocol: MeshProtocol, key: &str) -> bool {
    subscription_field_editable(protocol, false, key)
        && (protocol != MeshProtocol::Tailscale
            || !TAILSCALE_SUBSCRIPTION_LOCAL_SETTINGS.contains(&key))
}

/// Source values for fields explicitly overridden on this device. Null means the
/// source omitted that field. Credentials, inbound policy and platform interface
/// settings never enter this record.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct SubscriptionMeshSource {
    #[serde(skip_serializing_if = "Map::is_empty")]
    fields: Map<String, Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    settings: Map<String, Value>,
}

impl SubscriptionMeshSource {
    fn read(row: &Value, protocol: MeshProtocol) -> Self {
        let mut source: Self = row
            .get(SUBSCRIPTION_MESH_SOURCE)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        source.fields.retain(|key, _| {
            key != "meshInboundPolicy" && subscription_field_editable(protocol, true, key)
        });
        source
            .settings
            .retain(|key, _| source_owned_setting(protocol, key));
        source
    }

    fn save(self, row: &mut Value) {
        if let Some(row) = row.as_object_mut() {
            if self.fields.is_empty() && self.settings.is_empty() {
                row.remove(SUBSCRIPTION_MESH_SOURCE);
            } else {
                row.insert(SUBSCRIPTION_MESH_SOURCE.into(), json!(self));
            }
        }
    }

    fn record(
        mut self,
        old: &Value,
        candidate: &mut Value,
        settings_key: &str,
        fields: Vec<String>,
        settings: Vec<String>,
    ) {
        fn record_fields(
            source: &mut Map<String, Value>,
            old: &Value,
            candidate: &Value,
            keys: impl IntoIterator<Item = String>,
        ) {
            for key in keys {
                if old[&key] == candidate[&key] {
                    continue;
                }
                if candidate[&key] == *source.get(&key).unwrap_or(&old[&key]) {
                    source.remove(&key);
                } else {
                    source
                        .entry(key.clone())
                        .or_insert_with(|| old[&key].clone());
                }
            }
        }

        record_fields(
            &mut self.fields,
            old,
            candidate,
            fields.into_iter().filter(|key| key != "meshInboundPolicy"),
        );
        record_fields(
            &mut self.settings,
            &old[settings_key],
            &candidate[settings_key],
            settings,
        );
        self.save(candidate);
    }
}

pub(crate) fn subscription_mesh_source(row: &Value) -> Cow<'_, Value> {
    let Some(protocol) = MeshProtocol::from_subscription(row) else {
        return Cow::Borrowed(row);
    };
    let source = SubscriptionMeshSource::read(row, protocol);
    if source.fields.is_empty() && source.settings.is_empty() {
        return Cow::Borrowed(row);
    }
    let mut projected = row.clone();
    if let Some(fields) = projected.as_object_mut() {
        patch(fields, source.fields);
    }
    if let Some(settings) = projected[protocol.settings_key()].as_object_mut() {
        patch(settings, source.settings);
    }
    Cow::Owned(projected)
}

/// The caller has already matched the preserved source in the refresh graph.
/// Remember the new provider values so successive refreshes use the same source.
pub(crate) fn preserve_subscription_mesh_overrides(new: &mut Value, old: &Value) {
    let Some(protocol) = MeshProtocol::from_subscription(old) else {
        return;
    };
    let mut source = SubscriptionMeshSource::read(old, protocol);
    fn apply_fields(destination: &mut Value, source: &mut Map<String, Value>, local: &Value) {
        if let Some(destination) = destination.as_object_mut() {
            let overrides = source
                .iter_mut()
                .map(|(key, value)| {
                    *value = destination.get(key).cloned().unwrap_or(Value::Null);
                    (key.clone(), local[key].clone())
                })
                .collect();
            patch(destination, overrides);
        }
    }
    apply_fields(new, &mut source.fields, old);
    let key = protocol.settings_key();
    if let Some(settings) = new.get_mut(key) {
        apply_fields(settings, &mut source.settings, &old[key]);
    }
    source.save(new);
}

pub(crate) fn subscription_field_editable(protocol: MeshProtocol, top: bool, key: &str) -> bool {
    if top {
        return protocol != MeshProtocol::Warp
            && (matches!(key, "name" | "onDemand" | "detour" | "meshInboundPolicy")
                || protocol == MeshProtocol::WireGuard && matches!(key, "address" | "port"));
    }
    match protocol {
        MeshProtocol::WireGuard => matches!(
            key,
            "localAddress"
                | "allowedIPs"
                | "allowInternet"
                | "alwaysRouteSubnets"
                | "persistentKeepalive"
                | "mtu"
                | "workers"
                | "reserved"
        ),
        MeshProtocol::Tailscale => matches!(
            key,
            "acceptRoutes"
                | "routes"
                | "exitNode"
                | "exitNodeAllowLanAccess"
                | "alwaysRouteSubnets"
                | "advertiseRoutes"
                | "acceptDefaultResolvers"
                | "resolveByName"
                | "listenPort"
        ),
        MeshProtocol::Warp => false,
    }
}

fn patch(target: &mut Map<String, Value>, fields: Map<String, Value>) {
    for (key, value) in fields {
        if value.is_null() {
            target.remove(&key);
        } else {
            target.insert(key, value);
        }
    }
}

pub(crate) struct DraftLogin<'a> {
    pub(crate) revision: u64,
    pub(crate) id: &'a str,
    pub(crate) attempt: &'a str,
    pub(crate) form: &'a str,
    pub(crate) mode: LoginMode,
    pub(crate) edit: MeshEdit,
}

pub(crate) async fn login_draft(
    state: &AppRuntime,
    draft: DraftLogin<'_>,
    emitter: Arc<dyn AuthUrlEmitter>,
) -> ApiResponse<Value> {
    let DraftLogin {
        revision,
        id,
        attempt,
        form,
        mode,
        edit,
    } = draft;
    let MeshEdit::Save {
        id: saved_id,
        protocol: MeshProtocol::Tailscale,
        fields,
        mut settings,
        clear_credential_revision: None,
    } = edit
    else {
        return ApiResponse::err_with_code(
            "Invalid Tailscale draft.",
            "TAILSCALE_LOGIN_BAD_SERVER",
        );
    };
    if !saved_id.is_empty()
        || state.mesh().tailscale_state_dir(id).is_err()
        || state.config().saved_revision() != revision
    {
        return ApiResponse::err_with_code(CONFLICT, "TAILSCALE_LOGIN_BAD_SERVER");
    }
    if mode == LoginMode::Browser {
        settings.remove("authKey");
    } else if settings
        .get("authKey")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return ApiResponse::err_with_code("Auth Key is missing.", "authKeyRequired");
    }
    let Ok(mut candidate) = merge(MeshProtocol::Tailscale, None, fields, settings) else {
        return ApiResponse::err_with_code(
            "Invalid Tailscale draft.",
            "TAILSCALE_LOGIN_BAD_SERVER",
        );
    };
    candidate["id"] = id.into();
    if state
        .mesh()
        .prepare_tailscale_login(id, attempt, Some(form), true)
        .await
        .is_err()
    {
        return ApiResponse::err_with_code(
            "The login request was not admitted.",
            "TAILSCALE_LOGIN_BAD_ATTEMPT",
        );
    }
    let saved = Box::pin(save_tailscale_login_profile(
        state, candidate, attempt, revision,
    ))
    .await;
    let revision = match saved.data.flatten() {
        Some(TailscaleProfileSave::Saved { revision }) if saved.success => revision,
        _ => {
            return ApiResponse::err_with_code(
                "The draft could not be applied to the active configuration.",
                saved.code.as_deref().unwrap_or("readyUnknown"),
            )
        }
    };
    Box::pin(login_saved(
        state,
        revision,
        id,
        attempt,
        Some(form),
        mode,
        emitter,
    ))
    .await
}

pub(crate) async fn cancel_login(
    state: &AppRuntime,
    id: &str,
    attempt: &str,
    discard_draft: bool,
) -> Result<(), String> {
    Box::pin(cancel_tailscale_login_for_runtime(
        state,
        id,
        attempt,
        discard_draft,
    ))
    .await
}

pub(crate) async fn login(
    state: &AppRuntime,
    revision: u64,
    id: &str,
    attempt: &str,
    mode: LoginMode,
    emitter: Arc<dyn AuthUrlEmitter>,
) -> ApiResponse<Value> {
    Box::pin(login_saved(
        state, revision, id, attempt, None, mode, emitter,
    ))
    .await
}

pub(crate) struct LoginProfileEdit {
    pub(crate) mode: LoginMode,
    pub(crate) name: Option<String>,
    pub(crate) control_url: Option<String>,
    pub(crate) key: Option<String>,
}

pub(crate) async fn login_updated_profile(
    state: &AppRuntime,
    revision: u64,
    id: &str,
    attempt: &str,
    edit: LoginProfileEdit,
    emitter: Arc<dyn AuthUrlEmitter>,
) -> ApiResponse<Value> {
    Box::pin(login_profile_on_generation(
        state, revision, id, attempt, edit, emitter, None,
    ))
    .await
}

async fn login_profile_on_generation(
    state: &AppRuntime,
    revision: u64,
    id: &str,
    attempt: &str,
    edit: LoginProfileEdit,
    emitter: Arc<dyn AuthUrlEmitter>,
    expected_generation: Option<u64>,
) -> ApiResponse<Value> {
    let changed = || ApiResponse::err_with_code(CONFLICT, "TAILSCALE_LOGIN_BAD_SERVER");
    let mode = edit.mode;
    let key = edit
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some((config, actual)) = state.config().published_config() else {
        return changed();
    };
    let Ok(saved) = find(&config, id) else {
        return changed();
    };
    if actual != revision
        || (mode == LoginMode::Authkey && key.is_none())
        || MeshProtocol::from_row(saved) != Some(MeshProtocol::Tailscale)
    {
        return changed();
    }
    let generation = state.proxy().core_generation();
    if expected_generation.is_some_and(|expected| expected != generation) {
        return ApiResponse::err_with_code(CONFLICT, "TAILSCALE_SWITCH_STOP_CHANGED");
    }
    let cached = match state
        .mesh()
        .tailscale_state_dir(id)
        .and_then(|path| tailscale_state_exists_at(&path, true))
    {
        Ok(cached) => cached,
        Err(_) => {
            return ApiResponse::err_with_code(
                "Cannot confirm the existing Tailscale identity.",
                "TAILSCALE_STATE_QUERY_FAILED",
            )
        }
    };
    let Ok(authority) = tailscale_control_authority(saved) else {
        return changed();
    };
    let candidate = match login_profile_candidate(saved, &edit) {
        Ok(candidate) => candidate,
        Err(code) => return ApiResponse::err_with_code("The Tailscale profile is invalid.", code),
    };
    let Ok(candidate_authority) = tailscale_control_authority(&candidate) else {
        return changed();
    };
    let retire = cached && (mode == LoginMode::Authkey || authority != candidate_authority);
    let credential_revision = tailscale_credential_revision(saved);
    let native_replacement = cfg!(any(target_os = "android", target_os = "ios")) && retire;
    if state.config().saved_revision() != revision
        || state.proxy().core_generation() != generation
        || state
            .mesh()
            .prepare_tailscale_login(id, attempt, Some(attempt), true)
            .await
            .is_err()
    {
        return changed();
    }

    if native_replacement || credential_revision.is_some() {
        let request = LoginRequest {
            attempt_id: attempt.into(),
            mode,
            replace_identity: retire,
            reuse_retained_auth_key: false,
            expected_credential_revision: credential_revision,
        };
        return Box::pin(tailscale_login_core(
            state,
            candidate,
            request,
            emitter,
            Some(revision),
            true,
        ))
        .await
        .unwrap_or_else(|()| changed());
    }

    // The legacy desktop path without an installed credential record first
    // retires a confirmed local identity, keeping only this unclaimed attempt.
    let config = state.config();
    let revision = if retire {
        let result = Box::pin(logout_tailscale_core(
            state,
            id.into(),
            Some(attempt.into()),
            Some(revision),
            Some(generation),
        ))
        .await
        .unwrap_or_else(|()| changed());
        if !result.success {
            return result;
        }
        let Some((current, revision)) = config.published_config() else {
            return changed();
        };
        if find(&current, id).ok() != Some(saved) {
            return changed();
        }
        revision
    } else {
        revision
    };

    let Some(active) = state
        .mesh()
        .provisional_tailscale_draft_attempt(id, attempt)
    else {
        return changed();
    };
    let prepare = || {
        if active.cancelled() {
            return Err(CONFLICT.into());
        }
        server_update_core(config, candidate.clone(), revision)
    };
    if Box::pin(commit_server_edit(config, &state.proxy, prepare))
        .await
        .is_err()
    {
        return changed();
    }
    state.proxy().push_pending_changes();
    let Some((current, revision)) = config.published_config() else {
        return changed();
    };
    let Ok(row) = find(&current, id) else {
        return changed();
    };
    if row["tailscaleSettings"]["authKey"].as_str() != key
        || row["name"] != candidate["name"]
        || tailscale_control_authority(row).ok().as_deref() != Some(candidate_authority.as_str())
    {
        return changed();
    }
    Box::pin(login_saved(
        state,
        revision,
        id,
        attempt,
        Some(attempt),
        mode,
        emitter,
    ))
    .await
}

fn login_profile_candidate(saved: &Value, edit: &LoginProfileEdit) -> Result<Value, &'static str> {
    let LoginProfileEdit {
        mode,
        name,
        control_url,
        key,
    } = edit;
    let key = key.as_deref().map(str::trim).filter(|key| !key.is_empty());
    if *mode == LoginMode::Authkey && key.is_none() || *mode == LoginMode::Browser && key.is_some()
    {
        return Err("TAILSCALE_LOGIN_BAD_SERVER");
    }
    let mut candidate = saved.clone();
    let mut settings = saved["tailscaleSettings"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(name) = name.as_deref().map(str::trim) {
        if name.is_empty() {
            return Err("TAILSCALE_NAME_REQUIRED");
        }
        candidate["name"] = name.into();
    }
    if let Some(url) = control_url.as_deref().map(str::trim) {
        if url.is_empty() {
            settings.remove("controlUrl");
        } else if tailscale_control_url_reject(url).is_some() {
            return Err("TAILSCALE_CONTROL_URL_INVALID");
        } else {
            settings.insert("controlUrl".into(), url.into());
        }
    }
    if let Some(key) = key {
        settings.insert("authKey".into(), key.into());
    } else {
        settings.remove("authKey");
    }
    candidate["tailscaleSettings"] = Value::Object(settings);
    normalized_add_server(candidate).map_err(|_| "TAILSCALE_LOGIN_BAD_SERVER")
}

async fn login_saved(
    state: &AppRuntime,
    revision: u64,
    id: &str,
    attempt: &str,
    form: Option<&str>,
    mode: LoginMode,
    emitter: Arc<dyn AuthUrlEmitter>,
) -> ApiResponse<Value> {
    let failed = || {
        ApiResponse::err_with_code(
            "The saved Tailscale identity changed.",
            "TAILSCALE_LOGIN_BAD_SERVER",
        )
    };
    let Some(mut row) = state
        .config()
        .published_config()
        .filter(|(_, actual)| *actual == revision)
        .and_then(|(config, _)| {
            find(&config, id)
                .ok()
                .filter(|row| MeshProtocol::from_row(row) == Some(MeshProtocol::Tailscale))
                .cloned()
        })
    else {
        return failed();
    };
    if state.mesh().tailscale_state_dir(id).is_err() {
        return failed();
    }
    let credential_revision = tailscale_credential_revision(&row);
    let use_retained_key = mode == LoginMode::Authkey && reusable_key(&row);
    if mode == LoginMode::Browser || use_retained_key {
        // Browser mode must never present an AuthKey. Reuse delegates to its
        // existing authority-bound credential owner and supplies no key itself.
        if let Some(settings) = row["tailscaleSettings"].as_object_mut() {
            settings.remove("authKey");
        }
    }
    let request = LoginRequest {
        attempt_id: attempt.to_owned(),
        mode,
        replace_identity: false,
        reuse_retained_auth_key: use_retained_key,
        expected_credential_revision: if use_retained_key || mode == LoginMode::Browser {
            credential_revision
        } else {
            None
        },
    };
    if state
        .mesh()
        .prepare_tailscale_login(id, attempt, form, true)
        .await
        .is_err()
    {
        return ApiResponse::err_with_code(
            "The login request was not admitted.",
            "TAILSCALE_LOGIN_BAD_ATTEMPT",
        );
    }
    Box::pin(tailscale_login_core(
        state,
        row,
        request,
        emitter,
        Some(revision),
        true,
    ))
    .await
    .unwrap_or_else(|()| failed())
}

/// Read only local historical account evidence for saved Tailscale nodes.
/// Absent entries carry no answer; cached state never proves live ownership.
pub(crate) fn cached_authorizations(
    state: &AppRuntime,
    revision: u64,
    ids: &[String],
) -> Option<BTreeMap<String, bool>> {
    use crate::commands::config::project_unlocked_ui_view;
    project_unlocked_ui_view(|| -> Result<_, polaris_store::StoreError> {
        let config = state.config();
        let admitted = config.with_current(|saved| {
            if config.saved_revision() != revision {
                return None;
            }
            Some(
                ids.iter()
                    .filter(|id| {
                        find(saved, id).is_ok_and(|row| {
                            MeshProtocol::from_row(row) == Some(MeshProtocol::Tailscale)
                        })
                    })
                    .collect::<HashSet<_>>(),
            )
        })?;
        let Some(admitted) = admitted else {
            return Ok(None);
        };
        let result = admitted
            .into_iter()
            .filter_map(|id| {
                let path = state.mesh().tailscale_state_dir(id).ok()?;
                Some((id.clone(), tailscale_state_exists_at(&path, true).ok()?))
            })
            .collect();
        Ok((config.saved_revision() == revision).then_some(result))
    })
    .ok()
    .flatten()
}

pub(crate) fn reusable_key(row: &Value) -> bool {
    retained_tailscale_auth_key(row)
        .ok()
        .flatten()
        .is_some_and(|key| {
            tailscale_control_authority(row)
                .is_ok_and(|authority| key.control_authority == authority)
        })
}

pub(crate) async fn logout(state: &AppRuntime, revision: u64, id: String) -> ApiResponse<Value> {
    if saved_tailscale_selection(state, revision, &id).is_none() {
        return ApiResponse::err(CONFLICT);
    }
    Box::pin(logout_tailscale_core(state, id, None, Some(revision), None))
        .await
        .unwrap_or_else(|()| ApiResponse::err("Tailscale logout did not return a receipt."))
}

fn saved_tailscale_selection(
    state: &AppRuntime,
    revision: u64,
    id: &str,
) -> Option<Option<String>> {
    let (config, actual) = state.config().published_config()?;
    if actual != revision
        || MeshProtocol::from_row(find(&config, id).ok()?) != Some(MeshProtocol::Tailscale)
    {
        return None;
    }
    Some(config["selectedServerId"].as_str().map(str::to_owned))
}

pub(crate) struct LogoutStop {
    id: String,
    revision: u64,
    request: ExpectedCoreStopRequest,
    pid: u32,
    ready_at: u64,
}

impl LogoutStop {
    fn still_matches(&self, status: &ProxyStatus, generation: u64) -> bool {
        status.main_generation == generation
            && status.owned_stop_context.as_ref().is_some_and(|context| {
                context.selected_server_id == self.request.expected_selected_server_id
                    && context.selection_intent_generation
                        == self.request.expected_selection_intent_generation
            })
    }
}

/// Offer this only after the logout owner reported that the main connection
/// owns the node. The second click must authorize this exact Ready connection.
pub(crate) fn capture_logout_stop(
    state: &AppRuntime,
    revision: u64,
    id: &str,
) -> Option<LogoutStop> {
    let selected = saved_tailscale_selection(state, revision, id)?;
    let status = state.proxy().status_with_owned_stop_context().ok()?;
    let context = status.owned_stop_context.as_ref()?;
    if !status.running
        || status.starting
        || status.main_generation == 0
        || context.selected_server_id != selected
    {
        return None;
    }
    Some(LogoutStop {
        id: id.to_owned(),
        revision,
        request: ExpectedCoreStopRequest {
            expected_main_generation: status.main_generation,
            expected_selected_server_id: selected,
            expected_selection_intent_generation: context.selection_intent_generation,
        },
        pid: status.pid,
        ready_at: status.start_time.filter(|time| *time > 0)?,
    })
}

enum StopFailure {
    Changed,
    Unconfirmed,
}

impl StopFailure {
    fn response(self, switching: bool) -> ApiResponse<Value> {
        match self {
            Self::Changed => ApiResponse::err_with_code(
                "The connection or selected Tailscale node changed.",
                if switching {
                    "TAILSCALE_SWITCH_STOP_CHANGED"
                } else {
                    "TAILSCALE_LOGOUT_STOP_CHANGED"
                },
            ),
            Self::Unconfirmed => ApiResponse::err_with_code(
                "Could not confirm that the main connection stopped.",
                if switching {
                    "TAILSCALE_SWITCH_STOP_FAILED"
                } else {
                    "TAILSCALE_LOGOUT_STOP_FAILED"
                },
            ),
        }
    }
}

async fn stop_owned_connection(
    state: &AppRuntime,
    target: &LogoutStop,
) -> Result<u64, StopFailure> {
    let proxy = &state.proxy;
    let Ok(current) = proxy.status_with_owned_stop_context() else {
        return Err(StopFailure::Changed);
    };
    if !target.still_matches(&current, target.request.expected_main_generation)
        || !current.running
        || current.starting
        || current.pid != target.pid
        || current.start_time != Some(target.ready_at)
        || saved_tailscale_selection(state, target.revision, &target.id).as_ref()
            != Some(&target.request.expected_selected_server_id)
    {
        return Err(StopFailure::Changed);
    }
    let stopped_generation = match Box::pin(proxy.stop_expected(target.request.clone())).await {
        Ok(ExpectedCoreStopResult::Changed) => return Err(StopFailure::Changed),
        Ok(ExpectedCoreStopResult::Stopped {
            expected_main_generation,
            stop_main_generation,
        }) if expected_main_generation == target.request.expected_main_generation
            && stop_main_generation > expected_main_generation =>
        {
            stop_main_generation
        }
        _ => return Err(StopFailure::Unconfirmed),
    };
    let Ok(stopped) = proxy.status_with_owned_stop_context() else {
        return Err(StopFailure::Unconfirmed);
    };
    if !target.still_matches(&stopped, stopped_generation)
        || saved_tailscale_selection(state, target.revision, &target.id).as_ref()
            != Some(&target.request.expected_selected_server_id)
    {
        return Err(StopFailure::Changed);
    }
    if stopped.running || stopped.starting {
        return Err(StopFailure::Unconfirmed);
    }
    Ok(stopped_generation)
}

pub(crate) async fn stop_then_logout(state: &AppRuntime, target: LogoutStop) -> ApiResponse<Value> {
    let generation = match stop_owned_connection(state, &target).await {
        Ok(generation) => generation,
        Err(error) => return error.response(false),
    };
    Box::pin(logout_tailscale_core(
        state,
        target.id,
        None,
        Some(target.revision),
        Some(generation),
    ))
    .await
    .unwrap_or_else(|()| StopFailure::Unconfirmed.response(false))
}

pub(crate) async fn stop_then_login_updated_profile(
    state: &AppRuntime,
    target: LogoutStop,
    attempt: &str,
    edit: LoginProfileEdit,
    emitter: Arc<dyn AuthUrlEmitter>,
) -> ApiResponse<Value> {
    if state
        .mesh()
        .prepare_tailscale_login(&target.id, attempt, Some(attempt), true)
        .await
        .is_err()
        || state
            .mesh()
            .provisional_tailscale_draft_attempt(&target.id, attempt)
            .is_none_or(|active| active.cancelled())
    {
        return ApiResponse::err_with_code(
            "Tailscale authorization was cancelled.",
            "TAILSCALE_LOGIN_BAD_ATTEMPT",
        );
    }
    let generation = match stop_owned_connection(state, &target).await {
        Ok(generation) => generation,
        Err(error) => return error.response(true),
    };
    Box::pin(login_profile_on_generation(
        state,
        target.revision,
        &target.id,
        attempt,
        edit,
        emitter,
        Some(generation),
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn updated_browser_profile_keeps_other_fields_and_never_presents_a_saved_key() {
        let saved = json!({
            "id": "tailnet", "protocol": "tailscale", "name": "Previous",
            "tailscaleSettings": {"authKey": "fixture-old-key", "acceptRoutes": true}
        });
        let edit = LoginProfileEdit {
            mode: LoginMode::Browser,
            name: Some("Updated".into()),
            control_url: Some("https://login.example.test".into()),
            key: None,
        };
        let candidate = login_profile_candidate(&saved, &edit).unwrap();
        assert_eq!(candidate["name"], "Updated");
        assert_eq!(
            candidate["tailscaleSettings"]["controlUrl"],
            "https://login.example.test"
        );
        assert_eq!(candidate["tailscaleSettings"]["acceptRoutes"], true);
        assert!(candidate["tailscaleSettings"]["authKey"].is_null());
        assert_eq!(saved["tailscaleSettings"]["authKey"], "fixture-old-key");
    }

    #[test]
    fn mixed_removal_is_atomic_and_requires_a_current_exit_replacement() {
        let mut config = json!({
            "servers": [
                {"id": "tailnet", "protocol": "tailscale", "name": "Tailnet"},
                {"id": "manual", "protocol": "trojan", "name": "Manual", "address":"example.test", "port":443},
                {"id": "managed", "protocol": "trojan", "name": "Managed", "address":"example.test",
                    "port":443, "subscriptionId": "sub"}
            ],
            "selectedServerId": "tailnet"
        });
        let before = config.clone();
        let ids = ["tailnet".to_owned(), "manual".to_owned()];
        assert!(remove_nodes(&mut config, &ids, None).is_err());
        assert_eq!(config, before);
        let direct = polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID;
        assert!(remove_nodes(
            &mut config,
            &["tailnet".into(), "managed".into()],
            Some(direct)
        )
        .is_err());
        assert_eq!(config, before);
        assert_eq!(remove_nodes(&mut config, &ids, Some(direct)).unwrap(), 2);
        assert_eq!(config["selectedServerId"], direct);
        assert_eq!(config["servers"].as_array().unwrap().len(), 1);
        assert_eq!(config["servers"][0]["id"], "managed");
    }

    #[test]
    fn subscription_mesh_save_preserves_credentials_and_action_boundaries() {
        let mut config = json!({
            "servers": [
                {
                    "id": "wg", "name": "WG", "protocol": "wireguard", "address": "peer.test",
                    "port": 51820, "subscriptionId": "sub", "providerName": "provider",
                    "bindInterface": "stale-local", "wireguardSettings": {
                        "privateKey": "fixture-private", "peerPublicKey": "fixture-peer",
                        "preSharedKey": "fixture-psk", "localAddress": ["10.1.0.2/32"],
                    }
                },
                {
                    "id": "ts", "name": "TS", "protocol": "tailscale", "subscriptionId": "sub",
                    "providerName": "provider", "tailscaleSettings": {
                        "controlUrl": "https://login.example.test", "authKey": "fixture-auth",
                        "retainedAuthKey": {
                            "authKey": "fixture-retained", "controlAuthority": "https://login.example.test"
                        },
                    }
                },
            ],
            "selectedServerId": "ts"
        });
        let before = config.clone();
        let save = |id: &str, protocol, node, settings, revision| MeshEdit::Save {
            id: id.into(),
            protocol,
            fields: fields(node),
            settings: fields(settings),
            clear_credential_revision: revision,
        };
        for (id, protocol) in [
            ("wg", MeshProtocol::WireGuard),
            ("ts", MeshProtocol::Tailscale),
        ] {
            assert!(find_subscription(&config, id).is_some_and(|(_, kind)| kind == protocol));
            assert!(find(&config, id).is_err());
            let row = find_unique_node(&config, id).unwrap();
            assert!(!is_batch_node_removable(row));
            assert!(remove_nodes(&mut config, &[id.into()], None).is_err());
            let unchanged = save(id, protocol, json!({}), json!({}), None);
            assert_eq!(prepare(&mut config, unchanged), Ok(false));
            assert_eq!(config, before);
        }
        for (id, protocol, node, settings, revision) in [
            (
                "wg",
                MeshProtocol::WireGuard,
                json!({"subscriptionId": "other"}),
                json!({}),
                None,
            ),
            (
                "wg",
                MeshProtocol::WireGuard,
                json!({"bindInterface": "override"}),
                json!({}),
                None,
            ),
            (
                "wg",
                MeshProtocol::WireGuard,
                json!({}),
                json!({"preSharedKey": null}),
                None,
            ),
            (
                "wg",
                MeshProtocol::WireGuard,
                json!({}),
                json!({"peerPublicKey": "changed"}),
                None,
            ),
            (
                "wg",
                MeshProtocol::WireGuard,
                json!({}),
                json!({"system": true}),
                None,
            ),
            (
                "ts",
                MeshProtocol::Tailscale,
                json!({"providerName": "other"}),
                json!({}),
                None,
            ),
            (
                "ts",
                MeshProtocol::Tailscale,
                json!({}),
                json!({"controlUrl": "https://new.test"}),
                None,
            ),
            (
                "ts",
                MeshProtocol::Tailscale,
                json!({}),
                json!({"authKey": "changed"}),
                None,
            ),
            (
                "ts",
                MeshProtocol::Tailscale,
                json!({}),
                json!({"retainedAuthKey": null}),
                None,
            ),
            (
                "ts",
                MeshProtocol::Tailscale,
                json!({}),
                json!({}),
                Some("fixture-revision".into()),
            ),
        ] {
            assert!(prepare(&mut config, save(id, protocol, node, settings, revision)).is_err());
            assert_eq!(config, before);
        }
        let wg = save(
            "wg",
            MeshProtocol::WireGuard,
            json!({"name": "WG updated"}),
            json!({"mtu": 1380}),
            None,
        );
        let ts = save(
            "ts",
            MeshProtocol::Tailscale,
            json!({"name": "TS updated"}),
            json!({"routes": ["10.10.0.0/16"], "acceptRoutes": true}),
            None,
        );
        assert_eq!(prepare(&mut config, wg), Ok(true));
        assert_eq!(prepare(&mut config, ts), Ok(true));
        let rows = config["servers"].as_array().unwrap();
        assert_eq!(rows[0]["name"], "WG updated");
        assert_eq!(rows[0]["wireguardSettings"]["mtu"], 1380);
        assert!(rows[0].get("bindInterface").is_none());
        assert_eq!(rows[1]["name"], "TS updated");
        assert_eq!(
            rows[1]["tailscaleSettings"]["routes"],
            json!(["10.10.0.0/16"])
        );
        for (actual, original) in rows.iter().zip(before["servers"].as_array().unwrap()) {
            for field in ["id", "subscriptionId", "providerName"] {
                assert_eq!(actual[field], original[field]);
            }
        }
        for field in ["privateKey", "peerPublicKey", "preSharedKey"] {
            assert_eq!(
                rows[0]["wireguardSettings"][field],
                before["servers"][0]["wireguardSettings"][field]
            );
        }
        for field in ["controlUrl", "authKey", "retainedAuthKey"] {
            assert_eq!(
                rows[1]["tailscaleSettings"][field],
                before["servers"][1]["tailscaleSettings"][field]
            );
        }
        assert_eq!(config["selectedServerId"], before["selectedServerId"]);
    }

    #[test]
    fn renaming_wireguard_preserves_active_and_unknown_settings_and_clears_retired_fields() {
        let original = json!({
            "id": "wg-1", "protocol": "wireguard", "name": "Original",
            "address": "peer.example", "port": 51820,
            "wireguardSettings": {
                "privateKey": "fixture-private", "peerPublicKey": "fixture-public",
                "localAddress": ["10.0.0.2/32"], "allowedIPs": ["10.1.0.0/16", "fd00::/64"],
                "reverseMesh": true, "SYSTEM_INTERFACE_NAME": "old-tun", "futureField": 19,
            },
            "meshInboundPolicy": {"mode": "block"},
        });
        let merged = merge(
            MeshProtocol::WireGuard,
            Some(&original),
            fields(json!({"name": "Edited"})),
            Map::new(),
        )
        .unwrap();
        assert_eq!(merged["name"], "Edited");
        assert_eq!(
            merged["wireguardSettings"],
            json!({
                "privateKey": "fixture-private", "peerPublicKey": "fixture-public",
                "localAddress": ["10.0.0.2/32"], "allowedIPs": ["10.1.0.0/16", "fd00::/64"],
                "futureField": 19,
            })
        );
        assert_eq!(merged["meshInboundPolicy"], original["meshInboundPolicy"]);
    }

    #[test]
    fn system_access_cannot_be_requested_and_invalid_inbound_grants_fail_closed() {
        for field in ["reverseMesh", "system"] {
            let settings = Map::from_iter([(field.to_owned(), Value::Bool(true))]);
            assert!(merge(
                MeshProtocol::Tailscale,
                None,
                fields(json!({"name": "TS"})),
                settings,
            )
            .is_err());
        }
        let mut policy = fields(json!({
            "name": "Tailnet", "meshInboundPolicy": {
                "mode": "allowlist", "rules": [{
                    "sourceCidrs": ["100.64.0.0/10"], "network": "udp", "ports": ["53"],
                    "target": "local",
                }],
            },
        }));
        let accepted = merge(MeshProtocol::Tailscale, None, policy.clone(), Map::new()).unwrap();
        assert_eq!(accepted["meshInboundPolicy"], policy["meshInboundPolicy"]);
        policy.get_mut("meshInboundPolicy").unwrap()["rules"][0]["ports"][0] = json!("65536");
        assert_eq!(
            merge(MeshProtocol::Tailscale, None, policy, Map::new()).unwrap_err(),
            "mesh-inbound-port-invalid",
        );
    }

    #[test]
    fn stop_confirmation_is_bound_to_both_generation_and_selection_intent() {
        use crate::runtime::proxy::OwnedStopContext;

        let target = LogoutStop {
            id: "ts-1".into(),
            revision: 3,
            request: ExpectedCoreStopRequest {
                expected_main_generation: 7,
                expected_selected_server_id: Some("selected".into()),
                expected_selection_intent_generation: 4,
            },
            pid: 201,
            ready_at: 15,
        };
        let mut snapshot = ProxyStatus {
            main_generation: 7,
            owned_stop_context: Some(OwnedStopContext {
                selected_server_id: Some("selected".into()),
                selection_intent_generation: 4,
            }),
            ..Default::default()
        };
        assert!(target.still_matches(&snapshot, 7));
        snapshot.main_generation = 8;
        assert!(!target.still_matches(&snapshot, 7));
        snapshot
            .owned_stop_context
            .as_mut()
            .unwrap()
            .selection_intent_generation = 5;
        assert!(!target.still_matches(&snapshot, 8));
    }

    #[test]
    fn changing_control_authority_cannot_reuse_a_saved_key() {
        let original = json!({
            "id": "ts-1", "name": "Original", "protocol": "tailscale",
            "tailscaleSettings": {
                "controlUrl": "https://existing.example",
                "retainedAuthKey": {"authKey": "fixture-key", "controlAuthority": "https://existing.example"},
            },
        });
        assert!(reusable_key(&original));
        let redirected = fields(json!({"controlUrl": "https://new.example"}));
        let candidate = merge(
            MeshProtocol::Tailscale,
            Some(&original),
            Map::new(),
            redirected,
        )
        .unwrap();
        assert!(!reusable_key(&candidate));
    }

    #[test]
    fn mesh_credential_clear_carries_the_original_revision_to_the_config_writer() {
        let mut config = json!({"servers": [{
            "id": "ts-1", "name": "Tailnet", "protocol": "tailscale",
            "tailscaleSettings": {"authKey": "fixture-only"}
        }]});
        let before = config["servers"][0].clone();
        let expected = tailscale_credential_revision(&before).unwrap();
        assert!(prepare(
            &mut config,
            MeshEdit::Save {
                id: "ts-1".into(),
                protocol: MeshProtocol::Tailscale,
                fields: Map::new(),
                settings: Map::new(),
                clear_credential_revision: Some(expected.clone()),
            }
        )
        .unwrap());
        let candidate = &config["servers"][0];
        assert_eq!(candidate["tailscaleSettings"], before["tailscaleSettings"]);
        assert_eq!(
            candidate["tailscaleCredentialIntent"],
            json!({
                "action": "clear",
                "expectedCredentialRevision": expected,
            })
        );
    }

    #[test]
    fn native_detour_accepts_an_outbound_but_refuses_new_endpoint_references() {
        let mut config = json!({"servers": [
            {"id": "mesh", "name": "Tailnet", "protocol": "tailscale", "tailscaleSettings": {}},
            {"id": "other-mesh", "name": "Another tailnet", "protocol": "tailscale"},
            {"id": "front", "name": "SOCKS", "protocol": "socks", "address": "proxy.example", "port": 1080}
        ]});
        let edit = |target| MeshEdit::Save {
            id: "mesh".into(),
            protocol: MeshProtocol::Tailscale,
            fields: fields(json!({"detour": target})),
            settings: Map::new(),
            clear_credential_revision: None,
        };
        assert!(prepare(&mut config, edit("front")).unwrap());
        assert_eq!(config["servers"][0]["detour"], "front");
        assert_eq!(
            prepare(&mut config, edit("other-mesh")).unwrap_err(),
            "mesh-detour-unavailable"
        );
        assert_eq!(config["servers"][0]["detour"], "front");
    }
}
