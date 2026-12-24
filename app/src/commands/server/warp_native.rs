//! Native WARP actions share the existing provider and the saved-node writer.
use polaris_config_engine::{
    user_config::server_config::{lands_in_endpoints, Protocol, ServerConfig},
    warp::is_warp_server,
};
use polaris_mesh::warp::WarpWireGuardDraft;
use serde_json::{json, Map, Value};

use super::{
    append_normalized_server, normalized_add_server, warp_apply_license_core, warp_credentials,
    warp_register_core, AppRuntime, ConfigDecision,
};

pub(crate) fn is_warp(row: &Value) -> bool {
    row["protocol"] == "wireguard"
        && serde_json::from_value::<ServerConfig>(row.clone())
            .is_ok_and(|server| is_warp_server(&server))
}

pub(crate) fn has_free_slot(config: &Value) -> bool {
    config["servers"]
        .as_array()
        .is_some_and(|rows| !rows.iter().any(is_warp))
}

pub(crate) fn has_credentials(row: &Value) -> bool {
    warp_credentials(row).is_some_and(|(id, token)| !id.is_empty() && !token.is_empty())
}

pub(in crate::commands) fn valid_detour(config: &Value, id: &str, detour: &str) -> bool {
    detour.is_empty()
        || detour != id
            && config["servers"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|row| {
                    row["id"] == detour
                        && row["customSettings"]["isEndpoint"] != true
                        && serde_json::from_value::<Protocol>(row["protocol"].clone())
                            .is_ok_and(|protocol| !lands_in_endpoints(protocol))
                })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WarpFailure {
    Changed,
    SlotOccupied,
    Registration,
    Save,
    Readback,
    NoCredentials,
    License,
    Deregistration,
}

/// This value stays in the Rust form across local-save retries. It is never
/// included in a component model or formatted in diagnostics.
pub(crate) struct Registered {
    server: Value,
    committed: bool,
}

impl Registered {
    pub(crate) async fn create(
        state: &AppRuntime,
        revision: u64,
        fields: Map<String, Value>,
        settings: Map<String, Value>,
        license: Option<String>,
    ) -> Result<Self, WarpFailure> {
        let (current, observed) = state
            .config()
            .published_config()
            .ok_or(WarpFailure::Changed)?;
        if observed != revision || state.config().saved_revision() != revision {
            return Err(WarpFailure::Changed);
        }
        if !has_free_slot(&current) || !state.proxy().warp_slot_released() {
            return Err(WarpFailure::SlotOccupied);
        }
        if !valid_detour(
            &current,
            "",
            fields
                .get("detour")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ) {
            return Err(WarpFailure::Changed);
        }
        let draft = warp_register_core(state, license)
            .await
            .data
            .ok_or(WarpFailure::Registration)?;
        let id = uuid::Uuid::new_v4().to_string();
        let server = match registered_node(id, &draft, fields, settings) {
            Ok(server) => server,
            Err(error) => {
                if state
                    .mesh()
                    .try_enqueue_warp_deregister(
                        &draft.warp_device.device_id,
                        &draft.warp_device.token,
                    )
                    .is_err()
                {
                    return Err(WarpFailure::Deregistration);
                }
                return Err(error);
            }
        };
        Ok(Self {
            server,
            committed: false,
        })
    }

    /// Registration has already succeeded. Keep its exact ID, payload and
    /// provider credentials while local storage catches up.
    pub(crate) fn save(&mut self, state: &AppRuntime) -> Result<(), WarpFailure> {
        let expected = &self.server;
        let id = expected["id"].as_str().ok_or(WarpFailure::Save)?;
        if !self.committed {
            let running_slot_released = state.proxy().warp_slot_released();
            let (outcome, _) = state
                .config()
                .update(|current| {
                    // Try the existing exact-id readback first. That makes a save
                    // retried after an ambiguous write safe even with the slot filled.
                    if current["servers"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
                    {
                        return ConfigDecision::Skip(if stored_registration(current, expected) {
                            Ok(())
                        } else {
                            Err(WarpFailure::Changed)
                        });
                    }
                    if !running_slot_released || !has_free_slot(current) {
                        return ConfigDecision::Skip(Err(WarpFailure::SlotOccupied));
                    }
                    if !valid_detour(current, id, expected["detour"].as_str().unwrap_or_default()) {
                        return ConfigDecision::Skip(Err(WarpFailure::Changed));
                    }
                    match append_normalized_server(current, expected) {
                        ConfigDecision::Write(result) => {
                            ConfigDecision::Write(result.map(|_| ()).map_err(|_| WarpFailure::Save))
                        }
                        ConfigDecision::Skip(result) => {
                            ConfigDecision::Skip(result.map(|_| ()).map_err(|_| WarpFailure::Save))
                        }
                    }
                })
                .map_err(|_| WarpFailure::Save)?;
            outcome?;
            self.committed = true;
            state.proxy().push_pending_changes();
        }
        let readback = state
            .config()
            .load_full()
            .map_err(|_| WarpFailure::Readback)?;
        stored_registration(&readback, expected)
            .then_some(())
            .ok_or(WarpFailure::Readback)
    }

    /// Only a confirmed discard can retire an uncommitted device. If a prior
    /// save reached disk, the saved node owns its credentials and deletion.
    pub(crate) fn discard(&self, state: &AppRuntime) -> Result<(), WarpFailure> {
        if self.committed {
            return Ok(());
        }
        let (device_id, token) =
            warp_credentials(&self.server).ok_or(WarpFailure::Deregistration)?;
        let config = state
            .config()
            .load_full()
            .map_err(|_| WarpFailure::Deregistration)?;
        if config["servers"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| warp_credentials(row) == Some((device_id, token)))
        }) {
            return Ok(());
        }
        state
            .mesh()
            .try_enqueue_warp_deregister(device_id, token)
            .map_err(|_| WarpFailure::Deregistration)
    }
}

fn registered_node(
    id: String,
    draft: &WarpWireGuardDraft,
    mut fields: Map<String, Value>,
    mut settings: Map<String, Value>,
) -> Result<Value, WarpFailure> {
    if draft.private_key.is_empty()
        || draft.peer_public_key.is_empty()
        || draft.local_address.is_empty()
        || draft.warp_device.device_id.is_empty()
        || draft.warp_device.token.is_empty()
    {
        return Err(WarpFailure::Registration);
    }
    fields
        .entry("address")
        .or_insert_with(|| json!(draft.address));
    fields.entry("port").or_insert_with(|| json!(draft.port));
    fields.insert("id".into(), json!(id));
    fields.insert("protocol".into(), json!("wireguard"));
    settings.insert("privateKey".into(), json!(draft.private_key));
    settings.insert("peerPublicKey".into(), json!(draft.peer_public_key));
    settings.insert("localAddress".into(), json!(draft.local_address));
    if let Some(reserved) = &draft.reserved {
        settings.insert("reserved".into(), json!(reserved));
    }
    settings.insert("warpDevice".into(), json!(draft.warp_device));
    fields.insert("wireguardSettings".into(), Value::Object(settings));
    normalized_add_server(Value::Object(fields)).map_err(|_| WarpFailure::Save)
}

fn stored_registration(config: &Value, expected: &Value) -> bool {
    let mut matches = config["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["id"] == expected["id"]);
    let Some(saved) = matches.next() else {
        return false;
    };
    matches.next().is_none()
        && is_warp(saved)
        && saved["address"] == expected["address"]
        && saved["port"] == expected["port"]
        && warp_credentials(saved) == warp_credentials(expected)
        && ["privateKey", "peerPublicKey"]
            .iter()
            .all(|key| saved["wireguardSettings"][*key] == expected["wireguardSettings"][*key])
}

/// A successful HTTP result alone is insufficient to report WARP+.
pub(crate) async fn apply_license(
    state: &AppRuntime,
    revision: u64,
    id: &str,
    license: &str,
) -> Result<bool, WarpFailure> {
    let (snapshot, observed) = state
        .config()
        .published_config()
        .ok_or(WarpFailure::Changed)?;
    let row = super::mesh_native::find(&snapshot, id).map_err(|_| WarpFailure::Changed)?;
    if observed != revision || !is_warp(row) {
        return Err(WarpFailure::Changed);
    }
    if !has_credentials(row) {
        return Err(WarpFailure::NoCredentials);
    }
    let response = warp_apply_license_core(state, id, license, Some(revision)).await;
    if response.code.as_deref() == Some("WARP_DEVICE_CHANGED") {
        return Err(WarpFailure::Changed);
    }
    if state.config().saved_revision() != revision {
        return Err(WarpFailure::Changed);
    }
    let data = response.data.ok_or(WarpFailure::License)?;
    if data["ok"] != true {
        return Err(WarpFailure::License);
    }
    data["warpPlus"].as_bool().ok_or(WarpFailure::License)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_mesh::warp::{WarpDeviceCreds, WarpDraftMeta};

    fn registration() -> WarpWireGuardDraft {
        WarpWireGuardDraft {
            address: "engage.cloudflareclient.com".into(),
            port: 2408,
            private_key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            peer_public_key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            local_address: vec!["192.0.2.200/32".into()],
            reserved: Some(vec![0, 1, 2]),
            meta: WarpDraftMeta {
                device_id: "fake-device".into(),
                account_id: "fake-account".into(),
                license: "fake-license".into(),
                warp_plus: false,
            },
            warp_device: WarpDeviceCreds {
                device_id: "fake-device".into(),
                token: "fake-token".into(),
            },
        }
    }

    #[test]
    fn registration_keeps_the_provider_identity_and_checks_readback() {
        let draft = registration();
        let saved = registered_node(
            "a2276362-a770-441f-b922-32523daddfd7".into(),
            &draft,
            Map::from_iter([
                ("name".into(), json!("WARP")),
                ("address".into(), json!("192.0.2.25")),
            ]),
            Map::new(),
        )
        .unwrap();
        assert!(is_warp(&saved));
        assert_eq!(saved["address"], "192.0.2.25");
        assert_eq!(saved["port"], draft.port);
        assert!(!saved["wireguardSettings"]
            .as_object()
            .unwrap()
            .contains_key("reverseMesh"));
        assert!(stored_registration(
            &json!({"servers":[saved.clone()]}),
            &saved
        ));
        assert!(!stored_registration(
            &json!({"servers":[saved.clone(), saved.clone()]}),
            &saved
        ));
        let mut replaced = saved.clone();
        replaced["wireguardSettings"]["warpDevice"]["token"] = json!("replaced-fake-token");
        assert!(!stored_registration(&json!({"servers":[replaced]}), &saved));
    }

    #[test]
    fn occupied_slot_includes_imported_legacy_warp_but_not_ordinary_wireguard() {
        let mut imported = registered_node(
            "f5496e2e-52e1-4a96-a474-734fce12049d".into(),
            &registration(),
            Map::from_iter([("name".into(), json!("Imported"))]),
            Map::new(),
        )
        .unwrap();
        imported["wireguardSettings"]
            .as_object_mut()
            .unwrap()
            .remove("warpDevice");
        assert!(!has_free_slot(&json!({"servers":[imported.clone()]})));
        imported["address"] = json!("192.0.2.30");
        assert!(has_free_slot(&json!({"servers":[imported]})));
        assert!(!has_free_slot(&Value::Null));
    }
}
