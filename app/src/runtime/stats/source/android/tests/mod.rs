use super::*;

#[test]
fn status_bridge_requires_and_preserves_callback_observation_time() {
    let json = r#"{"observedAtMs":1200,"memory":0,"goroutines":0,"connectionsIn":0,
        "connectionsOut":0,"trafficAvailable":true,"uplink":0,"downlink":0,
        "uplinkTotal":1048576,"downlinkTotal":0}"#;
    let decoded: BridgeStatus = serde_json::from_str(json).unwrap();
    let frame: super::super::StatusFrame = decoded.into();
    assert_eq!(frame.observed_at_ms, 1200);
    assert_eq!(frame.status.uplink_total, 1048576);
    assert_eq!(frame.encrypted_dns_state, 0);
    let missing = json.replace("\"observedAtMs\":1200,", "");
    assert!(serde_json::from_str::<BridgeStatus>(&missing).is_err());
}

#[test]
fn status_bridge_preserves_dns_state_without_traffic_counters() {
    for state in [2, 1, 0, 3] {
        let payload = serde_json::json!({
            "observedAtMs": 1200, "memory": 0, "goroutines": 0, "connectionsIn": 0,
            "connectionsOut": 0, "trafficAvailable": false, "uplink": 0, "downlink": 0,
            "uplinkTotal": 0, "downlinkTotal": 0, "encryptedDnsState": state
        });
        let decoded = serde_json::from_value::<BridgeStatus>(payload).unwrap();
        let frame: super::super::StatusFrame = decoded.into();
        assert!(!frame.status.traffic_available);
        assert_eq!(frame.encrypted_dns_state, state);
    }
}
