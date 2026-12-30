//! The Polaris desktop renderer component and its typed Home binding.
//! The selected host owns the platform backend, loop, workspace and Runtime.

slint::include_modules!();

pub mod binding {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../application-ui/slint_home.rs"
    ));
}

mod policy {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../application-ui/slint_policy.rs"
    ));
}

pub mod appearance;
pub mod pages;
#[cfg(any(target_os = "android", target_os = "ios"))]
pub mod picker_exit;
pub mod window;
