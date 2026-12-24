use super::{
    overlay_runtime_staged_settings, read_runtime_staged_settings, stage_runtime_network_edit,
    AppRuntime, Decision, HotConfigEditOutcome, StagedSaveOwner, StagedSettingsError, Value,
};

pub(crate) const CORE_LOG_LEVELS: [&str; 5] = ["debug", "info", "warn", "error", "fatal"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoreLogStamp {
    generation: u64,
    saved_revision: u64,
    stage_revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoreLogSettings {
    pub(crate) level: Option<usize>,
    pub(crate) level_staged: bool,
    pub(crate) disabled: bool,
    pub(crate) stamp: CoreLogStamp,
    pub(crate) editable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoreLogSave {
    Saved,
    DurabilityPending,
    ApplyPending,
    Staged,
    Unchanged,
}

impl CoreLogStamp {
    pub(crate) fn current(owner: &AppRuntime) -> Option<Self> {
        Some(Self {
            generation: owner.proxy().core_generation(),
            saved_revision: owner.config().saved_revision(),
            stage_revision: owner.config().staged_settings_revision()?,
        })
    }
}

pub(crate) fn read_core_log_settings(owner: &AppRuntime) -> Option<CoreLogSettings> {
    let config = owner.config();
    let (mut saved, saved_revision) = config.published_config()?;
    let saved_level = saved["logLevel"].as_str().unwrap_or("info").to_owned();
    let staged = read_runtime_staged_settings(owner).ok()?;
    if staged
        .fields
        .iter()
        .any(|field| matches!(field.path(), "logLevel" | "disableLogFile"))
        && overlay_runtime_staged_settings(owner, &mut saved)
            .ok()?
            .revision
            != staged.revision
    {
        return None;
    }
    let status = owner.proxy().status();
    let editable = !staged.legacy_pending;
    let level = saved["logLevel"].as_str().unwrap_or("info");
    let stamp = CoreLogStamp {
        generation: status.main_generation,
        saved_revision,
        stage_revision: staged.revision,
    };
    (CoreLogStamp::current(owner) == Some(stamp)).then(|| CoreLogSettings {
        level: CORE_LOG_LEVELS
            .iter()
            .position(|candidate| *candidate == level),
        level_staged: saved_level != level,
        disabled: saved["disableLogFile"].as_bool().unwrap_or(false),
        stamp,
        editable,
    })
}

pub(crate) async fn set_runtime_core_log_level(
    owner: &AppRuntime,
    index: usize,
    stamp: CoreLogStamp,
) -> Result<CoreLogSave, &'static str> {
    let level = CORE_LOG_LEVELS.get(index).ok_or("LOG_LEVEL_INVALID")?;
    save(owner, stamp, "logLevel", (*level).into(), "info".into()).await
}

pub(crate) async fn set_runtime_core_log_file_disabled(
    owner: &AppRuntime,
    disabled: bool,
    stamp: CoreLogStamp,
) -> Result<CoreLogSave, &'static str> {
    save(
        owner,
        stamp,
        "disableLogFile",
        disabled.into(),
        false.into(),
    )
    .await
}

async fn save(
    owner: &AppRuntime,
    stamp: CoreLogStamp,
    key: &'static str,
    value: Value,
    default: Value,
) -> Result<CoreLogSave, &'static str> {
    let config = owner.config();
    let proxy = &owner.proxy;
    if proxy.status().lifecycle_busy {
        return Err("CONFIG_WRITE_PENDING");
    }
    let staged = read_runtime_staged_settings(owner).map_err(stage_error)?;
    if staged.legacy_pending {
        return Err("CONFIG_WRITE_PENDING");
    }
    if staged.revision != stamp.stage_revision || proxy.core_generation() != stamp.generation {
        return Err("LOG_LEVEL_STALE");
    }
    let draft = if staged.fields.is_empty() {
        None
    } else {
        let (mut saved, revision) = config.published_config().ok_or("LOG_LEVEL_SAVE_FAILED")?;
        if revision != stamp.saved_revision
            || overlay_runtime_staged_settings(owner, &mut saved)
                .map_err(stage_error)?
                .revision
                != stamp.stage_revision
        {
            return Err("LOG_LEVEL_STALE");
        }
        Some(saved)
    };
    let native_draft = draft.is_some();
    let (result, edit) = config
        .prepare_config_edit(|candidate| {
            if config.saved_revision() != stamp.saved_revision {
                return Decision::Skip(Err("LOG_LEVEL_STALE"));
            }
            if !native_draft && config.has_staged_pending() {
                return Decision::Skip(Err("CONFIG_WRITE_PENDING"));
            }
            if let Some(draft) = draft {
                *candidate = draft;
            }
            if candidate[key] == value || candidate[key].is_null() && value == default {
                return Decision::Skip(Ok(()));
            }
            candidate[key] = value;
            Decision::Write(Ok(()))
        })
        .map_err(|_| "LOG_LEVEL_SAVE_FAILED")?;
    result?;
    let Some(edit) = edit else {
        return Ok(CoreLogSave::Unchanged);
    };
    let apply_owner = StagedSaveOwner::capture(proxy, edit.revision);
    if apply_owner.generation != stamp.generation {
        return Err("LOG_LEVEL_STALE");
    }
    if !native_draft {
        match Box::pin(proxy.apply_hot_config_edit_without_restart(&edit)).await {
            Ok(HotConfigEditOutcome::Saved { runtime_apply, .. }) => {
                proxy.push_pending_changes();
                return Ok(match runtime_apply.as_deref() {
                    Some(receipt) if receipt.durability_pending() => CoreLogSave::DurabilityPending,
                    Some(receipt) if receipt.pending_apply || !receipt.ok => {
                        CoreLogSave::ApplyPending
                    }
                    _ => CoreLogSave::Saved,
                });
            }
            Ok(HotConfigEditOutcome::NeedsManual(_)) => {}
            Ok(HotConfigEditOutcome::BlockedByPending) => return Err("CONFIG_WRITE_PENDING"),
            Ok(HotConfigEditOutcome::Conflict | HotConfigEditOutcome::HostOwnershipChanged(_)) => {
                return Err("LOG_LEVEL_STALE");
            }
            _ => return Err("LOG_LEVEL_SAVE_FAILED"),
        }
    }
    stage_runtime_network_edit(owner, &edit, stamp.stage_revision, apply_owner)
        .map_err(stage_error)?;
    proxy.push_pending_changes();
    Ok(CoreLogSave::Staged)
}

fn stage_error(error: StagedSettingsError) -> &'static str {
    match error {
        StagedSettingsError::Blocked => "CONFIG_WRITE_PENDING",
        StagedSettingsError::Conflict => "LOG_LEVEL_STALE",
        _ => "LOG_LEVEL_SAVE_FAILED",
    }
}
