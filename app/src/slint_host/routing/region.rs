//! Region routing preferences use the same applied/saved/draft boundary as rules.
use polaris_config_engine::user_config::{
    proxy_mode::ProxyMode, region_routing::ALL_REGIONS, RegionRoutingConfig,
};
use polaris_slint_desktop_surface::{
    pages::RoutingEntityEdit, Dashboard, RegionRoutingModel, RoutingEntityKind, TrafficModeModel,
};
use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};

use crate::{
    commands::config::{
        config_version, discard_runtime_staged_settings, overlay_runtime_staged_settings,
        stage_runtime_settings_edit,
    },
    i18n::{runtime_lang, Lang},
    runtime::{
        config::{Decision, StagedSettingsDiscard, StagedSettingsScope},
        proxy::runtime_config::StagedSaveOwner,
        AppRuntime,
    },
    slint_host::{locale_catalog, words},
};

use super::{apply_editor_write, staged_write_error, EditorStage, WriteReceipt, WriteResult};

pub(super) const PATH: &str = "regionRouting";
pub(super) const MODE_PATH: &str = "proxyMode";
const CONFLICT: &str = "RULE_CONFLICT";
const INVALID: &str = "RULE_INVALID";

fn current(config: &Value) -> Result<RegionRoutingConfig, &'static str> {
    let value = &config[PATH];
    if value.is_null() {
        return Ok(RegionRoutingConfig::default());
    }
    serde_json::from_value(value.clone()).map_err(|_| INVALID)
}

pub(super) fn publish(ui: &Dashboard, config: &Value, owner: &AppRuntime) {
    let lang = runtime_lang(Some(owner));
    let Ok(region) = current(config) else {
        ui.set_region_routing(RegionRoutingModel::default());
        return;
    };
    let rules = &locale_catalog(lang)["rules"];
    let t = |key: &str| SharedString::from(words(lang, "rules", key));
    ui.set_region_routing(RegionRoutingModel {
        available: true,
        enabled: region.enabled,
        reverse: region.reverse,
        region: region.region.into(),
        title: t("regionRouting"),
        location_label: t("yourRegion"),
        reverse_label: t("backHome"),
        explanation: t(if region.reverse {
            "regionRoutingSubReverse"
        } else {
            "regionRoutingSub"
        }),
        reverse_explanation: t("backHomeTip"),
        priority: ModelRc::new(VecModel::from(
            [
                "chainCustom",
                "chainApp",
                "chainMesh",
                "chainLan",
                "chainSmart",
                "chainDefault",
            ]
            .map(t)
            .to_vec(),
        )),
        priority_description: t("routingPriority"),
        close_label: words(lang, "common", "close").into(),
        title_help: words(lang, "common", "viewDetails")
            .replace("{{title}}", t("regionRouting").as_str())
            .into(),
        reverse_help: words(lang, "common", "viewDetails")
            .replace("{{title}}", t("backHome").as_str())
            .into(),
        choices: ModelRc::new(VecModel::from(
            ALL_REGIONS
                .iter()
                .map(|id| SharedString::from(*id))
                .collect::<Vec<_>>(),
        )),
        choice_labels: ModelRc::new(VecModel::from(
            ALL_REGIONS
                .iter()
                .map(|id| SharedString::from(rules["region"][*id].as_str().unwrap_or(id)))
                .collect::<Vec<_>>(),
        )),
    });
}

fn current_mode(config: &Value) -> Result<ProxyMode, &'static str> {
    match config.get(MODE_PATH) {
        None | Some(Value::Null) => Ok(ProxyMode::default()),
        Some(mode) => serde_json::from_value(mode.clone()).map_err(|_| INVALID),
    }
}

pub(in crate::slint_host) fn applied_feedback(
    lang: Lang,
    running: &Value,
    field: &str,
    value: &str,
) -> Option<String> {
    let region = current(running).ok()?;
    if !region.enabled || current_mode(running).ok()? != ProxyMode::Smart {
        return None;
    }
    let reverse_value = if region.reverse { "true" } else { "false" };
    match field {
        "region" if value == region.region => {
            let label = locale_catalog(lang)["rules"]["region"][value].as_str()?;
            let template = if region.reverse {
                words(lang, "home", "stagedRegionProxy")
            } else {
                words(lang, "rules", "regionPicked")
            };
            Some(template.replace("{{region}}", label))
        }
        "reverse" if value == reverse_value => {
            let key = if region.reverse {
                "reverseOn"
            } else {
                "reverseOff"
            };
            Some(words(lang, "rules", key).into())
        }
        _ => None,
    }
}

pub(super) fn publish_mode(
    ui: &Dashboard,
    config: &Value,
    owner: &AppRuntime,
    revision: &str,
    version: &str,
    stage: &str,
) {
    let Ok(mode) = current_mode(config) else {
        ui.set_traffic_mode(TrafficModeModel::default());
        return;
    };
    let lang = runtime_lang(Some(owner));
    let home = |key: &str| SharedString::from(words(lang, "home", key));
    let reversed = current(config).is_ok_and(|region| region.enabled && region.reverse);
    ui.set_traffic_mode(TrafficModeModel {
        available: true,
        mode: mode.as_str().into(),
        title: home("routingStrategy"),
        reverse_badge: if reversed {
            home("reverseRoutingBadge")
        } else {
            SharedString::default()
        },
        reverse_description: home("reverseRoutingTip"),
        labels: ModelRc::new(VecModel::from(vec![
            home("routingSmart"),
            home("routingGlobal"),
            home("routingDirect"),
        ])),
        rule_notice: words(lang, "rules", "modeWarn").into(),
        app_notice: words(lang, "appPolicy", "modeWarn").into(),
        mode_note: words(lang, "rules", "modeNote").into(),
        smart_label: words(lang, "rules", "backToSmart").into(),
        saved_revision: revision.into(),
        saved_version: version.into(),
        staged_revision: stage.into(),
    });
}

fn next_region(
    mut region: RegionRoutingConfig,
    field: &str,
    value: &str,
) -> Result<RegionRoutingConfig, &'static str> {
    match (field, value) {
        ("enabled", "true" | "false") => region.enabled = value == "true",
        ("reverse", "true" | "false") if region.enabled => region.reverse = value == "true",
        ("region", id) if region.enabled && ALL_REGIONS.contains(&id) => region.region = id.into(),
        _ => return Err(INVALID),
    }
    Ok(region)
}

pub(super) async fn save(owner: &AppRuntime, edit: RoutingEntityEdit) -> WriteResult {
    let field = |name: &str| {
        edit.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let expected_stage = field("stagedRevision")
        .and_then(|revision| revision.parse::<u64>().ok())
        .ok_or(CONFLICT)?;
    let (saved, revision) = owner.config().published_config().ok_or(CONFLICT)?;
    if revision != edit.identity.saved_revision
        || config_version(&saved) != edit.identity.saved_version
    {
        return Err(CONFLICT);
    }
    let mut effective = saved.clone();
    let staged =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    if expected_stage != staged.revision {
        return Err(CONFLICT);
    }
    let value = field("value").ok_or(INVALID)?;
    let (scope, path, value, unchanged, equals_saved) = match edit.identity.kind {
        RoutingEntityKind::RegionRouting => {
            let active = current(&effective)?;
            let next = next_region(active.clone(), &edit.identity.id, value)?;
            let unchanged = next == active;
            let equals_saved = next == current(&saved)?;
            (
                StagedSettingsScope::RegionRouting,
                PATH,
                serde_json::to_value(next),
                unchanged,
                equals_saved,
            )
        }
        RoutingEntityKind::TrafficMode if edit.identity.id == MODE_PATH => {
            let mode: ProxyMode =
                serde_json::from_value(Value::String(value.to_owned())).map_err(|_| INVALID)?;
            let unchanged = mode == current_mode(&effective)?;
            let equals_saved = mode == current_mode(&saved)?;
            (
                StagedSettingsScope::TrafficMode,
                MODE_PATH,
                serde_json::to_value(mode),
                unchanged,
                equals_saved,
            )
        }
        _ => return Err(INVALID),
    };
    if unchanged {
        return Ok(WriteReceipt::Runtime(None));
    }
    let draft = staged.fields.into_iter().find(|field| field.path() == path);
    if equals_saved {
        if let Some(draft) = draft {
            discard_runtime_staged_settings(
                owner,
                expected_stage,
                StagedSettingsDiscard::Field(draft),
            )
            .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Reverted);
        }
        return Ok(WriteReceipt::Runtime(None));
    }
    let value = value.map_err(|_| INVALID)?;
    let (result, prepared) = owner
        .config()
        .prepare_config_edit(|candidate| {
            if owner.config().saved_revision() != revision || &saved != candidate {
                return Decision::Skip(Err(CONFLICT));
            }
            candidate[path] = value;
            Decision::Write(Ok(()))
        })
        .map_err(|_| "CONFIG_WRITE_FAILED")?;
    result?;
    let prepared = prepared.ok_or(CONFLICT)?;
    if draft.is_some() {
        let runtime_owner = StagedSaveOwner::capture(owner.proxy(), revision);
        stage_runtime_settings_edit(owner, &prepared, expected_stage, runtime_owner, scope)
            .map_err(staged_write_error)?;
        return Ok(WriteReceipt::Staged);
    }
    apply_editor_write(
        owner,
        &prepared,
        EditorStage::Settings(scope, expected_stage),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_mode_is_independent_of_takeover_mode() {
        use serde_json::json;
        assert_eq!(
            current_mode(&json!({"proxyModeType":"tun"})),
            Ok(ProxyMode::Smart)
        );
        assert_eq!(
            current_mode(&json!({"proxyModeType":"manual","proxyMode":"global"})),
            Ok(ProxyMode::Global)
        );
        assert_eq!(
            current_mode(&json!({"proxyModeType":"systemProxy","proxyMode":"direct"})),
            Ok(ProxyMode::Direct)
        );
        assert_eq!(current_mode(&json!({"proxyMode":"unknown"})), Err(INVALID));
    }

    #[test]
    fn turning_region_routing_off_keeps_the_selected_country_and_direction() {
        use serde_json::json;
        let initial = RegionRoutingConfig {
            enabled: true,
            region: "ir".into(),
            reverse: true,
        };
        let off = next_region(initial.clone(), "enabled", "false").unwrap();
        assert!(applied_feedback(
            Lang::EnUS,
            &json!({"regionRouting": &off}),
            "reverse",
            "true",
        )
        .is_none());
        assert_eq!(off.region, "ir");
        assert!(off.reverse);
        assert!(next_region(off.clone(), "reverse", "false").is_err());
        assert!(next_region(off.clone(), "region", "ru").is_err());
        assert_eq!(next_region(off, "enabled", "true").unwrap(), initial);
        let running = json!({"regionRouting": &initial});
        assert_eq!(
            applied_feedback(Lang::EnUS, &running, "region", "ir").as_deref(),
            Some("Region routing · Iran via proxy")
        );
        assert_eq!(
            applied_feedback(Lang::EnUS, &running, "reverse", "true").as_deref(),
            Some("Reverse on · local via proxy, overseas direct")
        );
        assert!(applied_feedback(Lang::EnUS, &running, "reverse", "false").is_none());
        assert!(applied_feedback(
            Lang::EnUS,
            &json!({"regionRouting": &initial, "proxyMode": "global"}),
            "region",
            "ir",
        )
        .is_none());
        assert!(next_region(initial, "region", "us").is_err());
    }
}
