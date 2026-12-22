//! 编排收尾函数（上游 `ProxyManager.ts` 的纯逻辑子集）。
//!
//! 含：stableStringify（键序无关序列化）、serverFingerprint（节点指纹）、
//! configGenerationNorm（影响生成的配置投影）、fixRouteDeadReferences（route 死引用兜底）。
//! planHotSwitch/canSkipRestartForAddedUnreferenced 见 `hotswitch.rs`（H6-⑤）。
//! generateSingBoxConfig 编排见 `generate.rs`（H6-④）。
//!
//! 所有函数纯逻辑无 I/O，实例态由参数注入。

#![forbid(unsafe_code)]

use crate::user_config::app_config::UserConfig;
use crate::user_config::rule::RuleType;
use crate::user_config::rules::rule_conditions;
use std::collections::{BTreeMap, BTreeSet};

/// 递归按 key 排序后序列化——使深比较对对象属性插入顺序不敏感。
///
/// 数组顺序保留（customRules/appRules 顺序具语义）。undefined 键丢弃（与 JSON.stringify 一致）。
/// 上游 `ProxyManager.stableStringify`。
pub fn stable_stringify(v: &serde_json::Value) -> String {
    stable_stringify_owned(v.clone())
}

/// 原地排序对象键，序列化调用方已持有的 JSON。
pub fn stable_stringify_owned(mut value: serde_json::Value) -> String {
    value.sort_all_objects();
    serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string())
}

/// 节点生成指纹（剔时间戳、键序无关）。
///
/// canSkip③、runningServersFingerprint 快照、待应用差集、dirty 判定共用单一真值。
/// 剔除 updatedAt/createdAt/providerName（归属元数据不改连接内容）。
/// 上游 `ProxyManager.serverFingerprint`。
pub fn server_fingerprint(server: &crate::user_config::server_config::ServerConfig) -> String {
    // 序列化为 Value，剔除时间戳/归属元数据，再 stableStringify。
    let mut value = serde_json::to_value(server).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = value.as_object_mut() {
        obj.remove("updatedAt");
        obj.remove("createdAt");
        obj.remove("providerName");
        use crate::user_config::server_config::{MeshInboundPolicy, Protocol};
        // 关闭后保留的转发网段是编辑偏好，不得让未启用的清单制造待应用差异。
        if matches!(&server.mesh_inbound_policy, Some(MeshInboundPolicy::Services(s)) if !s.forward)
        {
            obj.remove("meshInboundPolicy");
        }
        // 自定义端点的原 JSON 仍保留，已退役的网卡参数不产生待应用差异。
        if server.protocol == Protocol::Custom
            && server.custom_settings.as_ref().and_then(|s| s.is_endpoint) == Some(true)
        {
            if let Some(settings) = obj
                .get_mut("customSettings")
                .and_then(|s| s.get_mut("outbound"))
                .and_then(|v| v.as_object_mut())
            {
                super::endpoints::strip_vpn_interface_fields(settings);
            }
        }
        if server.protocol == Protocol::Tailscale && server.on_demand == Some(false) {
            obj.remove("onDemand");
        } else if server.protocol == Protocol::MasqueClient {
            // The typed setting overrides the raw Core key in the generated endpoint.
            let mut raw = None;
            if let Some(settings) = obj
                .get_mut("masqueClientSettings")
                .and_then(|v| v.as_object_mut())
            {
                raw = settings.remove("on_demand");
                if settings.is_empty() {
                    obj.remove("masqueClientSettings");
                }
            }
            let effective = server
                .on_demand
                .map(serde_json::Value::Bool)
                .or(raw)
                .or_else(|| {
                    super::outbounds::masque_defaults_to_on_demand(server)
                        .then_some(serde_json::Value::Bool(true))
                });
            if let Some(value) = effective {
                obj.insert("onDemand".into(), value);
            }
        }
    }
    stable_stringify(&value)
}

/// 影响生成的配置投影 → 键序无关序列化字符串。
///
/// 热切换判定基础：norm(old) === norm(new) ⟹ 结构等价（仅 selectedServerId/targetServerId 值变）。
/// 排除所有不影响 sing-box 生成的字段（UI 偏好/调度偏好/元数据）。
/// 上游 `ProxyManager.configGenerationNorm`。
///
/// `server_ids`：P2-A 传 Some 时仅保留被引用节点（canSkipRestart 用），None = 全量。
pub fn config_generation_norm(
    config: &UserConfig,
    server_ids: Option<&BTreeSet<String>>,
) -> String {
    let proxy_mode = config.proxy_mode.as_str();
    let user_routing_active = proxy_mode.eq_ignore_ascii_case("smart");

    // 被启用 ruleSet 规则引用的本地资源 id 集。流量效果受 smart 门控，DNS 效果三种模式均生效。
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for r in config
        .effective_traffic_rules()
        .iter()
        .chain(config.effective_dns_rules().iter())
    {
        if !r.enabled
            || (r.dns_effect().is_none() && !(user_routing_active && r.route_action().is_some()))
        {
            continue;
        }
        for cond in rule_conditions(r) {
            if cond.type_field == RuleType::RuleSet {
                for v in &cond.values {
                    if let Some(rest) = v.trim().strip_prefix("res:") {
                        ids.insert(rest.to_string());
                    }
                }
            }
        }
    }

    // 构建投影对象（对齐 Polaris 的字段排除/投影规则）。
    let mut proj = serde_json::Map::new();
    let has_auto_references =
        !crate::user_config::auto_select::referenced_targets(config).is_empty();
    let native_auto_active = has_auto_references && config.auto_select_enabled;
    // References can hot-switch only while the generated group graph is unchanged.
    // Keep the unique target set structural, not each rule's choice of a member.
    if has_auto_references {
        proj.insert(
            "nativeAutoTargets".into(),
            serde_json::to_value(crate::user_config::auto_select::referenced_targets(config))
                .unwrap(),
        );
    }

    // 全量 config 序列化后投影（而非 spread + null 覆盖——Rust 无 spread）。
    let full = serde_json::to_value(config).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = full.as_object() {
        for (k, v) in obj {
            if !has_auto_references
                && matches!(
                    k.as_str(),
                    "autoSelectEnabled" | "autoSelectPins" | "selectionIntent"
                )
            {
                continue;
            }
            if k == "speedTestUrl" && !native_auto_active {
                continue;
            }
            if k == "subscriptions" && !native_auto_active {
                let mut value = v.clone();
                if let Some(subscriptions) = value.as_array_mut() {
                    for subscription in subscriptions {
                        if let Some(subscription) = subscription.as_object_mut() {
                            subscription.remove("speedTestIntervalMinutes");
                        }
                    }
                }
                proj.insert(k.clone(), value);
                continue;
            }
            // 排除不影响生成的字段（Polaris 置 null 的键 = 此处跳过不进投影）。
            //
            // **只剩 `selectedServerId` 一项，这是全集不是节选**：真实判据是「该键是不是 `UserConfig`
            // 的序列化字段」——`UserConfig` 零 `#[serde(flatten)]`，故 `full` 的键集 ⊆
            // `UserConfig::FIELD_NAMES`（由 `field_names_equals_serde_projection` 钉死）。排除一个
            // 不在该结构里的键是**空操作**，`continue` 永不触发。
            //
            // 2026-07-29 清理：此处原有 15 项，其中 14 项（`ghProxyPrefix` / `language` /
            // `hardwareAcceleration` / `windowEffects` / `subscriptions` / `restartOnNodeChange` /
            // `mainSessionViaProxy` / `meshLoginFallbackDirect` / `builtinGeoMeta` /
            // `ruleResourceAutoUpdate` / `ruleResourceUpdateIntervalHours` / `helper*PromptDismissed` ×3）
            // 都不是 `UserConfig` 字段 ⇒ 全是死分支。它们唯一的存在理由是**与 上游的同名排除表逐行
            // 对拍**（那边 config 形状更宽），而该判据已于 2026-07-29 退役（改为「原型 ↔ 后端双向对拍」，
            // 见 `polaris-oracle-retirement-2026-07-29`）⇒ 理由消失，一并删除。
            //
            // 删除**同时消掉了它们曾带来的风险**：死键留在表里时，谁把 `language` 之类升成真字段，
            // 排除就会从空操作静默变成「让该字段不参与生成判等」（改它不再触发重启内核）。键不在表里，
            // 这条路径不复存在。剩下这一项的生效面仍由 `exclusion_table_live_entries_are_pinned` 钉住。
            if k.as_str() == "selectedServerId" {
                continue;
            }
            // dnsConfig 子投影：剔除迁移元数据标记。
            if k == "dnsConfig" {
                if let Some(dns_obj) = v.as_object() {
                    let mut dns_proj = serde_json::Map::new();
                    for (dk, dv) in dns_obj {
                        if matches!(
                            dk.as_str(),
                            "fakeIpToggleMigrated" | "fakeIpTunAutoEnable" | "nodeResolverMigrated"
                        ) {
                            continue;
                        }
                        dns_proj.insert(dk.clone(), dv.clone());
                    }
                    proj.insert(k.clone(), serde_json::Value::Object(dns_proj));
                }
                continue;
            }
            // 规则平面 / appRules / ruleResources / servers 在下方按生效真值单独投影。
            // 三代规则集合必须全部剔除原始值，再由 effective_* 规范化回填；否则 trafficRules 已是 SoT 时，
            // 陈旧 customRules 会继续影响判等，或 targetServerId 泄漏导致本可证明的 selector 热切误重启。
            if matches!(
                k.as_str(),
                "customRules"
                    | "policyRules"
                    | "trafficRules"
                    | "dnsRules"
                    | "appRules"
                    | "networkProfiles"
                    | "ruleResources"
                    | "servers"
            ) {
                continue;
            }
            proj.insert(k.clone(), v.clone());
        }
    }

    proj.insert(
        "utlsPolicy".into(),
        serde_json::json!(config
            .utls_policy
            .as_deref()
            .and_then(crate::user_config::normalize::normalize_token)
            .unwrap_or_else(|| "follow".into())),
    );

    // 一等流量规则投影（缺省兼容 policyRules/customRules）。targetServerId 由 selector 热切，不进 norm。
    let traffic_rules_proj = {
        let dns_rule_active = |rule: &crate::user_config::rule::Rule| match &rule.effects {
            Some(effects) => effects.dns.is_some(),
            None => user_routing_active && rule.bypass_fakeip == Some(true),
        };
        let arr: Vec<serde_json::Value> = config
            .effective_traffic_rules()
            .iter()
            .filter(|r| {
                r.enabled
                    && (dns_rule_active(r) || (user_routing_active && r.route_action().is_some()))
            })
            .map(|r| {
                use crate::builder::custom_rule_files::plan_custom_rule;
                if dns_rule_active(r) {
                    // DNS 规则目前内联进 dns.rules：条件值变化会改变生成配置，必须参与判等。
                    // targetServerId 仍由 selector 热切换，兼容镜像与 effects.route 两处都剔除。
                    let mut v = serde_json::to_value(r).unwrap_or(serde_json::Value::Null);
                    if let Some(o) = v.as_object_mut() {
                        o.remove("remarks");
                        o.remove("targetServerId");
                        o.remove("targetAutoSelect");
                        if let Some(route) = o
                            .get_mut("effects")
                            .and_then(serde_json::Value::as_object_mut)
                            .and_then(|effects| effects.get_mut("route"))
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            route.remove("targetServerId");
                            route.remove("targetAutoSelect");
                        }
                    }
                    v
                } else if matches!(
                    plan_custom_rule(r),
                    crate::builder::custom_rule_files::RulePlan::Inline
                ) {
                    // smart inline：保留全量结构，剔 remarks + 两代 targetServerId（值热切换）。
                    let mut v = serde_json::to_value(r).unwrap_or(serde_json::Value::Null);
                    if let Some(o) = v.as_object_mut() {
                        o.remove("remarks");
                        o.remove("targetServerId");
                        o.remove("targetAutoSelect");
                        if let Some(route) = o
                            .get_mut("effects")
                            .and_then(serde_json::Value::as_object_mut)
                            .and_then(|effects| effects.get_mut("route"))
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            route.remove("targetServerId");
                            route.remove("targetAutoSelect");
                        }
                    }
                    v
                } else {
                    // smart ext：结构位保留，值移出 norm。
                    let conds: Vec<serde_json::Value> = rule_conditions(r)
                        .into_iter()
                        .map(|cd| {
                            let ok = crate::builder::custom_rule_files::cond_matcher_fields(&cd)
                                .is_some();
                            serde_json::json!({
                                "t": cd.type_field,
                                "ok": ok,
                            })
                        })
                        .collect();
                    // Watchers own matcher values only; all outer rule semantics invalidate the core.
                    let mut value = serde_json::to_value(r).expect("serializable rule");
                    if let Some(object) = value.as_object_mut() {
                        for key in [
                            "remarks",
                            "targetServerId",
                            "targetAutoSelect",
                            "values",
                            "conditions",
                            "type",
                        ] {
                            object.remove(key);
                        }
                        if let Some(route) = object
                            .get_mut("effects")
                            .and_then(serde_json::Value::as_object_mut)
                            .and_then(|effects| effects.get_mut("route"))
                            .and_then(serde_json::Value::as_object_mut)
                        {
                            route.remove("targetServerId");
                            route.remove("targetAutoSelect");
                        }
                        object.insert("__ext".into(), serde_json::json!(1));
                        object.insert("conds".into(), serde_json::json!(conds));
                    }
                    value
                }
            })
            .collect();
        serde_json::Value::Array(arr)
    };
    proj.insert("trafficRules".into(), traffic_rules_proj);

    // DNS 规则独立投影。DNS 条件/动作变化必须重生成；纯 route target 不影响 DNS，继续剔除。
    let dns_rules_proj: Vec<serde_json::Value> = config
        .effective_dns_rules()
        .iter()
        .filter(|rule| {
            rule.enabled
                && match &rule.effects {
                    Some(effects) => effects.dns.is_some(),
                    None => user_routing_active && rule.bypass_fakeip == Some(true),
                }
        })
        .map(|rule| {
            let mut value = serde_json::to_value(rule).unwrap_or(serde_json::Value::Null);
            if let Some(object) = value.as_object_mut() {
                object.remove("remarks");
                object.remove("targetServerId");
                object.remove("targetAutoSelect");
                if let Some(route) = object
                    .get_mut("effects")
                    .and_then(serde_json::Value::as_object_mut)
                    .and_then(|effects| effects.get_mut("route"))
                    .and_then(serde_json::Value::as_object_mut)
                {
                    route.remove("targetServerId");
                    route.remove("targetAutoSelect");
                }
            }
            value
        })
        .collect();
    proj.insert("dnsRules".into(), serde_json::Value::Array(dns_rules_proj));

    // appRules 投影：仅 smart 生效。targetServerId 移出 norm。
    let app_rules_proj = if user_routing_active {
        let arr: Vec<serde_json::Value> = config
            .app_rules
            .iter()
            .map(|a| {
                serde_json::json!({
                    "appId": a.app_id,
                    "action": a.action,
                    "enabled": a.enabled,
                    "targetServerId": null,
                })
            })
            .collect();
        serde_json::Value::Array(arr)
    } else {
        serde_json::Value::Array(vec![])
    };
    proj.insert("appRules".into(), app_rules_proj);

    // The generator uses the same SSID sets for rule conditions and canaries.
    // A name, a disabled scene or a legacy scene without SSIDs has no runtime effect.
    let profiles: Vec<_> =
        super::network_env::NetworkEnv::profile_matchers(&config.network_profiles)
            .into_iter()
            .map(|(id, ssids)| serde_json::json!({"id": id, "match": {"ssids": ssids}}))
            .collect();
    proj.insert("networkProfiles".into(), serde_json::Value::Array(profiles));

    // Core 的本地 rule_set 使用被引用资源的路径和格式。重复 id 与生成器一样取首项。
    let mut rule_resources_proj = BTreeMap::new();
    for resource in config.rule_resources.iter().filter(|r| ids.contains(&r.id)) {
        rule_resources_proj
            .entry(resource.id.as_str())
            .or_insert((resource.file_name.as_str(), resource.format));
    }
    proj.insert(
        "ruleResources".into(),
        serde_json::json!(rule_resources_proj),
    );

    // servers 投影：过滤后按 id 稳定排序，每个节点只计算一次指纹。
    let mut servers_with_id: Vec<(&str, String)> = config
        .servers
        .iter()
        .filter(|s| server_ids.map(|ids| ids.contains(&s.id)).unwrap_or(true))
        .map(|s| (s.id.as_str(), server_fingerprint(s)))
        .collect();
    servers_with_id.sort_by(|a, b| a.0.cmp(b.0));
    let servers_final: Vec<serde_json::Value> = servers_with_id
        .into_iter()
        .map(|(_, fp)| serde_json::Value::String(fp))
        .collect();
    proj.insert("servers".into(), serde_json::Value::Array(servers_final));

    stable_stringify(&serde_json::Value::Object(proj))
}

/// route 死引用兜底：route 规则的 outbound 指向不存在的 tag → 改写为 proxy-selector。
///
/// 任何 action='route' 的规则，其 outbound 不在 outbounds[].tag ∪ endpoints[].tag 集合中 → 改写。
/// 上游 `ProxyManager.fixRouteDeadReferences`。
pub fn fix_route_dead_references(
    outbounds: &[crate::singbox::Outbound],
    endpoints: &[crate::singbox::Endpoint],
    rules: &mut [crate::singbox::RouteRule],
) {
    let valid_tags: BTreeSet<String> = outbounds
        .iter()
        .map(|o| o.tag.clone())
        .chain(endpoints.iter().map(|e| e.tag.clone()))
        .filter(|t| !t.is_empty())
        .collect();
    for rule in rules.iter_mut() {
        // action='route' 且 outbound 不在有效 tag 集合 → 改写 proxy-selector。
        // RouteRule 的 action/outbound 字段需确认。
        let is_route = rule
            .action
            .as_deref()
            .map(|a| a == "route")
            .unwrap_or(false);
        if is_route {
            if let Some(outbound) = &rule.outbound {
                if !valid_tags.contains(outbound) {
                    rule.outbound = Some("proxy-selector".to_string());
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests;
