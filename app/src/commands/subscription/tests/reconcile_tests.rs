use super::super::*;
use polaris_config_engine::user_config::server_config::ServerConfig;

#[test]
fn tailscale_source_identity_preserves_local_authorization_only_on_exact_control_match() {
    let old = json!({
        "id":"old-state-id", "name":"Locally renamed", "protocol":"tailscale",
        "subscriptionId":"sub", "providerName":"provider-a", "createdAt":"before",
        "tailscaleSettings":{
            "sourceTag":"source-tag", "controlUrl":"https://head.example.com/",
            "authKey":"tskey-local-secret", "sshServer":true,
            "advertiseRoutes":["10.40.0.0/16"], "advertiseTags":["tag:router"],
            "allowInternet":false, "alwaysRouteSubnets":false, "routes":["10.50.0.0/16"],
            "reverseMesh":true, "resolveByName":true, "acceptDefaultResolvers":false,
            "listenPort":12345, "relayServerPort":23456
        },
        "meshInboundPolicy":{"mode":"block"}
    });
    let incoming = |control: &str, id: &str| -> ServerConfig {
        serde_json::from_value(json!({
            "id":id, "name":"source-tag", "protocol":"tailscale", "subscriptionId":"sub",
            "providerName":"provider-a", "tailscaleSettings":{
                "sourceTag":"source-tag", "controlUrl":control, "exitNode":"remote-peer",
                "hostname":"remote-host", "ephemeral":true
            }
        }))
        .unwrap()
    };
    let mut cfg = json!({"servers":[old], "selectedServerId":"__direct__"});
    let matching = incoming("https://head.example.com", "new-generated");
    let typed = polaris_net_stack::subscription::server_fingerprint(&matching);
    assert_eq!(
        typed,
        node_fingerprint(&cfg["servers"][0]),
        "typed/JSON canonical URL and sourceTag identity"
    );
    reconcile_subscription_servers(&mut cfg, "sub", vec![matching], false, &[]);
    let matched = &cfg["servers"][0];
    assert_eq!(
        matched["id"], "old-state-id",
        "local display rename must not churn account state"
    );
    assert_eq!(
        matched["tailscaleSettings"]["authKey"],
        "tskey-local-secret"
    );
    assert!(matched["tailscaleSettings"].get("reverseMesh").is_none());
    assert_eq!(
        matched["tailscaleSettings"]["advertiseTags"],
        json!(["tag:router"])
    );
    assert_eq!(matched["tailscaleSettings"]["alwaysRouteSubnets"], false);
    assert_eq!(
        matched["tailscaleSettings"]["routes"],
        json!(["10.50.0.0/16"])
    );
    assert_eq!(matched["tailscaleSettings"]["exitNode"], "remote-peer");
    assert_eq!(matched["tailscaleSettings"]["hostname"], "remote-host");
    assert_eq!(matched["meshInboundPolicy"]["mode"], "block");

    reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![incoming("https://other.example.com", "new-control-id")],
        false,
        &[],
    );
    let changed = &cfg["servers"][0];
    assert_eq!(changed["id"], "new-control-id");
    assert!(changed["tailscaleSettings"].get("authKey").is_none());
    assert!(changed.get("meshInboundPolicy").is_none());
    assert!(changed["tailscaleSettings"].get("reverseMesh").is_none());
    assert_eq!(
        changed["tailscaleSettings"]["controlUrl"],
        "https://other.example.com"
    );
}

#[test]
fn subscription_wireguard_source_survives_local_address_port_edits() {
    use crate::commands::server::mesh_native::{merge, MeshProtocol};

    let source = json!({
        "id": "wg", "name": "Original", "protocol": "wireguard",
        "address": "peer.test", "port": 51820,
        "subscriptionId": "sub", "providerName": "peer-list",
        "wireguardSettings": {
            "privateKey": "fixture-private", "peerPublicKey": "fixture-peer",
            "preSharedKey": "fixture-original-psk",
            "localAddress": ["10.1.0.2/32"], "mtu": 1400, "workers": 2,
        },
    });
    let edited = merge(
        MeshProtocol::WireGuard,
        Some(&source),
        json!({"address": "local-peer.test", "port": 51821, "name": "Local name"})
            .as_object()
            .unwrap()
            .clone(),
        json!({"mtu": 1380, "allowedIPs": ["192.0.2.0/24"]})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    let saved = polaris_store::sanitize_config(
        &json!({"selectedServerId": "wg", "servers": [edited]}).to_string(),
    )
    .unwrap();
    let mut cfg = saved;
    let mut incoming = source;
    incoming["id"] = json!("imported");
    incoming["name"] = json!("Provider rename");
    incoming["wireguardSettings"]["workers"] = json!(4);
    for psk in ["fixture-original-psk", "fixture-rotated-psk"] {
        incoming["wireguardSettings"]["preSharedKey"] = json!(psk);
        let (added, deleted) = {
            let outcome = reconcile_subscription_servers(
                &mut cfg,
                "sub",
                vec![serde_json::from_value(incoming.clone()).unwrap()],
                false,
                &[],
            );
            (outcome.added, outcome.deleted)
        };
        assert_eq!((added, deleted), (0, 0));
        let row = &cfg["servers"][0];
        assert_eq!(cfg["selectedServerId"], "wg");
        assert_eq!(row["id"], "wg");
        assert_eq!(row["address"], "local-peer.test");
        assert_eq!(row["port"], 51821);
        assert_eq!(row["name"], "Local name");
        assert_eq!(row["wireguardSettings"]["mtu"], 1380);
        assert_eq!(
            row["wireguardSettings"]["allowedIPs"],
            json!(["192.0.2.0/24"])
        );
        assert_eq!(row["wireguardSettings"]["workers"], 4);
        assert_eq!(row["wireguardSettings"]["preSharedKey"], psk);
        let source_settings = row["subscriptionMeshSource"]["settings"]
            .as_object()
            .unwrap();
        assert!(source_settings.get("privateKey").is_none());
        assert!(source_settings.get("preSharedKey").is_none());
    }

    // A replacement with the same display label and source address is still
    // independent when either the provider or the peer credentials differ.
    for replaced in [
        {
            let mut new = incoming.clone();
            new["providerName"] = json!("other-provider");
            new
        },
        {
            let mut new = incoming.clone();
            new["wireguardSettings"]["privateKey"] = json!("different-client");
            new
        },
    ] {
        let mut replacement = cfg.clone();
        reconcile_subscription_servers(
            &mut replacement,
            "sub",
            vec![serde_json::from_value(replaced).unwrap()],
            false,
            &[],
        );
        let row = &replacement["servers"][0];
        assert_eq!(row["id"], "imported");
        assert_eq!(row["address"], "peer.test");
        assert_eq!(row["port"], 51820);
        assert_eq!(row["name"], "Provider rename");
        assert_eq!(row["wireguardSettings"]["mtu"], 1400);
        assert!(row.get("subscriptionMeshSource").is_none());
    }

    // A rotated PSK uses the singleton compatibility path only. An exact variant
    // wins independently, and the changed variant cannot inherit an ambiguous ID.
    let mut old_variant = incoming.clone();
    old_variant["id"] = json!("parallel");
    old_variant["wireguardSettings"]["preSharedKey"] = json!("fixture-parallel-psk");
    cfg["servers"]
        .as_array_mut()
        .unwrap()
        .push(old_variant.clone());
    incoming["wireguardSettings"]["preSharedKey"] = json!("fixture-third-psk");
    old_variant["id"] = json!("new-parallel");
    reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![
            serde_json::from_value(incoming).unwrap(),
            serde_json::from_value(old_variant).unwrap(),
        ],
        false,
        &[],
    );
    let rows = cfg["servers"].as_array().unwrap();
    assert_eq!(rows[0]["id"], "imported");
    assert!(rows[0].get("subscriptionMeshSource").is_none());
    assert_eq!(rows[1]["id"], "parallel");
}

#[test]
fn subscription_tailscale_source_keeps_explicit_overrides_including_clear() {
    use crate::commands::server::mesh_native::{merge, MeshProtocol};

    let source = json!({
        "id":"ts", "name":"Source label", "protocol":"tailscale", "subscriptionId":"sub",
        "detour":"local-hop",
        "tailscaleSettings": {
            "sourceTag":"source-tag", "controlUrl":"https://control.test",
            "exitNode":"100.64.0.1", "acceptRoutes":false, "hostname":"source-host",
        }
    });
    let edited = merge(
        MeshProtocol::Tailscale,
        Some(&source),
        json!({"name": "Local name", "onDemand": true, "detour": null})
            .as_object()
            .unwrap()
            .clone(),
        json!({
            "exitNode": null, "acceptRoutes": true, "exitNodeAllowLanAccess": true,
            "routes": ["10.30.0.0/16"], "resolveByName": true,
            "acceptDefaultResolvers": false, "advertiseRoutes": ["10.40.0.0/16"],
        })
        .as_object()
        .unwrap()
        .clone(),
    )
    .unwrap();
    for key in [
        "routes",
        "resolveByName",
        "acceptDefaultResolvers",
        "advertiseRoutes",
    ] {
        assert!(edited["subscriptionMeshSource"]["settings"]
            .get(key)
            .is_none());
    }
    let original = json!({"servers": [edited], "selectedServerId":"ts"});
    let mut cfg = original.clone();
    let mut incoming = source;
    incoming["id"] = json!("fresh");
    incoming["detour"] = json!("other-hop");
    incoming["tailscaleSettings"]["exitNode"] = json!("100.64.0.2");
    incoming["tailscaleSettings"]["hostname"] = json!("new-host");
    reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![serde_json::from_value(incoming.clone()).unwrap()],
        false,
        &[],
    );
    let row = &cfg["servers"][0];
    assert_eq!(row["id"], "ts");
    assert_eq!(row["name"], "Local name");
    assert_eq!(row["onDemand"], true);
    assert!(row.get("detour").is_none());
    assert!(row["tailscaleSettings"].get("exitNode").is_none());
    assert_eq!(row["tailscaleSettings"]["acceptRoutes"], true);
    assert_eq!(row["tailscaleSettings"]["exitNodeAllowLanAccess"], true);
    assert_eq!(row["tailscaleSettings"]["hostname"], "new-host");
    assert_eq!(row["tailscaleSettings"]["routes"], json!(["10.30.0.0/16"]));
    assert_eq!(
        row["tailscaleSettings"]["advertiseRoutes"],
        json!(["10.40.0.0/16"])
    );
    assert_eq!(row["tailscaleSettings"]["resolveByName"], true);
    assert_eq!(row["tailscaleSettings"]["acceptDefaultResolvers"], false);

    // This provider update changes only the source below a local override. Its
    // fresh value can be restored later, but the Core-facing counts and order stay put.
    let other = json!({"id":"other", "protocol":"socks", "name":"Other", "address":"other.test", "port":1080});
    cfg["servers"].as_array_mut().unwrap().push(other.clone());
    incoming["tailscaleSettings"]["exitNode"] = json!("100.64.0.3");
    let result = reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![serde_json::from_value(incoming.clone()).unwrap()],
        true,
        &[],
    );
    assert_eq!((result.added, result.updated, result.deleted), (0, 0, 0));
    assert_eq!(cfg["servers"][0]["id"], "ts");
    assert_eq!(cfg["servers"][1], other);
    assert_eq!(cfg["selectedServerId"], "ts");
    assert_eq!(
        cfg["servers"][0]["subscriptionMeshSource"]["settings"]["exitNode"],
        "100.64.0.3"
    );
    assert!(cfg["servers"][0]["tailscaleSettings"]
        .get("exitNode")
        .is_none());

    let reset = merge(
        MeshProtocol::Tailscale,
        Some(&cfg["servers"][0]),
        Default::default(),
        json!({"exitNode":"100.64.0.3", "acceptRoutes":false, "routes":null})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    assert!(reset["subscriptionMeshSource"]["settings"]
        .get("exitNode")
        .is_none());
    assert!(reset["subscriptionMeshSource"]["settings"]
        .get("acceptRoutes")
        .is_none());
    cfg["servers"][0] = reset;
    incoming["tailscaleSettings"]["exitNode"] = json!("100.64.0.4");
    incoming["tailscaleSettings"]["acceptRoutes"] = json!(true);
    reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![serde_json::from_value(incoming.clone()).unwrap()],
        false,
        &[],
    );
    let refreshed = &cfg["servers"][1]["tailscaleSettings"];
    assert_eq!(refreshed["exitNode"], "100.64.0.4");
    assert_eq!(refreshed["acceptRoutes"], true);
    assert!(refreshed.get("routes").is_none());
    assert_eq!(refreshed["resolveByName"], true);

    let mut without_proof = original;
    without_proof["servers"][0]["tailscaleSettings"]
        .as_object_mut()
        .unwrap()
        .remove("sourceTag");
    without_proof["servers"][0]["name"] = incoming["name"].clone();
    reconcile_subscription_servers(
        &mut without_proof,
        "sub",
        vec![serde_json::from_value(incoming).unwrap()],
        false,
        &[],
    );
    let unmatched = &without_proof["servers"][0];
    assert_eq!(unmatched["id"], "fresh");
    assert_eq!(unmatched["tailscaleSettings"]["exitNode"], "100.64.0.4");
    assert!(unmatched.get("subscriptionMeshSource").is_none());
}

#[test]
fn refresh_cannot_remove_a_saved_mesh_override_detour() {
    use crate::commands::server::mesh_native::{merge, MeshProtocol};

    let ts = json!({
        "id":"ts", "name":"Tailnet", "protocol":"tailscale", "subscriptionId":"sub",
        "address":"", "port":0, "providerName":"primary",
        "tailscaleSettings":{"sourceTag":"tailnet"}
    });
    let prime = json!({
        "id": "front", "name": "Front", "protocol": "socks", "address": "front.test",
        "port": 1080, "subscriptionId":"sub", "providerName":"primary"
    });
    let local = merge(
        MeshProtocol::Tailscale,
        Some(&ts),
        json!({"detour": "front"}).as_object().unwrap().clone(),
        Default::default(),
    )
    .unwrap();
    let saved = json!({"servers":[prime, local], "selectedServerId":"ts"});
    let incoming = |node: &Value| {
        let mut fresh = node.clone();
        fresh["id"] = json!("imported-ts");
        serde_json::from_value::<ServerConfig>(fresh).unwrap()
    };
    for partial in [false, true] {
        let mut cfg = saved.clone();
        let outcome = reconcile_subscription_servers(
            &mut cfg,
            "sub",
            vec![incoming(&ts)],
            partial,
            &["other-provider".into()],
        );
        assert!(outcome.blocked_by_local_detour);
        assert_eq!((outcome.added, outcome.updated, outcome.deleted), (0, 0, 0));
        assert_eq!(
            cfg, saved,
            "validation runs before writing the refreshed nodes"
        );
    }

    // A failed provider retains its nodes. A valid retained target need not block.
    let mut cfg = saved.clone();
    let outcome = reconcile_subscription_servers(
        &mut cfg,
        "sub",
        vec![incoming(&ts)],
        true,
        &["primary".into()],
    );
    assert!(!outcome.blocked_by_local_detour);
    assert_eq!(cfg, saved);

    // An already missing target is not a deletion caused by this refresh.
    let mut missing = saved;
    missing["servers"][0]["id"] = json!("different-old-node");
    let outcome =
        reconcile_subscription_servers(&mut missing, "sub", vec![incoming(&ts)], false, &[]);
    assert!(!outcome.blocked_by_local_detour);
    assert_eq!(outcome.deleted, 1);
    assert_eq!(missing["servers"][0]["detour"], "front");

    let result = update_blocked_by_local_detour();
    assert_eq!(result["success"], false);
    assert_eq!(result["deletedServers"], 0);
    let mut event = json!({});
    copy_subscription_error_metadata(&result, &mut event);
    assert_eq!(event["code"], REFRESH_BLOCKED_BY_LOCAL_DETOUR);
}

#[test]
fn duplicate_old_tailscale_identity_never_selects_an_arbitrary_state_directory() {
    let old = |id: &str| {
        json!({"id":id,"name":"source","protocol":"tailscale",
        "subscriptionId":"sub","tailscaleSettings":{"sourceTag":"source","authKey":"old-secret"}})
    };
    let mut cfg = json!({"servers":[old("a"),old("b")],"selectedServerId":"__direct__"});
    let fresh: ServerConfig = serde_json::from_value(json!({"id":"fresh","name":"source",
        "protocol":"tailscale","subscriptionId":"sub",
        "tailscaleSettings":{"sourceTag":"source"}}))
    .unwrap();
    reconcile_subscription_servers(&mut cfg, "sub", vec![fresh], false, &[]);
    assert_eq!(cfg["servers"][0]["id"], "fresh");
    assert!(cfg["servers"][0]["tailscaleSettings"]
        .get("authKey")
        .is_none());
}

#[test]
fn local_tailscale_import_survives_real_config_store_save_load() {
    use polaris_store::{ConfigStore, StdFs};
    use std::path::PathBuf;
    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp = TempDir(
        std::env::temp_dir().join(format!("polaris-ts-import-{}-{suffix}", std::process::id())),
    );
    std::fs::create_dir_all(&temp.0).unwrap();
    let path = temp.0.join("config.json");
    let source = r#"{"endpoints":[
        {"type":"tailscale","tag":"source-a","control_url":"https://a.example.com",
         "auth_key":"tskey-local-a","state_directory":"/other/a"},
        {"type":"tailscale","tag":"source-b","control_url":"https://b.example.com",
         "auth_key":"tskey-local-b","taildrop_directory":"/other/b"}
    ]}"#;
    let mut seq = 0;
    let parsed = polaris_net_stack::subscription::parse_subscription(
        source,
        "",
        "now",
        &mut || {
            seq += 1;
            format!("ts-{seq}")
        },
        polaris_net_stack::singbox_import::ImportOrigin::LocalFile,
    );
    assert_eq!(parsed.servers.len(), 2, "{:?}", parsed.warnings);
    let mut config = polaris_store::default_config();
    config["servers"] = serde_json::to_value(&parsed.servers).unwrap();
    config["selectedServerId"] = json!("__direct__");
    ConfigStore::save(&StdFs, &path, &config, "abcdef012345").unwrap();
    let loaded = ConfigStore::load(&StdFs, &path);
    assert!(
        loaded.error.is_none() && loaded.loaded_from_disk,
        "{:?}",
        loaded.error
    );
    let nodes = loaded.config["servers"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_ne!(nodes[0]["id"], nodes[1]["id"]);
    assert_eq!(nodes[0]["tailscaleSettings"]["sourceTag"], "source-a");
    assert_eq!(nodes[1]["tailscaleSettings"]["sourceTag"], "source-b");
    assert_eq!(nodes[0]["tailscaleSettings"]["authKey"], "tskey-local-a");
    assert_eq!(nodes[1]["tailscaleSettings"]["authKey"], "tskey-local-b");
    let typed: Vec<ServerConfig> =
        serde_json::from_value(loaded.config["servers"].clone()).unwrap();
    let first = polaris_config_engine::builder::endpoints::build_tailscale_endpoint(
        &typed[0],
        "ts-a",
        "/managed/tailscale/ts-1",
        "linux",
        &polaris_config_engine::node_dns::resolver(),
        None,
    );
    let second = polaris_config_engine::builder::endpoints::build_tailscale_endpoint(
        &typed[1],
        "ts-b",
        "/managed/tailscale/ts-2",
        "linux",
        &polaris_config_engine::node_dns::resolver(),
        None,
    );
    assert_eq!(
        first.state_directory.as_deref(),
        Some("/managed/tailscale/ts-1")
    );
    assert_eq!(
        second.state_directory.as_deref(),
        Some("/managed/tailscale/ts-2")
    );
    assert_ne!(first.state_directory, second.state_directory);
}

#[test]
fn primary_fetch_retries_only_transient_transport_once() {
    use SubscriptionErrorKind as K;

    for kind in [K::Dns, K::Refused, K::Unknown] {
        assert_eq!(
            primary_fetch_retry_delay(kind, 0),
            Some(PRIMARY_FETCH_RETRY_DELAY),
            "{kind:?} 的首个失败应有一次短重试"
        );
        assert_eq!(
            primary_fetch_retry_delay(kind, 1),
            None,
            "{kind:?} 不得形成无界重试"
        );
    }

    for kind in [
        K::Timeout,
        K::Http,
        K::Ssrf,
        K::Scheme,
        K::TooLarge,
        K::Parse,
        K::Empty,
    ] {
        assert_eq!(
            primary_fetch_retry_delay(kind, 0),
            None,
            "{kind:?} 是长耗时或确定性错误，不应重试"
        );
    }
}

/// 造一个订阅节点（sub1 归属，固定 uuid = 指纹 cred）。
fn srv(name: &str, addr: &str, port: u16) -> ServerConfig {
    srv_uuid(name, addr, port, "11111111-1111-1111-1111-111111111111")
}

/// 造一个订阅节点（自定 uuid = 指纹 cred；同 uuid 同 host:port → 同指纹碰撞）。
fn srv_uuid(name: &str, addr: &str, port: u16, uuid: &str) -> ServerConfig {
    serde_json::from_value(json!({
        "id": format!("gen-{name}"),
        "name": name,
        "protocol": "vless",
        "address": addr,
        "port": port,
        "subscriptionId": "sub1",
        "uuid": uuid,
    }))
    .expect("ServerConfig 应可反序列化")
}

#[test]
fn subscription_cannot_grant_mesh_ingress_and_keeps_local_policy_on_match() {
    let mut cfg = json!({"servers": [{
        "id":"local-a", "name":"old", "protocol":"vless", "address":"a.com",
        "port":443, "subscriptionId":"sub1", "uuid":"11111111-1111-1111-1111-111111111111",
        "meshInboundPolicy":{"mode":"block"}
    }]});
    let mut matched = srv("new", "a.com", 443);
    matched.mesh_inbound_policy =
        Some(serde_json::from_value(json!({"mode":"allowlist","rules":[]})).unwrap());
    let mut added = srv("added", "b.com", 443);
    added.mesh_inbound_policy = matched.mesh_inbound_policy.clone();
    let outcome =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![matched, added], false, &[]);
    assert_eq!((outcome.added, outcome.updated), (1, 1));
    let servers = cfg["servers"].as_array().unwrap();
    assert_eq!(
        servers.iter().find(|s| s["name"] == "new").unwrap()["meshInboundPolicy"],
        json!({"mode":"block"}),
        "本地已设授权只由本地保留"
    );
    assert!(
        servers
            .iter()
            .find(|s| s["name"] == "added")
            .unwrap()
            .get("meshInboundPolicy")
            .is_none(),
        "订阅新增节点不得自带本机入站授权"
    );
}

#[test]
fn reconcile_adds_updates_deletes_and_preserves_id() {
    let mut cfg = json!({
        "selectedServerId": "id-A",
        "servers": [
            // A 同指纹（同 uuid），但 name 不同（"OLD-A" vs 新 "A"）→ 内容变 → updated，保留 id-A。
            {"id":"id-A","name":"OLD-A","protocol":"vless","address":"a.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"},
            {"id":"id-B","name":"B","protocol":"vless","address":"b.com","port":443,"subscriptionId":"sub1","uuid":"u-b"},
            {"id":"id-X","name":"X","protocol":"vless","address":"x.com","port":443,"subscriptionId":"other"}
        ]
    });
    // A 指纹命中（name 变 → updated，保留 id-A）；C 新增；B 消失 → 删除；X（他订阅）不动。
    let new = vec![srv("A", "a.com", 443), srv("C", "c.com", 443)];
    let out = reconcile_subscription_servers(&mut cfg, "sub1", new, false, &[]);
    assert_eq!(out.added, 1, "C 新增");
    assert_eq!(out.updated, 1, "A 内容变（name）→ updated");
    assert_eq!(out.deleted, 1, "B 消失 → 删除");
    let servers = cfg["servers"].as_array().unwrap();
    assert!(
        servers.iter().any(|s| s["id"] == "id-X"),
        "他订阅节点不得被动"
    );
    let a = servers.iter().find(|s| s["name"] == "A").unwrap();
    assert_eq!(a["id"], "id-A", "命中须保留稳定 id（选中不失效）");
    assert!(!servers.iter().any(|s| s["name"] == "B"), "B 应删除");
    assert_eq!(cfg["selectedServerId"], "id-A", "选中仍在 → 不动");
}

#[test]
fn reconcile_reselects_viable_fallback_when_selected_removed() {
    // 选中 id-B 被删；幸存的 C 是可承载全隧道的 vless → reselect 到 C（绝不裸 null / direct）。
    let mut cfg = json!({
        "selectedServerId": "id-B",
        "servers": [
            {"id":"id-B","name":"B","protocol":"vless","address":"b.com","port":443,"subscriptionId":"sub1","uuid":"u-b"}
        ]
    });
    let out =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![srv("C", "c.com", 443)], false, &[]);
    assert_eq!(out.deleted, 1);
    assert_eq!(out.added, 1);
    // 幸存 vless 可作兜底 → 选它逃死节点（非 null、非 direct）。
    assert_eq!(
        cfg["selectedServerId"],
        json!("gen-C"),
        "悬挂选中 → 幸存可用节点"
    );
}

#[test]
fn reconcile_no_change_when_identical() {
    let mut cfg = json!({
        "servers": [
            {"id":"id-A","name":"A","protocol":"vless","address":"a.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"}
        ]
    });
    let out =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![srv("A", "a.com", 443)], false, &[]);
    assert_eq!(
        (out.added, out.updated, out.deleted),
        (0, 0, 0),
        "内容一致 → unchanged（不误报 updated）"
    );
}

#[test]
fn reconcile_fingerprint_collision_keeps_both_with_distinct_ids() {
    // 两个**同指纹**（同 uuid 同 host:port，仅 name 异）现有订阅节点——真碰撞：FIFO 1:1 消费不丢 id。
    let mut cfg = json!({
        "servers": [
            {"id":"id-1","name":"HK-1","protocol":"vless","address":"cdn.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"},
            {"id":"id-2","name":"HK-2","protocol":"vless","address":"cdn.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"}
        ]
    });
    // 新集：两个同指纹节点（同 uuid 同 host:port）。
    let new = vec![
        srv_uuid(
            "HK-a",
            "cdn.com",
            443,
            "11111111-1111-1111-1111-111111111111",
        ),
        srv_uuid(
            "HK-b",
            "cdn.com",
            443,
            "11111111-1111-1111-1111-111111111111",
        ),
    ];
    let out = reconcile_subscription_servers(&mut cfg, "sub1", new, false, &[]);
    let servers = cfg["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2, "两个同指纹节点都保留（不因碰撞丢一个）");
    let ids: std::collections::HashSet<&str> =
        servers.iter().filter_map(|s| s["id"].as_str()).collect();
    assert_eq!(ids.len(), 2, "两个 id 各异（无重复 id）");
    assert!(
        ids.contains("id-1") && ids.contains("id-2"),
        "1:1 消费旧 id，不复用同一个"
    );
    assert_eq!((out.added, out.deleted), (0, 0), "两个都 1:1 命中，无增删");
}

#[test]
fn reconcile_collision_shrink_deletes_extra_and_reselects_dangling() {
    // 选中 id-2；新集只剩一个同指纹节点 → 一个旧节点被删（FIFO 先消费 id-1，id-2 剩余 → 删）。
    // 悬挂 id-2 按实际结果 id 集判 → reselect 到幸存 id-1（可用 vless）。
    let mut cfg = json!({
        "selectedServerId": "id-2",
        "servers": [
            {"id":"id-1","name":"HK-1","protocol":"vless","address":"cdn.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"},
            {"id":"id-2","name":"HK-2","protocol":"vless","address":"cdn.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"}
        ]
    });
    let new = vec![srv_uuid(
        "HK-x",
        "cdn.com",
        443,
        "11111111-1111-1111-1111-111111111111",
    )];
    let out = reconcile_subscription_servers(&mut cfg, "sub1", new, false, &[]);
    assert_eq!(out.deleted, 1, "一个同指纹节点被删");
    let servers = cfg["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1);
    assert!(
        !servers.iter().any(|s| s["id"] == "id-2"),
        "队尾未配对的 id-2 被删"
    );
    assert_eq!(
        cfg["selectedServerId"],
        json!("id-1"),
        "悬挂选中 → 幸存可用节点（非 null）"
    );
}

#[test]
fn reconcile_keeps_direct_sentinel_selection() {
    // 直连哨兵 __direct__ 不是节点 id，实际结果 id 集里恒不存在，但绝不能被误改。
    let mut cfg = json!({
        "selectedServerId": "__direct__",
        "servers": [
            {"id":"id-A","name":"A","protocol":"vless","address":"a.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"}
        ]
    });
    // 空集：删光本订阅节点（reconcile 是纯函数，生产侧另有 0 节点 merge-only 前置守卫）。
    reconcile_subscription_servers(&mut cfg, "sub1", vec![], false, &[]);
    assert_eq!(
        cfg["selectedServerId"],
        json!("__direct__"),
        "直连哨兵不得被改"
    );
}

#[test]
fn reconcile_merge_only_keeps_all_when_failed_provider_names_unknown() {
    // partial 但**失败 provider 名未知**（`failed_providers` 空）→ 退回整订阅级 merge-only：
    // 不删任何本订阅节点（防穿仓）。打断该兜底（→ 走删除分支）→ B 被删、deleted=1 → 断言转红。
    let mut cfg = json!({
        "selectedServerId": "id-B",
        "servers": [
            {"id":"id-A","name":"OLD-A","protocol":"vless","address":"a.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"},
            {"id":"id-B","name":"B","protocol":"vless","address":"b.com","port":443,"subscriptionId":"sub1","uuid":"u-b"}
        ]
    });
    // 新集只含 A（name 变 → updated）；B 缺席，但 merge_only → 保留 B、deleted=0。
    let out =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![srv("A", "a.com", 443)], true, &[]);
    assert_eq!(out.deleted, 0, "merge_only → 不删任何存量（含缺席的 B）");
    assert_eq!(out.updated, 1, "A 仍正常更新");
    let servers = cfg["servers"].as_array().unwrap();
    assert!(
        servers.iter().any(|s| s["id"] == "id-B"),
        "B 保留（provider 临时失败不误删）"
    );
    assert_eq!(
        cfg["selectedServerId"],
        json!("id-B"),
        "选中 B 存活 → 不悬挂"
    );
}

#[test]
fn partial_refresh_without_node_changes_preserves_order_and_active_selection() {
    let mut incoming = srv("A", "a.com", 443);
    incoming.provider_name = Some("success".into());
    let mut existing = serde_json::to_value(&incoming).unwrap();
    existing["id"] = json!("id-A");
    existing["updatedAt"] = json!("2026-08-20T00:00:00Z");
    let mut cfg = json!({
        "selectedServerId": "id-B",
        "servers": [
            existing,
            {"id":"manual","name":"Manual","protocol":"vless","address":"manual.com","port":443},
            {"id":"id-B","name":"B","protocol":"vless","address":"b.com","port":443,"subscriptionId":"sub1","providerName":"failed"}
        ]
    });
    let before = cfg.clone();

    let out =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![incoming], true, &["failed".into()]);

    assert_eq!((out.added, out.updated, out.deleted), (0, 0, 0));
    assert_eq!(cfg, before);
}

/// M1 · **provider 级精确 merge-back**（本批修复的核心，上游 `leftoverToKeep`）。
///
/// 场景：订阅有两个 provider，`P_fail` 拉取 503（transient）、`P_ok` 成功。两者名下各有一个节点
/// 在本次不再出现（= 「下架」）。正确处置**必须区分**：
/// - `P_fail` 名下的下架**不可信**（503 时我们根本没看到它的清单）→ 保留；
/// - `P_ok` 名下的下架是**真下架** → 删除，且计入 `deleted`。
///
/// 变异验证：把 `leftover_survives_partial` 的规则 3 去掉（改成恒 true = 旧的整订阅 merge-only）
/// → `id-ok` 滞留、`deleted` 变 0 → 两条断言同时转红。
#[test]
fn reconcile_partial_deletes_only_from_succeeded_providers() {
    let mut cfg = json!({
        "servers": [
            // 失败 provider 名下的下架节点 —— 必须保留。
            {"id":"id-fail","name":"F","protocol":"vless","address":"f.com","port":443,
             "subscriptionId":"sub1","uuid":"u-f","providerName":"P_fail"},
            // 成功 provider 名下的下架节点 —— 必须删除。
            {"id":"id-ok","name":"O","protocol":"vless","address":"o.com","port":443,
             "subscriptionId":"sub1","uuid":"u-o","providerName":"P_ok"},
            // 主正文内联节点（无 providerName）—— 无归属信息 → 保守保留。
            {"id":"id-inline","name":"I","protocol":"vless","address":"i.com","port":443,
             "subscriptionId":"sub1","uuid":"u-i"}
        ]
    });
    // 本次拉到的新集只含一个无关新节点 → 上面三个全落 leftover。
    let out = reconcile_subscription_servers(
        &mut cfg,
        "sub1",
        vec![srv("NEW", "n.com", 443)],
        true,
        &["P_fail".to_string()],
    );

    let servers = cfg["servers"].as_array().unwrap();
    let ids: std::collections::HashSet<&str> =
        servers.iter().filter_map(|s| s["id"].as_str()).collect();
    assert!(
        ids.contains("id-fail"),
        "失败 provider 名下的下架节点必须保留（503 时清单不可信）"
    );
    assert!(
        ids.contains("id-inline"),
        "无 providerName 的存量（内联/迁移前）无归属信息 → 保守保留"
    );
    assert!(
        !ids.contains("id-ok"),
        "成功 provider 名下的真下架节点必须删除（此前整订阅 merge-only 会让它无限滞留）"
    );
    assert_eq!(
        out.deleted, 1,
        "deleted 只计**实际**删掉的（此前 partial 恒 0 = 谎报无变化）"
    );
    assert_eq!(out.added, 1, "新节点正常入库");
}

/// M1 守卫：partial 下**选中节点**若落在成功 provider 名下且被真删 → 仍走 F14 reselect 兜底
/// （不得留悬空引用）。此前 partial 恒保留一切，选中永不悬挂，故这条路径此前不可达。
#[test]
fn reconcile_partial_reselects_when_selected_deleted_by_succeeded_provider() {
    let mut cfg = json!({
        "selectedServerId": "id-ok",
        "servers": [
            {"id":"id-ok","name":"O","protocol":"vless","address":"o.com","port":443,
             "subscriptionId":"sub1","uuid":"u-o","providerName":"P_ok"}
        ]
    });
    reconcile_subscription_servers(
        &mut cfg,
        "sub1",
        vec![srv("NEW", "n.com", 443)],
        true,
        &["P_fail".to_string()],
    );
    assert_eq!(
        cfg["selectedServerId"],
        json!("gen-NEW"),
        "选中被真删 → reselect 到幸存可用节点（绝不留悬空 id）"
    );
}

/// `leftover_survives_partial` 真值表（三条规则各一格 + 变异面）。
#[test]
fn leftover_keep_rules_truth_table() {
    let with_provider = json!({ "providerName": "P_fail" });
    let other_provider = json!({ "providerName": "P_ok" });
    let no_provider = json!({ "name": "inline" });
    let empty_provider = json!({ "providerName": "" });

    // 规则 1：失败名未知 → 全保留（退回整订阅 merge-only）。
    assert!(leftover_survives_partial(&with_provider, &[]));
    assert!(leftover_survives_partial(&other_provider, &[]));
    assert!(leftover_survives_partial(&no_provider, &[]));

    let failed = ["P_fail".to_string()];
    // 规则 2：无归属（缺键 / 空串）→ 保守保留。
    assert!(leftover_survives_partial(&no_provider, &failed));
    assert!(leftover_survives_partial(&empty_provider, &failed));
    // 规则 3：只保留失败 provider 名下的。
    assert!(leftover_survives_partial(&with_provider, &failed));
    assert!(
        !leftover_survives_partial(&other_provider, &failed),
        "成功 provider 名下的下架是真下架，不得保留"
    );
}

/// C-UA · 全局 `subscriptionUserAgent` 三级优先级（此前后端只读 per-sub，全局键是死键）。
///
/// 变异验证：把 `resolve_subscription_ua` 的 `.or_else(全局)` 去掉 → 第二条断言转红；
/// 把 per-sub 与全局取值顺序对调 → 第一条转红。
#[test]
fn subscription_ua_precedence_per_sub_then_global_then_default() {
    let cfg = json!({ "subscriptionUserAgent": "clash-verge/1.0" });

    // ① per-sub 优先于全局。
    assert_eq!(
        resolve_subscription_ua(&cfg, &json!({ "userAgent": "mihomo/1.18" })).as_deref(),
        Some("mihomo/1.18")
    );
    // ② per-sub 缺省 → 落全局（此前这里恒 None → 全局设置无效 → 机场按 UA 下发错格式）。
    assert_eq!(
        resolve_subscription_ua(&cfg, &json!({})).as_deref(),
        Some("clash-verge/1.0")
    );
    // ③ 两级皆缺 → None（交拉取层落 default_subscription_user_agent）。
    assert_eq!(resolve_subscription_ua(&json!({}), &json!({})), None);
    // ④ 空串/纯空白视同未设（不得把 `User-Agent: ` 空值发出去）。
    assert_eq!(
        resolve_subscription_ua(&cfg, &json!({ "userAgent": "   " })).as_deref(),
        Some("clash-verge/1.0"),
        "per-sub 空白应回落全局，而非发空 UA"
    );
    assert_eq!(
        resolve_subscription_ua(&json!({ "subscriptionUserAgent": "" }), &json!({})),
        None
    );
    // ⑤ 默认 UA 形态（拉取层兜底）——与契约注释 `Polaris/<版本> sing-box/<内核版本>` 一致。
    assert_eq!(
        default_subscription_user_agent("9.9.9", "1.2.3"),
        "Polaris/9.9.9 sing-box/1.2.3",
        "默认 UA 须包含软件与内核版本"
    );
}

#[test]
fn reconcile_skips_subnet_only_mesh_falls_to_direct() {
    // #291：选中节点被删后，唯一幸存是「subnet-only 组网节点」（WG allowInternet:false，仅承载网段）
    // → 不可作兜底出口（否则公网静默走 direct = 泄漏）→ pick_viable 跳过 → 落 direct 哨兵。
    let mut cfg = json!({
        "selectedServerId": "id-sel",
        "servers": [
            {"id":"id-sel","name":"SEL","protocol":"vless","address":"s.com","port":443,"subscriptionId":"sub1","uuid":"u-sel"},
            {"id":"wg1","name":"WG","protocol":"wireguard","address":"w.com","port":51820,"subscriptionId":"sub1",
             "wireguardSettings":{"allowInternet":false,"allowedIPs":["10.0.0.0/24"],"peerPublicKey":"pk"}}
        ]
    });
    // 新集只含 WG（同指纹 cred=peerPublicKey）；选中 vless 被删 → 幸存仅 subnet-only WG → 不可兜底 → direct。
    let wg: ServerConfig = serde_json::from_value(json!({
        "id":"gen-wg","name":"WG","protocol":"wireguard","address":"w.com","port":51820,"subscriptionId":"sub1",
        "wireguardSettings":{"allowInternet":false,"allowedIPs":["10.0.0.0/24"],"peerPublicKey":"pk"}
    })).unwrap();
    reconcile_subscription_servers(&mut cfg, "sub1", vec![wg], false, &[]);
    assert_eq!(
        cfg["selectedServerId"],
        json!("__direct__"),
        "subnet-only 组网节点不可作兜底 → 显式 direct（非静默泄漏）"
    );
}

#[test]
fn fingerprint_matches_net_stack_typed() {
    // 跨类型等价锁：node_fingerprint(Value) ≡ net-stack server_fingerprint(&ServerConfig)。
    // 打断任一侧公式（改分隔符/字段/大小写）→ 断言转红。
    let sc = srv_uuid("HK", "cdn.com", 443, "u-xyz");
    let v = serde_json::to_value(&sc).unwrap();
    assert_eq!(
        node_fingerprint(&v),
        polaris_net_stack::subscription::server_fingerprint(&sc),
        "json 侧与 typed 侧指纹须一致"
    );
    assert_eq!(
        node_fingerprint(&v),
        "vless|cdn.com|443|u-xyz|tcp",
        "指纹形态"
    );
}

/// Tailcat 两侧指纹：json 侧与 typed 侧都必须把 `serverPublicKey` 算进 cred，否则无地址的 Tailcat 节点
/// 全部撞成同一个指纹，对账时互相覆盖（跨类型等价同时锁住两侧公式同步）。
#[test]
fn tailcat_fingerprint_distinguishes_server_public_key_on_both_sides() {
    use polaris_config_engine::user_config::protocol_settings::TailcatSettings;
    use polaris_config_engine::user_config::server_config::Protocol;
    let tc = |key: &str| ServerConfig {
        id: "t".into(),
        name: "T".into(),
        protocol: Protocol::Tailcat,
        tailcat_settings: Some(Box::new(TailcatSettings {
            server_public_key: Some(key.into()),
            ..Default::default()
        })),
        ..Default::default()
    };
    let a = tc("lPLDHP0YorENQouqgSUx1GHu+3OcDc/F71Z3roMTSy4=");
    let b = tc("UvIrUZDx6KnTBhp84wRkENuaKxb0UaM1YL5pgsvN2mE=");
    let (va, vb) = (
        serde_json::to_value(&a).unwrap(),
        serde_json::to_value(&b).unwrap(),
    );
    assert_ne!(
        node_fingerprint(&va),
        node_fingerprint(&vb),
        "json 侧撞指纹"
    );
    for (sc, v) in [(&a, &va), (&b, &vb)] {
        assert_eq!(
            node_fingerprint(v),
            polaris_net_stack::subscription::server_fingerprint(sc),
            "json 侧与 typed 侧指纹须一致"
        );
    }
}

#[test]
fn ikev2_refresh_keeps_local_grants_only_for_same_authentication_and_transport() {
    let node = |id: &str, settings: Value| {
        serde_json::from_value::<ServerConfig>(json!({
            "id": id, "name": id, "protocol": "ikev2-client",
            "address": "vpn.example.com", "port": 500, "subscriptionId": "sub1",
            "ikev2ClientSettings": settings,
        }))
        .unwrap()
    };
    let grants = json!({"mode":"allowlist","rules":[{
        "sourceCidrs":["10.5.0.2/32"],"network":"tcp","ports":["443"],"target":"local"
    }]});
    for (saved_settings, refreshed_settings, same_identity) in [
        (
            json!({"username":"a","password":"pw"}),
            json!({"username":"a","password":"pw","transport":"udp","nat_traversal_port":4500,"mtu":1360}),
            true,
        ),
        (
            json!({"username":"a","password":"pw"}),
            json!({"username":"b","password":"pw"}),
            false,
        ),
        (
            json!({"username":"a","password":"pw"}),
            json!({"username":"a","password":"new-pw"}),
            false,
        ),
        (
            json!({"username":"a","password":"pw"}),
            json!({"pre_shared_key":"pw"}),
            false,
        ),
        (
            json!({"pre_shared_key":"psk"}),
            json!({"pre_shared_key":"new-psk"}),
            false,
        ),
        (
            json!({"pre_shared_key":"psk"}),
            json!({"pre_shared_key":"psk","transport":"tcp"}),
            false,
        ),
        (
            json!({"pre_shared_key":"psk"}),
            json!({"pre_shared_key":"psk","nat_traversal_port":5500}),
            false,
        ),
        (
            json!({"client_certificate":"cert\nline","client_key":"key"}),
            json!({"client_certificate":["cert","line"],"client_key":"key"}),
            true,
        ),
        (
            json!({"eap_tls":{"identity":"a","client_certificate":"cert","client_key":"key"}}),
            json!({"eap_tls":{"identity":"b","client_certificate":"cert","client_key":"key"}}),
            false,
        ),
    ] {
        let mut saved = serde_json::to_value(node("old-id", saved_settings)).unwrap();
        saved["meshInboundPolicy"] = grants.clone();
        let refreshed = node("fresh-id", refreshed_settings);
        let refreshed_json = serde_json::to_value(&refreshed).unwrap();
        let fresh_key = node_fingerprint(&refreshed_json);
        assert!(fresh_key == polaris_net_stack::subscription::server_fingerprint(&refreshed));
        assert_eq!(node_fingerprint(&saved) == fresh_key, same_identity);
        let mut cfg = json!({"servers":[saved],"selectedServerId":"old-id"});
        let outcome = reconcile_subscription_servers(&mut cfg, "sub1", vec![refreshed], false, &[]);
        let row = &cfg["servers"][0];
        if same_identity {
            assert_eq!((outcome.added, outcome.deleted), (0, 0));
            assert_eq!(row["id"], "old-id");
            assert_eq!(row["meshInboundPolicy"], grants);
        } else {
            assert_eq!((outcome.added, outcome.deleted), (1, 1));
            assert_eq!(row["id"], "fresh-id");
            assert!(row.get("meshInboundPolicy").is_none());
        }
    }
}

#[test]
fn masque_refresh_distinguishes_accounts_and_allows_option_updates() {
    let node = |id: &str, username: Option<&str>, password: Option<&str>, version: u32| {
        let mode = if version == 1 { "extended" } else { "plain" };
        serde_json::from_value::<ServerConfig>(json!({
            "id": id, "name": id, "protocol": "masque-client",
            "address": "vpn.example.com", "port": 443, "subscriptionId": "sub1",
            "username": username, "password": password,
            "masqueClientSettings": {"version": version, "protocol":"connect-ip",
                "http2_connect_mode": mode, "address":format!("10.5.0.{version}/32"),
                "capsule_include_context_id": version == 1}
        }))
        .unwrap()
    };
    for (old_user, old_password, new_user, new_password, same_identity) in [
        (Some("a"), Some("pw"), Some("a"), Some("pw"), true),
        (Some("a"), Some("pw"), Some("b"), Some("pw"), false),
        (Some("a"), Some("pw"), Some("a"), Some("new-pw"), false),
        (None, None, None, None, true),
    ] {
        let mut saved = serde_json::to_value(node("old-id", old_user, old_password, 1)).unwrap();
        saved["meshInboundPolicy"] = json!({"mode":"block"});
        let refreshed = node("fresh-id", new_user, new_password, 2);
        let refreshed_json = serde_json::to_value(&refreshed).unwrap();
        let fresh_key = node_fingerprint(&refreshed_json);
        assert!(fresh_key == polaris_net_stack::subscription::server_fingerprint(&refreshed));
        assert_eq!(node_fingerprint(&saved) == fresh_key, same_identity);
        let mut cfg = json!({"servers":[saved],"selectedServerId":"old-id"});
        let outcome = reconcile_subscription_servers(&mut cfg, "sub1", vec![refreshed], false, &[]);
        let row = &cfg["servers"][0];
        assert_eq!(row["masqueClientSettings"]["version"], 2);
        assert_eq!(row["masqueClientSettings"]["http2_connect_mode"], "plain");
        assert_eq!(row["masqueClientSettings"]["address"], "10.5.0.2/32");
        assert_eq!(
            row["masqueClientSettings"]["capsule_include_context_id"],
            false
        );
        if same_identity {
            assert_eq!((outcome.added, outcome.deleted), (0, 0));
            assert_eq!(row["id"], "old-id");
            assert_eq!(row["meshInboundPolicy"]["mode"], "block");
        } else {
            assert_eq!((outcome.added, outcome.deleted), (1, 1));
            assert_eq!(row["id"], "fresh-id");
            assert!(row.get("meshInboundPolicy").is_none());
        }
    }
}

// ── A7 · subscription_delete 腿：选中随订阅删除 → 兜底出口 → 出口变 ─────
#[test]
fn subscription_delete_uses_a_surviving_fallback_or_direct_and_signals_exit_change() {
    let mut fallback = serde_json::to_value(srv("remaining", "b.example.com", 443)).unwrap();
    fallback["id"] = json!("n2");
    fallback["subscriptionId"] = json!("sub2");
    let cfg = json!({
        "selectedServerId": "n1",
        "subscriptions": [{ "id": "sub1" }, { "id": "sub2" }],
        "servers": [
            { "id": "n1", "subscriptionId": "sub1" },
            fallback,
            {
                "id": "subnet-only", "name": "mesh", "protocol": "tailscale",
                "subscriptionId": "sub2",
                "tailscaleSettings": {"allowInternet": false, "routes": ["10.0.0.0/8"]}
            }
        ]
    });
    for (hint, expected) in [
        (Some("n2"), "n2"),
        (None, "__direct__"),
        (Some("n1"), "__direct__"),
        (Some("stale"), "__direct__"),
        (Some("subnet-only"), "__direct__"),
    ] {
        let mut cfg = cfg.clone();
        apply_subscription_delete(&mut cfg, "sub1", hint).unwrap();
        let new = cfg["selectedServerId"].as_str();
        assert_eq!(new, Some(expected));
        assert!(cfg["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"] != "n1"));
        assert!(selected_exit_changed(Some("n1"), new));
    }
    for previous in ["old-missing-node", "direct"] {
        let mut legacy = cfg.clone();
        legacy["selectedServerId"] = json!(previous);
        apply_subscription_delete(&mut legacy, "sub1", Some("n2")).unwrap();
        assert_eq!(legacy["selectedServerId"], "__direct__");
    }
    let mut legacy_without_servers = json!({
        "selectedServerId": "old-missing-node",
        "subscriptions": [{ "id": "sub1" }]
    });
    apply_subscription_delete(&mut legacy_without_servers, "sub1", Some("n2")).unwrap();
    assert_eq!(legacy_without_servers["selectedServerId"], "__direct__");
}

/// A7 · subscription_delete 守卫：选中属他订阅（删后仍存活）→ 选中不动 → 出口不变（不失效）。
#[test]
fn subscription_delete_keeps_unrelated_selection() {
    let mut cfg = json!({
        "selectedServerId": "n2",
        "subscriptions": [{ "id": "sub1" }, { "id": "sub2" }],
        "servers": [
            { "id": "n1", "subscriptionId": "sub1" },
            { "id": "n2", "subscriptionId": "sub2" }
        ]
    });
    let old = cfg["selectedServerId"].as_str().map(str::to_string);
    apply_subscription_delete(&mut cfg, "sub1", Some("different")).expect("订阅存在 → Ok");
    let new = cfg.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(new, Some("n2"), "选中属他订阅 → 存活不动");
    assert!(
        !selected_exit_changed(old.as_deref(), new),
        "选中未变 → 出口不变（不失效）"
    );
}

/// A7 · subscription_delete：`subscriptions` 在但无此 id → Err（命令层报「订阅不存在」）。
#[test]
fn subscription_delete_errs_on_missing_id() {
    let mut cfg = json!({ "subscriptions": [{ "id": "sub1" }], "servers": [] });
    assert!(
        apply_subscription_delete(&mut cfg, "nope", None).is_err(),
        "id 不存在 → Err"
    );
}

// ── A7 · subscription_update_servers（订阅刷新）腿：对账删选中 → reselect 兜底 → 出口变 ──
// 打断 reconcile 的兜底 reselect → 断言转红；打断 `selected_exit_changed` → 转红。
#[test]
fn subscription_refresh_reselects_selected_signals_exit_change() {
    // 选中 id-B 被对账删除（新集只有 C）→ reselect 到幸存可用 C（→出口变）。
    let mut cfg = json!({
        "selectedServerId": "id-B",
        "servers": [
            {"id":"id-B","name":"B","protocol":"vless","address":"b.com","port":443,"subscriptionId":"sub1","uuid":"u-b"}
        ]
    });
    let old = cfg["selectedServerId"].as_str().map(str::to_string);
    reconcile_subscription_servers(&mut cfg, "sub1", vec![srv("C", "c.com", 443)], false, &[]);
    let new = cfg.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(
        cfg["selectedServerId"],
        json!("gen-C"),
        "选中随刷新消失 → reselect 幸存节点"
    );
    assert!(
        selected_exit_changed(old.as_deref(), new),
        "选中变 是出口变（必须失效）"
    );

    // 命中保留选中 id（同 id）→ 出口不变（不失效）。
    let mut cfg2 = json!({
        "selectedServerId": "id-A",
        "servers": [
            {"id":"id-A","name":"A","protocol":"vless","address":"a.com","port":443,"subscriptionId":"sub1","uuid":"11111111-1111-1111-1111-111111111111"}
        ]
    });
    let old2 = cfg2["selectedServerId"].as_str().map(str::to_string);
    reconcile_subscription_servers(&mut cfg2, "sub1", vec![srv("A", "a.com", 443)], false, &[]);
    let new2 = cfg2.get("selectedServerId").and_then(Value::as_str);
    assert_eq!(new2, Some("id-A"), "命中保留稳定 id");
    assert!(
        !selected_exit_changed(old2.as_deref(), new2),
        "选中 id 未变 → 出口不变（不失效）"
    );
}

// ── 自动选择意图：删订阅清意图；刷新删掉胜出节点时先取同订阅候选 ─────────────────

fn auto_cfg(selected: &str) -> Value {
    json!({
        "selectedServerId": selected,
        "selectionIntent": polaris_store::selection_intent_auto("sub1"),
        "subscriptions": [{ "id": "sub1" }, { "id": "sub2" }],
        "servers": [
            { "id": "n1", "subscriptionId": "sub1" },
            { "id": "n2", "subscriptionId": "sub1" },
            { "id": "m1", "subscriptionId": "sub2" }
        ]
    })
}

/// 删除意图指向的订阅：意图清回手动。删别的订阅：意图原样保留。
#[test]
fn deleting_the_subscription_an_auto_intent_points_at_clears_the_intent() {
    let mut cfg = auto_cfg("n1");
    apply_subscription_delete(&mut cfg, "sub1", None).unwrap();
    assert!(cfg.get("selectionIntent").is_none());
    assert_eq!(cfg["selectedServerId"], json!("__direct__"));

    let mut cfg = auto_cfg("n1");
    apply_subscription_delete(&mut cfg, "sub2", None).unwrap();
    assert_eq!(
        polaris_store::selection_intent_subscription(&cfg),
        Some("sub1")
    );
    assert_eq!(cfg["selectedServerId"], json!("n1"));
}

/// 刷新删掉了胜出节点、对账已把出口换成兜底：有同订阅候选时新出口取它；没有（或给出的节点
/// 已不在配置里）时沿用兜底。意图不动。出口没被删、或对账没改出口时什么都不做。
#[test]
fn a_removed_winner_is_replaced_by_a_candidate_of_the_same_subscription_first() {
    // 对账之后的形态：`n1` 已被删，出口被兜底到别的订阅的 `m1`。
    let after_reconcile = || {
        let mut cfg = auto_cfg("m1");
        cfg["servers"].as_array_mut().unwrap().remove(0);
        cfg
    };
    let intent =
        |cfg: &Value| polaris_store::selection_intent_subscription(cfg).map(str::to_string);

    let mut cfg = after_reconcile();
    assert_eq!(
        prefer_auto_exit_after_removal(&mut cfg, Some("n1"), |_| Some("n2".to_string())),
        Some("n2".to_string())
    );
    assert_eq!(cfg["selectedServerId"], json!("n2"));
    assert_eq!(intent(&cfg).as_deref(), Some("sub1"));

    for preferred in [None, Some("gone".to_string())] {
        let mut cfg = after_reconcile();
        assert_eq!(
            prefer_auto_exit_after_removal(&mut cfg, Some("n1"), |_| preferred.clone()),
            None
        );
        assert_eq!(cfg["selectedServerId"], json!("m1"), "沿用现有兜底");
        assert_eq!(intent(&cfg).as_deref(), Some("sub1"));
    }

    // 出口还在：不问候选。
    let mut cfg = auto_cfg("n1");
    assert_eq!(
        prefer_auto_exit_after_removal(&mut cfg, Some("n1"), |_| panic!("出口没被删")),
        None
    );
    assert_eq!(cfg["selectedServerId"], json!("n1"));
    // 原先选的是直连或未选：不是「胜出节点被删」。
    for old in [Some("__direct__"), Some(""), None] {
        let mut cfg = after_reconcile();
        assert_eq!(
            prefer_auto_exit_after_removal(&mut cfg, old, |_| panic!("不适用")),
            None
        );
    }
}

#[test]
fn both_sentinels_survive_delete_changed_unchanged_and_auto_reselection() {
    for sentinel in ["__direct__", "__block__"] {
        let initial = json!({
            "subscriptions":[{"id":"sub1"}], "selectedServerId":sentinel,
            "servers":[serde_json::to_value(srv("A", "a.com", 443)).unwrap()]
        });
        let mut deleted = initial.clone();
        apply_subscription_delete(&mut deleted, "sub1", None).unwrap();
        assert_eq!(deleted["selectedServerId"], sentinel);
        assert!(deleted["servers"].as_array().unwrap().is_empty());
        for incoming in [
            vec![srv("A", "a.com", 443)],
            vec![srv("B", "b.com", 443)],
            vec![],
        ] {
            let mut refreshed = initial.clone();
            reconcile_subscription_servers(&mut refreshed, "sub1", incoming, false, &[]);
            assert_eq!(refreshed["selectedServerId"], sentinel);
            assert_eq!(
                prefer_auto_exit_after_removal(&mut refreshed, Some(sentinel), |_| {
                    panic!("explicit sentinel must not consult automatic selection")
                }),
                None
            );
            assert_eq!(refreshed["selectedServerId"], sentinel);
        }
    }
}

fn transport_identity_node(id: &str, sni: &str, path: &str) -> ServerConfig {
    serde_json::from_value(json!({
        "id":id,"name":"same display name","protocol":"vless","address":"cdn.example",
        "port":443,"uuid":"11111111-1111-1111-1111-111111111111","subscriptionId":"sub1",
        "network":"ws","tlsSettings":{"serverName":sni},"wsSettings":{"path":path}
    }))
    .unwrap()
}

#[test]
fn reordered_same_coarse_nodes_keep_exact_ids_references_and_local_policy() {
    // Isolate SNI and path dimensions: each is absent from the coarse fingerprint.
    for (sni_b, path_b) in [("b.example", "/a"), ("a.example", "/b")] {
        let a = transport_identity_node("old-a", "a.example", "/a");
        let b = transport_identity_node("old-b", sni_b, path_b);
        let mut old_a = serde_json::to_value(&a).unwrap();
        old_a["meshInboundPolicy"] = json!({"mode":"block"});
        old_a["createdAt"] = json!("original-a");
        let mut cfg = json!({"servers":[old_a, b], "selectedServerId":"old-a",
            "trafficRules":[{"id":"pinned","targetServerId":"old-a"}]});
        let mut new_a = a.clone();
        new_a.id = "generated-a".into();
        new_a.name = "renamed-a".into();
        let mut new_b = b.clone();
        new_b.id = "generated-b".into();
        let out = reconcile_subscription_servers(&mut cfg, "sub1", vec![new_b, new_a], false, &[]);
        assert_eq!((out.added, out.deleted), (0, 0));
        assert_eq!(cfg["servers"][0]["id"], "old-b");
        assert_eq!(cfg["servers"][1]["id"], "old-a");
        assert_eq!(cfg["servers"][1]["name"], "renamed-a");
        assert_eq!(cfg["servers"][1]["createdAt"], "original-a");
        assert_eq!(cfg["servers"][1]["meshInboundPolicy"]["mode"], "block");
        assert!(cfg["servers"][0].get("meshInboundPolicy").is_none());
        assert_eq!(cfg["selectedServerId"], "old-a");
        assert_eq!(cfg["trafficRules"][0]["targetServerId"], "old-a");
    }
}

#[test]
fn singleton_transport_update_keeps_legacy_identity_but_credential_change_does_not() {
    let old = transport_identity_node("stable", "old.example", "/old");
    let mut cfg = json!({"servers":[old],"selectedServerId":"stable"});
    let changed = transport_identity_node("generated", "new.example", "/new");
    let outcome =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![changed.clone()], false, &[]);
    assert_eq!((outcome.added, outcome.deleted), (0, 0));
    assert_eq!(cfg["servers"][0]["id"], "stable");
    assert_eq!(
        cfg["servers"][0]["tlsSettings"]["serverName"],
        "new.example"
    );
    assert_eq!(cfg["selectedServerId"], "stable");
    cfg["servers"][0]["meshInboundPolicy"] = json!({"mode":"block"});
    let mut rotated = changed;
    rotated.id = "new-credential".into();
    rotated.uuid = Some("22222222-2222-2222-2222-222222222222".into());
    let outcome = reconcile_subscription_servers(&mut cfg, "sub1", vec![rotated], false, &[]);
    assert_eq!((outcome.added, outcome.deleted), (1, 1));
    assert_eq!(cfg["servers"][0]["id"], "new-credential");
    assert!(cfg["servers"][0].get("meshInboundPolicy").is_none());
}

#[test]
fn ambiguous_changed_node_cannot_steal_later_exact_match_or_old_authorization() {
    let a = transport_identity_node("old-a", "a.example", "/a");
    let b = transport_identity_node("old-b", "b.example", "/b");
    let mut old_a = serde_json::to_value(a).unwrap();
    old_a["meshInboundPolicy"] = json!({"mode":"block"});
    let mut cfg = json!({"servers":[old_a,b],"selectedServerId":"old-b"});
    let fresh = transport_identity_node("fresh-c", "c.example", "/c");
    let exact_b = transport_identity_node("fresh-b", "b.example", "/b");
    let outcome =
        reconcile_subscription_servers(&mut cfg, "sub1", vec![fresh, exact_b], false, &[]);
    assert_eq!((outcome.added, outcome.deleted), (1, 1));
    assert_eq!(cfg["servers"][0]["id"], "fresh-c");
    assert_eq!(cfg["servers"][1]["id"], "old-b");
    assert!(cfg["servers"][0].get("meshInboundPolicy").is_none());
    assert_eq!(cfg["selectedServerId"], "old-b");
}

#[test]
fn exact_refresh_identity_reuses_parser_identity_and_ignores_display_metadata() {
    let node = transport_identity_node("id", "a.example", "/a");
    let expected = polaris_net_stack::subscription::server_generation_identity(&node);
    assert_eq!(
        node_generation_identity(&serde_json::to_value(&node).unwrap()),
        Some(expected.clone())
    );
    let mut renamed = node.clone();
    renamed.name = "another display label".into();
    renamed.id = "another generated id".into();
    renamed.subscription_id = Some("other subscription metadata".into());
    assert_eq!(
        polaris_net_stack::subscription::server_generation_identity(&renamed),
        expected
    );
    assert_eq!(
        polaris_net_stack::subscription::dedupe_by_fingerprint(vec![node, renamed]).len(),
        1
    );
}

// IP-01: parser dependency IDs survive exact graph matching, stable-ID reuse and partial refresh.
#[test]
fn imported_detours_follow_stable_ids_across_reordered_coarse_collisions() {
    let node = |id: &str, address: &str, detour: Option<&str>| -> ServerConfig {
        serde_json::from_value(
            json!({"id":id,"name":id,"protocol":"socks","address":address,"port":1080,
            "subscriptionId":"sub","detour":detour}),
        )
        .unwrap()
    };
    let old = vec![
        node("old-a", "same", Some("old-front-a")),
        node("old-b", "same", Some("old-front-b")),
        node("old-front-a", "a", None),
        node("old-front-b", "b", None),
    ];
    let mut cfg = json!({"servers":old,"selectedServerId":"old-a"});
    let incoming = vec![
        node("new-b", "same", Some("new-front-b")),
        node("new-a", "same", Some("new-front-a")),
        node("new-front-b", "b", None),
        node("new-front-a", "a", None),
    ];
    reconcile_subscription_servers(&mut cfg, "sub", incoming, false, &[]);
    assert_eq!(cfg["servers"][0]["id"], "old-b");
    assert_eq!(cfg["servers"][0]["detour"], "old-front-b");
    assert_eq!(cfg["servers"][1]["id"], "old-a");
    assert_eq!(cfg["servers"][1]["detour"], "old-front-a");
    assert_eq!(cfg["selectedServerId"], "old-a");
}

#[test]
fn partial_provider_leftover_edges_keep_stable_ids_and_source_removal_is_authoritative() {
    let mut cfg = json!({"selectedServerId":"old-front", "servers":[
        {"id":"old-front","name":"front","protocol":"socks","address":"f","port":1080,"subscriptionId":"sub","providerName":"good"},
        {"id":"leftover","name":"leftover","protocol":"socks","address":"e","port":1080,"subscriptionId":"sub","providerName":"failed","detour":"old-front"}
    ]});
    let front: ServerConfig = serde_json::from_value(json!({"id":"new-front","name":"front","protocol":"socks","address":"f","port":1080,"subscriptionId":"sub","providerName":"good"})).unwrap();
    reconcile_subscription_servers(&mut cfg, "sub", vec![front], true, &["failed".into()]);
    let servers = cfg["servers"].as_array().unwrap();
    assert!(servers.iter().any(|s| s["id"] == "old-front"));
    assert!(servers
        .iter()
        .any(|s| s["id"] == "leftover" && s["detour"] == "old-front"));
    // No generic local-detour provenance exists. Preserve established refresh semantics:
    // an explicit incoming source without an edge removes the old source edge.
    let incoming: ServerConfig = serde_json::from_value(json!({"id":"fresh-leftover","name":"leftover","protocol":"socks","address":"e","port":1080,"subscriptionId":"sub","providerName":"failed"})).unwrap();
    reconcile_subscription_servers(&mut cfg, "sub", vec![incoming], false, &[]);
    assert_eq!(cfg["servers"][0]["id"], "leftover");
    assert!(cfg["servers"][0].get("detour").is_none());
}

#[test]
fn naive_json_refresh_reorder_preserves_h3_through_real_store() {
    use polaris_store::{ConfigStore, StdFs};
    let dir = crate::test_support::TestDir::new("naive-json-refresh-");
    let path = dir.path().join("config.json");
    let parse = |reverse: bool, prefix: &str| {
        let mut rows = vec![
            json!({"type":"naive","tag":"H2","server":"naive.example","server_port":443,"username":"user","password":"fixture","quic":false}),
            json!({"type":"naive","tag":"H3","server":"naive.example","server_port":443,"username":"user","password":"fixture","quic":true}),
        ];
        if reverse {
            rows.reverse();
        }
        let mut n = 0;
        let parsed = polaris_net_stack::subscription::parse_subscription(
            &json!({"outbounds":rows}).to_string(),
            "sub",
            "now",
            &mut || {
                n += 1;
                format!("{prefix}-{n}")
            },
            polaris_net_stack::singbox_import::ImportOrigin::RemoteSubscription,
        );
        assert_eq!((parsed.failed, parsed.skipped), (0, 0));
        polaris_net_stack::subscription::dedupe_by_fingerprint(parsed.servers)
    };
    let mut cfg = polaris_store::default_config();
    cfg["subscriptions"] =
        json!([{"id":"sub","name":"fixture","url":"https://subscription.example/list"}]);
    cfg["selectedServerId"] = json!("__direct__");
    reconcile_subscription_servers(&mut cfg, "sub", parse(false, "old"), false, &[]);
    assert_eq!(cfg["servers"].as_array().unwrap().len(), 2);
    ConfigStore::save(&StdFs, &path, &cfg, "abcdef012345").unwrap();
    let loaded = ConfigStore::load(&StdFs, &path);
    assert!(loaded.loaded_from_disk && loaded.error.is_none());
    let mut cfg = loaded.config;
    reconcile_subscription_servers(&mut cfg, "sub", parse(true, "incoming"), false, &[]);
    ConfigStore::save(&StdFs, &path, &cfg, "abcdef012346").unwrap();
    let loaded = ConfigStore::load(&StdFs, &path);
    assert!(loaded.loaded_from_disk && loaded.error.is_none());
    let nodes: Vec<ServerConfig> =
        serde_json::from_value(loaded.config["servers"].clone()).unwrap();
    assert_eq!(nodes.len(), 2);
    let h3 = nodes
        .iter()
        .find(|n| n.naive_settings.as_ref().and_then(|s| s.use_http3) == Some(true))
        .unwrap();
    let h2 = nodes
        .iter()
        .find(|n| n.naive_settings.as_ref().and_then(|s| s.use_http3) != Some(true))
        .unwrap();
    assert_eq!(h3.id, "old-2");
    assert_eq!(h2.id, "old-1");
    assert_eq!(h3.name, "H3");
    assert_eq!(h2.name, "H2");
    for (node, expected) in [(h3, true), (h2, false)] {
        let output = polaris_config_engine::builder::outbound::build_proxy_outbound(
            node,
            "fixture",
            &polaris_config_engine::singbox::DomainResolver::Tag("dns-fixture".into()),
            "aarch64",
            "darwin",
        )
        .unwrap();
        let value = serde_json::to_value(output).unwrap();
        assert_eq!(value["type"], "naive");
        assert_eq!(
            value.get("quic").and_then(Value::as_bool) == Some(true),
            expected
        );
    }
}
