//! Safe saved-catalog lens. The renderer's ordered-query and draft state
//! remain separate; never invent raw search or latency data in this adapter.
use crate::runtime::config::{ConfigPublicationCursor, ConfigPublicationRead};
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

/// The existing Home card can show its explicit saved choice when stopped.
/// Auto, which may require saved pins or effective drafts, stays unknown in
/// this narrower read; do not substitute the last concrete stored selection.
pub(super) fn saved_home_exit(config: &Value) -> SlintExitLabel {
    if config["selectionIntent"]["mode"].as_str() == Some("auto") {
        return SlintExitLabel::Unknown;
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
