use polaris_config_engine::user_config::{
    dns_policy::{
        builtin_bootstrap_dns_resource, is_valid_bootstrap_dns_resource, DnsServerKind,
        DnsServerResource, BUILTIN_BOOTSTRAP_DNS_ID,
    },
    dns_spec::parse_dns_server_spec,
};
use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};

use super::{input_row, replace, words, Feedback, Field, Kind, Lang, Row, State};

struct Upstream {
    field: Field,
    key: &'static str,
    title: &'static str,
    description: &'static str,
    presets: [&'static str; 4],
    brands: [&'static str; 4],
}

const UPSTREAMS: [Upstream; 2] = [
    Upstream {
        field: Field::DomesticDns,
        key: "domesticDns",
        title: "domesticDns",
        description: "domesticDnsDesc",
        presets: [
            "https://223.5.5.5/dns-query",
            "https://1.12.12.12/dns-query",
            "https://doh.pub/dns-query",
            "https://dns.alidns.com/dns-query",
        ],
        brands: ["brandAli", "brandTencent", "DNSPod", "brandAli"],
    },
    Upstream {
        field: Field::ForeignDns,
        key: "foreignDns",
        title: "remoteDns",
        description: "remoteDnsDesc",
        presets: [
            "https://1.1.1.1/dns-query",
            "https://8.8.8.8/dns-query",
            "https://cloudflare-dns.com/dns-query",
            "https://dns.google/dns-query",
        ],
        brands: ["Cloudflare", "Google", "", ""],
    },
];

fn uses_legacy_addresses(config: &Value) -> bool {
    config["configSchemaVersion"].as_u64().unwrap_or(0) < 2
}

pub(super) fn change(config: &mut Value, field: Field, input: &str) -> Result<bool, Feedback> {
    let invalid = Feedback::Invalid(field);
    let upstream = UPSTREAMS
        .iter()
        .find(|item| item.field == field)
        .ok_or(invalid)?;
    if !uses_legacy_addresses(config) {
        return Err(invalid);
    }
    let saved = config["dnsConfig"][upstream.key].as_str();
    let address = input.trim();
    let address = if address.is_empty() {
        if saved.is_none() {
            return Ok(false);
        }
        // Clearing an explicit address keeps the legacy UI's first IP preset.
        upstream.presets[0]
    } else {
        address
    };
    if parse_dns_server_spec(Some(address)).is_none() {
        return Err(invalid);
    }
    replace(config, &["dnsConfig", upstream.key], Some(address.into()))
}

pub(super) fn append_rows(rows: &mut Vec<Row>, view: &Value, lang: Lang, state: &State) {
    if !uses_legacy_addresses(view) {
        return;
    }
    let text = |key| words(lang, &["settings", "dns", key]);
    let mut needs_bootstrap = false;
    for upstream in &UPSTREAMS {
        let saved = view["dnsConfig"][upstream.key].as_str();
        // The core's fallback for missing or invalid addresses is hostname-based.
        needs_bootstrap |= parse_dns_server_spec(saved).is_none_or(|value| value.is_domain);
        let mut row = input_row(
            upstream.field,
            Kind::Text,
            text(upstream.title),
            text(upstream.description),
            saved.unwrap_or_default().to_owned(),
            true,
            state,
        );
        let mut labels = upstream
            .presets
            .iter()
            .zip(upstream.brands)
            .map(|(spec, brand)| {
                let parsed = parse_dns_server_spec(Some(spec)).expect("valid built-in DNS preset");
                let kind = text(if parsed.is_domain {
                    "dohByDomain"
                } else {
                    "dohByIp"
                });
                let brand = match brand {
                    "brandAli" | "brandTencent" => text(brand),
                    _ => brand,
                };
                if brand.is_empty() {
                    format!("{kind} · {}", parsed.server).into()
                } else {
                    format!("{kind} · {brand} {}", parsed.server).into()
                }
            })
            .collect::<Vec<SharedString>>();
        labels.push(words(lang, &["common", "customEllipsis"]).into());
        row.placeholder = words(lang, &["common", "default"]).into();
        row.preset_label = text("upstreamPreset").into();
        row.selection = upstream
            .presets
            .iter()
            .position(|preset| Some(*preset) == saved)
            .unwrap_or(upstream.presets.len()) as i32;
        row.choices = ModelRc::new(VecModel::from(labels));
        row.preset_values = ModelRc::new(VecModel::from(Vec::from(
            upstream.presets.map(SharedString::from),
        )));
        rows.push(row);
    }
    let mut row = Row {
        field: Field::DnsBootstrap,
        kind: Kind::Summary,
        title: text("bootstrap").into(),
        ..Default::default()
    };
    if needs_bootstrap {
        row.description = text("bootstrapResourceDesc").into();
        match bootstrap_value(view, lang) {
            Some(value) => row.value = value.into(),
            None => row.notice = text("bootstrapUnavailable").into(),
        }
    } else {
        row.description = text("bootstrapNone").into();
    }
    rows.push(row);
}

fn bootstrap_value(view: &Value, lang: Lang) -> Option<String> {
    let server: DnsServerResource = match view.get("dnsServers") {
        None => builtin_bootstrap_dns_resource(),
        Some(servers) => serde_json::from_value(
            servers
                .as_array()?
                .iter()
                .find(|server| server["id"] == BUILTIN_BOOTSTRAP_DNS_ID)?
                .clone(),
        )
        .ok()?,
    };
    if !is_valid_bootstrap_dns_resource(&server) {
        return None;
    }
    let scheme = match server.kind {
        DnsServerKind::Local => {
            return Some(words(lang, &["settings", "dns", "serverType_local"]).into())
        }
        DnsServerKind::Https => "https",
        DnsServerKind::Tls => "tls",
        DnsServerKind::Tcp => "tcp",
        DnsServerKind::Udp => "udp",
        DnsServerKind::Hosts => return None,
    };
    let endpoint = server.endpoint?;
    let host = endpoint.host.trim().trim_matches(['[', ']']);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let port = endpoint
        .port
        .map_or_else(String::new, |port| format!(":{port}"));
    let path = if server.kind == DnsServerKind::Https {
        endpoint.path.as_deref().unwrap_or("/dns-query")
    } else {
        ""
    };
    Some(format!("{scheme}://{host}{port}{path}"))
}
