use super::*;
use serde_json::json;

fn edit(protocol: &str, base: &Value, form: Value) -> Result<Value, Error> {
    let mut draft = decode(protocol, base);
    draft.extend(object(&form));
    let mut result = object(base);
    merge(&mut result, encode(protocol, &draft, base)?);
    Ok(Value::Object(result))
}

fn openconnect() -> Value {
    json!({
        "name": "display name",
        "address": "vpn.example.invalid", "port": 4443,
        "openconnectSettings": {
            "server": "https://vpn.example.invalid:4443/login?team=one",
            "username": "example", "password": "  synthetic  ",
            "flavor": "gp", "token": {"type": "example", "unmodeled": true},
            "system": true, "SYSTEM_INTERFACE_NAME": "retired",
            "vendor": {"used": true, "retained": true}
        }
    })
}

#[test]
fn openconnect_preserves_url_credentials_and_nested_options_without_reviving_system() {
    let mut base = openconnect();
    base["address"] = json!("2001:db8::1");
    base["port"] = json!(8443);
    let draft = decode("openconnect", &base);
    assert!(draft.get("sysIface").is_none());
    assert!(!draft["extraJson"]
        .as_str()
        .unwrap()
        .contains("SYSTEM_INTERFACE_NAME"));
    let saved = edit(
        "openconnect",
        &base,
        json!({
            "meshRoutes": "10.10.0.0/16\n 2001:db8:1::/48 ",
            "mtu": "1400",
            "extraJson": r#"{"token":{"type":"updated"},"vendor":{"used":false},"system":true}"#
        }),
    )
    .unwrap();
    assert_eq!(saved["name"], "display name");
    let settings = &saved["openconnectSettings"];
    assert_eq!(
        settings["server"],
        "https://[2001:db8::1]:8443/login?team=one"
    );
    assert_eq!(settings["password"], "  synthetic  ");
    assert_eq!(
        settings["token"],
        json!({"type":"updated","unmodeled":true})
    );
    assert_eq!(settings["vendor"], json!({"used":false,"retained":true}));
    assert_eq!(settings["mtu"], 1400);
    assert!(settings.get("system").is_none());
    assert!(settings.get("SYSTEM_INTERFACE_NAME").is_none());
    assert!(settings.get("meshRoutes").is_none());
    assert_eq!(
        saved["meshRoutes"],
        json!(["10.10.0.0/16", "2001:db8:1::/48"])
    );
}

#[test]
fn openconnect_validates_required_and_preserves_explicit_url_ports() {
    let mut base = openconnect();
    base["port"] = json!(80);
    base["openconnectSettings"]["server"] = json!("http://vpn.example.invalid:80/auth");
    assert_eq!(
        edit("openconnect", &base, json!({})).unwrap()["openconnectSettings"]["server"],
        "http://vpn.example.invalid:80/auth"
    );
    assert_eq!(
        edit("openconnect", &base, json!({"pwd":" "})),
        Err(REQUIRED)
    );
    for text in ["[1]", "null", "42", "bad"] {
        assert_eq!(
            edit("openconnect", &base, json!({"extraJson":text})),
            Err(EXTRA_JSON)
        );
    }
}

fn openvpn() -> Value {
    json!({
        "address": "vpn.example.invalid", "port": 1194,
        "openvpnClientSettings": {
            "username": "synthetic", "password": "dummy",
            "tls": {"certificate":["sample CA"],"server_name":"old.example.invalid"},
            "data_ciphers": "AES-256-GCM", "system_interface": true
        }
    })
}

#[test]
fn openvpn_separates_tls_extras_and_preserves_cipher_shapes_and_redirect_off() {
    let base = openvpn();
    let saved = edit(
        "openvpn-client",
        &base,
        json!({
            "redirectGw": false,
            "extraJson": r#"{"route_no_pull":true,"server":"ignored.invalid"}"#,
            "ovpnTlsExtraJson": r#"{"server_name":"new.example.invalid","certificate":["ignored"]}"#
        }),
    )
    .unwrap();
    let settings = &saved["openvpnClientSettings"];
    assert_eq!(settings["server"], "vpn.example.invalid");
    assert_eq!(settings["server_port"], 1194);
    assert_eq!(settings["route_no_pull"], true);
    assert_eq!(settings["redirect_gateway"], false);
    assert_eq!(settings["data_ciphers"], "AES-256-GCM");
    assert_eq!(
        settings["tls"],
        json!({"server_name": "new.example.invalid", "certificate": ["sample CA"]})
    );
    assert!(settings.get("system_interface").is_none());
    assert_eq!(
        edit("openvpn-client", &base, json!({"cipher":"AES-128-CBC"})),
        Err(CIPHER_TLS)
    );
    assert_eq!(
        edit(
            "openvpn-client",
            &base,
            json!({"extraJson":r#"{"data_ciphers":["AES-128-GCM"]}"#})
        ),
        Err(CIPHER_CONFLICT)
    );
    assert_eq!(
        edit(
            "openvpn-client",
            &base,
            json!({"extraJson":r#"{"data_ciphers_fallback":["invalid"]}"#})
        ),
        Err(CIPHER_VALUE)
    );
    assert_eq!(
        edit("openvpn-client", &base, json!({"ovpnCa":""})),
        Err(REQUIRED)
    );
}

#[test]
fn openvpn_static_key_does_not_require_a_tls_block() {
    let base = json!({
        "address": "192.0.2.1", "port": 1194,
        "name":"original",
        "openvpnClientSettings": {
            "mode": "static_key", "address": ["192.0.2.2/32"], "static_key": ["synthetic"],
            "cipher": "AES-128-CBC", "auth": "SHA256"
        }
    });
    let saved = edit("openvpn-client", &base, json!({})).unwrap();
    let settings = &saved["openvpnClientSettings"];
    assert_eq!(settings["mode"], "static_key");
    assert_eq!(settings["cipher"], "AES-128-CBC");
    assert!(settings.get("tls").is_none());
}

#[test]
fn masque_preserves_listable_forms_and_rejects_invalid_addresses_and_pins() {
    let base = json!({
        "onDemand":true, "tlsSettings":{"serverName":"old.example.invalid","fragment":true},
        "masqueClientSettings":{
            "address":"192.0.2.2/32", "headers":{"X-Example":"abc"}, "version":2,
            "capsule_include_context_id":true,"disable_version_fallback":false
        }
    });
    assert_eq!(
        encode("masque-client", &decode("masque-client", &base), &base).unwrap(),
        Fields::new()
    );
    let saved = edit(
        "masque-client",
        &base,
        json!({
            "masqueAddress": "2001:db8::1/128\n192.0.2.2/32", "version": "3",
            "headers": "X-Example: a\nX-Example: b",
            "masqueOmitContextId": true, "masqueDisableVersionFallback": true, "sni": ""
        }),
    )
    .unwrap();
    let option = &saved["masqueClientSettings"];
    assert_eq!(
        option["address"],
        json!(["2001:db8::1/128", "192.0.2.2/32"])
    );
    assert_eq!(option["headers"], json!({"X-Example":["a","b"]}));
    assert_eq!(option["version"], 3);
    assert_eq!(option["capsule_include_context_id"], false);
    assert_eq!(option["disable_version_fallback"], true);
    assert_eq!(saved["tlsSettings"], json!({"fragment":true}));
    assert_eq!(saved["onDemand"], true);
    for address in ["192.0.2.2", "192.0.2.2/032", "2001:db8::1/129"] {
        assert_eq!(
            edit("masque-client", &base, json!({"masqueAddress":address})),
            Err(MASQUE_ADDRESS)
        );
    }
    assert_eq!(
        edit("masque-client", &base, json!({"certSha256":"invalid"})),
        Err(PIN)
    );
}

#[test]
fn ikev2_switches_modes_and_transport_without_reviving_stale_material() {
    let base = json!({
        "address":"vpn.example.invalid","port":500,"username":"legacy","password":"legacy",
        "onDemand":true,
        "ikev2ClientSettings":{
            "pre_shared_key":"  synthetic  ","nat_traversal_port":4500,
            "tcp_fallback":true,"tcp_fallback_port":4443,"system":true
        }
    });
    let protocol = "ikev2-client";
    assert_eq!(decode(protocol, &base)["ikePsk"], "  synthetic  ");
    let saved = edit(
        protocol,
        &base,
        json!({
            "ikeAuth":"eapTls","ikeEapCertPath":"example.pem","ikeEapKey":"example key",
            "ikeEapServerName":"vpn.example.invalid","ikeTransport":"tcp","onDemand":false,
            "extraJson":r#"{"eap_tls":{"certificate_path":"ca.pem"}}"#
        }),
    )
    .unwrap();
    assert!(saved.get("username").is_none());
    assert!(saved.get("password").is_none());
    assert!(saved.get("onDemand").is_none());
    let settings = &saved["ikev2ClientSettings"];
    assert_eq!(
        settings,
        &json!({
            "transport":"tcp","eap_tls":{
                "client_certificate_path":"example.pem","client_key":["example key"],
                "server_name":"vpn.example.invalid","certificate_path":"ca.pem"
            }
        })
    );
    assert_eq!(
        edit(protocol, &base, json!({"ikeNatPort":"65536"})),
        Err("node.codecError.ikev2PortInvalid")
    );
    assert_eq!(
        edit(
            protocol,
            &base,
            json!({
                "ikeAuth":"cert","ikeClientCertPath":"example.pem","ikeClientCert":"conflict","ikeClientKeyPath":"example.key"
            })
        ),
        Err("node.codecError.ikev2AuthRequired")
    );
    let eap = edit(
        protocol,
        &base,
        json!({
            "ikeAuth":"password","user":"  example  ","pwd":"  opaque  ",
        }),
    )
    .unwrap();
    assert_eq!(eap["ikev2ClientSettings"]["username"], "  example  ");
    assert_eq!(eap["ikev2ClientSettings"]["password"], "  opaque  ");
}
