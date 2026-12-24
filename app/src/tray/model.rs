//! Shared tray states, labels, appearance preferences, and takeover defaults.

use serde_json::Value;

#[cfg(desktop)]
use crate::i18n::{key, t, Lang};

/// 托盘视觉状态（四态）。图标形态与 tooltip 都由它单点决定。
#[cfg(desktop)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayState {
    /// 未连接（用户主动断开 / 从未启动）。
    Idle,
    /// 起核腿在飞（`ProxyStatus.starting`，重试预算内可达数十秒）。
    Connecting,
    /// 核在跑。
    Connected,
    /// 异常终态：核崩溃 / 起核失败（`ProxyStatus.error` 有值且核未跑），**非**用户主动断开。
    Error,
}

// 托盘图标只反映最近的运行状态快照。系统代理是否仍指向本机由接管逻辑单独核对。

/// 由 proxy 状态快照的三个位折出托盘状态（纯函数，可单测）。
///
/// 优先级 **Connected > Connecting > Error > Idle**，每一级都有理由：
/// - `running` 压过一切：核确实在跑时，任何陈旧的 error 字段都不该把托盘打成红叉（`set_nonfatal_error`
///   会在**活核**上留 `error`，如 A1 的 `SYSTEM_PROXY_FAILED` —— 那不是「没连上」）。
/// - `starting` 压过 `errored`：新一轮起核已经在飞，上一轮的失败不该盖住「正在重试」这个更新的事实。
/// - `errored` 压过 Idle：这正是本轮要补的那条边（崩溃腿此前与主动断开同形）。
#[must_use]
#[cfg(desktop)]
pub fn resolve_tray_state(running: bool, starting: bool, errored: bool) -> TrayState {
    if running {
        TrayState::Connected
    } else if starting {
        TrayState::Connecting
    } else if errored {
        TrayState::Error
    } else {
        TrayState::Idle
    }
}

/// 托盘图标的动态提示。Linux 状态也要通过图标和原生菜单表达。
#[cfg(desktop)]
pub fn tooltip_text(lang: Lang, state: TrayState) -> String {
    // `Polaris — <状态>`：品牌名不进 locale（五语种同名），分隔符是排版而非文案。
    // fa（RTL）下的左右次序由系统 bidi 算法定，不在此处硬编码方向。
    format!("Polaris — {}", t(lang, tooltip_status_key(state)))
}

/// 四态 → `tray.status*` 键。与浮层状态卡取同一批键（同一状态两个入口不得措辞分叉）。
///
/// 浮层比这里多一个 `statusProxyInactive`（degraded 第五态），原生图标刻意不跟进 —— 理由见
/// [`TrayState`] 上方那段登记。
#[must_use]
#[cfg(desktop)]
pub fn tooltip_status_key(state: TrayState) -> &'static str {
    match state {
        TrayState::Connected => key::TRAY_STATUS_CONNECTED,
        TrayState::Connecting => key::TRAY_STATUS_CONNECTING,
        TrayState::Error => key::TRAY_STATUS_ERROR,
        TrayState::Idle => key::TRAY_STATUS_DISCONNECTED,
    }
}

// The native Linux menu and Slint tray use the same values and language keys.

/// 接管方式三档的文案键。`kind` 取 [`TAKEOVER_KINDS`] 之一（`config.proxyModeType` 值域）。
#[must_use]
#[cfg(desktop)]
pub fn takeover_key(kind: &str) -> &'static str {
    match kind {
        "systemProxy" => key::TRAY_TAKEOVER_SYSTEM_PROXY,
        "manual" => key::TRAY_TAKEOVER_MANUAL,
        _ => key::TRAY_TAKEOVER_TUN,
    }
}

/// 分流策略三档的文案键。`mode` 取 [`ROUTING_MODES`] 之一（`config.proxyMode` 值域）。
#[must_use]
#[cfg(desktop)]
pub fn routing_key(mode: &str) -> &'static str {
    match mode {
        "global" => key::TRAY_MODE_GLOBAL,
        "direct" => key::TRAY_MODE_DIRECT,
        _ => key::TRAY_MODE_SMART,
    }
}

/// `config.proxyModeType` 值域（顺序 = 菜单显示序，与浮层 `TAKEOVERS` 同序）。
#[cfg(desktop)]
pub const TAKEOVER_KINDS: [&str; 3] = ["tun", "systemProxy", "manual"];
/// `config.proxyMode` 值域（顺序 = 菜单显示序，与浮层 `MODES` 同序）。
#[cfg(desktop)]
pub const ROUTING_MODES: [&str; 3] = ["smart", "global", "direct"];

// ── FakeIP-TUN 待纠正快照（A7 原生菜单切接管方式要用）────────────────────────────

/// Consume the one-time FakeIP migration flag only when entering TUN.
pub fn apply_fake_ip_tun_entry(config: &mut Value) -> bool {
    let mode_type = config
        .get("proxyModeType")
        .and_then(Value::as_str)
        .unwrap_or("systemProxy")
        .to_ascii_lowercase();
    if mode_type != "tun" {
        return false;
    }
    let pending = config
        .get("dnsConfig")
        .and_then(|d| d.get("fakeIpTunAutoEnable"))
        .and_then(Value::as_bool)
        == Some(true);
    if !pending {
        return false;
    }
    let schema_v2 = config
        .get("configSchemaVersion")
        .and_then(Value::as_u64)
        .is_some_and(|version| version >= 2);
    let corrected = {
        let Some(dns) = config.get_mut("dnsConfig").and_then(Value::as_object_mut) else {
            return false; // 上面已确认 dnsConfig 里有该 flag ⇒ 不可达；防御式返回，不 panic
        };
        let corrected = dns.get("enableFakeIp").and_then(Value::as_bool) == Some(false);
        if corrected {
            dns.insert("enableFakeIp".into(), Value::Bool(true));
        }
        dns.insert("fakeIpTunAutoEnable".into(), Value::Bool(false));
        corrected
    };
    // v2 的 config-engine 以根 dnsDefaults 为一等真值；只在真正纠正 legacy 镜像时同步。
    // 不重建已有对象：自定义默认项必须原样保留，缺失的 builtin 回退与前端同口径补齐。
    if corrected && schema_v2 {
        let root = config
            .as_object_mut()
            .expect("FakeIP-TUN 仅处理 JSON object config");
        let defaults = root
            .entry("dnsDefaults")
            .or_insert_with(|| Value::Object(Default::default()));
        if !defaults.is_object() {
            *defaults = Value::Object(Default::default());
        }
        let defaults = defaults
            .as_object_mut()
            .expect("dnsDefaults 已规范化为 object");
        defaults
            .entry("directServerId")
            .or_insert_with(|| Value::String("builtin-domestic".into()));
        defaults
            .entry("proxyServerId")
            .or_insert_with(|| Value::String("builtin-remote".into()));
        defaults.insert(
            "unmatchedAction".into(),
            serde_json::json!({ "type": "fakeIp" }),
        );
    }
    corrected
}

#[cfg(test)]
#[path = "tests/model.rs"]
mod tests;
