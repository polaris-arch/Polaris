use super::super::*;
use polaris_singbox_grpc::daemon::{RuleSetLoadStatus, RuleSetStatusResponse};

#[test]
fn rule_content_scope_and_ack_are_explicit() {
    let old = BTreeMap::from([
        ("a.json".into(), "old".into()),
        ("a.dns.json".into(), "old".into()),
    ]);
    let mut new = old.clone();
    new.insert("a.json".into(), "new".into());
    assert_eq!(
        single_rule_content_update(&old, &new),
        Some(("a.json", "new"))
    );
    new.insert("a.dns.json".into(), "new".into());
    assert!(single_rule_content_update(&old, &new).is_none());
    new.remove("a.dns.json");
    assert!(single_rule_content_update(&old, &new).is_none());
    let mut status = RuleSetStatusResponse {
        instance_started_at_unix_nano: 42,
        rule_sets: vec![RuleSetLoadStatus {
            tag: "custom-rule-a".into(),
            active_digest: "new".into(),
            revision: 1,
            watcher_state: "watching".into(),
            last_error: String::new(),
            closed: false,
        }],
    };
    assert!(rule_content_acknowledged(
        &status,
        "custom-rule-a",
        "new",
        42
    ));
    assert!(!rule_content_acknowledged(
        &status,
        "custom-rule-a",
        "old",
        42
    ));
    assert!(!rule_content_acknowledged(
        &status,
        "custom-rule-a",
        "new",
        43
    ));
    status.rule_sets[0].watcher_state = "failed".into();
    assert!(!rule_content_acknowledged(
        &status,
        "custom-rule-a",
        "new",
        42
    ));
    status.rule_sets[0].watcher_state = "watching".into();
    status.rule_sets[0].closed = true;
    assert!(!rule_content_acknowledged(
        &status,
        "custom-rule-a",
        "new",
        42
    ));
}

#[test]
fn tailnet_managed_source_ack_is_exact_and_bound_to_one_graph() {
    use polaris_singbox_grpc::daemon::RuntimeIdentity;
    let a = polaris_updater::sha256_hex(br#"{"version":1,"rules":[]}"#);
    let b =
        polaris_updater::sha256_hex(br#"{"version":1,"rules":[{"ip_cidr":["100.64.0.29/32"]}]}"#);
    let expected = BTreeMap::from([("tailnet-a".into(), a), ("tailnet-b".into(), b)]);
    let mut status = RuleSetStatusResponse {
        instance_started_at_unix_nano: 42,
        rule_sets: expected
            .iter()
            .map(|(tag, digest): (&String, &String)| RuleSetLoadStatus {
                tag: tag.clone(),
                active_digest: digest.clone(),
                revision: 2,
                watcher_state: "managed-source".into(),
                ..Default::default()
            })
            .collect(),
    };
    let ack = rule_content_ack_response(&expected, &status, 42, true).unwrap();
    assert_eq!(
        ack,
        RuleContentAck::ManagedSource {
            instance: 42,
            revision: 2,
        },
    );
    assert!(rule_content_ack_response(&expected, &status, 42, false).is_none());
    assert!(rule_content_ack_response(&expected, &status, 43, true).is_none());
    let accepted = RuntimeIdentity {
        incarnation: "current".into(),
        applied_revision: 1,
        effective_digest: "same-config".into(),
    };
    let mut observed = accepted.clone();
    observed.applied_revision = 2;
    assert!(RuleContentAck::matches_route_graph(
        Some(ack),
        &accepted,
        &observed
    ));
    assert!(RuleContentAck::matches_route_graph(
        Some(RuleContentAck::Watching(42)),
        &accepted,
        &accepted
    ));
    assert!(!RuleContentAck::matches_route_graph(
        Some(RuleContentAck::Watching(42)),
        &accepted,
        &observed
    ));
    assert!(!RuleContentAck::matches_route_graph(
        None, &accepted, &observed
    ));
    observed.applied_revision = 3;
    assert!(!RuleContentAck::matches_route_graph(
        Some(ack),
        &accepted,
        &observed
    ));
    observed.applied_revision = 2;
    observed.incarnation = "other".into();
    assert!(!RuleContentAck::matches_route_graph(
        Some(ack),
        &accepted,
        &observed
    ));
    observed.incarnation = accepted.incarnation.clone();
    observed.effective_digest = "other-config".into();
    assert!(!RuleContentAck::matches_route_graph(
        Some(ack),
        &accepted,
        &observed
    ));

    status.rule_sets[1].revision = 3;
    assert!(rule_content_ack_response(&expected, &status, 42, true).is_none());
    status.rule_sets[1].revision = 2;
    status.rule_sets[1].watcher_state = "inline".into();
    assert!(rule_content_ack_response(&expected, &status, 42, true).is_none());
    status.rule_sets[1].watcher_state = "managed-source".into();
    status.rule_sets[1].active_digest.clear();
    assert!(rule_content_ack_response(&expected, &status, 42, true).is_none());
    status.rule_sets.pop();
    assert!(rule_content_ack_response(&expected, &status, 42, true).is_none());
}

#[tokio::test(start_paused = true)]
async fn mobile_tailnet_source_ack_rechecks_one_late_publication() {
    let expected = BTreeMap::from([("tailnet-a".into(), "exact-source".into())]);
    let start = tokio::time::Instant::now();
    let status = |_| async {
        let published = start.elapsed() >= Duration::from_millis(3500);
        Ok::<_, ()>(RuleSetStatusResponse {
            instance_started_at_unix_nano: 42,
            rule_sets: vec![RuleSetLoadStatus {
                tag: "tailnet-a".into(),
                active_digest: if published {
                    "exact-source"
                } else {
                    "older-source"
                }
                .into(),
                revision: if published { 2 } else { 1 },
                watcher_state: "managed-source".into(),
                ..Default::default()
            }],
        })
    };
    let first = poll_rule_content_ack(
        &expected,
        None,
        true,
        status,
        || true,
        Duration::from_millis(50),
    )
    .await;
    assert!(matches!(
        first,
        RuleContentProgress::Pending {
            instance: 42,
            revision: 1
        }
    ));
    assert!(start.elapsed() < Duration::from_millis(3500));
    let later = poll_rule_content_ack(
        &expected,
        Some(42),
        true,
        status,
        || true,
        Duration::from_millis(250),
    )
    .await;
    assert!(matches!(
        later,
        RuleContentProgress::Acknowledged(RuleContentAck::ManagedSource {
            instance: 42,
            revision: 2
        })
    ));
    let stale = poll_rule_content_ack(
        &expected,
        Some(42),
        true,
        status,
        || false,
        Duration::from_millis(250),
    )
    .await;
    assert!(matches!(stale, RuleContentProgress::Unavailable));
}

#[cfg(unix)]
#[test]
fn runtime_config_atomic_replacement_is_private_and_preserves_link_targets() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = std::env::temp_dir().join(format!(
        "polaris-private-{}",
        polaris_store::fs::random_tmp_suffix()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = dir.join("runtime.json");
    let target = dir.join("unrelated.json");
    std::fs::write(&target, "unrelated").unwrap();
    std::fs::write(&runtime, "old secret").unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o644)).unwrap();
    write_private_runtime_config(&runtime, "synthetic secret").unwrap();
    assert_eq!(
        std::fs::metadata(&runtime).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    std::fs::remove_file(&runtime).unwrap();
    symlink(&target, &runtime).unwrap();
    write_private_runtime_config(&runtime, "next secret").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "unrelated");
    assert!(!std::fs::symlink_metadata(&runtime)
        .unwrap()
        .file_type()
        .is_symlink());
    std::fs::remove_file(&runtime).unwrap();
    std::fs::hard_link(&target, &runtime).unwrap();
    write_private_runtime_config(&runtime, "third secret").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "unrelated");
    let alias = dir.join("alias");
    symlink(&dir, &alias).unwrap();
    assert!(write_private_runtime_config(&alias.join("secret.json"), "no").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
