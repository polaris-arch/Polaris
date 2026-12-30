//! Main-window geometry shares the installed profile's existing state file.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use polaris_slint_desktop_surface::Dashboard;
use polaris_store::{ConfigFs, StdFs};
use serde_json::{json, Value};
use slint::winit_030::{winit::event::WindowEvent, WinitWindowAccessor};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize, Timer, TimerMode};

use crate::runtime::AppRuntime;

// A compositor may expose only the window size. Keep legacy numeric fields
// readable without making the next session restore an invented position.
const UNKNOWN_POSITION: (i32, i32) = (i32::MIN, i32::MIN);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Geometry {
    size: (u32, u32),
    position: Option<(i32, i32)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Preferences {
    geometry: Option<Geometry>,
    sidebar: Option<bool>,
}

#[derive(Default)]
struct SaveState {
    latest: Preferences,
    saved: Preferences,
    running: bool,
    suspended: bool,
}

// Owned by the desktop session, including the time between window mounts.
// Never hold the state lock across a file operation.
pub(crate) struct WindowWrites {
    path: PathBuf,
    state: Mutex<SaveState>,
    idle: tokio::sync::Notify,
}

impl WindowWrites {
    pub(crate) fn new(path: PathBuf) -> Self {
        let saved = match read_file(&path) {
            Ok(state) => Preferences {
                geometry: read_main(&state),
                sidebar: state["sidebarCollapsed"].as_bool(),
            },
            Err(error) => {
                log::warn!("could not read desktop window state: {error}");
                Preferences::default()
            }
        };
        Self {
            path,
            state: Mutex::new(SaveState {
                saved,
                latest: saved,
                ..Default::default()
            }),
            idle: tokio::sync::Notify::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SaveState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn enqueue(self: &Arc<Self>, geometry: Option<Geometry>, sidebar: Option<bool>) {
        let mut state = self.state();
        if state.suspended {
            return;
        }
        if let Some(mut snapshot) = geometry {
            snapshot.position = snapshot
                .position
                .or_else(|| state.latest.geometry.and_then(|g| g.position));
            state.latest.geometry = Some(snapshot);
        }
        if sidebar.is_some() {
            state.latest.sidebar = sidebar;
        }
        if !state.running && state.latest != state.saved {
            state.running = true;
            let writer = self.clone();
            drop(tokio::task::spawn_blocking(move || writer.persist()));
        }
    }

    fn persist(&self) {
        let mut state = self.state();
        while state.latest != state.saved {
            let next = state.latest;
            let saved = state.saved;
            drop(state);
            let result = save_file(
                &self.path,
                next.geometry.filter(|_| next.geometry != saved.geometry),
                next.sidebar.filter(|_| next.sidebar != saved.sidebar),
            );
            if let Err(error) = &result {
                log::warn!("could not save desktop window state: {error}");
            }
            state = self.state();
            if result.is_err() {
                // Leave failed changes dirty. Retry on a new event, never spin.
                if next == state.latest {
                    break;
                }
            } else {
                state.saved = next;
            }
        }
        state.running = false;
        self.idle.notify_waiters();
    }

    pub(super) fn set_suspended(&self, suspended: bool) -> bool {
        std::mem::replace(&mut self.state().suspended, suspended)
    }

    pub(crate) async fn finish(self: &Arc<Self>) {
        self.drain().await;
        // A failed write may be the last event of this session. Retry once, unless uninstalled.
        self.enqueue(None, None);
        self.drain().await;
    }

    // Only profile removal and the end of the event loop need durable completion.
    pub(crate) async fn drain(&self) {
        loop {
            let idle = self.idle.notified();
            if !self.state().running {
                return;
            }
            idle.await;
        }
    }
}

pub(crate) struct WindowGeometry {
    owner: Weak<AppRuntime>,
    writes: Arc<WindowWrites>,
    restore: Cell<Option<Geometry>>,
    pending: Cell<Option<Geometry>>,
    pending_sidebar: Cell<Option<bool>>,
    timer: Timer,
}

impl WindowGeometry {
    pub(crate) fn new(
        ui: &Dashboard,
        owner: &Arc<AppRuntime>,
        writes: Arc<WindowWrites>,
    ) -> Rc<Self> {
        ui.set_mac_sidebar(cfg!(target_os = "macos"));
        let latest = writes.state().latest;
        ui.set_sidebar_collapsed(latest.sidebar.unwrap_or(false));
        let saved = latest.geometry.filter(|_| remembers_window(owner));
        if let Some(saved) = saved {
            ui.window()
                .set_size(PhysicalSize::new(saved.size.0, saved.size.1));
        }
        let geometry = Rc::new(Self {
            owner: Arc::downgrade(owner),
            writes,
            restore: Cell::new(saved.filter(|saved| saved.position.is_some())),
            pending: Cell::new(None),
            pending_sidebar: Cell::new(None),
            timer: Timer::default(),
        });
        let target = Rc::downgrade(&geometry);
        ui.on_sidebar_toggled(move |collapsed| {
            if let Some(target) = target.upgrade() {
                target.pending_sidebar.set(Some(collapsed));
                target.schedule_save();
            }
        });
        geometry
    }

    pub(crate) fn on_event(self: &Rc<Self>, ui: &Dashboard, event: &WindowEvent) {
        #[cfg(target_os = "macos")]
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(true)) {
            ui.window().with_winit_window(|native| {
                super::super::desktop::titlebar::align(ui, native);
            });
        }
        let geometry_changed = matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_));
        if !geometry_changed && !matches!(event, WindowEvent::Focused(true)) {
            return;
        }
        if !self
            .owner
            .upgrade()
            .is_some_and(|owner| remembers_window(&owner))
        {
            self.restore.take();
            self.pending.take();
            return;
        }
        let Some(observed) = ui
            .window()
            .with_winit_window(|window| {
                if let Some(saved) = self.restore.take() {
                    if let Some(position) = saved.position {
                        let intersects = window.available_monitors().any(|monitor| {
                            let origin = monitor.position();
                            let bounds = monitor.size();
                            overlaps(
                                position,
                                saved.size,
                                (origin.x, origin.y),
                                (bounds.width, bounds.height),
                            )
                        });
                        if window.outer_position().is_ok() && intersects {
                            ui.window()
                                .set_position(PhysicalPosition::new(position.0, position.1));
                        }
                    }
                    return None;
                }
                if !geometry_changed
                    || !ui.window().is_visible()
                    || window.is_maximized()
                    || window.is_minimized() == Some(true)
                    || window.fullscreen().is_some()
                {
                    return None;
                }
                let size = window.inner_size();
                let position = window
                    .outer_position()
                    .ok()
                    .map(|position| (position.x, position.y));
                valid_size((size.width, size.height)).then_some(Geometry {
                    size: (size.width, size.height),
                    position,
                })
            })
            .flatten()
        else {
            return;
        };
        self.pending.set(Some(observed));
        self.schedule_save();
    }

    // Coalesce both preferences after the animation. Unmount hands off the final snapshot immediately.
    fn schedule_save(self: &Rc<Self>) {
        let geometry = Rc::downgrade(self);
        self.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(350),
            move || {
                if let Some(geometry) = geometry.upgrade() {
                    geometry.flush();
                }
            },
        );
    }

    pub(crate) fn flush(&self) {
        let collapsed = self.pending_sidebar.take();
        let geometry = self.pending.take().filter(|_| {
            self.owner
                .upgrade()
                .is_some_and(|owner| remembers_window(&owner))
        });
        if geometry.is_some() || collapsed.is_some() {
            self.writes.enqueue(geometry, collapsed);
        }
    }
}

fn remembers_window(owner: &AppRuntime) -> bool {
    owner
        .config()
        .with_current(remember_window_size)
        .unwrap_or(false)
}

fn remember_window_size(config: &Value) -> bool {
    config["rememberWindowSize"].as_bool().unwrap_or(true)
}

fn read_file(path: &Path) -> Result<Value, String> {
    match StdFs
        .read_optional(path)
        .map_err(|error| error.to_string())?
    {
        Some(raw) => serde_json::from_str(&raw).map_err(|error| error.to_string()),
        None => Ok(json!({})),
    }
}

fn read_main(file: &Value) -> Option<Geometry> {
    let main = &file["main"];
    let width = u32::try_from(main["width"].as_u64()?).ok()?;
    let height = u32::try_from(main["height"].as_u64()?).ok()?;
    let keys = if main["maximized"].as_bool() == Some(true) {
        ("prev_x", "prev_y")
    } else {
        ("x", "y")
    };
    let coordinate = |key| {
        main.get(key)?
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
    };
    let position = coordinate(keys.0)
        .zip(coordinate(keys.1))
        .filter(|position| *position != UNKNOWN_POSITION);
    valid_size((width, height)).then_some(Geometry {
        size: (width, height),
        position,
    })
}

fn encode_main(state: &mut Value, geometry: Geometry) -> Result<(), String> {
    let entries = state
        .as_object_mut()
        .ok_or("visibility state is not an object")?;
    let (x, y) = geometry.position.unwrap_or(UNKNOWN_POSITION);
    let flags = json!({
        "width": geometry.size.0,
        "height": geometry.size.1,
        "x": x,
        "y": y,
        "prev_x": x,
        "prev_y": y,
        "maximized": false,
        "visible": true,
        "decorated": true,
        "fullscreen": false,
    });
    entries.insert("main".into(), flags);
    Ok(())
}

fn save_file(
    path: &Path,
    geometry: Option<Geometry>,
    collapsed: Option<bool>,
) -> Result<(), String> {
    let mut state = read_file(path)?;
    if let Some(snapshot) = geometry {
        encode_main(&mut state, snapshot)?;
    }
    if let Some(value) = collapsed {
        state
            .as_object_mut()
            .ok_or("visibility state is not an object")?
            .insert("sidebarCollapsed".into(), Value::Bool(value));
    }
    let saved = serde_json::to_string(&state).map_err(|error| error.to_string())?;
    StdFs
        .write_atomic(path, &saved)
        .map_err(|error| error.to_string())
}

fn valid_size(size: (u32, u32)) -> bool {
    (1..=i32::MAX as u32).contains(&size.0) && (1..=i32::MAX as u32).contains(&size.1)
}

fn overlaps(a: (i32, i32), size: (u32, u32), b: (i32, i32), bounds: (u32, u32)) -> bool {
    fn axis(a: i32, size: u32, b: i32, bounds: u32) -> bool {
        let (a, b) = (i64::from(a), i64::from(b));
        a < b + i64::from(bounds) && b < a + i64::from(size)
    }
    axis(a.0, size.0, b.0, bounds.0) && axis(a.1, size.1, b.1, bounds.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_window_size_uses_the_live_preference_and_defaults_to_true() {
        assert!(remember_window_size(&json!({"rememberWindowSize": true})));
        assert!(!remember_window_size(&json!({"rememberWindowSize": false})));
        assert!(remember_window_size(&json!({"silentStart": true})));
        assert!(remember_window_size(&json!({"rememberWindowSize": "yes"})));
        assert!(remember_window_size(&Value::Null));
    }

    #[test]
    fn retains_legacy_normal_position_and_ignores_missing_position() {
        let legacy = json!({"main":{"width":1144,"height":839,"x":1,"y":2,"prev_x":-1562,"prev_y":50,"maximized":true}});
        let saved = read_main(&legacy).unwrap();
        assert_eq!(saved.size, (1144, 839));
        assert_eq!(saved.position, Some((-1562, 50)));
        assert_eq!(
            read_main(&json!({"main":{"width":300,"height":700}}))
                .unwrap()
                .position,
            None
        );
    }

    #[test]
    fn size_only_save_round_trips_without_touching_other_windows() {
        let mut state = json!({"foreign":{"width":1},"sidebarCollapsed":true});
        let geometry = Geometry {
            size: (1050, 840),
            position: None,
        };
        encode_main(&mut state, geometry).unwrap();
        assert_eq!(read_main(&state), Some(geometry));
        assert_eq!(state["foreign"], json!({"width":1}));
        assert_eq!(state["sidebarCollapsed"], true);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        save_file(&path, Some(geometry), Some(true)).unwrap();
        save_file(&path, None, Some(false)).unwrap();
        let saved = read_file(&path).unwrap();
        assert_eq!(read_main(&saved), Some(geometry));
        assert_eq!(saved["sidebarCollapsed"], false);
    }

    #[tokio::test]
    async fn exit_retries_an_unsaved_sidebar_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        let writes = Arc::new(WindowWrites::new(path.clone()));
        std::fs::create_dir(&path).unwrap();
        writes.enqueue(None, Some(true));
        writes.drain().await;
        assert_eq!(writes.state().saved.sidebar, None);
        std::fs::remove_dir(&path).unwrap();
        writes.finish().await;
        assert_eq!(read_file(&path).unwrap()["sidebarCollapsed"], true);
    }

    #[tokio::test]
    async fn window_snapshots_coalesce_across_remounts_and_stop_before_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        let writes = Arc::new(WindowWrites::new(path.clone()));
        let first = Geometry {
            size: (980, 760),
            position: Some((24, 48)),
        };
        let last = Geometry {
            size: (1200, 760),
            position: None,
        };
        writes.enqueue(Some(first), Some(true));
        writes.enqueue(Some(last), None);
        writes.enqueue(None, Some(false));
        let restored = Geometry {
            position: first.position,
            ..last
        };
        assert_eq!(writes.state().latest.geometry, Some(restored));
        writes.set_suspended(true);
        writes.drain().await;
        let state = read_file(&path).unwrap();
        assert_eq!(read_main(&state), Some(restored));
        assert_eq!(state["sidebarCollapsed"], false);
        std::fs::remove_file(&path).unwrap();
        writes.enqueue(Some(first), None);
        writes.finish().await;
        assert!(!path.exists());
    }

    #[test]
    fn does_not_position_on_a_missing_monitor() {
        assert!(overlaps((-1600, 30), (1200, 700), (-1920, 0), (1920, 1080)));
        assert!(!overlaps((-1600, 30), (1200, 700), (0, 0), (1920, 1080)));
        assert!(!overlaps(
            UNKNOWN_POSITION,
            (1200, 700),
            (0, 0),
            (1920, 1080)
        ));
    }
}
