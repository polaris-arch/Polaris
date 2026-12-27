//! Shared tray models, action identifiers, and localized feedback.
//!
use std::sync::atomic::AtomicU64;

use crate::commands::server::ServerSwitchStatus;
use crate::runtime::{
    measurement_ledger::display::native::{Measurement, MeasurementSnapshot},
    proxy::ProxyStatus,
    view_preferences::{compare_nodes, NodeSort},
};
use crate::slint_host::catalog::{endpoint_flags, AutoChoices};
#[cfg(test)]
use crate::ui_read::desktop_core::{tray_proxy_action, TrayProxyAction};
use crate::{commands, i18n, runtime::AppRuntime};

#[cfg(target_os = "linux")]
pub(crate) mod linux;

/// The complete state used to decide whether to redraw the native tray menu.
///
/// 菜单项文案随 `lang` 变；连接项随启动态变；出口、分流和接管子菜单分别随配置投影变。
/// 节点只保留原生级联菜单真正要显示的稳定字段，避免把整份含协议密钥的配置带进长生命周期缓存。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TrayMenuModel {
    pub(crate) running: bool,
    pub(crate) starting: bool,
    pub(crate) speed_testing: bool,
    pub(crate) mode: String,
    pub(crate) mode_type: String,
    pub(crate) selected_server_id: Option<String>,
    pub(crate) node_groups: Vec<TrayMenuGroup>,
    pub(crate) auto: AutoChoices,
    pub(crate) lang: crate::i18n::Lang,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TrayMenuNode {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum TrayMenuGroupLabel {
    Manual,
    Mesh,
    Subscription { id: String, name: String },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TrayMenuGroup {
    pub(crate) label: TrayMenuGroupLabel,
    pub(crate) nodes: Vec<TrayMenuNode>,
    pub(crate) total: usize,
}

impl TrayMenuGroup {
    pub(crate) fn truncated(&self) -> bool {
        self.total > self.nodes.len()
    }
}

/// `with_current` 内的最小 owned 投影。菜单要显示节点名，故这些字符串不可借用到读锁之外；但协议设置、
/// 凭据、订阅 URL 等一律不复制。
#[derive(Default)]
pub(crate) struct TrayMenuConfigProjection {
    mode: Option<String>,
    mode_type: Option<String>,
    selected_server_id: Option<String>,
    node_groups: Vec<TrayMenuGroup>,
    auto: AutoChoices,
}

// Limit the number of menu items in each fold. Large subscriptions must not hide other groups.
const TRAY_GROUP_LIMIT: usize = 200;

/// Use the same current/candidate distinction as the Home picker.
pub(crate) fn tray_node_measurement<'a>(
    table: Option<&'a MeasurementSnapshot>,
    status: &ProxyStatus,
    id: &str,
) -> Option<&'a Measurement> {
    let table =
        table.filter(|t| t.generation == status.running.then_some(status.main_generation))?;
    let row = table.rows.get(id)?;
    Some(
        if status.running && status.actual_server_id.as_deref() == Some(id) {
            &row.current
        } else {
            &row.candidate
        },
    )
}

/// 自建、组网和订阅独立计数。只复制托盘需要的名称和 ID，不持有完整节点或订阅配置。
pub(crate) fn tray_menu_config_projection(
    config: &serde_json::Value,
    status: &ProxyStatus,
    sort: NodeSort,
    latency: impl Fn(&str) -> Option<u32>,
) -> TrayMenuConfigProjection {
    use polaris_config_engine::user_config::server_config::{lands_in_endpoints, Protocol};
    use serde::Deserialize;
    use serde_json::Value;

    let selected_server_id = if status.running {
        status.actual_server_id.as_deref()
    } else {
        config.get("selectedServerId").and_then(Value::as_str)
    };
    let mut auto = AutoChoices::new(config);
    let mut manual = Vec::new();
    let mut mesh = Vec::new();
    let mut subscriptions = Vec::new();
    let mut subscription_index = std::collections::HashMap::new();
    fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
    for subscription in config
        .get("subscriptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = field(subscription, "id") else {
            continue;
        };
        subscription_index.insert(id, subscriptions.len());
        subscriptions.push((
            TrayMenuGroupLabel::Subscription {
                id: id.to_owned(),
                name: field(subscription, "name").unwrap_or(id).to_owned(),
            },
            Vec::new(),
        ));
    }

    for server in config
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = field(server, "id") else {
            continue;
        };
        let subscription =
            field(server, "subscriptionId").and_then(|id| subscription_index.get_key_value(id));
        let kind = server
            .get("protocol")
            .and_then(|p| Protocol::deserialize(p).ok());
        let endpoint = kind.is_some_and(lands_in_endpoints);
        if auto.enabled {
            let (mesh, local_only) = endpoint_flags(server, kind);
            auto.include(subscription.map(|(id, _)| *id), endpoint, mesh, local_only);
        }
        let group = if let Some((_, &index)) = subscription {
            &mut subscriptions[index].1
        } else if endpoint {
            &mut mesh
        } else {
            &mut manual
        };
        let name = field(server, "name").unwrap_or(id);
        let ms = if sort == NodeSort::Latency {
            latency(id)
        } else {
            None
        };
        group.push((id, name, ms));
    }

    let node_groups = [
        (TrayMenuGroupLabel::Manual, manual),
        (TrayMenuGroupLabel::Mesh, mesh),
    ]
    .into_iter()
    .chain(subscriptions)
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(label, mut rows)| {
        // Rank the entire group first, preserving import order for ties.
        rows.sort_by(|&(_, a, a_ms), &(_, b, b_ms)| compare_nodes(sort, (a, a_ms), (b, b_ms)));
        let total = rows.len();
        if total > TRAY_GROUP_LIMIT {
            if let Some(&active) = rows[TRAY_GROUP_LIMIT..]
                .iter()
                .find(|(id, ..)| Some(*id) == selected_server_id)
            {
                rows[TRAY_GROUP_LIMIT - 1] = active;
            }
            rows.truncate(TRAY_GROUP_LIMIT);
        }
        let nodes = rows
            .into_iter()
            .map(|(id, name, _)| TrayMenuNode {
                id: id.to_owned(),
                name: name.to_owned(),
            })
            .collect();
        TrayMenuGroup {
            label,
            total,
            nodes,
        }
    })
    .collect();
    let selected_server_id = selected_server_id.map(str::to_string);
    TrayMenuConfigProjection {
        mode: config
            .get("proxyMode")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        mode_type: config
            .get("proxyModeType")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        selected_server_id,
        node_groups,
        auto,
    }
}

/// 菜单项 id → 前缀常量。子菜单项 id 形如 `tray_takeover:tun` / `tray_routing:global`，
/// 由 [`parse_menu_action`] 解析回动作（纯函数，可单测）。
pub(crate) const MENU_ID_TAKEOVER: &str = "tray_takeover:";
pub(crate) const MENU_ID_ROUTING: &str = "tray_routing:";
pub(crate) const MENU_ID_SELECT: &str = "tray_select:";
pub(crate) static TAKEOVER_MENU_INTENT: AtomicU64 = AtomicU64::new(0);

/// Typed actions shared by the system tray and the Slint overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    Show,
    Quit,
    ToggleProxy,
    ManageNodes,
    OpenSettings,
    CheckUpdate,
    SpeedTest,
    Lock,
    EnterLightweight,
    /// 选择真实节点或两个受支持的出口哨兵；真实节点 id 最终仍由 `server_switch` 校验。
    SelectExit(String),
    /// 切接管方式（`config.proxyModeType`）。载荷已由 [`crate::tray::TAKEOVER_KINDS`] 白名单归一。
    Takeover(&'static str),
    /// 切分流策略（`config.proxyMode`）。载荷已由 [`crate::tray::ROUTING_MODES`] 白名单归一。
    Routing(&'static str),
}

/// 菜单 id → [`MenuAction`]。未登记 id 返 `None`（handler 静默忽略，不猜）。
///
/// 子菜单载荷**回查白名单常量**再返 `'static` 串，而不是把 id 里的尾巴直接透传去写配置：
/// 写进 `config.proxyMode` 的值域必须由本文件钉死，不能取决于「谁拼的这个菜单 id」。
pub(crate) fn parse_menu_action(id: &str) -> Option<MenuAction> {
    match id {
        "tray_show" => return Some(MenuAction::Show),
        "tray_quit" => return Some(MenuAction::Quit),
        "tray_toggle" => return Some(MenuAction::ToggleProxy),
        "tray_manage_nodes" => return Some(MenuAction::ManageNodes),
        "tray_settings" => return Some(MenuAction::OpenSettings),
        "tray_check_update" => return Some(MenuAction::CheckUpdate),
        "tray_speed_test" => return Some(MenuAction::SpeedTest),
        "tray_lock" => return Some(MenuAction::Lock),
        "tray_lightweight" => return Some(MenuAction::EnterLightweight),
        _ => {}
    }
    if let Some(server_id) = id.strip_prefix(MENU_ID_SELECT) {
        return (!server_id.trim().is_empty())
            .then(|| MenuAction::SelectExit(server_id.to_string()));
    }
    if let Some(kind) = id.strip_prefix(MENU_ID_TAKEOVER) {
        return crate::tray::TAKEOVER_KINDS
            .into_iter()
            .find(|k| *k == kind)
            .map(MenuAction::Takeover);
    }
    if let Some(mode) = id.strip_prefix(MENU_ID_ROUTING) {
        return crate::tray::ROUTING_MODES
            .into_iter()
            .find(|m| *m == mode)
            .map(MenuAction::Routing);
    }
    None
}

/// Read the tray menu inputs from the admitted runtime, independently of any window.
pub(crate) fn read_native_tray_menu_model(
    runtime: &AppRuntime,
    read_language: impl FnOnce() -> i18n::Lang,
    measurements: Option<&MeasurementSnapshot>,
    now: u64,
) -> (TrayMenuModel, ProxyStatus) {
    let sort = runtime.view_preferences.node_sort();
    observe_native_tray_menu_model(
        || runtime.proxy().status(),
        |status| {
            let latency = |id: &str| match tray_node_measurement(measurements, status, id) {
                Some(Measurement::Measured {
                    milliseconds,
                    expires_at,
                }) if *expires_at > now => Some(*milliseconds),
                _ => None,
            };
            runtime
                .config()
                .with_current(|config| tray_menu_config_projection(config, status, sort, latency))
                .unwrap_or_default()
        },
        || commands::speedtest::stoppable_speed_test().is_some(),
        read_language,
    )
}

fn observe_native_tray_menu_model(
    read_status: impl FnOnce() -> ProxyStatus,
    read_config: impl FnOnce(&ProxyStatus) -> TrayMenuConfigProjection,
    read_speed_test: impl FnOnce() -> bool,
    read_language: impl FnOnce() -> i18n::Lang,
) -> (TrayMenuModel, ProxyStatus) {
    // Pin and mark the same exit. Release the config read before language can read it again.
    let status = read_status();
    let projection = read_config(&status);
    let model = TrayMenuModel {
        running: status.running,
        starting: status.starting,
        speed_testing: read_speed_test(),
        mode: projection.mode.unwrap_or_else(|| "smart".to_string()),
        mode_type: projection.mode_type.unwrap_or_else(|| "tun".to_string()),
        selected_server_id: projection.selected_server_id,
        node_groups: projection.node_groups,
        auto: projection.auto,
        lang: read_language(),
    };
    (model, status)
}

pub(crate) fn native_speed_test_notice(
    lang: i18n::Lang,
    data: &serde_json::Value,
) -> Option<String> {
    use i18n::{key, t};

    match data.get("outcome")?.as_str()? {
        "interrupted" => Some(t(lang, key::NATIVE_SPEED_TEST_INTERRUPTED)),
        "completed" => {
            let mut ok = 0;
            let mut failed = 0;
            for result in data.get("results")?.as_object()?.values() {
                match result.as_i64() {
                    Some(-1) => failed += 1,
                    Some(latency) if latency >= 0 => ok += 1,
                    _ => {}
                }
            }
            Some(if failed > 0 {
                t(lang, key::NATIVE_SPEED_TEST_FAILURE_COUNTS)
                    .replace("{{ok}}", &ok.to_string())
                    .replace("{{failed}}", &failed.to_string())
            } else if ok > 0 {
                t(lang, key::NATIVE_SPEED_TEST_COMPLETE)
            } else {
                t(lang, key::NATIVE_SPEED_TEST_NO_MEASUREMENTS)
            })
        }
        _ => None,
    }
}

/// Native tray has no persistent notice area; only receipts that still need user attention
/// produce a localized system notification. A superseded request is owned by its successor.
pub(crate) fn native_exit_selection_notice(
    status: ServerSwitchStatus,
    tracks_rejection: bool,
) -> Option<&'static str> {
    use ServerSwitchStatus::{
        Applied, Deferred, NotRunning, Pending, Rejected, Superseded, Unconfirmed,
    };
    match status {
        Applied | Superseded | NotRunning => None,
        Pending if tracks_rejection => None,
        Pending => Some(crate::i18n::key::TRAY_SWITCH_PENDING),
        Unconfirmed => Some(crate::i18n::key::TRAY_SWITCH_UNCONFIRMED),
        Deferred => Some(crate::i18n::key::TRAY_SWITCH_REQUIRES_APPLY),
        Rejected => Some(crate::i18n::key::NATIVE_SWITCH_REJECTED),
    }
}

/// Renderer-neutral follow-up for the real config_update_mode receipt.
pub(crate) enum NativeRoutingMenuEffect<'a> {
    Silent,
    HotApplied,
    RevealForReview,
    ReportResponseFailure(&'a crate::response::ApiResponse<crate::commands::config::SaveOutcome>),
    ReportRejected(&'static str),
}

pub(crate) fn native_routing_menu_effect(
    response: &crate::response::ApiResponse<crate::commands::config::SaveOutcome>,
) -> NativeRoutingMenuEffect<'_> {
    use crate::commands::config::SaveOutcome;
    use NativeRoutingMenuEffect::*;

    if !response.success {
        return ReportResponseFailure(response);
    }
    match response.data.as_ref() {
        Some(SaveOutcome::NeedsManual { .. } | SaveOutcome::BlockedByPending) => RevealForReview,
        Some(SaveOutcome::Conflict { .. }) => ReportRejected("conflict"),
        Some(SaveOutcome::Retryable { .. }) => ReportRejected("retryable"),
        Some(SaveOutcome::Rejected { .. }) => ReportRejected("rejected"),
        Some(SaveOutcome::Saved {
            runtime_apply: Some(receipt),
            ..
        }) => {
            if receipt["pendingApply"].as_bool() == Some(true) {
                RevealForReview
            } else if receipt["status"].as_str() == Some("hotApplied")
                && receipt["configurationDurable"].as_bool() == Some(true)
            {
                HotApplied
            } else {
                Silent
            }
        }
        Some(SaveOutcome::Saved { .. }) | None => Silent,
    }
}

/// Interpret the existing takeover receipt without opening a window or applying
/// any changes. The caller must still reject a superseded edit before feedback.
pub(crate) fn native_takeover_requires_review(
    response: &crate::response::ApiResponse<serde_json::Value>,
) -> bool {
    response.code.as_deref() == Some(crate::commands::config::CONFIG_TAKEOVER_BLOCKED_BY_PENDING)
        || response.data.as_ref().is_some_and(|data| {
            data.get("pendingApply")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        })
}

#[cfg(test)]
mod tests;
