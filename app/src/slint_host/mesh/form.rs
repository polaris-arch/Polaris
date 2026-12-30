use std::{collections::BTreeMap, net::IpAddr};

use polaris_config_engine::user_config::{
    cidr::normalize_cidr, effective_view::tailscale_credential_revision,
    rule_validate::is_valid_ip_cidr,
};
use polaris_slint_desktop_surface::{MeshField, MeshFieldKind};
use serde_json::{json, Map, Value};
use slint::{ModelRc, VecModel};

use super::{
    super::node_editor::{choice, detour_options, interface_options, Options},
    inbound::PolicyDraft,
    wg_quick::is_catchall,
};

use crate::{
    commands::{
        server::{
            mesh_native::{self, MeshEdit, MeshProtocol},
            warp_native,
        },
        system::NetworkInterfaceInfo,
    },
    i18n::Lang,
    slint_host::words,
};

type Label = (&'static str, &'static str);

#[derive(Clone, Copy)]
enum Format {
    Text,
    Secret,
    Toggle(bool),
    Cidrs,
    List,
    Port,
    Number,
    Reserved,
}

struct Field {
    key: &'static str,
    label: Label,
    format: Format,
    top: bool,
}

const fn top(key: &'static str, label: Label, format: Format) -> Field {
    Field {
        key,
        label,
        format,
        top: true,
    }
}

const fn setting(
    key: &'static str,
    section: &'static str,
    label: &'static str,
    format: Format,
) -> Field {
    Field {
        key,
        label: (section, label),
        format,
        top: false,
    }
}

const BASE: &[Field] = &[top("name", ("node", "label"), Format::Text)];
const COMMON: &[Field] = &[
    top("onDemand", ("node", "onDemand"), Format::Toggle(false)),
    top("bindInterface", ("node", "bindInterface"), Format::Text),
];
const WG: &[Field] = &[
    top("address", ("wg", "address"), Format::Text),
    top("port", ("wg", "port"), Format::Port),
    top("detour", ("wg", "detour"), Format::Text),
    setting("privateKey", "wg", "priv", Format::Secret),
    setting("localAddress", "wg", "local", Format::Cidrs),
    setting("peerPublicKey", "wg", "pub", Format::Text),
    setting("preSharedKey", "wg", "psk", Format::Secret),
    setting("allowedIPs", "wg", "allowed", Format::Cidrs),
    setting("allowInternet", "wg", "allowInternet", Format::Toggle(true)),
    setting(
        "alwaysRouteSubnets",
        "wg",
        "alwaysRoute",
        Format::Toggle(true),
    ),
    setting("persistentKeepalive", "wg", "keep", Format::Number),
    setting("mtu", "wg", "mtu", Format::Number),
    setting("workers", "wg", "workers", Format::Number),
    setting("reserved", "wg", "reserved", Format::Reserved),
];
const TS: &[Field] = &[
    top("detour", ("ts", "detour"), Format::Text),
    setting("authKey", "ts", "authKeyLabel", Format::Secret),
    setting("controlUrl", "ts", "controlUrl", Format::Text),
    setting("hostname", "ts", "hostname", Format::Text),
    setting("acceptRoutes", "ts", "acceptRoutes", Format::Toggle(false)),
    setting("routes", "ts", "routes", Format::Cidrs),
    setting("exitNode", "ts", "exitNodeCustom", Format::Text),
    setting(
        "exitNodeAllowLanAccess",
        "ts",
        "allowLan",
        Format::Toggle(false),
    ),
    setting(
        "alwaysRouteSubnets",
        "ts",
        "alwaysRoute",
        Format::Toggle(true),
    ),
    setting("advertiseRoutes", "ts", "advertiseRoutes", Format::Cidrs),
    setting("advertiseTags", "ts", "aclTags", Format::List),
    setting(
        "acceptDefaultResolvers",
        "ts",
        "acceptDefaultResolvers",
        Format::Toggle(false),
    ),
    setting(
        "resolveByName",
        "ts",
        "resolveByName",
        Format::Toggle(false),
    ),
    setting("ephemeral", "ts", "ephemeral", Format::Toggle(false)),
    setting("sshServer", "ts", "ssh", Format::Toggle(false)),
    setting("relayServerPort", "ts", "relayPort", Format::Port),
    setting("listenPort", "ts", "listenPort", Format::Port),
];
const WARP: &[Field] = &[
    top("warpPlus", ("warp", "plan"), Format::Toggle(false)),
    top("license", ("warp", "licenseLabel"), Format::Secret),
    top("endpoint", ("warp", "endpoint"), Format::Text),
    top("detour", ("warp", "detour"), Format::Text),
    top("bindInterface", ("node", "bindInterface"), Format::Text),
    top("onDemand", ("node", "onDemand"), Format::Toggle(true)),
    setting("mtu", "warp", "mtu", Format::Number),
    setting("workers", "wg", "workers", Format::Number),
    setting("persistentKeepalive", "warp", "keepalive", Format::Number),
];

pub(super) struct WarpInput {
    pub fields: Map<String, Value>,
    pub settings: Map<String, Value>,
    pub license: Option<String>,
}

pub(super) struct Form {
    pub id: String,
    pub revision: u64,
    pub protocol: MeshProtocol,
    saved_preshared_key: bool,
    clear_preshared_key: bool,
    pub key_available: bool,
    pub reusable_key: bool,
    pub credential_present: bool,
    pub warp_credentials: bool,
    pub feedback: Option<Label>,
    pub inherited_interface: Option<String>,
    saved: BTreeMap<&'static str, String>,
    changed: BTreeMap<&'static str, String>,
    inbound: PolicyDraft,
    detours: Options,
    credential_revision: Option<String>,
    clear_credential: bool,
    replacement_key: String,
}

impl Form {
    pub(super) fn new(revision: u64, protocol: MeshProtocol, saved: Option<&Value>) -> Self {
        let row = saved.unwrap_or(&Value::Null);
        let settings = &row[settings_key(protocol)];
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        let mut fields: BTreeMap<&'static str, String> = fields(protocol, id.is_empty())
            .map(|field| {
                let value = if field.top { row } else { settings };
                let value = match field.format {
                    // Only new input reaches the native draft or its generated models.
                    Format::Secret => String::new(),
                    Format::Toggle(default) => {
                        value[field.key].as_bool().unwrap_or(default).to_string()
                    }
                    Format::Cidrs | Format::List | Format::Reserved => value[field.key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|entry| {
                            field.key != "allowedIPs"
                                || !is_catchall(entry.as_str().unwrap_or_default())
                        })
                        .filter_map(|entry| {
                            entry
                                .as_str()
                                .map(str::to_owned)
                                .or_else(|| entry.as_u64().map(|number| number.to_string()))
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                    Format::Port | Format::Number => value[field.key]
                        .as_u64()
                        .map_or_else(String::new, |number| number.to_string()),
                    Format::Text => value[field.key].as_str().unwrap_or_default().to_owned(),
                };
                (field.key, value)
            })
            .collect();
        if protocol == MeshProtocol::Warp {
            if id.is_empty() {
                fields.insert("name", "WARP".into());
            } else {
                let address = row["address"].as_str().unwrap_or_default();
                let address = if address.contains(':') && !address.starts_with('[') {
                    format!("[{address}]")
                } else {
                    address.to_owned()
                };
                let port = row["port"]
                    .as_u64()
                    .map(|port| port.to_string())
                    .unwrap_or_default();
                fields.insert("endpoint", format!("{address}:{port}"));
                fields.insert("onDemand", (row["onDemand"] == true).to_string());
            }
        }
        Self {
            id,
            revision,
            protocol,
            saved_preshared_key: protocol == MeshProtocol::WireGuard
                && settings["preSharedKey"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty()),
            clear_preshared_key: false,
            feedback: None,
            inherited_interface: None,
            key_available: settings["authKey"]
                .as_str()
                .is_some_and(|key| !key.trim().is_empty()),
            reusable_key: mesh_native::reusable_key(row),
            credential_present: settings["retainedAuthKey"].is_object()
                || settings["authKey"]
                    .as_str()
                    .is_some_and(|key| !key.trim().is_empty()),
            warp_credentials: protocol == MeshProtocol::Warp && warp_native::has_credentials(row),
            saved: fields,
            changed: BTreeMap::new(),
            inbound: PolicyDraft::from_saved(&row["meshInboundPolicy"]),
            detours: Options::new(),
            credential_revision: (protocol == MeshProtocol::Tailscale)
                .then(|| tailscale_credential_revision(row))
                .flatten(),
            clear_credential: false,
            replacement_key: String::new(),
        }
    }

    pub(super) fn new_tailscale_key_entered(&self) -> bool {
        self.id.is_empty()
            && self.protocol == MeshProtocol::Tailscale
            && !self.text("authKey").trim().is_empty()
    }

    pub(super) fn tailscale_replacement_key(&self) -> Option<&str> {
        let key = self.replacement_key.trim();
        (self.protocol == MeshProtocol::Tailscale && !self.id.is_empty() && !key.is_empty())
            .then_some(key)
    }

    pub(super) fn may_authorize_profile(&self) -> bool {
        !self.subscription_managed()
            && !self.inbound.dirty()
            && !self.clear_credential
            && self
                .changed
                .keys()
                .all(|key| matches!(*key, "name" | "controlUrl"))
    }

    pub(super) fn login_profile_edit(
        &self,
        mode: crate::runtime::tailscale_login_core::LoginMode,
    ) -> Option<mesh_native::LoginProfileEdit> {
        use crate::runtime::tailscale_login_core::LoginMode;
        if self.id.is_empty() || !self.may_authorize_profile() {
            return None;
        }
        let key = if mode == LoginMode::Authkey {
            Some(self.tailscale_replacement_key()?.to_owned())
        } else {
            None
        };
        let name = self.changed.get("name").cloned();
        let control_url = self.changed.get("controlUrl").cloned();
        (key.is_some() || name.is_some() || control_url.is_some()).then_some(
            mesh_native::LoginProfileEdit {
                mode,
                name,
                control_url,
                key,
            },
        )
    }

    pub(super) fn dirty(&self) -> bool {
        !self.changed.is_empty()
            || self.inbound.dirty()
            || self.clear_credential
            || self.clear_preshared_key
    }

    pub(super) fn control_changed(&self) -> bool {
        self.text("controlUrl").trim()
            != self
                .saved
                .get("controlUrl")
                .map_or("", |saved| saved.trim())
    }

    pub(super) fn account_dirty(&self) -> bool {
        self.tailscale_replacement_key().is_some()
            || self.control_changed()
            || self.name().trim() != self.saved.get("name").map_or("", |saved| saved.trim())
    }

    pub(super) fn subscription_managed(&self) -> bool {
        self.inherited_interface.is_some()
    }

    pub(super) fn change(&mut self, key: &str, value: &str) {
        if self.subscription_managed()
            && matches!(
                key,
                "bindInterface" | "clearPreSharedKey" | "replacementAuthKey"
            )
        {
            return;
        }
        if self.saved_preshared_key && key == "clearPreSharedKey" {
            self.clear_preshared_key = value == "true";
            self.feedback = None;
            return;
        }
        if self.protocol == MeshProtocol::Tailscale
            && !self.id.is_empty()
            && key == "replacementAuthKey"
        {
            self.replacement_key = value.to_owned();
            self.feedback = None;
            return;
        }
        if self.protocol != MeshProtocol::Warp
            && self.inbound.change(self.protocol.key(), key, value)
        {
            self.feedback = None;
            return;
        }
        let Some((&key, saved)) = self.saved.get_key_value(key) else {
            return;
        };
        if self.subscription_managed()
            && !fields(self.protocol, false).any(|field| {
                field.key == key
                    && mesh_native::subscription_field_editable(self.protocol, field.top, key)
            })
        {
            return;
        }
        if saved == value {
            self.changed.remove(key);
        } else {
            self.changed.insert(key, value.to_owned());
        }
        self.feedback = None;
    }

    pub(super) fn rebuild_controls(&self, key: &str) -> bool {
        PolicyDraft::rebuild_controls(key)
            || self.saved_preshared_key && key == "clearPreSharedKey"
            || matches!(key, "bindInterface" | "detour")
            || fields(self.protocol, self.id.is_empty())
                .any(|field| field.key == key && matches!(field.format, Format::Toggle(_)))
    }

    fn text(&self, key: &str) -> &str {
        self.changed
            .get(key)
            .or_else(|| self.saved.get(key))
            .map_or("", String::as_str)
    }

    pub(super) fn name(&self) -> &str {
        self.text("name")
    }

    pub(super) fn current_exit(&self) -> &str {
        self.text("exitNode")
    }

    pub(super) fn saved_exit(&self) -> &str {
        self.saved.get("exitNode").map_or("", String::as_str)
    }

    pub(super) fn set_detours(&mut self, config: &Value) {
        self.detours = detour_options(config, &self.id);
    }

    pub(super) fn can_clear_credential(&self) -> bool {
        !self.subscription_managed() && self.credential_revision.is_some() && !self.clear_credential
    }

    pub(super) fn mark_credential_clear(&mut self) {
        if self.can_clear_credential() {
            self.clear_credential = true;
        }
    }

    pub(super) fn credential_label(&self) -> &'static str {
        if self.clear_credential {
            "authKeyClearPending"
        } else if self.key_available {
            "authKeySaved"
        } else if self.credential_present {
            "authKeyRetained"
        } else {
            "authKeyNone"
        }
    }

    pub(super) fn model(
        &self,
        lang: Lang,
        interfaces: &[NetworkInterfaceInfo],
        quick_exit: bool,
    ) -> ModelRc<MeshField> {
        let mut rows = fields(self.protocol, self.id.is_empty())
            .filter(|field| !quick_exit || field.key == "exitNode")
            .filter(|field| !self.clear_preshared_key || field.key != "preSharedKey")
            .filter(|field| {
                !self.subscription_managed()
                    || matches!(
                        field.key,
                        "bindInterface" | "controlUrl" | "hostname" | "peerPublicKey"
                    )
                    || mesh_native::subscription_field_editable(self.protocol, field.top, field.key)
            })
            .filter(|field| {
                self.protocol != MeshProtocol::Tailscale
                    || (field.key != "sshServer" || !cfg!(target_os = "windows"))
                        && (field.key != "acceptDefaultResolvers"
                            || self.text("resolveByName") == "true")
            })
            .filter(|field| {
                self.protocol != MeshProtocol::Warp
                    || match field.key {
                        "warpPlus" => self.id.is_empty(),
                        "license" => {
                            if self.id.is_empty() {
                                self.text("warpPlus") == "true"
                            } else {
                                self.warp_credentials
                            }
                        }
                        _ => true,
                    }
            })
            .map(|field| {
                let kind = match field.format {
                    Format::Secret => MeshFieldKind::Secret,
                    Format::Toggle(_) => MeshFieldKind::Toggle,
                    _ => MeshFieldKind::Text,
                };
                let value = self.text(field.key);
                let (section, label) = field.label;
                if field.key == "detour" {
                    let mut options =
                        vec![(String::new(), words(lang, "node", "detourDirect").into())];
                    options.extend(self.detours.clone());
                    let mut control =
                        choice(field.key, words(lang, section, label), value, options);
                    control.hint = words(lang, section, "detourHint").into();
                    return control;
                }
                if field.key == "bindInterface" {
                    if let Some(inherited) = self.inherited_interface.as_deref() {
                        let value = if inherited.is_empty() {
                            words(lang, "node", "bindInterfaceInheritedAuto")
                        } else {
                            inherited
                        };
                        return MeshField {
                            key: field.key.into(),
                            label: words(lang, section, label).into(),
                            value: value.into(),
                            hint: words(lang, "node", "bindInterfaceSubscriptionHint").into(),
                            kind: MeshFieldKind::Text,
                            read_only: true,
                            ..Default::default()
                        };
                    }
                    let mut options =
                        interface_options(interfaces, words(lang, "node", "bindInterfaceInherit"));
                    options.retain(|(id, _)| {
                        id.is_empty() || interfaces.iter().any(|row| row.name == *id && row.is_up)
                    });
                    for (id, label) in options.iter_mut().skip(1) {
                        if id != label {
                            label.push_str(" · ");
                            label.push_str(id);
                        }
                    }
                    let mut control =
                        choice(field.key, words(lang, section, label), value, options);
                    control.hint = words(lang, "node", "bindInterfaceHint").into();
                    return control;
                }
                MeshField {
                    key: field.key.into(),
                    label: if self.protocol == MeshProtocol::Warp && field.key == "warpPlus" {
                        "WARP+".into()
                    } else {
                        words(lang, section, label).into()
                    },
                    value: value.into(),
                    kind,
                    read_only: self.subscription_managed()
                        && !mesh_native::subscription_field_editable(
                            self.protocol,
                            field.top,
                            field.key,
                        ),
                    hint: match (self.protocol, field.key) {
                        (_, "onDemand") => words(lang, "node", "onDemandHint").into(),
                        (MeshProtocol::Warp, "license") => {
                            words(lang, "warp", "licenseHint").into()
                        }
                        (MeshProtocol::Tailscale, "name") if !self.id.is_empty() => {
                            words(lang, "ts", "userspaceCoexistenceHint").into()
                        }
                        (MeshProtocol::Tailscale, "acceptRoutes") => {
                            words(lang, "ts", "acceptRoutesHint").into()
                        }
                        (MeshProtocol::Tailscale, "exitNodeAllowLanAccess") => {
                            words(lang, "ts", "allowLanHint").into()
                        }
                        (MeshProtocol::Tailscale, "alwaysRouteSubnets") => {
                            words(lang, "ts", "alwaysRouteHint").into()
                        }
                        _ => Default::default(),
                    },
                    placeholder: match (self.protocol, field.key) {
                        (MeshProtocol::Warp, "endpoint") if self.id.is_empty() => {
                            words(lang, "warp", "endpointAuto").into()
                        }
                        (MeshProtocol::Tailscale, "routes") => {
                            "192.168.50.0/24, 10.0.0.0/24".into()
                        }
                        (MeshProtocol::Tailscale, "advertiseRoutes") => {
                            "192.168.1.0/24, 10.0.0.0/8".into()
                        }
                        _ => Default::default(),
                    },
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        if self.saved_preshared_key && !self.subscription_managed() {
            if let Some(index) = rows
                .iter()
                .rposition(|row| row.key == "peerPublicKey" || row.key == "preSharedKey")
            {
                rows.insert(
                    index + 1,
                    MeshField {
                        key: "clearPreSharedKey".into(),
                        label: words(lang, "wg", "clearPsk").into(),
                        value: self.clear_preshared_key.to_string().into(),
                        kind: MeshFieldKind::Toggle,
                        ..Default::default()
                    },
                );
            }
        }
        if self.protocol != MeshProtocol::Warp && !quick_exit {
            rows.extend(self.inbound.controls(lang, self.protocol.key()));
        }
        if self.protocol == MeshProtocol::Tailscale
            && !self.id.is_empty()
            && !quick_exit
            && !self.subscription_managed()
        {
            rows.push(MeshField {
                key: "replacementAuthKey".into(),
                label: words(lang, "ts", "authKeyLabel").into(),
                value: self.replacement_key.as_str().into(),
                kind: MeshFieldKind::Secret,
                ..Default::default()
            });
        }
        ModelRc::new(VecModel::from(rows))
    }

    pub(super) fn edit(&self) -> Result<MeshEdit, Label> {
        if self.protocol == MeshProtocol::Warp {
            let input = self.warp_input()?;
            return Ok(MeshEdit::Save {
                id: self.id.clone(),
                protocol: self.protocol,
                fields: input.fields,
                settings: input.settings,
                clear_credential_revision: None,
            });
        }
        let adding = self.id.is_empty();
        if self.text("name").trim().is_empty() {
            return Err(("node", "errName"));
        }
        if self.protocol == MeshProtocol::WireGuard
            && (self.text("address").trim().is_empty()
                || self.text("port").trim().is_empty()
                || adding && self.text("privateKey").trim().is_empty()
                || self.text("peerPublicKey").trim().is_empty()
                || self.text("localAddress").trim().is_empty())
        {
            return Err(("wg", "errRequired"));
        }

        let mut base = Map::new();
        let mut settings = Map::new();
        for field in fields(self.protocol, adding) {
            if field.key == "preSharedKey" && self.clear_preshared_key {
                settings.insert(field.key.into(), Value::Null);
                continue;
            }
            if !adding && !self.changed.contains_key(field.key) {
                continue;
            }
            if adding
                && matches!(field.format, Format::Toggle(_))
                && !self.changed.contains_key(field.key)
            {
                continue;
            }
            let value = self.text(field.key).trim();
            if matches!(field.format, Format::Secret) && value.is_empty() {
                continue;
            }
            let value = parse(field, value, self.protocol)?;
            if !adding || !value.is_null() {
                if field.top {
                    base.insert(field.key.to_owned(), value);
                } else {
                    settings.insert(field.key.to_owned(), value);
                }
            }
        }
        if self.protocol == MeshProtocol::Tailscale {
            if (self.changed.contains_key("routes") || self.changed.contains_key("acceptRoutes"))
                && self
                    .text("routes")
                    .split([',', '\n'])
                    .any(|route| !route.trim().is_empty())
            {
                settings.insert("acceptRoutes".into(), json!(true));
            }
            if self.text("resolveByName") != "true"
                && (self.changed.contains_key("resolveByName")
                    || self.changed.contains_key("acceptDefaultResolvers"))
            {
                settings.insert("acceptDefaultResolvers".into(), Value::Null);
            }
        }
        if let Some(policy) = self.inbound.patch(self.protocol.key()).map_err(|key| {
            (
                "meshInbound",
                key.strip_prefix("meshInbound.").unwrap_or(key),
            )
        })? {
            base.insert("meshInboundPolicy".into(), policy);
        }
        Ok(MeshEdit::Save {
            id: self.id.clone(),
            protocol: self.protocol,
            fields: base,
            settings,
            clear_credential_revision: self
                .clear_credential
                .then(|| self.credential_revision.clone())
                .flatten(),
        })
    }

    pub(super) fn warp_license(&self) -> Result<String, Label> {
        let license = self.text("license").trim();
        if license.is_empty() {
            Err(("warp", "errLicense2"))
        } else {
            Ok(license.to_owned())
        }
    }

    pub(super) fn clear_warp_license(&mut self) {
        self.changed.remove("license");
    }

    pub(super) fn warp_input(&self) -> Result<WarpInput, Label> {
        let adding = self.id.is_empty();
        let name = self.text("name").trim();
        if name.is_empty() {
            return Err(("warp", "errName"));
        }
        let license = (adding && self.text("warpPlus") == "true")
            .then(|| self.warp_license())
            .transpose()?;
        let mut fields = Map::from_iter([("name".into(), json!(name))]);
        let endpoint = self.text("endpoint").trim();
        if !endpoint.is_empty() || !adding {
            let (host, port) = parse_warp_endpoint(endpoint).ok_or(("warp", "errEndpoint"))?;
            fields.insert("address".into(), json!(host));
            fields.insert("port".into(), json!(port));
        }
        for key in ["detour", "bindInterface", "onDemand"] {
            let value = self.text(key).trim();
            let value = if key == "onDemand" {
                (value == "true").then_some(Value::Bool(true))
            } else {
                (!value.is_empty()).then(|| json!(value))
            };
            if let Some(value) = value {
                fields.insert(key.into(), value);
            } else if !adding {
                fields.insert(key.into(), Value::Null);
            }
        }
        let mut settings = Map::new();
        for (key, allow_zero, label) in [
            ("mtu", false, ("warp", "mtu")),
            ("workers", false, ("wg", "errWorkers")),
            ("persistentKeepalive", true, ("warp", "keepalive")),
        ] {
            let value = self.text(key).trim();
            let value = (!value.is_empty())
                .then(|| value.parse::<u32>())
                .transpose()
                .map_err(|_| label)?
                .filter(|number| *number > 0 || allow_zero);
            if let Some(value) = value {
                settings.insert(key.into(), json!(value));
            } else if !adding {
                settings.insert(key.into(), Value::Null);
            }
        }
        Ok(WarpInput {
            fields,
            settings,
            license,
        })
    }
}

fn parse_warp_endpoint(endpoint: &str) -> Option<(&str, u16)> {
    let (host, port) = if let Some(bracketed) = endpoint.strip_prefix('[') {
        bracketed.split_once("]:")?
    } else {
        endpoint.rsplit_once(':')?
    };
    let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
    (!host.is_empty() && !host.chars().any(char::is_whitespace)).then_some((host, port))
}

fn fields(protocol: MeshProtocol, adding: bool) -> impl Iterator<Item = &'static Field> {
    BASE.iter()
        .chain(match protocol {
            MeshProtocol::WireGuard => WG.iter(),
            MeshProtocol::Tailscale => TS.iter(),
            MeshProtocol::Warp => WARP.iter(),
        })
        .chain(if protocol == MeshProtocol::Warp {
            &[]
        } else {
            COMMON
        })
        .filter(move |field| adding || field.key != "authKey")
}

fn settings_key(protocol: MeshProtocol) -> &'static str {
    match protocol {
        MeshProtocol::WireGuard | MeshProtocol::Warp => "wireguardSettings",
        MeshProtocol::Tailscale => "tailscaleSettings",
    }
}

fn parse(field: &Field, value: &str, protocol: MeshProtocol) -> Result<Value, Label> {
    if matches!(field.format, Format::Toggle(_)) {
        return Ok(json!(value == "true"));
    }
    if value.is_empty() {
        return Ok(Value::Null);
    }
    let tokens = || {
        value
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match field.format {
        Format::Text | Format::Secret => Ok(json!(value)),
        Format::Port => value
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .map(|port| json!(port))
            .ok_or(field.label),
        Format::Number => value
            .parse::<u32>()
            .map(|number| json!(number))
            .map_err(|_| {
                if field.key == "workers" {
                    ("wg", "errWorkers")
                } else {
                    field.label
                }
            }),
        Format::Cidrs => {
            let values = tokens().collect::<Vec<_>>();
            if values.iter().any(|cidr| {
                !is_valid_ip_cidr(cidr)
                    || field.key != "routes" && !cidr.contains('/')
                    || field.key == "allowedIPs" && is_catchall(cidr)
                    || field.key == "advertiseRoutes" && !is_subnet_announcement(cidr)
            }) {
                return Err(match protocol {
                    MeshProtocol::WireGuard | MeshProtocol::Warp => ("wg", "errRequired"),
                    MeshProtocol::Tailscale => ("ts", "errCidr"),
                });
            }
            Ok(json!(values))
        }
        Format::List => Ok(json!(tokens().collect::<Vec<_>>())),
        Format::Reserved => {
            let values = tokens()
                .map(str::parse::<u8>)
                .collect::<Result<Vec<_>, _>>()
                .ok()
                .filter(|values| values.len() == 3)
                .ok_or(("wg", "errReserved"))?;
            Ok(json!(values))
        }
        Format::Toggle(_) => unreachable!(),
    }
}

fn is_subnet_announcement(cidr: &str) -> bool {
    let Some((address, prefix)) = cidr.split_once('/') else {
        return false;
    };
    if prefix.starts_with('0') {
        return false;
    }
    normalize_cidr(cidr).is_some_and(|normalized| {
        normalized.split_once('/').is_some_and(|(network, _)| {
            address.parse::<IpAddr>().ok() == network.parse::<IpAddr>().ok()
        })
    })
}

#[cfg(test)]
mod tests {
    use slint::Model as _;

    use super::{
        json, parse_warp_endpoint, Form, Lang, MeshEdit, MeshFieldKind, MeshProtocol,
        NetworkInterfaceInfo,
    };

    #[test]
    fn wireguard_form_retains_an_explicit_lan_only_choice() {
        let mut form = Form::new(7, MeshProtocol::WireGuard, None);
        assert_eq!(form.text("allowInternet"), "true");
        form.change("name", "Workshop Mesh");
        for (key, value) in [
            ("address", "192.0.2.1"),
            ("port", "51820"),
            ("privateKey", "fixture-private"),
            ("localAddress", "10.0.0.2/32"),
            ("peerPublicKey", "fixture-peer"),
        ] {
            form.change(key, value);
        }
        let settings = |draft: &Form| match draft.edit().unwrap() {
            MeshEdit::Save { settings, .. } => settings,
            _ => unreachable!(),
        };
        assert!(!settings(&form).contains_key("allowInternet"));

        let imported = super::super::wg_quick::parse(
            "[Interface]\nPrivateKey = fixture-private\nAddress = 10.0.0.2/32\n             [Peer]\nPublicKey = fixture-peer\nEndpoint = 192.0.2.1:51820\n             AllowedIPs = 198.51.100.0/24",
        )
        .unwrap();
        for (key, value) in imported {
            form.change(key, &value);
        }
        assert_eq!(settings(&form)["allowInternet"], false);
        form.change("allowInternet", "true");
        assert!(!settings(&form).contains_key("allowInternet"));
        form.change("allowInternet", "false");
        assert_eq!(settings(&form)["allowInternet"], false);

        let saved = json!({"id": "wg", "name": "Workshop Mesh", "address": "192.0.2.1",
            "port": 51820, "wireguardSettings": settings(&form)});
        let reopened = Form::new(8, MeshProtocol::WireGuard, Some(&saved));
        assert_eq!(reopened.text("allowInternet"), "false");
        assert!(!settings(&reopened).contains_key("allowInternet"));
    }

    #[test]
    fn wireguard_can_remove_a_saved_preshared_key_without_revealing_it() {
        let saved = json!({
            "id":"wg", "name":"WG", "address":"peer.test", "port":51820,
            "wireguardSettings": {"privateKey":"test-private", "peerPublicKey":"test-peer",
                "preSharedKey":"test-psk", "localAddress":["10.0.0.2/32"]},
        });
        let mut form = Form::new(7, MeshProtocol::WireGuard, Some(&saved));
        let fields = form.model(Lang::EnUS, &[], false);
        let key = fields.iter().find(|row| row.key == "preSharedKey").unwrap();
        assert!(key.value.is_empty());
        assert!(fields.iter().any(|row| row.key == "clearPreSharedKey"));
        let MeshEdit::Save { settings, .. } = form.edit().unwrap() else {
            unreachable!()
        };
        assert!(!settings.contains_key("preSharedKey"));

        form.change("preSharedKey", "replacement");
        form.change("clearPreSharedKey", "true");
        assert!(form.dirty());
        assert!(!form
            .model(Lang::EnUS, &[], false)
            .iter()
            .any(|row| row.key == "preSharedKey"));
        let MeshEdit::Save { settings, .. } = form.edit().unwrap() else {
            unreachable!()
        };
        assert_eq!(settings.get("preSharedKey"), Some(&serde_json::Value::Null));
        form.change("clearPreSharedKey", "false");
        let MeshEdit::Save { settings, .. } = form.edit().unwrap() else {
            unreachable!()
        };
        assert_eq!(settings["preSharedKey"], "replacement");
    }

    #[test]
    fn mesh_editors_choose_a_live_bind_interface_and_retain_unavailable_values() {
        let interfaces = [
            NetworkInterfaceInfo {
                name: "en0".into(),
                display_name: "Wi-Fi".into(),
                is_up: true,
                addresses: Vec::new(),
            },
            NetworkInterfaceInfo {
                name: "en1".into(),
                display_name: "Wi-Fi".into(),
                is_up: false,
                addresses: Vec::new(),
            },
        ];
        for protocol in [MeshProtocol::Tailscale, MeshProtocol::WireGuard] {
            let saved = json!({
                "id": "existing", "name": "Mesh", "address": "peer.example", "port": 51820,
                "bindInterface": "unavailable",
                "tailscaleSettings": {"allowInternet": false},
                "wireguardSettings": {"localAddress": ["10.0.0.2/32"], "peerPublicKey": "fixture"},
            });
            let mut form = Form::new(7, protocol, Some(&saved));
            let model = form.model(Lang::EnUS, &interfaces, false);
            let bind = model.iter().find(|row| row.key == "bindInterface").unwrap();
            assert_eq!(bind.kind, MeshFieldKind::Choice);
            assert_eq!(bind.selected, 2);
            assert_eq!(
                bind.choice_values
                    .iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>(),
                ["", "en0", "unavailable"],
            );
            assert_eq!(bind.choices.row_data(1).unwrap().as_str(), "Wi-Fi · en0");
            assert_eq!(
                model.iter().any(|row| row.key == "allowInternet"),
                protocol == MeshProtocol::WireGuard,
            );

            form.change("bindInterface", "en0");
            assert!(form.rebuild_controls("bindInterface"));
            assert!(form.rebuild_controls("detour"));
            assert!(form.rebuild_controls("onDemand"));
            assert!(!form.rebuild_controls("name"));
            let updated = form.model(Lang::EnUS, &interfaces, false);
            let bind = updated
                .iter()
                .find(|row| row.key == "bindInterface")
                .unwrap();
            assert_eq!(bind.selected, 1);
            let MeshEdit::Save {
                fields, settings, ..
            } = form.edit().unwrap()
            else {
                panic!("Expected mesh settings edit");
            };
            assert_eq!(fields["bindInterface"], "en0");
            assert!(settings.is_empty());
        }
    }

    #[test]
    fn subscription_mesh_forms_only_project_allowed_changes() {
        let config = json!({
            "networkInterfaces": {"proxy": "global"},
            "subscriptions": [{"id": "sub", "proxyBindInterface": "provider-interface"}],
        });
        let saved = json!({
            "id": "managed", "name": "Managed", "address": "peer.test", "port": 51820,
            "subscriptionId": "sub", "bindInterface": "legacy-override",
            "wireguardSettings": {
                "privateKey": "fixture-private", "peerPublicKey": "fixture-peer",
                "preSharedKey": "fixture-psk", "localAddress": ["10.1.0.2/32"],
            },
            "tailscaleSettings": {"controlUrl": "https://login.example.test", "authKey": "fixture-auth"},
        });
        for protocol in [MeshProtocol::WireGuard, MeshProtocol::Tailscale] {
            let mut form = Form::new(7, protocol, Some(&saved));
            form.inherited_interface =
                crate::slint_host::node_editor::inherited_proxy_interface(&config, &saved);
            let model = form.model(Lang::EnUS, &[], false);
            let interface = model.iter().find(|row| row.key == "bindInterface").unwrap();
            assert!(interface.read_only);
            assert_eq!(interface.value, "provider-interface");
            assert!(!model.iter().any(|row| {
                matches!(
                    row.key.as_str(),
                    "privateKey" | "preSharedKey" | "clearPreSharedKey" | "replacementAuthKey"
                )
            }));
            assert!(!form.may_authorize_profile());
            assert!(!form.can_clear_credential());
            for key in [
                "bindInterface",
                "clearPreSharedKey",
                "peerPublicKey",
                "privateKey",
                "replacementAuthKey",
                "controlUrl",
            ] {
                form.change(key, "invalid-override");
            }
            assert!(!form.dirty());
            form.change("name", "Renamed");
            let MeshEdit::Save {
                fields,
                settings,
                clear_credential_revision,
                ..
            } = form.edit().unwrap()
            else {
                panic!("Expected mesh settings edit");
            };
            assert_eq!(fields.len(), 1);
            assert_eq!(fields["name"], "Renamed");
            assert!(settings.is_empty());
            assert_eq!(clear_credential_revision, None);
        }
    }

    #[test]
    fn replacement_key_is_only_an_explicit_login_draft() {
        let saved = json!({
            "id": "existing",
            "name": "Tailnet",
            "protocol": "tailscale",
            "tailscaleSettings": {"authKey": "saved-key-fixture"}
        });
        let mut form = Form::new(7, MeshProtocol::Tailscale, Some(&saved));
        assert_eq!(form.tailscale_replacement_key(), None);
        assert!(!form.account_dirty());
        form.change("replacementAuthKey", "  new-key-fixture  ");
        assert_eq!(form.tailscale_replacement_key(), Some("new-key-fixture"));
        assert!(!form.dirty());
        assert!(form.account_dirty());
        let MeshEdit::Save { settings, .. } = form.edit().unwrap() else {
            panic!("Expected ordinary settings edit");
        };
        assert!(!settings.contains_key("authKey"));
        assert!(!settings.contains_key("replacementAuthKey"));
        form.change("replacementAuthKey", "  ");
        assert!(!form.account_dirty());
        form.change("name", "  Tailnet  ");
        assert!(!form.account_dirty());
        form.change("name", "Other Tailnet");
        assert!(form.account_dirty());
        form.change("name", "Tailnet");
        form.change("controlUrl", "https://login.example.test");
        assert!(form.account_dirty());
        form.change("controlUrl", "");
        assert!(!form.account_dirty());
    }

    #[test]
    fn explicit_warp_endpoints_validate_before_registration() {
        assert_eq!(
            parse_warp_endpoint("warp.test:2408"),
            Some(("warp.test", 2408))
        );
        assert_eq!(
            parse_warp_endpoint("[2001:db8::1]:65535"),
            Some(("2001:db8::1", 65535))
        );
        for value in [
            "",
            ":1",
            "warp.test:0",
            "warp.test:65536",
            "[::1",
            "warp test:3",
        ] {
            assert!(parse_warp_endpoint(value).is_none());
        }
    }
}
