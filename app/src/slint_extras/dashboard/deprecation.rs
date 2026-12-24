use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use polaris_singbox_grpc::daemon;
use polaris_slint_desktop_update_window::{DashboardCoreWarning, SingBoxDashboard};
use polaris_stats_engine::log_presentation::{project_masked_log_text, LogMaskPolicy};
use slint::ComponentHandle;

use super::{
    management, presented, unlocked_stamp, words, ActivityView, DashboardHost, DashboardSource,
    Lang,
};
use crate::{runtime::AppRuntime, slint_host::browser_url};

struct Warning {
    message: String,
    documentation: Option<reqwest::Url>,
}

impl Warning {
    fn from_core(warning: daemon::DeprecatedWarning) -> Option<Self> {
        let message = project_masked_log_text(warning.message.trim(), LogMaskPolicy::AlwaysMask)?;
        (!message.as_str().is_empty()).then(|| Self {
            message: message.as_str().to_owned(),
            documentation: browser_url(warning.migration_link.trim()),
        })
    }
}

pub(super) struct Warnings {
    pub(super) source: DashboardSource,
    remaining: VecDeque<Warning>,
}

impl Warnings {
    pub(super) async fn read(runtime: &AppRuntime, source: &DashboardSource, lang: Lang) -> Self {
        let response = match source.client(runtime) {
            Some(management::Client::Local(client)) => {
                client.get_deprecated_warnings(lang.code()).await.ok()
            }
            Some(management::Client::Remote(mut client)) => {
                client.language = lang.code();
                client
                    .unary::<daemon::DeprecatedWarnings>("GetDeprecatedWarnings", daemon::Empty {})
                    .await
                    .ok()
            }
            None => None,
        };
        Self {
            source: source.clone(),
            remaining: response
                .into_iter()
                .flat_map(|response| response.warnings)
                .filter_map(Warning::from_core)
                .collect(),
        }
    }

    pub(super) fn present(warnings: Option<&Self>, window: &SingBoxDashboard, lang: Lang) {
        let model = warnings
            .and_then(|warnings| warnings.remaining.front())
            .map_or_else(DashboardCoreWarning::default, |warning| {
                DashboardCoreWarning {
                    heading: words(lang, "dashboard", "deprecatedWarning").into(),
                    message: warning.message.as_str().into(),
                    documentation: warning
                        .documentation
                        .as_ref()
                        .map_or("", |_| words(lang, "dashboardServers", "documentation"))
                        .into(),
                    dismiss: words(lang, "common", "close").into(),
                }
            });
        window.set_core_warning(model);
    }
}

impl DashboardHost {
    pub(super) fn bind_deprecation(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        let (host, weak, activity) = (self.clone(), window.as_weak(), Arc::clone(activity));
        window.on_core_warning_action(move |documentation| {
            let (Some(window), Some(runtime)) =
                (weak.upgrade().filter(presented), host.runtime.upgrade())
            else {
                return;
            };
            let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
            let Some(target) = view.target.as_ref() else {
                return;
            };
            let allowed = target.source.is_current(runtime.proxy())
                && target.presentation.is_current()
                && unlocked_stamp() == Some(target.privacy);
            let same_source = view
                .warnings
                .as_ref()
                .is_some_and(|warnings| warnings.source.same_as(&target.source));
            let Some(warnings) = view.warnings.as_mut().filter(|_| allowed && same_source) else {
                return;
            };
            let lang = host.panel_language();
            if documentation {
                let Some(link) = warnings
                    .remaining
                    .front()
                    .and_then(|warning| warning.documentation.as_ref())
                else {
                    return;
                };
                if open::that_detached(link.as_str()).is_err() {
                    window.set_action_feedback(
                        super::words_nested(lang, "settings", "about", "openExternalFail").into(),
                    );
                    return;
                }
            }
            warnings.remaining.pop_front();
            Warnings::present(Some(warnings), &window, lang);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documentation_links_require_a_web_url_and_messages_can_stand_alone() {
        let notice = Warning::from_core(daemon::DeprecatedWarning {
            message: "A setting is deprecated.".into(),
            migration_link: "file:///tmp/documentation".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(notice.message, "A setting is deprecated.");
        assert!(notice.documentation.is_none());
        assert!(Warning::from_core(daemon::DeprecatedWarning::default()).is_none());
    }
}
