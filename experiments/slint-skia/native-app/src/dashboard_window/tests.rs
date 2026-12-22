use super::*;
use crate::binding;
use polaris_application_ui::{CorePhase, ExitLabel};
use polaris_lib::slint_desktop::SlintHomeObservation;
use polaris_linux_instance::Launch;
use polaris_slint_desktop_surface::window::{WindowWake, WINDOW_TICK};
use slint::{platform::WindowEvent, ComponentHandle};
use std::{sync::mpsc, thread, time::Duration};

fn window_consumes_status(ui: &Dashboard) -> bool {
    let window = ui.window();
    StageWindowStatus::can_consume(window.is_visible(), || window.is_minimized())
}

#[test]
fn cold_native_window_closes_recalls_and_quits_on_one_runtime(
) -> Result<(), Box<dyn std::error::Error>> {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let queue_tick = || i_slint_backend_testing::mock_elapsed_time(WINDOW_TICK);
    // The mocked clock alone does not process Slint events. Allow already
    // queued callbacks to run in the very UI dispatcher used by the launcher.
    let dispatch_wakes = || -> Result<(), Box<dyn std::error::Error>> {
        slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        })?;
        slint::run_event_loop_until_quit()?;
        Ok(())
    };

    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = SlintDesktopHost::isolated()?;
    let path = host.isolated_profile_path().to_path_buf();
    assert!(path.is_dir());
    assert_eq!(path.canonicalize()?, path);
    assert!(SlintDesktopHost::isolated().is_err());
    let before = executor.block_on(host.home_snapshot());
    let SlintHomeObservation::Stopped { generation } = before.core else {
        panic!("cold fixture needs the real stopped acknowledgement");
    };
    assert!(!before.waiting_for_network);
    let appearance = host.prepare_isolated_appearance()?;
    assert_eq!(host.appearance()?, appearance);

    let mut initial = HomeApplicationState::default();
    initial.observe_core_status(CorePhase::Stopped, ExitLabel::Unknown, false);
    let expected_home = binding::model(&initial.view());
    let state = Arc::new(Mutex::new(initial));
    let running = Arc::new(AtomicBool::new(true));
    let quit = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(1);
    let wake = WindowWake::default();
    let recall = recall_callback!(tx, wake.clone());
    let ingress = WindowIngress::new(rx, wake.clone());
    recall(Launch::recall_only())?; // admitted before a Dashboard exists
    let ui = Dashboard::new()?;
    let original = ui.as_weak();
    let placement = WindowPlacement::bind(
        &ui,
        host.clone(),
        executor.handle().clone(),
        state.clone(),
        running.clone(),
        quit.clone(),
        Some(&ingress),
    )?;

    ui.show()?;
    ui.window()
        .dispatch_event_with_result(WindowEvent::CloseRequested)?;
    assert!(!placement._surface.is_refresh_scheduled());
    assert!(!ui.window().is_visible());
    dispatch_wakes()?;
    assert!(
        ui.window().is_visible(),
        "bind delivered the pre-existing recall"
    );
    queue_tick();
    assert_eq!(ui.get_home().phase, expected_home.phase);
    assert_eq!(host.status_viewers(), 1);
    // The shown component keeps its exact attachment across minimize and restore.
    // The sampled minimized state parks delivery, not the admitted runtime.
    ui.window().set_minimized(true);
    queue_tick();
    assert!(!window_consumes_status(&ui));
    assert_eq!(host.status_viewers(), 1);
    assert!(host.attach_stats(executor.handle()).is_err());
    queue_tick();
    assert!(
        ui.window().is_minimized(),
        "idle ticks cannot restore the window"
    );
    recall(Launch::recall_only())?;
    recall(Launch::recall_only())?;
    assert!(
        ui.window().is_minimized(),
        "acceptance does not show the window inline"
    );

    dispatch_wakes()?;
    assert!(window_consumes_status(&ui));
    assert!(std::ptr::eq(
        ui.window(),
        original.upgrade().unwrap().window()
    ));
    assert_eq!(host.status_viewers(), 1);
    assert!(host.attach_stats(executor.handle()).is_err());

    // Simulate an exclusive viewer still winding down when recall reopens the
    // Dashboard. A failed reattach cannot freeze unrelated Home publications.
    ui.window()
        .dispatch_event_with_result(WindowEvent::CloseRequested)?;
    assert!(!placement._surface.is_refresh_scheduled());
    let other_viewer = host.attach_stats(executor.handle())?;
    state
        .lock()
        .unwrap()
        .observe_pending(polaris_application_ui::PendingApplication::SavedNodes(2));
    recall(Launch::recall_only())?;
    queue_tick();
    assert!(
        !ui.window().is_visible(),
        "clock advancement cannot deliver a wake"
    );
    dispatch_wakes()?;
    assert!(ui.window().is_visible());
    assert!(placement._surface.is_refresh_scheduled());
    assert_eq!(ui.get_home().pending_nodes, 2);
    assert_eq!(
        host.status_viewers(),
        1,
        "the Dashboard did not take another lease"
    );
    ui.window().set_minimized(true);
    state.lock().unwrap().invalidate_pending();
    queue_tick();
    assert_eq!(ui.get_home().pending_nodes, 2);
    ui.window().set_minimized(false);
    queue_tick();
    assert_eq!(ui.get_home().pending_kind, 0);
    drop(other_viewer);

    for _ in 0..2 {
        ui.window()
            .dispatch_event_with_result(WindowEvent::CloseRequested)?;
        assert!(!ui.window().is_visible());
        assert_eq!(host.status_viewers(), 0);
        assert!(!placement._surface.is_refresh_scheduled());
        for _ in 0..3 {
            queue_tick();
        }
        assert!(!placement._surface.is_refresh_scheduled());
        assert!(
            running.load(Ordering::Acquire),
            "ordinary close is not quit"
        );

        recall(Launch::recall_only())?;
        recall(Launch::recall_only())?;
        assert!(
            !ui.window().is_visible(),
            "reply must not wait for a window"
        );
        assert_eq!(host.status_viewers(), 0, "reply only queues intent");

        dispatch_wakes()?;
        assert!(ui.window().is_visible());
        assert!(placement._surface.is_refresh_scheduled());
        assert!(std::ptr::eq(
            ui.window(),
            original.upgrade().unwrap().window()
        ));
        assert_eq!(host.status_viewers(), 1);
        assert!(host.attach_stats(executor.handle()).is_err());
        let rendered = ui.get_home();
        assert_eq!(rendered.phase, expected_home.phase);
        assert_eq!(rendered.upload, expected_home.upload);
        assert_eq!(rendered.download, expected_home.download);
        assert!(!rendered.waiting_for_network);
        let after = executor.block_on(host.home_snapshot());
        assert_eq!(after.core, SlintHomeObservation::Stopped { generation });
        assert!(!after.waiting_for_network);
        assert_eq!(host.appearance()?, appearance);
        assert_eq!(host.isolated_profile_path(), path);
    }

    // Explicit quit is intentionally exercised with the component visible;
    // the platform does not send close-request for this path.
    ui.window().set_minimized(true);
    recall(Launch::recall_only())?;
    quit.store(true, Ordering::Release);
    wake.request();
    let (finished_tx, finished_rx) = mpsc::channel::<()>();
    let watchdog = thread::spawn(move || {
        if finished_rx.recv_timeout(Duration::from_secs(3)).is_ok() {
            false
        } else {
            let _ = slint::quit_event_loop();
            true
        }
    });
    let result = slint::run_event_loop_until_quit();
    let _ = finished_tx.send(());
    assert!(
        !watchdog.join().unwrap(),
        "window loop did not observe explicit quit"
    );
    result?;
    assert!(
        ui.window().is_minimized(),
        "quitting must not restore for an old recall"
    );
    assert_eq!(host.status_viewers(), 1);
    assert!(
        recall(Launch::recall_only()).is_err(),
        "exiting endpoint is closed"
    );
    drop(placement);
    assert!(!ui.window().is_visible());
    assert_eq!(host.status_viewers(), 0);
    drop(ui);
    assert!(
        original.upgrade().is_none(),
        "Slint no longer retains this window"
    );
    drop(host);
    drop(executor);
    assert!(!path.exists(), "the only temporary profile was released");
    Ok(())
}

#[test]
fn published_home_drops_replaced_run_before_another_status_or_stats_delivery() -> Result<(), slint::PlatformError> {
    use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, RateSample};
    use std::{cell::Cell, rc::Rc};

    struct Source(Rc<Cell<u64>>);
    struct Lease;
    impl WindowStatusSource for Source {
        type Attachment = Lease;

        fn attach(&self) -> Result<Lease, String> { Ok(Lease) }
        fn now_ms(&self) -> u64 { 1200 }
        fn home_core_generation(&self) -> u64 { self.0.get() }
        fn can_consume(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool {
            visible && !read_minimized()
        }
    }
    impl WindowStatusAttachment for Lease {
        fn set_visible(&self, _visible: bool) {}
        fn apply_latest_rate(&self, _state: &mut HomeApplicationState) {}
    }

    i_slint_backend_testing::init_integration_test_with_mock_time();
    let ui = Dashboard::new()?;
    let current = Rc::new(Cell::new(2_u64));
    let state = Arc::new(Mutex::new(HomeApplicationState::default()));
    {
        let mut state = state.lock().unwrap();
        state.observe_core(CorePhase::Running(CoreRun {
            generation: 2, pid: 3, started_at: 4,
        }), ExitLabel::Named("current outlet".into()));
        for at in [1000, 1200] {
            state.observe_rates(RateSample {
                generation: 2, observed_at_ms: at, measured: Some((23, 0)),
            });
        }
    }
    let _placement = SurfaceWindowPlacement::bind(
        &ui,
        Source(current.clone()),
        state,
        Arc::new(AtomicBool::new(false)),
        None,
        || CloseRequestResponse::HideWindow,
    ).unwrap();
    ui.show()?;
    let tick = || i_slint_backend_testing::mock_elapsed_time(
        polaris_slint_desktop_surface::window::WINDOW_TICK,
    );
    tick();
    let before = ui.get_home();
    assert_eq!(before.exit_name.as_str(), "current outlet");
    assert_eq!(before.download.as_str(), "0 B/s");
    assert!(!before.upload_path.is_empty());
    assert!(!before.traffic_axis_upper.is_empty());

    current.set(3);
    tick();
    let after = ui.get_home();
    assert_eq!(after.phase, 0);
    assert!(after.exit_name.is_empty());
    assert_eq!(after.download.as_str(), "—");
    assert!(after.upload_path.is_empty());
    assert!(after.download_path.is_empty());
    assert!(after.traffic_axis_upper.is_empty());
    ui.hide()?;
    Ok(())
}

#[test]
fn vetoed_close_keeps_the_existing_window_and_attachment() -> Result<(), slint::PlatformError> {
    use std::{cell::Cell, rc::Rc};

    struct StatusSource(Rc<Cell<usize>>);
    struct StatusLease(Rc<Cell<usize>>);

    impl WindowStatusSource for StatusSource {
        type Attachment = StatusLease;

        fn attach(&self) -> Result<Self::Attachment, String> {
            Ok(StatusLease(self.0.clone()))
        }

        fn now_ms(&self) -> u64 {
            0
        }

        fn home_core_generation(&self) -> u64 {
            0
        }

        fn can_consume(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool {
            visible && !read_minimized()
        }
    }

    impl WindowStatusAttachment for StatusLease {
        fn set_visible(&self, _visible: bool) {}
        fn apply_latest_rate(&self, _state: &mut HomeApplicationState) {}
    }

    impl Drop for StatusLease {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    // Only the Slint test window and a counted attachment are involved.
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let ui = Dashboard::new()?;
    let close_allowed = Rc::new(Cell::new(false));
    let observed = close_allowed.clone();
    let detaches = Rc::new(Cell::new(0));
    let committed_quit = Arc::new(AtomicBool::new(false));
    let wake = WindowWake::default();
    let (tx, rx) = mpsc::sync_channel(1);
    let recall = recall_callback!(tx, wake.clone());
    let ingress = WindowIngress::new(rx, wake.clone());
    let placement = SurfaceWindowPlacement::bind(
        &ui,
        StatusSource(detaches.clone()),
        Arc::new(Mutex::new(HomeApplicationState::default())),
        committed_quit.clone(),
        Some(&ingress),
        move || {
            if observed.get() {
                CloseRequestResponse::HideWindow
            } else {
                CloseRequestResponse::KeepWindowShown
            }
        },
    )
    .unwrap();
    ui.show()?;
    ui.window()
        .dispatch_event_with_result(WindowEvent::CloseRequested)?;
    assert!(ui.window().is_visible());
    assert_eq!(detaches.get(), 0);
    assert!(placement.is_refresh_scheduled());

    close_allowed.set(true);
    ui.window()
        .dispatch_event_with_result(WindowEvent::CloseRequested)?;
    assert!(!ui.window().is_visible());
    assert_eq!(detaches.get(), 1);
    assert!(!placement.is_refresh_scheduled());

    recall(Launch::recall_only()).unwrap();
    committed_quit.store(true, Ordering::Release);
    wake.request();
    let (done, pending) = mpsc::channel::<()>();
    let watchdog = thread::spawn(move || {
        if pending.recv_timeout(Duration::from_secs(3)).is_ok() {
            false
        } else {
            let _ = slint::quit_event_loop();
            true
        }
    });
    let result = slint::run_event_loop_until_quit();
    let _ = done.send(());
    assert!(
        !watchdog.join().unwrap(),
        "parked window missed the quit wake"
    );
    result?;
    assert!(!ui.window().is_visible(), "quit wins over queued recall");
    assert!(!placement.is_refresh_scheduled());
    assert!(
        recall(Launch::recall_only()).is_err(),
        "quit closed ingress"
    );
    Ok(())
}
