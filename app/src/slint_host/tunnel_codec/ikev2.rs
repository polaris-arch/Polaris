use super::*;
use polaris_config_engine::{
    builder::endpoints::validate_ikev2_client,
    user_config::server_config::{Protocol, ServerConfig},
};

const SETTINGS: &str = "ikev2ClientSettings";
const AUTH: Error = "node.codecError.ikev2AuthRequired";
const PORT: Error = "node.codecError.ikev2PortInvalid";
const CERTIFICATE: &[(&str, &str)] = &[
    ("ikeClientCert", "client_certificate"),
    ("ikeClientKey", "client_key"),
];
const EAP_CERTIFICATE: &[(&str, &str)] = &[
    ("ikeEapCert", "client_certificate"),
    ("ikeEapKey", "client_key"),
];
const CA: &[(&str, &str)] = &[("ikeCa", "certificate")];
const CREDENTIALS: &[(&str, &str, Kind)] = &[
    ("ikePsk", "pre_shared_key", Secret),
    ("user", "username", Secret),
    ("pwd", "password", Secret),
];
const CERT_PATHS: &[(&str, &str, Kind)] = &[
    ("ikeClientCertPath", "client_certificate_path", Text),
    ("ikeClientKeyPath", "client_key_path", Text),
];
const EAP: &[(&str, &str, Kind)] = &[
    ("ikeEapCertPath", "client_certificate_path", Text),
    ("ikeEapKeyPath", "client_key_path", Text),
    ("ikeEapIdentity", "identity", Text),
    ("ikeEapServerName", "server_name", Text),
];
const TRANSPORT: &[(&str, &str, Kind)] = &[
    ("ikeLocalId", "local_id", Text),
    ("ikeRemoteId", "remote_id", Text),
    ("ikeTransport", "transport", Text),
    ("ikeNatPort", "nat_traversal_port", Number),
    ("ikeTcpFallback", "tcp_fallback", TrueOrAbsent),
    ("ikeTcpPort", "tcp_fallback_port", Number),
];

pub(super) fn decode(draft: &mut Fields, base: &Value) {
    let old = object(&base[SETTINGS]);
    decode_fields(draft, &old, CREDENTIALS);
    decode_fields(draft, &old, CERT_PATHS);
    decode_fields(draft, &old, TRANSPORT);
    decode_fields(draft, &old, &[("ikeCaPath", "certificate_path", Text)]);
    for &(field, wire) in CERTIFICATE.iter().chain(CA) {
        decode_list(draft, field, old.get(wire));
    }
    let mut extras = bag(&old, reserved);
    if let Some(eap) = old.get("eap_tls").and_then(Value::as_object) {
        decode_fields(draft, eap, EAP);
        for &(field, wire) in EAP_CERTIFICATE {
            decode_list(draft, field, eap.get(wire));
        }
        let eap_extra = bag(eap, eap_reserved);
        if !eap_extra.is_empty() {
            extras.insert("eap_tls".into(), Value::Object(eap_extra));
        }
    }
    draft.insert("ikeAuth".into(), Value::from(auth_mode(&old)));
    if !present(draft, "ikeTransport") {
        draft.insert("ikeTransport".into(), Value::from("udp"));
    }
    for key in ["ikeNatPort", "ikeTcpPort"] {
        if draft.get(key).and_then(Value::as_u64) == Some(0) {
            draft.remove(key);
        }
    }
    if let Some(value @ Value::Bool(_)) = base.get("onDemand") {
        draft.insert("onDemand".into(), value.clone());
    }
    decode_bag(draft, "extraJson", extras);
}

pub(super) fn encode(patch: &mut Fields, draft: &Fields, base: &Value) -> Result<(), Error> {
    let old = object(&base[SETTINGS]);
    let mut next = edit_bag(&old, draft.get("extraJson"), reserved)?;
    apply_fields(&mut next, draft, CREDENTIALS)?;
    apply_fields(&mut next, draft, CERT_PATHS)?;
    apply_lists(&mut next, draft, &old, CERTIFICATE);
    apply_lists(&mut next, draft, &old, CA);
    apply_fields(&mut next, draft, &[("ikeCaPath", "certificate_path", Text)])?;

    let mode = draft
        .get("ikeAuth")
        .and_then(Value::as_str)
        .unwrap_or_else(|| auth_mode(&old));
    if mode != "psk" {
        next.remove("pre_shared_key");
    } else {
        next.remove("certificate");
        next.remove("certificate_path");
    }
    if mode != "password" {
        next.remove("username");
        next.remove("password");
    }
    if mode != "cert" {
        for &(_, key) in CERTIFICATE {
            next.remove(key);
        }
        for &(_, key, _) in CERT_PATHS {
            next.remove(key);
        }
    }
    if mode == "eapTls" {
        let old_eap = old.get("eap_tls").map(object).unwrap_or_default();
        let eap_input =
            parse_bag(draft.get("extraJson"))?.and_then(|mut extra| extra.remove("eap_tls"));
        if eap_input
            .as_ref()
            .is_some_and(|value| !value.is_null() && !value.is_object())
        {
            return Err(EXTRA_JSON);
        }
        let mut eap = old_eap.clone();
        if draft.contains_key("extraJson") {
            let extra = eap_input.as_ref().map(object).unwrap_or_default();
            let extra = bag(&extra, eap_reserved);
            eap.retain(|key, _| eap_reserved(key) || extra.contains_key(key));
            merge(&mut eap, extra);
        }
        eap.retain(|key, _| !retired(key));
        apply_fields(&mut eap, draft, EAP)?;
        apply_lists(&mut eap, draft, &old_eap, EAP_CERTIFICATE);
        next.insert("eap_tls".into(), Value::Object(eap));
    } else {
        next.remove("eap_tls");
    }

    apply_fields(&mut next, draft, &TRANSPORT[..3])?;
    if next.get("transport").and_then(Value::as_str) == Some("udp")
        && old.get("transport").and_then(Value::as_str) != Some("udp")
    {
        next.remove("transport");
    }
    let transport = next
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let nat = matches!(transport, "" | "udp");
    let fallback_allowed = transport != "tcp";
    if !matches!(transport, "" | "udp" | "udp_encapsulation" | "tcp") {
        return Err(PORT);
    }
    let enabled = fallback_allowed
        && draft
            .get("ikeTcpFallback")
            .or_else(|| old.get("tcp_fallback"))
            .and_then(Value::as_bool)
            == Some(true);
    if enabled {
        next.insert("tcp_fallback".into(), Value::Bool(true));
    } else {
        next.remove("tcp_fallback");
    }
    apply_port(&mut next, draft, "ikeNatPort", "nat_traversal_port", nat)?;
    apply_port(&mut next, draft, "ikeTcpPort", "tcp_fallback_port", enabled)?;
    if !matches!(mode, "psk" | "password" | "cert" | "eapTls") {
        return Err(AUTH);
    }
    validate(&next, base)?;
    insert_block(patch, SETTINGS, &old, &next);
    for key in ["username", "password"] {
        insert_if_changed(patch, base, key, Value::Null);
    }
    if let Some(value) = draft.get("onDemand") {
        insert_if_changed(
            patch,
            base,
            "onDemand",
            if value == &Value::Bool(true) {
                Value::Bool(true)
            } else {
                Value::Null
            },
        );
    }
    Ok(())
}

fn apply_lists(next: &mut Fields, draft: &Fields, old: &Fields, fields: &[(&str, &str)]) {
    for &(field, wire) in fields {
        if let Some(value) = draft.get(field) {
            replace(next, wire, list_from_draft(value, old.get(wire)));
        }
    }
}

fn apply_port(
    next: &mut Fields,
    draft: &Fields,
    field: &str,
    wire: &str,
    enabled: bool,
) -> Result<(), Error> {
    if !enabled {
        next.remove(wire);
    } else if let Some(value) = draft.get(field) {
        let port = unsigned(value, u16::MAX.into()).map_err(|_| PORT)?;
        if port == Some(0) {
            return Err(PORT);
        }
        replace(next, wire, port.map(Value::from));
    }
    Ok(())
}

fn auth_mode(settings: &Fields) -> &'static str {
    let present = |key| {
        settings.get(key).is_some_and(|value| match value {
            Value::String(value) => !value.is_empty(),
            Value::Array(values) => !values.is_empty(),
            Value::Object(_) => true,
            _ => false,
        })
    };
    if present("eap_tls") {
        "eapTls"
    } else if present("pre_shared_key") {
        "psk"
    } else if present("username") || present("password") {
        "password"
    } else if CERTIFICATE.iter().any(|(_, key)| present(key))
        || CERT_PATHS.iter().any(|(_, key, _)| present(key))
    {
        "cert"
    } else {
        "psk"
    }
}

fn validate(settings: &Fields, base: &Value) -> Result<(), Error> {
    let settings = serde_json::from_value(Value::Object(settings.clone())).map_err(|_| AUTH)?;
    let server = ServerConfig {
        protocol: Protocol::Ikev2Client,
        address: base["address"].as_str().unwrap_or_default().to_owned(),
        port: base["port"]
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .unwrap_or_default(),
        ikev2_client_settings: Some(Box::new(settings)),
        ..ServerConfig::default()
    };
    validate_ikev2_client(&server).map_err(|reason| match reason {
        "ikev2-transport-invalid" | "ikev2-server-invalid" => PORT,
        _ => AUTH,
    })
}

fn reserved(key: &str) -> bool {
    known(CREDENTIALS, key)
        || known(CERT_PATHS, key)
        || known(TRANSPORT, key)
        || CERTIFICATE.iter().chain(CA).any(|(_, wire)| *wire == key)
        || matches!(
            key,
            "certificate_path"
                | "server"
                | "server_port"
                | "bind_interface"
                | "on_demand"
                | "detour"
                | "eap_tls"
        )
}

fn eap_reserved(key: &str) -> bool {
    known(EAP, key) || EAP_CERTIFICATE.iter().any(|(_, wire)| *wire == key)
}
