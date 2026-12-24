use super::is_legacy_override;

#[test]
fn recognizes_only_values_that_older_polaris_wrote() {
    for code in ["en", "zh-Hans", "zh-Hant", "ru", "fa"] {
        assert!(is_legacy_override(&[code]));
    }
    for codes in [
        &[][..],
        &["en-US"],
        &["zh-Hans-CN"],
        &["en", "zh-Hans"],
        &["de"],
    ] {
        assert!(!is_legacy_override(codes));
    }
}

#[test]
fn only_the_primary_desktop_clears_the_override_before_creating_native_windows() {
    use crate::{commands::guard_scan::top_level_fn_body, test_support::crate_code};

    let desktop = crate_code("slint_host/desktop.rs");
    let run = top_level_fn_body(&desktop, "pub(crate) fn run(");
    let lease = run.find("let DesktopAdmission::Primary").unwrap();
    let secondary = run.find("return Ok(());").unwrap();
    let primary = run
        .find("primary(&executor, recall, inbox, arg_hidden")
        .unwrap();
    assert!(lease < secondary && secondary < primary);

    let primary = top_level_fn_body(&desktop, "fn primary(");
    let migration = primary
        .find("crate::app_language::clear_legacy_override(desktop_instance::PRODUCT_ID)")
        .unwrap();
    let profile = primary
        .find("desktop_profile_transfer::prepare_installed()")
        .unwrap();
    let renderer = primary.find("slint::BackendSelector::new()").unwrap();
    assert!(migration < profile && profile < renderer);
}
