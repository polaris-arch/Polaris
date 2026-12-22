//! Distinguish Linux's two installed exit listeners by *execution* phase.
//! These checks read production sources; they do not open either endpoint.

const PRODUCT: &str = include_str!("../src/lib.rs");
const TAURI_APP: &str = include_str!("../../vendor/tauri/src/app.rs");
const DEB: &str = include_str!("../src/deb_removal.rs");
const EXIT: &str = include_str!("../src/exit_lifecycle.rs");

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    text.split_once(start)
        .expect("missing start of production phase")
        .1
        .split_once(end)
        .expect("missing end of production phase")
        .0
}

fn ordered(mut text: &str, anchors: &[&str]) {
    for anchor in anchors {
        text = text
            .split_once(anchor)
            .unwrap_or_else(|| panic!("missing or out of order: {anchor}"))
            .1;
    }
}

const DEB_LISTEN: &str = "deb_removal::listen(app.handle());";
const SESSION_END: &str = "linux_session_end::install(app.handle());";

#[test]
fn debian_endpoint_is_wired_after_admission_but_before_product_ready() {
    let product = between(PRODUCT, "pub fn run() {", "#[cfg(test)]\nmod tests;");
    let before_setup = between(product, "let arg_hidden = match", ".setup(move |app| {");
    ordered(
        before_setup,
        &[
            "tauri::Builder::default()",
            ".plugin(tauri_plugin_single_instance::init(",
        ],
    );
    assert_eq!(
        product
            .matches(".plugin(tauri_plugin_single_instance::init(")
            .count(),
        1
    );
    assert_eq!(product.matches(DEB_LISTEN).count(), 1);
    assert!(between(product, ".build(ctx)", "app.run(move").contains(DEB_LISTEN));

    // The setup closure is textually earlier but Tauri invokes it on Ready,
    // not during Builder::build (which has already initialized the plugin).
    let build = between(
        TAURI_APP,
        "pub fn build(mut self, context:",
        "pub fn run(self, context:",
    );
    ordered(build, &["initialize_plugins(handle)?", "Ok(app)"]);
    let callback = between(
        TAURI_APP,
        "fn make_run_event_loop_callback",
        "RuntimeRunEvent::Exit =>",
    );
    ordered(callback, &["RuntimeRunEvent::Ready =>", "setup(&mut self)"]);

    // A callback in that pre-Ready interval cannot infer successful cleanup
    // from a missing owner. The existing blocked migration dialog is distinct.
    let prepare = between(
        EXIT,
        "fn desktop_exit_owners(",
        "pub(crate) async fn prepare_desktop_exit(",
    );
    ordered(
        prepare,
        &[
            "app.try_state::<AppRuntime>() else",
            "return Err(",
            "app.try_state::<ExitCleanupState>() else",
            "return Err(",
            "Ok((runtime, state))",
        ],
    );
    let product_prepare = between(
        EXIT,
        "pub(crate) async fn prepare_desktop_exit(",
        "pub(crate) enum ExitKind",
    );
    ordered(
        product_prepare,
        &[
            "desktop_exit_owners(app)?",
            "prepare_desktop_runtime_exit(&runtime, &state).await",
        ],
    );
    ordered(
        DEB,
        &[
            "if crate::transfer_blocked(&app)",
            "} else {",
            "prepare_desktop_exit(&app)",
            "commit_desktop_exit(&app, ready, ExitKind::Final)",
            "match prepare_and_commit().await",
            "Ok(()) =>",
            "client.write_u8(CLEAN_EXIT)",
            "Err(error) =>",
        ],
    );
}

#[test]
fn desktop_session_end_is_wired_only_inside_product_setup_after_pair_publication() {
    let product = between(PRODUCT, "pub fn run() {", "#[cfg(test)]\nmod tests;");
    let setup = between(product, ".setup(move |app| {", ".invoke_handler(");
    assert_eq!(product.matches(SESSION_END).count(), 1);
    assert!(!setup.contains(DEB_LISTEN));
    ordered(
        setup,
        &[
            "desktop_product.publish_to(",
            "|owner| app.manage(owner)",
            "app.manage(exit_cleanup)",
            ")?;",
            SESSION_END,
        ],
    );
}
