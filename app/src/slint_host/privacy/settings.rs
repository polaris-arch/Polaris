//! Desktop settings use the same credential editor and writer as the iOS scene.
use std::{
    future::ready,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use polaris_slint_desktop_surface::Dashboard;
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::runtime::Handle;

use crate::{
    commands::{config, privacy_auth},
    i18n,
    runtime::AppRuntime,
    slint_host::{
        privacy_settings::{self, Operation, PrivacySettings},
        words,
    },
};

#[derive(Default)]
struct Settings {
    model: Mutex<PrivacySettings>,
    visible: AtomicBool,
    epoch: AtomicU64,
}

pub(super) fn bind(ui: &Dashboard, owner: &Arc<AppRuntime>, executor: &Handle) {
    let state = Arc::new(Settings::default());
    ui.set_mobile_system_settings_enabled(true);
    let (window, runtime, handle, settings) =
        (ui.as_weak(), owner.clone(), executor.clone(), state.clone());
    ui.on_mobile_system_settings_context(move || {
        let Some(ui) = window.upgrade() else { return };
        let visible = eligible(&ui);
        let entered = settings.visible.swap(visible, Ordering::AcqRel) != visible;
        if entered {
            settings.epoch.fetch_add(1, Ordering::AcqRel);
        }
        if !visible {
            settings
                .model
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .discard_editor();
            if ui.get_mobile_system_settings_editor().active {
                ui.set_mobile_system_settings_editor(Default::default());
            }
        } else if entered {
            request(&ui, &runtime, &handle, &settings, Some(Operation::Read));
        } else {
            render(&ui, &runtime, &settings);
        }
    });
    let (window, runtime, handle) = (ui.as_weak(), owner.clone(), executor.clone());
    ui.on_mobile_system_setting_requested(move |action, desired, old, password| {
        let Some(ui) = window.upgrade().filter(eligible) else {
            return;
        };
        let operation = state
            .model
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request(action, desired, old.as_str(), password.as_str());
        request(&ui, &runtime, &handle, &state, operation);
    });
}

fn eligible(ui: &Dashboard) -> bool {
    ui.get_show_general_settings() && !ui.get_privacy_covered()
}

fn request(
    ui: &Dashboard,
    owner: &Arc<AppRuntime>,
    executor: &Handle,
    settings: &Arc<Settings>,
    operation: Option<Operation>,
) {
    let Some(operation) = operation else {
        render(ui, owner, settings);
        return;
    };
    {
        let mut model = settings
            .model
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if model.pending {
            return;
        }
        model.pending = true;
    }
    render(ui, owner, settings);
    let epoch = settings.epoch.load(Ordering::Acquire);
    let hwnd = super::auth_window(ui);
    let (window, runtime, settings) = (ui.as_weak(), owner.clone(), settings.clone());
    executor.spawn(async move {
        let current = || {
            settings.visible.load(Ordering::Acquire)
                && settings.epoch.load(Ordering::Acquire) == epoch
                && !config::PRIVACY_MODE.load(Ordering::Acquire)
        };
        let reason = words(
            i18n::runtime_lang(Some(&runtime)),
            "privacy",
            "authReasonToggle",
        );
        let receipt = privacy_settings::run(
            &runtime,
            operation,
            current(),
            current,
            || ready(privacy_auth::desktop_availability()),
            privacy_auth::authenticate_desktop(hwnd, reason),
            || {},
        )
        .await;
        receipt.publish(
            &mut settings
                .model
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let _ = window.upgrade_in_event_loop(move |ui| {
            if eligible(&ui) {
                render(&ui, &runtime, &settings);
            }
        });
    });
}

fn render(ui: &Dashboard, runtime: &AppRuntime, settings: &Settings) {
    let state = *settings
        .model
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let lang = i18n::runtime_lang(Some(runtime));
    ui.set_mobile_system_settings_title(
        super::super::locale_catalog(lang)["settings"]["general"]["groupPrivacy"]
            .as_str()
            .unwrap_or_default()
            .into(),
    );
    ui.set_mobile_system_settings_rows(ModelRc::from(Rc::new(VecModel::from(state.rows(lang)))));
    ui.set_mobile_system_settings_editor(state.editor(lang));
}
