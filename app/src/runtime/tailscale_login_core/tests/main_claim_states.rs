//! Per-node main claim state machine (design-v2 §10.2): runtime reservations,
//! guard withdrawal, arming, settlement and retirement observation.

use super::*;
use serde_json::{json, Value};

fn reg() -> LoginCoreRegistry {
    reg_with(
        fake_spawner(vec![], false, false),
        fake_subscriber(false),
        true,
        Duration::from_secs(60),
    )
}

fn ep(root: &Path, id: &str, tag: &str) -> Value {
    json!({"type":"tailscale", "tag":tag, "state_directory":root.join("tailscale").join(id)})
}

fn txn(generation: u64) -> TxnKey {
    TxnKey {
        transaction_id: format!("txn-{generation}"),
        generation,
    }
}

async fn start_main(
    reg: &LoginCoreRegistry,
    root: &Path,
    gate: &tokio::sync::MutexGuard<'_, ()>,
    endpoints: Vec<Value>,
) -> MainBirthToken {
    let token = reg.mint_main_birth();
    let mut reservation = reg
        .reserve_main_states(
            &json!({ "endpoints": endpoints }),
            root,
            gate,
            token.clone(),
        )
        .await
        .unwrap();
    reservation.arm_external_start();
    token
}

fn reserve(
    reg: &LoginCoreRegistry,
    gate: &tokio::sync::MutexGuard<'_, ()>,
    token: &MainBirthToken,
    key: u64,
    root: &Path,
    added: &[Value],
    removed: &[&str],
) -> Result<RuntimeClaimGuard, ClaimError> {
    let removed: Vec<String> = removed.iter().map(|id| (*id).to_owned()).collect();
    reg.reserve_runtime(gate, token, txn(key), root, added, &removed)
}

/// Reach `Retiring{Pending}` for `id` through an armed removal.
fn retire(
    reg: &LoginCoreRegistry,
    gate: &tokio::sync::MutexGuard<'_, ()>,
    token: &MainBirthToken,
    key: u64,
    root: &Path,
    id: &str,
) {
    let mut guard = reserve(reg, gate, token, key, root, &[], &[id]).unwrap();
    assert_eq!(reg.main_entry_state(id), Some(ClaimStateKind::Committed));
    guard.arm(reg).unwrap();
    assert_eq!(reg.main_entry_state(id), Some(ClaimStateKind::Retiring));
}

async fn login_outcome(reg: &LoginCoreRegistry, root: &Path, id: &str, attempt: &str) -> String {
    reg.prepare(id, attempt).await.unwrap();
    match reg
        .start_attempt(
            &ts_server(id, "node"),
            root,
            request(attempt),
            &|| MainLoginSnapshot {
                alive: true,
                ..Default::default()
            },
            Arc::new(FakeEmitter::default()),
        )
        .await
    {
        StartLoginOutcome::Failed(reason) => reason,
        _ => "other".into(),
    }
}

#[tokio::test]
async fn every_uncommitted_state_fences_writers_and_answers_login_specifically() {
    let spawner = fake_spawner(vec![], false, false);
    let reg = reg_with(
        spawner.clone(),
        fake_subscriber(false),
        true,
        Duration::from_secs(60),
    );
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = start_main(&reg, &root, &gate, vec![ep(&root, "ts1", "one")]).await;
    let mut add = reserve(
        &reg,
        &gate,
        &token,
        1,
        &root,
        &[ep(&root, "ts2", "two")],
        &[],
    )
    .unwrap();
    for id in ["ts1", "ts2"] {
        assert!(reg.state_in_use(id, false));
        assert!(reg.assert_auth_state_available(id, &gate, None).is_err());
        assert_eq!(
            reg.owner_state_under_gate(id, &gate),
            TsRegistryOwnerState::Busy
        );
    }
    drop(gate);
    assert_eq!(
        login_outcome(&reg, &root, "ts2", "a1").await,
        "mainApplyPending"
    );
    add.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(1), Settle::Unknown));
    assert_eq!(
        login_outcome(&reg, &root, "ts2", "a2").await,
        "mainApplyUnconfirmed"
    );
    let gate = reg.state_gate().await;
    retire(&reg, &gate, &token, 2, &root, "ts1");
    assert!(reg.state_in_use("ts1", false));
    drop(gate);
    assert_eq!(
        login_outcome(&reg, &root, "ts1", "a3").await,
        "mainNodeRetiring"
    );
    assert_eq!(spawner.count.load(Ordering::SeqCst), 0);
    let gate = reg.state_gate().await;
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn unarmed_drop_withdraws_created_and_restores_reused_but_armed_drop_retains() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    // A reservation that created the claim also removes it on withdrawal.
    let token = reg.mint_main_birth();
    drop(
        reserve(
            &reg,
            &gate,
            &token,
            1,
            &root,
            &[ep(&root, "ts1", "one")],
            &[],
        )
        .unwrap(),
    );
    assert_eq!(reg.main_entry_state("ts1"), None);
    assert!(reg.assert_main_claims_drained(&gate).is_ok());

    let token = start_main(&reg, &root, &gate, vec![ep(&root, "ts1", "one")]).await;
    // Committed with the same directory and identity is reused untouched.
    drop(
        reserve(
            &reg,
            &gate,
            &token,
            2,
            &root,
            &[ep(&root, "ts1", "one")],
            &[],
        )
        .unwrap(),
    );
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Committed));
    // Retiring{Drained} is reused and restored on withdrawal.
    retire(&reg, &gate, &token, 3, &root, "ts1");
    assert!(reg.observe_runtime_drain(&token, &txn(3), Drain::Drained));
    let reuse = reserve(
        &reg,
        &gate,
        &token,
        4,
        &root,
        &[ep(&root, "ts1", "renamed")],
        &[],
    );
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Reserved));
    drop(reuse.unwrap());
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Retiring));
    // Still Drained, not Pending: the node can be reserved again.
    drop(
        reserve(
            &reg,
            &gate,
            &token,
            5,
            &root,
            &[ep(&root, "ts1", "one")],
            &[],
        )
        .unwrap(),
    );
    // Unarmed removal changes nothing.
    let other = reserve(
        &reg,
        &gate,
        &token,
        6,
        &root,
        &[ep(&root, "ts2", "two")],
        &[],
    )
    .unwrap();
    let mut armed = reserve(
        &reg,
        &gate,
        &token,
        7,
        &root,
        &[ep(&root, "ts3", "three")],
        &[],
    )
    .unwrap();
    armed.arm(&reg).unwrap();
    drop(other);
    drop(armed);
    assert_eq!(reg.main_entry_state("ts2"), None);
    assert_eq!(reg.main_entry_state("ts3"), Some(ClaimStateKind::Reserved));
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn reservation_conflicts_follow_the_transition_table() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = start_main(
        &reg,
        &root,
        &gate,
        vec![
            ep(&root, "committed", "c"),
            ep(&root, "pending", "p"),
            ep(&root, "unknown", "u"),
        ],
    )
    .await;
    let add = |key, id: &str, tag: &str| {
        reserve(&reg, &gate, &token, key, &root, &[ep(&root, id, tag)], &[])
    };
    assert_eq!(
        add(1, "committed", "changed").err(),
        Some(ClaimError::IdentityMismatch)
    );
    // Concurrent reservation of one node: the second transaction waits.
    let first = add(2, "fresh", "f").unwrap();
    assert_eq!(
        add(3, "fresh", "f").err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    let mut first = first;
    first.arm(&reg).unwrap();
    assert_eq!(
        add(4, "fresh", "f").err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    // An unknown add outcome keeps the node busy.
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Unknown));
    assert_eq!(
        reg.main_entry_state("fresh"),
        Some(ClaimStateKind::Unconfirmed)
    );
    assert_eq!(
        add(5, "fresh", "f").err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    // Re-adding a retiring node depends on its drain.
    retire(&reg, &gate, &token, 6, &root, "pending");
    assert_eq!(
        add(7, "pending", "p").err(),
        Some(ClaimError::Busy(BusyReason::RetirementPending))
    );
    retire(&reg, &gate, &token, 8, &root, "unknown");
    assert!(reg.observe_runtime_drain(&token, &txn(8), Drain::Unknown));
    assert_eq!(
        add(9, "unknown", "u").err(),
        Some(ClaimError::RetirementUnknown)
    );
    // Unknown is terminal for observation.
    assert!(!reg.observe_runtime_drain(&token, &txn(8), Drain::Drained));
    assert_eq!(
        add(10, "unknown", "u").err(),
        Some(ClaimError::RetirementUnknown)
    );
    // Removing a node whose add is unsettled waits too.
    assert_eq!(
        reserve(&reg, &gate, &token, 11, &root, &[], &["fresh"]).err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    // A transient login core owns the node.
    reg.register_inflight_for_test("login", 4242);
    assert_eq!(
        add(12, "login", "l").err(),
        Some(ClaimError::Busy(BusyReason::LoginInFlight))
    );
    reg.deregister_inflight_for_test("login");
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn multi_node_reservation_is_all_or_nothing() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = start_main(&reg, &root, &gate, vec![ep(&root, "ts1", "one")]).await;
    let busy = reserve(
        &reg,
        &gate,
        &token,
        1,
        &root,
        &[ep(&root, "ts2", "two")],
        &[],
    )
    .unwrap();
    let result = reserve(
        &reg,
        &gate,
        &token,
        2,
        &root,
        &[ep(&root, "ts3", "three"), ep(&root, "ts2", "two")],
        &["ts1"],
    );
    assert_eq!(
        result.err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    assert_eq!(reg.main_entry_state("ts3"), None);
    let invalid = json!({"type":"tailscale", "state_directory":root.join("other/ts4")});
    assert!(matches!(
        reserve(
            &reg,
            &gate,
            &token,
            3,
            &root,
            &[ep(&root, "ts5", "five"), invalid],
            &[]
        ),
        Err(ClaimError::Invalid(_))
    ));
    assert_eq!(reg.main_entry_state("ts5"), None);
    drop(busy);
    // Nothing retired either: the full reservation now succeeds.
    let mut guard = reserve(
        &reg,
        &gate,
        &token,
        4,
        &root,
        &[ep(&root, "ts3", "three")],
        &["ts1"],
    )
    .unwrap();
    guard.arm(&reg).unwrap();
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Retiring));
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn settlement_moves_only_its_own_armed_transaction() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = start_main(
        &reg,
        &root,
        &gate,
        vec![ep(&root, "old", "o"), ep(&root, "kept", "k")],
    )
    .await;
    // Unarmed reservations cannot be settled.
    let unarmed = reserve(&reg, &gate, &token, 1, &root, &[ep(&root, "a", "a")], &[]).unwrap();
    assert!(!reg.settle_runtime(&token, &txn(1), Settle::Committed));
    drop(unarmed);
    // Committed.
    let mut guard = reserve(&reg, &gate, &token, 2, &root, &[ep(&root, "a", "a")], &[]).unwrap();
    guard.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Committed));
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Committed));
    assert!(reg.main_owns("a", true));
    // Unapplied: created entries vanish, removals return to Committed.
    let mut guard = reserve(
        &reg,
        &gate,
        &token,
        3,
        &root,
        &[ep(&root, "b", "b")],
        &["old"],
    )
    .unwrap();
    guard.arm(&reg).unwrap();
    assert_eq!(reg.main_entry_state("old"), Some(ClaimStateKind::Retiring));
    assert!(reg.settle_runtime(&token, &txn(3), Settle::Unapplied));
    assert_eq!(reg.main_entry_state("b"), None);
    assert_eq!(reg.main_entry_state("old"), Some(ClaimStateKind::Committed));
    // Unapplied on a reused Retiring{Drained} restores it.
    retire(&reg, &gate, &token, 4, &root, "old");
    assert!(reg.observe_runtime_drain(&token, &txn(4), Drain::Drained));
    let mut guard = reserve(
        &reg,
        &gate,
        &token,
        5,
        &root,
        &[ep(&root, "old", "o2")],
        &[],
    )
    .unwrap();
    guard.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(5), Settle::Unapplied));
    assert_eq!(reg.main_entry_state("old"), Some(ClaimStateKind::Retiring));
    drop(reserve(&reg, &gate, &token, 6, &root, &[ep(&root, "old", "o")], &[]).unwrap());
    // Unknown, then late Committed / Unapplied.
    for (key, id, late, expected) in [
        (7, "c", Settle::Committed, Some(ClaimStateKind::Committed)),
        (8, "d", Settle::Unapplied, None),
    ] {
        let mut guard =
            reserve(&reg, &gate, &token, key, &root, &[ep(&root, id, id)], &[]).unwrap();
        guard.arm(&reg).unwrap();
        assert!(reg.settle_runtime(&token, &txn(key), Settle::Unknown));
        assert_eq!(reg.main_entry_state(id), Some(ClaimStateKind::Unconfirmed));
        assert!(reg.settle_runtime(&token, &txn(key), Settle::Unknown));
        assert_eq!(reg.main_entry_state(id), Some(ClaimStateKind::Unconfirmed));
        assert!(reg.settle_runtime(&token, &txn(key), late));
        assert_eq!(reg.main_entry_state(id), expected);
    }
    // Committed or unknown removals stay Retiring{Pending}.
    retire(&reg, &gate, &token, 9, &root, "kept");
    assert!(reg.settle_runtime(&token, &txn(9), Settle::Committed));
    assert!(reg.settle_runtime(&token, &txn(9), Settle::Unknown));
    assert_eq!(
        reserve(
            &reg,
            &gate,
            &token,
            10,
            &root,
            &[ep(&root, "kept", "k")],
            &[]
        )
        .err(),
        Some(ClaimError::Busy(BusyReason::RetirementPending))
    );
    assert!(!reg.observe_runtime_drain(&token, &txn(9), Drain::Pending));
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn wrong_birth_or_transaction_is_a_no_op() {
    let reg = reg();
    let other = reg_with(
        fake_spawner(vec![], false, false),
        fake_subscriber(false),
        true,
        Duration::from_secs(60),
    );
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = start_main(&reg, &root, &gate, vec![ep(&root, "ts1", "one")]).await;
    let stranger = reg.mint_main_birth();
    assert_eq!(
        reserve(
            &reg,
            &gate,
            &stranger,
            1,
            &root,
            &[ep(&root, "ts2", "two")],
            &[]
        )
        .err(),
        Some(ClaimError::TokenMismatch)
    );
    assert_eq!(
        reserve(&reg, &gate, &other.mint_main_birth(), 1, &root, &[], &[]).err(),
        Some(ClaimError::TokenMismatch)
    );
    let mut guard = reserve(
        &reg,
        &gate,
        &token,
        2,
        &root,
        &[ep(&root, "ts2", "two")],
        &["ts1"],
    )
    .unwrap();
    assert_eq!(guard.arm(&other), Err(ClaimError::TokenMismatch));
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Committed));
    guard.arm(&reg).unwrap();
    for (birth, key) in [(&stranger, 2), (&token, 99)] {
        for outcome in [Settle::Committed, Settle::Unapplied, Settle::Unknown] {
            assert!(!reg.settle_runtime(birth, &txn(key), outcome));
        }
        assert!(!reg.observe_runtime_drain(birth, &txn(key), Drain::Drained));
    }
    assert_eq!(reg.main_entry_state("ts2"), Some(ClaimStateKind::Reserved));
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Retiring));
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn stop_release_makes_late_settlement_inert_for_the_successor() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let old = start_main(&reg, &root, &gate, vec![ep(&root, "ts1", "one")]).await;
    let mut armed = reserve(
        &reg,
        &gate,
        &old,
        1,
        &root,
        &[ep(&root, "ts2", "two")],
        &["ts1"],
    )
    .unwrap();
    armed.arm(&reg).unwrap();
    let unarmed = reserve(
        &reg,
        &gate,
        &old,
        2,
        &root,
        &[ep(&root, "ts3", "three")],
        &[],
    )
    .unwrap();
    assert!(reg.release_main_states_if_token(&old, &gate).unwrap());
    assert!(reg.assert_main_claims_drained(&gate).is_ok());
    let new = start_main(
        &reg,
        &root,
        &gate,
        vec![ep(&root, "ts1", "one"), ep(&root, "ts3", "three")],
    )
    .await;
    // An arm after Stop cannot resurrect the old birth.
    let mut stale = unarmed;
    assert_eq!(stale.arm(&reg), Err(ClaimError::TokenMismatch));
    drop(stale);
    for outcome in [Settle::Committed, Settle::Unapplied, Settle::Unknown] {
        assert!(!reg.settle_runtime(&old, &txn(1), outcome));
    }
    assert!(!reg.observe_runtime_drain(&old, &txn(1), Drain::Drained));
    drop(armed);
    assert_eq!(reg.main_entry_state("ts1"), Some(ClaimStateKind::Committed));
    assert_eq!(reg.main_entry_state("ts3"), Some(ClaimStateKind::Committed));
    assert_eq!(reg.main_entry_state("ts2"), None);
    assert!(reg.release_main_states_if_token(&new, &gate).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}
