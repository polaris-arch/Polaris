//! 规则工具函数（上游 `shared/rules.ts` 子集 1:1 移植）。
//!
//! ruleConditions（Rule → conditions[] 规范化）+ parsePortValues（端口/端口范围解析）。
//! custom-rule-files + buildCustomRules 共用。

#![forbid(unsafe_code)]

use std::borrow::Cow;

use polaris_helper_proto::Platform;

use crate::user_config::app_config::UserConfig;
use crate::user_config::app_rules_preset::{app_owner_leg, get_app_preset, AppOwnerLeg};
use crate::user_config::rule::{AppRule, CombineMode, Rule, RuleCondition, RuleType};
use crate::user_config::rule_validate::is_android_package_name;

/// 从 Rule 提取 conditions 数组（规范化：有 conditions 用之，否则用首条件镜像 type/values）。
/// 上游 `ruleConditions`。
pub fn rule_conditions(rule: &Rule) -> Vec<RuleCondition> {
    if let Some(conds) = &rule.conditions {
        if !conds.is_empty() {
            return conds.clone();
        }
    }
    vec![RuleCondition {
        type_field: rule.type_field,
        values: rule.values.clone(),
    }]
}

fn has_unsupported_process_conditions(rule: &Rule, allow_android_package_path: bool) -> bool {
    let unsupported = |kind, values: &[String]| match kind {
        RuleType::ProcessName => true,
        RuleType::ProcessPath => {
            !allow_android_package_path
                || values.is_empty()
                || !values.iter().all(|value| is_android_package_name(value))
        }
        _ => false,
    };
    rule.conditions
        .as_deref()
        .filter(|conditions| !conditions.is_empty())
        .map_or_else(
            || unsupported(rule.type_field, &rule.values),
            |conditions| {
                conditions
                    .iter()
                    .any(|condition| unsupported(condition.type_field, &condition.values))
            },
        )
}

/// Remove unsupported process conditions for a target that cannot identify desktop processes.
/// The optional Android path alias is a package name, not an executable path.
/// Return false without changing the rule when no alternative remains or AND loses a condition.
/// The caller decides whether to keep or disable that rule. The original enabled state is retained.
pub fn retain_supported_process_conditions(
    rule: &mut Rule,
    allow_android_package_path: bool,
) -> bool {
    if !has_unsupported_process_conditions(rule, allow_android_package_path) {
        return true;
    }
    retain_rule_conditions(rule, |condition| match condition.type_field {
        RuleType::ProcessPath if allow_android_package_path => {
            condition
                .values
                .retain(|value| is_android_package_name(value));
            !condition.values.is_empty()
        }
        RuleType::ProcessName | RuleType::ProcessPath => false,
        _ => true,
    })
}

/// Keep viable alternatives and the first-condition mirror together. Never turn
/// an unsatisfiable conjunction into a less restrictive rule.
pub fn retain_rule_conditions(
    rule: &mut Rule,
    keep: impl FnMut(&mut RuleCondition) -> bool,
) -> bool {
    let mut conditions = rule_conditions(rule);
    let original_len = conditions.len();
    conditions.retain_mut(keep);
    if conditions.is_empty()
        || (conditions.len() < original_len && rule.combine_mode == Some(CombineMode::And))
    {
        return false;
    }
    // Removing an identity condition must not activate a previously invalid DNS policy.
    if let Some(effects) = &mut rule.effects {
        effects.dns = None;
    }
    rule.type_field = conditions[0].type_field;
    rule.values.clone_from(&conditions[0].values);
    if conditions.len() == 1 {
        rule.combine_mode = None;
        rule.conditions = None;
    } else {
        rule.conditions = Some(conditions);
    }
    true
}

/// Project source identity for this platform and takeover mode without changing saved rules.
/// An unavailable condition makes AND unsatisfiable; OR keeps independent alternatives.
/// The file writer and the router use the same projection.
pub fn project_process_conditions(config: &UserConfig, platform: Platform) -> Cow<'_, UserConfig> {
    let owner_leg = app_owner_leg(platform, config.proxy_mode_type);
    let keep_process_conditions = owner_leg == AppOwnerLeg::ProcessName;
    let allow_android_package_path = owner_leg == AppOwnerLeg::PackageName;
    // A preset with no usable match cannot engage a selector or endpoint.
    let suspend_app_rule = |rule: &AppRule| {
        rule.enabled
            && get_app_preset(&rule.app_id, &config.custom_app_presets).is_none_or(|preset| {
                preset.geosite_tags.is_empty()
                    && preset.geoip_tags.is_empty()
                    && match owner_leg {
                        AppOwnerLeg::ProcessName => preset.process_names.is_empty(),
                        AppOwnerLeg::PackageName => preset.package_names.is_empty(),
                        AppOwnerLeg::Unavailable => true,
                    }
            })
    };
    let skip_bypass = !keep_process_conditions
        && config
            .bypass_processes
            .as_ref()
            .is_some_and(|p| !p.is_empty());
    if !skip_bypass
        && !config.app_rules.iter().any(suspend_app_rule)
        && !config
            .custom_rules
            .iter()
            .chain(config.traffic_rules.iter().flatten())
            .chain(config.policy_rules.iter().flatten())
            .chain(config.dns_rules.iter().flatten())
            .any(|rule| {
                !keep_process_conditions
                    && rule.enabled
                    && has_unsupported_process_conditions(rule, allow_android_package_path)
            })
    {
        return Cow::Borrowed(config);
    }
    let mut projected = config.clone();
    if skip_bypass {
        projected.bypass_processes = None;
    }
    for rule in projected
        .app_rules
        .iter_mut()
        .filter(|r| suspend_app_rule(r))
    {
        rule.enabled = false;
    }
    for rule in projected
        .custom_rules
        .iter_mut()
        .chain(projected.traffic_rules.iter_mut().flatten())
        .chain(projected.policy_rules.iter_mut().flatten())
        .chain(projected.dns_rules.iter_mut().flatten())
        .filter(|rule| !keep_process_conditions && rule.enabled)
    {
        if !retain_supported_process_conditions(rule, allow_android_package_path) {
            rule.enabled = false;
        }
    }
    Cow::Owned(projected)
}

/// 端口 token 校验：`^\d{1,5}(-\d{1,5})?$` + 每段 1..=65535 + 范围 a<=b。
/// 上游 `validPortToken`（PORT_RE + 段校验）。
fn valid_port_token(v: &str) -> bool {
    // PORT_RE = /^\d{1,5}(-\d{1,5})?$/
    let parts: Vec<&str> = v.split('-').collect();
    let parsed: Vec<u32> = match parts.len() {
        1 => {
            if parts[0].len() > 5
                || parts[0].is_empty()
                || !parts[0].bytes().all(|b| b.is_ascii_digit())
            {
                return false;
            }
            vec![parts[0].parse::<u32>().unwrap_or(0)]
        }
        2 => {
            for p in &parts {
                if p.len() > 5 || p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
            }
            vec![
                parts[0].parse::<u32>().unwrap_or(0),
                parts[1].parse::<u32>().unwrap_or(0),
            ]
        }
        _ => return false,
    };
    parsed.iter().all(|&n| (1..=65535).contains(&n))
        && (parsed.len() == 1 || parsed[0] <= parsed[1])
}

/// 端口值解析：单值 → ports，范围 "a-b" → ranges（"a:b" 格式，sing-box port_range）。
/// 上游 `parsePortValues`。
pub fn parse_port_values(values: &[String]) -> (Vec<u32>, Vec<String>) {
    let mut ports = Vec::new();
    let mut ranges = Vec::new();
    for raw in values {
        let v = raw.trim();
        if !valid_port_token(v) {
            continue;
        }
        if v.contains('-') {
            let parts: Vec<&str> = v.split('-').collect();
            let a: u32 = parts[0].parse().unwrap_or(0);
            let b: u32 = parts[1].parse().unwrap_or(0);
            ranges.push(format!("{a}:{b}"));
        } else {
            ports.push(v.parse::<u32>().unwrap_or(0));
        }
    }
    (ports, ranges)
}

/// 端口/范围校验便捷封装（condMatcherFields 用）。
pub fn is_valid_port_value(v: &str) -> bool {
    valid_port_token(v.trim())
}

/// 提取规则所有条件中的 ipCidr 值（扁平化、trim、去空）。上游 `ruleIpCidrs`。
pub fn rule_ip_cidrs(rule: &Rule) -> Vec<String> {
    rule_conditions(rule)
        .into_iter()
        .filter(|c| c.type_field == RuleType::IpCidr)
        .flat_map(|c| c.values)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests;
