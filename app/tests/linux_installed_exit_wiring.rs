//! Distinguish Linux's two installed exit listeners by *execution* phase.
//! These checks read production sources; they do not open either endpoint.

const PRODUCT: &str = include_str!("../src/slint_host/desktop.rs");
const SESSION: &str = include_str!("../src/desktop_instance/session.rs");
const DEB: &str = include_str!("../src/deb_removal.rs");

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

#[test]
fn debian_endpoint_is_wired_after_admission_but_before_product_ready() {
    let startup = between(PRODUCT, "pub(crate) fn run(", "fn install_extras(");
    ordered(
        startup,
        &[
            "desktop_instance::admit(",
            "primary(&executor, recall, inbox, arg_hidden, restart.clone())",
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "mount(&product, inbox, silent)",
            "desktop_instance::install_session(product)?",
            "slint::run_event_loop_until_quit()",
        ],
    );
    let removal = between(
        SESSION,
        "crate::deb_removal::installed_exit_listener(",
        "Ok(NativeSession",
    );
    assert!(removal.contains("owner.exit(ExitKind::Final).await"));
    let protocol = DEB
        .split_once("pub(crate) fn installed_exit_listener<F>(")
        .unwrap()
        .1;
    assert!(between(
        DEB,
        "fn installed_executable(",
        "pub(crate) fn installed_exit_listener<F>(",
    )
    .contains("same_inode(&installed, &executing)"));
    ordered(
        protocol,
        &[
            "installed_executable().is_err()",
            "client.peer_cred()",
            "match prepare_and_commit().await",
            "Ok(()) =>",
            "client.write_u8(CLEAN_EXIT)",
            "exit();",
            "Err(error) =>",
        ],
    );
}

#[test]
fn desktop_session_end_is_wired_only_inside_product_setup_after_pair_publication() {
    let primary = between(PRODUCT, "fn primary(", "fn mount(");
    ordered(
        primary,
        &[
            ".start_product(workspace, executor.handle())?",
            ".into_parts()",
            "runtime: Arc::new(runtime)",
            "cleanup: Arc::new(cleanup)",
            "mount(&product, inbox, silent)",
        ],
    );
    assert_eq!(
        PRODUCT
            .matches("desktop_instance::install_session(product)?")
            .count(),
        1
    );
    let installed = between(
        SESSION,
        "pub(crate) fn install_session(product:",
        r#"#[cfg(target_os = "windows")]"#,
    );
    ordered(
        installed,
        &[
            "let owner = product.clone()",
            "run_linux_session_exit(super::PRODUCT_ID, &owner)",
            "crate::deb_removal::installed_exit_listener(",
        ],
    );
}
