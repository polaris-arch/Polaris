//! Field data is presentation-only. The original codecs own serialization,
//! required protocol values and preservation of unmodelled options.
use crate::i18n::Lang;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

pub(super) type Draft = Map<String, Value>;

pub(super) static PROTOCOLS: LazyLock<Vec<Protocol>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("fields.json")).expect("built-in node fields")
});

pub(super) fn label(lang: Lang, path: &str) -> &str {
    path.split('.')
        .try_fold(super::super::locale_catalog(lang), |part, key| {
            part.get(key)
        })
        .and_then(Value::as_str)
        .unwrap_or(path)
}

#[derive(Deserialize)]
pub(super) struct Protocol {
    pub id: String,
    pub title: String,
    pub groups: Vec<Section>,
}

#[derive(Deserialize)]
pub(super) struct Section {
    pub id: String,
    pub fields: Vec<Field>,
}

impl Protocol {
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.groups.iter().flat_map(|section| &section.fields)
    }

    pub fn draft_from_server(&self, base: &Value) -> Draft {
        let mut draft = if self.tunnel() {
            super::super::tunnel_codec::decode(&self.id, base)
        } else {
            super::super::node_codec::decode(&self.id, base)
        };
        for field in self.fields() {
            if draft.contains_key(&field.key) {
                continue;
            }
            let value = match field.kind {
                Kind::Number => continue,
                Kind::Switch => Value::Bool(false),
                Kind::Select => Value::String(field.choices[0].0.clone()),
                _ => Value::String(String::new()),
            };
            draft.insert(field.key.clone(), value);
        }
        draft
    }

    pub fn tunnel(&self) -> bool {
        matches!(
            self.id.as_str(),
            "openconnect" | "openvpn-client" | "ikev2-client" | "masque-client"
        )
    }

    pub fn has_server(&self) -> bool {
        !matches!(self.id.as_str(), "tor" | "tailcat")
    }
}

#[derive(Deserialize)]
pub(super) struct Field {
    pub key: String,
    pub kind: Kind,
    pub label: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub rows: i32,
    #[serde(default)]
    choices: Vec<(String, String)>,
    #[serde(default)]
    when: Condition,
}

#[derive(Deserialize, Copy, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Text,
    Number,
    Textarea,
    Select,
    Switch,
}

impl Field {
    pub fn options(&self, current: &str) -> Vec<(&str, &str)> {
        self.choices
            .iter()
            .filter(|(value, _)| {
                self.key != "engine"
                    || current == value
                    || value.is_empty()
                    || (value == "windows" && cfg!(target_os = "windows"))
                    || (value == "apple" && cfg!(target_vendor = "apple"))
            })
            .map(|(value, text)| (value.as_str(), text.as_str()))
            .collect()
    }

    pub fn visible(&self, draft: &Draft) -> bool {
        self.when.matches(draft)
    }
}

#[derive(Deserialize, Default, Copy, Clone)]
enum Condition {
    #[default]
    Always,
    WebSocketLike,
    WebSocket,
    Grpc,
    Http,
    Tls,
    Reality,
    TlsEngine,
    TlsSpoof,
    TlsEch,
    MuxAvailable,
    Mux,
    ShadowTls,
    ObfsGecko,
    Ech,
    HttpTls,
    HttpTlsSpoof,
    SnellV4,
    SnellObfsHost,
    SnellV6,
    OpenVpnTls,
    OpenVpnCipher,
    MasqueVersionFallback,
    MasqueHttp2Mode,
    IkePsk,
    IkePassword,
    IkeCertificate,
    IkeEapTls,
    IkeNotPsk,
    IkeUdp,
    IkeNonTcp,
    IkeFallback,
    DerpMap,
    DerpCustom,
    DerpServers,
}

pub(super) fn text<'a>(draft: &'a Draft, key: &str) -> &'a str {
    draft.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl Condition {
    fn matches(self, values: &Draft) -> bool {
        use Condition::*;
        let s = |key: &str| text(values, key);
        let on = |key: &str| values.get(key) == Some(&Value::Bool(true));
        let static_key = || {
            serde_json::from_str::<Value>(s("extraJson"))
                .is_ok_and(|doc| doc["mode"] == "static_key")
        };
        match self {
            Always => true,
            WebSocketLike => matches!(s("net"), "ws" | "httpupgrade"),
            WebSocket => s("net") == "ws",
            Grpc => s("net") == "grpc",
            Http => s("net") == "http",
            Tls => matches!(s("sec"), "tls" | "reality"),
            Reality => s("sec") == "reality",
            TlsEngine => s("sec") == "tls",
            TlsSpoof => Tls.matches(values) && !s("spoofMethod").is_empty(),
            TlsEch => Tls.matches(values) && on("ech"),
            MuxAvailable => !s("flow").to_ascii_lowercase().contains("vision"),
            Mux => MuxAvailable.matches(values) && on("mux"),
            ShadowTls => on("stls"),
            ObfsGecko => s("obfs") == "gecko",
            Ech => on("ech"),
            HttpTls => on("tls"),
            HttpTlsSpoof => on("tls") && !s("spoofMethod").is_empty(),
            SnellV4 => s("version") == "4",
            SnellObfsHost => SnellV4.matches(values) && matches!(s("obfsMode"), "http" | "tls"),
            SnellV6 => s("version") == "6",
            OpenVpnTls => !static_key(),
            OpenVpnCipher => static_key() || !s("cipher").trim().is_empty(),
            MasqueVersionFallback => s("version") != "1",
            MasqueHttp2Mode => {
                s("version") == "2"
                    || (s("version") != "1" && !on("masqueDisableVersionFallback"))
                    || !matches!(s("masqueHttp2ConnectMode"), "" | "plain" | "extended")
            }
            IkePsk => s("ikeAuth") == "psk",
            IkePassword => s("ikeAuth") == "password",
            IkeCertificate => s("ikeAuth") == "cert",
            IkeEapTls => s("ikeAuth") == "eapTls",
            IkeNotPsk => !IkePsk.matches(values),
            IkeUdp => matches!(s("ikeTransport"), "" | "udp"),
            IkeNonTcp => s("ikeTransport") != "tcp",
            IkeFallback => IkeNonTcp.matches(values) && on("ikeTcpFallback"),
            DerpMap => s("derpMode") != "servers",
            DerpCustom => s("derpMode") == "customMap",
            DerpServers => s("derpMode") == "servers",
        }
    }
}
