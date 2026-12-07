//! A2 desktop connected apply over the per-node claim (design-v2 §5, §9 A2):
//! single and multi add, kernel rejection, unknown outcome, delete then re-add,
//! withdrawal on every unarmed exit, and the D4 empty-birth rule.

use super::*;
use serde_json::{json, Value};

fn ep(root: &Path, id: &str, tag: &str) -> Value {
    json!({"type":"tailscale", "tag":tag, "state_directory":root.join("tailscale").join(id)})
}

fn txn(key: u64) -> TxnKey {
    TxnKey {
        transaction_id: format!("a2-{key}"),
        generation: 1,
    }
}

fn reg() -> LoginCoreRegistry {
    reg_with(
        fake_spawner(vec![], false, false),
        fake_subscriber(false),
        true,
        Duration::from_secs(60),
    )
}

/// A desktop birth without Tailscale endpoints, registered like a direct or
/// helper start (`claim_main_birth`).
async fn empty_birth(
    reg: &LoginCoreRegistry,
    root: &Path,
    gate: &tokio::sync::MutexGuard<'_, ()>,
) -> MainBirthToken {
    let token = reg.mint_main_birth();
    let mut reservation = reg
        .reserve_main_states(&json!({"endpoints": []}), root, gate, token.clone())
        .await
        .unwrap();
    claim_birth(&mut reservation);
    reservation.arm_external_start();
    token
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn claim_birth(reservation: &mut MainReservation<'_, '_>) {
    reservation.claim_main_birth().unwrap();
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn claim_birth(_: &mut MainReservation<'_, '_>) {}

fn add(
    reg: &LoginCoreRegistry,
    gate: &tokio::sync::MutexGuard<'_, ()>,
    token: &MainBirthToken,
    key: u64,
    root: &Path,
    ids: &[&str],
    removed: &[&str],
) -> Result<RuntimeClaimGuard, ClaimError> {
    let added: Vec<Value> = ids.iter().map(|id| ep(root, id, id)).collect();
    let removed: Vec<String> = removed.iter().map(|id| (*id).to_owned()).collect();
    reg.reserve_runtime(gate, token, txn(key), root, &added, &removed)
}

#[tokio::test]
async fn single_and_multi_add_commit_without_a_startup_endpoint() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut one = add(&reg, &gate, &token, 1, &root, &["a"], &[]).unwrap();
    one.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(1), Settle::Committed));
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Committed));
    assert!(!reg.runtime_add_blocked("a"));

    let mut two = add(&reg, &gate, &token, 2, &root, &["b", "c"], &[]).unwrap();
    assert!(reg.runtime_add_blocked("b"), "a reservation answers Busy");
    two.arm(&reg).unwrap();
    drop(two);
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Committed));
    for id in ["a", "b", "c"] {
        assert_eq!(reg.main_entry_state(id), Some(ClaimStateKind::Committed));
        assert!(reg.state_in_use(id, true));
    }
}

#[tokio::test]
async fn kernel_rejection_withdraws_and_unknown_outcome_stays_until_stop() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut rejected = add(&reg, &gate, &token, 1, &root, &["a"], &[]).unwrap();
    rejected.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(1), Settle::Unapplied));
    assert_eq!(reg.main_entry_state("a"), None);
    assert!(!reg.state_in_use("a", true));

    let mut unknown = add(&reg, &gate, &token, 2, &root, &["b"], &[]).unwrap();
    unknown.arm(&reg).unwrap();
    // The App settles Unknown after every receipt; a late Unknown is inert.
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Unknown));
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Unknown));
    assert_eq!(reg.main_entry_state("b"), Some(ClaimStateKind::Unconfirmed));
    assert!(reg.runtime_add_blocked("b"));
    assert_eq!(
        add(&reg, &gate, &token, 3, &root, &["b"], &[]).err(),
        Some(ClaimError::Busy(BusyReason::ApplyInFlight))
    );
    // Logout, deletion and transient cores remain fenced (I3).
    assert!(reg.state_in_use("b", true));
    assert!(reg.release_main_states_if_token(&token, &gate).unwrap());
    assert_eq!(reg.main_entry_state("b"), None);
}

#[tokio::test]
async fn committed_settlement_ignores_a_later_unknown() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut guard = add(&reg, &gate, &token, 1, &root, &["a"], &[]).unwrap();
    guard.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(1), Settle::Committed));
    assert!(!reg.settle_runtime(&token, &txn(1), Settle::Unknown));
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Committed));
}

#[tokio::test]
async fn delete_then_re_add_defers_until_drained_then_reuses_the_entry() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut first = add(&reg, &gate, &token, 1, &root, &["a"], &[]).unwrap();
    first.arm(&reg).unwrap();
    reg.settle_runtime(&token, &txn(1), Settle::Committed);

    let mut removal = add(&reg, &gate, &token, 2, &root, &[], &["a"]).unwrap();
    removal.arm(&reg).unwrap();
    reg.settle_runtime(&token, &txn(2), Settle::Committed);
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Retiring));
    // Before DRAINED the kernel would answer RESTART_REQUIRED (K0); the App
    // defers instead, and the replay keeps waiting.
    assert_eq!(
        add(&reg, &gate, &token, 3, &root, &["a"], &[]).err(),
        Some(ClaimError::Busy(BusyReason::RetirementPending))
    );
    assert!(reg.runtime_add_blocked("a"));
    assert!(reg.state_in_use("a", true), "local deletion waits for Stop");

    assert!(reg.observe_runtime_drain(&token, &txn(2), Drain::Drained));
    assert!(!reg.runtime_add_blocked("a"));
    let mut readd = add(&reg, &gate, &token, 4, &root, &["a"], &[]).unwrap();
    readd.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(4), Settle::Committed));
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Committed));
}

#[tokio::test]
async fn rejected_removal_returns_to_committed_and_unknown_drain_refuses_re_add() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut first = add(&reg, &gate, &token, 1, &root, &["a"], &[]).unwrap();
    first.arm(&reg).unwrap();
    reg.settle_runtime(&token, &txn(1), Settle::Committed);

    let mut refused = add(&reg, &gate, &token, 2, &root, &[], &["a"]).unwrap();
    refused.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&token, &txn(2), Settle::Unapplied));
    assert_eq!(reg.main_entry_state("a"), Some(ClaimStateKind::Committed));

    let mut removal = add(&reg, &gate, &token, 3, &root, &[], &["a"]).unwrap();
    removal.arm(&reg).unwrap();
    reg.settle_runtime(&token, &txn(3), Settle::Committed);
    assert!(reg.observe_runtime_drain(&token, &txn(3), Drain::Unknown));
    // A later DRAINED cannot overwrite an UNKNOWN proof.
    assert!(!reg.observe_runtime_drain(&token, &txn(3), Drain::Drained));
    assert!(!reg.runtime_add_blocked("a"), "the replay stops waiting");
    assert_eq!(
        add(&reg, &gate, &token, 4, &root, &["a"], &[]).err(),
        Some(ClaimError::RetirementUnknown)
    );
}

/// Every early return between reservation and `arm` drops the guard. Model
/// each exit as a drop after a different amount of intervening work.
#[tokio::test]
async fn every_unarmed_exit_withdraws_the_reservation() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    let mut committed = add(&reg, &gate, &token, 1, &root, &["keep"], &[]).unwrap();
    committed.arm(&reg).unwrap();
    reg.settle_runtime(&token, &txn(1), Settle::Committed);
    for exit in 0..48_u64 {
        let ids = ["x", "y"];
        let guard = add(&reg, &gate, &token, 100 + exit, &root, &ids, &["keep"]).unwrap();
        // Clones of a pending operation share one guard; the last drop counts.
        let shared = Arc::new(std::sync::Mutex::new(guard));
        let clones: Vec<_> = (0..exit % 4).map(|_| Arc::clone(&shared)).collect();
        assert!(reg.runtime_add_blocked("x"));
        drop(shared);
        drop(clones);
        for id in ids {
            assert_eq!(reg.main_entry_state(id), None, "exit {exit} leaked {id}");
        }
        assert_eq!(
            reg.main_entry_state("keep"),
            Some(ClaimStateKind::Committed)
        );
        // An unarmed removal never touched the running node.
        assert!(!reg.settle_runtime(&token, &txn(100 + exit), Settle::Unapplied));
    }
}

#[tokio::test]
async fn login_in_flight_defers_the_add() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    let token = empty_birth(&reg, &root, &gate).await;
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    reg.register_inflight_for_test("a", 4242);
    assert!(reg.runtime_add_blocked("a"));
    assert_eq!(
        add(&reg, &gate, &token, 1, &root, &["a"], &[]).err(),
        Some(ClaimError::Busy(BusyReason::LoginInFlight))
    );
    assert_eq!(reg.main_entry_state("a"), None);
    reg.deregister_inflight_for_test("a");
    assert!(!reg.runtime_add_blocked("a"));
    assert!(add(&reg, &gate, &token, 2, &root, &["a"], &[]).is_ok());
}

#[tokio::test]
async fn empty_never_armed_birth_is_replaced_but_an_armed_one_fences() {
    let reg = reg();
    let root = temp_ud();
    let gate = reg.state_gate().await;
    // An unproven Stop of an empty birth must not block a later start (D4).
    let _lost = empty_birth(&reg, &root, &gate).await;
    let successor = reg.mint_main_birth();
    let reservation = reg
        .reserve_main_states(
            &json!({"endpoints": [ep(&root, "a", "a")]}),
            &root,
            &gate,
            successor.clone(),
        )
        .await;
    assert!(reservation.is_ok());
    let mut reservation = reservation.unwrap();
    reservation.arm_external_start();
    drop(reservation);
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    // Once a runtime reservation armed, only a Stop proof clears the claim,
    // even after every entry left it.
    assert!(reg.release_main_states_if_token(&successor, &gate).unwrap());
    let armed = empty_birth(&reg, &root, &gate).await;
    let mut guard = add(&reg, &gate, &armed, 1, &root, &["b"], &[]).unwrap();
    guard.arm(&reg).unwrap();
    assert!(reg.settle_runtime(&armed, &txn(1), Settle::Unapplied));
    assert_eq!(reg.main_entry_state("b"), None);
    let next = reg.mint_main_birth();
    assert!(reg
        .reserve_main_states(&json!({"endpoints": []}), &root, &gate, next)
        .await
        .is_err());
}
