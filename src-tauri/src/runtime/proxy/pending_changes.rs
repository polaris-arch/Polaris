//! 待应用节点差集（pull `proxy:getPendingChanges` + push `event:proxyPendingChanges`）与
//! 延迟配置删除 journal 消费。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Arc;

use polaris_config_engine::builder::custom_rule_files::{
    build_custom_rule_files, custom_rule_file_base,
};
use polaris_config_engine::builder::helpers::{effective_app_rules, effective_custom_rules};
use polaris_config_engine::builder::orchestration::config_generation_norm;
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::auto_select::AutoSelectTarget;
use polaris_config_engine::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};
use polaris_config_engine::user_config::rule::RuleAction;
use polaris_config_engine::user_config::ProxyMode;
use polaris_helper_proto::Platform;
use serde_json::Value;

use crate::runtime::config::{DeferredConfigDeletion, SavedCommitError};
use crate::runtime::node_fingerprints;

use super::runtime_config::{
    user_config_for_runtime_comparison, with_listener_ports, AutomaticConfigEditScope,
};
use super::startup::server_ids;
use super::ProxyRuntime;

/// **待应用差集**（前端契约 `PendingNodeChanges`，camelCase 单词字段无需 rename）。
///
/// pull（`proxy:getPendingChanges`）与 push（`event:proxyPendingChanges`）**返回同一个结构**——
/// 没有适配层，两路同构是类型级事实而非靠测试维持（设计 SoT §2.3.2 / T2-7）。
///
/// 三字段的语义（SoT §2.3.1，旧契约 `{added, updated, deleted}` 已废，理由见 Q6）：
///
/// | 字段 | 定义 | 为什么不是旧的那个 |
/// |---|---|---|
/// | `added` | `new_ids − old_ids`：磁盘 config 有、起核快照无 = 未入运行核的新节点 | 语义本就正确，原样保留 |
/// | `modified` | 两侧都有、但 [`modified_fingerprint`]（**全维**）不等 = 核里跑的已不是当前配置 | 旧的 `updated` 是 `old ∩ new` = **全部存活 id**，与「改没改过」无关；id-only diff 在原理上就测不出「改」。修语义 = 换实现，那就该换名字 |
/// | `removed` | `old_ids − new_ids`：起核快照有、磁盘 config 无 = 已删但运行核仍持有 | 原 `deleted` 改名。旧字段语义正确但前端从不消费，通道先接好；U-2（Defer 腿是否扩到「未引用节点的增/改/删均 defer」）未拍板前它多为瞬态 |
///
/// `modified` 与测速 dirty 集的关系是 **`dirty ⊆ modified`**（全维 ⊇ 5 维），不是相等 ——
/// 二者回答的是两个问题，见 [`node_fingerprints`] 模块文档。
/// 这条包含关系正是「测速说 dirty、bar 上却没有那个节点」在结构上不可能再发生的保证。
///
/// [`modified_fingerprint`]: crate::runtime::node_fingerprints::modified_fingerprint
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChangesSummary {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    /// 本次运行核起来之后，是否有被「保存只持久化」延后、因而**没进核**的结构性变更。
    ///
    /// 三个节点数组回答不了这件事：`mixedPort` / TUN / DNS 这类改动一个节点都不动，
    /// 差集恒空却确实需要重启才生效。少了这一位，「保存」在条上就是完全无痕的
    /// —— 与本仓刚收口的「第四类重启」同一种静默。
    ///
    /// 真值来源是已应用 `current_config` 与磁盘 D 的有效生成投影、外化文件及规则 selector 目标。
    /// 起核快照只作节点身份分母：规则热切后它会落后于已应用 R，不能用于本字段。
    pub restart_deferred: bool,
    pub pending_apply: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_settings_revert_token: Option<String>,
    /// Only a contended preview needs a later read. Other missing tokens are intentional.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub saved_settings_revert_busy: bool,
    /// Display-only summaries of saved changes against the same accepted runtime baseline.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub config_changes: Vec<PendingConfigChange>,
    /// Independent original native owners; K/D equality and host acceptance
    /// cannot discharge a verified physical listener-retirement failure.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub native_retirements: Vec<super::runtime_config::NativeRetirementDebt>,
}

/// Read by `SystemStart.kt`: the tile and widgets start the last core while Rust is not running,
/// so this file tells them whether `config.json` is still the configuration that core ran.
#[cfg(target_os = "android")]
const QUICK_CONNECT_FILE: &str = "quick-connect.json";

#[cfg(any(target_os = "android", test))]
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QuickConnect {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) node: Option<String>,
    pub(super) auto: bool,
    pub(super) proxy_mode: String,
    /// SHA-256 of `config.json`; absent while any saved change is not running yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) config_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PendingConfigChange {
    ScopedExitRoute,
    Exit {
        before: PendingExit,
        after: PendingExit,
    },
    Setting {
        field: String,
        before: Option<Value>,
        after: Option<Value>,
    },
    Rules {
        field: &'static str,
        added: usize,
        modified: usize,
        removed: usize,
        reordered: bool,
        #[serde(rename = "addedName", skip_serializing_if = "Option::is_none")]
        added_name: Option<String>,
        #[serde(rename = "modifiedName", skip_serializing_if = "Option::is_none")]
        modified_name: Option<String>,
        #[serde(rename = "removedName", skip_serializing_if = "Option::is_none")]
        removed_name: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PendingExit {
    Direct,
    Block,
    Auto,
    Unselected,
    Node { name: Option<String> },
}

fn pending_display_name(name: &str) -> Option<String> {
    let name = name.trim();
    // Only explicitly named objects are shown. Skip names that resemble addresses or credentials.
    (!name.is_empty()
        && name.chars().count() <= 120
        && !name.contains(['@', '/', '\\', '?', '=', ':', '.', '%', '#'])
        && !name.chars().any(char::is_control))
    .then(|| name.to_owned())
}

fn pending_exit(config: &Value) -> PendingExit {
    if polaris_store::auto_select::enabled(config)
        && polaris_store::auto_select::target(config).is_some()
    {
        return PendingExit::Auto;
    }
    match config.get("selectedServerId").and_then(Value::as_str) {
        Some(DIRECT_SERVER_ID) => PendingExit::Direct,
        Some(BLOCK_SERVER_ID) => PendingExit::Block,
        None => PendingExit::Unselected,
        Some(id) => {
            let name = config["servers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|server| server.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|server| server["name"].as_str())
                .and_then(pending_display_name);
            PendingExit::Node { name }
        }
    }
}

/// 与 `generate_rule_selectors` 同一组有效性判据。按规则记录节点和自动优选目标，
/// 因为生成投影中的目标集合看不见两条规则互换同一组目标。
fn effective_rule_selector_targets(
    config: &UserConfig,
) -> BTreeMap<String, (Option<String>, Option<AutoSelectTarget>)> {
    if config.proxy_mode != ProxyMode::Smart {
        return BTreeMap::new();
    }
    let mut targets = BTreeMap::new();
    for rule in effective_custom_rules("smart", config.effective_traffic_rules()) {
        if rule.enabled && rule.route_action() == Some(RuleAction::Proxy) {
            targets.insert(
                format!("custom:{}", rule.id),
                (
                    rule.route_target_server_id().map(str::to_owned),
                    rule.route_target_auto_select().cloned(),
                ),
            );
        }
    }
    for rule in effective_app_rules(
        config.app_routing_enabled != Some(false),
        "smart",
        &config.app_rules,
    ) {
        if rule.enabled && rule.action == RuleAction::Proxy {
            targets.insert(
                format!("app:{}", rule.app_id),
                (rule.target_server_id, rule.target_auto_select),
            );
        }
    }
    targets
}

/// `Some` means the host or typed non-node difference is known. The old atomic marker
/// remains a conservative fallback only when neither projection can decide.
fn non_node_runtime_debt(
    applied: &Value,
    disk: &Value,
    platform: Platform,
    details: Option<&mut Vec<PendingConfigChange>>,
) -> Option<bool> {
    let host_dns = super::dns_takeover::host_dns_takeover_changed(platform, applied, disk);
    let tailnet = super::tailnet_rules::tailnet_generation_identity(applied)
        != super::tailnet_rules::tailnet_generation_identity(disk);
    if (host_dns || tailnet) && details.is_none() {
        return Some(true);
    }
    let (Ok(applied_config), Ok(disk_config)) = (
        user_config_for_runtime_comparison(applied.clone(), platform),
        user_config_for_runtime_comparison(disk.clone(), platform),
    ) else {
        return (host_dns || tailnet).then_some(true);
    };
    let no_servers = BTreeSet::new();
    let before = config_generation_norm(&applied_config, Some(&no_servers));
    let after = config_generation_norm(&disk_config, Some(&no_servers));
    if details.is_none() && before != after {
        return Some(true);
    }
    let files_before = build_custom_rule_files(&applied_config);
    let files_after = build_custom_rule_files(&disk_config);
    let targets_before = effective_rule_selector_targets(&applied_config);
    let targets_after = effective_rule_selector_targets(&disk_config);
    let files_changed = files_before != files_after;
    let targets_changed = targets_before != targets_after;
    let pending = host_dns || tailnet || before != after || files_changed || targets_changed;
    let Some(details) = details.filter(|_| pending) else {
        return Some(pending);
    };
    if let (Ok(Value::Object(before)), Ok(Value::Object(after))) =
        (serde_json::from_str(&before), serde_json::from_str(&after))
    {
        let groups = [
            ("trafficRules", "id", "custom:"),
            ("dnsRules", "id", ""),
            ("appRules", "appId", "app:"),
            ("networkProfiles", "id", ""),
        ];
        for (field, id_field, target_prefix) in groups {
            let old_rows = before
                .get(field)
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let new_rows = after
                .get(field)
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let order = |key: &str| before.get(key) != after.get(key);
            let order_changed = match field {
                "trafficRules" => order("routeRuleOrder"),
                "dnsRules" => order("dnsRuleOrder"),
                _ => false,
            };
            let group_targets_changed = targets_changed && !target_prefix.is_empty();
            let group_files_changed = files_changed && field == "trafficRules";
            if old_rows == new_rows
                && !order_changed
                && !group_targets_changed
                && !group_files_changed
            {
                continue;
            }
            let old_ids = rule_ids(old_rows, id_field);
            let new_ids = rule_ids(new_rows, id_field);
            let added: BTreeSet<_> = new_ids
                .keys()
                .filter(|id| !old_ids.contains_key(*id))
                .copied()
                .collect();
            let removed: BTreeSet<_> = old_ids
                .keys()
                .filter(|id| !new_ids.contains_key(*id))
                .copied()
                .collect();
            let modified: BTreeSet<_> = old_ids
                .iter()
                .filter(|(id, row)| {
                    let Some(new_row) = new_ids.get(*id) else {
                        return false;
                    };
                    if *row != new_row {
                        return true;
                    }
                    if group_targets_changed {
                        let key = format!("{target_prefix}{id}");
                        if targets_before.get(&key) != targets_after.get(&key) {
                            return true;
                        }
                    }
                    group_files_changed
                        && [".json", ".dns.json"].iter().any(|suffix| {
                            let name = format!("{}{suffix}", custom_rule_file_base(id));
                            files_before.get(&name) != files_after.get(&name)
                        })
                })
                .map(|(&id, _)| id)
                .collect();
            let reordered = order_changed
                || (added.is_empty()
                    && removed.is_empty()
                    && modified.is_empty()
                    && old_rows != new_rows);
            if !(added.is_empty() && modified.is_empty() && removed.is_empty()) || reordered {
                let (mut added_name, mut modified_name) = (None, None);
                for (id, name) in pending_object_names(&disk_config, disk, field) {
                    if added_name.is_none() && added.contains(id) {
                        added_name = pending_display_name(name);
                    } else if modified_name.is_none() && modified.contains(id) {
                        modified_name = pending_display_name(name);
                    }
                    if (added.is_empty() || added_name.is_some())
                        && (modified.is_empty() || modified_name.is_some())
                    {
                        break;
                    }
                }
                let removed_name = (!removed.is_empty())
                    .then(|| {
                        pending_object_names(&applied_config, applied, field)
                            .filter(|(id, _)| removed.contains(id))
                            .find_map(|(_, name)| pending_display_name(name))
                    })
                    .flatten();
                details.push(PendingConfigChange::Rules {
                    field,
                    added: added.len(),
                    modified: modified.len(),
                    removed: removed.len(),
                    reordered,
                    added_name,
                    modified_name,
                    removed_name,
                });
            }
        }
        // These keys come from the typed config projection, which has no flattened user data.
        let fields: BTreeSet<_> = before
            .keys()
            .chain(after.keys())
            .map(String::as_str)
            .chain(["dnsConfig"])
            .collect();
        for field in fields {
            if matches!(field, "routeRuleOrder" | "dnsRuleOrder")
                || groups.iter().any(|&(key, _, _)| key == field)
            {
                continue;
            }
            if before.get(field) != after.get(field) || field == "dnsConfig" && host_dns {
                details.push(PendingConfigChange::Setting {
                    field: field.to_owned(),
                    before: pending_public_value(field, before.get(field)),
                    after: pending_public_value(field, after.get(field)),
                });
            }
        }
    }
    Some(true)
}

fn rule_ids<'a>(rows: &'a [Value], field: &str) -> BTreeMap<&'a str, &'a Value> {
    rows.iter()
        .filter_map(|row| Some((row.get(field)?.as_str()?, row)))
        .collect()
}

fn pending_object_names<'a>(
    config: &'a UserConfig,
    raw: &'a Value,
    field: &str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let rules = (field == "trafficRules")
        .then(|| config.effective_traffic_rules())
        .into_iter()
        .flatten()
        .filter_map(|rule| Some((rule.id.as_str(), rule.remarks.as_deref()?)));
    // The runtime projection intentionally discards environment labels.
    let profiles = (field == "networkProfiles")
        .then(|| raw.get(field)?.as_array())
        .flatten()
        .into_iter()
        .flatten()
        .filter_map(|profile| Some((profile.get("id")?.as_str()?, profile.get("name")?.as_str()?)));
    rules.chain(profiles)
}

fn pending_public_value(field: &str, value: Option<&Value>) -> Option<Value> {
    let value = value?;
    let public = match field {
        "mixedPort" | "httpPort" => value
            .as_u64()
            .is_some_and(|port| port <= u64::from(u16::MAX)),
        "proxyMode" => matches!(value.as_str(), Some("direct" | "smart" | "global")),
        "proxyModeType" => matches!(value.as_str(), Some("systemProxy" | "tun" | "manual")),
        "logLevel" => matches!(
            value.as_str(),
            Some("trace" | "debug" | "info" | "warn" | "error" | "fatal" | "panic")
        ),
        "allowLan"
        | "enableIPv6"
        | "singboxDashboard"
        | "tlsFragment"
        | "blockQuic"
        | "blockBrowserDoh"
        | "fakeIpFilter"
        | "bypassLAN"
        | "appRoutingEnabled"
        | "interruptConnectionsOnSwitch"
        | "disableLogFile" => value.is_boolean(),
        _ => false,
    };
    public.then(|| value.clone())
}

impl ProxyRuntime {
    /// **R2 待应用差集 PUSH**：把 [`pending_changes`](Self::pending_changes) 原样推给 UI
    /// （`event:proxyPendingChanges`）。
    ///
    /// **无适配层**（SoT §2.3.2 / T2-7）：pull 与 push 返回同一个 [`PendingChangesSummary`]，
    /// 「两路同构」是类型级事实而非靠测试维持。收口前这里曾丢弃 `updated`/`deleted` 并把 `modified`
    /// 硬编码成空 —— 那正是「测速说这个节点已编辑未生效，而 pending-bar 上根本没有它」的成因。
    ///
    /// # 接线不变式：差集有**两侧**，两侧都得推
    ///
    /// `pending_changes()` = f(分子: `config.current()`，节点分母: `startup_snapshot` +
    /// `switch_snapshot`，非节点分母: 已应用 `current_config`)。解析失败才保守使用
    /// `restart_deferred` 标记。**任一侧被改写都改变差集**，故 PUSH 必须挂在两侧各自的写入点上：
    ///
    /// - **分子**（配置变了）→ [`switch_mode_with`](Self::switch_mode_with) 尾。
    /// - **分母**（运行核换了）→ [`start`](Self::start) 成功收口与 [`stop_inner`](Self::stop_inner)
    ///   拆除腿。启动侧刻意等完整接管事务落定再推，避免 UI 在系统代理写入期间提前探活。
    ///
    /// 只挂分子那一侧曾是本缺陷的根因：后端自驱的重启（去抖 / 「立即应用」/ drain / 崩溃自愈）
    /// 落地后差集其实已清，但没人说 —— 而前端的 pull 兜底挂在 `event:proxyStarted`/`Stopped`，
    /// 那两个事件**只由命令层**发（`commands/proxy.rs`），内部驱动的重启一个都不发。
    /// 由 `pending_changes_push_is_wired_on_both_sides_of_the_diff` 钉住。
    ///
    /// emitter 未接线（单测 / setup 前极早期）→ 静默跳过，绝不打断调用腿（同 [`invalidate_unlock_cache`] 范式）。
    ///
    /// [`invalidate_unlock_cache`]: Self::invalidate_unlock_cache
    pub(crate) fn push_pending_changes(&self) {
        self.runtime_apply_events.send_modify(|_| {});
        if let Some(emitter) = self.error_emitter.get() {
            emitter.emit_pending_changes(&self.pending_changes_for_push(None));
        }
    }

    /// Ready publishes under the existing lifecycle fence. Reuse that claim
    /// instead of attempting to lock it again from the ready callback.
    pub(super) fn push_pending_changes_under_publication(
        &self,
        publication: &std::sync::MutexGuard<'_, ()>,
    ) {
        if let Some(emitter) = self.error_emitter.get() {
            emitter.emit_pending_changes(&self.pending_changes_for_push(Some(publication)));
        }
    }

    fn pending_changes_for_push(
        &self,
        publication: Option<&std::sync::MutexGuard<'_, ()>>,
    ) -> PendingChangesSummary {
        // Read the saved bytes before judging them: an edit landing in between leaves a digest
        // that no longer matches the file, which only sends the user to the App.
        #[cfg(target_os = "android")]
        let saved = std::fs::read(self.config.path()).unwrap_or_default();
        let summary = self.pending_changes_against_with_publication(None, publication);
        #[cfg(target_os = "android")]
        {
            if let Some(quick) = self.quick_connect(&saved, &summary) {
                if let Err(error) = self.save_quick_connect(&quick) {
                    log::warn!("写快捷连接状态失败：{error}");
                }
            }
            super::android_bridge::refresh_quick_controls();
        }
        summary
    }

    /// What the quick tile and widgets may show and reuse; `None` without a core of this process.
    #[cfg(any(target_os = "android", test))]
    pub(super) fn quick_connect(
        &self,
        saved: &[u8],
        summary: &PendingChangesSummary,
    ) -> Option<QuickConnect> {
        self.startup_snapshot.read().ok()?.as_ref()?;
        let applied = self.current_config_snapshot()?;
        let exit = pending_exit(&applied);
        let node = matches!(exit, PendingExit::Node { .. })
            .then(|| {
                let id = applied.get("selectedServerId")?;
                let servers = applied.get("servers")?.as_array()?;
                let server = servers.iter().find(|server| server.get("id") == Some(id))?;
                server.get("name")?.as_str().map(str::to_owned)
            })
            .flatten();
        // The summary hides an edit the App is still applying. Core replays its cached selector
        // at start, so the choice also has to be read back once in this run.
        let (executing, selecting, _) =
            self.config_edit_pending_observation(self.config.published_config().as_ref());
        let reusable = !summary.pending_apply
            && executing.is_none()
            && !selecting
            && self
                .selector_reconcile
                .is_calibrated(self.gate.generation());
        Some(QuickConnect {
            node,
            auto: exit == PendingExit::Auto,
            proxy_mode: applied
                .get("proxyMode")
                .and_then(Value::as_str)
                .unwrap_or("smart")
                .to_owned(),
            config_digest: reusable.then(|| polaris_updater::sha256_hex(saved)),
        })
    }

    #[cfg(target_os = "android")]
    fn save_quick_connect(&self, quick: &QuickConnect) -> Result<(), polaris_store::StoreError> {
        use polaris_store::fs::{ConfigFs, StdFs};
        let path = self.config.join(QUICK_CONNECT_FILE);
        let content = serde_json::to_string(quick)?;
        if StdFs.read_optional(&path)?.as_deref() == Some(content.as_str()) {
            return Ok(());
        }
        StdFs.write_atomic(&path, &content)
    }

    /// 取待应用节点差集（`proxy:getPendingChanges`）：当前 config 相对**起核快照**的增 / 改 / 删。
    ///
    /// 契约 = [`PendingChangesSummary`]（`{added, modified, removed}`），pull 与 push 同一个结构。
    ///
    /// # 基准与投影
    ///
    /// - **基准**：`startup_snapshot`（id 集）与 `switch_snapshot`（指纹表）—— 二者在起核就绪腿相隔 8 行
    ///   同置、停核腿相隔 8 行同清，是同一刻同一份配置的**孪生投影**，不是两个基准。
    ///   `modified` 的「旧」侧取 `switch_snapshot.fingerprints`（**不重算**）：重算等于把「运行核起于什么」
    ///   换成「磁盘上现在是什么」，那就恒等于空集了。
    /// - **投影**：`added`/`removed` 是 id 集差；`modified` 是**全维**指纹比对
    ///   （[`modified_fingerprint`](crate::runtime::node_fingerprints::modified_fingerprint)）。
    ///
    /// # 各腿的降级方向（全部保守：少显示，不虚报）
    ///
    /// - 核未运行 / 无 `startup_snapshot` → 全空差集（没有「运行核」这个分母，谈不上待应用）。
    /// - 有 `startup_snapshot` 但无 `switch_snapshot`（孪生对理论上不可能只剩一半）→ `added`/`removed`
    ///   照给，`modified` 空：拿不到起核那刻的指纹表就没有比对基准，宁可漏报也不猜。
    /// - 读当前 config 失败 → 回落到快照自身 ⇒ 三个集合全空（自己跟自己比）。
    ///
    /// 三个集合都**排序**后返回：`HashSet` 的迭代序每次进程都不同，不排序会让 UI 明细列表无故重排、
    /// 也让单测只能写成集合比较。排序成本 O(n log n)、n = 节点数，可忽略。
    pub fn pending_changes(&self) -> PendingChangesSummary {
        self.pending_changes_against(None)
    }

    /// The pre-save snapshot distinguishes this save's edits from earlier debt.
    pub(super) fn pending_changes_against(&self, desired: Option<&Value>) -> PendingChangesSummary {
        self.pending_changes_against_with_publication(desired, None)
    }

    fn pending_changes_against_with_publication(
        &self,
        desired: Option<&Value>,
        publication: Option<&std::sync::MutexGuard<'_, ()>>,
    ) -> PendingChangesSummary {
        // Without a startup snapshot the configuration diff has no denominator.
        // Independently proven native debt still survives until real stop-success
        // releases its original owner, including an interrupted lifecycle bump.
        let native_retirements = self.native_retirement_debts();
        let native_pending = !native_retirements.is_empty() || self.native_retirement_pending();
        let empty = || PendingChangesSummary {
            added: Vec::new(),
            modified: Vec::new(),
            removed: Vec::new(),
            restart_deferred: false,
            pending_apply: native_pending,
            saved_settings_revert_token: None,
            saved_settings_revert_busy: false,
            config_changes: Vec::new(),
            native_retirements: native_retirements.clone(),
        };
        // The runtime writer publishes accepted R and both node baselines
        // under this fence. D's cache value and revision were published together.
        // Sample the exact automatic owner before an accepted R can advance.
        let (
            snap,
            saved,
            snap_fps,
            applied,
            executing_scope,
            selection_owned,
            recovery_pending,
            baseline_pending,
            deferred,
        ) = {
            let _publication = publication
                .is_none()
                .then(|| self.gate.lock_generation_publication());
            let Some(snap) = self.startup_snapshot.read().ok().and_then(|g| g.clone()) else {
                return empty();
            };
            let saved = desired
                .is_none()
                .then(|| self.config.published_config())
                .flatten();
            let (executing, selection_owned, recovery) =
                self.config_edit_pending_observation(saved.as_ref());
            let fingerprints = self
                .switch_snapshot
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.fingerprints.clone()));
            let applied = self.current_config.read().ok().and_then(|g| g.clone());
            // A missing baseline with unresolved selector ownership can hide real saved work.
            let baseline_pending = desired.is_none()
                && fingerprints.is_none()
                && self.selector_reconcile.is_required();
            let deferred = self.restart_deferred.load(Ordering::SeqCst);
            (
                snap,
                saved,
                fingerprints,
                applied,
                executing,
                selection_owned,
                recovery,
                baseline_pending,
                deferred,
            )
        };
        let current = desired
            .or_else(|| saved.as_ref().map(|(value, _)| value))
            .unwrap_or(&snap);
        let executing_exact_edit = executing_scope.is_some();
        // Only unresolved differences require the user's action. The
        // admitted edit owns this exact revision until its native result.
        let (added, modified, removed) = if executing_exact_edit {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            let old_ids = server_ids(&snap);
            let new_ids = server_ids(current);
            let current_fps = node_fingerprints::modified_table_json(current);
            let mut added: Vec<_> = new_ids.difference(&old_ids).cloned().collect();
            let mut removed: Vec<_> = old_ids.difference(&new_ids).cloned().collect();
            let mut modified: Vec<_> = old_ids
                .intersection(&new_ids)
                .filter(|id| {
                    match (
                        snap_fps.as_ref().and_then(|snapshot| snapshot.get(*id)),
                        current_fps.get(*id),
                    ) {
                        (Some(old), Some(new)) => old != new,
                        // Missing effective fingerprints cannot prove a change.
                        _ => false,
                    }
                })
                .cloned()
                .collect();
            added.sort();
            modified.sort();
            removed.sort();
            (added, modified, removed)
        };
        // 显式选择只改磁盘 D 而目标不在当前核时，没有节点增/改/删也可能留下
        // selectedServerId 债。直接比 D/R 真值，切回运行出口后自然清掉，不污染“保存未应用”
        // 的独立 restart_deferred 标记。
        let selected_pending = !executing_exact_edit
            && !selection_owned
            && applied.as_ref().is_some_and(|runtime| {
                runtime
                    .get("selectedServerId")
                    .filter(|value| !value.is_null())
                    != current
                        .get("selectedServerId")
                        .filter(|value| !value.is_null())
            });
        let mut config_changes = Vec::new();
        if let Some(runtime) = applied
            .as_ref()
            .filter(|_| saved.is_some() && selected_pending)
        {
            let before = pending_exit(runtime);
            let after = pending_exit(current);
            config_changes.push(if before != after {
                PendingConfigChange::Exit { before, after }
            } else {
                PendingConfigChange::Setting {
                    field: "selectedServerId".to_owned(),
                    before: None,
                    after: None,
                }
            });
        }
        let non_node_pending = match executing_scope {
            Some(AutomaticConfigEditScope::KeepListenerPorts) => applied
                .as_ref()
                .and_then(|running| {
                    // Keep the earlier listener changes visible during the editor save.
                    let listener_desired = with_listener_ports(running, current)?;
                    non_node_runtime_debt(
                        running,
                        &listener_desired,
                        self.helper.platform(),
                        Some(&mut config_changes),
                    )
                })
                .unwrap_or(deferred),
            Some(AutomaticConfigEditScope::Full) => false,
            None if desired.is_none() && saved.is_none() => deferred,
            None => applied
                .as_ref()
                .and_then(|runtime| {
                    if selection_owned
                        && current.get(polaris_store::SELECTION_INTENT_KEY).is_none()
                        && runtime.get(polaris_store::SELECTION_INTENT_KEY).is_some()
                    {
                        // The same explicit selection owns closing its Auto intent.
                        let mut projected = runtime.clone();
                        projected
                            .as_object_mut()?
                            .remove(polaris_store::SELECTION_INTENT_KEY);
                        non_node_runtime_debt(
                            &projected,
                            current,
                            self.helper.platform(),
                            desired.is_none().then_some(&mut config_changes),
                        )
                    } else {
                        non_node_runtime_debt(
                            runtime,
                            current,
                            self.helper.platform(),
                            desired.is_none().then_some(&mut config_changes),
                        )
                    }
                })
                .unwrap_or(deferred),
        };
        let host_pending = self.host_effect_pending();
        if host_pending && self.scoped_exit_pending(self.core_generation()) {
            config_changes.push(PendingConfigChange::ScopedExitRoute);
        }
        let rule_content_pending = self.has_uncommitted_rule_content();
        let pending_apply = !added.is_empty()
            || !modified.is_empty()
            || !removed.is_empty()
            || non_node_pending
            || selected_pending
            || host_pending
            || rule_content_pending
            || recovery_pending
            || baseline_pending
            || native_pending;
        let restart_deferred = non_node_pending
            || selected_pending
            || host_pending
            || rule_content_pending
            || baseline_pending
            || recovery_pending;
        if restart_deferred {
            log::debug!("pending restart deferred: non_node={non_node_pending} selected={selected_pending} host={host_pending} rule_content={rule_content_pending} recovery={recovery_pending} baseline={baseline_pending}");
        }
        let revert = applied
            .as_ref()
            // The ready event already owns publication. A subsequent normal
            // observation can preview the disk journal without that fence.
            .filter(|_| desired.is_none() && publication.is_none() && !executing_exact_edit)
            .map_or(Ok(None), |running| {
                self.saved_settings_revert_token(current, running)
            });
        PendingChangesSummary {
            pending_apply,
            native_retirements,
            added,
            modified,
            removed,
            config_changes,
            saved_settings_revert_busy: restart_deferred
                && matches!(
                    revert,
                    Err(SavedCommitError::WriterBusy | SavedCommitError::CacheBusy)
                ),
            saved_settings_revert_token: revert.ok().flatten(),
            restart_deferred,
        }
    }

    /// Test compatibility entrypoint for the same capability-aware Apply path.
    /// Busy lifecycle is conflict; stopped is skipped; running graph changes use
    /// HOT negotiation and require an explicit separate token before restart.
    #[cfg(test)]
    pub async fn apply_pending(self: &Arc<Self>) -> &'static str {
        self.apply_pending_transaction(None).await.status
    }

    /// 消费由暂存保存腿写下的不可逆删除意图。失败条目保留在 journal，下次 Apply/启动重试。
    pub(crate) async fn process_deferred_config_deletions(&self) {
        let gate = self.mesh.tailscale_state_gate().await;
        self.process_deferred_config_deletions_under_gate(&gate);
    }

    /// Startup already owns the gate; never recursively acquire it while flushing its journal.
    pub(crate) fn process_deferred_config_deletions_under_gate(
        &self,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) {
        self.process_deferred_config_deletions_scoped_under_gate(gate, None);
    }

    pub(crate) async fn process_runtime_deletions(&self, scope: &[DeferredConfigDeletion]) {
        let gate = self.mesh.tailscale_state_gate().await;
        self.process_deferred_config_deletions_scoped_under_gate(&gate, Some(scope));
    }

    fn process_deferred_config_deletions_scoped_under_gate(
        &self,
        gate: &tokio::sync::MutexGuard<'_, ()>,
        scope: Option<&[DeferredConfigDeletion]>,
    ) {
        // Keep the original native owner borrowed through commit: a new session
        // cannot replace the receipt between validation and journal persistence.
        #[cfg(target_os = "ios")]
        let original_owner = match self.ios_ready_session.read() {
            Ok(owner) => owner,
            Err(_) => return,
        };
        #[cfg(target_os = "ios")]
        let directory_receipt = original_owner.as_ref().and_then(|owner| {
            if owner.main_token.is_some() {
                return None;
            }
            let ready = owner.stop_target.as_ref()?;
            owner
                .stopped
                .as_ref()?
                .directory_retirement()
                .filter(|receipt| {
                    receipt.start_request_id() == ready.request_id()
                        && receipt.session_id() == ready.session_id()
                        && receipt.config_digest() == ready.config_digest()
                        && receipt.source_extension_generation() == ready.extension_generation()
                })
        });
        // Retain exclusive leases until process_deferred_deletions returns,
        // including the durable journal acknowledgement (or its failure).
        #[cfg(any(target_os = "ios", windows))]
        let mut directory_leases = Vec::new();
        let config_dir = self.config.dir().to_path_buf();
        // Android's ready generation reclaims its own retired rule directories.
        #[cfg(target_os = "android")]
        let remove_tailnet_rule_file = |_server_id: &str| {};
        // On desktop the node owns its own derived tailnet rule file.
        #[cfg(not(target_os = "android"))]
        let remove_tailnet_rule_file = |server_id: &str| {
            let path = self.tailnet_rules_dir().join(format!(
                "{}.json",
                polaris_config_engine::builder::endpoint_routes::tailnet_rule_file_base(server_id)
            ));
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    log::warn!("删除 tailnet rule-set 文件失败 {}: {error}", path.display());
                }
                _ => {}
            }
        };
        let result = self
            .config
            .process_deferred_deletions_scoped(scope, |entry, current| {
                if cfg!(target_os = "ios")
                    && !matches!(entry, DeferredConfigDeletion::TailscaleDirectory { .. })
                {
                    // Scoped TS proof does not relax the existing guard for rule files,
                    // WARP state, icons, or legacy unbound TS directory records.
                    return Err(
                        "CleanupUnknown: no admitted cleanup contract for this resource".into(),
                    );
                }
                match entry {
                    DeferredConfigDeletion::RuleResource { file_name } => {
                        if crate::commands::rules::rule_resource_file_is_referenced(
                            current, file_name,
                        ) {
                            Ok(())
                        } else {
                            crate::commands::rules::remove_rule_resource_file(
                                &config_dir,
                                file_name,
                            )
                        }
                    }
                    DeferredConfigDeletion::BuiltinRuleResource { file_name, .. } => {
                        crate::commands::rules::remove_builtin_rule_resource_files(
                            &config_dir,
                            file_name,
                        )
                    }
                    DeferredConfigDeletion::AppIcon { app_id } => {
                        crate::icon_cache::remove_app_icon(
                            &crate::icon_cache::icons_dir(&config_dir),
                            app_id,
                        )
                    }
                    DeferredConfigDeletion::TailscaleState { server_id } => {
                        match self.mesh.tailscale_logout_under_gate(
                            server_id,
                            gate,
                            self.tailscale_writer_alive(),
                        ) {
                            Ok(()) => {
                                remove_tailnet_rule_file(server_id);
                                Ok(())
                            }
                            // 旧版恶意/损坏配置可能把不安全 id 留进 journal；它不可能对应受管目录，
                            // 安全丢弃该删除意图，避免每次启动永久重试。
                            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                                log::warn!(
                                "忽略不安全的 Tailscale state 删除意图（server_id={server_id:?}）"
                            );
                                Ok(())
                            }
                            Err(error) => Err(format!("清理 Tailscale state 失败: {error}")),
                        }
                    }
                    DeferredConfigDeletion::TailscaleDirectory { intent } => {
                        #[cfg(target_os = "ios")]
                        {
                            let mut lease = self
                                .mesh
                                .delete_original_tailscale_directory_under_gate(
                                    intent,
                                    directory_receipt,
                                    gate,
                                    self.tailscale_writer_alive(),
                                    current,
                                )
                                .map_err(|error| {
                                    format!("CleanupUnknown: directory commit retained: {error}")
                                })?;
                            lease.release_admission_after_commit();
                            directory_leases.push(lease);
                            Ok(())
                        }
                        #[cfg(windows)]
                        {
                            if self
                                .mesh
                                .directory_in_use(&intent.server_id, self.tailscale_writer_alive())
                            {
                                return Err("CleanupUnknown: directory is still in use".into());
                            }
                            let mut lease =
                                crate::runtime::windows_directory::DirectoryLease::acquire_intent(
                                    &config_dir,
                                    intent,
                                )
                                .map_err(|error| {
                                    format!("CleanupUnknown: directory custody retained: {error}")
                                })?;
                            lease.commit(intent, current).map_err(|error| {
                                format!("CleanupUnknown: directory commit retained: {error}")
                            })?;
                            directory_leases.push(lease);
                            // 已提交的目录删除在节点同 id 重新加回后仍会走到这里；此时文件属在用节点。
                            if !crate::runtime::config::deferred_deletion_is_cancelled(
                                entry, current,
                            ) {
                                remove_tailnet_rule_file(&intent.server_id);
                            }
                            Ok(())
                        }
                        #[cfg(not(any(target_os = "ios", windows)))]
                        {
                            let _ = intent;
                            Err(
                            "CleanupUnknown: platform directory retirement admission unavailable"
                                .into(),
                        )
                        }
                    }
                    DeferredConfigDeletion::WarpDevice {
                        device_id, token, ..
                    } => self.mesh.try_enqueue_warp_deregister(device_id, token),
                }
            });
        match result {
            Ok(summary) if summary.applied > 0 || summary.cancelled > 0 || summary.retrying > 0 => {
                log::info!(
                    "延迟配置删除完成：applied={} cancelled={} retrying={}",
                    summary.applied,
                    summary.cancelled,
                    summary.retrying
                );
            }
            Ok(_) => {}
            Err(error) => log::warn!("延迟配置删除 journal 读取/回写失败: {error}"),
        }
    }
}

#[cfg(test)]
mod tests;
