use super::{active_host, published_runtime, signal_host, Host};
use crate::{
    commands::{config, privacy_auth},
    i18n::{self, Lang},
    response::ApiResponse,
    runtime::{proxy::android_bridge as android, AppRuntime},
    slint_host::locale_catalog,
};
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, MobileCredentialEditor, MobileSettingAction as Action,
    MobileSettingRow,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
};
use tokio::runtime::Handle;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Section {
    General = 0,
    Network = 1,
    Display = 3,
}

#[derive(Clone, Copy, Default)]
struct Snapshot {
    auto_connect: Option<bool>,
    orientation: Option<bool>,
    notifications: Option<bool>,
    boot: Option<bool>,
    wifi: Option<bool>,
    auto_privacy: Option<bool>,
    has_password: Option<bool>,
    system_auth: Option<bool>,
}

impl Snapshot {
    async fn read(self, runtime: &AppRuntime, section: Section) -> Self {
        match section {
            Section::General => {
                let (boot, availability) = tokio::join!(
                    android::boot_auto_connect(),
                    privacy_auth::native_android_availability()
                );
                let (auto_connect, auto_privacy) = runtime
                    .config()
                    .with_current(|saved| {
                        (
                            Some(saved["autoConnect"].as_bool().unwrap_or(false)),
                            Some(saved["autoPrivacyMode"].as_bool().unwrap_or(false)),
                        )
                    })
                    .unwrap_or_default();
                Self {
                    auto_connect,
                    boot: boot.ok(),
                    auto_privacy,
                    has_password: config::has_password_core(runtime.config()).ok(),
                    system_auth: match availability {
                        privacy_auth::Availability::Available => Some(true),
                        privacy_auth::Availability::NoCredential => Some(false),
                        privacy_auth::Availability::Environment => None,
                    },
                    ..self
                }
            }
            Section::Display => Self {
                orientation: android::screen_orientation(None).await.ok(),
                notifications: runtime
                    .config()
                    .with_current(|saved| saved["desktopNotifications"].as_bool().unwrap_or(true))
                    .ok(),
                ..self
            },
            Section::Network => Self {
                wifi: android::wifi_scene_permission().await.ok(),
                ..self
            },
        }
    }
}

#[derive(Clone, Copy)]
enum Editor {
    Toggle(bool),
    Set { replace: bool, enable: bool },
    Clear,
}

#[derive(Clone, Copy)]
enum Failure {
    Operation,
    Pending,
    Credential(&'static str),
    WifiDenied,
    Cancelled,
}

struct Reply {
    state: Snapshot,
    action: Option<Action>,
    origin: Section,
    failure: Option<Failure>,
}

pub(super) struct Settings {
    host: Arc<Host>,
    executor: Handle,
    state: RefCell<State>,
    privacy_context: Arc<AtomicU64>,
    sender: mpsc::Sender<Reply>,
    receiver: mpsc::Receiver<Reply>,
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    core_log: Option<config::CoreLogSettings>,
    busy: bool,
    observed: bool,
    ticket: Option<i64>,
    section: Option<Section>,
    editor: Option<Editor>,
    feedback: Option<(Action, Failure)>,
    painted_lang: Option<Lang>,
    foreground: bool,
    dirty: bool,
}

impl Settings {
    pub(super) fn new(host: Arc<Host>, executor: Handle) -> Rc<Self> {
        let (sender, receiver) = mpsc::channel();
        Rc::new(Self {
            host,
            executor,
            state: RefCell::default(),
            privacy_context: Arc::new(AtomicU64::new(0)),
            sender,
            receiver,
        })
    }

    pub(super) fn bind(self: &Rc<Self>, ui: &Dashboard) {
        ui.set_mobile_system_settings_enabled(true);
        let owner = self.clone();
        let weak = ui.as_weak();
        ui.on_mobile_system_settings_context(move || {
            if let Some(ui) = weak.upgrade() {
                owner.sync(&ui);
            }
        });
        let owner = self.clone();
        let weak = ui.as_weak();
        ui.on_mobile_system_setting_requested(move |action, value, current, next| {
            if let Some(ui) = weak.upgrade() {
                owner.request(&ui, action, value, current.as_str(), next.as_str());
            }
        });
    }

    pub(super) fn sync(&self, ui: &Dashboard) {
        let Some(runtime) = published_runtime() else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let section = section(ui);
        while let Ok(reply) = self.receiver.try_recv() {
            state.busy = false;
            if Some(reply.origin) == section {
                state.snapshot = reply.state;
                state.observed = true;
                if let Some(action) = reply.action {
                    state.feedback = reply
                        .failure
                        .filter(|failure| !matches!(failure, Failure::Cancelled))
                        .map(|failure| (action, failure));
                }
            }
            state.dirty = true;
        }
        if section != state.section {
            self.privacy_context.fetch_add(1, Ordering::AcqRel);
            state.section = section;
            state.ticket = None;
            state.editor = None;
            state.feedback = None;
            state.observed = false;
            state.core_log = None;
            state.dirty = true;
        }
        let Some(section) = section else {
            if ui.get_privacy_covered() || !ui.get_settings_open() {
                state.snapshot = Snapshot::default();
            }
            if state.dirty {
                ui.set_mobile_system_settings_editor(MobileCredentialEditor::default());
                state.dirty = false;
            }
            return;
        };
        let foreground = self.host.settings_ready().unwrap_or(false);
        if state.foreground != foreground {
            state.foreground = foreground;
            state.dirty = true;
        }
        if foreground {
            if section == Section::General
                && config::CoreLogStamp::current(runtime) != state.core_log.map(|log| log.stamp)
            {
                state.core_log = config::read_core_log_settings(runtime);
                state.dirty = true;
            }
            let ticket = self.host.privacy_ticket().ok();
            if ticket.is_some() && ticket != state.ticket && !state.busy {
                state.ticket = ticket;
                self.start(&mut state, None, async { Ok(()) });
            }
        }
        let lang = i18n::runtime_lang(Some(runtime));
        if state.dirty || state.painted_lang != Some(lang) {
            paint(ui, &state, section, lang, foreground);
            state.painted_lang = Some(lang);
            state.dirty = false;
        }
    }

    fn start(
        &self,
        state: &mut State,
        action: Option<Action>,
        task: impl std::future::Future<Output = Result<(), Failure>> + Send + 'static,
    ) {
        let Some((runtime, origin)) = published_runtime().zip(state.section) else {
            return;
        };
        state.busy = true;
        state.dirty = true;
        let sender = self.sender.clone();
        let host = self.host.clone();
        // Keep the other panes' last values for display while this pane reloads.
        // Only a fresh response enables changes on the current visit.
        let previous = state.snapshot;
        self.executor.spawn(async move {
            let failure = task.await.err();
            let state = previous.read(runtime, origin).await;
            let _ = sender.send(Reply {
                state,
                action,
                origin,
                failure,
            });
            host.signal();
        });
    }

    /// Authorize the same page and Activity even when the legacy credential
    /// form temporarily pauses this Activity.
    fn privacy_admission(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let host = self.host.clone();
        let context = self.privacy_context.clone();
        let epoch = context.load(Ordering::Acquire);
        move || {
            context.load(Ordering::Acquire) == epoch
                && !config::PRIVACY_MODE.load(Ordering::Acquire)
                && active_host().is_some_and(|current| Arc::ptr_eq(&current, &host))
        }
    }

    fn request(&self, ui: &Dashboard, action: Action, value: bool, current: &str, next: &str) {
        let Some(runtime) = published_runtime() else {
            return;
        };
        let source = Some(action_section(action));
        let mut state = self.state.borrow_mut();
        if section(ui) != source || state.section != source {
            return;
        }
        if matches!(action, Action::CredentialCancel) {
            state.editor = None;
            state.dirty = true;
            drop(state);
            self.sync(ui);
            return;
        }
        if state.busy || !state.observed || !self.host.settings_ready().unwrap_or(false) {
            return;
        }
        let snapshot = &state.snapshot;
        let auth = snapshot.system_auth == Some(true);
        let has_pass = snapshot.has_password;
        let privacy_on = snapshot.auto_privacy;
        let reason = text(
            i18n::runtime_lang(Some(runtime)),
            &["privacy", "authReasonToggle"],
        );

        match action {
            Action::AutoConnect if snapshot.auto_connect.is_some() => {
                self.start(&mut state, Some(action), async move {
                    accepted(
                        config::patch_runtime_app_preference(runtime, "autoConnect", value.into())
                            .await,
                    )
                })
            }
            Action::DisableLogFile => {
                let Some(log) = state.core_log.filter(|log| log.editable) else {
                    return;
                };
                self.start(&mut state, Some(action), async move {
                    config::set_runtime_core_log_file_disabled(runtime, value, log.stamp)
                        .await
                        .map(|_| ())
                        .map_err(|error| match error {
                            "CONFIG_WRITE_PENDING" => Failure::Pending,
                            _ => Failure::Operation,
                        })
                });
            }
            Action::Orientation if snapshot.orientation.is_some() => {
                self.start(&mut state, Some(action), async move {
                    let observed = android::screen_orientation(Some(value))
                        .await
                        .map_err(|_| Failure::Operation)?;
                    if observed == value {
                        Ok(())
                    } else {
                        Err(Failure::Operation)
                    }
                })
            }
            Action::Notifications if snapshot.notifications.is_some() => {
                self.start(&mut state, Some(action), async move {
                    accepted(
                        config::patch_runtime_app_preference(
                            runtime,
                            "desktopNotifications",
                            value.into(),
                        )
                        .await,
                    )
                })
            }
            Action::Boot if snapshot.boot.is_some() => {
                self.start(&mut state, Some(action), async move {
                    android::set_boot_auto_connect(value)
                        .await
                        .map_err(|_| Failure::Operation)?;
                    let actual = android::boot_auto_connect()
                        .await
                        .map_err(|_| Failure::Operation)?;
                    if actual != value {
                        return Err(Failure::Operation);
                    }
                    accepted(
                        config::patch_runtime_app_preference(runtime, "autoStart", actual.into())
                            .await,
                    )
                })
            }
            Action::Vpn => self.start(&mut state, Some(action), async {
                super::open_vpn_settings()
                    .await
                    .map_err(|_| Failure::Operation)
            }),
            Action::WifiPermission if snapshot.wifi == Some(false) => {
                self.start(&mut state, Some(action), async {
                    match android::request_wifi_scene_permission().await {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(Failure::WifiDenied),
                        Err(_) => Err(Failure::Operation),
                    }
                })
            }
            Action::WifiSettings => self.start(&mut state, Some(action), async {
                android::open_wifi_scene_settings()
                    .await
                    .map_err(|_| Failure::Operation)
            }),
            Action::SecuritySettings if !auth => self.start(&mut state, Some(action), async {
                android::open_security_settings()
                    .await
                    .map_err(|_| Failure::Operation)
            }),
            Action::PrivacyLock if privacy_on == Some(true) && has_pass == Some(true) => {
                state.editor = None;
                let result = config::set_runtime_privacy_mode(runtime.config(), true, signal_host)
                    .map_err(|_| Failure::Operation)
                    .and_then(accepted);
                if let Err(failure) = result {
                    state.feedback = Some((action, failure));
                }
            }
            Action::PrivacyRetry if privacy_on.is_none() || has_pass.is_none() => {
                self.start(&mut state, Some(action), async { Ok(()) });
            }
            Action::PrivacyToggle
                if privacy_on.is_some() && privacy_on != Some(value) && has_pass.is_some() =>
            {
                state.feedback = None;
                if value && has_pass == Some(false) {
                    state.editor = Some(Editor::Set {
                        replace: false,
                        enable: true,
                    });
                } else if auth {
                    let admitted = self.privacy_admission();
                    self.start(&mut state, Some(action), async move {
                        system_authenticate(reason, &admitted).await?;
                        save_privacy(runtime, value, admitted).await
                    });
                } else if has_pass == Some(true) {
                    state.editor = Some(Editor::Toggle(value));
                } else {
                    self.start(
                        &mut state,
                        Some(action),
                        save_privacy(runtime, false, self.privacy_admission()),
                    );
                }
            }
            Action::PasswordEdit if has_pass.is_some() && privacy_on.is_some() => {
                state.feedback = None;
                state.editor = Some(if privacy_on == Some(false) && has_pass == Some(true) {
                    Editor::Clear
                } else {
                    Editor::Set {
                        replace: has_pass == Some(true),
                        enable: false,
                    }
                });
            }
            Action::CredentialSubmit => {
                let Some(editor) = state.editor.take() else {
                    return;
                };
                let (current, next) = (current.to_owned(), next.to_owned());
                let target = match editor {
                    Editor::Toggle(_) | Editor::Set { enable: true, .. } => Action::PrivacyToggle,
                    _ => Action::PasswordEdit,
                };
                let admitted = self.privacy_admission();
                self.start(&mut state, Some(target), async move {
                    if !admitted() {
                        return Err(Failure::Cancelled);
                    }
                    match editor {
                        Editor::Toggle(enabled) => {
                            let availability = privacy_auth::native_android_availability().await;
                            if !admitted() {
                                return Err(Failure::Cancelled);
                            }
                            let receipt = config::unlock_runtime_with_password(
                                runtime.config(),
                                availability,
                                &current,
                                signal_host,
                            )
                            .await;
                            if !receipt.success {
                                return accepted(receipt);
                            }
                            if !receipt.data.is_some_and(|value| value["ok"] == true) {
                                return Err(Failure::Credential("PRIVACY_WRONG_PASSWORD"));
                            }
                            save_privacy(runtime, enabled, admitted).await
                        }
                        Editor::Set { replace, enable } if !next.is_empty() => {
                            accepted(
                                config::set_runtime_privacy_password(
                                    runtime.config(),
                                    &next,
                                    replace.then_some(current.as_str()),
                                )
                                .await,
                            )?;
                            if enable {
                                if privacy_auth::native_android_availability().await
                                    == privacy_auth::Availability::Available
                                {
                                    system_authenticate(reason, &admitted).await?;
                                }
                                save_privacy(runtime, true, admitted).await?;
                            }
                            Ok(())
                        }
                        Editor::Clear if !current.is_empty() => accepted(
                            config::set_runtime_privacy_password(
                                runtime.config(),
                                "",
                                Some(&current),
                            )
                            .await,
                        ),
                        _ => Err(Failure::Credential("PRIVACY_PASSWORD_REQUIRED")),
                    }
                });
            }
            _ => return,
        }
        state.dirty = true;
        drop(state);
        self.sync(ui);
    }
}

async fn system_authenticate(
    reason: &'static str,
    admitted: &(impl Fn() -> bool + Sync),
) -> Result<(), Failure> {
    let availability = privacy_auth::native_android_availability().await;
    if !admitted() {
        return Err(Failure::Cancelled);
    }
    if availability != privacy_auth::Availability::Available {
        return Err(Failure::Credential("PRIVACY_SYSTEM_AUTH_UNAVAILABLE"));
    }
    let request = async {
        let result = android::authenticate_privacy(reason).await;
        if !admitted() {
            return Err(privacy_auth::AuthError::Canceled);
        }
        privacy_auth::remember(result)
    };
    config::system_unlock_core(availability, request, signal_host)
        .await
        .map_err(|(_, code)| credential_failure(code))
}

async fn save_privacy(
    runtime: &AppRuntime,
    enabled: bool,
    admitted: impl FnOnce() -> bool,
) -> Result<(), Failure> {
    accepted(config::set_runtime_privacy_preference_if(runtime, enabled, admitted).await)?;
    signal_host();
    Ok(())
}

fn accepted<T>(receipt: ApiResponse<T>) -> Result<(), Failure> {
    if receipt.success {
        Ok(())
    } else {
        Err(match receipt.code.as_deref() {
            Some("PRIVACY_LOCKED") => Failure::Credential("PRIVACY_LOCKED"),
            Some("PRIVACY_PASSWORD_REQUIRED") => Failure::Credential("PRIVACY_PASSWORD_REQUIRED"),
            Some("PRIVACY_WRONG_PASSWORD") => Failure::Credential("PRIVACY_WRONG_PASSWORD"),
            Some("PRIVACY_SYSTEM_AUTH_REQUIRED") => {
                Failure::Credential("PRIVACY_SYSTEM_AUTH_REQUIRED")
            }
            Some("PRIVACY_AUTH_CANCELED") => Failure::Cancelled,
            _ => Failure::Operation,
        })
    }
}

fn credential_failure(code: &'static str) -> Failure {
    if code == "PRIVACY_AUTH_CANCELED" {
        Failure::Cancelled
    } else {
        Failure::Credential(code)
    }
}

fn section(ui: &Dashboard) -> Option<Section> {
    if ui.get_page() != ApplicationPage::Settings
        || ui.get_privacy_covered()
        || ui.get_backup_settings_open()
    {
        None
    } else if ui.get_show_network_settings() {
        Some(Section::Network)
    } else if ui.get_show_display_settings() {
        Some(Section::Display)
    } else if ui.get_show_general_settings() {
        Some(Section::General)
    } else {
        None
    }
}

fn action_section(action: Action) -> Section {
    match action {
        Action::WifiPermission | Action::WifiSettings => Section::Network,
        Action::Orientation | Action::Notifications => Section::Display,
        _ => Section::General,
    }
}

fn text(lang: Lang, path: &[&str]) -> &'static str {
    path.iter()
        .fold(locale_catalog(lang), |value, key| &value[*key])
        .as_str()
        .unwrap_or_default()
}

fn paint(ui: &Dashboard, state: &State, section: Section, lang: Lang, ready: bool) {
    let ready = ready && !state.busy && state.observed;
    let snapshot = &state.snapshot;
    let general = |key| text(lang, &["settings", "general", key]);
    let display = |key| text(lang, &["mobileSettings", "display", key]);
    let mobile = |key| text(lang, &["mobileSettings", "general", key]);
    let wifi = |key| text(lang, &["rules", "networkProfile", key]);
    let common = |key| text(lang, &["common", key]);
    let error = |action, unknown: bool, read_key: &str| {
        match state
            .feedback
            .filter(|(failed, _)| *failed == action)
            .map(|(_, failure)| failure)
        {
            Some(Failure::WifiDenied) => wifi("wifiPermissionDenied"),
            Some(Failure::Credential(code)) => match code {
                "PRIVACY_WRONG_PASSWORD" => text(lang, &["privacy", "wrongPassword"]),
                "PRIVACY_PASSWORD_REQUIRED" => general("privacyNeedsCredential"),
                "PRIVACY_SYSTEM_AUTH_REQUIRED" | "PRIVACY_SYSTEM_AUTH_UNAVAILABLE" => {
                    text(lang, &["privacy", "systemAuthUnavailable"])
                }
                _ => text(lang, &["privacy", "unlockFailed"]),
            },
            Some(Failure::Operation) => match action {
                Action::Vpn => mobile("bootConnectOpenFailed"),
                Action::WifiPermission => wifi("wifiPermissionFailed"),
                Action::SecuritySettings | Action::WifiSettings => wifi("wifiSettingsOpenFailed"),
                Action::PrivacyLock => mobile("privacyLockFailed"),
                _ => text(lang, &["errors", "operationFailed"]),
            },
            Some(Failure::Pending) => text(lang, &["home", "pendingBarConfigOnly"]),
            _ if state.observed && unknown => read_key,
            _ => "",
        }
        .to_owned()
    };
    let switch = |action, title: &str, description: &str, actual: Option<bool>, unknown: &str| {
        MobileSettingRow {
            action,
            section: action_section(action) as i32,
            title: title.into(),
            description: description.into(),
            switch: true,
            pending: actual.is_none() && !state.observed,
            checked: actual.unwrap_or(false),
            enabled: ready && actual.is_some(),
            error: error(action, actual.is_none(), unknown).into(),
            ..Default::default()
        }
    };
    let button =
        |action, title: &str, description: &str, control: &str, enabled: bool| MobileSettingRow {
            action,
            section: action_section(action) as i32,
            title: title.into(),
            description: description.into(),
            control: control.into(),
            enabled: ready && enabled,
            error: error(action, false, "").into(),
            ..Default::default()
        };
    let notification_description = format!(
        "{}\n\n{}",
        display("notificationsDesc"),
        display("notificationsPermission"),
    );
    let mut privacy_toggle = switch(
        Action::PrivacyToggle,
        general("autoPrivacyMode"),
        general("autoPrivacyModeDesc"),
        snapshot
            .auto_privacy
            .filter(|_| snapshot.has_password.is_some()),
        mobile("privacyPasswordReadFailed"),
    );
    if state.observed && (snapshot.auto_privacy.is_none() || snapshot.has_password.is_none()) {
        privacy_toggle.action = Action::PrivacyRetry;
        privacy_toggle.switch = false;
        privacy_toggle.control = common("retry").into();
        privacy_toggle.enabled = ready;
    }
    if privacy_toggle.error.is_empty()
        && snapshot.auto_privacy == Some(true)
        && snapshot.has_password == Some(false)
    {
        privacy_toggle.error = general("privacyNeedsCredential").into();
    }
    let vpn = format!(
        "{}\n{}",
        mobile("bootConnectDesc"),
        mobile("bootConnectPath")
    );
    let mut rows = vec![
        switch(
            Action::AutoConnect,
            general("autoConnect"),
            general("autoConnectDesc"),
            snapshot.auto_connect,
            text(lang, &["errors", "operationFailed"]),
        ),
        switch(
            Action::Boot,
            mobile("autoStartTitle"),
            mobile("autoStartDesc"),
            snapshot.boot,
            mobile("autoStartReadFailed"),
        ),
        button(
            Action::Vpn,
            mobile("bootConnectTitle"),
            &vpn,
            text(lang, &["ts", "openUrl"]),
            true,
        ),
        switch(
            Action::Orientation,
            display("followScreenOrientation"),
            display("followScreenOrientationDesc"),
            snapshot.orientation,
            display("orientationReadFailed"),
        ),
        switch(
            Action::Notifications,
            display("notifications"),
            &notification_description,
            snapshot.notifications,
            text(lang, &["errors", "operationFailed"]),
        ),
        privacy_toggle,
    ];
    let advanced = |key| text(lang, &["settings", "advanced", key]);
    let mut log_file = switch(
        Action::DisableLogFile,
        advanced("disableLogFile"),
        advanced("disableLogFileDescFull"),
        state.core_log.map(|log| log.disabled),
        text(lang, &["errors", "operationFailed"]),
    );
    log_file.enabled &= state.core_log.is_some_and(|log| log.editable);
    rows.push(log_file);
    if let Some(has_password) = snapshot.has_password {
        if let Some(mut row) = snapshot.auto_privacy.and_then(|enabled| {
            crate::slint_host::privacy_password_row(lang, enabled, has_password)
        }) {
            row.enabled = ready;
            row.error = error(Action::PasswordEdit, false, "").into();
            rows.push(row);
        }
        let enabling = matches!(state.editor, Some(Editor::Set { enable: true, .. }));
        if snapshot.system_auth == Some(false) && (snapshot.auto_privacy == Some(true) || enabling)
        {
            rows.push(button(
                Action::SecuritySettings,
                general("openLockSettings"),
                "",
                text(lang, &["ts", "openUrl"]),
                true,
            ));
        }
        if snapshot.auto_privacy == Some(true) && has_password {
            rows.push(button(
                Action::PrivacyLock,
                general("lockNow"),
                "",
                general("lockNow"),
                true,
            ));
        }
    }
    rows.push(button(
        Action::WifiPermission,
        wifi("wifiPermission"),
        wifi("wifiPermissionHint"),
        if snapshot.wifi == Some(true) {
            text(lang, &["rules", "networkProfile", "enabled"])
        } else {
            wifi("wifiPermission")
        },
        snapshot.wifi == Some(false),
    ));
    rows.push(button(
        Action::WifiSettings,
        wifi("wifiOpenAndroidSettings"),
        "",
        text(lang, &["ts", "openUrl"]),
        true,
    ));
    rows.retain(|row| row.section == section as i32);
    let current = ui.get_mobile_system_settings_rows();
    if ui.get_mobile_system_settings_section() == section as i32
        && current.row_count() == rows.len()
    {
        for (i, row) in rows.into_iter().enumerate() {
            if current.row_data(i).as_ref() != Some(&row) {
                current.set_row_data(i, row);
            }
        }
    } else {
        ui.set_mobile_system_settings_section(section as i32);
        ui.set_mobile_system_settings_rows(ModelRc::new(VecModel::from(rows)));
    }

    let editor = state
        .editor
        .map(|edit| {
            let (current, new, submit) = match edit {
                Editor::Toggle(_) => (true, false, common("confirm")),
                Editor::Set { replace, .. } => (replace, true, common("save")),
                Editor::Clear => (true, false, general("privacyPasswordClear")),
            };
            MobileCredentialEditor {
                active: true,
                current: if current {
                    general("privacyPasswordCurrent")
                } else {
                    ""
                }
                .into(),
                new_password: if new {
                    general("privacyPasswordNew")
                } else {
                    ""
                }
                .into(),
                repeat: if new {
                    general("privacyPasswordRepeat")
                } else {
                    ""
                }
                .into(),
                submit: submit.into(),
                cancel: common("cancel").into(),
                mismatch: general("privacyPasswordMismatch").into(),
                empty: text(lang, &["privacy", "enterPassword"]).into(),
            }
        })
        .unwrap_or_default();
    ui.set_mobile_system_settings_editor(editor);
}
