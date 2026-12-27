//! Shared owners for routing rules, resources, scene observations, and icon catalogs.

mod crud;
mod preview;
pub(crate) use preview::preview_rule_match;
pub(crate) mod icons;
mod network_profiles;
mod resources;

pub(in crate::commands) use crud::{admit_runtime_rule_save, validate_runtime_staged_rule_profile};
pub(crate) use crud::{
    configured_rules_in_order, prepare_runtime_rule_edit, rule_toggle_state,
    toggle_rule_in_candidate, NewRulePlacement, RuntimeRuleChange,
};
pub(crate) use network_profiles::WifiChoices;
pub(crate) use network_profiles::{
    open_scene_wifi_settings, read_runtime_network_profiles, read_scene_wifi_choices,
    scene_wifi_permission, SceneWifiPermission, WifiReadIssue,
};
#[cfg(test)]
pub(crate) use resources::delete_registered_resource;
pub(crate) use resources::reset_builtin_rule_resources;
pub(crate) use resources::rule_resources_cancel;
pub(in crate::commands) use resources::validate_runtime_staged_resource_delete;
pub(crate) use resources::{
    apply_prepared_resource_removal, cancel_inflight as cancel_rule_resource_refresh,
    import_resource_for_runtime, import_resources_for_runtime, inspect_resources_for_config,
    list_resources_for_config, native_resource_choices, native_resource_references,
    prepare_registered_resource_delete, read_cached_catalog, referenced_resource_check,
    refresh_resource_for_runtime, refresh_resources_for_runtime, RuleResourceListItem,
};
pub(crate) use resources::{
    cached_catalog_fetched_at, refresh_catalog, remove_builtin_rule_resource_files,
    remove_rule_resource_file, rule_resource_file_is_referenced, rule_resources_redownload_silent,
    rule_resources_update_builtin_silent, RegisteredResourceBatch, ResourceChanges,
    RESOURCE_LIFECYCLE_BUSY,
};
pub(crate) use resources::{reset_damaged_builtin_rule_resources, ResetBuiltinError};

/// 规则与资源都需要的本地 id；保持原有时间戳格式和碰撞规避语义。
pub(super) fn new_uuid() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("pol-{nanos:032x}")
}
