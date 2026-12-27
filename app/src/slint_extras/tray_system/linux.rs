//! The Linux StatusNotifierItem and its native GTK menu live on the GTK thread.

use std::cell::RefCell;
use std::ffi::{c_char, c_uint};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use glib::translate::{from_glib_full, ToGlibPtr};
use gtk::{glib, prelude::*};
use slint::winit_030::invoke_from_active_event_loop;
use tokio::sync::watch;

use super::{PhysicalRect, SystemTray, TrayHost, Visual};
use crate::app_tray::{
    linux::{menu, Action},
    MenuAction, TrayMenuModel,
};
use crate::tray::{tooltip_text, TrayState};

// This is the same Ayatana library already required by the Linux package.
// A direct link also lets AppImage's linuxdeploy discover the dependency.
#[link(name = "ayatana-appindicator3")]
unsafe extern "C" {
    fn app_indicator_new_with_path(
        id: *const c_char,
        icon: *const c_char,
        category: c_uint,
        theme_path: *const c_char,
    ) -> *mut glib::gobject_ffi::GObject;
    fn app_indicator_set_menu(
        indicator: *mut glib::gobject_ffi::GObject,
        menu: *mut gtk::ffi::GtkMenu,
    );
    fn app_indicator_set_icon_full(
        indicator: *mut glib::gobject_ffi::GObject,
        icon: *const c_char,
        description: *const c_char,
    );
}

fn icon_name(visual: Visual) -> String {
    let tone = if visual.dark_bg { "light" } else { "dark" };
    format!("polaris-{:?}-{tone}", visual.state)
}

struct Indicator {
    object: glib::Object,
    _icons: tempfile::TempDir,
}

impl Indicator {
    fn new(initial: Visual) -> Result<Self, String> {
        let base = dirs::runtime_dir().unwrap_or_else(std::env::temp_dir);
        let icons = tempfile::Builder::new()
            .prefix("polaris-tray-")
            .tempdir_in(base)
            .map_err(|error| format!("create tray icon directory: {error}"))?;
        let path = icons
            .path()
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let theme_path = path.to_str().ok_or("tray icon directory is not UTF-8")?;
        // Use distinct immutable names in a private theme directory so a desktop
        // host can cache the icons across visual changes without showing stale art.
        for state in [
            TrayState::Idle,
            TrayState::Connected,
            TrayState::Connecting,
            TrayState::Error,
        ] {
            for dark_bg in [false, true] {
                let visual = Visual {
                    state,
                    dark_bg,
                    ..initial
                };
                std::fs::write(
                    path.join(format!("{}.png", icon_name(visual))),
                    visual.png(),
                )
                .map_err(|error| format!("write tray icon: {error}"))?;
            }
        }
        let name = icon_name(initial);
        // SAFETY: The strings are NUL-terminated and borrowed only for this call.
        // AppIndicator is a GObject subclass. The constructor transfers one ref.
        let raw = unsafe {
            app_indicator_new_with_path(
                c"tray-icon tray app main".as_ptr(), // preserve the system-facing identifier
                name.to_glib_none().0,
                0, // APP_INDICATOR_CATEGORY_APPLICATION_STATUS
                theme_path.to_glib_none().0,
            )
        };
        if raw.is_null() {
            return Err("could not create AppIndicator".into());
        }
        let object = unsafe { from_glib_full(raw) };
        Ok(Self {
            object,
            _icons: icons,
        })
    }

    fn set_menu(&self, menu: &gtk::Menu) {
        // SAFETY: both objects are alive on the GTK thread. AppIndicator retains
        // a reference to the menu and releases its previous menu.
        unsafe { app_indicator_set_menu(self.object.to_glib_none().0, menu.to_glib_none().0) };
    }

    fn set_visual(&self, visual: Visual) {
        let description = tooltip_text(visual.lang, visual.state);
        let name = icon_name(visual);
        // SAFETY: the indicator and NUL-terminated strings live through the call.
        unsafe {
            app_indicator_set_icon_full(
                self.object.to_glib_none().0,
                name.to_glib_none().0,
                description.to_glib_none().0,
            );
        }
        // The status notifier publishes both Title and IconAccessibleDesc.
        self.object.set_property("title", description);
    }
}

pub(super) struct Worker {
    updates: watch::Sender<Option<(Visual, TrayMenuModel)>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.updates.send_replace(None);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn sync_motion(settings: &gtk::Settings) {
    // GTK lives on the tray thread. Only the setting crosses into Slint.
    let reduced = !settings.is_gtk_enable_animations();
    let _ = slint::invoke_from_event_loop(move || {
        polaris_slint_desktop_surface::appearance::set_reduced_motion(reduced);
    });
}

pub(super) fn install(host: &Arc<TrayHost>, initial: Visual) -> Result<SystemTray, String> {
    let nodes = RefCell::new(crate::slint_extras::tray::TrayNodesView::default());
    let initial_model = nodes
        .borrow_mut()
        .indicator_menu(host, initial.lang)
        .ok_or("tray runtime unavailable")?;
    let (updates, mut inbox) = watch::channel(Some((initial, initial_model.clone())));
    let (ready, installed) = mpsc::sync_channel(1);
    let weak = Arc::downgrade(host);
    let thread = thread::Builder::new()
        .name("polaris-system-tray".into())
        .spawn(move || {
            let indicator = match gtk::init()
                .map_err(|error| error.to_string())
                .and_then(|()| Indicator::new(initial))
            {
                Ok(indicator) => indicator,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            if let Some(settings) = gtk::Settings::default() {
                sync_motion(&settings);
                settings.connect_gtk_enable_animations_notify(sync_motion);
            }
            let dispatch: Rc<dyn Fn(Action)> = Rc::new(move |action| {
                let weak = weak.clone();
                let _ = invoke_from_active_event_loop(move |loop_| {
                    let Some(host) = weak.upgrade() else { return };
                    match action {
                        Action::QuickControls => {
                            let rect = PhysicalRect {
                                x: 0.0,
                                y: 0.0,
                                w: 0.0,
                                h: 0.0,
                            };
                            if let Err(error) =
                                host.toggle(crate::slint_extras::tray_anchor(loop_, rect))
                            {
                                log::warn!("unable to show tray: {error}");
                            }
                        }
                        Action::Menu(
                            action @ (MenuAction::CheckUpdate
                            | MenuAction::SpeedTest
                            | MenuAction::Takeover(_)
                            | MenuAction::Routing(_)
                            | MenuAction::ToggleProxy
                            | MenuAction::SelectExit(_)),
                        ) => host.run_system_menu_action(action),
                        Action::Menu(action) => (host.dispatch)(action),
                    }
                });
            });
            indicator.set_menu(&menu(&initial_model, &dispatch));
            indicator.set_visual(initial);
            indicator.object.set_property("status", "Active");

            let context = glib::MainContext::default();
            let loop_ = glib::MainLoop::new(Some(&context), false);
            let stop = loop_.clone();
            context.spawn_local(async move {
                // Only report readiness once the GTK loop is active. If Slint
                // already returned an installation timeout, release the indicator.
                if ready.send(Ok(())).is_ok() {
                    let (mut current_visual, mut current_model) = (initial, initial_model);
                    while inbox.changed().await.is_ok() {
                        let Some((visual, model)) = inbox.borrow_and_update().clone() else {
                            break;
                        };
                        if visual != current_visual {
                            indicator.set_visual(visual);
                            current_visual = visual;
                        }
                        if model != current_model {
                            indicator.set_menu(&menu(&model, &dispatch));
                            current_model = model;
                        }
                    }
                }
                indicator.object.set_property("status", "Passive");
                drop(indicator);
                stop.quit();
            });
            loop_.run();
        })
        .map_err(|error| error.to_string())?;
    installed
        .recv_timeout(Duration::from_secs(2))
        .map_err(|error| error.to_string())??;

    let weak = Arc::downgrade(host);
    let refresh_updates = updates.clone();
    let (refresh, reconcile) = SystemTray::start_refresh(move || {
        let Some(host) = weak.upgrade() else { return };
        let Some(visual) = Visual::read(&host) else {
            return;
        };
        let Some(model) = nodes.borrow_mut().indicator_menu(&host, visual.lang) else {
            return;
        };
        let next = Some((visual, model));
        refresh_updates.send_if_modified(|desired| {
            if *desired == next {
                return false;
            }
            *desired = next;
            true
        });
    });
    Ok(SystemTray {
        _refresh: refresh,
        reconcile,
        _linux: Worker {
            updates,
            thread: Some(thread),
        },
    })
}
