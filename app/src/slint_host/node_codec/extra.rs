//! Structured text controls used by Hysteria v1, Tor, Tailcat and Custom.

use serde_json::{json, Value};

use super::{
    block, checked, number, read, text, tls, write, CodecResult, Field, List, Num, Object, On,
    Secret, Text,
};

const HYSTERIA: &[Field] = &[
    ("authStr", "authStr", Secret),
    ("up", "upMbps", Num),
    ("down", "downMbps", Num),
    ("obfs", "obfs", Secret),
    ("ports", "serverPorts", Text),
    ("hopInterval", "hopInterval", Text),
];
const TOR: &[Field] = &[
    ("torExec", "executablePath", Text),
    ("torDataDir", "dataDirectory", Text),
];
const TAILCAT: &[Field] = &[
    ("serverPublicKey", "serverPublicKey", Text),
    ("serverDiscoKey", "serverDiscoKey", Text),
    ("preSharedKey", "preSharedKey", Text),
    ("privateKey", "privateKey", Text),
    ("derpRegion", "derpRegion", Num),
    ("derpMapUrl", "derpMapUrl", Text),
];
const CUSTOM: &[Field] = &[
    ("isEndpoint", "isEndpoint", On),
    ("secretKeys", "secretKeys", List),
];

// The original Hysteria and Tor extension bags omit this shared field set.
// Values without a typed form control (for example Hysteria.auth) stay intact.
const SAVED_MODELED_FIELDS: &[&str] = &[
    "authStr",
    "auth",
    "upMbps",
    "downMbps",
    "obfs",
    "serverPorts",
    "hopInterval",
    "executablePath",
    "dataDirectory",
    "extraArgs",
    "torrc",
    "server",
    "server_port",
    "username",
    "password",
    "flavor",
    "auth_group",
    "token",
    "mtu",
    "no_udp",
    "pfs",
    "allow_insecure_crypto",
    "user_agent",
    "reported_os",
    "system",
    "network",
    "cipher",
    "redirect_gateway",
    "tls",
];
const TAILCAT_MODELED: &[&str] = &[
    "serverPublicKey",
    "serverDiscoKey",
    "preSharedKey",
    "privateKey",
    "derpRegion",
    "derpMapUrl",
    "derpServers",
];

pub(super) fn decode(draft: &mut Object, protocol: &str, base: &Value) {
    match protocol {
        "hysteria" => {
            let settings = &base["hysteriaSettings"];
            read(draft, settings, HYSTERIA);
            tls::decode_tls(draft, base, tls::TlsForm::HysteriaV1);
            decode_bag(draft, settings, SAVED_MODELED_FIELDS);
        }
        "tor" => {
            let settings = &base["torSettings"];
            read(draft, settings, TOR);
            if let Some(args) = settings["extraArgs"].as_array() {
                let args = args
                    .iter()
                    .filter_map(Value::as_str)
                    .map(quote_arg)
                    .collect::<Vec<_>>();
                draft.insert("torArgs".into(), json!(args.join(" ")));
            }
            if let Some(options) = settings["torrc"].as_object() {
                let lines = options
                    .iter()
                    .map(|(key, value)| match value.as_str() {
                        Some(value) if !value.is_empty() => format!("{key} {value}"),
                        _ => key.clone(),
                    })
                    .collect::<Vec<_>>();
                draft.insert("torrcText".into(), json!(lines.join("\n")));
            }
            decode_bag(draft, settings, SAVED_MODELED_FIELDS);
        }
        "tailcat" => {
            let settings = &base["tailcatSettings"];
            read(draft, settings, TAILCAT);
            let servers = settings["derpServers"]
                .as_array()
                .filter(|servers| !servers.is_empty());
            let mode = if let Some(servers) = servers {
                let lines = servers
                    .iter()
                    .map(|server| {
                        server
                            .as_str()
                            .map_or_else(|| server.to_string(), str::to_owned)
                    })
                    .collect::<Vec<_>>();
                draft.insert("derpServers".into(), json!(lines.join("\n")));
                "servers"
            } else if text(settings.get("derpMapUrl")).is_some() {
                "customMap"
            } else {
                "region"
            };
            draft.insert("derpMode".into(), json!(mode));
            decode_bag(draft, settings, TAILCAT_MODELED);
        }
        "custom" => {
            let settings = &base["customSettings"];
            read(draft, settings, CUSTOM);
            draft.insert("outbound".into(), json!(custom_text(settings)));
        }
        _ => unreachable!("protocol handled by the parent codec"),
    }
}

pub(super) fn encode(
    out: &mut Object,
    protocol: &str,
    draft: &Object,
    base: &Value,
) -> CodecResult<()> {
    match protocol {
        "hysteria" => {
            let mut settings = write(draft, HYSTERIA);
            settings.extend(encode_bag(
                draft,
                &base["hysteriaSettings"],
                SAVED_MODELED_FIELDS,
            )?);
            block(out, base, "hysteriaSettings", settings);
            tls::encode_tls(out, draft, base, true, tls::TlsForm::HysteriaV1)?;
        }
        "tor" => {
            let mut settings = write(draft, TOR);
            if let Some(args) = draft.get("torArgs") {
                let values = parse_args(args.as_str().unwrap_or_default())?;
                settings.insert(
                    "extraArgs".into(),
                    if values.is_empty() {
                        Value::Null
                    } else {
                        json!(values)
                    },
                );
            }
            if let Some(raw) = draft.get("torrcText") {
                let values = raw
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|line| {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('#') {
                            return None;
                        }
                        let (key, value) =
                            line.split_once(char::is_whitespace).unwrap_or((line, ""));
                        Some((key.to_owned(), json!(value.trim())))
                    })
                    .collect::<Object>();
                settings.insert(
                    "torrc".into(),
                    difference(&base["torSettings"]["torrc"], Value::Object(values)),
                );
            }
            settings.extend(encode_bag(
                draft,
                &base["torSettings"],
                SAVED_MODELED_FIELDS,
            )?);
            block(out, base, "torSettings", settings);
        }
        "tailcat" => {
            let old = &base["tailcatSettings"];
            let mut settings = encode_bag(draft, old, TAILCAT_MODELED)?;
            settings.extend(write(draft, TAILCAT));
            let mode = text(draft.get("derpMode")).unwrap_or("region");
            if mode == "servers" {
                settings.insert("derpRegion".into(), Value::Null);
                if let Some(raw) = draft.get("derpServers") {
                    let servers = parse_derp(raw.as_str().unwrap_or_default())?;
                    settings.insert(
                        "derpServers".into(),
                        if servers.is_empty() {
                            Value::Null
                        } else {
                            json!(servers)
                        },
                    );
                }
            } else {
                let region = number(draft.get("derpRegion")).map_or(Value::Null, Value::Number);
                settings.insert("derpRegion".into(), region);
                settings.insert("derpServers".into(), Value::Null);
            }
            if mode != "customMap" {
                settings.insert("derpMapUrl".into(), Value::Null);
            }
            block(out, base, "tailcatSettings", settings);
        }
        "custom" => {
            let raw = text(draft.get("outbound")).unwrap_or("{}");
            let outbound: Value =
                serde_json::from_str(raw).map_err(|_| "node.codecError.customJsonInvalid")?;
            if !outbound.is_object() {
                return Err("node.codecError.customJsonObject");
            }
            if text(outbound.get("type")).is_none() {
                return Err("node.codecError.customJsonTypeRequired");
            }
            let mut settings = write(draft, CUSTOM);
            // The writer replaces this one opaque JSON document atomically,
            // unlike the modeled settings surrounding it.
            if checked(draft.get("isEndpoint")) {
                if outbound.as_object().is_some_and(|fields| {
                    fields.iter().any(|(key, value)| {
                        (key.eq_ignore_ascii_case("system")
                            || key.eq_ignore_ascii_case("system_interface"))
                            && value.as_bool() == Some(true)
                    })
                }) {
                    return Err("errors.systemInterfaceUnsupported");
                }
                settings.insert("isEndpoint".into(), Value::Bool(true));
            }
            // A name-only edit must not rewrite the legacy JSON on disk.
            if !checked(draft.get("isEndpoint"))
                || base["customSettings"]["isEndpoint"].as_bool() != Some(true)
                || raw != custom_text(&base["customSettings"])
            {
                settings.insert("outbound".into(), outbound);
            }
            block(out, base, "customSettings", settings);
        }
        _ => unreachable!("protocol handled by the parent codec"),
    }
    Ok(())
}

fn custom_text(settings: &Value) -> String {
    let mut outbound = settings
        .get("outbound")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if settings["isEndpoint"].as_bool() == Some(true) {
        if let Some(fields) = outbound.as_object_mut() {
            fields.retain(|key, _| !super::super::tunnel_codec::retired(key));
        }
    }
    pretty(&outbound)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("JSON values are serializable")
}

fn decode_bag(draft: &mut Object, base: &Value, modeled: &[&str]) {
    let Some(base) = base.as_object() else { return };
    let extra = base
        .iter()
        .filter(|(key, _)| !modeled.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Object>();
    if !extra.is_empty() {
        draft.insert("extraJson".into(), json!(pretty(&Value::Object(extra))));
    }
}

fn encode_bag(draft: &Object, base: &Value, modeled: &[&str]) -> CodecResult<Object> {
    let Some(field) = draft.get("extraJson") else {
        return Ok(Object::new());
    };
    let bag: Value = serde_json::from_str(text(Some(field)).unwrap_or("{}"))
        .map_err(|_| "node.codecError.extraJsonInvalid")?;
    let mut bag = bag
        .as_object()
        .ok_or("node.codecError.extraJsonInvalid")?
        .clone();
    if let Some(saved) = base.as_object() {
        for (key, value) in saved {
            if let Some(next) = bag.get_mut(key) {
                *next = difference(value, std::mem::take(next));
            } else if !modeled.contains(&key.as_str()) {
                bag.insert(key.clone(), Value::Null);
            }
        }
    }
    Ok(bag)
}

fn difference(old: &Value, mut next: Value) -> Value {
    if let (Some(old), Some(next)) = (old.as_object(), next.as_object_mut()) {
        for (key, value) in old {
            if let Some(current) = next.get_mut(key) {
                *current = difference(value, std::mem::take(current));
            } else {
                next.insert(key.clone(), Value::Null);
            }
        }
    }
    next
}

fn parse_derp(raw: &str) -> CodecResult<Vec<Value>> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            if line.starts_with('{') {
                serde_json::from_str(line).map_err(|_| "node.codecError.derpServerInvalid")
            } else {
                Ok(json!(line))
            }
        })
        .collect()
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:=+,-".contains(&byte))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn parse_args(value: &str) -> CodecResult<Vec<String>> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    for ch in value.chars() {
        if escaped {
            arg.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
        } else if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                arg.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if ch.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut arg));
            }
            started = false;
        } else {
            arg.push(ch);
            started = true;
        }
    }
    if quote.is_some() || escaped {
        return Err("node.codecError.torArgsInvalid");
    }
    if started {
        args.push(arg);
    }
    Ok(args)
}
