//! The UIKit update page consumes the installation source from the process's iOS service.
use crate::{
    i18n::{self, Lang},
    ios_product,
    slint_host::locale_catalog,
};
use polaris_ios_services::{AppUpdateInstallation, AppUpdateSource};
use polaris_slint_desktop_surface::{ApplicationPage, Dashboard, IosUpdateModel};
use slint::ComponentHandle;
use std::sync::{atomic::Ordering, Arc, Mutex};

#[derive(Clone, Copy)]
enum Destination {
    AppStore(u64),
    TestFlight,
}

impl Destination {
    fn from_installation(installation: &AppUpdateInstallation) -> Option<Self> {
        match installation.source {
            AppUpdateSource::AppStore => {
                let id = installation.app_store_id.as_deref()?;
                if !matches!(id.as_bytes().first(), Some(b'1'..=b'9'))
                    || !id.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                id.parse().ok().map(Self::AppStore)
            }
            AppUpdateSource::TestFlight => Some(Self::TestFlight),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Update {
    installation: Option<AppUpdateInstallation>,
    visible: bool,
    visit: u64,
    identifying: bool,
    looked_up: bool,
    opening: bool,
    open_failed: bool,
}

pub(super) fn bind(ui: &Dashboard) {
    let Some(product) = ios_product::current() else {
        return;
    };
    let state = Arc::new(Mutex::new(Update::default()));
    project(
        ui,
        &Update::default(),
        i18n::runtime_lang(Some(&product.runtime)),
    );
    ui.set_ios_update_enabled(true);

    let state_for_context = state.clone();
    let window = ui.as_weak();
    ui.on_ios_update_context(move || {
        let Some(ui) = window.upgrade() else { return };
        let Some(mut state) = state_for_context.lock().ok() else {
            return;
        };
        let visible = available(&ui);
        let entering = visible && !state.visible;
        if visible != state.visible {
            state.visit = state.visit.wrapping_add(1);
        }
        state.visible = visible;
        if !visible {
            state.open_failed = false;
            project(&ui, &state, i18n::runtime_lang(Some(&product.runtime)));
            return;
        }
        let start = entering && state.installation.is_none() && !state.identifying;
        if start {
            state.identifying = true;
        }
        project(&ui, &state, i18n::runtime_lang(Some(&product.runtime)));
        drop(state);
        if start {
            let (state, window) = (state_for_context.clone(), window.clone());
            product.executor.spawn(async move {
                let installation = polaris_ios_services::app_update_source().await.ok();
                let _ = window.upgrade_in_event_loop(move |ui| {
                    if let Ok(mut state) = state.lock() {
                        state.installation = installation;
                        state.identifying = false;
                        state.looked_up = true;
                        if available(&ui) {
                            project(&ui, &state, i18n::runtime_lang(Some(&product.runtime)));
                        }
                    }
                });
            });
        }
    });

    let window = ui.as_weak();
    ui.on_ios_update_open(move || {
        let Some(ui) = window.upgrade().filter(available) else {
            return;
        };
        let Some(mut current) = state.lock().ok() else {
            return;
        };
        if current.opening {
            return;
        }
        let Some(destination) = current
            .installation
            .as_ref()
            .and_then(Destination::from_installation)
        else {
            return;
        };
        let attachment = super::ACTIVE_ATTACHMENT.load(Ordering::Acquire);
        if attachment == 0 {
            return;
        }
        current.opening = true;
        current.open_failed = false;
        let visit = current.visit;
        project(&ui, &current, i18n::runtime_lang(Some(&product.runtime)));
        drop(current);
        let (state, window) = (state.clone(), window.clone());
        product.executor.spawn(async move {
            let opened = open_store(attachment, destination).await;
            let _ = window.upgrade_in_event_loop(move |ui| {
                if let Ok(mut state) = state.lock() {
                    state.opening = false;
                    if available(&ui) {
                        state.open_failed = state.visit == visit && !opened;
                        project(&ui, &state, i18n::runtime_lang(Some(&product.runtime)));
                    }
                }
            });
        });
    });
}

fn available(ui: &Dashboard) -> bool {
    ui.get_page() == ApplicationPage::Update && !ui.get_privacy_covered()
}

fn project(ui: &Dashboard, state: &Update, lang: Lang) {
    let copy = &locale_catalog(lang)["mobileSettings"]["update"];
    let ios = &copy["ios"];
    let observed = match state.installation.as_ref().map(|item| item.source) {
        Some(AppUpdateSource::AppStore) => "appStore",
        Some(AppUpdateSource::TestFlight) => "testFlight",
        Some(AppUpdateSource::Development) => "development",
        Some(AppUpdateSource::Other) => "other",
        Some(AppUpdateSource::Unknown) => "unknown",
        None if state.identifying || !state.looked_up => "identifying",
        None => "unknown",
    };
    let action = match state
        .installation
        .as_ref()
        .and_then(Destination::from_installation)
    {
        Some(Destination::AppStore(_)) => "openAppStore",
        Some(Destination::TestFlight) => "viewTestFlight",
        None => "",
    };
    let feedback = if state.open_failed {
        locale_catalog(lang)["mobileSettings"]["about"]["openLinkFailed"]
            .as_str()
            .unwrap_or("")
    } else {
        ""
    };
    ui.set_ios_update(IosUpdateModel {
        title: copy["appTitle"].as_str().unwrap_or("").into(),
        back: locale_catalog(lang)["mobileSettings"]["back"]
            .as_str()
            .unwrap_or("")
            .into(),
        version: format!("v{}", env!("CARGO_PKG_VERSION")).into(),
        source: ios[observed].as_str().unwrap_or("").into(),
        action: ios[action].as_str().unwrap_or("").into(),
        feedback: feedback.into(),
        opening: state.opening,
    });
}

extern "C" {
    fn polaris_ios_open_update_store(
        attachment: u64,
        destination: u8,
        app_id: u64,
        context: usize,
        reply: extern "C" fn(usize, bool),
    );
}

async fn open_store(attachment: u64, destination: Destination) -> bool {
    extern "C" fn reply(context: usize, opened: bool) {
        let sender = unsafe { Box::from_raw(context as *mut tokio::sync::oneshot::Sender<bool>) };
        let _ = sender.send(opened);
    }
    let (kind, app_id) = match destination {
        Destination::AppStore(id) => (1, id),
        Destination::TestFlight => (2, 0),
    };
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let context = Box::into_raw(Box::new(sender)) as usize;
    unsafe { polaris_ios_open_update_store(attachment, kind, app_id, context, reply) };
    receiver.await.unwrap_or(false)
}
