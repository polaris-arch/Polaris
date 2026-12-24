use super::*;
use crate::slint_host::catalog::SlintSavedNodes;
use serde_json::json;

#[test]
fn only_the_explicit_saved_home_choice_or_sentinel_supplies_a_caption() {
    let named = json!({"selectedServerId":"node","servers":[
        {"id":"node","name":"香港 02","address":"hidden-address","password":"hidden-password"}
    ]});
    assert_eq!(
        saved_home_exit(&named),
        SlintExitLabel::Named("香港 02".into())
    );
    for (id, expected) in [
        ("__direct__", SlintExitLabel::Direct),
        ("__block__", SlintExitLabel::Blocked),
        ("missing", SlintExitLabel::Unknown),
    ] {
        assert_eq!(
            saved_home_exit(&json!({"selectedServerId": id, "servers":[]})),
            expected
        );
    }
    let mut auto = named;
    auto["selectionIntent"] = json!({"mode":"auto","scope":"global"});
    assert_eq!(saved_home_exit(&auto), SlintExitLabel::Unknown);
    assert_eq!(saved_home_exit(&json!({})), SlintExitLabel::Unknown);
}

fn auto_fixture() -> Value {
    json!({
        "autoSelectEnabled": false,
        "selectionIntent": {"mode":"auto", "scope":"subscription", "subscriptionId":"sub A"},
        "selectedServerId": "stale-selected",
        "subscriptions": [{"id":"sub A"}, {"id":"sub/B"}],
        "autoSelectPins": [
            {"target":{"scope":"subscription","subscriptionId":"sub/B"},"serverId":"pin-b"},
            {"target":{"scope":"global"},"serverId":"stale-selected"},
            {"target":{"scope":"subscription","subscriptionId":"sub A"},"serverId":"pin-a"}
        ],
        "servers": [
            {"id":"pin-a","name":"香港 A","subscriptionId":"sub A"},
            {"id":"pin-b","name":"臺北 B","subscriptionId":"sub/B"},
            {"id":"stale-selected","name":"Not the stopped Auto choice"}
        ],
    })
}

#[test]
fn stopped_auto_uses_only_its_exact_disabled_saved_pin() {
    let mut saved = auto_fixture();
    for row in saved["servers"].as_array_mut().unwrap() {
        row["protocol"] = json!("vless");
    }
    for row in saved["subscriptions"].as_array_mut().unwrap() {
        row["name"] = row["id"].clone();
    }
    let selected = |saved: &Value| SlintSavedNodes::project(saved).unwrap().saved_exit_id;
    assert_eq!(selected(&saved).as_deref(), Some("pin-a"));
    assert_eq!(
        saved_home_exit(&saved),
        SlintExitLabel::Named("香港 A".into())
    );
    saved["selectionIntent"]["subscriptionId"] = json!("sub/B");
    assert_eq!(
        saved_home_exit(&saved),
        SlintExitLabel::Named("臺北 B".into())
    );
    assert_eq!(selected(&saved).as_deref(), Some("pin-b"));
    saved["autoSelectEnabled"] = json!(true);
    assert_eq!(selected(&saved), None);
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
    saved["autoSelectEnabled"] = Value::Null;
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
}

#[test]
fn invalid_auto_pin_never_falls_back_to_a_last_server_or_another_scope() {
    let mut saved = auto_fixture();
    saved["selectionIntent"]["subscriptionId"] = json!("sub C");
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

    let mut saved = auto_fixture();
    saved["autoSelectPins"][2]["serverId"] = json!("pin-b");
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
    saved["autoSelectPins"][2]["serverId"] = json!("deleted");
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
    saved["autoSelectPins"][2]["serverId"] = json!("__block__");
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

    let mut saved = auto_fixture();
    saved["subscriptions"] = json!([{"id":"sub/B"}]);
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);

    let mut saved = auto_fixture();
    let duplicate = saved["autoSelectPins"][2].clone();
    saved["autoSelectPins"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    assert_eq!(saved_home_exit(&saved), SlintExitLabel::Unknown);
}

#[test]
fn real_shape_carries_only_display_fields_and_preserves_saved_order() {
    let catalog = SlintSavedNodes::project(&json!({
        "selectedServerId": "node-2",
        "servers": [
            {"id": "node-2", "name": "香港 12", "protocol": "vless", "subscriptionId": "sub-1",
             "address": "secret-host.example", "port": 100, "password": "secret-password", "uuid": "secret-uuid"},
            {"id": "node-1", "name": "香港 3", "protocol": "tailscale", "subscriptionId": "orphan",
             "tailscaleSettings": {"authKey": "secret-key"}},
            {"id": "node-3", "name": "香港 3", "protocol": "direct"}
        ],
        "subscriptions": [
            {"id": "sub-empty", "name": "Empty", "url": "secret-token-url"},
            {"id": "sub-1", "name": "Work", "url": "secret-subscription"}
        ]
    })).unwrap();
    assert_eq!(
        catalog
            .nodes
            .iter()
            .map(|node| node.id.as_str())
            .collect::<Vec<_>>(),
        ["node-2", "node-1", "node-3"]
    );
    assert_eq!(
        catalog
            .subscriptions
            .iter()
            .map(|sub| sub.id.as_str())
            .collect::<Vec<_>>(),
        ["sub-empty", "sub-1"]
    );
    assert_eq!(catalog.saved_exit_id.as_deref(), Some("node-2"));
    assert_eq!(catalog.nodes[1].subscription_id.as_deref(), Some("orphan"));
    assert_eq!(catalog.nodes[0].name, "香港 12");
    assert!(!format!("{catalog:?}").contains("secret-"));
}

#[test]
fn true_empty_missing_owner_and_duplicated_ids_are_distinct() {
    let empty = SlintSavedNodes::project(
        &json!({"servers": [], "subscriptions": [], "selectedServerId": "not-in-catalog"}),
    )
    .unwrap();
    assert!(empty.nodes.is_empty());
    assert_eq!(empty.saved_exit_id, None);
    assert!(SlintSavedNodes::project(&json!({"subscriptions": []})).is_none());
    let node = json!({"id":"duplicate","name":"a","protocol":"vless"});
    assert!(
        SlintSavedNodes::project(&json!({"servers":[node, node],"subscriptions":[]})).is_none()
    );
}
