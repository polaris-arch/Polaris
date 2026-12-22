//! Run the native application boundary using the workspace lock and patches.
#![cfg(all(desktop, feature = "slint-desktop-host"))]

#[test]
fn isolated_cold_runtime_wiring_without_a_renderer() -> Result<(), Box<dyn std::error::Error>> {
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = polaris_lib::slint_desktop::SlintDesktopHost::isolated()?;
    let profile_path = host.isolated_profile_path().to_path_buf();
    assert!(profile_path.is_dir());

    executor.block_on(polaris_lib::slint_desktop::verify_cold_wiring(
        &host,
        executor.handle(),
    ))?;
    let last_owner = host.attach_stats(executor.handle())?;
    drop(host);
    assert!(
        profile_path.is_dir(),
        "the status view still owns the directory"
    );
    drop(last_owner);
    assert!(
        !profile_path.exists(),
        "the final status view releases the directory"
    );
    Ok(())
}
