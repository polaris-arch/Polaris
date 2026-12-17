//! 系统的快捷入口（磁贴、小组件、控制中心）不打开 App 就能连接：沿用上次的内核配置。
//! 那时 Rust 不一定在跑，能不能沿用由这里在每次配置或内核变化后先判好，写进配置目录的两份文件。
//!
//! - `quick-connect.json`：给平台侧读，字段见 [`QuickConnect`]。点击时 `config.json` 的 SHA-256
//!   等于 `configDigest` 才能直接连；不等、没有这个字段或文件读不出，都打开 App。
//!   连着时显示 `running`，没有这个字段就和没连时一样显示已保存的选择。
//! - `quick-connect-applied.json`：只给本模块读，是上次确认过的内核所用的用户配置。停核后
//!   内存里没有可比的配置，之后的保存靠它判断。内容与 `config.json` 同样敏感，不许进系统备份：
//!   Android 由两份备份规则排除，iOS 在每次写入后标记。
//!
//! iOS 的配置目录就是 App 与扩展共用的 App Group 目录，小组件和 PacketTunnel 直接读这里的文件，
//! 规则在 `VpnEvidence.swift` 的 `vpnQuickStart`。
//!
//! 小组件上点的分流策略也从这里进来，走 `config_update_mode`，与界面和托盘同一条路。

use polaris_store::fs::{ConfigFs, StdFs};
use polaris_store::StoreError;
use serde_json::Value;

#[cfg(mobile)]
use crate::commands::config::{config_update_mode, SaveOutcome};
#[cfg(mobile)]
use crate::AppRuntime;
#[cfg(mobile)]
use polaris_config_engine::user_config::ProxyMode;
#[cfg(mobile)]
use tauri::Manager;

use super::pending_changes::{pending_exit, same_connection, PendingChangesSummary, PendingExit};
use super::ProxyRuntime;

pub(super) const QUICK_CONNECT_FILE: &str = "quick-connect.json";
pub(super) const APPLIED_CONFIG_FILE: &str = "quick-connect-applied.json";

/// 一份配置选的出口和分流策略。
#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct QuickChoice {
    /// 节点的名字；选的不是节点时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<String>,
    /// 选的不是节点：`auto`、`direct` 或 `block`。
    #[serde(skip_serializing_if = "Option::is_none")]
    exit: Option<&'static str>,
    /// `smart`、`global` 或 `direct`。
    proxy_mode: String,
}

impl QuickChoice {
    fn of(config: &Value) -> Self {
        let servers = config
            .get("servers")
            .and_then(Value::as_array)
            .filter(|servers| !servers.is_empty());
        // `pending_exit` 会滤掉像地址的名字，界面上照样显示它们，所以名字另取。
        let node = || {
            let id = config.get("selectedServerId")?;
            let server = servers?
                .iter()
                .find(|server| server.get("id") == Some(id))?;
            server.get("name")?.as_str().map(str::to_owned)
        };
        let (node, exit) = match pending_exit(config) {
            PendingExit::Node { .. } => (node(), None),
            // 一个节点都没有，选的是什么都不用显示。
            _ if servers.is_none() => (None, None),
            PendingExit::Auto => (None, Some("auto")),
            PendingExit::Direct => (None, Some("direct")),
            PendingExit::Block => (None, Some("block")),
            PendingExit::Unselected => (None, None),
        };
        Self {
            node,
            exit,
            proxy_mode: config
                .get("proxyMode")
                .and_then(Value::as_str)
                .unwrap_or("smart")
                .to_owned(),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct QuickConnect {
    /// 已保存的选择，也就是下次连接会用的。
    #[serde(flatten)]
    saved: QuickChoice,
    /// 正在跑的（停核后是上次的）连接所用的选择，与已保存的不同时才写。
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<QuickChoice>,
    /// 与上次连接效果相同的 `config.json` 的 SHA-256；有改动还没生效时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    config_digest: Option<String>,
}

impl ProxyRuntime {
    /// `saved` 是 `config.json` 的原文，须在算出 `summary` 之前读。
    pub(super) fn update_quick_connect(
        &self,
        saved: &[u8],
        summary: &PendingChangesSummary,
    ) -> Result<(), StoreError> {
        let Ok(config) = serde_json::from_slice::<Value>(saved) else {
            return Ok(());
        };
        let applied_path = self.config.join(APPLIED_CONFIG_FILE);
        let running = self
            .startup_snapshot
            .read()
            .is_ok_and(|snapshot| snapshot.is_some());
        let (applied, reusable) = if running {
            let Some(applied) = self.current_config_snapshot() else {
                return Ok(());
            };
            // 差集不含 App 正在应用的那次编辑；内核起来时会先用缓存里的旧选择，要读回一次才算数。
            let (executing, selecting, _) =
                self.config_edit_pending_observation(self.config.published_config().as_ref());
            let confirmed = executing.is_none()
                && !selecting
                && self
                    .selector_reconcile
                    .is_calibrated(self.gate.generation());
            if confirmed {
                write_if_changed(&applied_path, &serde_json::to_string(&applied)?)?;
                // 原子替换会换掉文件本身，标记跟着旧文件走，所以写一次标一次。
                #[cfg(target_os = "ios")]
                if let Err(error) = tauri_plugin_polaris_ios::exclude_from_backup(&applied_path) {
                    StdFs.remove(&applied_path)?;
                    return Err(StoreError::Io(error));
                }
            } else {
                StdFs.remove(&applied_path)?;
            }
            (Some(applied), confirmed && !summary.pending_apply)
        } else {
            let applied = StdFs
                .read_optional(&applied_path)?
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let same = applied
                .as_ref()
                .is_some_and(|applied| same_connection(applied, &config, self.helper.platform()));
            (applied, same)
        };
        let saved_choice = QuickChoice::of(&config);
        let quick = QuickConnect {
            running: applied
                .map(|applied| QuickChoice::of(&applied))
                .filter(|running| *running != saved_choice),
            saved: saved_choice,
            config_digest: reusable.then(|| polaris_updater::sha256_hex(saved)),
        };
        write_if_changed(
            &self.config.join(QUICK_CONNECT_FILE),
            &serde_json::to_string(&quick)?,
        )
    }
}

/// 与 `config.json` 同一种写法（原子替换，0600）。先删旧的：写失败时留下旧内容会被当成仍然有效。
fn write_if_changed(path: &std::path::Path, content: &str) -> Result<(), StoreError> {
    if StdFs.read_optional(path)?.as_deref() == Some(content) {
        return Ok(());
    }
    StdFs.remove(path)?;
    StdFs.write_atomic(path, content)
}

/// `setup` 收尾时调用：界面没开过也要让小组件拿到已保存的选择，再补上点小组件打开 App 的那一次切换。
#[cfg(mobile)]
pub(crate) fn quick_controls_ready(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<AppRuntime>().proxy.push_pending_changes();
        // Kotlin 记着那次点击，头一次拿到事件通道时交过来。
        #[cfg(target_os = "android")]
        let _ = super::android_bridge::system_start_phase().await;
        #[cfg(target_os = "ios")]
        {
            let waiting = WAITING_MODE.lock().ok().and_then(|mut mode| mode.take());
            if let Some(mode) = waiting {
                set_quick_mode(&app, mode).await;
            }
        }
    });
}

/// 小组件上点了分流策略。`false` 表示没有改到正在跑的连接上，要打开 App。
#[cfg(mobile)]
pub(super) async fn set_quick_mode(app: &tauri::AppHandle, mode: ProxyMode) -> bool {
    let state = app.state::<AppRuntime>();
    #[cfg(target_os = "ios")]
    {
        state.proxy.retire_replaced_ios_session().await;
        let _ = state.proxy.spawn_ios_api_recovery().await;
    }
    let response = config_update_mode(app.clone(), state.clone(), mode).await;
    let saved = matches!(
        response.as_ref().map(|response| &response.data),
        Ok(Some(SaveOutcome::Saved { .. }))
    );
    if !saved {
        log::warn!("小组件切换分流策略没有成功：{mode:?}");
    }
    // 系统或小组件起的核不归 Rust 管，上面只存给了下次连接。
    #[cfg(target_os = "ios")]
    if !state.proxy.status().running
        && tauri_plugin_polaris_ios::status()
            .await
            .is_ok_and(|session| session.active)
    {
        return false;
    }
    saved
}

/// App 还没起来时点的分流策略，留给 [`quick_controls_ready`]。
#[cfg(target_os = "ios")]
static WAITING_MODE: std::sync::Mutex<Option<ProxyMode>> = std::sync::Mutex::new(None);

/// 留给系统在后台拉起 App 的时间：tao 要等场景连上才跑 `setup`，通常不到一秒。
#[cfg(target_os = "ios")]
const APP_LAUNCH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// iOS 小组件上点了分流策略，返回值同 [`set_quick_mode`]。系统可能刚在后台拉起 App，先等它就绪。
#[cfg(target_os = "ios")]
pub(crate) async fn set_quick_mode_once_launched(mode: ProxyMode) -> bool {
    let launched =
        || tauri_plugin_polaris_ios::app().filter(|app| app.try_state::<AppRuntime>().is_some());
    let deadline = tokio::time::Instant::now() + APP_LAUNCH_WAIT;
    while launched().is_none() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let app = {
        let mut waiting = WAITING_MODE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let app = launched();
        *waiting = app.is_none().then_some(mode);
        app
    };
    match app {
        Some(app) => set_quick_mode(app, mode).await,
        None => false,
    }
}
