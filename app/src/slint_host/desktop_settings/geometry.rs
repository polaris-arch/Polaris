//! Main-window geometry shares the installed profile's existing state file.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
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

pub(crate) struct WindowGeometry {
    owner: Weak<AppRuntime>,
    writes_suspended: Arc<AtomicBool>,
    path: PathBuf,
    restore: Cell<Option<Geometry>>,
    last_saved: Cell<Option<Geometry>>,
    pending: Cell<Option<Geometry>>,
    pending_sidebar: Cell<Option<bool>>,
    timer: Timer,
}

impl WindowGeometry {
    pub(crate) fn new(
        ui: &Dashboard,
        owner: &Arc<AppRuntime>,
        writes_suspended: Arc<AtomicBool>,
    ) -> Rc<Self> {
        let path = owner
            .config()
            .dir()
            .join(crate::desktop_profile_transfer::WINDOW_STATE_FILENAME);
        ui.set_mac_sidebar(cfg!(target_os = "macos"));
        let saved = match read_file(&path) {
            Ok(state) => {
                // As with the original local preference, the sidebar is independent of window size.
                ui.set_sidebar_collapsed(state["sidebarCollapsed"].as_bool().unwrap_or(false));
                read_main(&state).filter(|_| remembers_window(owner))
            }
            Err(error) => {
                log::warn!("could not read desktop window state: {error}");
                None
            }
        };
        if let Some(saved) = saved {
            ui.window()
                .set_size(PhysicalSize::new(saved.size.0, saved.size.1));
        }
        let geometry = Rc::new(Self {
            owner: Arc::downgrade(owner),
            writes_suspended,
            path,
            restore: Cell::new(saved.filter(|saved| saved.position.is_some())),
            last_saved: Cell::new(saved),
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
        let old_position = self.last_saved.get().and_then(|saved| saved.position);
        let snapshot = Geometry {
            position: observed.position.or(old_position),
            ..observed
        };
        self.pending.set(Some(snapshot));
        self.schedule_save();
    }

    // Coalesce both preferences after the animation. Unmount flushes them immediately.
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
        let geometry = self.pending.take().filter(|snapshot| {
            self.last_saved.get() != Some(*snapshot)
                && self
                    .owner
                    .upgrade()
                    .is_some_and(|owner| remembers_window(&owner))
        });
        // A delayed resize, toggle or final unmount must not recreate the profile during uninstall.
        if (geometry.is_none() && collapsed.is_none())
            || self.writes_suspended.load(Ordering::Acquire)
        {
            return;
        }
        if let Err(error) = save_file(&self.path, geometry, collapsed) {
            log::warn!("could not save desktop window state: {error}");
        } else if geometry.is_some() {
            self.last_saved.set(geometry);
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
