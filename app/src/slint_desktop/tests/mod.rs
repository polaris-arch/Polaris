//! Isolated cold startup and a window lifecycle on the same runtime.
//! No OS admission, network takeover, real Core, or display.
use std::{sync::Arc, time::Duration};

use super::{SlintDesktopHost, SlintHomeObservation, SlintRateObservation};
use crate::{
    runtime::AppRuntime, slint_host::appearance::SavedAppearance, ui_read::UiReadDispatch,
};
use tokio::time::{sleep, timeout};

#[cfg(target_os = "linux")]
mod dashboard_lifecycle;

impl SlintDesktopHost {
    fn status_viewers(&self) -> usize {
        self.0.runtime.stats.stats_subscriber_count()
    }
}

#[test]
fn slint_cold_wiring_and_window_lifecycle() -> Result<(), Box<dyn std::error::Error>> {
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let profile = tempfile::tempdir()?;
    let root = profile.path().canonicalize()?;
    let runtime = Arc::new(AppRuntime::new(root.clone())?);
    assert_eq!(runtime.config().dir(), root);
    let owner = Arc::downgrade(&runtime);
    let host = SlintDesktopHost::installed(runtime);

    executor.block_on(async {
        let reader = UiReadDispatch::from_owner(&host.0.runtime);
        let first = reader.with_loaded_config(|saved| SavedAppearance::read(&saved))?;
        let current = host
            .0
            .runtime
            .config()
            .with_current(SavedAppearance::read)?;
        assert_eq!(first.resolve(), current.resolve());

        // As at startup, publish the cold status before a window reads it.
        let before = reader.runtime_snapshot().await;
        assert!(before.success);
        let before = before.data.expect("cold Core status");
        assert!(!before.running && !before.starting);
        let generation = before.main_generation;
        let home = host.home_snapshot_with_exit_scope().await.0;
        assert_eq!(home.core, SlintHomeObservation::Stopped { generation });
        assert!(!home.waiting_for_network);

        for _ in 0..2 {
            assert_eq!(host.status_viewers(), 0);
            let view = host.attach_stats(executor.handle())?;
            assert_eq!(host.status_viewers(), 1);
            assert!(host.attach_stats(executor.handle()).is_err());
            assert!(view.take_rate_observation().is_none());
            view.set_visible(true);
            let data = timeout(Duration::from_secs(4), async {
                loop {
                    if let Some(frame) = view.take_rate_observation() {
                        return frame;
                    }
                    sleep(Duration::from_millis(15)).await;
                }
            })
            .await?;
            assert!(matches!(data, SlintRateObservation::Unmeasured));
            drop(view);
            assert_eq!(host.status_viewers(), 0);
            let after = reader.runtime_snapshot().await;
            assert!(
                after.success
                    && after
                        .data
                        .is_some_and(|s| s.main_generation == generation && !s.running)
            );
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;

    #[cfg(target_os = "linux")]
    dashboard_lifecycle::dashboard_recall_reattaches_one_runtime_and_terminal_exit_closes_ingress(
        &host, &executor,
    )?;

    let last_owner = host.attach_stats(executor.handle())?;
    drop(host);
    assert!(
        owner.upgrade().is_some(),
        "the status view still owns the runtime"
    );
    drop(last_owner);
    assert!(
        owner.upgrade().is_none(),
        "the last status view releases the runtime"
    );
    Ok(())
}
