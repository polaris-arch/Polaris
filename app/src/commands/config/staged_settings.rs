use super::{
    prepare_full_save_candidate, project_unlocked_ui_view, with_ui_view_privacy, AppRuntime,
    PreparedConfigEdit, StagedSaveOwner, StagedSettingsConflict, StagedSettingsDiscard,
    StagedSettingsError, StagedSettingsResolution, StagedSettingsSnapshot, Value,
};
use crate::runtime::{
    config::{
        RoutingPlacement, StagedRoutingChecks, StagedRoutingScope, StagedSettingsCommit,
        StagedSettingsField, StagedSettingsScope,
    },
    proxy::runtime_config::RuntimeApplyResult,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagedSettingsSave {
    SaveOnly,
    SafeHot,
}

pub(crate) enum StagedSettingsSaveReceipt {
    Empty,
    Conflict(StagedSettingsConflict),
    Saved {
        saved: StagedSaveOwner,
        runtime_apply: Option<Box<RuntimeApplyResult>>,
        cleanup_pending: bool,
    },
}

fn unlocked_epoch() -> Option<u64> {
    with_ui_view_privacy(|epoch, locked| (!locked).then_some(epoch)).flatten()
}

fn finish_draft_change(
    owner: &AppRuntime,
    expected_revision: u64,
    epoch: u64,
    mut receipt: StagedSettingsSnapshot,
) -> StagedSettingsSnapshot {
    if receipt.revision != expected_revision {
        owner.proxy().push_pending_changes();
        #[cfg(target_os = "android")]
        crate::android_ui::signal_host();
    }
    if unlocked_epoch() != Some(epoch) {
        receipt.clear_node_labels();
    }
    receipt
}

pub(crate) fn read_runtime_staged_settings(
    owner: &AppRuntime,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    project_unlocked_ui_view(|| owner.config().staged_settings_snapshot().map(Some))?
        .ok_or(StagedSettingsError::Blocked)
}

pub(crate) fn overlay_runtime_staged_settings(
    owner: &AppRuntime,
    saved: &mut Value,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    let (effective, receipt) = project_unlocked_ui_view(|| {
        let mut effective = saved.clone();
        owner
            .config()
            .overlay_staged_settings(&mut effective)
            .map(|receipt| Some((effective, receipt)))
    })?
    .ok_or(StagedSettingsError::Blocked)?;
    *saved = effective;
    Ok(receipt)
}

pub(crate) fn stage_runtime_network_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    stage_runtime_settings_edit(
        owner,
        edit,
        expected_stage_revision,
        expected_runtime,
        StagedSettingsScope::Network,
    )
}

pub(crate) fn stage_runtime_network_profiles_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    stage_runtime_settings_edit(
        owner,
        edit,
        expected_stage_revision,
        expected_runtime,
        StagedSettingsScope::NetworkProfiles,
    )
}

pub(crate) fn stage_runtime_server_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
    discard_additions: &[StagedSettingsField],
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    stage_with_runtime_owner(
        owner,
        edit,
        expected_stage_revision,
        expected_runtime,
        |admit| {
            owner.config().stage_server_edit(
                edit,
                expected_stage_revision,
                discard_additions,
                admit,
            )
        },
    )
}

pub(crate) fn check_runtime_staged_routing_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    scope: StagedRoutingScope,
    placement: RoutingPlacement<'_>,
) -> Result<u64, StagedSettingsError> {
    let epoch = unlocked_epoch().ok_or(StagedSettingsError::Blocked)?;
    owner
        .config()
        .accept_routing_settings_edit(edit, None, scope, placement, validate_routing, || {
            unlocked_epoch() == Some(epoch)
        })
        .map(|snapshot| snapshot.revision)
}

pub(crate) fn stage_runtime_routing_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
    scope: StagedRoutingScope,
    placement: RoutingPlacement<'_>,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    stage_with_runtime_owner(
        owner,
        edit,
        expected_stage_revision,
        expected_runtime,
        |admit| {
            owner.config().accept_routing_settings_edit(
                edit,
                Some(expected_stage_revision),
                scope,
                placement,
                validate_routing,
                admit,
            )
        },
    )
}

pub(crate) async fn revise_runtime_staged_rule(
    owner: &AppRuntime,
    plane: &str,
    saved: (&Value, u64),
    expected: u64,
    shown: &Value,
    value: &Value,
) -> Result<StagedSettingsSnapshot, &'static str> {
    let epoch = unlocked_epoch().ok_or("CONFIG_WRITE_PENDING")?;
    let scope = match plane {
        "route" => StagedRoutingScope::TrafficRules,
        "dns" => StagedRoutingScope::DnsRules,
        _ => return Err("RULE_INVALID"),
    };
    if value != shown {
        crate::commands::rules::admit_runtime_rule_save(owner, plane, value, Some(shown)).await?;
    }
    let receipt = owner
        .config()
        .revise_staged_rule(
            saved,
            expected,
            scope,
            value,
            |previous, effective, checks| {
                validate_routing(previous, effective, checks)
                    && polaris_store::validate::validate_for_save(effective).is_ok()
            },
            || unlocked_epoch() == Some(epoch),
        )
        .map_err(|error| match error {
            StagedSettingsError::Conflict => "RULE_CONFLICT",
            StagedSettingsError::Blocked => "CONFIG_WRITE_PENDING",
            _ => "CONFIG_WRITE_FAILED",
        })?;
    Ok(finish_draft_change(owner, expected, epoch, receipt))
}

fn validate_routing(previous: &Value, effective: &Value, checks: StagedRoutingChecks<'_>) -> bool {
    use crate::commands::rules::{
        validate_runtime_staged_resource_delete, validate_runtime_staged_rule_profile,
    };
    if !checks
        .rules
        .iter()
        .all(|rule| validate_runtime_staged_rule_profile(effective, rule))
    {
        return false;
    }
    if checks.dns_resources_changed
        && polaris_store::validate::validate_for_save(effective).is_err()
    {
        return false;
    }
    if checks.resource_removals.is_empty() {
        return true;
    }
    let mut review = effective.clone();
    review["ruleResources"] = previous["ruleResources"].clone();
    checks
        .resource_removals
        .into_iter()
        .all(|(id, force)| validate_runtime_staged_resource_delete(&review, id, force))
}

pub(crate) fn stage_runtime_settings_edit(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
    scope: StagedSettingsScope,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    stage_with_runtime_owner(
        owner,
        edit,
        expected_stage_revision,
        expected_runtime,
        |admit| {
            owner
                .config()
                .stage_settings_edit(edit, expected_stage_revision, scope, admit)
        },
    )
}

fn stage_with_runtime_owner(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    expected_stage_revision: u64,
    expected_runtime: StagedSaveOwner,
    write: impl FnOnce(&dyn Fn() -> bool) -> Result<StagedSettingsSnapshot, StagedSettingsError>,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    let epoch = unlocked_epoch().ok_or(StagedSettingsError::Blocked)?;
    let runtime_matches = || {
        let current = StagedSaveOwner::capture(owner.proxy(), edit.revision);
        current.generation == expected_runtime.generation
            && current.intent == expected_runtime.intent
            && current.revision == expected_runtime.revision
    };
    if !runtime_matches() {
        return Err(StagedSettingsError::Conflict);
    }
    let receipt = write(&|| unlocked_epoch() == Some(epoch) && runtime_matches())?;
    Ok(finish_draft_change(
        owner,
        expected_stage_revision,
        epoch,
        receipt,
    ))
}

pub(crate) fn discard_runtime_staged_settings(
    owner: &AppRuntime,
    revision: u64,
    discard: StagedSettingsDiscard,
) -> Result<StagedSettingsSnapshot, StagedSettingsError> {
    let epoch = unlocked_epoch().ok_or(StagedSettingsError::Blocked)?;
    let receipt = owner
        .config()
        .discard_staged_settings(revision, discard, || unlocked_epoch() == Some(epoch))?;
    Ok(finish_draft_change(owner, revision, epoch, receipt))
}

pub(crate) async fn save_runtime_staged_settings(
    owner: &AppRuntime,
    draft_revision: u64,
    mode: StagedSettingsSave,
    resolution: Option<StagedSettingsResolution>,
) -> Result<StagedSettingsSaveReceipt, StagedSettingsError> {
    let epoch = unlocked_epoch().ok_or(StagedSettingsError::Blocked)?;
    let proxy = &owner.proxy;
    let serial = proxy
        .lock_config_write()
        .await
        .ok_or(StagedSettingsError::Blocked)?;
    let expected = StagedSaveOwner::capture(proxy, owner.config().saved_revision());
    let commit = owner.config().commit_staged_settings(
        draft_revision,
        resolution,
        |previous, candidate| {
            super::log_invalidated_validators(prepare_full_save_candidate(previous, candidate));
        },
        |saved, deleted, fallback| {
            crate::commands::server::validate_delete_targets(saved, deleted, fallback).is_ok()
        },
        validate_routing,
        || {
            let current = StagedSaveOwner::capture(proxy, expected.revision);
            unlocked_epoch() == Some(epoch)
                && !proxy.core_lifecycle_busy()
                && current.generation == expected.generation
                && current.intent == expected.intent
        },
    )?;
    drop(serial);
    match commit {
        StagedSettingsCommit::Empty => Ok(StagedSettingsSaveReceipt::Empty),
        StagedSettingsCommit::Conflict(conflict) if unlocked_epoch() == Some(epoch) => {
            Ok(StagedSettingsSaveReceipt::Conflict(conflict))
        }
        StagedSettingsCommit::Conflict(_) => Err(StagedSettingsError::Blocked),
        StagedSettingsCommit::Saved {
            revision,
            written,
            cleanup_pending,
        } => {
            if let Some((previous, next)) = &written {
                super::invalidate_unlock_on_exit_change(
                    proxy,
                    previous["selectedServerId"].as_str(),
                    next["selectedServerId"].as_str(),
                );
                if previous["logLevel"] != next["logLevel"] {
                    proxy
                        .project_latest_saved_config(|current| {
                            if let Some(level) = current["logLevel"].as_str() {
                                crate::logging::set_level(level);
                            }
                        })
                        .await;
                }
                let field = "ruleResources";
                let retained: std::collections::HashSet<_> = next[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["id"].as_str())
                    .collect();
                for id in previous[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["id"].as_str())
                {
                    if !retained.contains(id) {
                        crate::commands::rules::cancel_rule_resource_refresh(id);
                    }
                }
            }
            let saved = StagedSaveOwner {
                revision,
                ..expected
            };
            let runtime_apply = if let Some((previous, next)) = written.filter(|_| {
                mode == StagedSettingsSave::SafeHot
                    && !cleanup_pending
                    && !owner.config().has_staged_pending()
                    && unlocked_epoch() == Some(epoch)
            }) {
                Box::pin(proxy.apply_staged_save_if_current(previous, next, saved, false, |_| {}))
                    .await
            } else {
                None
            };
            proxy.push_pending_changes();
            Ok(StagedSettingsSaveReceipt::Saved {
                saved,
                runtime_apply: runtime_apply.map(Box::new),
                cleanup_pending,
            })
        }
    }
}
