//! Run the native application boundary using the workspace lock and patches.
#![cfg(all(desktop, feature = "slint-desktop-host"))]

#[test]
fn isolated_cold_runtime_wiring_without_a_renderer() -> Result<(), Box<dyn std::error::Error>> {
    let profile = tempfile::Builder::new()
        .prefix("polaris-slint-native-")
        .tempdir()?;
    let profile_path = profile.path().canonicalize()?;
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = polaris_lib::slint_desktop::SlintDesktopHost::isolated(&profile_path)?;
    executor.block_on(polaris_lib::slint_desktop::verify_cold_wiring(
        &host,
        executor.handle(),
    ))
}
