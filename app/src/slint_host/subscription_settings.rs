use polaris_slint_desktop_surface::{
    pages::SubscriptionSettingsIntent, ApplicationPage, Dashboard, RoutingSection,
    SubscriptionSetting, SubscriptionSettingsModel,
};
use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{
    locale_catalog,
    services::Services,
    view::{runtime, Owner},
    words,
};
use crate::{
    commands::config::{patch_runtime_app_preference, project_unlocked_ui_view},
    i18n::Lang,
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        rule_resource_scheduler::RuleResourceUpdatePreferences,
        subscription_scheduler::{
            automatic_update_interval_hours, configured_update_interval_hours,
        },
    },
};

const INTERVALS: [u64; 6] = [0, 6, 12, 24, 72, 168];
const POLICIES: [&str; 3] = ["follow", "proxy", "direct"];
const GITHUB_MIRRORS: [&str; 3] = [
    "https://gh-proxy.org/",
    "https://v4.gh-proxy.org/",
    "https://cdn.gh-proxy.org/",
];

#[derive(Default)]
pub(super) struct SubscriptionSettingsView {
    cursor: ConfigPublicationCursor,
    saved: Option<SavedSettings>,
    language: Option<Lang>,
    model: SubscriptionSettingsModel,
    request: Option<oneshot::Receiver<bool>>,
    failed: bool,
}

struct SavedSettings {
    automatic_interval: Option<u64>,
    interval: u64,
    proxy: usize,
    user_agent: SharedString,
    rule_resources: RuleResourceUpdatePreferences,
    github_mirror: SharedString,
}

impl SavedSettings {
    fn read(config: &Value) -> Self {
        Self {
            automatic_interval: automatic_update_interval_hours(config),
            interval: configured_update_interval_hours(config),
            proxy: POLICIES
                .iter()
                .position(|policy| config["subscriptionProxyPolicy"].as_str() == Some(*policy))
                .unwrap_or_default(),
            user_agent: config["subscriptionUserAgent"]
                .as_str()
                .unwrap_or_default()
                .into(),
            rule_resources: RuleResourceUpdatePreferences::read(config),
            github_mirror: config["ghProxyPrefix"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .into(),
        }
    }

    fn model(&self, lang: Lang) -> SubscriptionSettingsModel {
        let copy = |key| update_copy(lang, key);
        let mobile_copy = |key| mobile_update_copy(lang, key);
        let (interval_options, interval_values, interval_selected) =
            interval_choices(lang, self.interval);
        let (rule_interval_options, rule_interval_values, rule_interval_selected) =
            interval_choices(lang, self.rule_resources.interval_hours);
        let rule_interval_notice = if cfg!(mobile) {
            format!(
                "{} {}",
                mobile_copy("ruleResourceIntervalDesc"),
                mobile_copy("ruleResourceScopeNote")
            )
        } else {
            String::new()
        };
        let rule_status = match (
            self.rule_resources.enabled,
            self.rule_resources.interval_hours,
        ) {
            (false, _) => mobile_copy("ruleResourceOff").into(),
            (true, 0) => mobile_copy("ruleResourceManual").into(),
            (true, hours) => {
                mobile_copy("ruleResourceActive").replace("{{hours}}", &hours.to_string())
            }
        };
        let custom_mirror_index = GITHUB_MIRRORS.len() as i32 + 1;
        let mirror_selected = if self.github_mirror.is_empty() {
            0
        } else {
            GITHUB_MIRRORS
                .iter()
                .position(|candidate| *candidate == self.github_mirror.as_str())
                .map_or(custom_mirror_index, |index| index as i32 + 1)
        };
        let automatic_notice = match self.automatic_interval {
            Some(0) => copy("subAutoStartupOnly"),
            Some(_) => copy("subAutoWithInterval"),
            None => "",
        };
        let automatic_notice = format!("{automatic_notice} {}", copy("subPerSubNote"));
        SubscriptionSettingsModel {
            available: true,
            title: copy("subBlock").into(),
            automatic_label: copy("subAutoOnStart").into(),
            automatic_notice: automatic_notice.trim().into(),
            automatic_enabled: self.automatic_interval.is_some(),
            interval_label: copy("intervalCard").into(),
            interval_notice: copy("intervalCardSub").into(),
            interval_options,
            interval_values,
            interval_selected,
            proxy_label: copy("subChannel").into(),
            proxy_notice: copy("subChannelDesc").into(),
            proxy_options: model(
                ["subFollow", "subViaProxy", "subDirect"]
                    .into_iter()
                    .map(|key| copy(key).into()),
            ),
            proxy_values: model(POLICIES.into_iter().map(SharedString::from)),
            proxy_selected: self.proxy as i32,
            user_agent_label: words(lang, "sub", "ua").into(),
            user_agent_default: words(lang, "common", "default").into(),
            user_agent: self.user_agent.clone(),
            rule_automatic_label: copy("ruleResourceAutoCard").into(),
            rule_automatic_notice: if cfg!(mobile) {
                mobile_copy("ruleResourceAutoDesc")
            } else {
                copy("ruleResourceAutoDesc")
            }
            .into(),
            rule_automatic_enabled: self.rule_resources.enabled,
            rule_interval_label: mobile_copy("ruleResourceInterval").into(),
            rule_interval_notice: rule_interval_notice.into(),
            rule_interval_selected,
            rule_interval_options,
            rule_interval_values,
            rule_status: rule_status.into(),
            mirror_visible: true,
            mirror_label: words(lang, "resources", "ghProxy").into(),
            mirror_notice: format!(
                "{} {}",
                if cfg!(target_os = "ios") {
                    mobile_copy("ghScopeNote")
                } else {
                    copy("ghAccelSub")
                },
                copy("ghNote")
            )
            .into(),
            mirror_options: model(
                std::iter::once(words(lang, "resources", "direct").into())
                    .chain(
                        GITHUB_MIRRORS
                            .into_iter()
                            .map(|url| copy("ghMirrorOption").replace("{{url}}", url).into()),
                    )
                    .chain(std::iter::once(
                        words(lang, "common", "customEllipsis").into(),
                    )),
            ),
            mirror_values: model(
                std::iter::once(SharedString::default())
                    .chain(GITHUB_MIRRORS.into_iter().map(SharedString::from)),
            ),
            mirror_selected,
            custom_mirror_index,
            custom_mirror_label: words(lang, "resources", "customDomainLabel").into(),
            mirror: self.github_mirror.clone(),
            save: words(lang, "common", "save").into(),
            ..Default::default()
        }
    }
}

impl SubscriptionSettingsView {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner, lang: Lang) {
        if let Some(request) = self.request.as_mut() {
            match request.try_recv() {
                Ok(success) => {
                    self.request = None;
                    self.failed = !success;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.request = None;
                    self.failed = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        let page = ui.get_page();
        let resource_policy_visible = page == ApplicationPage::Routing
            && ui.get_routing_section() == RoutingSection::Resources;
        if (page != ApplicationPage::Update && !resource_policy_visible) || ui.get_privacy_covered()
        {
            if self.saved.is_some() {
                self.clear(ui);
            }
            return;
        }
        let state = runtime(owner);
        let publication = project_unlocked_ui_view(|| {
            Ok::<_, ()>(Some(state.config().observe_published_projection(
                &mut self.cursor,
                SavedSettings::read,
            )))
        });
        match publication {
            Ok(Some(ConfigPublicationRead::Snapshot { value, .. })) => {
                self.model = value.model(lang);
                self.saved = Some(value);
                self.language = Some(lang);
            }
            Ok(Some(ConfigPublicationRead::Unchanged)) => {
                if self.language != Some(lang) {
                    if let Some(saved) = self.saved.as_ref() {
                        self.model = saved.model(lang);
                        self.language = Some(lang);
                    }
                }
            }
            _ => self.clear(ui),
        }
        self.model.busy = self.request.is_some();
        self.model.failure = if self.failed {
            words(lang, "common", "saveFailed").into()
        } else {
            SharedString::default()
        };
        if ui.get_subscription_settings() != self.model {
            ui.set_subscription_settings(self.model.clone());
        }
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        services: &Services,
        intent: SubscriptionSettingsIntent,
        lang: Lang,
    ) {
        if self.request.is_some()
            || !self.model.available
            || ui.get_page() != ApplicationPage::Update
            || ui.get_privacy_covered()
        {
            return;
        }
        if self
            .saved
            .as_ref()
            .is_some_and(|saved| match intent.setting {
                SubscriptionSetting::Interval => intent.value.parse::<u64>() == Ok(saved.interval),
                SubscriptionSetting::RuleResourceInterval => {
                    intent.value.parse::<u64>() == Ok(saved.rule_resources.interval_hours)
                }
                SubscriptionSetting::GithubMirror => {
                    intent.value.as_str() == saved.github_mirror.as_str()
                }
                _ => false,
            })
            || intent.setting == SubscriptionSetting::GithubMirror && !self.model.mirror_visible
        {
            return;
        }
        let Some((key, value)) = preference(intent.setting, &intent.value) else {
            self.failed = true;
            self.refresh(ui, owner, lang);
            return;
        };
        let (send, receive) = oneshot::channel();
        self.request = Some(receive);
        self.failed = false;
        let task_owner = owner.clone();
        let services = services.clone();
        executor.spawn(async move {
            let saved = patch_runtime_app_preference(&runtime(&task_owner), key, value)
                .await
                .success;
            if saved {
                services.on_config_changed();
            }
            let _ = send.send(saved);
        });
        self.refresh(ui, owner, lang);
    }

    fn clear(&mut self, ui: &Dashboard) {
        self.cursor = ConfigPublicationCursor::default();
        self.saved = None;
        self.language = None;
        self.model = SubscriptionSettingsModel::default();
        self.failed = false;
        ui.set_subscription_settings(self.model.clone());
    }
}

fn update_copy(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["settings"]["update"][key]
        .as_str()
        .unwrap_or_default()
}

fn mobile_update_copy(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["mobileSettings"]["update"][key]
        .as_str()
        .unwrap_or_default()
}

fn interval_choices(lang: Lang, saved: u64) -> (ModelRc<SharedString>, ModelRc<SharedString>, i32) {
    let mut intervals = INTERVALS.to_vec();
    if !intervals.contains(&saved) {
        intervals.push(saved);
    }
    let selected = intervals
        .iter()
        .position(|value| *value == saved)
        .unwrap_or_default() as i32;
    let options = model(intervals.iter().map(|hours| {
        match hours {
            0 => update_copy(lang, "intervalManualOnly").into(),
            72 | 168 => update_copy(lang, "intervalDays")
                .replace("{{n}}", &(hours / 24).to_string())
                .into(),
            _ => update_copy(lang, "intervalHours")
                .replace("{{n}}", &hours.to_string())
                .into(),
        }
    }));
    let values = model(intervals.iter().map(|hours| hours.to_string().into()));
    (options, values, selected)
}

fn model(items: impl Iterator<Item = SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.collect::<Vec<_>>()))
}

fn preference(setting: SubscriptionSetting, value: &str) -> Option<(&'static str, Value)> {
    let checked_interval = || {
        value
            .parse::<u64>()
            .ok()
            .filter(|hours| INTERVALS.contains(hours))
    };
    match setting {
        SubscriptionSetting::AutomaticUpdates => value
            .parse::<bool>()
            .ok()
            .map(|enabled| ("autoUpdateSubscriptionOnStart", enabled.into())),
        SubscriptionSetting::Interval => {
            checked_interval().map(|hours| ("subscriptionUpdateIntervalHours", hours.into()))
        }
        SubscriptionSetting::ProxyPolicy => POLICIES
            .contains(&value)
            .then(|| ("subscriptionProxyPolicy", value.into())),
        SubscriptionSetting::UserAgent => {
            let value = value.trim();
            reqwest::header::HeaderValue::from_str(value)
                .is_ok()
                .then(|| ("subscriptionUserAgent", value.into()))
        }
        SubscriptionSetting::AutomaticRuleResources => value
            .parse::<bool>()
            .ok()
            .map(|enabled| ("ruleResourceAutoUpdate", enabled.into())),
        SubscriptionSetting::RuleResourceInterval => {
            checked_interval().map(|hours| ("ruleResourceUpdateIntervalHours", hours.into()))
        }
        SubscriptionSetting::GithubMirror => Some(("ghProxyPrefix", value.trim().into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slint::Model;

    #[test]
    fn saved_settings_keep_actual_intervals_and_distinguish_startup_only() {
        let startup = SavedSettings::read(&json!({
            "autoUpdateSubscriptionOnStart": true,
            "subscriptionUpdateIntervalHours": 0,
            "subscriptionProxyPolicy": "proxy"
        }));
        assert_eq!(startup.interval, 0);
        assert_eq!(startup.automatic_interval, Some(0));
        assert_eq!(POLICIES[startup.proxy], "proxy");

        let off = SavedSettings::read(&json!({"subscriptionUpdateIntervalHours": 9}));
        assert_eq!(off.interval, 9);
        assert_eq!(off.automatic_interval, None);
        assert_eq!(POLICIES[off.proxy], "follow");
    }

    #[test]
    fn subscription_preferences_use_the_current_config_contract() {
        use SubscriptionSetting::*;
        assert_eq!(
            preference(AutomaticUpdates, "true"),
            Some(("autoUpdateSubscriptionOnStart", json!(true)))
        );
        assert_eq!(
            preference(Interval, "168"),
            Some(("subscriptionUpdateIntervalHours", json!(168)))
        );
        assert_eq!(preference(Interval, "2"), None);
        assert_eq!(
            preference(ProxyPolicy, "direct"),
            Some(("subscriptionProxyPolicy", json!("direct")))
        );
        assert_eq!(preference(ProxyPolicy, "unknown"), None);
        assert_eq!(
            preference(UserAgent, "  Polaris fixture  "),
            Some(("subscriptionUserAgent", json!("Polaris fixture")))
        );
        assert_eq!(
            preference(UserAgent, "  "),
            Some(("subscriptionUserAgent", json!("")))
        );
        assert_eq!(preference(UserAgent, "fixture\r\ninvalid"), None);
    }

    #[test]
    fn rule_resource_settings_preserve_independent_manual_period_and_legacy_default() {
        let defaults = SavedSettings::read(&json!({ "subscriptionUpdateIntervalHours": 24 }));
        assert_eq!(defaults.interval, 24);
        assert!(defaults.rule_resources.enabled);
        assert_eq!(defaults.rule_resources.interval_hours, 12);

        let manual = SavedSettings::read(&json!({
            "subscriptionUpdateIntervalHours": 72,
            "ruleResourceUpdateIntervalHours": 0,
        }));
        assert_eq!(manual.interval, 72);
        assert!(manual.rule_resources.enabled);
        assert_eq!(manual.rule_resources.interval_hours, 0);

        assert_eq!(
            preference(SubscriptionSetting::AutomaticRuleResources, "false"),
            Some(("ruleResourceAutoUpdate", json!(false)))
        );
        assert_eq!(
            preference(SubscriptionSetting::RuleResourceInterval, "0"),
            Some(("ruleResourceUpdateIntervalHours", json!(0)))
        );
        assert_eq!(
            preference(SubscriptionSetting::RuleResourceInterval, "-1"),
            None
        );
    }

    #[test]
    fn github_mirror_lands_in_the_existing_download_preference() {
        assert_eq!(
            preference(
                SubscriptionSetting::GithubMirror,
                "  https://cdn.example/  "
            ),
            Some(("ghProxyPrefix", json!("https://cdn.example/")))
        );
        assert_eq!(
            preference(SubscriptionSetting::GithubMirror, ""),
            Some(("ghProxyPrefix", json!("")))
        );
        let saved = SavedSettings::read(&json!({"ghProxyPrefix": GITHUB_MIRRORS[1]}));
        let model = saved.model(Lang::EnUS);
        assert!(model.mirror_visible);
        assert_eq!(model.mirror_selected, 2);
        assert_eq!(model.mirror_values.row_data(0).unwrap().as_str(), "");
        assert_eq!(
            model.mirror_values.row_data(2).unwrap().as_str(),
            GITHUB_MIRRORS[1]
        );
        assert_eq!(model.mirror_options.row_count(), GITHUB_MIRRORS.len() + 2);
    }
}
