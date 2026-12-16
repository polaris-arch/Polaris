use super::*;
use serde_json::json;

const CONTRACT: &str = polaris_core_supervisor::selected_core::RELEASE_CONTRACT;
fn selected(platform: &str) -> CoreManifest {
    polaris_core_supervisor::selected_core::formal_manifest(platform).unwrap()
}
fn catalog() -> Value {
    serde_json::from_str(CATALOG).unwrap()
}
fn load(value: &Value, platform: &str) -> Result<SupportDirectory, String> {
    directory_for(&value.to_string(), CONTRACT, platform, &selected(platform))
}
#[test]
fn reviewed_directory_matches_exact_expected_core_without_observing_installed_files() {
    for platform in ["linux", "mac-arm64", "win", "mac-x64"] {
        let directory = load(&catalog(), platform).unwrap();
        let value = serde_json::to_value(directory).unwrap();
        assert_eq!(value["evidenceKind"], KIND);
        assert!(value["unavailableReason"].is_null());
        assert_eq!(value["selectedSpec"]["platform"], platform);
        assert_eq!(
            value["selectedSpec"]["dataOrigin"],
            "source-derived-stable-catalog"
        );
        assert!(value["selectedSpec"]["observationStdoutSha256"].is_null());
        for field in [
            "identity",
            "binarySha256",
            "observationScope",
            "byteIdentityScope",
        ] {
            assert!(
                value.get(field).is_none(),
                "data must not impersonate {field}"
            );
        }
    }
}

#[test]
fn every_directory_profile_keeps_dynamic_template_fields_unknown_and_stable_semantics() {
    for platform in ["linux", "mac-arm64", "win", "mac-x64"] {
        let doc = load(&catalog(), platform).unwrap().document.unwrap();
        for profile in &doc.profiles {
            assert!(profile.client.is_none());
            assert!(profile.template_version.is_none());
            assert!(profile.template_offers_x25519_mlkem768.is_none());
        }
        let chrome = doc.profiles.iter().find(|p| p.id == "chrome_155").unwrap();
        assert_eq!(chrome.display_name, "Chrome 155");
        assert!(doc.random_semantics.contains("per process"));
        assert!(doc.randomized_semantics.contains("process-scoped seed"));
        assert!(doc
            .negotiation_evidence
            .contains("no runtime or handshake observation"));
    }
}

#[test]
fn missing_platform_and_mismatched_compiled_selection_never_reuse_another_directory() {
    assert!(directory_for(CATALOG, CONTRACT, "unknown", &selected("linux")).is_err());
    for platform in ["linux", "mac-arm64", "win", "mac-x64"] {
        let mut spec = selected(platform);
        let core_name = if platform == "win" {
            "sing-box.exe"
        } else {
            "sing-box"
        };
        spec.files
            .iter_mut()
            .find(|file| file.name == core_name)
            .unwrap()
            .sha256 = "0".repeat(64);
        assert!(directory_for(CATALOG, CONTRACT, platform, &spec).is_err());
        spec = selected(platform);
        spec.files
            .iter_mut()
            .find(|file| file.name == core_name)
            .unwrap()
            .bytes += 1;
        assert!(directory_for(CATALOG, CONTRACT, platform, &spec).is_err());
        spec = selected(platform);
        spec.version.push_str("-other");
        assert!(directory_for(CATALOG, CONTRACT, platform, &spec).is_err());
    }
    assert!(directory_for(CATALOG, CONTRACT, "mac-arm64", &selected("linux")).is_err());
    let unavailable = SupportDirectory::unavailable(reject());
    assert!(unavailable.selected_spec.is_none() && unavailable.document.is_none());
}

#[test]
fn catalog_schema_and_unknown_fields_fail_closed() {
    let mutations: &[fn(&mut Value)] = &[
        |v| v["schema"] = json!("future"),
        |v| v["extra"] = json!(true),
        |v| v["bindings"] = json!([]),
    ];
    for mutate in mutations {
        let mut value = catalog();
        mutate(&mut value);
        assert!(load(&value, "linux").is_err());
    }
    assert!(directory_for("{}", CONTRACT, "linux", &selected("linux")).is_err());
    assert!(directory_for(
        &" ".repeat(MAX_CATALOG + 1),
        CONTRACT,
        "linux",
        &selected("linux")
    )
    .is_err());
    let duplicate_key = CATALOG.replacen("{", "{\"schema\":\"duplicate\",", 1);
    assert!(directory_for(&duplicate_key, CONTRACT, "linux", &selected("linux")).is_err());
}

#[test]
fn contract_row_build_fields_are_bound_to_the_directory() {
    let mutations: &[fn(&mut Value)] = &[
        |v| v["target"] = json!("unknown/unknown"),
        |v| v["goVersion"] = json!("go0.0"),
        |v| v["tags"] = json!("with_gvisor"),
        |v| v["sourceCommit"] = json!("0".repeat(40)),
        |v| v["version"] = json!("other"),
        |v| v["core"]["sha256"] = json!("0".repeat(64)),
        |v| v["core"]["extra"] = json!(true),
    ];
    for mutate in mutations {
        for platform in ["linux", "mac-arm64", "win", "mac-x64"] {
            let mut contract: Value = serde_json::from_str(CONTRACT).unwrap();
            mutate(&mut contract["platforms"][platform]);
            let raw = contract.to_string();
            assert!(directory_for(CATALOG, &raw, platform, &selected(platform)).is_err());
        }
    }
}

#[test]
fn bundled_support_table_lists_exactly_the_recognized_profiles() {
    use polaris_config_engine::user_config::utls::{LEGACY_CHROME_ALIASES, SUPPORTED_PROFILES};
    let support = serde_json::from_str::<Catalog>(CATALOG)
        .unwrap()
        .stable_support;
    let aliases: Vec<&str> = support
        .legacy_chrome_aliases
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(aliases, LEGACY_CHROME_ALIASES);
    let mut listed: Vec<&str> = support.profiles.iter().map(|p| p.id.as_str()).collect();
    listed.extend(&aliases);
    listed.sort_unstable();
    let mut recognized = SUPPORTED_PROFILES.to_vec();
    recognized.sort_unstable();
    assert_eq!(listed, recognized);
    assert_eq!(support.default_fingerprint, "chrome");
    for profile in &support.profiles {
        let selection = match profile.id.as_str() {
            "random" => "process-browser",
            "randomized" => "process-seeded-generator",
            _ => "profile",
        };
        assert_eq!(profile.selection, selection, "{}", profile.id);
    }
}

#[test]
fn compiled_directory_cache_does_not_acquire_execution_evidence() {
    assert!(std::ptr::eq(expected_tls_support(), expected_tls_support()));
    let value = serde_json::to_value(expected_tls_support()).unwrap();
    assert_eq!(value["evidenceKind"], KIND);
    assert!(value.get("identity").is_none());
}
