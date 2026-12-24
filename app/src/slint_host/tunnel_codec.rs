//! Protocol fields for the four user-space tunnel node forms.
use polaris_config_engine::user_config::{
    rule_validate::is_valid_ip_cidr, tls_pin::cert_pins_for_kernel,
};
use serde_json::{Map, Value};
use std::net::IpAddr;

mod ikev2;

type Fields = Map<String, Value>;
type Error = &'static str;

const EXTRA_JSON: Error = "node.codecError.extraJsonInvalid";
const INVALID_OPTION: Error = "errors.configEditRejected";
const REQUIRED: Error = "node.meshTunnelRequired";
const CIPHER_TLS: Error = "node.codecError.openvpnTlsCipher";
const CIPHER_VALUE: Error = "node.codecError.openvpnCipherValueInvalid";
const CIPHER_CONFLICT: Error = "node.codecError.openvpnCipherListConflict";
const MASQUE_ADDRESS: Error = "node.codecError.masqueAddressInvalid";
const PIN: Error = "node.codecError.certPinInvalid";

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Secret,
    Number,
    TrueOrAbsent,
}

use Kind::{Number, Secret, Text, TrueOrAbsent};
const OPENCONNECT: &[(&str, &str, Kind)] = &[
    ("user", "username", Text),
    ("pwd", "password", Secret),
    ("flavor", "flavor", Text),
    ("authGroup", "auth_group", Text),
    ("mtu", "mtu", Number),
    ("noUdp", "no_udp", TrueOrAbsent),
    ("pfs", "pfs", TrueOrAbsent),
    ("insecureCrypto", "allow_insecure_crypto", TrueOrAbsent),
    ("userAgent", "user_agent", Text),
    ("reportedOs", "reported_os", Text),
];
const OPENVPN: &[(&str, &str, Kind)] = &[
    ("user", "username", Text),
    ("pwd", "password", Secret),
    ("network", "network", Text),
    ("cipher", "cipher", Text),
    ("ovpnAuth", "auth", Text),
    ("mtu", "mtu", Number),
];
const OPENVPN_PEM: &[(&str, &str)] = &[
    ("ovpnCa", "certificate"),
    ("ovpnCert", "client_certificate"),
    ("ovpnKey", "client_key"),
];
const MASQUE: &[(&str, &str, Kind)] = &[
    ("masqueProtocol", "protocol", Text),
    ("masqueHttp2ConnectMode", "http2_connect_mode", Text),
    ("path", "path", Text),
    ("version", "version", Number),
    ("mtu", "mtu", Number),
];
const MASQUE_CREDENTIALS: &[(&str, &str, Kind)] =
    &[("user", "username", Text), ("pwd", "password", Secret)];
const MASQUE_TLS: &[(&str, &str, Kind)] = &[
    ("sni", "serverName", Text),
    ("insecure", "allowInsecure", TrueOrAbsent),
];
const PINS: &[(&str, &str)] = &[
    ("certSha256", "certificateSha256"),
    ("certPkSha256", "certificatePublicKeySha256"),
];

pub(super) fn decode(protocol: &str, base: &Value) -> Fields {
    let mut draft = Fields::new();
    match protocol {
        "openconnect" => {
            let option = object(&base["openconnectSettings"]);
            decode_fields(&mut draft, &option, OPENCONNECT);
            draft.entry("flavor").or_insert(Value::from("anyconnect"));
            let mut extras = bag(&option, |key| {
                known(OPENCONNECT, key) || matches!(key, "server" | "server_port" | "token")
            });
            match option.get("token") {
                Some(value @ Value::String(_)) => {
                    draft.insert("token".into(), value.clone());
                }
                Some(value @ Value::Object(_)) => {
                    extras.insert("token".into(), value.clone());
                }
                _ => {}
            }
            decode_bag(&mut draft, "extraJson", extras);
        }
        "openvpn-client" => {
            let option = object(&base["openvpnClientSettings"]);
            decode_fields(&mut draft, &option, OPENVPN);
            draft.insert(
                "redirectGw".into(),
                Value::Bool(option.get("redirect_gateway") != Some(&Value::Bool(false))),
            );
            for (draft_key, option_key, list) in [
                ("ovpnDataCiphers", "data_ciphers", true),
                ("ovpnDataCiphersFallback", "data_ciphers_fallback", false),
            ] {
                if let Some(raw) = option.get(option_key) {
                    draft.insert(draft_key.into(), Value::from(cipher_text(raw, list)));
                }
            }
            let tls = option.get("tls").map(object).unwrap_or_default();
            for (field, wire) in OPENVPN_PEM {
                decode_list(&mut draft, field, tls.get(*wire));
            }
            decode_bag(&mut draft, "extraJson", bag(&option, openvpn_reserved));
            decode_bag(
                &mut draft,
                "ovpnTlsExtraJson",
                bag(&tls, openvpn_tls_reserved),
            );
        }
        "masque-client" => {
            let option = object(&base["masqueClientSettings"]);
            let tls = object(&base["tlsSettings"]);
            decode_fields(&mut draft, &object(base), MASQUE_CREDENTIALS);
            decode_fields(&mut draft, &tls, MASQUE_TLS);
            decode_fields(&mut draft, &option, MASQUE);
            if let Some(version) = option.get("version").and_then(Value::as_u64) {
                draft.insert(
                    "version".into(),
                    Value::from(if version == 0 {
                        String::new()
                    } else {
                        version.to_string()
                    }),
                );
            }
            decode_list(&mut draft, "masqueAddress", option.get("address"));
            for (draft_key, option_key, value) in [
                (
                    "masqueDisableVersionFallback",
                    "disable_version_fallback",
                    true,
                ),
                ("masqueOmitContextId", "capsule_include_context_id", false),
            ] {
                if let Some(flag) = option.get(option_key).and_then(Value::as_bool) {
                    draft.insert(draft_key.into(), Value::Bool(flag == value));
                }
            }
            for (field, wire) in PINS {
                if let Some(value @ Value::String(_)) = tls.get(*wire) {
                    draft.insert((*field).into(), value.clone());
                }
            }
            if let Some(headers) = option.get("headers").and_then(Value::as_object) {
                let lines: Vec<_> = headers
                    .iter()
                    .flat_map(|(name, values)| {
                        lines_of(values)
                            .into_iter()
                            .map(move |value| format!("{name}: {value}"))
                    })
                    .collect();
                draft.insert("headers".into(), Value::from(lines.join("\n")));
            }
            decode_bag(&mut draft, "extraJson", bag(&option, masque_reserved));
        }
        "ikev2-client" => ikev2::decode(&mut draft, base),
        _ => return draft,
    }
    decode_list(&mut draft, "meshRoutes", base.get("meshRoutes"));
    draft
}

pub(super) fn encode(protocol: &str, draft: &Fields, base: &Value) -> Result<Fields, Error> {
    let mut patch = Fields::new();
    match protocol {
        "openconnect" => {
            let old = object(&base["openconnectSettings"]);
            let mut next = edit_bag(&old, draft.get("extraJson"), |key| {
                known(OPENCONNECT, key) || matches!(key, "server" | "server_port" | "token")
            })?;
            apply_fields(&mut next, draft, OPENCONNECT)?;
            let object_token = parse_bag(draft.get("extraJson"))?
                .and_then(|mut extra| extra.remove("token"))
                .and_then(|value| value.as_object().cloned());
            if let Some(token) = draft.get("token").and_then(text_value) {
                next.insert("token".into(), token);
            } else if let Some(token) = object_token {
                let mut settings = old.get("token").map(object).unwrap_or_default();
                merge(&mut settings, token);
                next.insert("token".into(), Value::Object(settings));
            } else if (draft.contains_key("token")
                && !old.get("token").is_some_and(Value::is_object))
                || (draft.contains_key("extraJson")
                    && old.get("token").is_some_and(Value::is_object))
            {
                next.remove("token");
            }
            if let Some(server) = connect_server(base, old.get("server").and_then(Value::as_str)) {
                next.insert("server".into(), Value::from(server));
            }
            if !["username", "password", "flavor"]
                .iter()
                .all(|key| present(&next, key))
            {
                return Err(REQUIRED);
            }
            insert_block(&mut patch, "openconnectSettings", &old, &next);
        }
        "openvpn-client" => encode_openvpn(&mut patch, draft, base)?,
        "masque-client" => encode_masque(&mut patch, draft, base)?,
        "ikev2-client" => ikev2::encode(&mut patch, draft, base)?,
        _ => return Ok(patch),
    }
    if let Some(value) = draft.get("meshRoutes") {
        let routes = text_lines(value);
        let new = if routes.is_empty() {
            Value::Null
        } else {
            Value::from(routes)
        };
        insert_if_changed(&mut patch, base, "meshRoutes", new);
    }
    Ok(patch)
}

fn encode_openvpn(patch: &mut Fields, draft: &Fields, base: &Value) -> Result<(), Error> {
    let old = object(&base["openvpnClientSettings"]);
    let mut extra = parse_bag(draft.get("extraJson"))?.unwrap_or_default();
    let mut next = edit_bag(&old, draft.get("extraJson"), openvpn_reserved)?;
    apply_fields(&mut next, draft, OPENVPN)?;
    let static_key = next.get("mode").and_then(Value::as_str) == Some("static_key");
    if static_key {
        parse_bag(draft.get("ovpnTlsExtraJson"))?;
    }
    let extra_cipher = extra
        .remove("cipher")
        .filter(|value| !value.is_null() && value.as_str() != Some(""));
    if !static_key && (next.contains_key("cipher") || extra_cipher.is_some()) {
        return Err(CIPHER_TLS);
    }
    if static_key && !draft.contains_key("cipher") {
        if let Some(value @ Value::String(_)) = extra_cipher {
            next.insert("cipher".into(), value);
        }
    }
    for (form_key, wire, list) in [
        ("ovpnDataCiphers", "data_ciphers", true),
        ("ovpnDataCiphersFallback", "data_ciphers_fallback", false),
    ] {
        if let Some(extension) = extra.remove(wire) {
            if draft.get(form_key).and_then(text_value).is_some() {
                return Err(CIPHER_CONFLICT);
            }
            if !valid_cipher_value(&extension, list) {
                return Err(CIPHER_VALUE);
            }
            next.insert(wire.into(), extension);
        } else if let Some(value) = draft.get(form_key) {
            let text = value.as_str().unwrap_or_default();
            if let Some(previous) = old
                .get(wire)
                .filter(|value| cipher_text(value, list) == text)
            {
                if !valid_cipher_value(previous, list) {
                    return Err(CIPHER_VALUE);
                }
            } else {
                let decoded = text_value(value)
                    .map(|active| {
                        if list {
                            Value::from(comma_list(text))
                        } else {
                            active
                        }
                    })
                    .filter(|value| !value.as_array().is_some_and(Vec::is_empty));
                replace(&mut next, wire, decoded);
            }
        }
    }
    if let Some(address) = base["address"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
    {
        next.insert("server".into(), Value::from(address.trim()));
    }
    if let Some(port) = base["port"]
        .as_u64()
        .filter(|port| (1..=65535).contains(port))
    {
        next.insert("server_port".into(), Value::from(port));
    }
    if let Some(redirect) = draft.get("redirectGw") {
        if let Some(enabled) = redirect.as_bool() {
            if !enabled || old.get("redirect_gateway").is_some() {
                next.insert("redirect_gateway".into(), Value::Bool(enabled));
            }
        } else if redirect.is_null() {
            next.remove("redirect_gateway");
        }
    }
    if static_key {
        next.remove("tls");
    } else if draft.contains_key("ovpnTlsExtraJson")
        || OPENVPN_PEM
            .iter()
            .any(|(field, _)| draft.contains_key(*field))
    {
        let old_tls = old.get("tls").map(object).unwrap_or_default();
        let mut tls = edit_bag(
            &old_tls,
            draft.get("ovpnTlsExtraJson"),
            openvpn_tls_reserved,
        )?;
        for (field, wire) in OPENVPN_PEM {
            if let Some(raw) = draft.get(*field) {
                let lines = text_lines(raw);
                replace(
                    &mut tls,
                    wire,
                    (!lines.is_empty()).then(|| Value::from(lines)),
                );
            }
        }
        replace(
            &mut next,
            "tls",
            (!tls.is_empty()).then_some(Value::Object(tls)),
        );
    }
    if !static_key
        && !(present(&next, "username")
            && present(&next, "password")
            && next
                .get("tls")
                .and_then(|tls| tls.get("certificate"))
                .is_some_and(|value| lines_of(value).iter().any(|line| !line.trim().is_empty())))
    {
        return Err(REQUIRED);
    }
    insert_block(patch, "openvpnClientSettings", &old, &next);
    Ok(())
}

fn encode_masque(patch: &mut Fields, draft: &Fields, base: &Value) -> Result<(), Error> {
    let old = object(&base["masqueClientSettings"]);
    let mut next = edit_bag(&old, draft.get("extraJson"), masque_reserved)?;
    apply_fields(&mut next, draft, MASQUE)?;
    if next.get("version") == Some(&Value::from(0)) {
        next.remove("version");
    }
    if let Some(value) = draft.get("masqueAddress") {
        if text_lines(value).iter().any(|item| !valid_cidr(item)) {
            return Err(MASQUE_ADDRESS);
        }
        let addresses = list_from_draft(value, old.get("address"));
        replace(&mut next, "address", addresses);
    }
    if let Some(value) = draft.get("headers") {
        if value.as_str()
            != old
                .get("headers")
                .and_then(Value::as_object)
                .map(headers_text)
                .as_deref()
        {
            replace(&mut next, "headers", headers_from_text(value));
        }
    }
    if let Some(value) = draft.get("masqueOmitContextId") {
        optional_flag(&mut next, "capsule_include_context_id", value, false);
    }
    if let Some(value) = draft.get("masqueDisableVersionFallback") {
        optional_flag(&mut next, "disable_version_fallback", value, true);
    }
    insert_block(patch, "masqueClientSettings", &old, &next);

    let old_tls = object(&base["tlsSettings"]);
    let mut tls = old_tls.clone();
    apply_fields(&mut tls, draft, MASQUE_TLS)?;
    for (key, wire) in PINS {
        if let Some(value) = draft.get(*key) {
            let pins = comma_list(value.as_str().unwrap_or_default());
            let joined = pins.join(",");
            cert_pins_for_kernel(Some(&joined)).map_err(|_| PIN)?;
            replace(
                &mut tls,
                wire,
                (!joined.is_empty()).then(|| Value::from(joined)),
            );
        }
    }
    insert_block(patch, "tlsSettings", &old_tls, &tls);

    let old_credentials: Fields = MASQUE_CREDENTIALS
        .iter()
        .filter_map(|(_, wire, _)| base.get(*wire).map(|value| ((*wire).into(), value.clone())))
        .collect();
    let mut credentials = old_credentials.clone();
    apply_fields(&mut credentials, draft, MASQUE_CREDENTIALS)?;
    patch.extend(diff(&old_credentials, &credentials));
    Ok(())
}

fn object(value: &Value) -> Fields {
    value.as_object().cloned().unwrap_or_default()
}

fn decode_fields(target: &mut Fields, source: &Fields, fields: &[(&str, &str, Kind)]) {
    for &(key, wire, kind) in fields {
        if let Some(value) = source.get(wire) {
            let valid = match kind {
                Text | Secret => value.is_string(),
                Number => value.is_number(),
                TrueOrAbsent => value.is_boolean(),
            };
            if valid {
                target.insert(key.into(), value.clone());
            }
        }
    }
}

fn apply_fields(
    target: &mut Fields,
    source: &Fields,
    fields: &[(&str, &str, Kind)],
) -> Result<(), Error> {
    for &(key, wire, kind) in fields {
        let Some(value) = source.get(key) else {
            continue;
        };
        let next = match kind {
            Text => text_value(value),
            Secret => value
                .as_str()
                .filter(|value| !value.is_empty())
                .map(Value::from),
            Number => unsigned(value, u32::MAX.into())?.map(Value::from),
            TrueOrAbsent => (value.as_bool() == Some(true)).then_some(Value::Bool(true)),
        };
        replace(target, wire, next);
    }
    Ok(())
}

fn unsigned(value: &Value, max: u64) -> Result<Option<u64>, Error> {
    if value.is_null() || value.as_str().is_some_and(|value| value.trim().is_empty()) {
        return Ok(None);
    }
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        .filter(|value| value.fract() == 0.0 && *value >= 0.0 && *value <= max as f64)
        .map(|value| Some(value as u64))
        .ok_or(INVALID_OPTION)
}

fn known(fields: &[(&str, &str, Kind)], key: &str) -> bool {
    fields.iter().any(|(_, wire, _)| *wire == key)
}

fn openvpn_reserved(key: &str) -> bool {
    known(OPENVPN, key)
        || matches!(
            key,
            "server"
                | "server_port"
                | "redirect_gateway"
                | "tls"
                | "data_ciphers"
                | "data_ciphers_fallback"
        )
}

fn openvpn_tls_reserved(key: &str) -> bool {
    OPENVPN_PEM.iter().any(|(_, wire)| *wire == key)
}

fn masque_reserved(key: &str) -> bool {
    known(MASQUE, key)
        || matches!(
            key,
            "address" | "capsule_include_context_id" | "disable_version_fallback" | "headers"
        )
}

pub(super) fn retired(key: &str) -> bool {
    [
        "reverseMesh",
        "system",
        "name",
        "system_interface",
        "system_interface_name",
        "system_interface_mtu",
    ]
    .iter()
    .any(|value| key.eq_ignore_ascii_case(value))
}

fn bag(source: &Fields, reserved: impl Fn(&str) -> bool) -> Fields {
    source
        .iter()
        .filter(|(key, _)| !reserved(key) && !retired(key) && key.as_str() != "meshRoutes")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn decode_bag(draft: &mut Fields, field: &str, entries: Fields) {
    if !entries.is_empty() {
        draft.insert(
            field.into(),
            Value::from(serde_json::to_string_pretty(&entries).expect("JSON map")),
        );
    }
}

fn parse_bag(raw: Option<&Value>) -> Result<Option<Fields>, Error> {
    let Some(value) = raw else { return Ok(None) };
    if value.is_null() {
        return Ok(Some(Fields::new()));
    }
    let text = value.as_str().ok_or(EXTRA_JSON)?.trim();
    if text.is_empty() {
        return Ok(Some(Fields::new()));
    }
    serde_json::from_str::<Fields>(text)
        .map(Some)
        .map_err(|_| EXTRA_JSON)
}

fn edit_bag(
    old: &Fields,
    draft: Option<&Value>,
    reserved: impl Fn(&str) -> bool,
) -> Result<Fields, Error> {
    let mut next = old.clone();
    next.retain(|key, _| !retired(key) && key != "meshRoutes");
    if let Some(shown) = parse_bag(draft)? {
        let shown = bag(&shown, &reserved);
        next.retain(|key, _| reserved(key) || shown.contains_key(key));
        merge(&mut next, shown);
    }
    Ok(next)
}

fn merge(destination: &mut Fields, patch: Fields) {
    for (key, value) in patch {
        match value {
            Value::Object(entries) => {
                let mut nested = destination.get(&key).map(object).unwrap_or_default();
                merge(&mut nested, entries);
                destination.insert(key, Value::Object(nested));
            }
            Value::Null => {
                destination.remove(&key);
            }
            other => {
                destination.insert(key, other);
            }
        }
    }
}

fn diff(old: &Fields, next: &Fields) -> Fields {
    let mut patch = Fields::new();
    for key in old.keys().filter(|key| !next.contains_key(*key)) {
        patch.insert(key.clone(), Value::Null);
    }
    for (key, value) in next {
        if old.get(key) == Some(value) {
            continue;
        }
        let delta = match (old.get(key), value) {
            (Some(Value::Object(old)), Value::Object(new)) => Value::Object(diff(old, new)),
            _ => value.clone(),
        };
        patch.insert(key.clone(), delta);
    }
    patch
}

fn insert_block(patch: &mut Fields, name: &str, old: &Fields, next: &Fields) {
    let changes = diff(old, next);
    if !changes.is_empty() {
        patch.insert(name.into(), Value::Object(changes));
    }
}

fn replace(target: &mut Fields, key: &str, next: Option<Value>) {
    if let Some(next) = next {
        target.insert(key.into(), next);
    } else {
        target.remove(key);
    }
}

fn insert_if_changed(target: &mut Fields, base: &Value, key: &str, next: Value) {
    if base.get(key).unwrap_or(&Value::Null) != &next {
        target.insert(key.into(), next);
    }
}

fn text_value(value: &Value) -> Option<Value> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(Value::from)
}

fn lines_of(value: &Value) -> Vec<&str> {
    match value {
        Value::String(value) => vec![value],
        Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn text_lines(value: &Value) -> Vec<&str> {
    value
        .as_str()
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

fn list_from_draft(value: &Value, original: Option<&Value>) -> Option<Value> {
    let lines = text_lines(value);
    if lines.is_empty() {
        return None;
    }
    if let Some(original) =
        original.filter(|old| value.as_str() == Some(lines_of(old).join("\n").as_str()))
    {
        return Some(original.clone());
    }
    Some(Value::from(lines))
}

fn decode_list(draft: &mut Fields, field: &str, value: Option<&Value>) {
    if let Some(value) = value {
        draft.insert(field.into(), Value::from(lines_of(value).join("\n")));
    }
}

fn comma_list(value: &str) -> Vec<&str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

fn optional_flag(settings: &mut Fields, key: &str, draft: &Value, active: bool) {
    match draft.as_bool() {
        Some(true) => {
            settings.insert(key.into(), Value::Bool(active));
        }
        Some(false) if settings.get(key) == Some(&Value::Bool(!active)) => {}
        _ => {
            settings.remove(key);
        }
    }
}

fn cipher_text(value: &Value, list: bool) -> String {
    if let Some(value) = value.as_str() {
        value.to_owned()
    } else if list && valid_cipher_value(value, list) {
        lines_of(value).join(", ")
    } else {
        value.to_string()
    }
}

fn valid_cipher_value(value: &Value, list: bool) -> bool {
    value.is_string()
        || list
            && value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string))
}

fn headers_text(headers: &Fields) -> String {
    headers
        .iter()
        .flat_map(|(key, value)| {
            lines_of(value)
                .into_iter()
                .map(move |value| format!("{key}: {value}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn headers_from_text(value: &Value) -> Option<Value> {
    let mut entries = Fields::new();
    for line in text_lines(value) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() || value.is_empty() {
            continue;
        }
        let entry = entries
            .entry(name)
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(values) = entry {
            values.push(Value::from(value));
        }
    }
    (!entries.is_empty()).then_some(Value::Object(entries))
}

fn valid_cidr(value: &str) -> bool {
    let Some((_, prefix)) = value.split_once('/') else {
        return false;
    };
    !(prefix.len() > 1 && prefix.starts_with('0')) && is_valid_ip_cidr(value)
}

fn present(object: &Fields, key: &str) -> bool {
    object
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

fn connect_server(base: &Value, original: Option<&str>) -> Option<String> {
    let host = base["address"]
        .as_str()?
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = base["port"]
        .as_u64()
        .filter(|port| (1..=65535).contains(port))?;
    if host.is_empty() {
        return None;
    }
    let endpoint = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let Some(original) = original.filter(|value| value.contains("://")) else {
        return Some(endpoint);
    };
    let Some((scheme, rest)) = original.split_once("://") else {
        return Some(endpoint);
    };
    let Ok(parsed) = reqwest::Url::parse(original) else {
        return Some(endpoint);
    };
    let (authority, suffix) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (user_info, remote) = authority
        .rsplit_once('@')
        .map_or(("", authority), |(user, remote)| (user, remote));
    let explicit_port = if remote.starts_with('[') {
        remote
            .split_once("]:")
            .and_then(|(_, port)| port.parse::<u64>().ok())
    } else {
        remote
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse::<u64>().ok())
    };
    let old_host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let same_host = old_host.eq_ignore_ascii_case(host)
        || old_host
            .parse::<IpAddr>()
            .ok()
            .zip(host.parse::<IpAddr>().ok())
            .is_some_and(|(old, new)| old == new);
    if same_host && explicit_port.unwrap_or(443) == port {
        return Some(original.to_owned());
    }
    let at = if authority.contains('@') { "@" } else { "" };
    Some(format!("{scheme}://{user_info}{at}{endpoint}{suffix}"))
}

#[cfg(test)]
mod tests;
