use crate::desktop_instance::RecallInbox;
use crate::slint_desktop::{projection::RuntimeStatus, SlintDesktopHost, SlintHomeObservation};
use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState, RateSample};
use polaris_slint_desktop_surface::{
    window::{
        WindowIngress, WindowPlacement, WindowStatusAttachment, WindowStatusSource, WindowWake,
        WINDOW_TICK,
    },
    Dashboard,
};
use slint::{platform::WindowEvent, CloseRequestResponse, ComponentHandle};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
};

pub(super) fn dashboard_recall_reattaches_one_runtime_and_terminal_exit_closes_ingress(
    host: &SlintDesktopHost,
    executor: &tokio::runtime::Runtime,
) -> Result<(), Box<dyn std::error::Error>> {
    i_slint_backend_testing::init_integration_test_with_mock_time();
    let tick = || i_slint_backend_testing::mock_elapsed_time(WINDOW_TICK);
    let dispatch_wakes = || -> Result<(), Box<dyn std::error::Error>> {
        slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        })?;
        slint::run_event_loop_until_quit()?;
        Ok(())
    };
    let initial = executor.block_on(host.home_snapshot_with_exit_scope()).0;
    let SlintHomeObservation::Stopped { generation } = initial.core else {
        panic!("cold fixture must report a stopped Core");
    };
    let mut state = HomeApplicationState::default();
    state.observe_owned_stopped(generation);
    let state = Arc::new(Mutex::new(state));
    let close_allowed = Rc::new(Cell::new(false));
    let wake = WindowWake::default();
    let (inbox, receiver) = RecallInbox::new();
    let ingress = WindowIngress::new(receiver, wake.clone());
    let recall = || {
        assert!(inbox.offer());
        wake.request();
    };
    recall();

    let ui = Dashboard::new()?;
    let presentations = Rc::new(Cell::new(0));
    let close = || {
        ui.window()
            .dispatch_event_with_result(WindowEvent::CloseRequested)
    };
    let bind = || {
        let close_allowed = close_allowed.clone();
        let presentations = presentations.clone();
        WindowPlacement::bind(
            &ui,
            RuntimeStatus {
                host: host.clone(),
                executor: executor.handle().clone(),
            },
            state.clone(),
            &ingress,
            move |ui| {
                assert!(!ui.window().is_visible());
                presentations.set(presentations.get() + 1);
            },
            move || {
                if close_allowed.get() {
                    CloseRequestResponse::HideWindow
                } else {
                    CloseRequestResponse::KeepWindowShown
                }
            },
        )
    };
    let placement = bind()?;
    assert!(
        bind().is_err(),
        "a second placement cannot replace the live target"
    );
    assert!(!ui.window().is_visible());
    assert_eq!(presentations.get(), 0);
    dispatch_wakes()?;
    assert_eq!(presentations.get(), 1);
    assert!(
        ui.window().is_visible(),
        "the pre-window recall was delivered"
    );
    close()?;
    assert!(
        ui.window().is_visible(),
        "the close callback can veto dismissal"
    );
    assert!(placement.is_refresh_scheduled());
    assert_eq!(host.status_viewers(), 1);

    ui.window().set_minimized(true);
    tick();
    assert_eq!(host.status_viewers(), 1);
    recall();
    recall();
    assert!(
        ui.window().is_minimized(),
        "recall admission only queues intent"
    );
    dispatch_wakes()?;
    assert!(!ui.window().is_minimized());
    assert_eq!(presentations.get(), 1);
    assert!(host.attach_stats(executor.handle()).is_err());

    close_allowed.set(true);
    close()?;
    assert!(!ui.window().is_visible());
    assert!(!placement.is_refresh_scheduled());
    assert_eq!(host.status_viewers(), 0);

    let other = host.attach_stats(executor.handle())?;
    state
        .lock()
        .unwrap()
        .observe_pending(polaris_application_ui::PendingApplication::SavedNodes(2));
    recall();
    tick();
    assert!(
        !ui.window().is_visible(),
        "the parked window needs a dispatch"
    );
    dispatch_wakes()?;
    assert!(ui.window().is_visible());
    assert_eq!(ui.get_home().pending_nodes, 2);
    assert_eq!(presentations.get(), 2);
    assert_eq!(
        host.status_viewers(),
        1,
        "the other view still has the only lease"
    );
    drop(other);

    recall();
    drop(placement);
    dispatch_wakes()?;
    assert!(!ui.window().is_visible());
    assert_eq!(host.status_viewers(), 0);
    let reattached = bind()?;
    dispatch_wakes()?;
    assert!(
        ui.window().is_visible(),
        "window disposal retained the queued recall"
    );
    assert_eq!(host.status_viewers(), 1);
    assert_eq!(
        executor
            .block_on(host.home_snapshot_with_exit_scope())
            .0
            .core,
        SlintHomeObservation::Stopped { generation }
    );

    close()?;
    recall();
    inbox.stop();
    wake.close();
    dispatch_wakes()?;
    assert!(
        !ui.window().is_visible(),
        "terminal exit wins over queued recall"
    );
    assert!(!reattached.is_refresh_scheduled());
    assert_eq!(presentations.get(), 3);
    assert!(!inbox.offer(), "terminal exit stops accepting recalls");
    drop(reattached);
    drop(ui);

    dashboard_discards_replaced_run_before_more_delivery()?;
    Ok(())
}

fn dashboard_discards_replaced_run_before_more_delivery() -> Result<(), Box<dyn std::error::Error>>
{
    struct Status(Rc<Cell<u64>>);
    struct Attachment;

    impl WindowStatusSource for Status {
        type Attachment = Attachment;

        fn attach(&self) -> Result<Attachment, String> {
            Ok(Attachment)
        }
        fn now_ms(&self) -> u64 {
            1_200
        }
        fn home_core_generation(&self) -> u64 {
            self.0.get()
        }
        fn can_consume(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool {
            visible && !read_minimized()
        }
    }

    impl WindowStatusAttachment for Attachment {
        fn set_visible(&self, _: bool) {}
        fn apply_latest_rate(&self, _: &mut HomeApplicationState) {}
    }

    let ui = Dashboard::new()?;
    let generation = Rc::new(Cell::new(2));
    let mut state = HomeApplicationState::default();
    state.observe_core(
        CorePhase::Running(CoreRun {
            generation: 2,
            pid: 3,
            started_at: 4,
        }),
        ExitLabel::Named("current outlet".into()),
    );
    for observed_at_ms in [1_000, 1_200] {
        state.observe_rates(RateSample {
            generation: 2,
            observed_at_ms,
            measured: Some((23, 0)),
        });
    }
    let (_, receiver) = RecallInbox::new();
    let ingress = WindowIngress::new(receiver, WindowWake::default());
    let _placement = WindowPlacement::bind(
        &ui,
        Status(generation.clone()),
        Arc::new(Mutex::new(state)),
        &ingress,
        |_| {},
        || CloseRequestResponse::HideWindow,
    )?;
    ui.show()?;
    i_slint_backend_testing::mock_elapsed_time(WINDOW_TICK);
    let before = ui.get_home();
    assert_eq!(before.exit_name.as_str(), "current outlet");
    assert_eq!(before.download.as_str(), "0 B/s");
    assert!(!before.upload_path.is_empty());
    assert!(!before.traffic_axis_upper.is_empty());

    generation.set(3);
    i_slint_backend_testing::mock_elapsed_time(WINDOW_TICK);
    let after = ui.get_home();
    assert_eq!(after.phase, 0);
    assert!(after.exit_name.is_empty());
    assert_eq!(after.download.as_str(), "—");
    assert!(after.upload_path.is_empty());
    assert!(after.download_path.is_empty());
    assert!(after.traffic_axis_upper.is_empty());
    Ok(())
}
