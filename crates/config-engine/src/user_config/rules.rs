//! 规则工具函数（上游 `shared/rules.ts` 子集 1:1 移植）。
//!
//! ruleConditions（Rule → conditions[] 规范化）+ parsePortValues（端口/端口范围解析）。
//! custom-rule-files + buildCustomRules 共用。

#![forbid(unsafe_code)]

use std::borrow::Cow;

use polaris_helper_proto::Platform;

use crate::user_config::app_config::UserConfig;
use crate::user_config::rule::{CombineMode, Rule, RuleCondition, RuleType};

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

/// Project imported process conditions for the ordinary mobile VPN without changing saved
/// rules. An unavailable condition makes AND unsatisfiable; OR keeps independent alternatives.
/// The file writer and the router use the same projection.
pub fn project_process_conditions(config: &UserConfig, platform: Platform) -> Cow<'_, UserConfig> {
    let android = match platform {
        Platform::Android => true,
        Platform::Ios => false,
        Platform::Mac | Platform::Win | Platform::Linux | Platform::Other => {
            return Cow::Borrowed(config);
        }
    };
    // Android's process_path matcher also reads package names. A legacy non-path
    // value may still match exactly, including when stored alongside a desktop path.
    let keep_alias = |value: &String| !value.trim().is_empty() && !value.contains(['/', '\\']);
    let needs_projection = |kind, values: &[String]| match kind {
        RuleType::ProcessName => true,
        RuleType::ProcessPath => !android || values.is_empty() || !values.iter().all(keep_alias),
        _ => false,
    };
    let project_rule = |rule: &Rule| {
        rule.conditions
            .as_deref()
            .filter(|c| !c.is_empty())
            .map_or_else(
                || needs_projection(rule.type_field, &rule.values),
                |c| c.iter().any(|c| needs_projection(c.type_field, &c.values)),
            )
    };
    let skip_bypass = android
        && config
            .bypass_processes
            .as_ref()
            .is_some_and(|p| !p.is_empty());
    if !skip_bypass
        && !config
            .custom_rules
            .iter()
            .chain(config.traffic_rules.iter().flatten())
            .chain(config.policy_rules.iter().flatten())
            .chain(config.dns_rules.iter().flatten())
            .any(|r| r.enabled && project_rule(r))
    {
        return Cow::Borrowed(config);
    }
    let mut projected = config.clone();
    if skip_bypass {
        projected.bypass_processes = None;
    }
    for rule in projected
        .custom_rules
        .iter_mut()
        .chain(projected.traffic_rules.iter_mut().flatten())
        .chain(projected.policy_rules.iter_mut().flatten())
        .chain(projected.dns_rules.iter_mut().flatten())
        .filter(|r| r.enabled && project_rule(r))
    {
        let mut conditions = rule_conditions(rule);
        let original_len = conditions.len();
        conditions.retain_mut(|condition| match condition.type_field {
            RuleType::ProcessPath if android => {
                condition.values.retain(keep_alias);
                !condition.values.is_empty()
            }
            RuleType::ProcessName | RuleType::ProcessPath => false,
            _ => true,
        });
        if conditions.is_empty()
            || (conditions.len() < original_len && rule.combine_mode == Some(CombineMode::And))
        {
            rule.enabled = false;
            continue;
        }
        // The DNS-effect builder rejects process conditions on every platform. Removing
        // an OR arm must not activate a previously invalid structured DNS policy.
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
