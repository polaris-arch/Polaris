//! 系统的快捷入口（磁贴、小组件、控制中心）不打开 App 就能连接：沿用上次的内核配置。
//! 那时 Rust 不一定在跑，能不能沿用由这里在每次配置或内核变化后先判好，写进配置目录的两份文件。
//!
//! - `quick-connect.json`：给平台侧读，字段见 [`QuickConnect`]。点击时 `config.json` 的 SHA-256
//!   等于 `configDigest` 才能直接连；不等、没有这个字段或文件读不出，都打开 App。
//!   连着时显示 `running`，没有这个字段就和没连时一样显示已保存的选择。
//! - `quick-connect-applied.json`：只给本模块读，是上次确认过的内核所用的用户配置和生成输入。
//!   iOS 扩展在 App 激活另一次连接之前删掉它：App 若没等到确认就没了，留着会和扩展新存的内核配置对不上。
//!   停核后内存里没有可比的配置，之后的保存靠它判断；系统起了同一份配置的核时，App 靠它接管
//!   （[`ProxyRuntime::adopt_running_core`]）。内容与 `config.json` 同样敏感，不许进系统备份：
//!   Android 由两份备份规则排除，iOS 在每次写入后标记。
//!
//! iOS 的配置目录就是 App 与扩展共用的 App Group 目录，小组件和 PacketTunnel 直接读这里的文件，
//! 规则在 `VpnEvidence.swift` 的 `vpnQuickStart`。
//!
//! 小组件上点的分流策略也从这里进来，走 `config_update_mode`，与界面和托盘同一条路。

use polaris_store::fs::{ConfigFs, StdFs};
use polaris_store::StoreError;
use serde_json::Value;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use polaris_config_engine::builder::GenerateConfigDeps;
use polaris_config_engine::singbox::SingBoxConfig;
use polaris_config_engine::user_config::app_config::UserConfig;

#[cfg(mobile)]
use crate::commands::config::{config_update_mode, SaveOutcome};
#[cfg(mobile)]
use crate::AppRuntime;
#[cfg(mobile)]
use polaris_config_engine::user_config::ProxyMode;
#[cfg(mobile)]
use tauri::Manager;

use super::lifecycle::{now_ms, ProxyLifecycleEvent};
use super::pending_changes::{pending_exit, same_connection, PendingChangesSummary, PendingExit};
use super::startup::ReadyCoreFacts;
use super::{ProxyRuntime, ProxyStatus};

pub(super) const QUICK_CONNECT_FILE: &str = "quick-connect.json";
pub(super) const APPLIED_CONFIG_FILE: &str = "quick-connect-applied.json";

/// `quick-connect-applied.json` 的内容。
#[derive(serde::Serialize, serde::Deserialize)]
struct Applied {
    config: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    core: Option<AppliedCore>,
}

/// 那个内核的运行配置摘要，以及生成它的输入和产物。
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct AppliedCore {
    /// 内核自己报的 `effective_digest`。
    pub(super) digest: String,
    pub(super) generated: SingBoxConfig,
    pub(super) deps: GenerateConfigDeps,
    pub(super) effective: UserConfig,
}

/// 接管时等内核管理接口回答的上限。
const ADOPT_TIMEOUT: Duration = Duration::from_secs(5);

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
        // 停核或重启已经开始、旧核的快照还没清时，按已经停了来判：照运行中判，会因为新世代还没
        // 读回选择而删掉记录，断开之后就再也沿用不了。
        let stopping = self
            .status
            .read()
            .is_ok_and(|status| status.running && status.main_generation != self.gate.generation());
        let applied_path = self.config.join(APPLIED_CONFIG_FILE);
        let running = !stopping
            && self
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
                let record = Applied {
                    config: applied.clone(),
                    core: self.applied_core(),
                };
                write_if_changed(&applied_path, &serde_json::to_string(&record)?)?;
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
            let applied = self.applied_record()?.map(|applied| applied.config);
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

    fn applied_record(&self) -> Result<Option<Applied>, StoreError> {
        Ok(StdFs
            .read_optional(&self.config.join(APPLIED_CONFIG_FILE))?
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    /// 接管系统起的核。只认跑着上次确认过的那份配置的核；之后它与 App 自己起的核走同样的路。
    ///
    /// `confirm` 最后再核对一次还是同一个核；`claim` 认领世代并记下归属，从它到发布状态之间没有
    /// await。任何一步不成立都返回 `false` 且不改状态，用户这时点了连接或断开也在此让位。
    pub(super) async fn adopt_running_core(
        self: &Arc<Self>,
        generation: u64,
        confirm: impl Future<Output = bool>,
        claim: impl FnOnce() -> Option<u64>,
    ) -> bool {
        let _gate = self.mesh.tailscale_state_gate().await;
        if self.gate.generation() != generation
            || self.core_lifecycle_busy()
            || self.status.read().map_or(true, |status| status.running)
        {
            return false;
        }
        let Ok(Some(Applied {
            config,
            core: Some(mut core),
        })) = self.applied_record()
        else {
            return false;
        };
        Self::restore_generate_callbacks(&mut core.deps);
        let deadline = std::time::Instant::now() + ADOPT_TIMEOUT;
        let Ok(runtime) = self
            .confirm_startup_runtime_pairing(&core.generated, generation, deadline)
            .await
        else {
            return false;
        };
        if runtime
            .active
            .as_ref()
            .is_none_or(|active| active.effective_digest != core.digest)
        {
            log::info!("系统起的核与上次确认的配置不一致，保持旁观");
            return false;
        }
        let started_at = runtime
            .control
            .get_rule_set_status(Vec::new())
            .await
            .ok()
            .and_then(|status| u64::try_from(status.instance_started_at_unix_nano).ok())
            .filter(|nanos| *nanos > 0)
            .map_or_else(now_ms, |nanos| nanos / 1_000_000);
        let binary_sha256 = self
            .tls_fingerprint_capabilities_observed()
            .await
            .0
            .binary_sha256;
        if !confirm.await {
            return false;
        }
        let Some(my_gen) = claim() else {
            return false;
        };
        let api_port = core
            .generated
            .services
            .iter()
            .flatten()
            .find(|service| service.type_field == "api")
            .map_or(0, |service| service.listen_port);
        let status = ProxyStatus {
            main_generation: my_gen,
            running: true,
            start_time: Some(started_at),
            clash_api_port: api_port,
            update_in_port: core.deps.update_in_port.unwrap_or_default(),
            subscription_update_in_port: core.deps.subscription_update_in_port.unwrap_or_default(),
            ..Default::default()
        };
        let facts = ReadyCoreFacts {
            captured_core_sha256: binary_sha256.map(|digest| (my_gen, digest)),
            ..Default::default()
        };
        let published = self.publish_ready_core(
            my_gen,
            &config,
            &core.effective,
            &core.generated,
            &core.deps,
            runtime,
            facts,
            &status,
        );
        if !matches!(published, Some(Ok(()))) {
            log::warn!("接管系统起的核没有完成：{published:?}");
            self.coex.fail_start(my_gen);
            let _publication = self.gate.lock_generation_publication();
            if self.gate.generation() == my_gen {
                self.clear_runtime_config_baseline();
            }
            return false;
        }
        self.spawn_ready_tasks(
            my_gen,
            status.clash_api_port,
            &core.effective,
            &core.generated,
            &core.deps,
            None,
            None,
        );
        let emitted = serde_json::to_value(&core.generated).unwrap_or_default();
        if let Err(error) =
            self.capture_ready_main(my_gen, &config, &core.effective, &emitted, &status)
        {
            log::warn!("接管来的核没有登记就绪：{error}");
        }
        log::info!("已接管系统起的核（世代 {my_gen}）");
        self.publish_committed_ready_main(my_gen, |publication| {
            self.push_pending_changes_under_publication(publication);
            self.push_lifecycle(&ProxyLifecycleEvent::ready());
            self.coex_committed_ready(my_gen);
        });
        true
    }

    /// 小组件、磁贴、控制中心或系统起的核正在跑时接管它，先收掉已被系统停掉的旧会话。`true` 表示
    /// 这次接管成功。
    #[cfg(target_os = "android")]
    pub(crate) async fn adopt_system_core(self: &Arc<Self>) -> bool {
        use super::android_bridge::{adopt_system_start, ready_system_core};
        self.retire_closed_android_core().await;
        let generation = self.gate.generation();
        if self.core_running() || self.core_lifecycle_busy() {
            return false;
        }
        let Some(target) = ready_system_core().await else {
            return false;
        };
        let adopted = self
            .adopt_running_core(generation, adopt_system_start(&target), || {
                self.claim_android_system_core(generation, &target)
            })
            .await;
        if !adopted {
            self.release_unadopted_android_core(&target);
        }
        adopted
    }

    /// 同上。会话身份由 [`Self::ios_system_vpn_phase`] 确认并记下，这里补上可热应用的凭据。
    #[cfg(target_os = "ios")]
    pub(crate) async fn adopt_system_core(self: &Arc<Self>) -> bool {
        self.retire_replaced_ios_session().await;
        let Some((generation, Ok(super::IosSystemVpnPhase::Ready))) =
            self.ios_system_vpn_phase().await
        else {
            return false;
        };
        let observed = self.ios_ready_session.read().ok().and_then(|slot| {
            slot.as_ref()
                .and_then(|owner| owner.live_observed_session().cloned())
        });
        let Some(observed) = observed else {
            return false;
        };
        let confirm = async {
            tauri_plugin_polaris_ios::status()
                .await
                .is_ok_and(|session| observed.matches_running_status(&session))
        };
        self.adopt_running_core(generation, confirm, || {
            let mut crash = self.crash_lock();
            let my_gen = self.claim_generation(
                Some(generation),
                polaris_core_supervisor::LifecycleKind::Start,
            )?;
            crash.reset_user_aborted();
            let mut slot = self.ios_ready_session.write().ok()?;
            let owner = slot
                .as_mut()
                .filter(|owner| owner.live_observed_session() == Some(&observed))?;
            owner.ready = Some(observed.adopt(my_gen).ok()?);
            owner.generation = my_gen;
            owner.measurement = None;
            Some(my_gen)
        })
        .await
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
#[cfg(target_os = "android")]
pub(crate) fn quick_controls_ready() {
    let Some(proxy) =
        crate::android_product_init::with_published_runtime(|owner| Arc::clone(&owner.proxy))
    else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        proxy.push_pending_changes();
        proxy.adopt_system_core().await;
        // Kotlin replays a pending widget selection at its existing status bridge.
        // Keep this explicit read even when adoption did not need to read the bridge.
        let _ = super::android_bridge::system_start_phase().await;
    });
}

#[cfg(target_os = "ios")]
pub(crate) fn quick_controls_ready(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let proxy = &app.state::<AppRuntime>().proxy;
        proxy.push_pending_changes();
        proxy.adopt_system_core().await;
        let waiting = WAITING_MODE.lock().ok().and_then(|mut mode| mode.take());
        if let Some(mode) = waiting {
            set_quick_mode(&app, mode).await;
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
    state.proxy.adopt_system_core().await;
    let response = config_update_mode(app.clone(), state.clone(), mode).await;
    let saved = matches!(
        response.as_ref().map(|response| &response.data),
        Ok(Some(SaveOutcome::Saved { .. }))
    );
    if !saved {
        log::warn!("小组件切换分流策略没有成功：{mode:?}");
    }
    // 没能接管的系统会话改不了，上面只存给了下次连接。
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
