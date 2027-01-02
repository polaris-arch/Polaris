//! The selected, saved, and runtime capture levels are distinct from display filters.

use std::time::{Duration, Instant};

use polaris_slint_desktop_surface::ActivityLogCapture;
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    commands::{
        config::{read_core_log_settings, CoreLogSettings, CoreLogStamp, CORE_LOG_LEVELS},
        misc::{read_runtime_log_level, REASON_NOT_RUNNING},
    },
    i18n::{runtime_lang, Lang},
    slint_host::{
        locale_catalog,
        view::{runtime, Owner},
        words,
    },
};

const RETRY_INTERVAL: Duration = Duration::from_secs(5);
type Probe = oneshot::Receiver<Result<String, &'static str>>;

pub(super) fn level(index: i32) -> Option<&'static str> {
    CORE_LOG_LEVELS.get(usize::try_from(index).ok()?).copied()
}

#[derive(Default)]
pub(super) struct LogCapture {
    stamp: Option<(u64, u64)>,
    settings: Option<CoreLogSettings>,
    probe: Option<Probe>,
    next_read: Option<Instant>,
    actual: Option<Result<String, &'static str>>,
}

impl LogCapture {
    pub(super) fn settings_stamp(&self) -> Option<CoreLogStamp> {
        self.settings.map(|settings| settings.stamp)
    }

    pub(super) fn refresh(
        &mut self,
        host: &Owner,
        executor: &Handle,
        unlocked: bool,
    ) -> ActivityLogCapture {
        let owner = runtime(host);
        let lang = runtime_lang(Some(&owner));
        if !unlocked {
            *self = Self::default();
            return ActivityLogCapture::default();
        }
        let view = ActivityLogCapture {
            level: 1,
            diagnostic: crate::logging::session_diagnostic_enabled(),
            diagnostic_label: words(lang, "logs", "diagnosticMode").into(),
            directory_label: if cfg!(desktop) {
                locale_catalog(lang)["logs"]["dock"]["directory"]
                    .as_str()
                    .unwrap_or("")
                    .into()
            } else {
                "".into()
            },
            ..Default::default()
        };
        let status = owner.proxy().status();
        let stamp = (status.main_generation, owner.config().saved_revision());
        if self.stamp != Some(stamp) {
            *self = Self {
                stamp: Some(stamp),
                ..Default::default()
            };
        }
        let settings_stamp = CoreLogStamp::current(&owner);
        if settings_stamp != self.settings_stamp() {
            self.settings = read_core_log_settings(&owner);
        }
        let Some(settings) = self.settings else {
            return view;
        };
        let selected = settings.level;
        let selected_name = selected
            .and_then(|index| CORE_LOG_LEVELS.get(index))
            .copied();
        let readable = owner.proxy().management_endpoint().is_some();
        if !readable {
            self.probe = None;
            self.actual = None;
            self.next_read = None;
        } else {
            self.read(host, executor);
        }
        let (runtime_level, runtime_level_hint) = runtime_level_feedback(
            lang,
            self.actual.as_ref(),
            selected_name,
            settings.level_staged,
        );
        ActivityLogCapture {
            enabled: selected.is_some()
                && settings.editable
                && !status.lifecycle_busy
                && !view.diagnostic,
            level: selected.unwrap_or(1) as i32,
            label: words(lang, "logs", "currentLevel").into(),
            runtime_level: runtime_level.into(),
            runtime_level_hint: runtime_level_hint.into(),
            ..view
        }
    }

    fn read(&mut self, host: &Owner, executor: &Handle) {
        if let Some(mut read) = self.probe.take() {
            match read.try_recv() {
                Ok(result) => self.actual = Some(result),
                Err(oneshot::error::TryRecvError::Empty) => self.probe = Some(read),
                Err(oneshot::error::TryRecvError::Closed) => self.actual = Some(Err("unavailable")),
            }
        }
        let now = Instant::now();
        if self.probe.is_none() && self.next_read.is_none_or(|next| now >= next) {
            let (send, receive) = oneshot::channel();
            self.probe = Some(receive);
            self.next_read = Some(now + RETRY_INTERVAL);
            let owner = host.clone();
            executor.spawn(async move {
                let result = read_runtime_log_level(&runtime(&owner)).await;
                let _ = send.send(result);
            });
        }
    }
}

fn runtime_level_feedback(
    lang: Lang,
    actual: Option<&Result<String, &str>>,
    selected: Option<&str>,
    level_staged: bool,
) -> (String, &'static str) {
    match actual {
        Some(Ok(actual)) if selected.is_some_and(|selected| selected != actual.as_str()) => {
            let hint = if level_staged {
                words(lang, "logs", "coreLevelDriftUnsaved")
            } else {
                words(lang, "logs", "coreLevelDriftMismatch")
            };
            (
                words(lang, "logs", "coreLevelPending")
                    .replace("{{level}}", &actual.to_uppercase()),
                hint,
            )
        }
        Some(Err(reason)) if *reason != REASON_NOT_RUNNING => (
            words(lang, "logs", "coreLevelUnavailable").into(),
            words(lang, "logs", "coreLevelHint"),
        ),
        _ => (String::new(), ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parking_activity_rejects_late_log_level_and_allows_an_immediate_read() {
        let mut view = super::super::ActivityView::default();
        let (send, receive) = oneshot::channel();
        view.capture.probe = Some(receive);
        view.capture.next_read = Some(Instant::now() + RETRY_INTERVAL);
        view.park_reads();
        assert!(send.send(Ok("trace".into())).is_err());
        assert!(view.capture.next_read.is_none());
    }

    #[test]
    fn runtime_level_feedback_distinguishes_staged_from_saved_drift() {
        let lang = Lang::EnUS;
        let actual = Ok("trace".into());
        let (staged_notice, staged_hint) =
            runtime_level_feedback(lang, Some(&actual), Some("debug"), true);
        let (saved_notice, saved_hint) =
            runtime_level_feedback(lang, Some(&actual), Some("debug"), false);
        assert_eq!(staged_notice, "Core TRACE · pending");
        assert_eq!(staged_notice, saved_notice);
        assert_eq!(staged_hint, words(lang, "logs", "coreLevelDriftUnsaved"));
        assert_eq!(saved_hint, words(lang, "logs", "coreLevelDriftMismatch"));
    }

    #[test]
    fn runtime_level_feedback_reports_unavailability_without_guessing() {
        let lang = Lang::EnUS;
        for actual in [
            None,
            Some(Err(REASON_NOT_RUNNING)),
            Some(Ok("debug".into())),
        ] {
            assert_eq!(
                runtime_level_feedback(lang, actual.as_ref(), Some("debug"), true),
                (String::new(), "")
            );
        }
        assert_eq!(
            runtime_level_feedback(lang, Some(&Err("unavailable")), Some("debug"), true),
            (
                words(lang, "logs", "coreLevelUnavailable").into(),
                words(lang, "logs", "coreLevelHint")
            )
        );
    }
}
