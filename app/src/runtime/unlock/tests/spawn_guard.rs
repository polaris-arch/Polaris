use crate::commands::guard_scan::top_level_fn_body;
use crate::test_support::{crate_code, method_body};

#[test]
fn schedule_self_run_uses_an_owned_executor_not_bare_tokio_spawn() {
    let source = crate_code("runtime/unlock.rs");
    let services = crate_code("slint_host/services.rs");
    let adapter = top_level_fn_body(&services, "impl UnlockEventSink for NativeEvents {");
    let adapter = method_body(&adapter, "fn schedule_self_run(&self, token: u64)");
    let driver = method_body(&source, "pub(crate) fn schedule_self_run_with<F, Fut>(");
    assert!(adapter.contains("schedule_self_run_with(&self.executor, token"));
    assert!(adapter.contains("run_runtime_unlock_cycle(&runtime, sink, false)"));
    assert!(driver.contains("executor.spawn("));
    for body in [&adapter, &driver] {
        assert!(!body.contains("tokio::spawn"));
        assert!(!body.contains("tauri::async_runtime"));
    }
}
