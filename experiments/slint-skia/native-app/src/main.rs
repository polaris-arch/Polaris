//! First runtime-bound Slint desktop application, isolated profile only.
//! Legacy Tauri linkage is transitional: this does not construct a Tauri
//! window, app or IPC bridge, but reuses the existing AppRuntime package.
use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
};
use polaris_lib::slint_desktop::{
    SlintDesktopHost, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintRateObservation,
};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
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
    let headless = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [mode] if mode == "--headless-check" => true,
        _ => return Err("usage: polaris-slint-native-app [--headless-check]".into()),
    };

    let profile = tempfile::Builder::new()
        .prefix("polaris-slint-native-")
        .tempdir()?;
    let profile_path = profile.path().canonicalize()?;
    let executor = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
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
    executor.spawn(async move {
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
            if let Ok(mut state) = poll_state.lock() {
                state.observe_core_status(phase, exit, snapshot.waiting_for_network);
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
    });
    let lease = Rc::new(RefCell::new(Some(host.attach_stats(executor.handle())?)));
    if let Some(view) = lease.borrow().as_ref() {
        view.set_visible(true);
    }
    let for_close = lease.clone();
    let stop_poll = running.clone();
    ui.window().on_close_requested(move || {
        stop_poll.store(false, Ordering::Release);
        if let Some(view) = for_close.borrow_mut().take() {
            view.set_visible(false);
        }
        CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    let timer = Timer::default();
    let cursor = RefCell::new(HomeViewCursor::default());
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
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
    ui.run()?;
    running.store(false, Ordering::Release);
    timer.stop();
    // Explicit runtime ownership stays here until the desktop launcher exits.
    drop(host);
    drop(executor);
    drop(profile);
    Ok(())
}
