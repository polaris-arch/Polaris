//! First runtime-bound Slint desktop application, isolated profile only.
//! Legacy Tauri linkage is transitional: this does not construct a Tauri
//! window, app or IPC bridge, but reuses the existing AppRuntime package.
use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, PendingApplication,
};
use polaris_lib::slint_desktop::{
    SlintDesktopHost, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintPendingCursor,
    SlintPendingRead, SlintPendingView, SlintSavedExitCursor, SlintSavedExitRead,
};
use slint::ComponentHandle;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
        Arc, Mutex,
    },
    time::Duration,
};

slint::include_modules!();
mod appearance;
mod dashboard_window;
mod binding {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../application-ui/slint_home.rs"
    ));
}

fn exit_text(exit: SlintExitLabel) -> ExitLabel {
    match exit {
        SlintExitLabel::Unknown => ExitLabel::Unknown,
        SlintExitLabel::Direct => ExitLabel::Direct,
        SlintExitLabel::Blocked => ExitLabel::Blocked,
        SlintExitLabel::Named(name) => ExitLabel::Named(name),
    }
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
    use polaris_linux_instance::{admit, Admission, Launch, POLARIS_ID};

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
                dashboard_window::recall_callback!(tx),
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
    let host = SlintDesktopHost::isolated()?;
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
    ui.set_settings_enabled(true);
    if let Some(baseline) = host.bundled_core_version() {
        ui.set_bundled_core(baseline.into());
    }
    if configured {
        if let Ok(appearance) = host.appearance() {
            crate::appearance::bind(&ui, appearance);
        }
    }
    // The poller feeds the Rust projection; it never queues writes to Slint.
    let state = Arc::new(Mutex::new(HomeApplicationState::default()));
    let running = Arc::new(AtomicBool::new(true));
    let staged_launch = recall.is_some();
    let quit = Arc::new(AtomicBool::new(false));
    let placement = dashboard_window::WindowPlacement::bind(
        &ui,
        host.clone(),
        executor.handle().clone(),
        state.clone(),
        running.clone(),
        quit.clone(),
        recall,
    )?;
    let poll_state = state.clone();
    let poll_running = running.clone();
    let reader = host.clone();
    let poller = executor.spawn(async move {
        let mut pending_cursor = SlintPendingCursor::default();
        let mut saved_exit_cursor = SlintSavedExitCursor::default();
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
                    exit_text(exit),
                ),
            };
            let saved_exit = if phase == CorePhase::Stopped {
                reader.read_saved_home_exit_if_changed(&mut saved_exit_cursor)
            } else {
                saved_exit_cursor = SlintSavedExitCursor::default();
                SlintSavedExitRead::Unavailable
            };
            let pending = if configured {
                reader.read_pending_if_changed(&mut pending_cursor)
            } else {
                SlintPendingRead::Superseded
            };
            if let Ok(mut state) = poll_state.lock() {
                state.observe_core_status(phase, exit, snapshot.waiting_for_network);
                state.observe_stopped_fault(snapshot.stopped_fault);
                match saved_exit {
                    SlintSavedExitRead::Unchanged => {}
                    SlintSavedExitRead::Unavailable => {
                        state.observe_saved_stopped_exit(ExitLabel::Unknown)
                    }
                    SlintSavedExitRead::Snapshot(exit) => {
                        state.observe_saved_stopped_exit(exit_text(exit))
                    }
                }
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
    let result = if staged_launch {
        ui.show().and_then(|()| slint::run_event_loop_until_quit())
    } else {
        ui.run()
    };
    running.store(false, Ordering::Release);
    drop(placement);
    #[cfg(target_os = "linux")]
    if let Some(signal) = signal {
        signal.abort();
    }
    // Drain our two runtime owners before releasing the process-wide bus name.
    drop(ui);
    poller.abort();
    let _ = executor.block_on(poller);
    drop(host);
    result.map_err(Into::into)
}
