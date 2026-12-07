//! 路由规则 command 的领域入口。
//!
//! IPC 函数名仍由本模块重导出，因而 Tauri 注册、前端 channel、序列化和错误信封保持不变。
//! 实现按规则 CRUD、规则资源与图标图库分属各自 owner；共享依赖只留在这里，避免三份漂移。

mod crud;
mod preview;
pub use preview::{rules_preview_regex, rules_validate_regex};
pub(crate) mod icons;
mod network_profiles;
mod resources;

pub use crud::{app_presets_list, rules_add, rules_delete, rules_reorder, rules_update};
pub use icons::{rule_resources_icon_galleries, rule_resources_refresh_icon_galleries};
#[cfg(target_os = "android")]
pub(crate) use network_profiles::WifiChoices;
pub use network_profiles::{
    network_profile_builtin_dhcp_status, network_profile_request_wifi_permission,
    network_profile_resolved_sources, network_profile_wifi_choices,
};
pub(crate) use resources::{
    cached_catalog_fetched_at, remove_builtin_rule_resource_files, remove_rule_resource_file,
    rule_resource_file_is_referenced, rule_resources_redownload_silent,
    rule_resources_update_builtin_silent, ProgressMode, RegisteredResourceBatch, ResourceChanges,
    RESOURCE_LIFECYCLE_BUSY,
};
#[cfg(test)]
pub(crate) use resources::{delete_registered_resource, reset_builtin_rule_resources};
pub use resources::{
    rule_resources_cancel, rule_resources_delete, rule_resources_download,
    rule_resources_get_cached_catalog, rule_resources_get_catalog, rule_resources_list,
    rule_resources_redownload, rule_resources_refresh_catalog, rule_resources_reset_builtin,
    rule_resources_update_all, rule_resources_update_builtin,
};

/// 规则与资源都需要的本地 id；保持原有时间戳格式和碰撞规避语义。
pub(super) fn new_uuid() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("pol-{nanos:032x}")
}
