use super::{super::*, EMPTY_SRS_V1, EMPTY_SRS_V2};

#[test]
fn pure_builtin_manual_update_has_every_builtin_target() {
    let (external, builtins) = manual_update_targets(Vec::new());
    assert!(external.is_empty());
    let expected = builtin_geo_rulesets();
    assert!(!expected.is_empty());
    assert_eq!(
        builtins.iter().map(|b| &b.tag).collect::<Vec<_>>(),
        expected.iter().map(|b| &b.tag).collect::<Vec<_>>()
    );
}

#[test]
fn manual_update_deduplicates_registered_ids_and_builtin_overlap() {
    let first_builtin = builtin_geo_rulesets().remove(0);
    let (external, builtins) = manual_update_targets(vec![
        json!({ "id": builtin_id_for(&first_builtin.tag) }),
        json!({ "id": "external-1" }),
        json!({ "id": "external-1" }),
        json!({ "name": "malformed without id" }),
    ]);
    assert_eq!(external.len(), 2);
    assert_eq!(external[0]["id"], "external-1");
    assert!(external[1].get("id").is_none());
    assert_eq!(builtins.len(), builtin_geo_rulesets().len());
}

use crate::runtime::config::{ConfigManager, Decision};
use crate::test_support::TestDir;
use polaris_net_stack::safe_redirect::{FetchInit, MinimalResponse};

struct PausedResourceHttp {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    body: Vec<u8>,
}
impl PausedResourceHttp {
    fn new() -> Self {
        Self {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            body: EMPTY_SRS_V1.to_vec(),
        }
    }
}
impl HttpClient for PausedResourceHttp {
    async fn fetch(&self, _: &str, _: &FetchInit) -> Result<MinimalResponse, String> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(MinimalResponse {
            status: 200,
            body: self.body.clone(),
            ..Default::default()
        })
    }
}
struct ResourcePublicLookup;
impl DnsLookup for ResourcePublicLookup {
    async fn lookup_all(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(vec!["93.184.216.34".to_owned()])
    }
}
#[derive(Default)]
struct ResourceSink(Mutex<Vec<Value>>);
impl ProgressSink for ResourceSink {
    fn emit(&self, frame: Value) {
        self.0.lock().unwrap().push(frame);
    }
}
impl ResourceSink {
    fn statuses(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|f| f["status"].as_str().unwrap().to_owned())
            .collect()
    }
}
fn registered_fixture() -> (TestDir, ConfigManager, RuleResource) {
    let dir = TestDir::new("polaris-resource-commit-");
    let manager = ConfigManager::new(dir.clone());
    let resource: RuleResource = serde_json::from_value(json!({
        "id":format!("res_{}", new_uuid()), "name":"Original", "category":"custom",
        "sourceUrl":"https://example.com/original.srs", "fileName":"original.srs",
        "format":"binary", "size":EMPTY_SRS_V2.len(), "downloadedAt":"before"
    }))
    .unwrap();
    manager
        .update(|cfg| {
            cfg["ruleResources"] = json!([resource]);
            Decision::Write(())
        })
        .unwrap();
    let res_dir = dir.path().join("rule-resource");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(res_dir.join(&resource.file_name), EMPTY_SRS_V2).unwrap();
    (dir, manager, resource)
}

#[test]
fn registered_resource_inspection_rejects_corrupt_payloads_with_valid_envelopes() {
    let (dir, _manager, mut resource) = registered_fixture();
    let path = dir.path().join("rule-resource").join(&resource.file_name);
    let bytes = EMPTY_SRS_V2;
    assert!(resource_payload_usable(&path, RuleResourceFormat::Binary));

    // A valid external replacement may differ from the size last downloaded.
    resource.size = bytes.len() as u64 + 1;
    assert!(!resource_cache_allows_304(&path, &resource));
    assert!(resource_payload_usable(&path, RuleResourceFormat::Binary));

    let mut corrupt = bytes.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    std::fs::write(&path, corrupt).unwrap();
    assert!(resource_file_usable(&path, RuleResourceFormat::Binary));
    assert!(!resource_payload_usable(&path, RuleResourceFormat::Binary));
}

#[tokio::test]
async fn registered_refresh_only_accepts_304_for_a_usable_local_copy() {
    // A valid empty rule set with an uncompressed zlib block is long enough to
    // lose its final byte while keeping the entire envelope intact.
    const SRS: &[u8] = b"SRS\x02\x78\x01\x01\x01\x00\xfe\xff\x00\x00\x01\x00\x01";
    const ETAG: &str = "\"fixture\"";
    const MODIFIED: &str = "Mon, 01 Dec 2025 00:00:00 GMT";

    struct ConditionalSource(bool);
    impl HttpClient for ConditionalSource {
        async fn fetch(&self, _: &str, init: &FetchInit) -> Result<MinimalResponse, String> {
            let header = |name: &str| {
                init.headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
            };
            let etag = header("if-none-match");
            assert_eq!(etag, self.0.then_some(ETAG));
            assert_eq!(header("if-modified-since"), self.0.then_some(MODIFIED));
            Ok(if etag.is_some() {
                MinimalResponse {
                    status: 304,
                    ..Default::default()
                }
            } else {
                MinimalResponse {
                    status: 200,
                    headers: vec![("etag".into(), ETAG.into())],
                    body: SRS.to_vec(),
                    ..Default::default()
                }
            })
        }
    }
    impl DnsLookup for ConditionalSource {
        async fn lookup_all(&self, host: &str) -> Result<Vec<String>, String> {
            ResourcePublicLookup.lookup_all(host).await
        }
    }

    let truncated = &SRS[..SRS.len() - 1];
    let mut corrupt = SRS.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    for (case, disk) in [
        ("unchanged", Some(SRS)),
        ("missing", None),
        ("invalid header", Some(b"SRSbroken".as_slice())),
        ("truncated payload", Some(truncated)),
        ("corrupt checksum", Some(corrupt.as_slice())),
    ] {
        let (dir, manager, mut resource) = registered_fixture();
        let res_dir = dir.path().join("rule-resource");
        let registered = res_dir.join(&resource.file_name);
        resource.etag = Some(ETAG.into());
        resource.last_modified = Some(MODIFIED.into());
        resource.size = SRS.len() as u64;
        let expected = json!(resource);
        manager
            .update(|config| {
                config["ruleResources"] = json!([expected]);
                Decision::Write(())
            })
            .unwrap();
        match disk {
            Some(bytes) => std::fs::write(&registered, bytes).unwrap(),
            None => std::fs::remove_file(&registered).unwrap(),
        }
        let unchanged = disk == Some(SRS);
        let mut batch = RegisteredResourceBatch::default();
        batch
            .fetch(
                &ResourceSink::default(),
                &ConditionalSource(unchanged),
                plan_from_resource(&resource),
                &res_dir,
                Some(expected.clone()),
            )
            .await;
        let [RegisteredBatchItem::Download { outcome, .. }] = batch.items.as_slice() else {
            panic!("expected one completed download");
        };
        let saved = match (unchanged, &**outcome) {
            (true, DownloadOutcome::NotModified(same)) => {
                assert_eq!(same.file_name, resource.file_name);
                assert_eq!(same.last_modified.as_deref(), Some(MODIFIED));
                same
            }
            (
                false,
                DownloadOutcome::Stored {
                    resource: repaired, ..
                },
            ) => repaired,
            _ => panic!("unexpected response for {case}"),
        };
        assert_eq!(saved.id, resource.id);
        assert_eq!(saved.etag.as_deref(), Some(ETAG));
        assert_eq!(std::fs::read(res_dir.join(&saved.file_name)).unwrap(), SRS);
        let (_, edit) = manager
            .prepare_config_edit(|config| {
                Decision::Write(register_staged_download(config, Some(&expected), saved).unwrap())
            })
            .unwrap();
        assert!(manager
            .commit_prepared_config_edit(&edit.unwrap(), || true, |_| {})
            .unwrap()
            .is_some());
        assert_eq!(manager.current().unwrap()["ruleResources"], json!([saved]));
    }
}

fn guarded_test_commit(
    manager: &ConfigManager,
    expected: &RuleResource,
    downloaded: &mut RuleResource,
    staged: &Path,
    res_dir: &Path,
) -> Result<(), String> {
    let (result, _) = manager
        .update(|cfg| {
            match commit_registered_resource(cfg, expected, downloaded, staged, res_dir) {
                Ok(_) => Decision::Write(Ok(())),
                Err(error) => Decision::Skip(Err(error)),
            }
        })
        .map_err(|error| error.to_string())?;
    result
}

#[tokio::test]
async fn delayed_registered_refresh_cannot_resurrect_deleted_or_changed_resource() {
    for change in ["delete", "source", "file", "metadata"] {
        let (dir, manager, resource) = registered_fixture();
        let res_dir = dir.path().join("rule-resource");
        let plan = plan_from_resource(&resource);
        let http = PausedResourceHttp::new();
        let sink = ResourceSink::default();
        let download = download_registered_resource(
            &sink,
            &http,
            &ResourcePublicLookup,
            &plan,
            &res_dir,
            |downloaded, staged| {
                guarded_test_commit(&manager, &resource, downloaded, staged, &res_dir)
            },
        );
        let edit = async {
            http.entered.notified().await;
            manager
                .update(|cfg| {
                    match change {
                        "delete" => cfg["ruleResources"] = json!([]),
                        "source" => {
                            cfg["ruleResources"][0]["sourceUrl"] =
                                json!("https://example.com/new.srs")
                        }
                        "file" => cfg["ruleResources"][0]["fileName"] = json!("replacement.srs"),
                        _ => cfg["ruleResources"][0]["downloadedAt"] = json!("newer-refresh"),
                    }
                    Decision::Write(())
                })
                .unwrap();
            if change == "delete" {
                std::fs::remove_file(res_dir.join(&resource.file_name)).unwrap();
            } else {
                std::fs::write(res_dir.join(&resource.file_name), b"SRS-newer-owner").unwrap();
            }
            let edited = manager.load_full().unwrap();
            http.release.notify_one();
            edited
        };
        let (outcome, edited) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(download, edit)
        })
        .await
        .expect("delayed refresh must settle after response release");
        assert!(
            matches!(
                outcome,
                DownloadOutcome::Failed {
                    code: ERR_RESOURCE_WRITE_FAILED,
                    ..
                }
            ),
            "{change}"
        );
        assert_eq!(manager.load_full().unwrap(), edited);
        assert_eq!(sink.statuses(), ["downloading", "error"]);
        assert_eq!(
            std::fs::read_dir(res_dir.join(".update")).unwrap().count(),
            0
        );
        if change == "delete" {
            assert!(!res_dir.join(&resource.file_name).exists());
        } else {
            assert_eq!(
                std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
                b"SRS-newer-owner"
            );
        }
    }
}

#[tokio::test]
async fn changed_registered_refresh_publishes_new_path_before_done_and_rejects_older_metadata() {
    let (dir, manager, resource) = registered_fixture();
    let res_dir = dir.path().join("rule-resource");
    let plan = plan_from_resource(&resource);
    let mut invalid = PausedResourceHttp::new();
    // A damaged download can keep the same header and length as a healthy SRS.
    *invalid.body.last_mut().unwrap() ^= 1;
    invalid.release.notify_one();
    let reject_sink = ResourceSink::default();
    let before = manager.load_full().unwrap();
    let rejected = download_registered_resource(
        &reject_sink,
        &invalid,
        &ResourcePublicLookup,
        &plan,
        &res_dir,
        |_, _| panic!("malformed resource cannot publish or update metadata"),
    )
    .await;
    assert!(matches!(
        rejected,
        DownloadOutcome::Failed {
            code: ERR_RESOURCE_DOWNLOAD_FAILED,
            ..
        }
    ));
    assert_eq!(manager.load_full().unwrap(), before);
    assert_eq!(
        std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
        EMPTY_SRS_V2
    );
    assert_eq!(reject_sink.statuses(), ["downloading", "error"]);
    assert_eq!(
        std::fs::read_dir(res_dir.join(".update")).unwrap().count(),
        0
    );

    let http = PausedResourceHttp::new();
    http.release.notify_one();
    let sink = ResourceSink::default();
    let outcome = download_registered_resource(
        &sink,
        &http,
        &ResourcePublicLookup,
        &plan,
        &res_dir,
        |downloaded, staged| {
            assert_eq!(
                std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
                EMPTY_SRS_V2
            );
            assert_eq!(sink.statuses(), ["downloading"]);
            guarded_test_commit(&manager, &resource, downloaded, staged, &res_dir)?;
            assert_eq!(
                std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
                EMPTY_SRS_V2
            );
            assert_ne!(downloaded.file_name, resource.file_name);
            assert_eq!(
                std::fs::read(res_dir.join(&downloaded.file_name)).unwrap(),
                EMPTY_SRS_V1
            );
            assert_eq!(
                manager.load_full().unwrap()["ruleResources"][0],
                json!(downloaded)
            );
            Ok(())
        },
    )
    .await;
    assert!(matches!(
        outcome,
        DownloadOutcome::Stored {
            existed_before: true,
            ..
        }
    ));
    assert_eq!(sink.statuses(), ["downloading", "done"]);
    assert_eq!(
        std::fs::read_dir(res_dir.join(".update")).unwrap().count(),
        0
    );
    // A second response that captured the original record cannot replace the newer commit.
    let stale = res_dir.join("late.srs");
    std::fs::write(&stale, b"SRS-late").unwrap();
    assert!(
        guarded_test_commit(&manager, &resource, &mut resource.clone(), &stale, &res_dir).is_err()
    );
    assert_eq!(
        std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
        EMPTY_SRS_V2
    );
}

#[tokio::test]
async fn registered_refresh_publish_failure_never_reports_done_or_changes_metadata() {
    let (dir, manager, resource) = registered_fixture();
    let res_dir = dir.path().join("rule-resource");
    let live = res_dir.join(&resource.file_name);
    std::fs::remove_file(&live).unwrap();
    std::fs::create_dir(&live).unwrap();
    std::fs::write(live.join("keep"), b"keep").unwrap();
    let before = manager.load_full().unwrap();
    let http = PausedResourceHttp::new();
    http.release.notify_one();
    let sink = ResourceSink::default();
    let plan = plan_from_resource(&resource);
    let outcome = download_registered_resource(
        &sink,
        &http,
        &ResourcePublicLookup,
        &plan,
        &res_dir,
        |downloaded, staged| {
            std::fs::remove_file(staged).unwrap();
            guarded_test_commit(&manager, &resource, downloaded, staged, &res_dir)
        },
    )
    .await;
    assert!(matches!(outcome, DownloadOutcome::Failed { .. }));
    assert_eq!(manager.load_full().unwrap(), before);
    assert_eq!(std::fs::read(live.join("keep")).unwrap(), b"keep");
    assert_eq!(sink.statuses(), ["downloading", "error"]);
    assert_eq!(
        std::fs::read_dir(res_dir.join(".update")).unwrap().count(),
        0
    );
}

#[tokio::test]
async fn registered_refresh_cancellation_drops_network_and_staging_without_commit() {
    let (dir, _manager, resource) = registered_fixture();
    let res_dir = dir.path().join("rule-resource");
    let plan = plan_from_resource(&resource);
    let http = PausedResourceHttp::new();
    let sink = ResourceSink::default();
    let download = download_registered_resource(
        &sink,
        &http,
        &ResourcePublicLookup,
        &plan,
        &res_dir,
        |_, _| panic!("cancelled refresh cannot commit"),
    );
    let cancel = async {
        http.entered.notified().await;
        assert_eq!(cancel_inflight(&resource.id), 1);
    };
    let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(download, cancel)
    })
    .await
    .expect("cancellation must settle without releasing the HTTP response");
    assert!(matches!(outcome, DownloadOutcome::Cancelled));
    assert_eq!(sink.statuses(), ["downloading", "cancelled"]);
    assert_eq!(
        std::fs::read(res_dir.join(&resource.file_name)).unwrap(),
        EMPTY_SRS_V2
    );
    assert_eq!(
        std::fs::read_dir(res_dir.join(".update")).unwrap().count(),
        0
    );
}

#[test]
fn only_changed_runtime_resources_request_apply() {
    let (dir, manager, resource) = registered_fixture();
    let mut config = manager.load_full().unwrap();
    let res_dir = dir.path().join("rule-resource");
    let live = res_dir.join(&resource.file_name);
    let stage = res_dir.join("fixture.srs");
    let mut downloaded = resource.clone();
    downloaded.downloaded_at = "after".into();

    let rule = json!({
        "id": "active", "type": "ruleSet", "values": [format!("res:{}", resource.id)],
        "action": "block", "enabled": true,
    });
    config["proxyMode"] = json!("smart");
    config["trafficRules"] = json!([rule]);
    std::fs::write(&stage, EMPTY_SRS_V2).unwrap();
    let apply =
        commit_registered_resource(&mut config, &resource, &mut downloaded, &stage, &res_dir)
            .unwrap();
    assert!(!apply);
    assert!(
        stage.is_file(),
        "equal content must not replace the live file"
    );
    assert_eq!(config["ruleResources"][0]["downloadedAt"], "after");
    assert_eq!(downloaded.file_name, resource.file_name);

    config["proxyMode"] = json!("global");
    assert!(!resource_affects_runtime(&config, &resource));
    config["proxyMode"] = json!("smart");
    config["trafficRules"][0]["enabled"] = json!(false);
    assert!(!resource_affects_runtime(&config, &resource));
    config["trafficRules"][0]["enabled"] = json!(true);
    std::fs::write(&stage, EMPTY_SRS_V1).unwrap();
    let mut next = downloaded.clone();
    let apply =
        commit_registered_resource(&mut config, &downloaded, &mut next, &stage, &res_dir).unwrap();
    assert!(apply);
    assert_eq!(std::fs::read(&live).unwrap(), EMPTY_SRS_V2);
    assert_ne!(next.file_name, downloaded.file_name);
    assert_eq!(
        std::fs::read(res_dir.join(&next.file_name)).unwrap(),
        EMPTY_SRS_V1
    );

    config["proxyMode"] = json!("direct");
    config["dnsRules"] = json!([{
        "id": "active-dns", "type": "ruleSet",
        "values": [format!(" res:{} ", resource.id)], "action": "direct",
        "effects": {"dns": {"resolver": "direct", "answerMode": "real"}}, "enabled": true,
    }]);
    assert!(resource_affects_runtime(&config, &resource));
}

#[test]
fn resource_apply_batch_only_spans_its_own_contiguous_commits() {
    let save = |before: &str, after: &str, revision, intent, apply| ResourceSave {
        previous: json!({"source": before}),
        candidate: json!({"source": after}),
        owner: StagedSaveOwner {
            generation: 1,
            intent,
            revision,
        },
        apply,
    };
    let mut batch = ResourceChanges::default();
    batch.record(save("original", "metadata", 1, 0, false));
    assert!(batch.saved);
    assert!(batch.apply.is_none());

    batch.record(save("metadata", "new source", 2, 0, true));
    batch.record(save("new source", "fresh metadata", 3, 0, false));
    let combined = batch.apply.as_ref().unwrap();
    assert_eq!(combined.previous, json!({"source": "metadata"}));
    assert_eq!(combined.candidate, json!({"source": "fresh metadata"}));
    assert_eq!(combined.owner.revision, 3);

    // An external write can save the same bytes with a different revision.
    batch.record(save("fresh metadata", "later source", 5, 0, true));
    assert_eq!(
        batch.apply.as_ref().unwrap().previous,
        json!({"source": "fresh metadata"})
    );
    batch.record(save("later source", "later metadata", 6, 1, false));
    assert!(batch.apply.is_none());
}

#[test]
fn stage_name_collision_never_acquires_or_removes_a_foreign_directory() {
    let dir = TestDir::new("polaris-resource-stage-foreign-");
    let foreign = dir.path().join(".update").join("same-name");
    std::fs::create_dir_all(&foreign).unwrap();
    let keep = foreign.join("foreign.srs");
    std::fs::write(&keep, b"foreign-owner").unwrap();
    let mut names = ["same-name", "new-owned-name"].into_iter();
    let stage = ResourceStageDir::create_with(dir.path(), || {
        names
            .next()
            .expect("must retry the collision exactly once")
            .to_owned()
    })
    .unwrap();
    let owned = stage.0.clone();
    assert_ne!(owned, foreign);
    std::fs::write(owned.join("download.srs"), b"owned").unwrap();
    drop(stage);
    assert!(!owned.exists());
    assert_eq!(std::fs::read(&keep).unwrap(), b"foreign-owner");
    assert!(
        foreign.parent().unwrap().is_dir(),
        "the shared parent is not owned"
    );
}

#[test]
fn concurrent_identical_stage_names_retry_exclusively_and_cleanup_only_their_owner() {
    let dir = TestDir::new("polaris-resource-stage-concurrent-");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let mut workers = Vec::new();
    for worker_id in 0..2 {
        let root = dir.path().to_path_buf();
        let barrier = std::sync::Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            let mut attempts = 0;
            ResourceStageDir::create_with(&root, || {
                attempts += 1;
                if attempts == 1 {
                    // Both workers really try the identical path while both owners
                    // remain alive; UUID probability is irrelevant to this regression.
                    barrier.wait();
                    "same-name".to_owned()
                } else {
                    assert_eq!(attempts, 2, "only the losing worker retries");
                    format!("retry-{worker_id}")
                }
            })
            .unwrap()
        }));
    }
    let second = workers.pop().unwrap().join().unwrap();
    let first = workers.pop().unwrap().join().unwrap();
    assert_ne!(first.0, second.0);
    std::fs::write(first.0.join("download.srs"), b"first").unwrap();
    std::fs::write(second.0.join("download.srs"), b"second").unwrap();
    let first_path = first.0.clone();
    let second_path = second.0.clone();
    drop(first);
    assert!(!first_path.exists());
    assert_eq!(
        std::fs::read(second_path.join("download.srs")).unwrap(),
        b"second"
    );
    drop(second);
    assert!(!second_path.exists());
    assert_eq!(
        std::fs::read_dir(dir.path().join(".update"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn failed_stage_creation_after_a_collision_never_cleans_the_rejected_path() {
    let dir = TestDir::new("polaris-resource-stage-error-");
    let foreign = dir.path().join(".update").join("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("keep"), b"foreign").unwrap();
    let mut names = ["foreign", "invalid\0name"].into_iter();
    let result = ResourceStageDir::create_with(dir.path(), || {
        names
            .next()
            .expect("creation error must return, not retry forever")
            .to_owned()
    });
    assert!(result.is_err());
    assert_eq!(std::fs::read(foreign.join("keep")).unwrap(), b"foreign");
}
