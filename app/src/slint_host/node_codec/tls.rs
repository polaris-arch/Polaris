//! Transport and TLS fields shared by several node protocols.

use polaris_config_engine::user_config::tls_pin::cert_pins_for_kernel;
use serde_json::{json, Value};

use super::{
    block, checked, clear, default, list, read, text, write, Choice, CodecResult, Field, List, Num,
    Object, On, Text,
};

const WS: &[Field] = &[("wsPath", "path", Text)];
const WS_EARLY: &[Field] = &[
    ("wsMaxEarlyData", "maxEarlyData", Num),
    ("wsEdHeader", "earlyDataHeaderName", Text),
];
const GRPC: &[Field] = &[("grpcServiceName", "serviceName", Text)];
const HTTP2: &[Field] = &[
    ("h2Path", "path", Text),
    ("h2Host", "host", List),
    ("h2Method", "method", Text),
];
const TLS: &[Field] = &[
    ("sni", "serverName", Text),
    ("alpn", "alpn", List),
    ("insecure", "allowInsecure", On),
];
const ECH: &[Field] = &[("ech", "ech", On), ("echConfig", "echConfig", Text)];
const SSL_ADVANCED: &[Field] = &[
    ("fragment", "fragment", On),
    ("engine", "engine", Choice),
    ("spoofMethod", "spoofMethod", Choice),
    ("spoofSni", "spoofSni", Text),
];
const PINS: &[Field] = &[
    ("certSha256", "certificateSha256", Text),
    ("certPkSha256", "certificatePublicKeySha256", Text),
];
const REALITY: &[Field] = &[("pbk", "publicKey", Text), ("sid", "shortId", Text)];
const MUX: &[Field] = &[
    ("mux", "enabled", On),
    ("muxProto", "protocol", Choice),
    ("muxMax", "maxConnections", Num),
    ("muxMin", "minStreams", Num),
    ("muxPad", "padding", On),
];

#[derive(Clone, Copy)]
pub(super) enum TlsForm {
    Stream,
    Http,
    Quic,
    HysteriaV1,
}

impl TlsForm {
    fn advanced(self) -> bool {
        matches!(self, Self::Stream | Self::Http)
    }

    fn ech(self) -> bool {
        !matches!(self, Self::Http)
    }
}

pub(super) fn decode_transport(draft: &mut Object, base: &Value) {
    read(draft, &base["wsSettings"], WS);
    read(draft, &base["wsSettings"], WS_EARLY);
    read(
        draft,
        &base["wsSettings"]["headers"],
        &[("wsHost", "Host", Text)],
    );
    read(draft, &base["grpcSettings"], GRPC);
    read(draft, &base["httpSettings"], HTTP2);
    if let Some(headers) = base["httpSettings"]["headers"].as_object() {
        let lines = headers
            .iter()
            .flat_map(|(name, values)| {
                match values {
                    Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
                    Value::String(value) => vec![value.as_str()],
                    _ => Vec::new(),
                }
                .into_iter()
                .map(move |value| format!("{name}: {value}"))
            })
            .collect::<Vec<_>>();
        draft.insert("h2Headers".into(), json!(lines.join("\n")));
    }
}

pub(super) fn encode_transport(out: &mut Object, draft: &Object, base: &Value) {
    let network = text(draft.get("net")).unwrap_or("tcp");
    if matches!(network, "ws" | "httpupgrade") {
        let mut ws = write(draft, WS);
        if network == "ws" {
            ws.extend(write(draft, WS_EARLY));
        }
        block(
            &mut ws,
            &base["wsSettings"],
            "headers",
            write(draft, &[("wsHost", "Host", Text)]),
        );
        block(out, base, "wsSettings", ws);
    } else {
        clear(out, base, "wsSettings");
    }

    if network == "grpc" {
        block(out, base, "grpcSettings", write(draft, GRPC));
    } else {
        clear(out, base, "grpcSettings");
    }

    if network == "http" {
        let mut http = write(draft, HTTP2);
        if let Some(value) = draft.get("h2Headers") {
            let mut headers = Object::new();
            for line in value.as_str().unwrap_or_default().lines() {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                let (name, value) = (name.trim(), value.trim());
                if !name.is_empty() && !value.is_empty() {
                    headers
                        .entry(name.to_owned())
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()
                        .expect("new header values are arrays")
                        .push(json!(value));
                }
            }
            // Unlike WS's Host field, this text area controls the entire header map.
            if let Some(old) = base["httpSettings"]["headers"].as_object() {
                for key in old.keys() {
                    if !headers.contains_key(key) {
                        headers.insert(key.clone(), Value::Null);
                    }
                }
            }
            block(&mut http, &base["httpSettings"], "headers", headers);
        }
        block(out, base, "httpSettings", http);
    } else {
        clear(out, base, "httpSettings");
    }
}

pub(super) fn decode_tls(draft: &mut Object, base: &Value, form: TlsForm) {
    let tls = &base["tlsSettings"];
    read(draft, tls, TLS);
    read(draft, tls, PINS);
    if form.advanced() {
        read(draft, tls, SSL_ADVANCED);
        draft.insert("fp".into(), json!(utls_intent(tls)));
    }
    if form.ech() {
        read(draft, tls, ECH);
    }
}

pub(super) fn encode_tls(
    out: &mut Object,
    draft: &Object,
    base: &Value,
    active: bool,
    form: TlsForm,
) -> CodecResult<()> {
    if !active {
        clear(out, base, "tlsSettings");
        return Ok(());
    }
    let tls = &base["tlsSettings"];
    let mut settings = write(draft, TLS);
    if form.advanced() {
        settings.extend(write(draft, SSL_ADVANCED));
        if text(draft.get("spoofMethod")).is_none() || text(draft.get("spoofSni")).is_none() {
            settings.insert("spoofMethod".into(), Value::Null);
            settings.insert("spoofSni".into(), Value::Null);
        }
        patch_utls(&mut settings, draft, "fp", tls);
    }
    if form.ech() {
        settings.extend(write(draft, ECH));
        if !matches!(form, TlsForm::HysteriaV1) && !checked(draft.get("ech")) {
            settings.insert("echConfig".into(), Value::Null);
        }
    }
    // Hysteria v1 has its own persisted ALPN and ECH-config semantics.
    if matches!(form, TlsForm::HysteriaV1) {
        if let Some(value) = text(draft.get("alpn")) {
            settings.insert(
                "alpn".into(),
                json!(value.split(',').map(str::trim).collect::<Vec<_>>()),
            );
        }
    }
    for &(control, key, _) in PINS {
        if matches!(form, TlsForm::Stream) && text(draft.get("sec")) == Some("reality") {
            settings.insert(key.into(), Value::Null);
        } else if let Some(raw) = draft.get(control) {
            let pins = list(Some(raw)).map(|items| items.join(","));
            cert_pins_for_kernel(pins.as_deref()).map_err(|_| "node.codecError.certPinInvalid")?;
            settings.insert(key.into(), pins.map_or(Value::Null, Value::String));
        }
    }
    block(out, base, "tlsSettings", settings);
    Ok(())
}

pub(super) fn decode_naive(draft: &mut Object, base: &Value) {
    let tls = &base["tlsSettings"];
    read(draft, tls, &[("sni", "serverName", Text)]);
    read(draft, tls, ECH);
}

pub(super) fn encode_naive(out: &mut Object, draft: &Object, base: &Value) {
    let mut settings = write(draft, &[("sni", "serverName", Text)]);
    settings.extend(write(draft, ECH));
    if !checked(draft.get("ech")) {
        settings.insert("echConfig".into(), Value::Null);
    }
    block(out, base, "tlsSettings", settings);
}

pub(super) fn decode_reality(draft: &mut Object, base: &Value) {
    read(draft, &base["realitySettings"], REALITY);
}

pub(super) fn encode_reality(out: &mut Object, draft: &Object, base: &Value) {
    if text(draft.get("sec")) == Some("reality") && text(draft.get("pbk")).is_some() {
        block(out, base, "realitySettings", write(draft, REALITY));
    } else {
        clear(out, base, "realitySettings");
    }
}

pub(super) fn decode_mux(draft: &mut Object, base: &Value) {
    read(draft, &base["multiplexSettings"], MUX);
    default(draft, "muxProto", "h2mux");
}

pub(super) fn encode_mux(out: &mut Object, draft: &Object, base: &Value) {
    let vision = text(draft.get("flow")).is_some_and(|flow| flow.contains("vision"));
    if checked(draft.get("mux")) && !vision {
        block(out, base, "multiplexSettings", write(draft, MUX));
    } else {
        clear(out, base, "multiplexSettings");
    }
}

/// Keep dormant saved intent when the visible selection was not changed.
pub(super) fn utls_intent(tls: &Value) -> String {
    match tls["utlsMode"].as_str() {
        Some("default") => "@default".to_owned(),
        Some("disabled") => "none".to_owned(),
        _ => super::choice(&tls["fingerprint"]).unwrap_or_default(),
    }
}

pub(super) fn patch_utls(settings: &mut Object, draft: &Object, key: &str, base: &Value) {
    let Some(input) = draft.get(key) else { return };
    let input = super::choice(input).unwrap_or_default();
    let (mode, fingerprint) = if input == utls_intent(base) {
        (
            base["utlsMode"].clone(),
            super::choice(&base["fingerprint"]).map_or(Value::Null, Value::String),
        )
    } else {
        match input.as_str() {
            "" => (Value::Null, Value::Null),
            "@default" => (json!("default"), Value::Null),
            "none" => (json!("disabled"), Value::Null),
            _ => (json!("profile"), Value::String(input)),
        }
    };
    settings.insert("utlsMode".into(), mode);
    settings.insert("fingerprint".into(), fingerprint);
}
