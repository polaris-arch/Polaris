//! Inbound grants share the app's typed policy and authoritative validation.
use polaris_config_engine::user_config::server_config::{
    valid_mesh_lan_forward_target, MeshForwarding, MeshInboundGrant, MeshInboundNetwork,
    MeshInboundPolicy, MeshInboundTarget,
};
use polaris_slint_desktop_surface::{MeshField, MeshFieldKind};
use serde_json::{json, Value};
use slint::{ModelRc, SharedString, VecModel};

use crate::{i18n::Lang, slint_host::words};

const POLICY_FIELD: &str = "meshInboundPolicy";
const FORWARD_FIELD: &str = "meshLanForward";
const DESTINATIONS_FIELD: &str = "meshLanDestinations";
const INVALID_FORWARD: &str = "meshInbound.lanForwardInvalid";

pub(in crate::slint_host) fn validation_key(error: &str) -> Option<&'static str> {
    Some(match error {
        "mesh-inbound-wg-host-prefix-required" => "meshInbound.wgHostPrefix",
        "mesh-inbound-source-cidr-invalid" | "meshInboundPolicy: invalid shape" => {
            "meshInbound.sourceInvalid"
        }
        "mesh-inbound-port-invalid" => "meshInbound.portInvalid",
        "mesh-inbound-target-cidr-invalid" => "meshInbound.targetInvalid",
        "mesh-inbound-unsupported-protocol" => "meshInbound.unsupported",
        _ => return None,
    })
}

fn supports_lan_forward(protocol: &str) -> bool {
    matches!(
        protocol,
        "wireguard" | "openconnect" | "openvpn-client" | "masque-client"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Legacy,
    Block,
    Allowlist,
}

impl Mode {
    fn from_field(value: &str) -> Self {
        match value {
            "block" => Self::Block,
            "allowlist" => Self::Allowlist,
            _ => Self::Legacy,
        }
    }

    fn index(self) -> i32 {
        match self {
            Self::Legacy => 0,
            Self::Block => 1,
            Self::Allowlist => 2,
        }
    }
}

/// One shared editor for an endpoint's saved inbound policy. Grants still
/// serialize as the typed ConfigEngine policy and pass through its store gate.
pub(in crate::slint_host) struct PolicyDraft {
    mode: Mode,
    saved_mode: Mode,
    grants: Grants,
    services: Option<MeshForwarding>,
    saved_services: Option<MeshForwarding>,
}

impl PolicyDraft {
    pub(in crate::slint_host) fn from_saved(saved: &Value) -> Self {
        let mode = Mode::from_field(saved["mode"].as_str().unwrap_or_default());
        let services = match serde_json::from_value::<MeshInboundPolicy>(saved.clone()) {
            Ok(MeshInboundPolicy::Services(services)) => Some(*services),
            _ => None,
        };
        Self {
            mode,
            saved_mode: mode,
            grants: Grants::from_saved(&saved["rules"]),
            services: services.clone(),
            saved_services: services,
        }
    }

    pub(in crate::slint_host) fn change(&mut self, protocol: &str, key: &str, value: &str) -> bool {
        if key == POLICY_FIELD {
            self.mode = Mode::from_field(value);
            return true;
        }
        match (self.mode, key) {
            (Mode::Legacy, FORWARD_FIELD) if supports_lan_forward(protocol) => {
                let forward = value == "true";
                let services = self.services.get_or_insert_with(|| MeshForwarding {
                    forward: false,
                    target_cidrs: Vec::new(),
                });
                services.forward = forward;
                if !forward && services.target_cidrs.is_empty() {
                    self.services = None;
                }
                true
            }
            (Mode::Legacy, DESTINATIONS_FIELD) if supports_lan_forward(protocol) => {
                if let Some(services) = self.services.as_mut().filter(|services| services.forward) {
                    services.target_cidrs = split(value);
                }
                true
            }
            (Mode::Allowlist, _) => self.grants.change(key, value, protocol != "ikev2-client"),
            _ => false,
        }
    }

    pub(in crate::slint_host) fn rebuild_controls(key: &str) -> bool {
        matches!(key, POLICY_FIELD | FORWARD_FIELD | "grant:add")
            || key.ends_with(":target")
            || key.ends_with(":network")
            || key.ends_with(":remove")
    }

    pub(super) fn dirty(&self) -> bool {
        self.mode != self.saved_mode
            || match self.mode {
                Mode::Legacy => self.services != self.saved_services,
                Mode::Block => false,
                Mode::Allowlist => self.grants.dirty(),
            }
    }

    pub(in crate::slint_host) fn patch(
        &self,
        protocol: &str,
    ) -> Result<Option<Value>, &'static str> {
        if !self.dirty() {
            return Ok(None);
        }
        let policy = match self.mode {
            Mode::Legacy => {
                let Some(mut services) = self
                    .services
                    .clone()
                    .filter(|_| supports_lan_forward(protocol))
                else {
                    return Ok(Some(Value::Null));
                };
                if services.forward {
                    if services.target_cidrs.is_empty()
                        || !services
                            .target_cidrs
                            .iter()
                            .all(|cidr| valid_mesh_lan_forward_target(cidr))
                    {
                        return Err(INVALID_FORWARD);
                    }
                } else {
                    services
                        .target_cidrs
                        .retain(|cidr| valid_mesh_lan_forward_target(cidr));
                    if services.target_cidrs.is_empty() {
                        return Ok(Some(Value::Null));
                    }
                }
                MeshInboundPolicy::Services(Box::new(services))
            }
            Mode::Block => MeshInboundPolicy::Block,
            Mode::Allowlist => {
                let rules = self.grants.rules();
                if protocol == "masque-client"
                    && rules.iter().any(|rule| {
                        rule.target == MeshInboundTarget::Forward
                            && rule
                                .target_cidrs
                                .iter()
                                .any(|cidr| !valid_mesh_lan_forward_target(cidr))
                    })
                {
                    return Err(INVALID_FORWARD);
                }
                MeshInboundPolicy::Allowlist {
                    rules: rules.to_vec(),
                }
            }
        };
        Ok(Some(json!(policy)))
    }

    pub(in crate::slint_host) fn controls(&self, lang: Lang, protocol: &str) -> Vec<MeshField> {
        let tr = |key| SharedString::from(words(lang, "meshInbound", key));
        let mut policy = choice(
            POLICY_FIELD.into(),
            tr("title"),
            vec![tr("legacy"), tr("block"), tr("allowlist")],
            &["", "block", "allowlist"],
            self.mode.index(),
        );
        policy.hint = [
            words(lang, "meshInbound", "boundary"),
            if protocol == "tailscale" {
                words(lang, "meshInbound", "tsBoundary")
            } else {
                ""
            },
            words(lang, "meshInbound", "pendingApply"),
        ]
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .into();
        let mut rows = vec![policy];
        match self.mode {
            Mode::Legacy if supports_lan_forward(protocol) => {
                let enabled = self
                    .services
                    .as_ref()
                    .is_some_and(|services| services.forward);
                rows.push(MeshField {
                    key: FORWARD_FIELD.into(),
                    label: tr("lanForward"),
                    value: if enabled {
                        "true".into()
                    } else {
                        "false".into()
                    },
                    kind: MeshFieldKind::Toggle,
                    hint: tr(if protocol == "masque-client" {
                        "masqueLanForwardHint"
                    } else {
                        "lanForwardHint"
                    }),
                    ..Default::default()
                });
                if let Some(services) = self.services.as_ref().filter(|services| services.forward) {
                    let mut field = text(
                        DESTINATIONS_FIELD.into(),
                        tr("destCidrs"),
                        &services.target_cidrs,
                    );
                    field.placeholder = tr("destCidrsPlaceholder");
                    rows.push(field);
                }
            }
            Mode::Allowlist => rows.extend(self.grants.model(lang, protocol)),
            _ => {}
        }
        rows
    }
}

struct Grants {
    saved: Vec<MeshInboundGrant>,
    draft: Vec<MeshInboundGrant>,
}

impl Grants {
    fn from_saved(rules: &Value) -> Self {
        let saved =
            serde_json::from_value::<Vec<MeshInboundGrant>>(rules.clone()).unwrap_or_default();
        Self {
            draft: saved.clone(),
            saved,
        }
    }

    fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    fn rules(&self) -> &[MeshInboundGrant] {
        &self.draft
    }

    fn change(&mut self, key: &str, value: &str, can_forward: bool) -> bool {
        if key == "grant:add" {
            self.draft.push(MeshInboundGrant {
                source_cidrs: Vec::new(),
                network: MeshInboundNetwork::Both,
                ports: vec!["1-65535".into()],
                target: MeshInboundTarget::Local,
                target_cidrs: Vec::new(),
            });
            return true;
        }
        let Some((index, field)) = key
            .strip_prefix("grant:")
            .and_then(|key| key.split_once(':'))
        else {
            return false;
        };
        let Some(index) = index
            .parse::<usize>()
            .ok()
            .filter(|index| *index < self.draft.len())
        else {
            return true;
        };
        if field == "remove" {
            self.draft.remove(index);
            return true;
        }
        let grant = &mut self.draft[index];
        if !can_forward && grant.target == MeshInboundTarget::Forward && field != "target" {
            return true;
        }
        match field {
            "source" => grant.source_cidrs = split(value),
            "ports" => grant.ports = split(value),
            "dest" if can_forward && grant.target == MeshInboundTarget::Forward => {
                grant.target_cidrs = split(value)
            }
            "target" => match value {
                "local" => {
                    grant.target = MeshInboundTarget::Local;
                    grant.target_cidrs.clear();
                }
                "forward" if can_forward => grant.target = MeshInboundTarget::Forward,
                _ => {}
            },
            "network" => match value {
                "tcp" => grant.network = MeshInboundNetwork::Tcp,
                "udp" => grant.network = MeshInboundNetwork::Udp,
                "both" => grant.network = MeshInboundNetwork::Both,
                _ => {}
            },
            _ => {}
        }
        true
    }

    fn model(&self, lang: Lang, protocol: &str) -> Vec<MeshField> {
        let tr = |key| SharedString::from(words(lang, "meshInbound", key));
        let can_forward = protocol != "ikev2-client";
        let mut rows = Vec::new();
        if self.draft.is_empty() {
            rows.push(MeshField {
                label: tr("emptyBlocks"),
                kind: MeshFieldKind::Note,
                ..Default::default()
            });
        }
        for (index, grant) in self.draft.iter().enumerate() {
            let key = |field| SharedString::from(format!("grant:{index}:{field}"));
            let forwarded = grant.target == MeshInboundTarget::Forward;
            let read_only = !can_forward && forwarded;
            let mut source = text(key("source"), tr("source"), &grant.source_cidrs);
            source.read_only = read_only;
            rows.push(source);
            let mut network = choice(
                key("network"),
                tr("network"),
                ["TCP", "UDP", "TCP + UDP"].map(SharedString::from).to_vec(),
                &["tcp", "udp", "both"],
                match grant.network {
                    MeshInboundNetwork::Tcp => 0,
                    MeshInboundNetwork::Udp => 1,
                    MeshInboundNetwork::Both => 2,
                },
            );
            network.read_only = read_only;
            rows.push(network);
            let mut ports = text(key("ports"), tr("ports"), &grant.ports);
            ports.read_only = read_only;
            rows.push(ports);
            let mut labels = vec![tr("local")];
            let mut values = vec!["local"];
            if can_forward || forwarded {
                labels.push(tr("forward"));
                values.push("forward");
            }
            rows.push(choice(
                key("target"),
                tr("target"),
                labels,
                &values,
                i32::from(forwarded),
            ));
            if forwarded {
                let mut field = text(key("dest"), tr("destCidrs"), &grant.target_cidrs);
                field.placeholder = tr("destCidrsPlaceholder");
                field.read_only = !can_forward;
                field.hint = tr(if !can_forward {
                    "ikev2ForwardUnavailable"
                } else if protocol == "masque-client" {
                    "masqueLanForwardHint"
                } else {
                    "forwardBoundary"
                });
                rows.push(field);
            }
            rows.push(action(key("remove"), tr("remove")));
        }
        rows.push(action("grant:add".into(), tr("add")));
        rows
    }
}

fn text(key: SharedString, label: SharedString, value: &[String]) -> MeshField {
    MeshField {
        key,
        label,
        value: value.join(", ").into(),
        ..Default::default()
    }
}

fn choice(
    key: SharedString,
    label: SharedString,
    labels: Vec<SharedString>,
    values: &[&str],
    selected: i32,
) -> MeshField {
    MeshField {
        key,
        label,
        kind: MeshFieldKind::Choice,
        choices: ModelRc::new(VecModel::from(labels)),
        choice_values: ModelRc::new(VecModel::from(
            values
                .iter()
                .copied()
                .map(SharedString::from)
                .collect::<Vec<_>>(),
        )),
        selected,
        ..Default::default()
    }
}

fn action(key: SharedString, label: SharedString) -> MeshField {
    MeshField {
        key,
        label,
        kind: MeshFieldKind::Action,
        ..Default::default()
    }
}

fn split(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_policy_preserves_saved_rules_until_the_user_edits_them() {
        let saved = json!({"mode": "allowlist", "rules": [{
            "sourceCidrs": ["100.64.0.0/10"], "network": "tcp", "ports": ["443"],
            "target": "forward", "targetCidrs": ["10.1.0.0/16", "fd00::/64"],
        }]});
        let mut policy = PolicyDraft::from_saved(&saved);
        assert_eq!(policy.patch("wireguard"), Ok(None));
        let network = "grant:0:network";
        for (value, selected) in [("udp", 1), ("tcp", 0)] {
            assert!(policy.change("wireguard", network, value));
            assert!(PolicyDraft::rebuild_controls(network));
            let row = policy
                .controls(Lang::EnUS, "wireguard")
                .into_iter()
                .find(|row| row.key == network)
                .unwrap();
            assert_eq!(row.selected, selected);
        }
        assert_eq!(policy.patch("wireguard"), Ok(None));
        assert!(policy.change("wireguard", "grant:0:target", "local"));
        let changed = policy.patch("wireguard").unwrap().unwrap();
        assert_eq!(
            changed["rules"][0]["sourceCidrs"],
            saved["rules"][0]["sourceCidrs"]
        );
        assert_eq!(changed["rules"][0]["target"], "local");
        assert!(changed["rules"][0].get("targetCidrs").is_none());
        assert!(policy.change("wireguard", "meshInboundPolicy", ""));
        assert_eq!(policy.patch("wireguard"), Ok(Some(Value::Null)));
    }

    #[test]
    fn local_services_preserve_disabled_destinations_and_reject_unscoped_forwarding() {
        let saved = json!({"mode": "services", "forward": false, "targetCidrs": ["10.1.0.0/16", "fd12::/64"]});
        let mut policy = PolicyDraft::from_saved(&saved);
        assert_eq!(policy.patch("masque-client"), Ok(None));
        assert!(policy.change("masque-client", FORWARD_FIELD, "true"));
        assert_eq!(
            policy.patch("masque-client"),
            Ok(Some(json!({
                "mode": "services", "forward": true, "targetCidrs": ["10.1.0.0/16", "fd12::/64"],
            })))
        );
        for invalid in ["", "::/0", "0.0.0.0/0", "127.0.0.1/32", "fd12::"] {
            assert!(policy.change("masque-client", DESTINATIONS_FIELD, invalid));
            assert_eq!(policy.patch("masque-client"), Err(INVALID_FORWARD));
        }
        assert!(policy.change("masque-client", DESTINATIONS_FIELD, "10.2.0.0/16"));
        assert!(policy.change("masque-client", FORWARD_FIELD, "false"));
        assert_eq!(
            policy.patch("masque-client"),
            Ok(Some(json!({
                "mode": "services", "forward": false, "targetCidrs": ["10.2.0.0/16"],
            })))
        );
    }

    #[test]
    fn unsupported_protocols_keep_their_own_routes_and_do_not_expand_inherited_grants() {
        for protocol in ["tailscale", "ikev2-client", "warp"] {
            let mut policy = PolicyDraft::from_saved(&Value::Null);
            assert!(!policy.change(protocol, FORWARD_FIELD, "true"));
            assert!(!policy.change(protocol, DESTINATIONS_FIELD, "10.1.0.0/16"));
            assert_eq!(policy.patch(protocol), Ok(None));
        }
        let saved = json!({"mode": "allowlist", "rules": [{
            "sourceCidrs": ["10.1.0.0/16"], "network": "tcp", "ports": ["443"],
            "target": "forward", "targetCidrs": ["10.2.0.0/16"],
        }]});
        let mut policy = PolicyDraft::from_saved(&saved);
        assert!(policy.change("ikev2-client", "grant:0:dest", "10.0.0.0/8"));
        assert!(policy.change("ikev2-client", "grant:0:source", "0.0.0.0/0"));
        assert_eq!(policy.patch("ikev2-client"), Ok(None));
        assert!(policy.change("ikev2-client", "grant:0:target", "local"));
        assert!(policy.change("ikev2-client", "grant:0:target", "forward"));
        let patch = policy.patch("ikev2-client").unwrap().unwrap();
        assert_eq!(patch["rules"][0]["sourceCidrs"], json!(["10.1.0.0/16"]));
        assert_eq!(patch["rules"][0]["target"], "local");
    }
}
