//! Device-local settings shown by the common mobile settings pane.
mod privacy;
use crate::{commands::config, i18n, ios_product, slint_host::locale_catalog};
use polaris_slint_desktop_surface::{Dashboard, MobileSettingAction as Action, MobileSettingRow};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::Cell,
    ffi::{c_char, CStr},
    sync::{atomic::Ordering, Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Section {
    General = 0,
    Display = 3,
}

#[derive(Clone, Copy, Default)]
struct Preference {
    orientation: Option<bool>,
    reading: bool,
    read_failed: bool,
    write_failed: bool,
    notifications_pending: bool,
    notifications_failed: bool,
    opening_settings: bool,
    open_failed: bool,
    privacy: privacy::PrivacySettings,
    auto_connect: Option<bool>,
    core_log: Option<config::CoreLogSettings>,
    runtime_write: Option<Action>,
    runtime_error: Option<(Action, PreferenceError)>,
}

#[derive(Clone, Copy)]
enum PreferenceError {
    Pending,
    Failed,
}

#[derive(Default)]
pub(super) struct MobileSettings {
    value: Arc<Mutex<Preference>>,
    painted: Cell<Option<(Section, i32, config::CoreLogStamp)>>,
}

impl MobileSettings {
    pub(super) fn bind(ui: &Dashboard) -> Self {
        let owner = Self::default();
        ui.set_mobile_system_settings_enabled(true);

        let value = Arc::clone(&owner.value);
        let window = ui.as_weak();
        ui.on_mobile_system_settings_context(move || {
            if let Some(ui) = window.upgrade() {
                let section = section(&ui);
                if section != Some(Section::General) {
                    discard_credential(&ui, &value);
                }
                render_current(&ui, &value);
                match section {
                    Some(Section::General) => {
                        request_privacy(&ui, Arc::clone(&value), Some(privacy::Operation::Read));
                    }
                    Some(Section::Display) => orientation(&ui, Arc::clone(&value), None),
                    None => {}
                }
            }
        });

        let value = Arc::clone(&owner.value);
        let window = ui.as_weak();
        ui.on_mobile_system_setting_requested(move |action, desired, current, next| {
            let Some(ui) = window.upgrade() else {
                return;
            };
            match (section(&ui), action) {
                (Some(Section::Display), Action::Orientation) => {
                    orientation(&ui, Arc::clone(&value), Some(desired));
                }
                (Some(Section::Display), Action::Notifications) => {
                    set_notifications(&ui, Arc::clone(&value), desired);
                }
                (_, Action::OpenAppSettings)
                    if ui.get_show_display_settings()
                        || (ui.get_settings_open() && !ui.get_mobile_settings_pushed()) =>
                {
                    open_settings(&ui, Arc::clone(&value));
                }
                (Some(Section::General), Action::AutoConnect | Action::DisableLogFile) => {
                    set_runtime_preference(&ui, Arc::clone(&value), action, desired);
                }
                (
                    Some(Section::General),
                    Action::PrivacyToggle
                    | Action::PrivacyRetry
                    | Action::PasswordEdit
                    | Action::PrivacyLock
                    | Action::CredentialSubmit
                    | Action::CredentialCancel,
                ) => {
                    let operation = value
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .privacy
                        .request(action, desired, current.as_str(), next.as_str());
                    request_privacy(&ui, Arc::clone(&value), operation);
                }
                _ => {}
            }
        });
        owner
    }

    pub(super) fn discard_credential(&self, ui: &Dashboard) {
        discard_credential(ui, &self.value);
    }

    pub(super) fn refresh(&self, ui: &Dashboard) {
        let Some(section) = section(ui) else {
            self.painted.set(None);
            return;
        };
        let Some(product) = ios_product::current() else {
            return;
        };
        let Some(stamp) = config::CoreLogStamp::current(&product.runtime) else {
            return;
        };
        let key = (section, ui.get_language(), stamp);
        if self.painted.get() == Some(key) {
            return;
        }
        self.painted.set(Some(key));
        if section == Section::General {
            let auto_connect = product
                .runtime
                .config()
                .with_current(|saved| saved["autoConnect"].as_bool().unwrap_or(false))
                .ok();
            let core_log = config::read_core_log_settings(&product.runtime);
            let mut state = self.value.lock().unwrap_or_else(|error| error.into_inner());
            state.auto_connect = auto_connect;
            state.core_log = core_log;
        }
        render_current(ui, &self.value);
    }
}

enum RuntimePreference {
    AutoConnect,
    CoreLogFile(config::CoreLogStamp),
}

fn set_runtime_preference(
    ui: &Dashboard,
    value: Arc<Mutex<Preference>>,
    action: Action,
    enabled: bool,
) {
    let Some((product, admission)) = ios_product::current().zip(privacy::Admission::capture())
    else {
        return;
    };
    let preference = {
        let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
        if state.runtime_write.is_some() {
            return;
        }
        let preference = match action {
            Action::AutoConnect if state.auto_connect.is_some_and(|saved| saved != enabled) => {
                RuntimePreference::AutoConnect
            }
            Action::DisableLogFile => {
                let Some(log) = state
                    .core_log
                    .filter(|log| log.editable && log.disabled != enabled)
                else {
                    return;
                };
                RuntimePreference::CoreLogFile(log.stamp)
            }
            _ => return,
        };
        state.runtime_write = Some(action);
        state.runtime_error = None;
        preference
    };
    render_current(ui, &value);
    let window = ui.as_weak();
    product.executor.spawn(async move {
        let error = match preference {
            _ if !admission.begins() => None,
            RuntimePreference::CoreLogFile(stamp) => {
                config::set_runtime_core_log_file_disabled(&product.runtime, enabled, stamp)
                    .await
                    .err()
                    .map(|code| match code {
                        "CONFIG_WRITE_PENDING" => PreferenceError::Pending,
                        _ => PreferenceError::Failed,
                    })
            }
            RuntimePreference::AutoConnect => {
                let reply = config::patch_runtime_app_preference(
                    &product.runtime,
                    "autoConnect",
                    enabled.into(),
                )
                .await;
                match (reply.success, reply.code.as_deref()) {
                    (true, _) => None,
                    (false, Some("CONFIG_WRITE_BLOCKED_BY_PENDING")) => {
                        Some(PreferenceError::Pending)
                    }
                    _ => Some(PreferenceError::Failed),
                }
            }
        };
        {
            let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
            state.runtime_write = None;
            state.runtime_error = error.map(|error| (action, error));
        }
        let _ = window.upgrade_in_event_loop(move |ui| {
            render_current(&ui, &value);
            ui.window().request_redraw();
        });
    });
}

fn section(ui: &Dashboard) -> Option<Section> {
    if super::ACTIVE_ATTACHMENT.load(Ordering::Acquire) == 0
        || super::polaris_ios_privacy_locked()
        || ui.get_privacy_covered()
    {
        None
    } else if ui.get_show_general_settings() {
        Some(Section::General)
    } else if ui.get_show_display_settings() {
        Some(Section::Display)
    } else {
        None
    }
}

fn discard_credential(ui: &Dashboard, value: &Mutex<Preference>) {
    value
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .privacy
        .discard_editor();
    if ui.get_mobile_system_settings_editor().active {
        ui.set_mobile_system_settings_editor(Default::default());
    }
}

fn request_privacy(
    ui: &Dashboard,
    value: Arc<Mutex<Preference>>,
    operation: Option<privacy::Operation>,
) {
    let Some(product) = ios_product::current() else {
        return;
    };
    let Some((operation, admission)) = operation.zip(privacy::Admission::capture()) else {
        render_current(ui, &value);
        return;
    };
    {
        let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
        if state.privacy.pending {
            return;
        }
        state.privacy.pending = true;
    }
    render_current(ui, &value);
    let window = ui.as_weak();
    product.executor.spawn(async move {
        let receipt = privacy::run(product, operation, admission).await;
        {
            let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
            receipt.publish(&mut state.privacy);
        }
        let _ = window.upgrade_in_event_loop(move |ui| {
            render_current(&ui, &value);
            ui.window().request_redraw();
        });
    });
}

fn orientation(ui: &Dashboard, value: Arc<Mutex<Preference>>, desired: Option<bool>) {
    let Some(product) = ios_product::current() else {
        return;
    };
    let state = {
        let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
        if state.reading
            || desired.is_some_and(|desired| {
                state.orientation.is_none() || state.orientation == Some(desired)
            })
        {
            return;
        }
        state.reading = true;
        state.read_failed = false;
        state.write_failed = false;
        *state
    };
    render(ui, state);

    let window = ui.as_weak();
    product.executor.spawn(async move {
        let result = polaris_ios_services::screen_orientation(desired).await;
        {
            let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
            state.reading = false;
            match result {
                Ok(confirmed) => state.orientation = Some(confirmed),
                Err(_) if desired.is_some() => state.write_failed = true,
                Err(_) => {
                    state.orientation = None;
                    state.read_failed = true;
                }
            }
        }
        let _ = window.upgrade_in_event_loop(move |ui| render_current(&ui, &value));
    });
}

fn set_notifications(ui: &Dashboard, value: Arc<Mutex<Preference>>, enabled: bool) {
    let Some((product, saved)) =
        ios_product::current().zip(super::notifications::saved_preference())
    else {
        return;
    };
    let state = {
        let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
        if state.notifications_pending || enabled == saved {
            return;
        }
        state.notifications_pending = true;
        state.notifications_failed = false;
        *state
    };
    render(ui, state);

    let window = ui.as_weak();
    product.executor.spawn(async move {
        let reply = config::patch_runtime_app_preference(
            &product.runtime,
            "desktopNotifications",
            enabled.into(),
        )
        .await;
        {
            let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
            state.notifications_pending = false;
            state.notifications_failed = !reply.success;
        }
        let _ = window.upgrade_in_event_loop(move |ui| render_current(&ui, &value));
    });
}

fn open_settings(ui: &Dashboard, value: Arc<Mutex<Preference>>) {
    let Some(product) = ios_product::current() else {
        return;
    };
    let attachment = super::active_attachment();
    if attachment == 0 {
        return;
    }
    let state = {
        let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
        if state.opening_settings {
            return;
        }
        state.opening_settings = true;
        state.open_failed = false;
        *state
    };
    render(ui, state);

    let window = ui.as_weak();
    product.executor.spawn(async move {
        let opened = open_application_settings(attachment).await;
        {
            let mut state = value.lock().unwrap_or_else(|error| error.into_inner());
            state.opening_settings = false;
            state.open_failed = !opened;
        }
        let _ = window.upgrade_in_event_loop(move |ui| render_current(&ui, &value));
    });
}

fn render_current(ui: &Dashboard, value: &Mutex<Preference>) {
    let state = *value.lock().unwrap_or_else(|error| error.into_inner());
    render(ui, state);
}

fn render(ui: &Dashboard, state: Preference) {
    let Some(section) = section(ui) else {
        return;
    };
    let lang = i18n::runtime_lang(ios_product::current().map(|product| product.runtime.as_ref()));
    let (mut rows, editor) = match section {
        Section::General => (general_rows(state, lang), state.privacy.editor(lang)),
        Section::Display => (display_rows(state, lang), Default::default()),
    };
    for row in &mut rows {
        row.section = section as i32;
    }
    ui.set_mobile_system_settings_section(section as i32);
    ui.set_mobile_system_settings_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_mobile_system_settings_editor(editor);
}

fn display_rows(state: Preference, lang: i18n::Lang) -> Vec<MobileSettingRow> {
    let catalog = locale_catalog(lang);
    let display = &catalog["mobileSettings"]["display"];
    let operation_failed = catalog["errors"]["operationFailed"].as_str().unwrap_or("");
    let orientation_error = if state.read_failed {
        display["orientationReadFailed"].as_str().unwrap_or("")
    } else if state.write_failed {
        operation_failed
    } else {
        ""
    };
    let notifications = super::notifications::saved_preference();
    vec![
        MobileSettingRow {
            action: Action::Orientation,
            title: display["followScreenOrientation"]
                .as_str()
                .unwrap_or("")
                .into(),
            description: display["followScreenOrientationDesc"]
                .as_str()
                .unwrap_or("")
                .into(),
            switch: true,
            checked: state.orientation == Some(true),
            enabled: state.orientation.is_some() && !state.reading,
            error: orientation_error.into(),
            ..Default::default()
        },
        MobileSettingRow {
            action: Action::Notifications,
            title: display["notifications"].as_str().unwrap_or("").into(),
            description: display["notificationsDesc"].as_str().unwrap_or("").into(),
            switch: true,
            checked: notifications == Some(true),
            enabled: notifications.is_some() && !state.notifications_pending,
            error: if state.notifications_failed || notifications.is_none() {
                operation_failed
            } else {
                ""
            }
            .into(),
            ..Default::default()
        },
        MobileSettingRow {
            action: Action::OpenAppSettings,
            title: system_settings_title(super::polaris_ios_language()).into(),
            control: catalog["ts"]["openUrl"].as_str().unwrap_or("").into(),
            enabled: !state.opening_settings,
            error: if state.open_failed {
                operation_failed
            } else {
                ""
            }
            .into(),
            ..Default::default()
        },
    ]
}

fn general_rows(state: Preference, lang: i18n::Lang) -> Vec<MobileSettingRow> {
    let catalog = locale_catalog(lang);
    let operation_failed = catalog["errors"]["operationFailed"].as_str().unwrap_or("");
    let pending_config = catalog["home"]["pendingBarConfigOnly"]
        .as_str()
        .unwrap_or("");
    let runtime_rows = [
        (
            Action::AutoConnect,
            &catalog["settings"]["general"]["autoConnect"],
            &catalog["settings"]["general"]["autoConnectDesc"],
            state.auto_connect,
            state.auto_connect.is_some(),
        ),
        (
            Action::DisableLogFile,
            &catalog["settings"]["advanced"]["disableLogFile"],
            &catalog["settings"]["advanced"]["disableLogFileDescFull"],
            state.core_log.map(|log| log.disabled),
            state.core_log.is_some_and(|log| log.editable),
        ),
    ];
    let mut rows: Vec<_> = runtime_rows
        .into_iter()
        .map(|(action, label, description, checked, editable)| {
            let error = match state.runtime_error {
                Some((origin, PreferenceError::Pending)) if origin == action => pending_config,
                Some((origin, PreferenceError::Failed)) if origin == action => operation_failed,
                _ if action == Action::DisableLogFile && checked.is_some() && !editable => {
                    pending_config
                }
                _ => "",
            };
            MobileSettingRow {
                action,
                title: label.as_str().unwrap_or("").into(),
                description: description.as_str().unwrap_or("").into(),
                switch: true,
                checked: checked == Some(true),
                enabled: editable && state.runtime_write.is_none(),
                error: error.into(),
                ..Default::default()
            }
        })
        .collect();
    rows.extend(state.privacy.rows(lang));
    rows
}

extern "C" {
    fn polaris_ios_app_settings_title(
        language: u8,
        context: usize,
        reply: extern "C" fn(usize, *const c_char),
    );
    fn polaris_ios_open_app_settings(
        attachment: u64,
        context: usize,
        reply: extern "C" fn(usize, bool),
    );
}

pub(super) fn system_settings_title(language: u8) -> String {
    extern "C" fn reply(context: usize, text: *const c_char) {
        let output = unsafe { &mut *(context as *mut String) };
        *output = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
    }

    let mut title = String::new();
    // UIKit lends the correct bundle string for this synchronous main-thread call.
    unsafe { polaris_ios_app_settings_title(language, &mut title as *mut String as usize, reply) };
    title
}

async fn open_application_settings(attachment: u64) -> bool {
    extern "C" fn reply(context: usize, opened: bool) {
        let sender = unsafe { Box::from_raw(context as *mut tokio::sync::oneshot::Sender<bool>) };
        let _ = sender.send(opened);
    }

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let context = Box::into_raw(Box::new(sender)) as usize;
    // The active scene validates the request again on the UIKit thread.
    unsafe { polaris_ios_open_app_settings(attachment, context, reply) };
    receiver.await.unwrap_or(false)
}
