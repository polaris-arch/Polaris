//! GTK appearance and portal restoration, independent of the renderer.
//! The existing host owns GTK initialization and its GLib main context;
//! moving this state does not make a different event loop drive GTK.

use std::cell::RefCell;

use gtk::{
    glib,
    prelude::{GtkSettingsExt, ObjectExt},
};

/// Held only on the GTK/GLib owner thread. The process theme cache below is
/// readable by other threads, but GTK objects and pending portal work are not.
struct ObserverCustody<S, R> {
    retired: bool,
    signals: Option<S>,
    restoration: Option<R>,
}

impl<S, R> ObserverCustody<S, R> {
    const fn new() -> Self {
        Self {
            retired: false,
            signals: None,
            restoration: None,
        }
    }

    fn can_observe(&self) -> bool {
        !self.retired && self.signals.is_none()
    }

    fn begin_retirement(&mut self) -> (Option<S>, Option<R>) {
        self.retired = true;
        (self.signals.take(), self.restoration.take())
    }

    fn keep_restore(&mut self, restore: R) -> Option<R> {
        if self.retired {
            Some(restore)
        } else {
            self.restoration.replace(restore)
        }
    }
}

struct SettingsSignals {
    settings: gtk::Settings,
    ids: Option<(glib::SignalHandlerId, glib::SignalHandlerId)>,
}

impl Drop for SettingsSignals {
    fn drop(&mut self) {
        if let Some((preference, name)) = self.ids.take() {
            self.settings.disconnect(preference);
            self.settings.disconnect(name);
        }
    }
}

/// A GLib JoinHandle normally detaches on drop; this owner retires its source.
struct RestoreTask(glib::JoinHandle<()>);

impl Drop for RestoreTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

thread_local! {
    static GTK_OBSERVER: RefCell<ObserverCustody<SettingsSignals, RestoreTask>> =
        const { RefCell::new(ObserverCustody::new()) };
}

#[derive(Clone, Copy)]
pub(crate) struct LinuxTheme {
    pub(crate) gtk_dark: bool,
    pub(crate) explicit_dark: Option<bool>,
    revision: u64,
}

static LINUX_THEME: std::sync::Mutex<LinuxTheme> = std::sync::Mutex::new(LinuxTheme {
    gtk_dark: true,
    explicit_dark: None,
    revision: 0,
});

pub(crate) fn current() -> LinuxTheme {
    *LINUX_THEME
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn sample_linux_gtk_theme(settings: &gtk::Settings, preference_changed: bool) {
    // Tao also writes this app-wide property on portal changes and when it
    // creates another window. Keep the user's explicit choice while it is set.
    if let Some(dark) = current().explicit_dark {
        if settings.is_gtk_application_prefer_dark_theme() != dark {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
    }
    // GTK is initialized on this thread before the main window is built. Use
    // the same inputs as WebKitGTK without making another Settings portal call.
    let dark = sampled_dark(
        settings.is_gtk_application_prefer_dark_theme(),
        || std::env::var_os("GTK_THEME"),
        || {
            settings
                .gtk_theme_name()
                .as_deref()
                .is_some_and(dark_theme_name)
        },
    );
    let mut theme = LINUX_THEME
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    theme.gtk_dark = dark;
    if preference_changed {
        theme.revision = theme.revision.wrapping_add(1);
    }
}

fn dark_theme_name(theme: &str) -> bool {
    theme.ends_with("-dark") || theme.ends_with("-Dark")
}

fn sampled_dark(
    prefer_dark: bool,
    environment: impl FnOnce() -> Option<std::ffi::OsString>,
    reported_name_is_dark: impl FnOnce() -> bool,
) -> bool {
    prefer_dark
        || match environment() {
            Some(theme) => theme
                .to_str()
                .is_some_and(|theme| dark_theme_name(theme) || theme.ends_with(":dark")),
            None => reported_name_is_dark(),
        }
}

/// Install once on the thread already owning GTK and driving GLib. This
/// function does not initialize GTK or establish a second event loop.
pub(crate) fn observe() {
    if !GTK_OBSERVER.with(|owner| owner.borrow().can_observe()) {
        return;
    }
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    sample_linux_gtk_theme(&settings, false);
    let preference = settings.connect_gtk_application_prefer_dark_theme_notify(|settings| {
        sample_linux_gtk_theme(settings, true);
    });
    let name =
        settings.connect_gtk_theme_name_notify(|settings| sample_linux_gtk_theme(settings, false));
    let signals = SettingsSignals {
        settings,
        ids: Some((preference, name)),
    };
    let rejected = GTK_OBSERVER.with(|owner| {
        let mut owner = owner.borrow_mut();
        if owner.can_observe() {
            owner.signals = Some(signals);
            None
        } else {
            Some(signals)
        }
    });
    drop(rejected);
}

/// Retire only on the final process UI event, never on close or a vetoed exit.
pub(crate) fn stop() {
    let (signals, restoration) = GTK_OBSERVER.with(|owner| owner.borrow_mut().begin_retirement());
    // Mark retired, then release signals and the pending read outside any borrow.
    drop(signals);
    drop(restoration);
}

fn observer_retired() -> bool {
    GTK_OBSERVER.with(|owner| owner.borrow().retired)
}

/// Keep the current host's explicit theme or release it to the system.
pub(crate) fn set_override(dark: Option<bool>) {
    if observer_retired() {
        return;
    }
    let previous = current().explicit_dark;
    if dark.is_none() && previous.is_none() {
        return;
    }
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let previous_restore = GTK_OBSERVER.with(|owner| owner.borrow_mut().restoration.take());
    drop(previous_restore);
    // The synchronous GTK observer needs to see the new override (or its
    // removal) before either setter runs. Do not hold the lock during GTK calls.
    LINUX_THEME
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .explicit_dark = dark;
    if let Some(dark) = dark {
        if settings.is_gtk_application_prefer_dark_theme() != dark {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
    } else {
        settings.reset_property("gtk-application-prefer-dark-theme");
    }
    let revision = {
        let mut theme = LINUX_THEME
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        theme.revision = theme.revision.wrapping_add(1);
        theme.revision
    };
    if dark.is_none() {
        let restore = RestoreTask(restore_linux_portal_theme(settings, revision));
        let retired_or_replaced =
            GTK_OBSERVER.with(|owner| owner.borrow_mut().keep_restore(restore));
        drop(retired_or_replaced);
    }
}

fn restore_linux_portal_theme(settings: gtk::Settings, revision: u64) -> glib::JoinHandle<()> {
    use gtk::gio;
    use gtk::glib::variant::ToVariant;

    // Tao and the explicit theme both write GTK's application-level property.
    // GTK reset restores the desktop fallback; recover a live portal preference
    // once when leaving the explicit theme, without adding another listener.
    glib::MainContext::default().spawn_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let Ok(reply) = bus
            .call_future(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "Read",
                Some(&("org.freedesktop.appearance", "color-scheme").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        else {
            return;
        };
        // A newer GTK dark preference or explicit theme choice invalidates
        // this read. A theme name change can only affect the GTK fallback.
        if observer_retired() || current().revision != revision {
            return;
        }
        let scheme = reply
            .try_child_value(0)
            .and_then(|value| value.as_variant())
            .and_then(|value| value.as_variant())
            .and_then(|value| value.get::<u32>());
        match scheme {
            Some(1) => settings.set_gtk_application_prefer_dark_theme(true),
            Some(2) => settings.set_gtk_application_prefer_dark_theme(false),
            _ => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn final_retirement_removes_exact_signals_then_pending_restore_once() {
        use std::{cell::RefCell, rc::Rc};
        struct Tracked(&'static str, Rc<RefCell<Vec<&'static str>>>);
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.1.borrow_mut().push(self.0);
            }
        }

        let released = Rc::new(RefCell::new(Vec::new()));
        let mut custody = ObserverCustody::new();
        assert!(custody.can_observe());
        custody.signals = Some(Tracked("signals", released.clone()));
        assert!(!custody.can_observe());
        assert!(custody
            .keep_restore(Tracked("restore", released.clone()))
            .is_none());
        let (signals, restore) = custody.begin_retirement();
        assert!(custody.retired);
        assert!(!custody.can_observe());
        assert!(released.borrow().is_empty());
        drop(signals);
        drop(restore);
        assert_eq!(*released.borrow(), ["signals", "restore"]);
        let (signals, restore) = custody.begin_retirement();
        assert!(signals.is_none() && restore.is_none());
        assert!(custody
            .keep_restore(Tracked("late", released.clone()))
            .is_some());
        assert_eq!(*released.borrow(), ["signals", "restore", "late"]);
        assert!(custody.restoration.is_none());
    }

    #[test]
    fn replacing_restore_returns_the_old_task_without_releasing_signals() {
        let mut custody = ObserverCustody::new();
        custody.signals = Some("gtk settings handlers");
        assert_eq!(custody.keep_restore("old"), None);
        assert_eq!(custody.keep_restore("new"), Some("old"));
        assert_eq!(custody.signals, Some("gtk settings handlers"));
        assert_eq!(custody.restoration, Some("new"));
    }

    #[test]
    fn gtk_explicit_dark_and_environment_short_circuit_older_inputs() {
        let no_environment = || panic!("GTK already prefers dark");
        let no_reported_name = || panic!("a higher priority source owns the value");
        assert!(sampled_dark(true, no_environment, no_reported_name));
        for (theme, dark) in [
            ("Fixture-Dark", true),
            ("Fixture-dark", true),
            ("Fixture:dark", true),
            ("Fixture", false),
        ] {
            assert_eq!(
                sampled_dark(false, || Some(theme.into()), no_reported_name),
                dark
            );
        }
        assert!(!sampled_dark(
            false,
            || Some(OsString::from_vec(vec![0xff])),
            no_reported_name,
        ));
    }

    #[test]
    fn gtk_theme_name_fallback_applies_only_without_an_environment_override() {
        assert!(sampled_dark(
            false,
            || None,
            || dark_theme_name("Fixture-dark")
        ));
        assert!(!sampled_dark(
            false,
            || None,
            || dark_theme_name("Fixture:dark")
        ));
    }
}
