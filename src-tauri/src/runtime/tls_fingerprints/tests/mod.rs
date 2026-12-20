use super::*;
use serde_json::{json, Value};

fn document() -> Value {
    json!({
        "schema":"polaris-tls-fingerprint-capabilities-v1", "enabled":true,
        "coreVersion":"fixture", "sourceCommit":"", "sourceModified":null,
        "goVersion":"go1.27.2", "requiredGoVersion":"go1.27.2", "buildTags":"with_utls",
        "os":"linux", "arch":"amd64", "modules":[{"path":"github.com/refraction-networking/utls","version":"fixture","sum":"h1:fixture"}],
        "defaultFingerprint":"chrome", "profiles":[
            {"id":"chrome_155","displayName":"Chrome 155","client":"Chrome","templateVersion":"155","selection":"profile","templateOffersX25519MLKEM768":true},
            {"id":"safari_16_0","displayName":"Safari 16.0","client":"Safari","templateVersion":"16.0","selection":"profile","templateOffersX25519MLKEM768":false}],
        "legacyChromeAliases":["chrome_pq"], "shadowTLSSessionIDWithECHSupported":false,
        "curvePreferencesSupported":false, "realityX25519MLKEM768":"removed before authentication",
        "randomSemantics":"process browser", "randomizedSemantics":"process seeded",
        "negotiationEvidence":"offer only"
    })
}

#[test]
fn loaded_identity_binds_bytes_and_report_without_inventing_source_evidence() {
    let raw = document().to_string();
    let first = Snapshot::from_loaded(&raw, &"a".repeat(64)).unwrap();
    assert_eq!(first.document.as_ref().unwrap().source_modified, None);
    assert_eq!(first.document.as_ref().unwrap().source_commit, "");
    assert_ne!(
        first.identity,
        Snapshot::from_loaded(&raw, &"b".repeat(64))
            .unwrap()
            .identity
    );
    let mut changed = document();
    changed["profiles"][0]["templateVersion"] = json!("different template");
    assert_ne!(
        first.identity,
        Snapshot::from_loaded(&changed.to_string(), &"a".repeat(64))
            .unwrap()
            .identity
    );
    assert_eq!(
        serde_json::to_value(first.document).unwrap()["profiles"][0]
            ["templateOffersX25519MLKEM768"],
        true
    );
}

#[test]
fn native_report_keeps_actual_container_scope_and_unknown_capabilities_separate() {
    let raw = document().to_string();
    let digest = "a".repeat(64);
    let loaded = Snapshot::from_native(Some(&raw), &digest, "loaded-jni-so");
    assert!(loaded.document.is_some());
    assert_eq!(loaded.observation_scope, "loaded-libbox");
    assert_eq!(loaded.byte_identity_scope, "loaded-jni-so");
    assert_eq!(loaded.binary_sha256.as_deref(), Some(digest.as_str()));
    assert_ne!(
        loaded.identity,
        Snapshot::from_native(Some(&raw), &"b".repeat(64), "packet-tunnel-executable").identity
    );
    for raw in [None, Some("not a capability report")] {
        let unknown = Snapshot::from_native(raw, &digest, "packet-tunnel-executable");
        assert!(unknown.document.is_none());
        assert!(unknown.identity.is_none());
        assert_eq!(unknown.binary_sha256.as_deref(), Some(digest.as_str()));
        assert_eq!(unknown.byte_identity_scope, "packet-tunnel-executable");
        assert!(unknown.unavailable_reason.is_some());
    }
    let invalid = Snapshot::from_native(Some(&raw), "invalid-digest", "loaded-jni-so");
    assert!(invalid.document.is_none());
    assert!(invalid.binary_sha256.is_none());
    assert!(invalid.identity.is_none());
}

#[test]
fn final_generated_profile_admission_and_legacy_fallback() {
    let snapshot = Snapshot::from_loaded(&document().to_string(), &"a".repeat(64)).unwrap();
    let config =
        |id: &str| json!({"outbounds":[{"tls":{"utls":{"enabled":true,"fingerprint":id}}}]});
    for id in ["", "chrome_155", "safari_16_0", "chrome_pq"] {
        snapshot.validate_config(&config(id)).unwrap();
    }
    assert!(snapshot.validate_config(&config("safari_26_3")).is_err());
    assert!(snapshot.validate_config(&config("fake")).is_err());
    Snapshot::unavailable("old CLI")
        .validate_config(&config("chrome"))
        .unwrap();
    let mut disabled = document();
    disabled["enabled"] = json!(false);
    disabled["profiles"] = json!([]);
    disabled["legacyChromeAliases"] = json!([]);
    let disabled = Snapshot::from_loaded(&disabled.to_string(), &"a".repeat(64)).unwrap();
    assert!(disabled.validate_config(&config("")).is_err());
    disabled
        .validate_config(&json!({"outbounds":[{"tls":{"utls":{"enabled":false}}}]}))
        .unwrap();
}

#[test]
fn malformed_or_future_schema_is_unknown_not_a_menu_inventory() {
    let mutations: [fn(&mut Value); 7] = [
        |v: &mut Value| v["schema"] = json!("future"),
        |v: &mut Value| v["profiles"][0]["id"] = json!("guessed_version"),
        |v: &mut Value| v["profiles"][0]["extra"] = json!(true),
        |v: &mut Value| {
            let duplicate = v["profiles"][0].clone();
            v["profiles"].as_array_mut().unwrap().push(duplicate);
        },
        |v: &mut Value| v["enabled"] = json!(false),
        |v: &mut Value| v["sourceCommit"] = json!("ABC"),
        |v: &mut Value| v["curvePreferencesSupported"] = json!(true),
    ];
    for mutate in mutations {
        let mut value = document();
        mutate(&mut value);
        assert!(Snapshot::from_loaded(&value.to_string(), &"a".repeat(64)).is_err());
    }
}

#[test]
fn old_loaded_library_keeps_byte_identity_without_inventing_a_capability_report() {
    let digest = "a".repeat(64);
    let old = Snapshot::from_native(None, &digest, "loaded-jni-so");
    assert_eq!(old.binary_sha256.as_deref(), Some(digest.as_str()));
    assert!(old.document.is_none());
    assert!(old.identity.is_none());
    assert!(Snapshot::from_native(None, "bad", "loaded-jni-so")
        .binary_sha256
        .is_none());
}

#[test]
fn authenticated_document_is_strict_data_and_cannot_replace_native_channel_binding() {
    let source = "a".repeat(40);
    let sha = "b".repeat(64);
    let mut proof = document();
    proof["sourceCommit"] = source.clone().into();
    proof["sourceModified"] = false.into();
    let parse =
        |raw: &str| Snapshot::from_authenticated_document(raw, &source, "linux", "amd64", &sha);
    assert!(parse(&proof.to_string()).is_ok());
    for field in [
        "sourceCommit",
        "sourceModified",
        "os",
        "arch",
        "goVersion",
        "buildTags",
        "modules",
        "profiles",
    ] {
        let mut changed = proof.clone();
        changed[field] = serde_json::Value::Null;
        assert!(parse(&changed.to_string()).is_err(), "{field}");
    }
    assert!(parse("").is_err());
    let mut unknown = proof.clone();
    unknown["extraPolicy"] = true.into();
    assert!(parse(&unknown.to_string()).is_err());
    assert!(Snapshot::from_authenticated_document(
        &proof.to_string(),
        &source,
        "darwin",
        "arm64",
        &sha
    )
    .is_err());
}
