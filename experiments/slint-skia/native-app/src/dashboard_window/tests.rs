use super::*;
use polaris_application_ui::{CorePhase, CoreRun, ExitLabel};
use polaris_lib::slint_desktop::SlintHomeObservation;
use polaris_linux_instance::Launch;
use slint::platform::WindowEvent;
use std::{sync::mpsc, thread};

#[test]
fn recall_waits_for_the_first_usable_tick_but_attaches_once() {
    let pending = RecallAttachment::default();
    assert!(pending.begin_show());
    assert!(!pending.begin_show());
    assert!(!pending.take_visible(|| panic!("show has not succeeded")));
    pending.finish_show(true);
    for _ in 0..3 {
        assert!(pending.is_waiting());
        assert!(!pending.take_visible(|| false));
        assert!(!pending.begin_show());
    }
    assert!(pending.take_visible(|| true));
    assert!(!pending.take_visible(|| panic!("the attach attempt was already consumed")));
    assert!(pending.begin_show());
}

#[test]
fn close_or_failed_show_cannot_rearm_an_older_recall() {
    let pending = RecallAttachment::default();
    assert!(pending.begin_show());
    pending.reset();
    pending.finish_show(true);
    assert!(!pending.is_waiting());
    assert!(!pending.take_visible(|| panic!("close invalidated the old show")));

    assert!(pending.begin_show());
    pending.finish_show(false);
    assert!(!pending.is_waiting());
    assert!(pending.begin_show());
    pending.finish_show(true);
    pending.reset();
    assert!(!pending.take_visible(|| panic!("the pending receipt was cancelled")));
}

#[test]
fn visible_home_applies_pending_and_clears_it_without_a_stats_view(
) -> Result<(), slint::PlatformError> {
    use polaris_application_ui::PendingApplication;

    i_slint_backend_testing::init_no_event_loop();
    let ui = Dashboard::new()?;
    let mut state = HomeApplicationState::default();
    let mut cursor = HomeViewCursor::default();
    assert!(!needs_home_projection(&ui, false, false, false));
    assert!(needs_home_projection(&ui, true, false, false));
    assert!(needs_home_projection(&ui, false, true, false));

    ui.show()?;
    let mut publish = |state: &HomeApplicationState| {
        if needs_home_projection(&ui, false, false, false) {
            if let Some(snapshot) = state.view_since_at(&mut cursor, 0) {
                ui.set_home(binding::model(&snapshot));
            }
        }
    };
    state.observe_pending(PendingApplication::SavedNodes(2));
    publish(&state);
    assert_eq!(ui.get_home().pending_kind, 1);
    assert_eq!(ui.get_home().pending_nodes, 2);
    ui.window().set_minimized(true);
    assert!(ui.window().is_visible());
    assert!(!needs_home_projection(&ui, false, false, false));
    assert!(needs_home_projection(&ui, false, false, true));
    state.invalidate_pending();
    publish(&state);
    assert_eq!(ui.get_home().pending_kind, 1);

    ui.window().set_minimized(false);
    publish(&state);
    assert_eq!(ui.get_home().pending_kind, 0);
    Ok(())
}

#[test]
fn cold_native_window_closes_recalls_and_quits_on_one_runtime(
) -> Result<(), Box<dyn std::error::Error>> {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let queue_tick = || i_slint_backend_testing::mock_elapsed_time(WINDOW_TICK);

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
    let recall = recall_callback!(tx);
    let ui = Dashboard::new()?;
    let original = ui.as_weak();
    let placement = WindowPlacement::bind(
        &ui,
        host.clone(),
        executor.handle().clone(),
        state.clone(),
        running.clone(),
        quit.clone(),
        Some(rx),
    )?;

    ui.show()?;
    queue_tick();
    assert!(ui.window().is_visible());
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
    assert!(ui.window().is_minimized(), "idle ticks cannot restore the window");
    recall(Launch::recall_only())?;
    recall(Launch::recall_only())?;
    assert!(
        ui.window().is_minimized(),
        "acceptance does not show the window inline"
    );

    queue_tick();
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
    let other_viewer = host.attach_stats(executor.handle())?;
    state
        .lock()
        .unwrap()
        .observe_pending(polaris_application_ui::PendingApplication::SavedNodes(2));
    recall(Launch::recall_only())?;
    queue_tick();
    assert!(ui.window().is_visible());
    assert_eq!(ui.get_home().pending_nodes, 2);
    assert_eq!(
        host.status_viewers(),
        1,
        "the Dashboard did not take another lease"
    );
    state.lock().unwrap().invalidate_pending();
    queue_tick();
    assert_eq!(ui.get_home().pending_kind, 0);
    drop(other_viewer);

    for _ in 0..2 {
        ui.window()
            .dispatch_event_with_result(WindowEvent::CloseRequested)?;
        assert!(!ui.window().is_visible());
        assert_eq!(host.status_viewers(), 0);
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

        queue_tick();
        assert!(ui.window().is_visible());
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
    queue_tick();
    assert!(
        ui.window().is_minimized(),
        "quitting must not restore for an old recall"
    );
    assert_eq!(host.status_viewers(), 1);
    assert!(
        recall(Launch::recall_only()).is_err(),
        "exiting endpoint is closed"
    );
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
fn closing_invalidates_captions_but_keeps_observed_history() {
    // Pure projection fixture: no Core is started and this is not a transport
    // or real-traffic result.
    let mut state = HomeApplicationState::default();
    state.observe_core_status(
        CorePhase::Running(CoreRun {
            generation: 1,
            pid: 1,
            started_at: 0,
        }),
        ExitLabel::Direct,
        false,
    );
    for (at, rate) in [(1000, 10), (1200, 20)] {
        state.observe_rates(RateSample {
            generation: 1,
            observed_at_ms: at,
            measured: Some((rate, rate)),
        });
    }
    let mut cursor = HomeViewCursor::default();
    let previous = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(previous.upload_text, "20 B/s");
    assert!(!previous.upload_path.is_empty());
    invalidate_receipt(&mut state, &mut cursor);
    let reopened = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(reopened.upload_text, "—");
    assert_eq!(reopened.download_text, "—");
    assert_eq!(reopened.upload_path, previous.upload_path);
}
