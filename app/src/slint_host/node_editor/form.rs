use super::super::{mesh::inbound::PolicyDraft, node_codec, tunnel_codec, words};
use super::schema::{label, text, Draft, Field, Kind, Protocol, PROTOCOLS};
use crate::{
    commands::{
        config::project_unlocked_ui_view,
        proxy::OutboundProbeVerdict,
        server::{tailcat_keypair_core, ManualServerEdit},
        system::NetworkInterfaceInfo,
    },
    i18n::Lang,
};
use polaris_config_engine::{
    builder::outbounds::effective_proxy_bind_interface,
    user_config::{
        server_config::{lands_in_endpoints, Protocol as SavedProtocol, ServerConfig},
        UserConfig,
    },
};
use polaris_slint_desktop_surface::{MeshField, MeshFieldKind, NodeEditorGroup};
use serde_json::{json, Value};
use slint::{ModelRc, SharedString, VecModel};
use std::collections::HashSet;

pub(in crate::slint_host) type Options = Vec<(String, String)>;

const MOBILE_GROUPS: [&str; 4] = ["basic", "transport", "routing", "advanced"];

pub(super) struct Form {
    pub id: String,
    pub dirty: bool,
    pub interfaces: Vec<NetworkInterfaceInfo>,
    presentation: Sections,
    protocol: &'static Protocol,
    detours: Options,
    inherited_interface: Option<String>,
    original: Value,
    draft: Draft,
    uses_default_port: bool,
    reveal: HashSet<String>,
    policy: PolicyDraft,
    tailcat_public_key: String,
    custom_probe_revision: u64,
    custom_probe_feedback: Option<CustomProbeFeedback>,
}

enum Sections {
    Desktop(&'static str),
    Mobile(HashSet<&'static str>),
}

enum CustomProbeFeedback {
    InvalidJson,
    Checked(OutboundProbeVerdict),
}

pub(super) fn protocol(id: &str) -> Option<&'static Protocol> {
    PROTOCOLS.iter().find(|p| p.id == id)
}

fn control(key: &str, caption: &str, value: &str) -> MeshField {
    MeshField {
        key: key.into(),
        label: caption.into(),
        value: value.into(),
        kind: MeshFieldKind::Text,
        ..Default::default()
    }
}

pub(in crate::slint_host) fn choice(
    key: &str,
    caption: &str,
    value: &str,
    items: Options,
) -> MeshField {
    let mut field = control(key, caption, value);
    let mut labels = Vec::with_capacity(items.len());
    let mut values = Vec::with_capacity(items.len());
    field.selected = -1;
    field.kind = MeshFieldKind::Choice;
    for (id, name) in items {
        if id == value {
            field.selected = values.len() as i32;
        }
        values.push(SharedString::from(id));
        labels.push(SharedString::from(name));
    }
    // A value from another platform stays visible until the user changes it.
    if field.selected < 0 && !value.is_empty() {
        field.selected = values.len() as i32;
        values.push(value.into());
        labels.push(value.into());
    }
    field.choices = ModelRc::new(VecModel::from(labels));
    field.choice_values = ModelRc::new(VecModel::from(values));
    field
}

pub(in crate::slint_host) fn detour_options(config: &Value, id: &str) -> Options {
    config["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let other = row["id"].as_str()?;
            let p = serde_json::from_value::<SavedProtocol>(row["protocol"].clone()).ok()?;
            if id == other || lands_in_endpoints(p) || row["customSettings"]["isEndpoint"] == true {
                return None;
            }
            Some((other.into(), row["name"].as_str()?.to_owned()))
        })
        .collect()
}

pub(in crate::slint_host) fn interface_options(
    interfaces: &[NetworkInterfaceInfo],
    inherit: &str,
) -> Options {
    let mut options = vec![(String::new(), inherit.to_owned())];
    options.extend(interfaces.iter().map(|row| {
        let display = if row.display_name.is_empty() {
            &row.name
        } else {
            &row.display_name
        };
        (row.name.clone(), display.to_owned())
    }));
    options
}

pub(in crate::slint_host) fn inherited_proxy_interface(
    config: &Value,
    base: &Value,
) -> Option<String> {
    let subscription_id = base["subscriptionId"]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let subscription = config["subscriptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"].as_str() == Some(subscription_id))
        .and_then(|row| serde_json::from_value(row.clone()).ok());
    let policy = UserConfig {
        subscriptions: subscription.into_iter().collect(),
        network_interfaces: serde_json::from_value(config["networkInterfaces"].clone()).ok(),
        ..Default::default()
    };
    let node = ServerConfig {
        subscription_id: Some(subscription_id.to_owned()),
        ..Default::default()
    };
    Some(effective_proxy_bind_interface(&node, &policy).unwrap_or_default())
}

fn default_port(protocol: &str) -> &'static str {
    if protocol == "ikev2-client" {
        ""
    } else {
        "443"
    }
}

fn configured(field: &Field, draft: &Draft, defaults: &Draft) -> bool {
    let value = draft.get(&field.key).unwrap_or(&Value::Null);
    let default = defaults.get(&field.key).unwrap_or(&Value::Null);
    match field.kind {
        Kind::Switch => value.as_bool() == Some(true) && value != default,
        Kind::Number => value
            .as_f64()
            .is_some_and(|value| Some(value) != default.as_f64()),
        Kind::Select => value.as_str().unwrap_or("") != default.as_str().unwrap_or(""),
        _ => value.as_str().unwrap_or("").trim() != default.as_str().unwrap_or("").trim(),
    }
}

impl Form {
    pub fn new(config: &Value, base: &Value, proto: &str, mobile: bool) -> Option<Self> {
        let protocol = protocol(proto)?;
        let id = base["id"].as_str().unwrap_or("");
        let mut draft = protocol.draft_from_server(base);
        let name = base["name"].as_str().unwrap_or("");
        draft.insert("name".into(), name.into());
        for key in ["address", "bindInterface", "detour"] {
            draft.insert(key.into(), base[key].as_str().unwrap_or("").into());
        }
        let saved_port = base["port"].as_u64().filter(|p| *p != 0);
        let port = saved_port
            .map(|port| port.to_string())
            .unwrap_or_else(|| default_port(proto).into());
        draft.insert("port".into(), port.into());
        let mut form = Self {
            id: id.into(),
            dirty: false,
            interfaces: Vec::new(),
            presentation: Sections::Desktop("connection"),
            protocol,
            detours: detour_options(config, id),
            inherited_interface: inherited_proxy_interface(config, base),
            original: base.clone(),
            draft,
            uses_default_port: saved_port.is_none(),
            reveal: HashSet::new(),
            policy: PolicyDraft::from_saved(&base["meshInboundPolicy"]),
            tailcat_public_key: String::new(),
            custom_probe_revision: 0,
            custom_probe_feedback: None,
        };
        if mobile {
            form.presentation = Sections::Mobile(form.initial_mobile_groups(!base.is_null()));
        }
        Some(form)
    }

    pub(super) fn added_scope(&self) -> Option<&'static str> {
        // Only a new form chooses the destination group after saving.
        if !self.id.is_empty() || !self.original.is_null() {
            return None;
        }
        let protocol =
            serde_json::from_value::<SavedProtocol>(self.protocol.id.as_str().into()).ok()?;
        Some(if lands_in_endpoints(protocol) {
            "mesh"
        } else {
            "manual"
        })
    }

    pub fn sections(&self) -> Vec<&'static str> {
        let mut sections = vec!["connection"];
        if self.protocol.tunnel() {
            sections.push("routing");
        }
        sections.push("advanced");
        sections
    }

    fn allows_protocol(&self, protocol: &Protocol) -> bool {
        protocol.tunnel() == self.protocol.tunnel()
    }

    pub fn section(&self) -> &'static str {
        match self.presentation {
            Sections::Desktop(section) => section,
            Sections::Mobile(_) => "",
        }
    }

    fn mobile(&self) -> bool {
        matches!(self.presentation, Sections::Mobile(_))
    }

    fn initial_mobile_groups(&self, editing: bool) -> HashSet<&'static str> {
        let protocol = self.protocol;
        let defaults = editing.then(|| protocol.draft_from_server(&Value::Null));
        let mut open = HashSet::from(["basic"]);
        for group in &protocol.groups {
            let id = group.id.as_str();
            if id == "transport"
                || matches!(id, "routing" | "advanced")
                    && defaults.as_ref().is_some_and(|defaults| {
                        group.fields.iter().any(|field| {
                            field.visible(&self.draft) && configured(field, &self.draft, defaults)
                        })
                    })
            {
                open.insert(id);
            }
        }
        if !text(&self.draft, "detour").is_empty()
            || (self.inherited_interface.is_none()
                && !text(&self.draft, "bindInterface").is_empty())
        {
            open.insert("advanced");
        }
        open
    }

    fn mobile_group_available(&self, id: &str) -> bool {
        id == "advanced"
            || (id == "routing" && self.protocol.tunnel())
            || self.protocol.groups.iter().any(|group| {
                group.id == id && group.fields.iter().any(|field| field.visible(&self.draft))
            })
    }

    pub fn section_visible(&self, section: &str) -> bool {
        match &self.presentation {
            Sections::Desktop(current) => *current == section,
            Sections::Mobile(open) => open.contains(if section == "connection" {
                "basic"
            } else {
                section
            }),
        }
    }

    pub fn reveal_validation_group(&mut self, error: &str) -> Option<&'static str> {
        let Sections::Mobile(open) = &mut self.presentation else {
            return None;
        };
        let group = match error {
            "node.meshTunnelRequired"
            | "node.codecError.ikev2AuthRequired"
            | "node.codecError.derpServerInvalid"
            | "errors.systemInterfaceUnsupported" => "basic",
            key if key.starts_with("node.codecError.customJson") => "basic",
            "node.codecError.masqueAddressInvalid" => "routing",
            key if key.starts_with("meshInbound.") => "routing",
            "node.codecError.extraJsonInvalid"
            | "node.codecError.certPinInvalid"
            | "node.codecError.torArgsInvalid"
            | "node.codecError.ikev2PortInvalid"
            | "node.codecError.openvpnTlsCipher"
            | "node.codecError.openvpnCipherListConflict"
            | "node.codecError.openvpnCipherValueInvalid" => "advanced",
            _ => return None,
        };
        open.insert(group).then_some(group)
    }

    pub fn show_section(&mut self, id: &str) -> bool {
        let selected = if self.mobile() {
            MOBILE_GROUPS
                .into_iter()
                .find(|group| *group == id && self.mobile_group_available(group))
        } else {
            self.sections().into_iter().find(|section| *section == id)
        };
        let Some(selected) = selected else {
            return false;
        };
        match &mut self.presentation {
            Sections::Desktop(section) => {
                *section = selected;
                self.reveal.clear();
            }
            Sections::Mobile(open) => {
                if open.remove(selected) {
                    for group in self
                        .protocol
                        .groups
                        .iter()
                        .filter(|group| group.id == selected)
                    {
                        for field in &group.fields {
                            self.reveal.remove(&field.key);
                        }
                    }
                } else {
                    open.insert(selected);
                }
            }
        }
        true
    }

    fn ike_port(&self) -> u16 {
        match text(&self.draft, "ikeTransport") {
            "tcp" | "udp_encapsulation" => 4500,
            _ => 500,
        }
    }

    fn switch(&mut self, next: &'static Protocol) {
        if self.protocol.id == next.id {
            return;
        }
        let mut draft = next.draft_from_server(&Value::Null);
        for key in ["name", "address", "port", "detour", "bindInterface"] {
            if let Some(value) = self.draft.remove(key) {
                draft.insert(key.into(), value);
            }
        }
        if self.uses_default_port {
            draft.insert("port".into(), default_port(&next.id).into());
        }
        self.draft = draft;
        self.tailcat_public_key.clear();
        self.invalidate_custom_probe();
        self.protocol = next;
        self.policy = PolicyDraft::from_saved(if self.original["protocol"] == next.id {
            &self.original["meshInboundPolicy"]
        } else {
            &Value::Null
        });
        self.presentation = if self.mobile() {
            Sections::Mobile(self.initial_mobile_groups(false))
        } else {
            Sections::Desktop("connection")
        };
        self.reveal.clear();
        self.dirty = true;
    }

    pub(super) fn tailcat_keypair(&mut self) -> Result<bool, &'static str> {
        if self.protocol.id != "tailcat" || !self.section_visible("connection") {
            return Ok(false);
        }
        let existing = text(&self.draft, "privateKey").trim();
        let generate = existing.is_empty();
        let pair = project_unlocked_ui_view(|| tailcat_keypair_core(Some(existing)).map(Some))
            .map_err(|_| "node.tcKeyFailed")?;
        let Some((private, public)) = pair else {
            return Ok(false);
        };
        if generate {
            self.draft.insert("privateKey".into(), private.into());
            self.dirty = true;
        }
        self.tailcat_public_key = public;
        Ok(true)
    }

    fn invalidate_custom_probe(&mut self) {
        self.custom_probe_revision = self.custom_probe_revision.wrapping_add(1);
        self.custom_probe_feedback = None;
    }

    pub(super) fn custom_probe_input(&mut self) -> Option<(u64, Value, bool)> {
        if self.protocol.id != "custom" || !self.section_visible("connection") {
            return None;
        }
        self.custom_probe_feedback = None;
        match serde_json::from_str(text(&self.draft, "outbound")) {
            Ok(outbound) => Some((
                self.custom_probe_revision,
                outbound,
                self.draft
                    .get("isEndpoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )),
            Err(_) => {
                self.custom_probe_feedback = Some(CustomProbeFeedback::InvalidJson);
                None
            }
        }
    }

    pub(super) fn finish_custom_probe(&mut self, revision: u64, verdict: OutboundProbeVerdict) {
        if self.protocol.id == "custom" && self.custom_probe_revision == revision {
            self.custom_probe_feedback = Some(CustomProbeFeedback::Checked(verdict));
        }
    }

    pub(super) fn custom_probe_control(&self, lang: Lang, checking: bool) -> Option<MeshField> {
        if self.protocol.id != "custom" || !self.section_visible("connection") {
            return None;
        }
        let label = |key: &str| {
            super::super::locale_catalog(lang)["node"]["customProbe"][key]
                .as_str()
                .unwrap_or("")
        };
        let mut field = control(
            "custom-probe",
            label(if checking { "testing" } else { "test" }),
            "",
        );
        if checking {
            field.kind = MeshFieldKind::Note;
            return Some(field);
        }
        field.kind = MeshFieldKind::Action;
        field.hint = match &self.custom_probe_feedback {
            Some(CustomProbeFeedback::InvalidJson) => label("invalidJson").into(),
            Some(CustomProbeFeedback::Checked(OutboundProbeVerdict::Supported)) => {
                label("supported").into()
            }
            Some(CustomProbeFeedback::Checked(OutboundProbeVerdict::Indeterminate)) => {
                label("indeterminate").into()
            }
            Some(CustomProbeFeedback::Checked(OutboundProbeVerdict::Rejected(Some(path)))) => {
                label("unsupportedWithPath")
                    .replace("{{path}}", path)
                    .into()
            }
            Some(CustomProbeFeedback::Checked(OutboundProbeVerdict::Rejected(None))) => {
                label("unsupported").into()
            }
            None => SharedString::default(),
        };
        Some(field)
    }

    /// Selectors and switches wait for the accepted draft value. Keep focused
    /// text controls in place unless an edit changes the rest of the form.
    pub fn change(&mut self, key: &str, value: &str) -> bool {
        if key == "bindInterface" && self.inherited_interface.is_some() {
            return false;
        }
        if key == "protocol" {
            let Some(next) = protocol(value).filter(|next| self.allows_protocol(next)) else {
                return false;
            };
            self.switch(next);
            return true;
        }
        if let Some(key) = key.strip_prefix("reveal:") {
            if let Sections::Mobile(open) = &self.presentation {
                if !self.protocol.groups.iter().any(|group| {
                    open.contains(group.id.as_str())
                        && group.fields.iter().any(|field| {
                            field.key == key && field.secret && field.visible(&self.draft)
                        })
                }) {
                    return false;
                }
            }
            if !self.reveal.remove(key) {
                self.reveal.insert(key.into());
            }
            return true;
        }
        if self.protocol.tunnel() && self.policy.change(&self.protocol.id, key, value) {
            self.dirty = true;
            return PolicyDraft::rebuild_controls(key);
        }
        let field = self.protocol.fields().find(|field| field.key == key);
        if field.is_none()
            && !matches!(
                key,
                "name" | "address" | "port" | "bindInterface" | "detour"
            )
        {
            return false;
        }
        let tailcat_private_key = self.protocol.id == "tailcat" && key == "privateKey";
        let key_changed = tailcat_private_key && text(&self.draft, key) != value;
        let refresh_tailcat = key_changed
            && (!self.tailcat_public_key.is_empty()
                || text(&self.draft, key).trim().is_empty() != value.trim().is_empty());
        if key_changed {
            self.tailcat_public_key.clear();
        }
        let controlled = field.is_some_and(|f| matches!(f.kind, Kind::Switch | Kind::Select))
            || matches!(key, "bindInterface" | "detour");
        let before = matches!(key, "extraJson" | "cipher").then(|| self.visible_keys());
        let next = match field.map(|f| f.kind) {
            Some(Kind::Switch) => Value::Bool(value == "true"),
            _ => Value::String(value.into()),
        };
        let value_changed = self.draft.get(key) != Some(&next);
        if key == "port" {
            self.uses_default_port = value.trim().is_empty();
        }
        let custom_probe_changed = value_changed
            && self.protocol.id == "custom"
            && matches!(key, "outbound" | "isEndpoint");
        let refresh_custom_probe = custom_probe_changed && self.custom_probe_feedback.is_some();
        if custom_probe_changed {
            self.invalidate_custom_probe();
        }
        self.dirty |= value_changed;
        self.draft.insert(key.into(), next);
        // A field hidden by an authentication or transport change loses its
        // reveal state, while the editor keeps the draft for switching back.
        if value_changed && (controlled || before.is_some()) {
            self.reveal.retain(|key| {
                self.protocol
                    .fields()
                    .any(|f| f.key == *key && f.visible(&self.draft))
            });
        }
        refresh_tailcat
            || refresh_custom_probe
            || controlled && value_changed
            || before.is_some_and(|keys| keys != self.visible_keys())
    }

    fn visible_keys(&self) -> Vec<&'static str> {
        self.protocol
            .fields()
            .filter(|f| f.visible(&self.draft))
            .map(|f| f.key.as_str())
            .collect()
    }

    pub fn mobile_groups(&self, lang: Lang, probing: bool) -> Option<Vec<NodeEditorGroup>> {
        let Sections::Mobile(open) = &self.presentation else {
            return None;
        };
        let labels = &super::super::locale_catalog(lang)["node"]["formGroup"];
        Some(
            MOBILE_GROUPS
                .into_iter()
                .filter(|id| self.mobile_group_available(id))
                .map(|id| {
                    let expanded = open.contains(id);
                    let mut fields = Vec::new();
                    if expanded {
                        fields = self.controls_for(lang, Some(id));
                        if id == "basic" {
                            fields.extend(self.custom_probe_control(lang, probing));
                        }
                    }
                    NodeEditorGroup {
                        key: id.into(),
                        label: labels[id].as_str().unwrap_or(id).into(),
                        expanded,
                        state_label: words(
                            lang,
                            "common",
                            if expanded { "expanded" } else { "collapsed" },
                        )
                        .into(),
                        fields: ModelRc::new(VecModel::from(fields)),
                    }
                })
                .collect(),
        )
    }

    pub fn controls(&self, lang: Lang) -> Vec<MeshField> {
        self.controls_for(lang, None)
    }

    fn controls_for(&self, lang: Lang, mobile_group: Option<&str>) -> Vec<MeshField> {
        let t = |key| words(lang, "node", key);
        let mut fields = Vec::new();
        let value = |key: &str| text(&self.draft, key);
        let section = self.section();
        if mobile_group.is_none() && matches!(section, "" | "connection") {
            let mut name = control("name", t("label"), value("name"));
            if self.mobile() {
                name.label = format!("{} *", t("label")).into();
            }
            name.placeholder = t("labelPh").into();
            fields.push(name);
            fields.push(choice(
                "protocol",
                t("protocol"),
                &self.protocol.id,
                PROTOCOLS
                    .iter()
                    .filter(|p| self.allows_protocol(p))
                    .map(|p| {
                        let caption = if p.id == "custom" {
                            words(lang, "common", "customEllipsis")
                        } else {
                            &p.title
                        };
                        (p.id.clone(), caption.to_owned())
                    })
                    .collect(),
            ));
            if self.protocol.has_server() {
                let mut address = control("address", t("server"), value("address"));
                if self.mobile() {
                    address.placeholder = "example.com".into();
                }
                fields.push(address);
                let mut port = control("port", t("port"), value("port"));
                if self.protocol.id == "ikev2-client" {
                    port.placeholder = self.ike_port().to_string().into();
                }
                fields.push(port);
            }
        }
        for group in &self.protocol.groups {
            let desktop_section = match group.id.as_str() {
                "basic" | "transport" => "connection",
                id => id,
            };
            if mobile_group.map_or(desktop_section != section, |id| id != group.id) {
                continue;
            }
            for spec in group
                .fields
                .iter()
                .filter(|field| field.visible(&self.draft))
            {
                let current = match self.draft.get(&spec.key) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::Bool(b)) => b.to_string(),
                    _ => String::new(),
                };
                let caption = label(lang, &spec.label);
                let mut field = control(&spec.key, caption, &current);
                match spec.kind {
                    Kind::Switch => field.kind = MeshFieldKind::Toggle,
                    Kind::Select => {
                        let options = spec
                            .options(&current)
                            .into_iter()
                            .map(|(key, name)| (key.into(), label(lang, name).to_owned()))
                            .collect();
                        field = choice(&spec.key, caption, &current, options);
                    }
                    Kind::Text | Kind::Number | Kind::Textarea => {
                        if spec.optional && mobile_group.is_some() {
                            field.label =
                                format!("{caption} {}", words(lang, "common", "optional")).into();
                        }
                        if spec.secret {
                            let visible = self.reveal.contains(&spec.key);
                            let toggle = if visible { "hideSecret" } else { "showSecret" };
                            field.toggle_label = words(lang, "common", toggle).into();
                            field.revealed = visible;
                            if !visible && spec.kind == Kind::Textarea {
                                field.value = SharedString::default();
                            }
                        }
                        field.kind = match (spec.kind, spec.secret) {
                            (Kind::Textarea, true) => MeshFieldKind::SecretTextarea,
                            (Kind::Textarea, false) => MeshFieldKind::Textarea,
                            (_, true) => MeshFieldKind::Secret,
                            _ => MeshFieldKind::Text,
                        };
                        field.placeholder = label(lang, &spec.placeholder).into();
                        field.rows = spec.rows;
                    }
                }
                field.hint = label(lang, &spec.hint).into();
                fields.push(field);
                if self.protocol.id == "tailcat" && spec.key == "privateKey" {
                    let mut public = control(
                        "tailcat-public-key",
                        t("tcPublicKey"),
                        &self.tailcat_public_key,
                    );
                    public.read_only = true;
                    public.hint = t("tcPublicKeyHint").into();
                    fields.push(public);
                    let mut keypair = control(
                        "tailcat-keypair",
                        if current.trim().is_empty() {
                            t("tcGenerate")
                        } else {
                            t("tcDerivePublic")
                        },
                        "",
                    );
                    keypair.kind = MeshFieldKind::Action;
                    fields.push(keypair);
                }
            }
        }
        match mobile_group.unwrap_or(section) {
            "routing" => fields.extend(self.policy.controls(lang, &self.protocol.id)),
            "advanced" => {
                let mut detours = vec![(String::new(), t("detourDirect").to_owned())];
                detours.extend(self.detours.clone());
                fields.push(choice("detour", t("chainVia"), value("detour"), detours));
                if let Some(inherited) = self.inherited_interface.as_deref() {
                    let value = if inherited.is_empty() {
                        t("bindInterfaceInheritedAuto")
                    } else {
                        inherited
                    };
                    let mut field = control("bindInterface", t("bindInterface"), value);
                    field.read_only = true;
                    field.hint = t("bindInterfaceSubscriptionHint").into();
                    fields.push(field);
                } else {
                    fields.push(choice(
                        "bindInterface",
                        t("bindInterface"),
                        value("bindInterface"),
                        interface_options(&self.interfaces, t("bindInterfaceInherit")),
                    ));
                }
            }
            _ => {}
        }
        fields
    }

    pub fn edit(&self) -> Result<ManualServerEdit, &'static str> {
        let name = text(&self.draft, "name").trim();
        if name.is_empty() {
            return Err("node.errName");
        }
        let mut metadata = Draft::new();
        metadata.insert("name".into(), name.into());
        metadata.insert("protocol".into(), self.protocol.id.as_str().into());
        let (address, port) = if self.protocol.has_server() {
            let address = text(&self.draft, "address").trim();
            if address.is_empty() {
                return Err("node.errAddr");
            }
            let input = text(&self.draft, "port").trim();
            let port = if input.is_empty() && self.protocol.id == "ikev2-client" {
                self.ike_port()
            } else {
                input
                    .parse::<u16>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or("node.errAddr")?
            };
            (address, port)
        } else {
            ("", 0)
        };
        metadata.insert("address".into(), address.into());
        metadata.insert("port".into(), json!(port));
        for key in ["bindInterface", "detour"] {
            if key == "bindInterface" && self.inherited_interface.is_some() {
                continue;
            }
            let value = text(&self.draft, key);
            if !value.is_empty() {
                metadata.insert(key.into(), value.into());
            } else if self.original.get(key).is_some() {
                metadata.insert(key.into(), Value::Null);
            }
        }
        let mut base = if self.original["protocol"] == self.protocol.id {
            self.original.clone()
        } else {
            json!({})
        };
        let object = base.as_object_mut().expect("node form base");
        object.extend(metadata.clone());
        let mut patch = if self.protocol.tunnel() {
            tunnel_codec::encode(&self.protocol.id, &self.draft, &base)?
        } else {
            node_codec::encode(&self.protocol.id, &self.draft, &base)?
        };
        if self.protocol.tunnel() {
            if let Some(policy) = self.policy.patch(&self.protocol.id)? {
                patch.insert("meshInboundPolicy".into(), policy);
            }
        }
        patch.extend(metadata);
        if self.id.is_empty() {
            let mut target = base;
            super::merge_fields(&mut target, patch);
            let mut row = target
                .as_object_mut()
                .map(std::mem::take)
                .ok_or("common.saveFailed")?;
            for key in [
                "id",
                "createdAt",
                "updatedAt",
                "subscriptionId",
                "providerName",
            ] {
                row.remove(key);
            }
            row.retain(|_, value| !value.is_null());
            Ok(ManualServerEdit::Add(row))
        } else {
            Ok(ManualServerEdit::Update {
                id: self.id.clone(),
                patch,
            })
        }
    }
}

#[cfg(test)]
mod protocol_action_tests {
    use super::*;

    #[test]
    fn mobile_folds_keep_the_draft_and_clear_only_hidden_secret_visibility() {
        use slint::Model;

        let base = json!({
            "id": "local", "name": "Local", "address": "127.0.0.1", "port": 1080,
            "protocol": "socks", "password": "fixture",
        });
        let mut form = Form::new(&Value::Null, &base, "socks", true).unwrap();
        let groups = |form: &Form| form.mobile_groups(Lang::EnUS, false).unwrap();
        let fixed = form.controls(Lang::EnUS);
        assert_eq!(
            fixed
                .iter()
                .map(|field| field.key.as_str())
                .collect::<Vec<_>>(),
            ["name", "protocol", "address", "port"]
        );
        let initial = groups(&form);
        assert_eq!(
            initial
                .iter()
                .map(|group| (group.key.as_str(), group.expanded))
                .collect::<Vec<_>>(),
            [("basic", true), ("advanced", false)]
        );
        assert!(!form.show_section("transport"));
        assert!(form.show_section("advanced"));
        form.change("pwd", "changed fixture");
        assert!(form.change("reveal:pwd", ""));
        assert!(groups(&form)[0].fields.iter().any(|field| field.revealed));
        assert!(form.show_section("basic"));
        assert!(!form.change("reveal:pwd", ""));
        let collapsed = groups(&form);
        assert!(!collapsed[0].expanded);
        assert_eq!(collapsed[0].fields.row_count(), 0);
        assert!(collapsed[1].expanded);
        assert!(collapsed[1]
            .fields
            .iter()
            .any(|field| field.key == "bindInterface"));
        assert!(form.show_section("basic"));
        let password = groups(&form)[0]
            .fields
            .iter()
            .find(|field| field.key == "pwd")
            .unwrap();
        assert_eq!(password.value, "changed fixture");
        assert!(!password.revealed);
        let ManualServerEdit::Update { patch, .. } = form.edit().unwrap() else {
            panic!("saving a folded form must use the same node draft");
        };
        assert_eq!(patch["password"], "changed fixture");
    }

    #[test]
    fn mobile_defaults_follow_the_protocol_and_saved_visible_options() {
        use slint::Model;

        let form = |proto| Form::new(&Value::Null, &Value::Null, proto, true).unwrap();
        let vless = form("vless").mobile_groups(Lang::EnUS, false).unwrap();
        assert_eq!(
            vless
                .iter()
                .map(|group| (group.key.as_str(), group.expanded))
                .collect::<Vec<_>>(),
            [("basic", true), ("transport", true), ("advanced", false)]
        );
        let custom = form("custom").mobile_groups(Lang::EnUS, false).unwrap();
        assert!(custom[0]
            .fields
            .iter()
            .any(|field| field.key == "custom-probe"));

        let saved = json!({
            "id": "tunnel", "name": "Tunnel", "protocol": "openconnect",
            "address": "127.0.0.1", "port": 443,
            "openconnectSettings": {"mtu": 1400},
        });
        let mut form = Form::new(&Value::Null, &saved, "openconnect", true).unwrap();
        assert!(form.section_visible("advanced"));
        assert!(form.show_section("basic"));
        let Err(error) = form.edit() else {
            panic!("saving without required credentials must fail");
        };
        assert_eq!(form.reveal_validation_group(error), Some("basic"));
        assert!(form.change("protocol", "openvpn-client"));
        let groups = form.mobile_groups(Lang::EnUS, false).unwrap();
        assert_eq!(
            groups
                .iter()
                .map(|group| (group.key.as_str(), group.expanded))
                .collect::<Vec<_>>(),
            [("basic", true), ("routing", false), ("advanced", false)]
        );
    }

    #[test]
    fn hidden_fields_keep_input_but_not_visibility_and_errors_reopen_their_group() {
        let mut form = Form::new(&Value::Null, &Value::Null, "shadowsocks", true).unwrap();
        form.change("stls", "true");
        form.change("stlsPwd", "test-only");
        assert!(form.change("reveal:stlsPwd", ""));
        form.change("stls", "false");
        form.change("stls", "true");
        assert_eq!(text(&form.draft, "stlsPwd"), "test-only");
        assert!(!form.reveal.contains("stlsPwd"));

        let mut tunnel = Form::new(&Value::Null, &Value::Null, "masque-client", true).unwrap();
        assert_eq!(
            tunnel.reveal_validation_group("meshInbound.lanForwardInvalid"),
            Some("routing")
        );
        assert_eq!(
            tunnel.reveal_validation_group("node.codecError.certPinInvalid"),
            Some("advanced")
        );
        assert!(tunnel.section_visible("routing") && tunnel.section_visible("advanced"));
    }

    #[test]
    fn protocol_picker_preserves_the_entry_category() {
        use slint::Model;

        let choices = |form: &Form| {
            form.controls(Lang::EnUS)
                .into_iter()
                .find(|field| field.key == "protocol")
                .unwrap()
                .choice_values
        };
        let mut ordinary = Form::new(&Value::Null, &Value::Null, "vless", false).unwrap();
        assert!(choices(&ordinary).iter().any(|id| id == "trojan"));
        assert!(!choices(&ordinary).iter().any(|id| id == "openconnect"));
        assert!(!ordinary.change("protocol", "openconnect"));
        assert!(!ordinary.change("protocol", "wireguard"));
        assert!(!ordinary.dirty);
        assert!(ordinary.change("protocol", "trojan"));

        let existing = json!({
            "id": "tunnel", "name": "Tunnel", "protocol": "openconnect",
        });
        let mut tunnel = Form::new(&Value::Null, &existing, "openconnect", false).unwrap();
        assert_eq!(
            choices(&tunnel).iter().collect::<Vec<_>>(),
            [
                "openconnect",
                "openvpn-client",
                "masque-client",
                "ikev2-client"
            ],
        );
        assert!(!tunnel.change("protocol", "trojan"));
        assert!(!tunnel.dirty);
        assert!(tunnel.change("flavor", "gp"));
        let flavor = tunnel
            .controls(Lang::EnUS)
            .into_iter()
            .find(|field| field.key == "flavor")
            .unwrap();
        assert_eq!(
            flavor
                .choice_values
                .row_data(flavor.selected as usize)
                .unwrap(),
            "gp"
        );
        assert!(!tunnel.change("user", "name"));
        tunnel.show_section("advanced");
        assert!(tunnel.change("detour", "via"));
        assert!(tunnel.change("bindInterface", "en0"));
        assert!(tunnel.change("protocol", "ikev2-client"));
        assert_eq!(tunnel.id, "tunnel");
    }

    #[test]
    fn ikev2_switch_distinguishes_automatic_443_from_explicit_443() {
        let read_port = |form: &Form| {
            form.controls(Lang::EnUS)
                .into_iter()
                .find(|field| field.key == "port")
                .unwrap()
        };
        let new_form = || Form::new(&Value::Null, &Value::Null, "openconnect", false).unwrap();
        let mut automatic = new_form();
        assert_eq!(read_port(&automatic).value, "443");
        assert!(automatic.change("protocol", "ikev2-client"));
        assert_eq!(read_port(&automatic).value, "");
        assert_eq!(read_port(&automatic).placeholder, "500");
        assert!(automatic.change("ikeTransport", "tcp"));
        assert_eq!(read_port(&automatic).placeholder, "4500");
        assert!(automatic.change("protocol", "openconnect"));
        assert_eq!(read_port(&automatic).value, "443");

        let mut entered = new_form();
        entered.change("port", "");
        entered.change("port", "443");
        assert!(entered.change("protocol", "ikev2-client"));
        assert_eq!(read_port(&entered).value, "443");

        let saved = json!({"id": "tunnel", "protocol": "openconnect", "port": 443});
        let mut saved_form = Form::new(&Value::Null, &saved, "openconnect", false).unwrap();
        assert!(saved_form.change("protocol", "ikev2-client"));
        assert_eq!(read_port(&saved_form).value, "443");
    }

    #[test]
    fn subscription_form_displays_the_current_inherited_interface() {
        let base = json!({
            "id": "node", "name": "Managed", "protocol": "trojan", "address": "a.test",
            "port": 443, "password": "fixture", "subscriptionId": "sub",
            "bindInterface": "old-node-override",
        });
        let mut config = json!({
            "networkInterfaces": {"proxy": "global-port"},
            "subscriptions": [{"id": "sub", "proxyBindInterface": "subscription-port"}],
        });
        let mut form = Form::new(&config, &base, "trojan", false).unwrap();
        form.show_section("advanced");
        let controls = form.controls(Lang::EnUS);
        let field = controls
            .iter()
            .find(|field| field.key == "bindInterface")
            .unwrap();
        assert!(field.read_only);
        assert_eq!(field.value, "subscription-port");
        assert!(!form.change("bindInterface", "manual-override"));
        assert!(!form.dirty);
        form.change("name", "Renamed");
        let ManualServerEdit::Update { patch, .. } = form.edit().unwrap() else {
            panic!("saving an existing node must use the update transaction");
        };
        assert!(!patch.contains_key("bindInterface"));
        assert!(!patch.contains_key("subscriptionId"));
        config["subscriptions"][0]["proxyBindInterface"] = json!("");
        assert_eq!(
            inherited_proxy_interface(&config, &base).as_deref(),
            Some("global-port"),
        );
    }

    #[test]
    fn new_node_destination_matches_placement() {
        let saved = serde_json::json!({"servers": []});
        let form = |base, protocol| Form::new(&saved, base, protocol, false).unwrap();
        assert_eq!(form(&Value::Null, "vless").added_scope(), Some("manual"));
        assert_eq!(
            form(&Value::Null, "openconnect").added_scope(),
            Some("mesh")
        );
        let existing = serde_json::json!({"id": "node", "name": "Original"});
        assert_eq!(form(&existing, "vless").added_scope(), None);
    }

    #[test]
    fn custom_probe_feedback_only_follows_its_original_draft() {
        let mut form = Form::new(&Value::Null, &Value::Null, "custom", false).unwrap();
        form.change("outbound", "{");
        assert!(form.custom_probe_input().is_none());
        let controls = |form: &Form| form.custom_probe_control(Lang::EnUS, false).unwrap();
        assert_eq!(controls(&form).hint, "Not valid JSON — cannot test");

        form.change("outbound", r#"{"type":"direct"}"#);
        let (first, outbound, is_endpoint) = form.custom_probe_input().unwrap();
        assert_eq!(outbound, json!({"type":"direct"}));
        assert!(!is_endpoint);
        assert!(form.change("isEndpoint", "true"));
        form.finish_custom_probe(first, OutboundProbeVerdict::Supported);
        assert!(controls(&form).hint.is_empty());

        let (current, _, is_endpoint) = form.custom_probe_input().unwrap();
        assert!(is_endpoint);
        form.finish_custom_probe(current, OutboundProbeVerdict::Indeterminate);
        assert_eq!(
            controls(&form).hint,
            "Kernel unavailable or timed out — compatibility unknown"
        );
        form.change("protocol", "vless");
        assert!(form.custom_probe_control(Lang::EnUS, false).is_none());
    }

    #[test]
    fn tailcat_draft_displays_only_the_key_for_the_current_private_input() {
        let mut form = Form::new(&Value::Null, &Value::Null, "tailcat", false).unwrap();
        let controls = |form: &Form| form.controls(Lang::EnUS);
        assert!(controls(&form)
            .iter()
            .any(|field| { field.key == "tailcat-keypair" && field.label == "Generate Key Pair" }));
        assert!(form.change("privateKey", "edited"));
        form.tailcat_public_key = "fixture public receipt".into();
        assert!(controls(&form).iter().any(|field| {
            field.key == "tailcat-public-key"
                && field.read_only
                && field.value == "fixture public receipt"
        }));
        assert!(form.change("privateKey", "new draft"));
        assert!(controls(&form)
            .iter()
            .any(|field| { field.key == "tailcat-keypair" && field.label == "Show Public Key" }));
        assert!(form.tailcat_public_key.is_empty());
        form.change("protocol", "vless");
        assert!(!controls(&form)
            .iter()
            .any(|field| field.key == "tailcat-keypair"));
    }
}
