use super::*;

#[cfg(unix)]
#[tokio::test]
async fn actual_query_is_bounded_and_bound_to_exact_selected_file() {
    let dir = std::env::temp_dir().join(format!("polaris-tls-denial-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("sing-box");
    let marker = dir.join("executed");
    crate::test_support::write_executable_stand_in(
        &path,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    let snapshot = query_cli(&path).await;
    assert!(snapshot.document.is_none());
    assert!(snapshot.binary_sha256.is_none());
    assert!(
        !marker.exists(),
        "a foreign same-named candidate must have zero query births"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn file_proof_rejects_atomic_replacement_even_with_equal_length_and_restored_mtime() {
    let dir = std::env::temp_dir().join(format!("polaris-tls-replace-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("sing-box");
    std::fs::write(&path, b"original").unwrap();
    assert!(open_observation(&path).await.is_err());
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let other = dir.join("other");
    std::fs::write(&other, b"replaced").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&other)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    std::fs::rename(other, &path).unwrap();
    assert!(open_observation(&path).await.is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn transient_failure_retries_the_same_bytes_after_recovery_without_rehashing_or_spawning_on_every_read(
) {
    let dir =
        std::env::temp_dir().join(format!("polaris-tls-cache-denial-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("sing-box");
    let marker = dir.join("attempts");
    crate::test_support::write_executable_stand_in(
        &path,
        format!("#!/bin/sh\nprintf x >> '{}'\n", marker.display()),
    );
    let cache = CliProbeCache::new();
    for _ in 0..3 {
        let snapshot = cache
            .probe_at(&path, std::time::Instant::now(), ProbeFile::ScriptFixture)
            .await;
        assert!(snapshot.document.is_none());
        assert!(cache.observed(&path).is_none());
    }
    assert!(
        !marker.exists(),
        "query retries may not bypass executable admission"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_explicit_old_cli_dispatch_rejection_is_stable_absence() {
    assert!(unsupported_capability_command(
        "",
        "Error: unknown command \"tls-fingerprints\" for \"sing-box tools\""
    ));
    assert!(unsupported_capability_command(
        "No help topic for 'tls-fingerprints'",
        ""
    ));
    for transient in [
        "validation admission is closing",
        "cleanup remains unconfirmed",
        "permission denied",
        "query timed out",
        "unexpected exit 7",
    ] {
        assert!(!unsupported_capability_command("", transient));
    }
}

#[tokio::test]
async fn missing_cli_observation_preserves_the_unavailable_snapshot() {
    let dir = std::env::temp_dir().join(format!("polaris-tls-missing-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("missing-core");
    let unavailable = probe_cli_observation(&path).await.unwrap_err();
    assert!(unavailable.unavailable_reason.is_some());
    assert!(unavailable.binary_sha256.is_none());
    assert!(unavailable.document.is_none());
    assert_eq!(
        serde_json::to_value(unavailable.as_ref()).unwrap(),
        serde_json::to_value(probe_cli(&path).await).unwrap(),
        "the boxed failure must retain the complete legacy Snapshot payload"
    );
    std::fs::remove_dir(dir).unwrap();
}

#[tokio::test]
async fn app_business_observation_fixture_cannot_reach_the_native_query_factory() {
    let dir = crate::test_support::TestDir::new("polaris-tls-business-observation-");
    let path = dir.path().join("fixture-core");
    let marker = dir.path().join("must-not-exist");
    std::fs::write(
        &path,
        format!("#!/bin/sh\nprintf spawned > '{}'\n", marker.display()),
    )
    .unwrap();
    let entry = cache_fixture_observation(&path);
    assert!(entry.still_current());
    assert!(entry.admission.inventory_execution().is_err());
    let result = query_observation(&entry).await;
    assert!(result.snapshot.document.is_none());
    assert!(!marker.exists());
}
