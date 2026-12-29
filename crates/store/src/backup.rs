//! 选择性备份 / 恢复的类别模型 + 纯函数（零副作用、零 IO）。
//!
//! Polaris 锚点：`shared/backup-categories.ts`(246) + `main/ipc/handlers/backup-handlers.ts` 的纯逻辑部分
//! （`parseBackupContent` / `buildBackupInfo`）。
//!
//! 9 类（存量 8 类加 portable meshRouting）：
//!   manualNodes     手动节点   —— servers（无 subscriptionId、非 endpoint 协议）
//!   meshNodes       组网节点   —— servers（无 subscriptionId、endpoint 协议，如 Tailscale/WireGuard）
//!   subscriptions   订阅源     —— subscriptions[] + 其展开节点（servers 有 subscriptionId）；两者一体进出
//!   customRules     流量规则   —— trafficRules[] + routeRuleOrder（兼容镜像 policyRules/customRules）
//!   dnsRules        DNS 规则   —— dnsRules[] + dnsRuleOrder（自动闭包 DNS 资源）
//!   （两类规则共同）          —— networkProfiles[]：选任一规则类即整表导出，导入按 id 合并
//!   dnsResources    DNS 资源   —— dnsServers[] + dnsServerGroups[] + dnsDefaults
//!   appRules        应用分流   —— appRules[]（+ appRulesSeeded / customAppPresets / appCategories 同族）
//!   meshRouting     组网策略   —— 仅 portable policy 意图，不含本机 epoch/ledger
//!   generalSettings 通用设置   —— 其余所有 config 字段，用**排除法**（自动涵盖未来新增设置）
//!
//! 导出 [`pick_categories`]：只抽选中类的字段。
//! 导入 [`merge_categories`]：选中类**整类替换** current，未选类保留；**空跳过**（选了但备份该类为空 →
//! 不用空覆盖、保留 current、记 skipped），防误删。
//!
//! ## 为什么在 `Value` 上做而不是强类型 `UserConfig`
//!
//! `generalSettings` 的定义是**排除法**（「不在 DATA_FIELDS / EXCLUDED_FROM_BACKUP 里的其余所有键」），
//! 其价值正是「自动涵盖未来新增设置」。强类型 struct 需逐字段列举 → 新增字段必漏，把排除法退化成白名单。
//! 且本 crate 的 [`crate::store::ConfigStore`] 全链路（load/sanitize/migrate/save）本就以 `Value` 为载体。
//!
//! ## 单一真值
//!
//! 备份选择与预览复用 `BACKUP_CATEGORIES` 的顺序、分类和计数。
//! 顺序不变式由 `tests::backup_categories_order_matches_frontend` 锁住。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use polaris_config_engine::builder::Platform;
use polaris_config_engine::user_config::{
    app_rules_preset::get_app_preset,
    is_source_device_match_supported, is_tun_mac_filter_supported,
    rules::{retain_rule_conditions, retain_supported_process_conditions},
    CustomAppPreset, Rule, RuleType,
};

use polaris_config_engine::user_config::dns_constants::is_sentinel_selection;
use polaris_config_engine::user_config::mesh_route_state::MeshRoutePolicy;
use polaris_config_engine::user_config::server_config::{
    declares_mesh_routes, is_mesh_protocol, Protocol,
};

/// 备份类别（上游 `BackupCategory`）。序列化形 = 前端字符串（camelCase）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BackupCategory {
    ManualNodes,
    MeshNodes,
    Subscriptions,
    CustomRules,
    DnsRules,
    DnsResources,
    AppRules,
    MeshRouting,
    GeneralSettings,
}

/// 有序类别清单（UI 展示顺序 + 全选基准）。上游 `BACKUP_CATEGORIES`。
///
/// 备份勾选和 `detect_categories` 使用同一分类顺序。
pub const BACKUP_CATEGORIES: [BackupCategory; 9] = [
    BackupCategory::ManualNodes,
    BackupCategory::MeshNodes,
    BackupCategory::Subscriptions,
    BackupCategory::CustomRules,
    BackupCategory::DnsRules,
    BackupCategory::DnsResources,
    BackupCategory::AppRules,
    BackupCategory::MeshRouting,
    BackupCategory::GeneralSettings,
];

impl BackupCategory {
    /// 前端字符串形（IPC 传输值）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManualNodes => "manualNodes",
            Self::MeshNodes => "meshNodes",
            Self::Subscriptions => "subscriptions",
            Self::CustomRules => "customRules",
            Self::DnsRules => "dnsRules",
            Self::DnsResources => "dnsResources",
            Self::AppRules => "appRules",
            Self::MeshRouting => "meshRouting",
            Self::GeneralSettings => "generalSettings",
        }
    }

    /// 从前端字符串解析。未知值 → `None`（调用方按「忽略未知类」处理，不 throw）。
    ///
    /// 刻意不叫 `from_str`/不实现 `FromStr`：那是「可失败的通用解析」语义（返回 `Result`），
    /// 而本函数是 IPC 线格式的窄映射，未知值属**正常输入**（前端版本漂移）非错误 → `Option` 更贴切。
    #[must_use]
    pub fn from_wire(s: &str) -> Option<Self> {
        BACKUP_CATEGORIES.into_iter().find(|c| c.as_str() == s)
    }
}

impl serde::Serialize for BackupCategory {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(self.as_str())
    }
}

/// 节点类（manualNodes / meshNodes / subscriptions 三选一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeCategory {
    Manual,
    Mesh,
    Subscription,
}

impl NodeCategory {
    const fn as_backup(self) -> BackupCategory {
        match self {
            Self::Manual => BackupCategory::ManualNodes,
            Self::Mesh => BackupCategory::MeshNodes,
            Self::Subscription => BackupCategory::Subscriptions,
        }
    }
}

/// 不属于 generalSettings 的「数据字段」（随各自类别走，不进通用设置）。generalSettings = config 其余键。
///
/// - `customRuleSets` / `ruleResources` 是两类规则共享的匹配资源（ruleSet 规则按 `res:<id>`
///   引用它们）；`customAppPresets` 随应用分流类（`appRule.appId` 引用它）。
/// - `networkProfiles`（网络场景）不是独立类别：随「流量规则」/「DNS 规则」整表导出、按 id 合并导入
///   （spec §7 / D12，见 [`pick_categories`] / [`merge_categories`]）。
/// - `selectedServerId` 跟节点走、不随通用设置导入；导入节点后若失效，[`merge_categories`] 末尾主动归零
///   （[`crate::validate::validate_config`] 对失效 selectedServerId 是 **Err、非归零**，不兜底会令整份导入失败）。
const DATA_FIELDS: [&str; 24] = [
    "servers",
    "subscriptions",
    "customRules",
    "policyRules",
    "trafficRules",
    "dnsRules",
    "routeRuleOrder",
    "dnsRuleOrder",
    "customRuleSets",
    "ruleResources",
    "dnsServers",
    "dnsServerGroups",
    "dnsDefaults",
    "routeDefaults",
    "networkProfiles",
    "configSchemaVersion",
    "appRules",
    "appRulesSeeded",
    "customAppPresets",
    "appCategories",
    "selectedServerId",
    // 选择意图与 `selectedServerId` 同归类：不导出、不随通用设置导入；导入后指向的订阅已不在即移除。
    crate::sanitize::SELECTION_INTENT_KEY,
    // Local verified runtime pins cannot be promoted by portable settings import.
    "autoSelectPins",
    // Portable backup-only policy; never part of live config/generalSettings.
    "meshRouting",
];

const SHARED_RULE_TABLES: [&str; 3] = ["customRuleSets", "ruleResources", "networkProfiles"];

/// 敏感 / 临时态字段：既不进任何类别、也不进通用设置（**绝不写入备份文件**）。
///
/// 与诊断脱敏（`polaris_stats_engine::redact`）是两条独立防线，覆盖面刻意不同：备份文件是「跨机搬运」，
/// clashApiSecret / privacyPassword 是本机凭据，不该跨机；诊断报告是「贴公开 issue」，那边打码即可。
/// 曾有第七项 `diagnosticCapture`（临时诊断态）。整条机制已删除，且旧配置里的残留在 `load` 的
/// 迁移链里就被 [`crate::migrate::migrate_diagnostic_capture`] 清掉 ⇒ 走到备份这一层时该键已不存在，
/// 再留一个排除位就是为一个不可能出现的键守门。**旧备份文件里带着它也无妨**：导入侧同样过迁移链。
const EXCLUDED_FROM_BACKUP: [&str; 7] = [
    "clashApiSecret",      // clash_api 明文密钥，不跨机
    "privacyPassword",     // 隐私解锁密码（legacy 明文残留），绝不入备份
    "privacyPasswordHash", // 隐私解锁密码 salted hash，本机凭据，绝不入备份
    "builtinGeoMeta",      // 内置 geo 元数据（随包，无需备份）
    // 托盘「节点·最近」MRU：**本机使用痕迹**，跨机无意义（外机 id 在本机多半解析不出节点，
    // 白占 3 个槽位之一）；且它是「后端权威」字段（前端零写入权，见 `commands/config.rs`
    // 的 `BACKEND_AUTHORITATIVE_KEYS`），不该经备份这条前端全量提交路径被改写。
    "recentServerIds",
    // Portable meshRouting exports only policy intent; the live policy and
    // machine-local ledger never travel through generalSettings.
    "meshRoutePolicy",
    "meshRouteState",
];

/// 是否通用设置键（排除法）。上游 `isGeneralKey`。
fn is_general_key(key: &str) -> bool {
    !DATA_FIELDS.contains(&key) && !EXCLUDED_FROM_BACKUP.contains(&key)
}

/// Export only validated policy intent. Owner references keep serverId but
/// never carry this machine's epoch; the local ledger is excluded separately.
fn portable_mesh_policy(config: &Value) -> Option<Value> {
    let typed: MeshRoutePolicy =
        serde_json::from_value(config.get("meshRoutePolicy")?.clone()).ok()?;
    typed.validate().ok()?;
    let mut portable = serde_json::to_value(typed).ok()?;
    fn remove_epochs(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.remove("identityEpoch");
                for nested in fields.values_mut() {
                    remove_epochs(nested);
                }
            }
            Value::Array(items) => {
                for item in items {
                    remove_epochs(item);
                }
            }
            _ => {}
        }
    }
    remove_epochs(&mut portable);
    Some(portable)
}

/// Server references shown in restore preview. This is diagnostic only: it
/// never binds a foreign policy to a local epoch or authorizes a write.
#[must_use]
pub fn mesh_routing_owner_dependencies(config: &Value) -> Vec<String> {
    let Some(policy) = config
        .get("meshRouting")
        .or_else(|| config.get("meshRoutePolicy"))
    else {
        return Vec::new();
    };
    let mut ids = BTreeSet::new();
    let mut add = |target: &Value| {
        if target["kind"] == "owner" {
            if let Some(server_id) = target["serverId"].as_str().filter(|id| !id.is_empty()) {
                ids.insert(server_id.to_owned());
            }
        }
    };
    for key in ["assignments", "overrides"] {
        if let Some(items) = policy[key].as_array() {
            for item in items {
                add(&item["target"]);
            }
        }
    }
    if let Some(items) = policy["dnsPolicy"]["suffixAssignments"].as_array() {
        for item in items {
            add(&item["target"]);
        }
    }
    add(&policy["dnsPolicy"]["serviceOwner"]);
    add(&policy["dnsPolicy"]["shortNamePolicy"]);
    ids.into_iter().collect()
}

/// JS 真值语义：`if (s.subscriptionId)` —— null/undefined/"" 皆为假。
fn truthy_str(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !s.is_empty())
}

/// 取数组长度（非数组/缺省 → 0）。对齐 TS `config.x?.length ?? 0`。
fn arr_len(config: &Value, key: &str) -> usize {
    config
        .get(key)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

fn has_independent_rule_planes(config: &Value) -> bool {
    config["trafficRules"].is_array() || config["dnsRules"].is_array()
}

fn backup_rule_counts(backup: &Value) -> (usize, usize) {
    let legacy = (!has_independent_rule_planes(backup)).then(|| normalize_policy_backup(backup));
    let rules = legacy.as_ref().unwrap_or(backup);
    let traffic = rules["trafficRules"].as_array().map_or(0, |rows| {
        rows.iter()
            .filter(|row| crate::migrate::is_traffic_rule(row))
            .count()
    });
    (traffic, arr_len(rules, "dnsRules"))
}

/// Read a portable classification snapshot. An explicit empty snapshot
/// resets presentation preferences, while omitted or malformed data cannot.
#[must_use]
fn app_categories(config: &Value) -> Option<&Value> {
    let snapshot = config.get("appCategories")?;
    let fields = snapshot.as_object()?;
    let order = fields.get("order");
    let names = fields.get("names");
    let assignments = fields.get("assignments");
    let valid_map = |value: &Value| {
        value
            .as_object()
            .is_some_and(|rows| rows.values().all(Value::is_string))
    };
    ((order.is_some() || names.is_some() || assignments.is_some())
        && order.is_none_or(|value| {
            value
                .as_array()
                .is_some_and(|rows| rows.iter().all(Value::is_string))
        })
        && names.is_none_or(valid_map)
        && assignments.is_none_or(valid_map))
    .then_some(snapshot)
}

/// Read the classification snapshot when it is the only selected data to restore.
#[must_use]
pub fn standalone_app_categories<'a>(
    backup: &'a Value,
    selected: &[BackupCategory],
) -> Option<&'a Value> {
    if selected == [BackupCategory::AppRules]
        && arr_len(backup, "appRules") == 0
        && arr_len(backup, "customAppPresets") == 0
    {
        app_categories(backup)
    } else {
        None
    }
}

/// Show the data that will be merged when the category has no rule rows.
/// These names affect the preview only, never the contents of the backup.
#[must_use]
pub fn standalone_tables(backup: &Value) -> BTreeMap<&'static str, Vec<&'static str>> {
    let mut tables = BTreeMap::new();
    let (traffic, dns) = backup_rule_counts(backup);
    if let Some(owner) = standalone_rule_category(backup, traffic, dns) {
        let shared: Vec<_> = SHARED_RULE_TABLES
            .into_iter()
            .filter(|key| arr_len(backup, key) > 0)
            .collect();
        if !shared.is_empty() {
            tables.insert(owner.as_str(), shared);
        }
    }
    if arr_len(backup, "appRules") == 0
        && arr_len(backup, "customAppPresets") > 0
        && app_categories(backup).is_none()
    {
        tables.insert(BackupCategory::AppRules.as_str(), vec!["customAppPresets"]);
    }
    tables
}

/// 两个平面都为空时仅列一次。旧备份即使有 DNS 规则，仍可单选其自定义规则集。
fn standalone_rule_category(backup: &Value, traffic: usize, dns: usize) -> Option<BackupCategory> {
    if traffic != 0 || (dns != 0 && arr_len(backup, "customRuleSets") == 0) {
        return None;
    }
    if dns == 0 && backup["dnsRules"].is_array() && !backup["trafficRules"].is_array() {
        Some(BackupCategory::DnsRules)
    } else {
        Some(BackupCategory::CustomRules)
    }
}

fn has_dns_resources(config: &Value) -> bool {
    arr_len(config, "dnsServers") > 0
        || arr_len(config, "dnsServerGroups") > 0
        || config.get("dnsDefaults").is_some_and(Value::is_object)
}

/// config.servers 视图（非数组/缺省 → 空）。对齐 TS `config.servers ?? []`。
fn servers(config: &Value) -> &[Value] {
    config
        .get("servers")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// 单个 server 归到哪个节点类（订阅节点 > 组网节点 > 手动节点）。上游 `classifyServer`。
///
/// 协议解析失败（未知/缺失/非串）→ 非组网（对齐 TS `isMeshProtocol(undefined)` = false），
/// 即归手动节点：**宁可把坏节点算进手动类也不丢**（备份类别是搬运分桶，不是校验门）。
///
/// 判据与前端的组网页签同源（`is_mesh_node` 的节点级口径）：`declares_mesh_routes` 命中的协议只在用户
/// 声明了 `meshRoutes` 时才算组网。这里直接读 JSON 而不反序列化整个 `ServerConfig` —— 备份搬的是
/// 用户磁盘上的原始 config，其中可能有本仓当前建模不了的字段，整体反序列化失败就会把整个节点丢掉。
fn classify_server(server: &Value) -> NodeCategory {
    if truthy_str(server.get("subscriptionId")) {
        return NodeCategory::Subscription;
    }
    let proto = server
        .get("protocol")
        .and_then(Value::as_str)
        .and_then(|p| serde_json::from_value::<Protocol>(Value::String(p.to_string())).ok());
    let has_mesh_routes = || {
        server
            .get("meshRoutes")
            .and_then(Value::as_array)
            .is_some_and(|a| {
                a.iter()
                    .any(|c| c.as_str().is_some_and(|s| !s.trim().is_empty()))
            })
    };
    let is_mesh = proto
        .is_some_and(|p| is_mesh_protocol(p) || (declares_mesh_routes(p) && has_mesh_routes()));
    if is_mesh {
        NodeCategory::Mesh
    } else {
        NodeCategory::Manual
    }
}

/// 某 config 是否含通用设置字段（排除法：存在任一非数据键）。上游 `hasGeneralSettings`。
fn has_general_settings(config: &Value) -> bool {
    config
        .as_object()
        .is_some_and(|m| m.keys().any(|k| is_general_key(k)))
}

/// 某类在 config 中的数量。上游 `countCategory`。
///
/// generalSettings 恒计 1 = 整组；订阅源计**订阅源数**（节点随源不单列）。
#[must_use]
pub fn count_category(config: &Value, cat: BackupCategory) -> usize {
    match cat {
        BackupCategory::ManualNodes => count_nodes(config, NodeCategory::Manual),
        BackupCategory::MeshNodes => count_nodes(config, NodeCategory::Mesh),
        BackupCategory::Subscriptions => arr_len(config, "subscriptions"),
        BackupCategory::CustomRules | BackupCategory::DnsRules => {
            let (traffic, dns) = backup_rule_counts(config);
            match cat {
                BackupCategory::CustomRules if traffic > 0 => {
                    traffic + arr_len(config, "customRuleSets")
                }
                BackupCategory::DnsRules if dns > 0 => dns,
                _ if standalone_rule_category(config, traffic, dns) == Some(cat) => {
                    SHARED_RULE_TABLES
                        .into_iter()
                        .map(|key| arr_len(config, key))
                        .sum()
                }
                _ => 0,
            }
        }
        BackupCategory::DnsResources => {
            let resources = arr_len(config, "dnsServers") + arr_len(config, "dnsServerGroups");
            if resources == 0 && config.get("dnsDefaults").is_some_and(Value::is_object) {
                1
            } else {
                resources
            }
        }
        BackupCategory::AppRules => {
            let rules = arr_len(config, "appRules");
            if rules == 0 {
                arr_len(config, "customAppPresets") + usize::from(app_categories(config).is_some())
            } else {
                rules
            }
        }
        BackupCategory::MeshRouting => usize::from(
            config.get("meshRouting").is_some() || config.get("meshRoutePolicy").is_some(),
        ),
        BackupCategory::GeneralSettings => usize::from(has_general_settings(config)),
    }
}

fn count_nodes(config: &Value, cat: NodeCategory) -> usize {
    servers(config)
        .iter()
        .filter(|s| classify_server(s) == cat)
        .count()
}

/// config / 备份里「有数据」的类（导入时只列这些供勾选）。上游 `detectCategories`。
///
/// subscriptions 特判：**订阅源为空但存在展开节点**（离线备份/订阅已删而节点还在）也算有数据 —— 否则
/// 那些节点会因「该类不可勾选」而永远导不回来。
#[must_use]
pub fn detect_categories(config: &Value) -> Vec<BackupCategory> {
    BACKUP_CATEGORIES
        .into_iter()
        .filter(|&cat| {
            if cat == BackupCategory::Subscriptions {
                return arr_len(config, "subscriptions") > 0
                    || servers(config)
                        .iter()
                        .any(|s| classify_server(s) == NodeCategory::Subscription);
            }
            count_category(config, cat) > 0
        })
        .collect()
}

/// 导出：从完整 config 抽出选中类的字段（其余字段不进备份）。上游 `pickCategories`。
#[must_use]
pub fn pick_categories(config: &Value, selected: &[BackupCategory]) -> Value {
    // DNS 规则可引用 DNS Server / Group；导出时后端强制带上依赖，不能只靠 UI 联动。
    let sel = |c: BackupCategory| {
        selected.contains(&c)
            || (c == BackupCategory::DnsResources && selected.contains(&BackupCategory::DnsRules))
    };
    let mut out = Map::new();

    // 三个节点类共用 servers[]：任一被选 → 发射 servers，内容 = 被选类的节点并集。
    let picked_node_cats: Vec<NodeCategory> = [
        NodeCategory::Manual,
        NodeCategory::Mesh,
        NodeCategory::Subscription,
    ]
    .into_iter()
    .filter(|c| sel(c.as_backup()))
    .collect();
    if !picked_node_cats.is_empty() {
        let picked: Vec<Value> = servers(config)
            .iter()
            .filter(|s| picked_node_cats.contains(&classify_server(s)))
            .cloned()
            .collect();
        out.insert("servers".into(), Value::Array(picked));
    }

    if sel(BackupCategory::Subscriptions) {
        if let Some(v) = config.get("subscriptions") {
            out.insert("subscriptions".into(), v.clone());
        }
    }
    if sel(BackupCategory::CustomRules) {
        let policies = config
            .get("trafficRules")
            .filter(|value| value.is_array())
            .or_else(|| config.get("policyRules").filter(|value| value.is_array()))
            .or_else(|| config.get("customRules").filter(|value| value.is_array()));
        if let Some(v) = policies {
            out.insert("trafficRules".into(), v.clone());
            out.insert("policyRules".into(), v.clone());
            out.insert("customRules".into(), v.clone());
        } else {
            out.insert("trafficRules".into(), Value::Array(Vec::new()));
        }
        out.insert(
            "routeRuleOrder".into(),
            arr_or_empty(config, "routeRuleOrder"),
        );
    }
    if sel(BackupCategory::DnsRules) {
        out.insert("dnsRules".into(), arr_or_empty(config, "dnsRules"));
        out.insert("dnsRuleOrder".into(), arr_or_empty(config, "dnsRuleOrder"));
    }
    if sel(BackupCategory::CustomRules) || sel(BackupCategory::DnsRules) {
        out.insert(
            "customRuleSets".into(),
            config
                .get("customRuleSets")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        );
        if truthy(config.get("ruleResources")) {
            out.insert(
                "ruleResources".into(),
                portable_rule_resources(config["ruleResources"].clone()),
            );
        }
    }
    // 网络场景：选了任一引用场景的规则类（流量规则 / DNS 规则）就带上**全部**场景（D12 修订：
    // 场景不属于任何独立类别，按引用闭包会让未被引用的场景在全量备份里也丢失）。导入按 id 合并。
    if sel(BackupCategory::CustomRules) || sel(BackupCategory::DnsRules) {
        if let Some(profiles) = config.get("networkProfiles").filter(|v| v.is_array()) {
            out.insert("networkProfiles".into(), profiles.clone());
        }
    }
    if sel(BackupCategory::DnsResources) {
        out.insert("dnsServers".into(), arr_or_empty(config, "dnsServers"));
        out.insert(
            "dnsServerGroups".into(),
            arr_or_empty(config, "dnsServerGroups"),
        );
        if let Some(v) = config.get("dnsDefaults").filter(|value| value.is_object()) {
            out.insert("dnsDefaults".into(), v.clone());
        }
    }
    if sel(BackupCategory::CustomRules)
        || sel(BackupCategory::DnsRules)
        || sel(BackupCategory::DnsResources)
    {
        out.insert(
            "configSchemaVersion".into(),
            config
                .get("configSchemaVersion")
                .cloned()
                .unwrap_or_else(|| Value::from(3)),
        );
    }
    if sel(BackupCategory::AppRules) {
        if truthy(config.get("appRules")) {
            out.insert("appRules".into(), config["appRules"].clone());
        }
        if let Some(v) = config.get("appRulesSeeded") {
            out.insert("appRulesSeeded".into(), v.clone());
        }
        if truthy(config.get("customAppPresets")) {
            out.insert(
                "customAppPresets".into(),
                config["customAppPresets"].clone(),
            );
        }
        if let Some(categories) = app_categories(config) {
            out.insert("appCategories".into(), categories.clone());
        }
    }
    if sel(BackupCategory::MeshRouting) {
        if let Some(policy) = portable_mesh_policy(config) {
            out.insert("meshRouting".into(), policy);
        }
    }
    if sel(BackupCategory::GeneralSettings) {
        if let Some(m) = config.as_object() {
            for (k, v) in m {
                if is_general_key(k) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
    }
    Value::Object(out)
}

// Cached rule bytes are local. A portable record cannot validate the receiving device's copy.
fn strip_rule_resource_validators(resource: &mut Value) {
    if let Some(fields) = resource.as_object_mut() {
        fields.remove("etag");
        fields.remove("lastModified");
    }
}

fn portable_rule_resource(mut resource: Value) -> Value {
    strip_rule_resource_validators(&mut resource);
    resource
}

// A re-download can change the local timestamp without changing the definition.
// Compare only. Keep the local validators and download time on an equivalent row.
fn rule_resource_definition(row: &Value) -> Value {
    let mut fields = portable_rule_resource(row.clone());
    if let Some(object) = fields.as_object_mut() {
        object.remove("downloadedAt");
    }
    fields
}

fn portable_rule_resources(mut resources: Value) -> Value {
    if let Some(entries) = resources.as_array_mut() {
        entries.iter_mut().for_each(strip_rule_resource_validators);
    }
    resources
}

/// JS 真值语义（对象/非空数组/非空串/非零数 → 真；null/undefined/false/0/"" → 假）。
/// 用在 TS 写 `if (config.x)` 的位置；`[]` 在 JS 里是**真值**，故空数组 → 真。
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(_) => true, // 对象 / 数组（含 []）在 JS 里恒真
    }
}

/// 部分恢复的共享依赖冲突。事务调用方必须中止落盘，并映射到明确的用户面冲突提示。
pub const SHARED_DEPENDENCY_CONFLICT: &str = "backup_shared_dependency_conflict";

/// [`merge_categories`] 的结果。
#[derive(Debug, Clone)]
pub struct MergeOutcome {
    /// 合并后的新 config。
    pub config: Value,
    /// 选了但备份该类为空、被跳过的类（供 UI 提示）。
    pub skipped: Vec<BackupCategory>,
    /// 部分恢复遇到的同 ID 异内容依赖（`table:id`）。非空时 `config` 原样等于 current，
    /// 调用方必须中止整个导入事务，不能当成功或空类别跳过。
    pub conflicts: Vec<String>,
}

/// 把 1.0/1.1/裸配置的共享规则临时提升为当前独立集合，供选择性导入读取。
///
/// 只在内存副本上跑；DNS 资源是否导入仍以原备份是否显式携带该类别为准，避免旧“仅规则”备份
/// 生成的默认服务器覆盖本机已有资源。
fn normalize_policy_backup(backup: &Value) -> Value {
    let mut normalized = backup.clone();
    // 选择性 v3 备份只携带被选中的平面；任一显式集合存在就已经是独立模型，不能再用
    // 缺失的共享 policyRules 反向拆分，否则 DNS-only 备份会被空集合覆盖。
    if has_independent_rule_planes(&normalized) {
        crate::migrate::migrate_dns_connection_ownership(&mut normalized);
        return normalized;
    }
    if !normalized.get("policyRules").is_some_and(Value::is_array) {
        // Match load migration order before promoting legacy data to authoritative planes.
        crate::migrate::migrate_custom_rules_domain_rule(&mut normalized);
        crate::migrate::migrate_custom_rule_effects(&mut normalized);
        crate::migrate::migrate_dns_policy_v2(&mut normalized);
    }
    crate::migrate::migrate_split_policy_rules(&mut normalized);
    crate::migrate::migrate_dns_connection_ownership(&mut normalized);
    normalized
}

/// 导入：把 backup 的选中类合并进 current（**整类替换 + 空跳过**），未选类保留 current。
/// 上游 `mergeCategories`。
///
/// 空跳过是防误删的红线：用户勾了「手动节点」但备份里一个手动节点都没有 → 保留 current 的手动节点、
/// 记 skipped，**绝不用空数组覆盖**。只有一个规则平面真正恢复时，共享资源按 ID 合并；
/// 同 ID 异内容返回 conflicts 并保留整个 current，调用方必须拒绝落盘并提示冲突。
#[must_use]
pub fn merge_categories(
    current: &Value,
    backup: &Value,
    selected: &[BackupCategory],
) -> MergeOutcome {
    if let Some(categories) = standalone_app_categories(backup, selected) {
        // Preserve node order and selection when restoring display preferences.
        let mut config = current.clone();
        set(&mut config, "appCategories", categories.clone());
        return MergeOutcome {
            config,
            skipped: Vec::new(),
            conflicts: Vec::new(),
        };
    }

    let sel = |c: BackupCategory| selected.contains(&c);
    let mut skipped: Vec<BackupCategory> = Vec::new();
    let mut conflicts = BTreeSet::new();
    // Keep the key in place without cloning the servers array rebuilt below.
    let mut result = Value::Object(
        current
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let value = if key == "servers" {
                    Value::Null
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect(),
    );

    let mut new_servers = Vec::new();
    for cat in [
        NodeCategory::Manual,
        NodeCategory::Mesh,
        NodeCategory::Subscription,
    ] {
        let belongs = |server: &&Value| classify_server(server) == cat;
        if sel(cat.as_backup()) {
            let before = new_servers.len();
            new_servers.extend(servers(backup).iter().filter(belongs).cloned());
            // 订阅源和展开节点整类恢复；只有源或只有离线节点也算有数据。
            let is_subscription = cat == NodeCategory::Subscription;
            if new_servers.len() > before
                || (is_subscription && arr_len(backup, "subscriptions") > 0)
            {
                if is_subscription {
                    let subs = backup
                        .get("subscriptions")
                        .cloned()
                        .unwrap_or_else(|| Value::Array(Vec::new()));
                    set(&mut result, "subscriptions", subs);
                }
                continue;
            }
            skipped.push(cat.as_backup());
        }
        new_servers.extend(servers(current).iter().filter(belongs).cloned());
    }
    set(&mut result, "servers", Value::Array(new_servers));

    let mut replace_traffic_rules = false;
    let mut replace_dns_rules = false;
    if sel(BackupCategory::CustomRules) || sel(BackupCategory::DnsRules) {
        let normalized = normalize_policy_backup(backup);
        let traffic = arr_len(&normalized, "trafficRules");
        let dns = arr_len(&normalized, "dnsRules");
        let standalone = standalone_rule_category(backup, traffic, dns).filter(|_| {
            SHARED_RULE_TABLES
                .into_iter()
                .any(|key| arr_len(backup, key) > 0)
        });

        // 流量规则独立整类替换；旧字段同步为回滚兼容镜像。
        if sel(BackupCategory::CustomRules) {
            if traffic > 0 {
                replace_traffic_rules = true;
                let policies = arr_or_empty(&normalized, "trafficRules");
                set(&mut result, "trafficRules", policies.clone());
                set(&mut result, "policyRules", policies.clone());
                set(&mut result, "customRules", policies);
                set(
                    &mut result,
                    "routeRuleOrder",
                    arr_or_empty(&normalized, "routeRuleOrder"),
                );
            } else if standalone != Some(BackupCategory::CustomRules) {
                skipped.push(BackupCategory::CustomRules);
            }
        }

        // DNS 规则拥有独立生命周期；旧共享备份先在内存中拆分再导入。
        if sel(BackupCategory::DnsRules) {
            if dns > 0 {
                replace_dns_rules = true;
                set(
                    &mut result,
                    "dnsRules",
                    arr_or_empty(&normalized, "dnsRules"),
                );
                set(
                    &mut result,
                    "dnsRuleOrder",
                    arr_or_empty(&normalized, "dnsRuleOrder"),
                );
            } else if standalone != Some(BackupCategory::DnsRules) {
                skipped.push(BackupCategory::DnsRules);
            }
        }

        // When either plane stays local, keep its dependencies and reject a
        // different definition for the same ID. Both planes being selected
        // is insufficient: their rule rows must actually be replaced.
        let replace_both = replace_traffic_rules && replace_dns_rules;
        if replace_traffic_rules || replace_dns_rules || standalone.is_some_and(sel) {
            for key in SHARED_RULE_TABLES {
                let Some(incoming) = backup.get(key).filter(|value| value.is_array()) else {
                    continue;
                };
                if replace_both && key != "networkProfiles" {
                    let restored = if key == "ruleResources" {
                        portable_rule_resources(incoming.clone())
                    } else {
                        incoming.clone()
                    };
                    set(&mut result, key, restored);
                } else if let Some(rows) = incoming.as_array() {
                    merge_dependency_rows(&mut result, key, rows, replace_both, &mut conflicts);
                }
            }
        }
    }

    // DNS Server / Group / 默认解析策略独立成类；策略规则选中且备份显式带资源时自动闭包导入。
    let dns_selected =
        sel(BackupCategory::DnsResources) || (replace_dns_rules && has_dns_resources(backup));
    if dns_selected {
        if has_dns_resources(backup) {
            set(
                &mut result,
                "dnsServers",
                arr_or_empty(backup, "dnsServers"),
            );
            set(
                &mut result,
                "dnsServerGroups",
                arr_or_empty(backup, "dnsServerGroups"),
            );
            if let Some(v) = backup.get("dnsDefaults").filter(|value| value.is_object()) {
                set(&mut result, "dnsDefaults", v.clone());
            }
            // Old DNS backups carry the historical domestic fallback. Materialize
            // it now: selective restore is saved directly, without the load chain.
            if crate::migrate::migrate_real_query_fallback_action(&mut result) {
                // Match load-time protected-resource migration for sparse old backups.
                crate::migrate::migrate_builtin_dns_resources(&mut result);
            }
        } else {
            skipped.push(BackupCategory::DnsResources);
        }
    }

    // A standalone classification snapshot replaces presentation state only.
    if sel(BackupCategory::AppRules) {
        let categories = app_categories(backup);
        if arr_len(backup, "appRules") > 0 {
            set(&mut result, "appRules", backup["appRules"].clone());
            if let Some(v) = backup.get("appRulesSeeded") {
                set(&mut result, "appRulesSeeded", v.clone());
            }
            if let Some(presets) = backup
                .get("customAppPresets")
                .filter(|value| value.is_array())
            {
                set(&mut result, "customAppPresets", presets.clone());
            }
        } else if let Some(presets) = backup
            .get("customAppPresets")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
        {
            merge_dependency_rows(
                &mut result,
                "customAppPresets",
                presets,
                false,
                &mut conflicts,
            );
        } else if categories.is_none() {
            skipped.push(BackupCategory::AppRules);
        }
        if let Some(categories) = categories {
            set(&mut result, "appCategories", categories.clone());
        }
    }

    if !conflicts.is_empty() {
        return MergeOutcome {
            config: current.clone(),
            skipped: Vec::new(),
            conflicts: conflicts.into_iter().collect(),
        };
    }

    // meshRouting is a portable policy preview only. No pure merge can bind
    // foreign owner serverIds to this machine's identity epochs or retire old
    // owner scope; the runtime restore gate rejects a selected meshRouting
    // before any other category is written. Older backups without this class
    // are an empty skip, never a command to clear local policy.
    if sel(BackupCategory::MeshRouting)
        && backup.get("meshRouting").is_none()
        && backup.get("meshRoutePolicy").is_none()
    {
        skipped.push(BackupCategory::MeshRouting);
    }

    // generalSettings：排除法覆盖所有非数据键
    if sel(BackupCategory::GeneralSettings) {
        let mut applied = false;
        if let Some(m) = backup.as_object() {
            let pairs: Vec<(String, Value)> = m
                .iter()
                .filter(|(k, _)| is_general_key(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (k, v) in pairs {
                set(&mut result, &k, v);
                applied = true;
            }
        }
        if !applied {
            skipped.push(BackupCategory::GeneralSettings);
        }
    }

    // 导入节点类后选中节点可能已不在新 servers → 主动归零（validate_config 对失效 selectedServerId 是 Err、
    // 非归零，不兜底会令整份导入失败）。null 与 direct/block 哨兵不动 —— 哨兵压根不是节点 id，
    // 拿它去 servers 里找必然找不到，归零会把用户选的「直连 / 阻断」出口在导入备份时静默改掉。
    let selected_id = result
        .get("selectedServerId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(id) = selected_id {
        let still_exists = servers(&result)
            .iter()
            .any(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str()));
        if !id.is_empty() && !is_sentinel_selection(Some(&id)) && !still_exists {
            set(&mut result, "selectedServerId", Value::Null);
        }
    }
    // 选择意图跟着走：导入订阅类后它指向的订阅可能已被整类替换掉。
    if let Some(object) = result.as_object_mut() {
        crate::sanitize::sanitize_selection_intent(object);
    }

    MergeOutcome {
        config: result,
        skipped,
        conflicts: Vec::new(),
    }
}

fn merge_dependency_rows(
    config: &mut Value,
    key: &str,
    incoming: &[Value],
    replace_conflicts: bool,
    conflicts: &mut BTreeSet<String>,
) {
    if incoming.is_empty() {
        return;
    }
    let mut merged = config
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    for row in incoming {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let local = merged
            .iter_mut()
            .find(|entry| entry["id"].as_str() == Some(id));
        match local {
            Some(local) if replace_conflicts => *local = row.clone(),
            Some(local) if *local == *row => {}
            Some(local)
                if key == "customAppPresets"
                    && matches!(
                        (CustomAppPreset::deserialize(&*local), CustomAppPreset::deserialize(row)),
                        (Ok(existing), Ok(imported)) if existing == imported
                    ) => {}
            Some(local)
                if key == "ruleResources"
                    && rule_resource_definition(local) == rule_resource_definition(row) => {}
            Some(_) => {
                conflicts.insert(format!("{key}:{id}"));
            }
            None if key == "ruleResources" => merged.push(portable_rule_resource(row.clone())),
            None => merged.push(row.clone()),
        }
    }
    set(config, key, Value::Array(merged));
}

fn set(target: &mut Value, key: &str, value: Value) {
    if let Some(m) = target.as_object_mut() {
        m.insert(key.to_string(), value);
    }
}

fn arr_or_empty(src: &Value, key: &str) -> Value {
    match src.get(key) {
        Some(v @ Value::Array(_)) => v.clone(),
        _ => Value::Array(Vec::new()),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 备份文件格式 + 跨平台 sanitize + 摘要（backup-handlers.ts 的纯逻辑部分）
// ════════════════════════════════════════════════════════════════════════════

/// 备份文件版本。1.2 增加独立 trafficRules/dnsRules 类；解析器继续兼容 1.0/1.1/裸配置。
pub const BACKUP_FILE_VERSION: &str = "1.2";

/// Counts refer to the preview, not to the local configuration or the selected categories.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct BackupRuleChanges {
    pub adjusted: usize,
    pub skipped: usize,
}

/// 解析结果：目标平台可导入的数据和预览时的兼容性调整。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBackup {
    /// 备份里的 config（选择性导出后可能只含部分类别字段）。
    pub config: Value,
    /// 导出平台。旧备份没有此字段，按本机可用的条件恢复。
    pub platform: Option<String>,
    pub rule_changes: BackupRuleChanges,
}

/// 解析备份文件内容。上游 `parseBackupContent`。
///
/// 兼容新格式 `{version, config}` 与**旧版直接导出的裸 UserConfig**（以 `servers` 存在为标志）。
/// 错误码原样对齐 TS（`invalid_json` / `invalid_format`），前端按码出文案。
///
/// # Errors
/// 坏 JSON → `invalid_json`；既非新格式也非旧格式 → `invalid_format`。
pub fn parse_backup_content(raw: &str) -> Result<ParsedBackup, &'static str> {
    parse_backup_value(serde_json::from_str(raw).map_err(|_| "invalid_json")?)
}

/// Parse an already decoded backup without cloning its configuration tree.
///
/// # Errors
/// Returns `invalid_format` when neither supported backup shape is present.
pub fn parse_backup_value(parsed: Value) -> Result<ParsedBackup, &'static str> {
    parse_backup_for_platform(parsed, std::env::consts::OS)
}

fn parse_backup_for_platform(
    mut parsed: Value,
    target: &str,
) -> Result<ParsedBackup, &'static str> {
    let (mut config, platform) = if truthy(parsed.get("version")) && truthy(parsed.get("config")) {
        let platform = parsed
            .get("platform")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Transfer the potentially large tree; do not duplicate it while the input
        // and wrapper are still alive. The truthiness/legacy format rules are unchanged.
        (
            parsed.get_mut("config").expect("checked config").take(),
            platform,
        )
    } else if parsed.get("servers").is_some() {
        // 旧版直接导出的 UserConfig（TS 判据 `parsed.servers !== undefined`）
        (parsed, None)
    } else {
        return Err("invalid_format");
    };
    discard_backup_empty_ssids(&mut config);
    let rule_changes = project_backup_rules(&mut config, platform.as_deref(), target);
    Ok(ParsedBackup {
        config,
        platform,
        rule_changes,
    })
}

// Project only the imported copy, before category detection. Both preview and apply
// start here, so filtering the last rule cannot erase the target's existing rules.
fn project_backup_rules(
    config: &mut Value,
    source: Option<&str>,
    target: &str,
) -> BackupRuleChanges {
    let mut changes = BackupRuleChanges::default();
    let Some(root) = config.as_object_mut() else {
        return changes;
    };
    let supports_devices = is_source_device_match_supported(target);
    let platform = Platform::parse(target);
    let same = source.is_none_or(|s| Platform::parse(s) == platform);
    let android = platform == Platform::Android;
    let desktop_processes =
        same && matches!(platform, Platform::Mac | Platform::Win | Platform::Linux);
    if !desktop_processes
        && root
            .remove("bypassProcesses")
            .is_some_and(|v| v.as_array().is_some_and(|list| !list.is_empty()))
    {
        changes.skipped += 1;
    }
    // Linux-only MAC filtering belongs to the ingress, not to the route rules.
    // A temporary change of takeover mode is not a reason to remove it on Linux.
    if !is_tun_mac_filter_supported(target) {
        if let Some(tun) = root.get_mut("tunConfig").and_then(Value::as_object_mut) {
            let mode = tun.remove("macFilterMode");
            let list = tun.remove("macFilterList");
            if mode.is_some_and(|m| !m.is_null())
                || list.is_some_and(|v| v.as_array().is_some_and(|l| !l.is_empty()))
            {
                changes.skipped += 1;
                if tun.is_empty() {
                    root.remove("tunConfig");
                }
            }
        }
    }

    // Older backups may contain compatibility mirrors. Only the authoritative
    // rows contribute to the preview. Merge rebuilds the mirrors from these rows.
    let traffic_key = ["trafficRules", "policyRules", "customRules"]
        .into_iter()
        .find(|key| root.get(*key).is_some_and(Value::is_array));
    for key in traffic_key.into_iter().chain(["dnsRules"]) {
        let Some(rows) = root.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = rows.len();
        rows.retain_mut(|row| {
            let identity = |v: &Value| {
                matches!(
                    v["type"].as_str(),
                    Some("processName" | "processPath" | "sourceMac" | "sourceHostname")
                )
            };
            // A non-empty list wins over a stale first-condition mirror.
            let conditions = row["conditions"].as_array().filter(|v| !v.is_empty());
            if let Some(items) = conditions {
                if !identity(row) && !items.iter().any(identity) {
                    return true;
                }
                let (kind, values) = (items[0]["type"].clone(), items[0]["values"].clone());
                row["type"] = kind;
                row["values"] = values;
            } else if !identity(row) {
                return true;
            }
            let has = |kind: &str| match row["conditions"].as_array().filter(|v| !v.is_empty()) {
                Some(list) => list.iter().any(|c| c["type"] == kind),
                None => row["type"] == kind,
            };
            let process = has("processName") || has("processPath");
            let device = has("sourceMac") || has("sourceHostname");
            if !process && !device {
                return true;
            }
            // DNS cannot match these predicates. Dropping only one arm would
            // make a previously invalid DNS action eligible.
            if key == "dnsRules" || !crate::migrate::is_traffic_rule(row) {
                return false;
            }
            if (!process || desktop_processes) && (!device || supports_devices) {
                return true;
            }
            let Ok(mut rule) = Rule::deserialize(&*row) else {
                return false;
            };
            // A desktop executable such as chrome.exe is never a package alias.
            if !desktop_processes
                && !retain_supported_process_conditions(&mut rule, android && same)
            {
                return false;
            }
            if device
                && !supports_devices
                && !retain_rule_conditions(&mut rule, |c| {
                    !matches!(c.type_field, RuleType::SourceMac | RuleType::SourceHostname)
                })
            {
                return false;
            }
            let next = serde_json::json!(rule);
            if ["type", "values", "conditions"]
                .iter()
                .any(|k| next[*k] != row[*k])
            {
                changes.adjusted += 1;
                *row = next;
            }
            true
        });
        changes.skipped += before - rows.len();
    }
    if let Some(key) = traffic_key {
        crate::migrate::prune_rule_order(root, "routeRuleOrder", key);
    }
    crate::migrate::prune_rule_order(root, "dnsRuleOrder", "dnsRules");

    // Built-in app IDs resolve through the destination's preset table. Never
    // infer an application ID, a process or a domain from a custom display name.
    let Some(presets) = root
        .get_mut("customAppPresets")
        .and_then(Value::as_array_mut)
    else {
        return changes;
    };
    let mut dropped = BTreeSet::new();
    presets.retain_mut(|row| {
        let remove_process = !desktop_processes && arr_len(row, "processNames") > 0;
        let remove_package = !android && arr_len(row, "packageNames") > 0;
        let Some(fields) = row.as_object_mut() else {
            return true;
        };
        if !desktop_processes {
            fields.remove("processNames");
        }
        if !android {
            fields.remove("packageNames");
        }
        if ["geositeTags", "geoipTags", "processNames", "packageNames"]
            .iter()
            .any(|key| arr_len(row, key) > 0)
        {
            if remove_process || remove_package {
                changes.adjusted += 1;
            }
            return true;
        }
        let Some(id) = row["id"].as_str() else {
            return true;
        };
        if get_app_preset(id, &[]).is_none() {
            dropped.insert(id.to_owned());
            changes.skipped += 1;
        }
        false
    });
    if let Some(rules) = root.get_mut("appRules").and_then(Value::as_array_mut) {
        rules.retain(|rule| {
            !rule["appId"]
                .as_str()
                .is_some_and(|id| dropped.contains(id))
        });
    }
    changes
}

fn discard_backup_empty_ssids(config: &mut Value) {
    if let Some(Value::Array(profiles)) = config.get_mut("networkProfiles") {
        for profile in profiles {
            crate::sanitize::discard_empty_profile_ssids(profile);
        }
    }
}

/// 将备份里当前设备不存在的网卡绑定回退为「自动 / 继承」。
///
/// 该处理只覆盖本次实际导入（且未被空跳过）的类别，避免导入一类数据时改动本机其它类别：
/// - `generalSettings`：全局直连 / 代理默认网卡；
/// - `subscriptions`：订阅级代理网卡及订阅展开节点；
/// - `manualNodes` / `meshNodes`：对应节点自己的网卡覆盖。
///
/// `available_interfaces` 必须包含当前设备**所有已发现接口**（包括暂时 down 的接口）。接口只是 down
/// 不应在导入时丢失配置；运行期再由启动门禁阻止静默改走其它出口。调用方若枚举失败，应跳过本函数，
/// 不能把「枚举结果为空」误判成「所有绑定都失效」。返回被清除的绑定数量，供导入预览与完成提醒使用。
pub fn sanitize_unavailable_interface_bindings(
    config: &mut Value,
    available_interfaces: &BTreeSet<String>,
    categories: &[BackupCategory],
) -> usize {
    if available_interfaces.is_empty() {
        return 0;
    }

    fn clear_missing(
        object: &mut Map<String, Value>,
        key: &str,
        available: &BTreeSet<String>,
    ) -> usize {
        let missing = object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|name| !name.is_empty() && !available.contains(name));
        if missing {
            object.remove(key);
            1
        } else {
            0
        }
    }

    let selected = |category| categories.contains(&category);
    let mut cleared = 0;

    if selected(BackupCategory::GeneralSettings) {
        if let Some(defaults) = config
            .get_mut("networkInterfaces")
            .and_then(Value::as_object_mut)
        {
            cleared += clear_missing(defaults, "direct", available_interfaces);
            cleared += clear_missing(defaults, "proxy", available_interfaces);
            if defaults.is_empty() {
                if let Some(root) = config.as_object_mut() {
                    root.remove("networkInterfaces");
                }
            }
        }
    }

    if selected(BackupCategory::Subscriptions) {
        if let Some(subscriptions) = config
            .get_mut("subscriptions")
            .and_then(Value::as_array_mut)
        {
            for subscription in subscriptions {
                if let Some(object) = subscription.as_object_mut() {
                    cleared += clear_missing(object, "proxyBindInterface", available_interfaces);
                }
            }
        }
    }

    if let Some(nodes) = config.get_mut("servers").and_then(Value::as_array_mut) {
        for node in nodes {
            let category = classify_server(node).as_backup();
            if selected(category) {
                if let Some(object) = node.as_object_mut() {
                    cleared += clear_missing(object, "bindInterface", available_interfaces);
                }
            }
        }
    }

    cleared
}

/// 用于备份预览的配置摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub server_count: usize,
    pub manual_server_count: usize,
    pub mesh_server_count: usize,
    pub subscription_count: usize,
    pub rule_count: usize,
    pub rule_set_count: usize,
    pub app_rule_count: usize,
}

/// 构建摘要。上游 `buildBackupInfo`。
#[must_use]
pub fn build_backup_info(config: &Value) -> BackupInfo {
    BackupInfo {
        server_count: servers(config).len(),
        manual_server_count: count_nodes(config, NodeCategory::Manual),
        mesh_server_count: count_nodes(config, NodeCategory::Mesh),
        subscription_count: arr_len(config, "subscriptions"),
        rule_count: backup_rule_counts(config).0,
        rule_set_count: arr_len(config, "customRuleSets"),
        app_rule_count: arr_len(config, "appRules"),
    }
}

#[cfg(test)]
mod tests;
