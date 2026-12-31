//! Match the visible routing draft to the existing Core canary observations.

use std::collections::{BTreeSet, HashMap};

use futures::FutureExt as _;
use polaris_config_engine::{
    builder::network_env::ResolvedProbe,
    user_config::network_profile::{is_valid_wifi_ssid, NetworkProfile},
};
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, DnsWorkspace, PageData, RoutingSceneStatus, RoutingSceneStatuses,
    RoutingSection,
};
use serde_json::Value;
use slint::{Model, ModelExt, ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, task::JoinHandle};

use crate::{
    commands::rules::{configured_rules_in_order, read_runtime_network_profiles},
    i18n::{runtime_lang, Lang},
    slint_host::{locale_catalog, view::Owner},
};

#[cfg(target_os = "android")]
use {
    crate::commands::rules::{
        open_scene_wifi_settings, scene_wifi_permission, SceneWifiPermission, WifiChoices,
    },
    polaris_slint_desktop_surface::{RoutingSceneWifiPermission, RoutingWifiAction},
};

#[derive(Clone, Copy, Eq, PartialEq)]
struct Stamp {
    saved: u64,
    staged: u64,
    generation: u64,
    matches: u64,
    language: Lang,
    #[cfg(target_os = "android")]
    wifi_resume: i32,
}

impl Stamp {
    fn same_source(self, next: Self) -> bool {
        Self {
            matches: next.matches,
            ..self
        } == next
    }
}

#[cfg(target_os = "android")]
enum WifiActionReply {
    Permission(SceneWifiPermission),
    Settings(Result<(), &'static str>),
}

#[derive(Default)]
pub(in crate::slint_host) struct SceneStatusView {
    stamp: Option<Stamp>,
    pending: Option<JoinHandle<(Value, Vec<ResolvedProbe>)>>,
    #[cfg(target_os = "android")]
    wifi_action: Option<JoinHandle<WifiActionReply>>,
    #[cfg(target_os = "android")]
    wifi_notice: Option<SceneWifiPermission>,
    #[cfg(target_os = "android")]
    wifi_error: &'static str,
}

impl SceneStatusView {
    pub(in crate::slint_host) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        match_revision: impl Fn() -> u64,
        visible: bool,
    ) {
        #[cfg(target_os = "android")]
        self.finish_wifi_action(ui);
        let section = ui.get_routing_section();
        let active = visible
            && ui.get_page() == ApplicationPage::Routing
            && !ui.get_routing_entity_draft().open
            && (matches!(section, RoutingSection::Traffic | RoutingSection::Networks)
                || section == RoutingSection::Dns
                    && ui.get_routing_dns_workspace() == DnsWorkspace::Rules);
        let next = active.then(|| ui.get_routing_pages()).and_then(|pages| {
            Some(Stamp {
                saved: pages.saved_revision.parse().ok()?,
                staged: pages.staged_revision.parse().ok()?,
                generation: owner.proxy().core_generation(),
                matches: match_revision(),
                language: runtime_lang(Some(owner)),
                #[cfg(target_os = "android")]
                wifi_resume: ui.get_routing_scene_wifi_resume(),
            })
        });
        if self.stamp != next {
            #[cfg(target_os = "android")]
            {
                let permission_source =
                    |stamp: Stamp| (stamp.saved, stamp.wifi_resume, stamp.language);
                if self.stamp.map(permission_source) != next.map(permission_source) {
                    ui.set_routing_scene_wifi_permission(Default::default());
                }
            }
            let previous = self.stamp.take();
            if let Some(pending) = self.pending.take() {
                pending.abort();
            }
            let Some(stamp) = next else {
                ui.set_routing_scene_statuses(Default::default());
                return;
            };
            let Some((saved, revision)) = owner.config().published_config() else {
                return;
            };
            let Ok((draft, staged)) = super::effective_routing_snapshot(owner, &saved) else {
                return;
            };
            if revision != stamp.saved || staged != stamp.staged {
                return;
            }
            self.stamp = Some(stamp);
            let display = draft.unwrap_or(saved);
            let needs_probe = display["networkProfiles"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["enabled"] != false
                        && row["match"]["ssids"]
                            .as_array()
                            .is_some_and(|values| !values.is_empty())
                })
            });
            // A new observation for the same source can replace the old one
            // directly. Do not briefly publish "unknown" between observations.
            if !needs_probe || !previous.is_some_and(|prior| prior.same_source(stamp)) {
                publish(ui, stamp, &display, &[]);
            }
            if needs_probe {
                let owner = owner.clone();
                self.pending = Some(executor.spawn(async move {
                    // The runtime compares both profile ID and the exact SSID set.
                    let probes = read_runtime_network_profiles(&owner, &display)
                        .await
                        .unwrap_or_default();
                    (display, probes)
                }));
            }
        }
        let Some(stamp) = self.stamp else { return };
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        if let Some(result) = pending.now_or_never() {
            self.pending = None;
            if let Ok((display, probes)) = result {
                if owner.config().saved_revision() == stamp.saved
                    && owner.proxy().core_generation() == stamp.generation
                    && match_revision() == stamp.matches
                {
                    publish(ui, stamp, &display, &probes);
                    #[cfg(target_os = "android")]
                    self.observe_wifi_permission(ui, stamp, &probes);
                }
            }
        }
    }

    #[cfg(target_os = "android")]
    pub(in crate::slint_host) fn request_wifi(
        &mut self,
        ui: &Dashboard,
        executor: &Handle,
        action: RoutingWifiAction,
    ) {
        let Some(stamp) = self.stamp else { return };
        let model = ui.get_routing_scene_wifi_permission();
        if !ui.get_routing_scene_wifi_notice_visible()
            || self.wifi_action.is_some()
            || action == RoutingWifiAction::Settings && model.settings_label.is_empty()
        {
            return;
        }
        let task = match action {
            RoutingWifiAction::Permission => executor.spawn(async {
                WifiActionReply::Permission(
                    scene_wifi_permission(&WifiChoices::default(), true).await,
                )
            }),
            RoutingWifiAction::Settings => executor
                .spawn(async { WifiActionReply::Settings(open_scene_wifi_settings().await) }),
            RoutingWifiAction::Read => return,
        };
        self.wifi_error = "";
        self.wifi_action = Some(task);
        self.publish_wifi_permission(ui, stamp);
    }

    #[cfg(target_os = "android")]
    fn finish_wifi_action(&mut self, ui: &Dashboard) {
        let Some(result) = self
            .wifi_action
            .as_mut()
            .and_then(|task| task.now_or_never())
        else {
            return;
        };
        self.wifi_action = None;
        match result {
            Ok(WifiActionReply::Permission(permission)) if !permission.may_request => {
                self.wifi_notice = None;
                ui.set_routing_scene_wifi_permission(Default::default());
                self.stamp = None; // Re-read the match now that Android grants Wi-Fi access.
            }
            Ok(WifiActionReply::Permission(permission)) => self.wifi_notice = Some(permission),
            Ok(WifiActionReply::Settings(Err(key))) => self.wifi_error = key,
            _ => {}
        }
        if let Some(stamp) = self.stamp.filter(|stamp| {
            ui.get_routing_scene_wifi_permission().saved_revision == stamp.saved.to_string()
        }) {
            self.publish_wifi_permission(ui, stamp);
        }
    }

    #[cfg(target_os = "android")]
    fn observe_wifi_permission(&mut self, ui: &Dashboard, stamp: Stamp, probes: &[ResolvedProbe]) {
        if wifi_permission_denied(probes) {
            self.wifi_notice.get_or_insert(SceneWifiPermission {
                message: "wifiPermissionHint",
                may_request: true,
                ..Default::default()
            });
        } else {
            self.wifi_notice = None;
            self.wifi_error = "";
        }
        self.publish_wifi_permission(ui, stamp);
    }

    #[cfg(target_os = "android")]
    fn publish_wifi_permission(&self, ui: &Dashboard, stamp: Stamp) {
        let labels = &locale_catalog(stamp.language)["rules"]["networkProfile"];
        let model = self.wifi_notice.as_ref().map_or_else(
            RoutingSceneWifiPermission::default,
            |permission| RoutingSceneWifiPermission {
                saved_revision: stamp.saved.to_string().into(),
                message: text(labels, permission.message).into(),
                error: text(labels, self.wifi_error).into(),
                permission_label: text(labels, "wifiPermission").into(),
                settings_label: text(labels, permission.settings_label).into(),
                busy: self.wifi_action.is_some(),
            },
        );
        ui.set_routing_scene_wifi_permission(model);
    }
}

impl Drop for SceneStatusView {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.abort();
        }
        #[cfg(target_os = "android")]
        if let Some(pending) = self.wifi_action.take() {
            pending.abort();
        }
    }
}

fn publish(ui: &Dashboard, stamp: Stamp, display: &Value, probes: &[ResolvedProbe]) {
    let pages = ui.get_routing_pages();
    let revision = stamp.saved.to_string();
    if pages.saved_revision.as_str() != revision
        || pages.staged_revision != stamp.staged.to_string()
    {
        return;
    }
    let profiles = scene_profiles(display);
    let by_id: HashMap<_, _> = profiles
        .iter()
        .map(|profile| (profile.id.as_str(), profile))
        .collect();
    let probes: HashMap<_, _> = probes
        .iter()
        .map(|probe| (probe.profile_id.as_str(), probe))
        .collect();
    let localized = &locale_catalog(stamp.language)["rules"]["networkProfile"];
    let scene = |id: &str| {
        by_id.get(id).map(|profile| {
            let probe = probes.get(id).copied();
            let (key, matched) = match_label(profile, probe);
            (*profile, text(localized, key), matched)
        })
    };

    let networks = pages.networks.rows.iter().map(|row| {
        let Some((profile, label, matched)) = scene(row.id.as_str()) else {
            return RoutingSceneStatus::default();
        };
        let warning = overlap_warning(
            &profile.id,
            profile.enabled,
            profile.criteria.ssids.iter().map(String::as_str),
            &profiles,
            text(localized, "wifiOverlap"),
        );
        RoutingSceneStatus {
            id: row.id,
            label: label.into(),
            warning: warning.into(),
            matched,
        }
    });
    let rules = |page: PageData, plane: &str| {
        let profiles: HashMap<_, _> = configured_rules_in_order(display, plane)
            .into_iter()
            .flatten()
            .filter_map(|rule| Some((rule["id"].as_str()?, rule["networkProfileId"].as_str()?)))
            .collect();
        model(page.rows.iter().map(|row| {
            let Some(id) = profiles.get(row.id.as_str()) else {
                return RoutingSceneStatus::default();
            };
            let Some((profile, status, matched)) = scene(id) else {
                return RoutingSceneStatus {
                    id: row.id,
                    label: text(localized, "badgeMissing").into(),
                    warning: text(localized, "badgeMissingTip").into(),
                    ..Default::default()
                };
            };
            let badge = text(localized, "badge").replace("{{name}}", &profile.name);
            RoutingSceneStatus {
                id: row.id,
                label: if status.is_empty() {
                    badge
                } else {
                    format!("{badge} · {status}")
                }
                .into(),
                warning: if profile.enabled {
                    ""
                } else {
                    text(localized, "badgeDisabledTip")
                }
                .into(),
                matched,
            }
        }))
    };
    ui.set_routing_scene_statuses(RoutingSceneStatuses {
        saved_revision: revision.into(),
        networks: model(networks),
        traffic: rules(pages.traffic, "route"),
        dns: rules(pages.dns, "dns"),
    });
}

#[cfg(any(target_os = "android", test))]
fn wifi_permission_denied(probes: &[ResolvedProbe]) -> bool {
    probes
        .iter()
        .any(|probe| probe.available && probe.wifi_permission_granted == Some(false))
}

fn text<'a>(labels: &'a Value, key: &str) -> &'a str {
    labels[key].as_str().unwrap_or_default()
}

pub(super) fn bind_editor_overlap(ui: &Dashboard, display: &Value, lang: Lang) {
    let profiles = scene_profiles(display);
    let labels = &locale_catalog(lang)["rules"]["networkProfile"];
    ui.on_routing_scene_overlap(move |id, enabled, ssids| {
        ssids.model_tracker().track_row_count_changes();
        let names: Vec<_> = (0..ssids.row_count())
            .filter_map(|row| ssids.row_data_tracked(row))
            .collect();
        overlap_warning(
            &id,
            enabled,
            names.iter().map(SharedString::as_str),
            &profiles,
            text(labels, "wifiOverlap"),
        )
        .into()
    });
}

fn scene_profiles(config: &Value) -> Vec<NetworkProfile> {
    config["networkProfiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect()
}

fn model(rows: impl Iterator<Item = RoutingSceneStatus>) -> ModelRc<RoutingSceneStatus> {
    ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
}

fn match_label(profile: &NetworkProfile, probe: Option<&ResolvedProbe>) -> (&'static str, bool) {
    if !profile.enabled {
        return ("", false);
    }
    if !profile
        .criteria
        .ssids
        .iter()
        .any(|name| is_valid_wifi_ssid(name))
    {
        return ("ssidMissing", false);
    }
    if probe.is_some_and(|probe| !probe.available) {
        return ("reasonProfileInvalid", false);
    }
    match probe.and_then(|probe| probe.matched) {
        Some(true) => ("matchIn", true),
        Some(false) => ("matchOut", false),
        None => ("matchUnknown", false),
    }
}

fn overlap_warning<'a>(
    id: &str,
    enabled: bool,
    ssids: impl Iterator<Item = &'a str>,
    profiles: &'a [NetworkProfile],
    template: &str,
) -> String {
    if !enabled {
        return String::new();
    }
    let mut seen = BTreeSet::new();
    ssids
        .filter(|name| is_valid_wifi_ssid(name) && seen.insert(*name))
        .filter_map(|name| {
            let shared: Vec<_> = profiles
                .iter()
                .filter(|other| {
                    other.enabled
                        && other.id != id
                        && other.criteria.ssids.iter().any(|ssid| ssid == name)
                })
                .map(|other| other.name.as_str())
                .collect();
            (!shared.is_empty()).then(|| {
                let shared = format!("\u{2068}{}\u{2069}", shared.join(" · "));
                template
                    .split("{{ssid}}")
                    .map(|part| part.replace("{{profiles}}", &shared))
                    .collect::<Vec<_>>()
                    .join(&format!("\u{2068}{name}\u{2069}"))
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_config_engine::builder::network_env::resolved_probe;
    use serde_json::json;

    fn profile(id: &str, enabled: bool, names: &[&str]) -> NetworkProfile {
        serde_json::from_value(json!({
            "id": id, "name": id, "enabled": enabled, "match": { "ssids": names }
        }))
        .unwrap()
    }

    #[test]
    fn only_a_new_observation_keeps_the_previous_badge_until_readback() {
        let original = Stamp {
            saved: 1,
            staged: 3,
            generation: 4,
            matches: 10,
            language: Lang::EnUS,
            #[cfg(target_os = "android")]
            wifi_resume: 0,
        };
        let next = Stamp {
            matches: 11,
            ..original
        };
        assert!(original.same_source(next));
        assert!(!original.same_source(Stamp { staged: 4, ..next }));
        assert!(!original.same_source(Stamp { saved: 2, ..next }));
        assert!(!original.same_source(Stamp {
            generation: 5,
            ..next
        }));
    }

    #[test]
    fn scene_runtime_label_requires_the_matching_readback() {
        let scene = profile("office", true, &["Office"]);
        assert_eq!(match_label(&scene, None), ("matchUnknown", false));
        let mut probe = resolved_probe(&scene);
        probe.matched = Some(true);
        assert_eq!(match_label(&scene, Some(&probe)), ("matchIn", true));
        probe.matched = Some(false);
        assert_eq!(match_label(&scene, Some(&probe)), ("matchOut", false));
        probe.set_wifi_permission(Some(false));
        assert_eq!(match_label(&scene, Some(&probe)), ("matchUnknown", false));
        assert!(wifi_permission_denied(&[probe.clone()]));
        let off = profile("off", false, &["Office"]);
        assert_eq!(match_label(&off, Some(&probe)), ("", false));
        let mut inactive = resolved_probe(&off);
        inactive.set_wifi_permission(Some(false));
        assert!(!wifi_permission_denied(&[inactive, resolved_probe(&scene)]));
    }

    #[test]
    fn overlaps_are_case_sensitive_and_keep_each_enabled_scene_once() {
        let others = [
            profile("one", true, &["Lab"]),
            profile("two", true, &["Lab", "Lab"]),
            profile("three", true, &["lab"]),
            profile("four", false, &[" Lab "]),
        ];
        let draft = "Lab\nLab\nlab\n Lab ";
        let warning = |enabled, ssids: &str| {
            overlap_warning(
                "one",
                enabled,
                ssids.lines(),
                &others,
                "{{ssid}}: {{profiles}}",
            )
        };
        assert_eq!(
            warning(true, draft),
            "\u{2068}Lab\u{2069}: \u{2068}two\u{2069}\n\u{2068}lab\u{2069}: \u{2068}three\u{2069}"
        );
        assert_eq!(warning(true, "LAB"), "");
        assert_eq!(warning(false, draft), "");
    }
}
