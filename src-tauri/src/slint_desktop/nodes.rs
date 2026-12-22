//! Safe saved-catalog lens. The renderer's ordered-query and draft state
//! remain separate; never invent raw search or latency data in this adapter.
use crate::runtime::config::{ConfigPublicationCursor, ConfigPublicationRead};
use polaris_config_engine::user_config::{
    auto_select::{pin_from, AutoSelectPin, AutoSelectTarget},
    dns_constants::is_sentinel_selection,
};
use polaris_store::auto_select::{target, ENABLED_KEY, PINS_KEY};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

use super::{resolve_exit, SlintExitLabel};

#[derive(Default)]
pub struct SlintSavedExitCursor(pub(super) ConfigPublicationCursor);

#[derive(Debug, PartialEq, Eq)]
pub enum SlintSavedExitRead {
    Unchanged,
    Unavailable,
    Snapshot(SlintExitLabel),
}

/// Existing Home stopped flow: a manual choice, or the current scope's
/// saved pin only when Auto is explicitly disabled. A historical concrete
/// choice never substitutes for a missing/unknown Auto pin.
pub(super) fn saved_home_exit(config: &Value) -> SlintExitLabel {
    if config["selectionIntent"]["mode"].as_str() == Some("auto") {
        return pinned_home_outlet(config).map_or(SlintExitLabel::Unknown, SlintExitLabel::Named);
    }
    resolve_exit(config["selectedServerId"].as_str(), |id| {
        config["servers"]
            .as_array()?
            .iter()
            .find(|row| row["id"].as_str() == Some(id))
            .and_then(|row| row["name"].as_str())
            .map(str::to_owned)
    })
}

fn pinned_home_outlet(config: &Value) -> Option<String> {
    // A missing or malformed flag is not proof that Auto is disabled.
    if config.get(ENABLED_KEY).and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let target = target(config)?;
    let pins = Vec::<AutoSelectPin>::deserialize(config.get(PINS_KEY)?).ok()?;
    // Normal storage rejects duplicate targets. If an ambiguous publication
    // is ever supplied, do not resolve it by array order on this surface.
    if pins
        .iter()
        .filter(|pin| pin.target == target)
        .nth(1)
        .is_some()
    {
        return None;
    }
    let id = pin_from(&pins, &target)?;
    if id.trim().is_empty() || is_sentinel_selection(Some(id)) {
        return None;
    }
    let mut rows = config["servers"]
        .as_array()?
        .iter()
        .filter(|row| row["id"].as_str() == Some(id));
    let selected = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    if let AutoSelectTarget::Subscription { subscription_id } = target {
        if selected["subscriptionId"].as_str() != Some(subscription_id.as_str())
            || !config["subscriptions"]
                .as_array()?
                .iter()
                .any(|row| row["id"].as_str() == Some(subscription_id.as_str()))
        {
            return None;
        }
    }
    selected["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
}

#[derive(Default)]
pub struct SlintSavedNodesCursor(pub(super) ConfigPublicationCursor);

#[derive(Debug, PartialEq, Eq)]
pub enum SlintSavedNodesRead {
    Unavailable,
    Unchanged,
    /// Every Snapshot replaces the old view, including a changed reload at
    /// the same writer revision. Consumers must not deduplicate by revision.
    Snapshot {
        saved_revision: u64,
        catalog: SlintSavedNodes,
    },
}

/// Saved import order from the existing store, not the Nodes page's default
/// locale-aware Name sort. Blank subscriptions remain in their saved order.
#[derive(Debug, PartialEq, Eq)]
pub struct SlintSavedNodes {
    pub nodes: Vec<SlintSavedNode>,
    pub subscriptions: Vec<SlintNodeSubscription>,
    pub saved_exit_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SlintSavedNode {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub subscription_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SlintNodeSubscription {
    pub id: String,
    pub name: String,
}

fn required(row: &Value, key: &str) -> Option<String> {
    row.get(key)?.as_str().map(str::to_owned)
}

impl SlintSavedNodes {
    pub(super) fn project(config: &Value) -> Option<Self> {
        let rows = config.get("servers")?.as_array()?;
        let mut nodes = Vec::with_capacity(rows.len());
        let mut ids = HashSet::with_capacity(rows.len());
        for row in rows {
            let id = row.get("id")?.as_str()?;
            if id.trim().is_empty() || !ids.insert(id) {
                return None;
            }
            nodes.push(SlintSavedNode {
                id: id.to_owned(),
                name: required(row, "name")?,
                protocol: required(row, "protocol")?,
                subscription_id: required(row, "subscriptionId"),
            });
        }
        // Keep orphan and empty-id membership facts intact for the actual
        // query owner, which already has explicit legacy grouping rules.
        let subscriptions = config
            .get("subscriptions")?
            .as_array()?
            .iter()
            .map(|row| {
                Some(SlintNodeSubscription {
                    id: required(row, "id")?,
                    name: required(row, "name")?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let saved_exit_id = config
            .get("selectedServerId")
            .and_then(Value::as_str)
            .filter(|id| ids.contains(id))
            .map(str::to_owned);
        Some(Self {
            nodes,
            subscriptions,
            saved_exit_id,
        })
    }
}

impl From<ConfigPublicationRead<Option<SlintSavedNodes>>> for SlintSavedNodesRead {
    fn from(read: ConfigPublicationRead<Option<SlintSavedNodes>>) -> Self {
        match read {
            ConfigPublicationRead::Unchanged => Self::Unchanged,
            ConfigPublicationRead::Unavailable
            | ConfigPublicationRead::Snapshot { value: None, .. } => Self::Unavailable,
            ConfigPublicationRead::Snapshot {
                revision,
                value: Some(catalog),
            } => Self::Snapshot {
                saved_revision: revision,
                catalog,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_explicit_saved_home_choice_or_sentinel_supplies_a_caption() {
        let named = json!({"selectedServerId":"node","servers":[
            {"id":"node","name":"香港 02","address":"hidden-address","password":"hidden-password"}
        ]});
        assert_eq!(
            saved_home_exit(&named),
            SlintExitLabel::Named("香港 02".into())
        );
        for (id, expected) in [
            ("__direct__", SlintExitLabel::Direct),
            ("__block__", SlintExitLabel::Blocked),
            ("missing", SlintExitLabel::Unknown),
        ] {
            assert_eq!(
                saved_home_exit(&json!({"selectedServerId": id, "servers":[]})),
                expected
            );
        }
        let mut auto = named;
        auto["selectionIntent"] = json!({"mode":"auto","scope":"global"});
        assert_eq!(saved_home_exit(&auto), SlintExitLabel::Unknown);
        assert_eq!(saved_home_exit(&json!({})), SlintExitLabel::Unknown);
    }

    fn auto_fixture() -> Value {
        json!({
            "autoSelectEnabled": false,
            "selectionIntent": {"mode":"auto", "scope":"subscription", "subscriptionId":"sub A"},
            "selectedServerId": "stale-selected",
            "subscriptions": [{"id":"sub A"}, {"id":"sub/B"}],
            "autoSelectPins": [
                {"target":{"scope":"subscription","subscriptionId":"sub/B"},"serverId":"pin-b"},
                {"target":{"scope":"global"},"serverId":"stale-selected"},
                {"target":{"scope":"subscription","subscriptionId":"sub A"},"serverId":"pin-a"}
            ],
            "servers": [
                {"id":"pin-a","name":"香港 A","subscriptionId":"sub A"},
                {"id":"pin-b","name":"臺北 B","subscriptionId":"sub/B"},
                {"id":"stale-selected","name":"Not the stopped Auto choice"}
            ],
        })
    }

    #[test]
    fn stopped_auto_uses_only_its_exact_disabled_saved_pin() {
        let mut saved = auto_fixture();
        assert_eq!(
            saved_home_exit(&saved),
            SlintExitLabel::Named("香港 A".into())
        );
        saved["selectionIntent"]["subscriptionId"] = json!("sub/B");
        assert_eq!(
            saved_home_exit(&saved),
            SlintExitLabel::Named("臺北 B".into())
        );
        saved["autoSelectEnabled"] = json!(true);
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
        saved["autoSelectEnabled"] = Value::Null;
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
    }

    #[test]
    fn invalid_auto_pin_never_falls_back_to_a_last_server_or_another_scope() {
        let mut saved = auto_fixture();
        saved["selectionIntent"]["subscriptionId"] = json!("sub C");
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

        let mut saved = auto_fixture();
        saved["autoSelectPins"][2]["serverId"] = json!("pin-b");
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
        saved["autoSelectPins"][2]["serverId"] = json!("deleted");
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
        saved["autoSelectPins"][2]["serverId"] = json!("__block__");
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

        let mut saved = auto_fixture();
        saved["subscriptions"] = json!([{"id":"sub/B"}]);
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

        let mut saved = auto_fixture();
        let duplicate = saved["autoSelectPins"][2].clone();
        saved["autoSelectPins"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
    }

    #[test]
    fn real_shape_carries_only_display_fields_and_preserves_saved_order() {
        let catalog = SlintSavedNodes::project(&json!({
            "selectedServerId": "node-2",
            "servers": [
                {"id": "node-2", "name": "香港 12", "protocol": "vless", "subscriptionId": "sub-1",
                 "address": "secret-host.example", "port": 100, "password": "secret-password", "uuid": "secret-uuid"},
                {"id": "node-1", "name": "香港 3", "protocol": "tailscale", "subscriptionId": "orphan",
                 "tailscaleSettings": {"authKey": "secret-key"}},
                {"id": "node-3", "name": "香港 3", "protocol": "direct"}
            ],
            "subscriptions": [
                {"id": "sub-empty", "name": "Empty", "url": "secret-token-url"},
                {"id": "sub-1", "name": "Work", "url": "secret-subscription"}
            ]
        })).unwrap();
        assert_eq!(
            catalog
                .nodes
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            ["node-2", "node-1", "node-3"]
        );
        assert_eq!(
            catalog
                .subscriptions
                .iter()
                .map(|sub| sub.id.as_str())
                .collect::<Vec<_>>(),
            ["sub-empty", "sub-1"]
        );
        assert_eq!(catalog.saved_exit_id.as_deref(), Some("node-2"));
        assert_eq!(catalog.nodes[1].subscription_id.as_deref(), Some("orphan"));
        assert_eq!(catalog.nodes[0].name, "香港 12");
        assert!(!format!("{catalog:?}").contains("secret-"));
    }

    #[test]
    fn true_empty_missing_owner_and_duplicated_ids_are_distinct() {
        let empty = SlintSavedNodes::project(
            &json!({"servers": [], "subscriptions": [], "selectedServerId": "not-in-catalog"}),
        )
        .unwrap();
        assert!(empty.nodes.is_empty());
        assert_eq!(empty.saved_exit_id, None);
        assert!(SlintSavedNodes::project(&json!({"subscriptions": []})).is_none());
        let node = json!({"id":"duplicate","name":"a","protocol":"vless"});
        assert!(
            SlintSavedNodes::project(&json!({"servers":[node, node],"subscriptions":[]})).is_none()
        );
        assert!(matches!(
            SlintSavedNodesRead::from(ConfigPublicationRead::Snapshot {
                revision: 3,
                value: None
            }),
            SlintSavedNodesRead::Unavailable
        ));
    }
}
