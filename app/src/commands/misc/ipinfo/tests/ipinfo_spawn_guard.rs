use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::crate_code;

/// The owner can schedule from a synchronous platform callback, without entering Tokio.
#[test]
fn native_ipinfo_scheduler_uses_its_admitted_executor() {
    let source = crate_code("commands/misc/ipinfo.rs");
    let scheduler = top_level_fn_body(&source, "fn schedule_native_ipinfo_refresh_inner(");
    assert!(scheduler.contains("executor.spawn(run_automatic_ipinfo_probe("));
    assert!(scheduler.contains("effects.spawn(run_automatic_ipinfo_probe("));
    assert!(!scheduler.contains("tokio::spawn"));
}
