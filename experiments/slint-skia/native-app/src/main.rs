//! First runtime-bound Slint desktop application, isolated profile only.
//! Legacy Tauri linkage is transitional: this does not construct a Tauri
//! window, app or IPC bridge, but reuses the existing AppRuntime package.
use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, PendingApplication,
    RateSample,
};
use polaris_lib::slint_desktop::{
    SlintDesktopHost, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintPendingCursor,
    SlintPendingRead, SlintPendingView, SlintRateObservation,
};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
        Arc, Mutex,
    },
    time::Duration,
};

slint::include_modules!();
mod binding {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../application-ui/slint_home.rs"
    ));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args_os().skip(1).collect::<Vec<_>>();
    let executor = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match mode.as_slice() {
        [] => run_dashboard(&executor, false, None),
        [mode] if mode == "--headless-check" => run_dashboard(&executor, true, None),
        #[cfg(target_os = "linux")]
        [mode] if mode == "--linux-desktop-admission" => run_linux_admitted(&executor),
        _ => Err(
            "usage: polaris-slint-native-app [--headless-check | --linux-desktop-admission]".into(),
        ),
    }
}

#[cfg(target_os = "linux")]
fn run_linux_admitted(
    executor: &tokio::runtime::Runtime,
) -> Result<(), Box<dyn std::error::Error>> {
    use polaris_linux_instance::{admit, offer_recall, Admission, Launch, POLARIS_ID};

    // Do not take the formally installed name on a user's desktop session.
    // This staging mode must name the same disposable Unix session explicitly.
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
    let private = std::env::var("POLARIS_MIGRATION_PRIVATE_DBUS")?;
    if address != private || !address.starts_with("unix:path=/tmp/") || address.contains(';') {
        return Err(
            "desktop admission requires the explicitly named private Unix session bus".into(),
        );
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let admission = executor.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            admit(
                POLARIS_ID,
                None,
                move |_| offer_recall(&tx),
                Launch::recall_only,
                Some(Duration::from_secs(2)),
            ),
        )
        .await
    })??;
    match admission {
        Admission::Primary(lease) => {
            let result = run_dashboard(executor, false, Some(rx));
            executor.block_on(lease.release());
            result
        }
        Admission::Forwarded => Ok(()),
    }
}

fn run_dashboard(
    executor: &tokio::runtime::Runtime,
    headless: bool,
    recall: Option<Receiver<()>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let profile = tempfile::Builder::new()
        .prefix("polaris-slint-native-")
        .tempdir()?;
    let profile_path = profile.path().canonicalize()?;
    let host = SlintDesktopHost::isolated(&profile_path)?;
    if headless {
        return executor.block_on(polaris_lib::slint_desktop::verify_cold_wiring(
            &host,
            executor.handle(),
        ));
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia".into())
        .select()?;

    // Hydrate before the first visible frame. No window event loop or user
    // real profile is blocked while the existing startup store is read.
    let configured = host
        .config()
        .ok()
        .is_some_and(|cfg| cfg["success"].as_bool() == Some(true));
    let ui = Dashboard::new()?;
    if configured {
        if let Ok(appearance) = host.appearance() {
            ui.set_language(match appearance.language {
                "zh-CN" => 0,
                "en-US" => 1,
                "zh-TW" => 2,
                "ru" => 3,
                "fa" => 4,
                _ => 1,
            });
            if let Some(dark) = appearance.dark_override {
                ui.set_dark(dark);
            }
        }
    }
    // The poller feeds the Rust projection; it never queues writes to Slint.
    let state = Arc::new(Mutex::new(HomeApplicationState::default()));
    let running = Arc::new(AtomicBool::new(true));
    let poll_state = state.clone();
    let poll_running = running.clone();
    let reader = host.clone();
    let poller = executor.spawn(async move {
        let mut pending_cursor = SlintPendingCursor::default();
        while poll_running.load(Ordering::Acquire) {
            let snapshot = if configured {
                reader.home_snapshot().await
            } else {
                SlintHomeSnapshot::unavailable()
            };
            let (phase, exit) = match snapshot.core {
                SlintHomeObservation::Unavailable => (CorePhase::Unavailable, ExitLabel::Unknown),
                SlintHomeObservation::Stopped { .. } => (CorePhase::Stopped, ExitLabel::Unknown),
                SlintHomeObservation::Starting => (CorePhase::Starting, ExitLabel::Unknown),
                SlintHomeObservation::Running { run, exit } => (
                    CorePhase::Running(CoreRun {
                        generation: run.generation,
                        pid: u64::from(run.pid),
                        started_at: run.started_at,
                    }),
                    match exit {
                        SlintExitLabel::Unknown => ExitLabel::Unknown,
                        SlintExitLabel::Direct => ExitLabel::Direct,
                        SlintExitLabel::Blocked => ExitLabel::Blocked,
                        SlintExitLabel::Named(name) => ExitLabel::Named(name),
                    },
                ),
            };
            let pending = if configured {
                reader.read_pending_if_changed(&mut pending_cursor)
            } else {
                SlintPendingRead::Superseded
            };
            if let Ok(mut state) = poll_state.lock() {
                state.observe_core_status(phase, exit, snapshot.waiting_for_network);
                match pending {
                    SlintPendingRead::Unchanged => {}
                    SlintPendingRead::Superseded => state.invalidate_pending(),
                    SlintPendingRead::Snapshot(receipt) => {
                        state.observe_pending(match receipt.view {
                            SlintPendingView::Empty => PendingApplication::Hidden,
                            SlintPendingView::SavedNodes(count) => {
                                PendingApplication::SavedNodes(count)
                            }
                            SlintPendingView::SavedConfig => PendingApplication::SavedConfig,
                            SlintPendingView::NativeRetirement => {
                                PendingApplication::NativeRetirement
                            }
                            SlintPendingView::Unconfirmed => PendingApplication::Unconfirmed,
                        })
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
    });
    let lease = Rc::new(RefCell::new(Some(host.attach_stats(executor.handle())?)));
    if let Some(view) = lease.borrow().as_ref() {
        view.set_visible(true);
    }
    let staged_launch = recall.is_some();
    let quit = Arc::new(AtomicBool::new(false));
    // The staged launcher has no rollout tray yet. SIGINT is its explicit,
    // controlled exit path; the UI loop owns shutdown and drops the stats lease.
    #[cfg(target_os = "linux")]
    let signal = staged_launch.then(|| {
        let quit = quit.clone();
        executor.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                quit.store(true, Ordering::Release);
            }
        })
    });
    let for_close = lease.clone();
    let stop_poll = running.clone();
    ui.window().on_close_requested(move || {
        if !staged_launch {
            stop_poll.store(false, Ordering::Release);
        }
        if let Some(view) = for_close.borrow_mut().take() {
            view.set_visible(false);
        }
        CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    let timer = Timer::default();
    let cursor = RefCell::new(HomeViewCursor::default());
    let recall_reader = host.clone();
    let recall_executor = executor.handle().clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if quit.load(Ordering::Acquire) {
            let _ = slint::quit_event_loop();
            return;
        }
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if recall
            .as_ref()
            .is_some_and(|inbox| inbox.try_recv().is_ok())
        {
            if lease.borrow().is_none() {
                match recall_reader.attach_stats(&recall_executor) {
                    Ok(view) => {
                        view.set_visible(true);
                        *lease.borrow_mut() = Some(view);
                    }
                    Err(error) => {
                        eprintln!("desktop recall could not reattach statistics: {error}")
                    }
                }
            }
            if let Err(error) = ui.show() {
                eprintln!("desktop recall could not show the existing window: {error}");
            }
        }
        let frame = lease
            .borrow()
            .as_ref()
            .and_then(|view| view.take_rate_observation());
        let view = if let Ok(mut state) = state.lock() {
            match frame {
                Some(SlintRateObservation::Timed {
                    generation,
                    observed_at_ms,
                    measured,
                }) => state.observe_rates(RateSample {
                    generation,
                    observed_at_ms,
                    measured,
                }),
                Some(SlintRateObservation::Unmeasured) => state.clear_unmeasured(),
                None => {}
            }
            state.view_since_at(
                &mut cursor.borrow_mut(),
                SlintDesktopHost::home_traffic_now_ms(),
            )
        } else {
            return;
        };
        if let Some(view) = view {
            ui.set_home(binding::model(&view));
        }
    });
    let result = if staged_launch {
        ui.show().and_then(|()| slint::run_event_loop_until_quit())
    } else {
        ui.run()
    };
    running.store(false, Ordering::Release);
    timer.stop();
    #[cfg(target_os = "linux")]
    if let Some(signal) = signal {
        signal.abort();
    }
    // Drain our two runtime owners before releasing the process-wide bus name.
    drop(timer);
    drop(ui);
    poller.abort();
    let _ = executor.block_on(poller);
    drop(host);
    drop(profile);
    result.map_err(Into::into)
}
