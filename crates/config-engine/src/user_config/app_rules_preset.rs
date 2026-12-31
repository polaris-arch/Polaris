//! 应用分流预设及其路由和界面投影。
//!
//! `app_rules_preset_data.rs` 中的内置表供 [`AppPreset`] 和 [`AppPresetDto`] 共用。

#![forbid(unsafe_code)]

use crate::user_config::proxy_mode::ProxyModeType;
use crate::user_config::rule::{AppRule, CustomAppPreset, RuleAction};
use polaris_helper_proto::Platform;
use serde::Serialize;
use std::collections::HashSet;

/// 应用分流预设（路由生成消费的子集）。上游 `AppPreset` 后端投影。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPreset {
    pub id: String,
    pub geosite_tags: Vec<String>,
    pub geoip_tags: Vec<String>,
    pub process_names: Vec<String>,
    /// Android applicationId（桌面无消费方）。消费点：`builder::inbounds::android_exclude_packages`。
    pub package_names: Vec<String>,
    pub category: String,
}

/// Which source identity this platform and takeover mode can match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppOwnerLeg {
    Unavailable,
    ProcessName,
    PackageName,
}

/// Android supplies application IDs through `findConnectionOwner`; the legacy
/// procfs lookup returns only a UID. Android policy still keeps its independent
/// resource matches and applies direct package exclusions at the VPN boundary.
pub(crate) fn app_owner_leg(platform: Platform, mode: ProxyModeType) -> AppOwnerLeg {
    match platform {
        Platform::Mac | Platform::Win | Platform::Linux | Platform::Other => {
            if mode.effective_on(platform).is_tun() {
                AppOwnerLeg::ProcessName
            } else {
                AppOwnerLeg::Unavailable
            }
        }
        Platform::Android => AppOwnerLeg::PackageName,
        Platform::Ios => AppOwnerLeg::Unavailable,
    }
}

/// 应用分流预设，包含展示信息和匹配条件。
///
/// 序列化使用 camelCase 键。列表字段始终序列化为数组，缺省的 `iconUrl` 省略。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPresetDto {
    pub id: String,
    pub label_key: String,
    pub emoji: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    pub geosite_tags: Vec<String>,
    pub geoip_tags: Vec<String>,
    pub process_names: Vec<String>,
    pub package_names: Vec<String>,
    pub category: String,
}

impl From<&CustomAppPreset> for AppPresetDto {
    fn from(preset: &CustomAppPreset) -> Self {
        Self {
            id: preset.id.clone(),
            label_key: preset.name.clone(),
            emoji: preset.emoji.clone(),
            icon_url: preset.icon_url.clone(),
            geosite_tags: preset.geosite_tags.clone(),
            geoip_tags: preset.geoip_tags.clone(),
            process_names: preset.process_names.clone().unwrap_or_default(),
            package_names: preset.package_names.clone(),
            category: preset
                .category
                .clone()
                .unwrap_or_else(|| "tools".to_string()),
        }
    }
}

include!("app_rules_preset_data.rs");

/// 此 ID 是否属于内置应用分流预设。
pub fn is_builtin_preset(id: &str) -> bool {
    find_builtin_preset(id).is_some()
}

/// 内置应用分流预设的条数。
pub fn builtin_preset_count() -> usize {
    PRESETS_RAW.len()
}

fn find_builtin_preset(id: &str) -> Option<&'static PresetRaw> {
    PRESETS_RAW.iter().find(|preset| preset.id == id)
}

/// 按 ID 查找路由预设，内置优先。
pub fn get_app_preset(app_id: &str, custom_presets: &[CustomAppPreset]) -> Option<AppPreset> {
    if let Some(preset) = find_builtin_preset(app_id) {
        return Some(AppPreset::from(preset));
    }
    custom_presets
        .iter()
        .find(|p| p.id == app_id)
        .map(|c| AppPreset {
            id: c.id.clone(),
            geosite_tags: c.geosite_tags.clone(),
            geoip_tags: c.geoip_tags.clone(),
            process_names: c.process_names.clone().unwrap_or_default(),
            // **包名 2026-09-13（批 16）接通**：自定义预设贡献它自己那张 `packageNames`。
            //
            // 转发的是 `package_names` 而**不是** `process_names`：后者是用户按桌面语义填的进程名
            // （"Netflix" / "chrome.exe"），`addDisallowedApplication` 认的是 applicationId，
            // 拿进程名喂它一条都命不中（官方客户端 catch 后继续，`VPNService.kt:160`，
            // 于是「自定义应用设成直连」在 Android 上**静默不生效**）。两者是同一件事的两个
            // 平台形态，不是同一个值的两种写法 —— 混用就是把这条腿重新变哑。
            //
            // Android 从系统已安装应用中选择包名，结果存入 `CustomAppPreset.packageNames`。
            //
            // 空表仍然合法（用户没挑，或配置来自桌面）⇒ 那条预设退回 geosite/geoip 腿，
            // 与接通之前逐字相同。
            package_names: c.package_names.clone(),
            // 后端不消费 category；分组呈现由渲染层直接读 custom.category。
            category: "tools".to_string(),
        })
}

/// 按 ID 查找完整预设，内置优先。
///
/// 自定义预设以用户填写的名称为 `label_key`，并保留用户选择的分类。
pub fn get_app_preset_dto(
    app_id: &str,
    custom_presets: &[CustomAppPreset],
) -> Option<AppPresetDto> {
    if let Some(preset) = find_builtin_preset(app_id) {
        return Some(AppPresetDto::from(preset));
    }
    custom_presets
        .iter()
        .find(|p| p.id == app_id)
        .map(AppPresetDto::from)
}

/// 默认应用分流规则：为每个内置预设生成「代理·跟全局」规则。上游 `defaultAppRules`。
pub fn default_app_rules() -> Vec<AppRule> {
    PRESETS_RAW
        .iter()
        .map(|p| AppRule {
            app_id: p.id.to_owned(),
            action: RuleAction::Proxy,
            enabled: true,
            target_server_id: None,
            target_auto_select: None,
        })
        .collect()
}

/// 一次性默认注入合并（幂等）。上游 `seedDefaultAppRules`。
///
/// 为未配置的预设补默认规则；剔除已下线预设的残留规则；保留用户已配置的预设规则与自定义 app（custom-*）。
pub fn seed_default_app_rules(existing: &[AppRule]) -> Vec<AppRule> {
    let kept: Vec<AppRule> = existing
        .iter()
        .filter(|r| r.app_id.starts_with("custom-") || is_builtin_preset(&r.app_id))
        .cloned()
        .collect();
    let have: HashSet<String> = kept.iter().map(|r| r.app_id.clone()).collect();
    let mut result = kept;
    for r in default_app_rules() {
        if !have.contains(&r.app_id) {
            result.push(r);
        }
    }
    result
}

#[cfg(test)]
mod tests;
