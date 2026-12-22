//! GTK appearance and portal restoration, independent of the renderer.
//! The existing host owns GTK initialization and its GLib main context;
//! moving this state does not make a different event loop drive GTK.

use gtk::prelude::GtkSettingsExt;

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
    if let Some(settings) = gtk::Settings::default() {
        sample_linux_gtk_theme(&settings, false);
        settings.connect_gtk_application_prefer_dark_theme_notify(|settings| {
            sample_linux_gtk_theme(settings, true);
        });
        settings.connect_gtk_theme_name_notify(|settings| sample_linux_gtk_theme(settings, false));
    }
}

/// Keep the current host's explicit theme or release it to the system.
pub(crate) fn set_override(dark: Option<bool>) {
    let previous = current().explicit_dark;
    if dark.is_none() && previous.is_none() {
        return;
    }
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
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
        restore_linux_portal_theme(settings, revision);
    }
}

fn restore_linux_portal_theme(settings: gtk::Settings, revision: u64) {
    use gtk::glib::variant::ToVariant;
    use gtk::{gio, glib};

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
        if current().revision != revision {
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
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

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
