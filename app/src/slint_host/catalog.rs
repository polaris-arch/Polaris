//! Saved catalog of display fields without credentials or connection facts.
use polaris_application_ui::ExitLabel;
use polaris_config_engine::builder::endpoint_routes::mesh_allows_internet;
use polaris_config_engine::user_config::{
    auto_select::{pin_from, AutoSelectPin, AutoSelectTarget},
    dns_constants::{is_block_selection, is_direct_selection, is_sentinel_selection},
    server_config::{is_mesh_node, is_mesh_protocol, lands_in_endpoints, Protocol, ServerConfig},
};
use polaris_store::auto_select::{target, ENABLED_KEY, PINS_KEY};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

/// Saved import order from the existing store, not the Nodes page's default
/// locale-aware Name sort. Blank subscriptions remain in their saved order.
#[derive(Debug, PartialEq, Eq)]
pub struct SlintSavedNodes {
    pub nodes: Vec<SlintSavedNode>,
    pub subscriptions: Vec<SlintNodeSubscription>,
    pub saved_exit_id: Option<String>,
    pub(crate) auto: AutoChoices,
}

/// The editor groups by protocol. Auto instead follows the usable exits in
/// config-engine's eligible_members, including endpoints without subnet routes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutoChoices {
    pub(crate) enabled: bool,
    pub(crate) selected: Option<AutoSelectTarget>,
    pub(crate) groups: BTreeSet<AutoSelectTarget>,
    manual_section: bool,
}

impl AutoChoices {
    pub(crate) fn new(config: &Value) -> Self {
        Self {
            enabled: polaris_store::auto_select::enabled(config),
            selected: target(config),
            ..Default::default()
        }
    }

    pub(crate) fn include(
        &mut self,
        sub: Option<&str>,
        endpoint: bool,
        mesh: bool,
        local_only: bool,
    ) {
        if !self.enabled || local_only {
            return;
        }
        let scope = if let Some(id) = sub {
            AutoSelectTarget::Subscription {
                subscription_id: id.to_owned(),
            }
        } else if mesh {
            AutoSelectTarget::Mesh
        } else {
            self.manual_section |= !endpoint;
            AutoSelectTarget::Manual
        };
        self.groups.insert(scope);
    }

    pub(crate) fn label(&self, lang: crate::i18n::Lang, target: &AutoSelectTarget) -> String {
        let auto = super::words(lang, "autoSelect", "auto");
        if self.manual_at_top() {
            let labels = &super::locale_catalog(lang)["autoSelect"]["scopeLabels"];
            let scope = match target {
                AutoSelectTarget::Manual => labels["manual"].as_str(),
                AutoSelectTarget::Global => labels["global"].as_str(),
                _ => None,
            };
            if let Some(name) = scope {
                return format!("{auto} · {name}");
            }
        }
        auto.to_owned()
    }

    pub(crate) fn manual_at_top(&self) -> bool {
        !self.manual_section && self.groups.contains(&AutoSelectTarget::Manual)
    }
}

pub(crate) fn endpoint_flags(row: &Value, kind: Option<Protocol>) -> (bool, bool) {
    let typed = kind
        .filter(|p| lands_in_endpoints(*p))
        .and_then(|_| ServerConfig::deserialize(row).ok());
    let mesh = typed
        .as_ref()
        .map_or_else(|| kind.is_some_and(is_mesh_protocol), is_mesh_node);
    let local_only = typed
        .as_ref()
        .is_some_and(|server| !mesh_allows_internet(server));
    (mesh, local_only)
}

#[derive(Debug, PartialEq, Eq)]
pub struct SlintSavedNode {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub(super) transport: slint::SharedString,
    pub subscription_id: Option<String>,
    pub(crate) endpoint: bool,
    pub(crate) mesh_routes: bool,
    pub(crate) local_only: bool,
    custom_endpoint: bool,
    #[cfg(desktop)]
    pub(super) card_actions: super::node_editor::CardActions,
}

impl SlintSavedNode {
    #[cfg(any(desktop, test))]
    pub(crate) fn measurable(&self, main_running: bool) -> bool {
        self.measurement_block_reason(main_running).is_none()
    }

    pub(crate) fn measurement_block_reason(&self, main_running: bool) -> Option<&'static str> {
        if self.local_only {
            Some(if self.protocol == "tailscale" {
                "speedTestBlockedTsNoExit"
            } else {
                "speedTestBlockedLanOnly"
            })
        } else if self.custom_endpoint {
            Some("speedTestBlockedCustomEndpoint")
        } else if self.protocol == "tailscale" && !main_running && !cfg!(target_os = "ios") {
            Some("speedTestBlockedTsCoreNotReady")
        } else {
            None
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SlintNodeSubscription {
    pub id: String,
    pub name: String,
}

/// Existing Home stopped flow: a manual choice, or the current scope's
/// saved pin only when Auto is explicitly disabled. A historical concrete
/// choice never substitutes for a missing/unknown Auto pin.
pub(crate) fn saved_home_exit(config: &Value) -> ExitLabel {
    if config["selectionIntent"]["mode"].as_str() == Some("auto") {
        return pinned_home_outlet(config)
            .and_then(|node| node["name"].as_str())
            .map_or(ExitLabel::Unknown, |name| ExitLabel::Named(name.to_owned()));
    }
    runtime_exit_label(config["selectedServerId"].as_str(), Some(config))
}

pub(super) fn runtime_exit_label(actual: Option<&str>, config: Option<&Value>) -> ExitLabel {
    if is_direct_selection(actual) {
        return ExitLabel::Direct;
    }
    if is_block_selection(actual) {
        return ExitLabel::Blocked;
    }
    actual
        .zip(config)
        .and_then(|(id, config)| {
            config["servers"].as_array()?.iter().find_map(|row| {
                (row["id"].as_str() == Some(id))
                    .then(|| row["name"].as_str())
                    .flatten()
            })
        })
        .filter(|name| !name.trim().is_empty())
        .map_or(ExitLabel::Unknown, |name| ExitLabel::Named(name.to_owned()))
}

fn pinned_home_outlet(config: &Value) -> Option<&Value> {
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
    (!selected["name"].as_str()?.trim().is_empty()).then_some(selected)
}

// Project the configured transport once. It does not describe the live connection.
fn transport_label(row: &Value, kind: Option<Protocol>) -> slint::SharedString {
    use Protocol::*;
    let label = match kind {
        Some(Naive) if row["naiveSettings"]["useHttp3"] == true => "h3 · tls",
        Some(Naive) => "h2 · tls",
        Some(Wireguard) => "udp · wg",
        Some(Tailscale) => "",
        Some(Openconnect) => "enterprise vpn",
        Some(Tailcat) => "derp · wg",
        Some(OpenvpnClient) => row["openvpnClientSettings"]["network"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("udp · vpn"),
        Some(Ikev2Client) if row["ikev2ClientSettings"]["transport"] == "tcp" => "tcp · ipsec",
        Some(Ikev2Client) => "udp · ipsec",
        Some(MasqueClient) => match row["masqueClientSettings"]["version"].as_u64() {
            Some(1) => "h1 · masque",
            Some(2) => "h2 · masque",
            _ => "h3 · masque",
        },
        _ => {
            let network = row["network"].as_str().unwrap_or_default();
            let security = row["security"].as_str().unwrap_or_default();
            match (network, security) {
                ("", other) | (other, "") => other,
                _ => return format!("{network} · {security}").into(),
            }
        }
    };
    label.into()
}

fn required(row: &Value, key: &str) -> Option<String> {
    row.get(key)?.as_str().map(str::to_owned)
}

impl SlintSavedNodes {
    pub(crate) fn project(config: &Value) -> Option<Self> {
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
        let subscription_ids: HashSet<_> =
            subscriptions.iter().map(|sub| sub.id.as_str()).collect();
        let mut auto = AutoChoices::new(config);
        let rows = config.get("servers")?.as_array()?;
        let mut nodes = Vec::with_capacity(rows.len());
        let mut ids = HashSet::with_capacity(rows.len());
        for row in rows {
            let id = row.get("id")?.as_str()?;
            if id.trim().is_empty() || !ids.insert(id) {
                return None;
            }
            let protocol = required(row, "protocol")?;
            let kind = Protocol::deserialize(&row["protocol"]).ok();
            let endpoint = kind.is_some_and(lands_in_endpoints);
            // Resolve forwarding capabilities at the saved revision. Do not retain
            // credentials in the presentation model or deserialize on every frame.
            let (mesh_routes, local_only) = endpoint_flags(row, kind);
            let subscription_id = required(row, "subscriptionId");
            auto.include(
                subscription_id
                    .as_deref()
                    .filter(|id| !id.is_empty() && subscription_ids.contains(id)),
                endpoint,
                mesh_routes,
                local_only,
            );
            nodes.push(SlintSavedNode {
                id: id.to_owned(),
                name: required(row, "name")?,
                custom_endpoint: protocol == "custom"
                    && row["customSettings"]["isEndpoint"] == true,
                protocol,
                transport: transport_label(row, kind),
                subscription_id,
                endpoint,
                mesh_routes,
                local_only,
                #[cfg(desktop)]
                card_actions: super::node_editor::card_actions(row, kind),
            });
        }
        // A stopped automatic selection has the same authority on Home, the
        // Nodes page and the current-node measurement action.
        let saved_exit_id = if config["selectionIntent"]["mode"].as_str() == Some("auto") {
            pinned_home_outlet(config).and_then(|node| node["id"].as_str())
        } else {
            config["selectedServerId"]
                .as_str()
                .filter(|id| ids.contains(id))
        }
        .map(str::to_owned);
        Some(Self {
            nodes,
            subscriptions,
            saved_exit_id,
            auto,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::SlintSavedNodes;
    use serde_json::json;

    #[test]
    fn catalog_projects_only_the_configured_transport() {
        let saved = SlintSavedNodes::project(&json!({
            "subscriptions": [],
            "servers": [
                {"id":"a","name":"A","protocol":"socks","network":"tcp","security":"none","password":"secret"},
                {"id":"b","name":"B","protocol":"masque-client","masqueClientSettings":{"version":2}},
                {"id":"c","name":"C","protocol":"ikev2-client","ikev2ClientSettings":{"transport":"tcp"}},
                {"id":"d","name":"D","protocol":"tailscale","network":"tcp"},
                {"id":"e","name":"E","protocol":"vless","security":"reality"}
            ]
        })).unwrap();
        let labels: Vec<_> = saved
            .nodes
            .iter()
            .map(|node| node.transport.as_str())
            .collect();
        assert_eq!(
            labels,
            ["tcp · none", "h2 · masque", "tcp · ipsec", "", "reality"]
        );
    }

    #[test]
    fn group_membership_does_not_grant_an_internet_exit_or_a_measurement_path() {
        let input = json!({
            "subscriptions": [],
            "servers": [
                {"id":"wg","name":"local","protocol":"wireguard","wireguardSettings":{"allowInternet":false}},
                {"id":"ts","name":"local","protocol":"tailscale","tailscaleSettings":{"allowInternet":true}},
                {"id":"exit","name":"remote","protocol":"tailscale","tailscaleSettings":{"exitNode":"peer"}},
                {"id":"raw","name":"raw","protocol":"custom","customSettings":{"isEndpoint":true}},
                {"id":"direct-proxy","name":"proxy","protocol":"trojan"}
            ]
        });
        let saved = SlintSavedNodes::project(&input).unwrap();
        for row in &saved.nodes[..2] {
            assert!(row.endpoint && row.local_only);
            assert!(!row.measurable(true));
        }
        let exit = &saved.nodes[2];
        assert!(exit.endpoint && !exit.local_only && exit.measurable(true));
        assert_eq!(exit.measurable(false), cfg!(target_os = "ios"));
        assert!(!saved.nodes[3].measurable(true));
        assert!(saved.nodes[4].measurable(false));
    }
}
