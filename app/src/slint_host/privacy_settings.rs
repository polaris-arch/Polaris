//! Native privacy settings present one credential editor and use the existing runtime writer.
use super::locale_catalog;
use crate::{
    commands::{
        config,
        privacy_auth::{self, AuthError, Availability},
    },
    i18n::Lang,
    response::ApiResponse,
    runtime::AppRuntime,
};
use polaris_slint_desktop_surface::{
    MobileCredentialEditor, MobileSettingAction as Action, MobileSettingRow,
};
use std::future::Future;

#[derive(Clone, Copy)]
enum Editor {
    Toggle(bool),
    Set { replace: bool, enable: bool },
    Clear,
}

#[derive(Clone, Copy, Default)]
struct Snapshot {
    enabled: Option<bool>,
    has_password: Option<bool>,
    system: bool,
}

impl Snapshot {
    fn read(owner: &AppRuntime, availability: Availability) -> Self {
        let system = availability == Availability::Available;
        let enabled = owner
            .config()
            .with_current(|saved| saved["autoPrivacyMode"].as_bool() == Some(true))
            .ok();
        let has_password = config::has_password_core(owner.config()).ok();
        Self {
            enabled,
            has_password,
            system,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PrivacySettings {
    snapshot: Snapshot,
    editor: Option<Editor>,
    observed: bool,
    pub(crate) pending: bool,
    failure: Option<(Action, Failure)>,
}

#[derive(Clone, Copy)]
enum Failure {
    Rejected,
    WrongPassword,
    PasswordRequired,
    AuthUnavailable,
    AuthFailed,
    Canceled,
}

pub(crate) enum Operation {
    Read,
    Toggle {
        enabled: bool,
        current: Option<String>,
    },
    Password {
        current: Option<String>,
        next: String,
        enable: bool,
    },
    Lock,
}

impl Operation {
    fn action(&self) -> Action {
        match self {
            Self::Read | Self::Toggle { .. } | Self::Password { enable: true, .. } => {
                Action::PrivacyToggle
            }
            Self::Password { .. } => Action::PasswordEdit,
            Self::Lock => Action::PrivacyLock,
        }
    }
}

impl PrivacySettings {
    pub(crate) fn discard_editor(&mut self) {
        self.editor = None;
    }

    pub(crate) fn request(
        &mut self,
        action: Action,
        desired: bool,
        current: &str,
        next: &str,
    ) -> Option<Operation> {
        if action == Action::CredentialCancel {
            self.editor = None;
            self.failure = None;
            return None;
        }
        if self.pending {
            return None;
        }
        if action == Action::PrivacyRetry && self.needs_retry() {
            self.failure = None;
            return Some(Operation::Read);
        }
        let (enabled, has_password) = (self.snapshot.enabled?, self.snapshot.has_password?);
        let operation = match action {
            Action::PrivacyToggle if desired != enabled => {
                self.failure = None;
                if desired && !has_password {
                    self.editor = Some(Editor::Set {
                        replace: false,
                        enable: true,
                    });
                    return None;
                }
                if has_password && !self.snapshot.system {
                    self.editor = Some(Editor::Toggle(desired));
                    return None;
                }
                Operation::Toggle {
                    enabled: desired,
                    current: None,
                }
            }
            Action::PasswordEdit => {
                self.failure = None;
                self.editor = Some(if !enabled && has_password {
                    Editor::Clear
                } else {
                    Editor::Set {
                        replace: has_password,
                        enable: false,
                    }
                });
                return None;
            }
            Action::PrivacyLock if enabled && has_password => {
                self.discard_editor();
                Operation::Lock
            }
            Action::CredentialSubmit => match self.editor.take()? {
                Editor::Toggle(enabled) if !current.is_empty() => Operation::Toggle {
                    enabled,
                    current: Some(current.to_owned()),
                },
                Editor::Set { replace, enable }
                    if !next.is_empty() && (!replace || !current.is_empty()) =>
                {
                    Operation::Password {
                        current: replace.then(|| current.to_owned()),
                        next: next.to_owned(),
                        enable,
                    }
                }
                Editor::Clear if !current.is_empty() => Operation::Password {
                    current: Some(current.to_owned()),
                    next: String::new(),
                    enable: false,
                },
                editor => {
                    let target = match editor {
                        Editor::Toggle(_) | Editor::Set { enable: true, .. } => {
                            Action::PrivacyToggle
                        }
                        _ => Action::PasswordEdit,
                    };
                    self.failure = Some((target, Failure::PasswordRequired));
                    return None;
                }
            },
            _ => return None,
        };
        self.failure = None;
        Some(operation)
    }

    fn needs_retry(&self) -> bool {
        self.observed && (self.snapshot.enabled.is_none() || self.snapshot.has_password.is_none())
    }

    pub(crate) fn rows(self, lang: Lang) -> Vec<MobileSettingRow> {
        let copy = |key| general(lang, key);
        if self.needs_retry() {
            return vec![MobileSettingRow {
                action: Action::PrivacyRetry,
                title: copy("autoPrivacyMode").into(),
                control: super::words(lang, "common", "retry").into(),
                enabled: !self.pending,
                error: self.error(lang, Action::PrivacyToggle).into(),
                ..Default::default()
            }];
        }
        let mut rows = vec![MobileSettingRow {
            action: Action::PrivacyToggle,
            title: copy("autoPrivacyMode").into(),
            description: copy("autoPrivacyModeDesc").into(),
            switch: true,
            checked: self.snapshot.enabled == Some(true),
            enabled: !self.pending
                && self.snapshot.enabled.is_some()
                && self.snapshot.has_password.is_some(),
            error: self.error(lang, Action::PrivacyToggle).into(),
            ..Default::default()
        }];
        let Some(has_password) = self.snapshot.has_password else {
            return rows;
        };
        let Some(enabled) = self.snapshot.enabled else {
            return rows;
        };
        if let Some(mut row) = super::privacy_password_row(lang, enabled, has_password) {
            row.enabled = !self.pending;
            row.error = self.error(lang, Action::PasswordEdit).into();
            rows.push(row);
        }
        if enabled && has_password {
            rows.push(MobileSettingRow {
                action: Action::PrivacyLock,
                title: copy("lockNow").into(),
                control: copy("lockNow").into(),
                enabled: !self.pending,
                error: self.error(lang, Action::PrivacyLock).into(),
                ..Default::default()
            });
        }
        rows
    }

    pub(crate) fn editor(self, lang: Lang) -> MobileCredentialEditor {
        let copy = |key| general(lang, key);
        let common = &locale_catalog(lang)["common"];
        let Some(editor) = self.editor else {
            return MobileCredentialEditor::default();
        };
        let (current, new, submit) = match editor {
            Editor::Toggle(_) => (true, false, common["confirm"].as_str().unwrap_or_default()),
            Editor::Set { replace, .. } => {
                (replace, true, common["save"].as_str().unwrap_or_default())
            }
            Editor::Clear => (true, false, copy("privacyPasswordClear")),
        };
        MobileCredentialEditor {
            active: true,
            current: if current {
                copy("privacyPasswordCurrent")
            } else {
                ""
            }
            .into(),
            new_password: if new { copy("privacyPasswordNew") } else { "" }.into(),
            repeat: if new {
                copy("privacyPasswordRepeat")
            } else {
                ""
            }
            .into(),
            submit: submit.into(),
            cancel: common["cancel"].as_str().unwrap_or_default().into(),
            mismatch: copy("privacyPasswordMismatch").into(),
            empty: locale_catalog(lang)["privacy"]["enterPassword"]
                .as_str()
                .unwrap_or_default()
                .into(),
        }
    }

    fn error(self, lang: Lang, action: Action) -> &'static str {
        let labels = locale_catalog(lang);
        let privacy = &labels["privacy"];
        let fallback = match action {
            Action::PrivacyLock => {
                labels["mobileSettings"]["general"]["privacyLockFailed"].as_str()
            }
            _ => labels["errors"]["operationFailed"].as_str(),
        };
        match self
            .failure
            .filter(|(target, _)| *target == action)
            .map(|(_, error)| error)
        {
            Some(Failure::WrongPassword) => privacy["wrongPassword"].as_str(),
            Some(Failure::PasswordRequired) => Some(general(lang, "privacyNeedsCredential")),
            Some(Failure::AuthUnavailable) => privacy["systemAuthUnavailable"].as_str(),
            Some(Failure::AuthFailed) => privacy["unlockFailed"].as_str(),
            Some(Failure::Rejected) => fallback,
            Some(Failure::Canceled) => None,
            None if action == Action::PrivacyToggle && self.needs_retry() => {
                labels["mobileSettings"]["general"]["privacyPasswordReadFailed"].as_str()
            }
            None => None,
        }
        .unwrap_or_default()
    }
}

pub(crate) struct Receipt {
    snapshot: Snapshot,
    failure: Option<(Action, Failure)>,
}

impl Receipt {
    pub(crate) fn publish(self, state: &mut PrivacySettings) {
        state.snapshot = self.snapshot;
        state.failure = self.failure;
        state.observed = true;
        state.pending = false;
    }
}

pub(crate) async fn run<Observe: Future<Output = Availability>>(
    owner: &AppRuntime,
    operation: Operation,
    admitted: bool,
    still_authorized: impl Fn() -> bool,
    observe: impl Fn() -> Observe,
    verify: impl Future<Output = Result<(), AuthError>>,
    settings_saved: impl FnOnce(),
) -> Receipt {
    let current = || still_authorized().then_some(()).ok_or(Failure::Canceled);
    let action = operation.action();
    let failure = if admitted {
        execute(owner, operation, current, &observe, verify, settings_saved)
            .await
            .err()
    } else {
        Some(Failure::Canceled)
    }
    .map(|error| (action, error));
    Receipt {
        snapshot: Snapshot::read(owner, observe().await),
        failure,
    }
}

async fn execute<Observe: Future<Output = Availability>>(
    owner: &AppRuntime,
    operation: Operation,
    current: impl Fn() -> Result<(), Failure>,
    observe: impl Fn() -> Observe,
    verify: impl Future<Output = Result<(), AuthError>>,
    settings_saved: impl FnOnce(),
) -> Result<(), Failure> {
    current()?;
    let authenticate = async {
        let result = verify.await;
        current().map_err(|_| AuthError::Canceled)?;
        privacy_auth::remember(result)
    };
    let save_preference = |enabled| {
        let current = &current;
        async move {
            accepted(
                config::set_runtime_privacy_preference_if(owner, enabled, || current().is_ok())
                    .await,
            )?;
            settings_saved();
            Ok(())
        }
    };
    match operation {
        Operation::Read => Ok(()),
        Operation::Lock => config::set_runtime_privacy_mode(owner.config(), true, || {})
            .map_err(|_| Failure::Rejected)
            .and_then(accepted),
        Operation::Toggle {
            enabled,
            current: password,
        } => {
            let availability = observe().await;
            current()?;
            if let Some(password) = password {
                let reply = config::unlock_runtime_with_password(
                    owner.config(),
                    availability,
                    &password,
                    || {},
                )
                .await;
                if !reply.success {
                    return accepted(reply);
                }
                if !reply.data.is_some_and(|body| body["ok"] == true) {
                    return Err(Failure::WrongPassword);
                }
            } else if availability == Availability::Available {
                config::system_unlock_core(availability, authenticate, || {})
                    .await
                    .map_err(|(_, code)| from_code(code))?;
            } else if enabled
                || config::has_password_core(owner.config()).map_err(|_| Failure::Rejected)?
            {
                return Err(Failure::AuthUnavailable);
            }
            save_preference(enabled).await
        }
        Operation::Password {
            current: previous,
            next,
            enable,
        } => {
            accepted(
                config::set_runtime_privacy_password(owner.config(), &next, previous.as_deref())
                    .await,
            )?;
            if enable {
                let availability = observe().await;
                current()?;
                if availability == Availability::Available {
                    config::system_unlock_core(availability, authenticate, || {})
                        .await
                        .map_err(|(_, code)| from_code(code))?;
                }
                save_preference(true).await?;
            }
            Ok(())
        }
    }
}

fn accepted<T>(reply: ApiResponse<T>) -> Result<(), Failure> {
    if reply.success {
        Ok(())
    } else {
        Err(from_code(reply.code.as_deref().unwrap_or_default()))
    }
}

fn from_code(code: &str) -> Failure {
    match code {
        "PRIVACY_WRONG_PASSWORD" => Failure::WrongPassword,
        "PRIVACY_PASSWORD_REQUIRED" | "PRIVACY_NEEDS_CREDENTIAL" => Failure::PasswordRequired,
        "PRIVACY_AUTH_CANCELED" => Failure::Canceled,
        "PRIVACY_AUTH_FAILED" => Failure::AuthFailed,
        "PRIVACY_SYSTEM_AUTH_REQUIRED"
        | "PRIVACY_SYSTEM_AUTH_UNAVAILABLE"
        | "PRIVACY_SYSTEM_AUTH_ENVIRONMENT" => Failure::AuthUnavailable,
        _ => Failure::Rejected,
    }
}

fn general(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["settings"]["general"][key]
        .as_str()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_privacy_read_retries_in_place_without_requesting_a_toggle() {
        let mut settings = PrivacySettings::default();
        assert!(!settings.rows(Lang::EnUS)[0].enabled);
        settings.observed = true;
        settings.snapshot.enabled = Some(true);
        let row = &settings.rows(Lang::EnUS)[0];
        assert!(row.action == Action::PrivacyRetry && row.enabled && !row.switch);
        assert!(!row.control.is_empty() && !row.error.is_empty());
        assert!(matches!(
            settings.request(row.action, false, "", ""),
            Some(Operation::Read)
        ));
        settings.pending = true;
        assert!(settings.request(row.action, false, "", "").is_none());
        Receipt {
            snapshot: Snapshot {
                enabled: Some(true),
                has_password: Some(true),
                system: false,
            },
            failure: None,
        }
        .publish(&mut settings);
        let restored = &settings.rows(Lang::EnUS)[0];
        assert!(restored.switch && restored.enabled && restored.checked);
        assert!(restored.error.is_empty());
        assert!(settings.request(row.action, false, "", "").is_none());
    }
}
