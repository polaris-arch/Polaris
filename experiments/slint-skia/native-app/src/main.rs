//! First runtime-bound Slint desktop application, isolated profile only.
//! Legacy Tauri linkage is transitional: this does not construct a Tauri
//! window, app or IPC bridge, but reuses the existing AppRuntime package.
use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeStoppedFault, PendingApplication,
};
use polaris_lib::slint_desktop::{
    SlintDesktopHost, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintPendingCursor,
    SlintPendingRead, SlintPendingView, SlintSavedExitCursor, SlintSavedExitRead,
    SlintStoppedFault,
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

use polaris_slint_desktop_surface::{binding, window::{WindowIngress, WindowWake}, Dashboard};

mod appearance;
mod dashboard_window;

fn exit_text(exit: SlintExitLabel) -> ExitLabel {
    match exit {
        SlintExitLabel::Unknown => ExitLabel::Unknown,
        SlintExitLabel::Direct => ExitLabel::Direct,
        SlintExitLabel::Blocked => ExitLabel::Blocked,
        SlintExitLabel::Named(name) => ExitLabel::Named(name),
    }
}

#[cfg(target_os = "linux")]
const LAUNCHER_USAGE: &str =
    "usage: polaris-slint-native-app [--version | --help | --headless-check | --linux-desktop-admission]";
#[cfg(not(target_os = "linux"))]
const LAUNCHER_USAGE: &str =
    "usage: polaris-slint-native-app [--version | --help | --headless-check]";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use polaris_application_ui::desktop_cli::{desktop_cli_query, DesktopCliQuery};
    use polaris_lib::slint_desktop::desktop_cli_version_line;

    let mode = std::env::args_os().skip(1).collect::<Vec<_>>();
    match desktop_cli_query(&mode) {
        Some(DesktopCliQuery::Version) => {
            println!(
                "{} (product build version; installed package not checked)",
                desktop_cli_version_line(),
            );
            return Ok(());
        }
        Some(DesktopCliQuery::Help) => {
            println!("{LAUNCHER_USAGE}");
            return Ok(());
        }
        None => {}
    }
    let executor = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match mode.as_slice() {
        [] => run_dashboard(&executor, SlintDesktopHost::isolated()?, None),
        [mode] if mode == "--headless-check" => {
            let host = SlintDesktopHost::isolated()?;
            executor.block_on(polaris_lib::slint_desktop::verify_cold_wiring(
                &host,
                executor.handle(),
            ))
        }
        #[cfg(target_os = "linux")]
        [mode] if mode == "--linux-desktop-admission" => run_linux_admitted(&executor),
        _ => Err(LAUNCHER_USAGE.into()),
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
    let wake = WindowWake::default();
    let callback_wake = wake.clone();
    let admission = executor.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            admit(
                POLARIS_ID,
                None,
                dashboard_window::recall_callback!(tx, callback_wake),
                Launch::recall_only,
                Some(Duration::from_secs(2)),
            ),
        )
        .await
    })??;
    match admission {
        Admission::Primary(lease) => {
            let result = (|| {
                let host = SlintDesktopHost::isolated()?;
                run_dashboard(executor, host, Some((rx, wake)))
            })();
            executor.block_on(lease.release());
            result
        }
        Admission::Forwarded => Ok(()),
    }
}

fn run_dashboard(
    executor: &tokio::runtime::Runtime,
    host: SlintDesktopHost,
    recall: Option<(Receiver<()>, WindowWake)>,
) -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia".into())
        .select()?;

    // Project only typed first-frame data after loading our private profile.
    // No JSON snapshot, product maintenance or second appearance read here.
    let appearance = host.prepare_isolated_appearance().ok();
    let configured = appearance.is_some();
    let ui = Dashboard::new()?;
    ui.set_settings_enabled(true);
    if let Some(baseline) = host.bundled_core_version() {
        ui.set_bundled_core(baseline.into());
    }
    if let Some(appearance) = appearance {
        crate::appearance::bind(&ui, appearance);
    }
    // The poller feeds the Rust projection; it never queues writes to Slint.
    let state = Arc::new(Mutex::new(HomeApplicationState::default()));
    let running = Arc::new(AtomicBool::new(true));
    let staged_launch = recall.is_some();
    #[cfg(target_os = "linux")]
    let quit_wake = recall.as_ref().map(|(_, wake)| wake.clone());
    let ingress = recall.map(|(inbox, wake)| WindowIngress::new(inbox, wake));
    let quit = Arc::new(AtomicBool::new(false));
    let placement = dashboard_window::WindowPlacement::bind(
        &ui,
        host.clone(),
        executor.handle().clone(),
        state.clone(),
        running.clone(),
        quit.clone(),
        ingress.as_ref(),
    )?;
    let poll_state = state.clone();
    let poll_running = running.clone();
    let reader = host.clone();
    let poller = executor.spawn(async move {
        let mut pending_cursor = SlintPendingCursor::default();
        let mut saved_exit_cursor = SlintSavedExitCursor::default();
        let mut last_stopped_generation = None;
        while poll_running.load(Ordering::Acquire) {
            let (snapshot, exit_scope) = if configured {
                reader.home_snapshot_with_exit_scope().await
            } else {
                (SlintHomeSnapshot::unavailable(), None)
            };
            let (phase, exit, stopped_generation) = match snapshot.core {
                SlintHomeObservation::Unavailable => (CorePhase::Unavailable, ExitLabel::Unknown, None),
                SlintHomeObservation::Stopped { generation } => {
                    (CorePhase::Stopped, ExitLabel::Unknown, Some(generation))
                }
                SlintHomeObservation::Starting => (CorePhase::Starting, ExitLabel::Unknown, None),
                SlintHomeObservation::Running { run, exit } => (
                    CorePhase::Running(CoreRun {
                        generation: run.generation,
                        pid: u64::from(run.pid),
                        started_at: run.started_at,
                    }),
                    exit_text(exit),
                    None,
                ),
            };
            if last_stopped_generation != stopped_generation {
                saved_exit_cursor = SlintSavedExitCursor::default();
                last_stopped_generation = stopped_generation;
            }
            let saved_exit = if stopped_generation.is_some() {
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
                if let Some(generation) = stopped_generation {
                    state.observe_owned_stopped(generation);
                } else {
                    state.observe_core_status(phase, exit, snapshot.waiting_for_network);
                    if let Some(scope) = exit_scope {
                        state.bind_running_exit_scope(scope);
                    }
                }
                state.observe_stopped_fault(match snapshot.stopped_fault {
                    SlintStoppedFault::None => HomeStoppedFault::None,
                    SlintStoppedFault::Generic => HomeStoppedFault::Generic,
                    SlintStoppedFault::HelperRegistration => HomeStoppedFault::HelperRegistration,
                });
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
    let signal = quit_wake.map(|wake| {
        let quit = quit.clone();
        executor.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                quit.store(true, Ordering::Release);
                wake.request();
            }
        })
    });
    let result = if staged_launch {
        ui.show().and_then(|()| slint::run_event_loop_until_quit())
    } else {
        ui.run()
    };
    running.store(false, Ordering::Release);
    drop(ingress);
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
