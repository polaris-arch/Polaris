use super::{verify_writer_census, WriterNodeScope, WriterRunScope};

fn scope(family: &str) -> (String, String, String) {
    // Pure census fixtures still obey the host's absolute-path syntax.
    let root = if cfg!(windows) { r"C:\state" } else { "/state" };
    let directory = std::path::Path::new(root).join(family).join("node");
    let file = directory.join("tailscaled.state");
    (
        "ts".into(),
        directory.to_string_lossy().into_owned(),
        file.to_string_lossy().into_owned(),
    )
}

fn run(nonce: char, terminal: bool) -> WriterRunScope {
    let (tag, directory, file) = scope("tailscale");
    WriterRunScope {
        nonce: nonce.to_string().repeat(64),
        digest: "d".repeat(64),
        terminal,
        complete: true,
        nodes: vec![WriterNodeScope {
            tag,
            directory,
            file,
            terminal,
        }],
    }
}

#[test]
fn refreshed_original_accepts_reload_stop_while_start_only_census_rejects_it() {
    let original = vec![run('a', true), run('b', false)];
    let terminal = vec![run('a', true), run('b', true)];
    let expected = vec![scope("tailscale")];
    assert!(verify_writer_census(&original, &terminal, &"d".repeat(64), &expected, &Default::default()).is_ok());
    assert!(verify_writer_census(&original[..1], &terminal, &"d".repeat(64), &expected, &Default::default()).is_err());
    assert!(verify_writer_census(&original, &terminal[1..], &"d".repeat(64), &expected, &Default::default()).is_err());
    let mut unknown = terminal.clone();
    unknown[0].terminal = false;
    assert!(verify_writer_census(&original, &unknown, &"d".repeat(64), &expected, &Default::default()).is_err());

    // The startup node drained before Stop, a hot node is still active, and
    // a submitted but rejected constructor may contribute an empty final row.
    let submitted = "e".repeat(64);
    let mut hot = run('c', false);
    hot.digest = submitted.clone();
    let start_digest = &original[0].digest;
    let before = vec![original[0].clone(), hot.clone()];
    hot.terminal = true;
    hot.nodes[0].terminal = true;
    let mut rejected = run('f', true);
    rejected.digest = submitted.clone();
    rejected.nodes.clear();
    let mut after = vec![original[0].clone(), hot, rejected];
    let digests = std::collections::BTreeSet::from([submitted]);
    assert!(verify_writer_census(&before, &after, start_digest, &expected, &digests).is_ok());
    after[2].digest = "b".repeat(64);
    assert!(verify_writer_census(&before, &after, start_digest, &expected, &digests).is_err());
    after.truncate(1);
    assert!(verify_writer_census(&before, &after, start_digest, &expected, &digests).is_err());
}

#[test]
fn same_digest_physical_to_logical_history_keeps_each_nonce_scope() {
    let mut historical = run('a', true);
    let (_, directory, file) = scope("tailscale-g4-v1");
    historical.nodes[0].directory = directory;
    historical.nodes[0].file = file;
    let original = vec![historical.clone(), run('b', false)];
    let terminal = vec![historical, run('b', true)];
    let expected = vec![scope("tailscale")];
    assert!(verify_writer_census(&original, &terminal, &"d".repeat(64), &expected, &Default::default()).is_ok());
    let mut rewritten = terminal.clone();
    rewritten[0].nodes = rewritten[1].nodes.clone();
    assert!(verify_writer_census(&original, &rewritten, &"d".repeat(64), &expected, &Default::default()).is_err());
    let old_scope = vec![scope("tailscale-g4-v1")];
    assert!(verify_writer_census(&original, &terminal, &"d".repeat(64), &old_scope, &Default::default()).is_err());
    let mut missing = terminal.clone();
    missing.remove(0);
    assert!(verify_writer_census(&original, &missing, &"d".repeat(64), &expected, &Default::default()).is_err());
}

#[test]
fn ios_managed_start_keeps_logical_bytes_off_shared_disk() {
    let startup = polaris_source_probe::crate_source_in(
        env!("CARGO_MANIFEST_DIR"),
        "runtime/proxy/startup.rs",
    );
    let startup_compact: String = startup.split_whitespace().collect();
    assert!(startup_compact.contains("start_managed_prepared(&start,measurement.as_ref(),)"));
    assert!(startup_compact.contains(
        "ifwrites_startup_config_file(Platform::parse(&deps.platform)){write_private_runtime_config(config_path,&json)",
    ));
    use crate::runtime::proxy::startup::writes_startup_config_file;
    assert!(!writes_startup_config_file(
        polaris_helper_proto::Platform::Ios
    ));
    assert!(!writes_startup_config_file(
        polaris_helper_proto::Platform::Android
    ));
    assert!(!startup_compact.contains("std::fs::write(config_path,&json)"));
}

#[test]
fn failed_cleanup_refinement_still_dispatches_and_retains_claims() {
    // Source wiring negative control; native tests exercise nonce, reload,
    // dispatch failure/retry and successor rejection. None are run here.
    let source = polaris_source_probe::crate_source_in(
        env!("CARGO_MANIFEST_DIR"),
        "runtime/proxy/process_supervision.rs",
    );
    let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
    let prepare = production
        .find("let target = match &owner.stop_target")
        .unwrap();
    let downgrade = production[prepare..]
        .find("target.without_cleanup_proof()")
        .unwrap()
        + prepare;
    let persist = production[downgrade..]
        .find("*current = owner.clone()")
        .unwrap()
        + downgrade;
    let dispatch = production[persist..]
        .find("stop_target(target).await?")
        .unwrap()
        + persist;
    let retain = production[dispatch..]
        .find("!target.cleanup_proof_eligible()")
        .unwrap()
        + dispatch;
    let release = production[retain..]
        .find("release_tailscale_main_states_if_token")
        .unwrap()
        + retain;
    assert!(
        prepare < downgrade
            && downgrade < persist
            && persist < dispatch
            && dispatch < retain
            && retain < release
    );
    let refinement: String = production[prepare..downgrade].split_whitespace().collect();
    assert!(refinement.contains(".is_err()"));
    assert!(refinement.contains("target.cleanup_proof_eligible()"));
    assert!(refinement.contains("bind_tailscale_main_actual_scope("));
    assert!(!production[prepare..dispatch].contains("owner.ready ="));
}

#[test]
fn production_stop_uses_distinct_stop_target_without_republishing_ready() {
    // Wiring guard only; actual native nonce/reload state-machine tests live
    // beside StopSessionTarget. This is not an executed integration claim.
    let source = polaris_source_probe::crate_source_in(
        env!("CARGO_MANIFEST_DIR"),
        "runtime/proxy/process_supervision.rs",
    );
    let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
    assert!(production.contains("prepare_ready_stop(ready)"));
    assert!(production.contains("prepare_observed_stop(observed)"));
    assert!(production.contains("stop_target(target)"));
    assert!(!production.contains("owner.ready = Some("));
    assert!(polaris_source_probe::crate_source_in(
        env!("CARGO_MANIFEST_DIR"),
        "runtime/proxy/pending_changes.rs"
    )
    .contains("owner.stop_target.as_ref()?"));
    assert!(polaris_source_probe::crate_source_in(
        env!("CARGO_MANIFEST_DIR"),
        "runtime/proxy/prerequisite.rs"
    )
    .contains(".stop_target"));
}
