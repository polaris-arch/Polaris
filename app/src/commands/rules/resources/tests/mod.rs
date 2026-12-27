// SRS magic, version, and a zlib stream containing a zero rule count.
const EMPTY_SRS_V1: &[u8] = b"SRS\x01\x78\x9c\x63\x00\x00\x00\x01\x00\x01";
const EMPTY_SRS_V2: &[u8] = b"SRS\x02\x78\x9c\x63\x00\x00\x00\x01\x00\x01";

mod builtin_update_tests;
mod gh_proxy_tests;

mod resource_delete_tests;

mod resource_download_tests;

mod catalog_tests;

mod manual_update_tests;

mod download_identity_regressions;

#[test]
fn referenced_resources_follow_the_lookup_for_each_plane() {
    use super::{find_builtin, referenced_resource_check, RuleCondition, RuleType};

    let directory = tempfile::tempdir().unwrap();
    let runtime = directory.path().join("rules");
    let downloads = directory.path().join("rule-resource");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::create_dir(&downloads).unwrap();
    let bundled_path = runtime.join(find_builtin("geosite-cn").unwrap().file_name);
    std::fs::write(&bundled_path, EMPTY_SRS_V1).unwrap();
    let config = serde_json::json!({
        "ruleResources": [{
            "id": "geosite-cn", "name": "CN", "category": "geosite", "sourceUrl": "",
            "fileName": "cn.json", "format": "source", "size": 25, "downloadedAt": ""
        }]
    });
    let condition = |type_field, value: &str| RuleCondition {
        type_field,
        values: vec![value.into()],
    };
    let bundled = condition(RuleType::RuleSet, "res:builtin:geosite-cn");
    let downloaded = condition(RuleType::RuleSet, "res:geosite-cn");
    let geosite = condition(RuleType::Geosite, " CN ");
    let mut check = referenced_resource_check(directory.path(), &config).unwrap();
    assert!(check(&bundled, false));
    assert!(check(&bundled, true));
    assert!(!check(&downloaded, false));
    assert!(!check(&downloaded, true));
    assert!(check(&geosite, false));

    std::fs::remove_file(bundled_path).unwrap();
    std::fs::write(downloads.join("cn.json"), br#"{"version":3,"rules":[]}"#).unwrap();
    let mut check = referenced_resource_check(directory.path(), &config).unwrap();
    assert!(!check(&bundled, false));
    assert!(check(&bundled, true));
    assert!(check(&downloaded, false));
    assert!(check(&downloaded, true));
    assert!(check(&geosite, true));
}
