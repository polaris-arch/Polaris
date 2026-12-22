use polaris_application_ui::HomeApplicationState;
use polaris_slint_desktop_surface::{
    window::{
        WindowIngress, WindowPlacement as SurfaceWindowPlacement, WindowStatusAttachment,
        WindowStatusSource, WindowWake,
    },
    Dashboard,
};
use slint::{CloseRequestResponse, ComponentHandle};
use std::{
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex},
    thread,
    time::Duration,
};

#[test]
fn terminal_quit_closes_ingress_but_window_disposal_only_releases_status(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::Cell, rc::Rc};

    struct Status(Rc<Cell<usize>>);
    struct Lease(Rc<Cell<usize>>);

    impl WindowStatusSource for Status {
        type Attachment = Lease;
        fn attach(&self) -> Result<Lease, String> {
            Ok(Lease(self.0.clone()))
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

    impl WindowStatusAttachment for Lease {
        fn set_visible(&self, _: bool) {}
        fn apply_latest_rate(&self, _: &mut HomeApplicationState) {}
    }

    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    // This integration binary owns the testing backend once. Commit quit
    // inside its running loop so this checks terminal dispatch, not RAII.
    i_slint_backend_testing::init_integration_test_with_mock_time();
    {
        let ui = Dashboard::new()?;
        let (tx, rx) = mpsc::sync_channel(1);
        let wake = WindowWake::default();
        let ingress = WindowIngress::new(rx, wake.clone());
        let quit = Arc::new(AtomicBool::new(false));
        let _placement = SurfaceWindowPlacement::bind(
            &ui,
            Status(Rc::new(Cell::new(0))),
            Arc::new(Mutex::new(HomeApplicationState::default())),
            quit.clone(),
            Some(&ingress),
            || CloseRequestResponse::KeepWindowShown,
        )?;
        ui.show()?;
        tx.try_send(())?;
        slint::invoke_from_event_loop(move || {
            quit.store(true, Ordering::Release);
            wake.request();
        })?;
        let (done, pending) = mpsc::channel::<()>();
        let watchdog = thread::spawn(move || {
            if pending.recv_timeout(Duration::from_secs(3)).is_ok() {
                false
            } else {
                let _ = slint::quit_event_loop();
                true
            }
        });
        let outcome = slint::run_event_loop_until_quit();
        let _ = done.send(());
        assert!(!watchdog.join().unwrap(), "terminal wake was not delivered");
        outcome?;
        assert_eq!(tx.try_send(()), Err(mpsc::TrySendError::Disconnected(())));
    }

    let ui = Dashboard::new()?;
    let detached = Rc::new(Cell::new(0));
    let (tx, rx) = mpsc::sync_channel(1);
    let wake = WindowWake::default();
    let ingress = WindowIngress::new(rx, wake.clone());
    let bind = || {
        SurfaceWindowPlacement::bind(
            &ui,
            Status(detached.clone()),
            Arc::new(Mutex::new(HomeApplicationState::default())),
            Arc::new(AtomicBool::new(false)),
            Some(&ingress),
            || CloseRequestResponse::HideWindow,
        )
    };
    let flush = || -> Result<(), Box<dyn std::error::Error>> {
        slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        })?;
        slint::run_event_loop_until_quit()?;
        Ok(())
    };
    let placement = bind()?;
    assert!(bind().is_err(), "must not replace a live target");
    assert_eq!(detached.get(), 0);
    ui.show()?;
    tx.try_send(())?;
    wake.request();
    drop(placement);
    flush()?; // The already posted callback observes no current attachment.
    assert!(!ui.window().is_visible());
    assert_eq!(detached.get(), 1);
    assert_eq!(tx.try_send(()), Err(mpsc::TrySendError::Full(())));

    let replacement = bind()?; // Reuse the same Dashboard and process.
    flush()?;
    assert!(ui.window().is_visible(), "rebind must deliver the retained recall");
    assert_eq!(tx.try_send(()), Ok(()));
    drop(ingress);
    drop(replacement);
    assert_eq!(detached.get(), 2);
    assert_eq!(tx.try_send(()), Err(mpsc::TrySendError::Disconnected(())));
    Ok(())
}
