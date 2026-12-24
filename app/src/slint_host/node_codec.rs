//! Protocol fields shared with the native node form. The caller owns common
//! identity, address, routing fields, and the revisioned edit transaction.

use serde_json::{json, Map, Number, Value};

mod extra;
mod tls;

type Object = Map<String, Value>;
type CodecResult<T> = Result<T, &'static str>;
type Field = (&'static str, &'static str, Kind);

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Choice,
    Secret,
    Num,
    On,
    List,
}

use tls::TlsForm;
use Kind::{Choice, List, Num, On, Secret, Text};

const LOGIN: &[Field] = &[("user", "username", Text), ("pwd", "password", Secret)];
const PASSWORD: &[Field] = &[("pwd", "password", Secret)];
const UUID: &[Field] = &[("uuid", "uuid", Text)];
const VLESS: &[Field] = &[("uuid", "uuid", Text), ("flow", "flow", Choice)];
const VMESS: &[Field] = &[
    ("uuid", "uuid", Text),
    ("aid", "alterId", Num),
    ("enc", "vmessSecurity", Choice),
];
const TRANSPORT: &[Field] = &[("net", "network", Choice), ("sec", "security", Choice)];
const SHADOWSOCKS: &[Field] = &[
    ("method", "method", Choice),
    ("pwd", "password", Secret),
    ("plugin", "plugin", Text),
    ("pluginOpts", "pluginOptions", Text),
];
const SHADOW_TLS: &[Field] = &[
    ("stlsPwd", "password", Secret),
    ("stlsSni", "sni", Text),
    ("stlsPort", "port", Num),
];
const HYSTERIA2: &[Field] = &[
    ("up", "upMbps", Num),
    ("down", "downMbps", Num),
    ("ports", "serverPorts", Text),
    ("hopInterval", "hopInterval", Text),
    ("network", "network", Choice),
    ("bbr", "bbrProfile", Choice),
    ("noParrot", "disableChromeParrot", On),
];
const OBFS: &[Field] = &[
    ("obfs", "type", Choice),
    ("obfspwd", "password", Secret),
    ("obfsMin", "minPacketSize", Num),
    ("obfsMax", "maxPacketSize", Num),
];
const TUIC: &[Field] = &[
    ("cc", "congestionControl", Choice),
    ("udp", "udpRelayMode", Choice),
    ("zeroRtt", "zeroRttHandshake", On),
    ("heartbeat", "heartbeat", Text),
];
const ANY_TLS: &[Field] = &[
    ("idleCheck", "idleSessionCheckInterval", Text),
    ("idleTimeout", "idleSessionTimeout", Text),
    ("minIdle", "minIdleSession", Num),
];
const NAIVE: &[Field] = &[("http3", "useHttp3", On)];
const SNELL: &[Field] = &[
    ("obfsMode", "obfsMode", Choice),
    ("obfsHost", "obfsHost", Text),
    ("mode", "mode", Choice),
    ("reuse", "reuse", On),
    ("network", "network", Choice),
    ("userkey", "userkey", Text),
];
const SSH: &[Field] = &[
    ("user", "user", Text),
    ("pwd", "password", Secret),
    ("privateKey", "privateKey", Text),
    ("privateKeyPath", "privateKeyPath", Text),
    ("privateKeyPassphrase", "privateKeyPassphrase", Secret),
    ("hostKey", "hostKey", List),
    ("hostKeyAlgorithms", "hostKeyAlgorithms", List),
    ("clientVersion", "clientVersion", Text),
    ("cipher", "cipher", List),
    ("mac", "mac", List),
    ("kexAlgorithm", "kexAlgorithm", List),
];

pub(super) fn decode(protocol: &str, base: &Value) -> Object {
    let mut draft = Object::new();
    match protocol {
        "vless" | "vmess" | "trojan" => {
            read(&mut draft, base, stream_fields(protocol));
            read(&mut draft, base, TRANSPORT);
            default(&mut draft, "net", "tcp");
            default(
                &mut draft,
                "sec",
                if protocol == "trojan" { "tls" } else { "none" },
            );
            if protocol == "vmess" {
                default(&mut draft, "enc", "auto");
            }
            tls::decode_transport(&mut draft, base);
            tls::decode_tls(&mut draft, base, TlsForm::Stream);
            tls::decode_mux(&mut draft, base);
            if protocol == "vless" {
                tls::decode_reality(&mut draft, base);
            }
        }
        "shadowsocks" => {
            read(&mut draft, &base["shadowsocksSettings"], SHADOWSOCKS);
            default(&mut draft, "method", "2022-blake3-aes-128-gcm");
            let shadow = &base["shadowTlsSettings"];
            draft.insert("stls".into(), json!(!shadow.is_null()));
            read(&mut draft, shadow, SHADOW_TLS);
            draft.insert("stlsFp".into(), json!(tls::utls_intent(shadow)));
            tls::decode_mux(&mut draft, base);
        }
        "hysteria2" => {
            read(&mut draft, base, PASSWORD);
            read(&mut draft, &base["hysteria2Settings"], HYSTERIA2);
            read(&mut draft, &base["hysteria2Settings"]["obfs"], OBFS);
            tls::decode_tls(&mut draft, base, TlsForm::Quic);
        }
        "tuic" => {
            read(&mut draft, base, UUID);
            read(&mut draft, base, PASSWORD);
            read(&mut draft, &base["tuicSettings"], TUIC);
            default(&mut draft, "cc", "bbr");
            default(&mut draft, "udp", "native");
            tls::decode_tls(&mut draft, base, TlsForm::Quic);
        }
        "socks" | "http" | "naive" => {
            read(&mut draft, base, LOGIN);
            if protocol == "http" {
                draft.insert(
                    "tls".into(),
                    json!(choice(&base["security"]).as_deref() == Some("tls")),
                );
                tls::decode_tls(&mut draft, base, TlsForm::Http);
            }
            if protocol == "naive" {
                read(&mut draft, &base["naiveSettings"], NAIVE);
                tls::decode_naive(&mut draft, base);
            }
        }
        "anytls" => {
            read(&mut draft, base, PASSWORD);
            draft.insert("sec".into(), json!(any_tls_security(&base["security"])));
            read(&mut draft, &base["anyTlsSettings"], ANY_TLS);
            tls::decode_tls(&mut draft, base, TlsForm::Stream);
            tls::decode_reality(&mut draft, base);
        }
        "snell" => {
            read(&mut draft, base, PASSWORD);
            let snell = &base["snellSettings"];
            read(&mut draft, snell, SNELL);
            draft.insert(
                "version".into(),
                json!(if snell["version"].as_u64() == Some(6) {
                    "6"
                } else {
                    "4"
                }),
            );
            default(&mut draft, "obfsMode", "none");
            default(&mut draft, "mode", "default");
        }
        "ssh" => read(&mut draft, &base["sshSettings"], SSH),
        "hysteria" | "tor" | "tailcat" | "custom" => extra::decode(&mut draft, protocol, base),
        _ => {}
    }
    draft
}

/// Only modeled fields are returned. Null removes a modeled value; invisible
/// blocks that would otherwise affect a different mode are removed as a unit.
pub(super) fn encode(protocol: &str, draft: &Object, base: &Value) -> CodecResult<Object> {
    validate_numbers(protocol, draft)?;
    let mut result = Object::new();
    match protocol {
        "vless" | "vmess" | "trojan" => {
            result.extend(write(draft, stream_fields(protocol)));
            result.extend(write(draft, TRANSPORT));
            tls::encode_transport(&mut result, draft, base);
            tls::encode_mux(&mut result, draft, base);
            let security =
                text(draft.get("sec")).unwrap_or(if protocol == "trojan" { "tls" } else { "none" });
            let active = matches!(security, "tls" | "reality");
            tls::encode_tls(&mut result, draft, base, active, TlsForm::Stream)?;
            if protocol == "vless" {
                tls::encode_reality(&mut result, draft, base);
            }
        }
        "shadowsocks" => {
            tls::encode_mux(&mut result, draft, base);
            let mut ss = write(draft, SHADOWSOCKS);
            for key in ["method", "password"] {
                if ss.get(key).is_none_or(Value::is_null) {
                    ss.insert(key.into(), json!(""));
                }
            }
            block(&mut result, base, "shadowsocksSettings", ss);
            let old = &base["shadowTlsSettings"];
            let valid_secret = credential(draft.get("stlsPwd")).is_some_and(|secret| {
                !secret.trim().is_empty() || old["password"].as_str() == Some(secret)
            });
            if checked(draft.get("stls")) && valid_secret && text(draft.get("stlsSni")).is_some() {
                let mut settings = write(draft, SHADOW_TLS);
                tls::patch_utls(&mut settings, draft, "stlsFp", old);
                block(&mut result, base, "shadowTlsSettings", settings);
            } else {
                clear(&mut result, base, "shadowTlsSettings");
            }
        }
        "hysteria2" => {
            result.extend(write(draft, PASSWORD));
            let mut hy = write(draft, HYSTERIA2);
            if let Some(obfs) = text(draft.get("obfs")) {
                let mut options = write(draft, OBFS);
                if obfs != "gecko" {
                    options.insert("minPacketSize".into(), Value::Null);
                    options.insert("maxPacketSize".into(), Value::Null);
                }
                block(&mut hy, &base["hysteria2Settings"], "obfs", options);
            } else {
                clear(&mut hy, &base["hysteria2Settings"], "obfs");
            }
            block(&mut result, base, "hysteria2Settings", hy);
            tls::encode_tls(&mut result, draft, base, true, TlsForm::Quic)?;
        }
        "tuic" => {
            result.extend(write(draft, UUID));
            result.extend(write(draft, PASSWORD));
            block(&mut result, base, "tuicSettings", write(draft, TUIC));
            tls::encode_tls(&mut result, draft, base, true, TlsForm::Quic)?;
        }
        "socks" => result.extend(write(draft, LOGIN)),
        "http" => {
            result.extend(write(draft, LOGIN));
            let active = checked(draft.get("tls"));
            result.insert(
                "security".into(),
                json!(if active { "tls" } else { "none" }),
            );
            tls::encode_tls(&mut result, draft, base, active, TlsForm::Http)?;
        }
        "naive" => {
            result.extend(write(draft, LOGIN));
            block(&mut result, base, "naiveSettings", write(draft, NAIVE));
            tls::encode_naive(&mut result, draft, base);
        }
        "anytls" => {
            result.extend(write(draft, PASSWORD));
            result.insert(
                "security".into(),
                json!(any_tls_security(draft.get("sec").unwrap_or(&Value::Null))),
            );
            block(&mut result, base, "anyTlsSettings", write(draft, ANY_TLS));
            tls::encode_tls(&mut result, draft, base, true, TlsForm::Stream)?;
            tls::encode_reality(&mut result, draft, base);
        }
        "snell" => {
            result.extend(write(draft, PASSWORD));
            let version = if text(draft.get("version")) == Some("6")
                || draft.get("version").and_then(Value::as_u64) == Some(6)
            {
                6
            } else {
                4
            };
            let mut snell = write(draft, SNELL);
            snell.insert("version".into(), json!(version));
            if version == 4 {
                snell.insert("mode".into(), Value::Null);
            } else {
                snell.insert("obfsMode".into(), Value::Null);
            }
            if version != 4 || !matches!(text(draft.get("obfsMode")), Some("http" | "tls")) {
                snell.insert("obfsHost".into(), Value::Null);
            }
            block(&mut result, base, "snellSettings", snell);
        }
        "ssh" => block(&mut result, base, "sshSettings", write(draft, SSH)),
        "hysteria" | "tor" | "tailcat" | "custom" => {
            extra::encode(&mut result, protocol, draft, base)?
        }
        _ => return Err("common.saveFailed"),
    }
    prune_noop(&mut result, base);
    Ok(result)
}

fn stream_fields(protocol: &str) -> &'static [Field] {
    match protocol {
        "vless" => VLESS,
        "vmess" => VMESS,
        _ => PASSWORD,
    }
}

fn any_tls_security(value: &Value) -> &'static str {
    if choice(value).as_deref() == Some("reality") {
        "reality"
    } else {
        "tls"
    }
}

fn read(draft: &mut Object, base: &Value, fields: &[Field]) {
    for &(control, key, kind) in fields {
        let value = &base[key];
        let saved = match kind {
            Choice => choice(value).map(Value::String),
            Text | Secret => value.as_str().map(|value| json!(value)),
            Num => value.as_number().cloned().map(Value::Number),
            On => value.as_bool().map(|value| json!(value)),
            List => match value {
                Value::String(value) => Some(json!(value)),
                Value::Array(values) => Some(json!(values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","))),
                _ => None,
            },
        };
        if let Some(value) = saved {
            draft.insert(control.into(), value);
        }
    }
}

fn write(draft: &Object, fields: &[Field]) -> Object {
    fields
        .iter()
        .filter_map(|&(control, key, kind)| {
            let value = draft.get(control)?;
            let encoded = match kind {
                Text => text(Some(value)).map(|s| json!(s)),
                Choice => choice(value).map(Value::String),
                Secret => credential(Some(value)).map(|s| json!(s)),
                On => checked(Some(value)).then_some(Value::Bool(true)),
                Num => number(Some(value)).map(Value::Number),
                List => list(Some(value)).map(|values| json!(values)),
            };
            Some((key.to_owned(), encoded.unwrap_or(Value::Null)))
        })
        .collect()
}

fn choice(value: &Value) -> Option<String> {
    text(Some(value)).map(str::to_ascii_lowercase)
}

fn text(value: Option<&Value>) -> Option<&str> {
    value?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn credential(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|s| !s.is_empty())
}

fn checked(value: Option<&Value>) -> bool {
    value.is_some_and(|value| {
        value.as_bool() == Some(true) || matches!(value.as_str(), Some("true" | "1"))
    })
}

fn number(value: Option<&Value>) -> Option<Number> {
    let value = value?;
    if value.as_u64().is_some() || value.as_i64().is_some() {
        return value.as_number().cloned();
    }
    let raw = value.as_str().map(str::trim);
    if let Some(number) = raw.and_then(|raw| raw.parse::<i64>().ok()) {
        return Some(Number::from(number));
    }
    if let Some(number) = raw.and_then(|raw| raw.parse::<u64>().ok()) {
        return Some(Number::from(number));
    }
    let float = value.as_f64().or_else(|| raw?.parse::<f64>().ok())?;
    if float.fract() == 0.0 && float.abs() < (1_u64 << 53) as f64 {
        return Some(Number::from(float as i64));
    }
    Number::from_f64(float)
}

fn validate_numbers(protocol: &str, draft: &Object) -> CodecResult<()> {
    let groups: &[&[&str]] = match protocol {
        "vless" | "vmess" | "trojan" => &[&["aid"], &["muxMax", "muxMin"], &["wsMaxEarlyData"]],
        "shadowsocks" => &[&["muxMax", "muxMin"], &["stlsPort"]],
        "hysteria" | "hysteria2" => &[&["up", "down"], &["obfsMin", "obfsMax"]],
        "anytls" => &[&["minIdle"]],
        "tailcat" => &[&["derpRegion"]],
        _ => &[],
    };
    for key in groups.iter().flat_map(|fields| fields.iter().copied()) {
        let active = match key {
            "aid" => protocol == "vmess",
            "muxMax" | "muxMin" => {
                checked(draft.get("mux"))
                    && text(draft.get("flow")).is_none_or(|flow| !flow.contains("vision"))
            }
            "wsMaxEarlyData" => text(draft.get("net")) == Some("ws"),
            "stlsPort" => checked(draft.get("stls")),
            "obfsMin" | "obfsMax" => {
                protocol == "hysteria2" && text(draft.get("obfs")) == Some("gecko")
            }
            "derpRegion" => text(draft.get("derpMode")) != Some("servers"),
            _ => true,
        };
        if active
            && draft.get(key).is_some_and(|value| {
                !value.is_null()
                    && !value.as_str().is_some_and(|text| text.trim().is_empty())
                    && number(Some(value)).is_none()
            })
        {
            return Err("common.saveFailed");
        }
    }
    Ok(())
}

fn list(value: Option<&Value>) -> Option<Vec<&str>> {
    let values: Vec<_> = text(value)?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    (!values.is_empty()).then_some(values)
}

fn default(draft: &mut Object, field: &str, fallback: &str) {
    draft
        .entry(field.to_owned())
        .or_insert_with(|| json!(fallback));
}

fn clear(out: &mut Object, base: &Value, key: &str) {
    if base.get(key).is_some() {
        out.insert(key.into(), Value::Null);
    }
}

/// Resource settings have their own fields. Delete an empty settings object
/// without dropping any existing, unmodeled siblings.
fn block(out: &mut Object, base: &Value, key: &str, mut patch: Object) {
    prune_noop(&mut patch, &base[key]);
    if patch.is_empty() {
        return;
    }
    let retained = base[key].as_object().is_some_and(|original| {
        original
            .keys()
            .any(|field| patch.get(field).is_none_or(|value| !value.is_null()))
    });
    if retained || patch.values().any(|value| !value.is_null()) {
        out.insert(key.into(), Value::Object(patch));
    } else {
        clear(out, base, key);
    }
}

fn prune_noop(patch: &mut Object, base: &Value) {
    patch.retain(|key, value| {
        let prior = base.get(key.as_str());
        if value.is_null() {
            prior.is_some()
        } else {
            prior != Some(value)
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_and_transport_edits_keep_unmodeled_data_and_opaque_passwords() {
        let base = json!({
            "security": "TLS",
            "network": "WS",
            "password": " saved password ",
            "tlsSettings": {"utlsMode":"default","fingerprint":"CHROME","recordFragment":true},
            "wsSettings": {"path":"/ws","headers":{"Host":"proxy.test","X-Other":"keep"},"maxEarlyData":64}
        });
        let mut draft = decode("trojan", &base);
        assert_eq!(draft["fp"], "@default");
        assert_eq!(draft["pwd"], " saved password ");
        draft.insert("wsHost".into(), json!(""));
        draft.insert("wsMaxEarlyData".into(), json!("128"));
        let patch = encode("trojan", &draft, &base).unwrap();
        assert_eq!(patch["tlsSettings"], json!({"fingerprint":"chrome"}));
        assert_eq!(
            patch["wsSettings"],
            json!({"headers":{"Host":null},"maxEarlyData":128})
        );
        assert!(!patch.contains_key("password"));

        draft.insert("sec".into(), json!("none"));
        draft.insert("net".into(), json!("tcp"));
        let patch = encode("trojan", &draft, &base).unwrap();
        assert_eq!(patch["tlsSettings"], Value::Null);
        assert_eq!(patch["wsSettings"], Value::Null);
    }

    #[test]
    fn reality_clears_hidden_pins_without_allowing_bad_visible_pins() {
        let base = json!({"security":"reality","tlsSettings":{"certificateSha256":"bad"}});
        let mut draft = decode("vless", &base);
        let patch = encode("vless", &draft, &base).unwrap();
        assert_eq!(patch["tlsSettings"], Value::Null);
        draft.insert("sec".into(), json!("tls"));
        assert_eq!(
            encode("vless", &draft, &base),
            Err("node.codecError.certPinInvalid")
        );
    }

    #[test]
    fn tor_quotes_and_bag_removal_follow_the_existing_form() {
        let base = json!({"torSettings":{
            "extraArgs":["--flag", "two words", "literal'quote", ""],
            "torrc":{"ControlPort":"0"},
            "embedded_unsupported":{"kept":true,"removed":true}
        }});
        let mut draft = decode("tor", &base);
        assert_eq!(encode("tor", &draft, &base).unwrap(), Object::new());
        draft.insert(
            "extraJson".into(),
            json!("{\"embedded_unsupported\":{\"kept\":true}}"),
        );
        assert_eq!(
            encode("tor", &draft, &base).unwrap()["torSettings"]["embedded_unsupported"]["removed"],
            Value::Null
        );
        draft.insert("torArgs".into(), json!("'unfinished"));
        assert_eq!(
            encode("tor", &draft, &base),
            Err("node.codecError.torArgsInvalid")
        );
    }

    #[test]
    fn custom_document_returns_an_exact_object_to_the_writer() {
        let base = json!({"customSettings":{"outbound":{"type":"socks","server":"old.test"}}});
        let draft = json!({"outbound":"{\"type\":\"test\",\"literal\":null}"});
        let patch = encode("custom", draft.as_object().unwrap(), &base).unwrap();
        assert_eq!(
            patch["customSettings"]["outbound"],
            json!({"type":"test","literal":null})
        );
    }
}
