//! 启动期延迟任务（上游 `src/main/startup-tasks.ts` 1:1 移植）。
//!
//! 四条腿，全部 fire-and-forget、绝不阻断启动（**各占各的时刻**，见
//! `startup_leg_delays_are_all_distinct`）：
//! - **2s：启动时自动连接**（`config.autoConnect` + `selectedServerId`）；Android 上系统
//!   （always-on / 开机自动连接）已经拉起的核由原生首页的同一读侧收编。
//! - **3s：首次出口 IP 探测**。
//! - **5s：启动后自动检查更新**（`config.autoCheckUpdate !== false`）→ 有更新走既有 mini 弹窗；
//!   若 `config.autoDownloadUpdate` 也开着，**顺带后台下载安装包但绝不安装**（见 [`startup_download_candidate`]）。
//! - **7s：后台核对配套内核**（macOS / Windows），其它平台沿用 helper 可升级探测。
//!
//! WARP drain 由宿主在发布运行时后接线（`spawn_warp_drain`）。
//!
//! **纯决策 / 副作用分离**（与 `subscription_scheduler` 同纪律）：能判定的全收在
//! [`decide_auto_connect`] / [`should_auto_check_update`] / [`should_auto_download_update`] /
//! [`auto_download_applicable`]
//! 四个纯函数（环境真值由调用方注入，全单测覆盖）；宿主入口只剩「睡多久 + 调哪个既有命令 +
//! 记什么日志」的薄壳。

use std::{sync::Arc, time::Duration};

#[cfg(any(desktop, target_os = "android"))]
use polaris_updater::popup::invitation::PopupInvitation;
use serde_json::Value;

#[cfg(desktop)]
use crate::runtime::helper::{HelperRuntime, StartupHelperCoreNotice};
use crate::runtime::startup_jobs::{StartupJob, StartupJobPolicy};
#[cfg(any(desktop, target_os = "android", test))]
use crate::runtime::update_install::{decide_install_plan, detect_run_form as decide_run_form};
use crate::runtime::AppRuntime;

/// 启动时自动连接延迟（上游 `setTimeout(..., 2000)`：等窗口 / 服务初始化完）。
const AUTO_CONNECT_DELAY_MS: u64 = 2_000;
/// 启动后自动检查更新延迟（上游 `setTimeout(..., 5000)`：避开启动高峰）。
#[cfg(any(desktop, target_os = "android", test))]
const AUTO_CHECK_UPDATE_DELAY_MS: u64 = 5_000;
/// 首次出口 IP 探测延迟。上游 启动腿是 2s，本仓**刻意错开到 3s**——2s 已被自动连接占着
/// （[`AUTO_CONNECT_DELAY_MS`]），撞点会让两条腿同刻触发，违反本文件既定的错峰约定。
///
/// **为什么不改成「自动连接成功后就不排这条腿」**（那样能省掉一条冗余腿，起核腿本就会重探）：
/// 自动连接**默认关**（[`decide_auto_connect`] 要求 `autoConnect` 显式为 true），且开了也可能失败
/// （无 helper / 选中节点已被订阅删掉）。这两种情况下都不会有起核腿，首探一旦被省掉就**根本不跑**
/// —— 冷启动状态栏那格恒 `—`，正是本批要根治的缺陷本身。错峰的代价是 1s，省腿的代价是把缺陷放回去。
///
/// 落地顺序的正确性另有保证：`commands::misc` 的世代闸保证「后领世代的腿胜」，本腿在起核腿之前领
/// 世代，故无论谁先探完，最终落地的都是起核腿那份带代理出口的快照。
const EXIT_IP_PROBE_DELAY_MS: u64 = 3_000;
/// Quiet Core registration runs after the other startup work.
#[cfg(any(desktop, test))]
const HELPER_CORE_REGISTRATION_DELAY_MS: u64 = 7_000;

/// 启动时自动连接决策。
#[derive(Debug, PartialEq, Eq)]
pub enum AutoConnectDecision {
    /// 开关开 + 有选中节点 → 连。
    Connect { server_id: String },
    /// 开关开但没选节点 → 只 warn（对齐 上游「已启用，但未选择服务器」分支），不静默。
    NoServerSelected,
    /// 开关关闭或系统已启动 VPN → 保持现状。
    Disabled,
}

/// 纯决策：`autoConnect` 显式为 true 才连（缺省 = 关，对齐 上游 `if (config.autoConnect && ...)`
/// 的 truthy 判定）；空串 `selectedServerId` 视同未选（上游 里 `''` 也是 falsy）。
///
/// 系统已经启动 VPN 时，打开 App 只观察现有连接。
#[must_use]
pub fn decide_auto_connect(config: &Value, system_vpn_active: bool) -> AutoConnectDecision {
    if system_vpn_active || config.get("autoConnect").and_then(Value::as_bool) != Some(true) {
        return AutoConnectDecision::Disabled;
    }
    let selected = config
        .get("selectedServerId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    match selected {
        Some(server_id) => AutoConnectDecision::Connect { server_id },
        None => AutoConnectDecision::NoServerSelected,
    }
}

/// 纯决策：`autoCheckUpdate !== false`（**缺省为开**，对齐 上游）。非 bool / 坏结构一律按开——
/// 检查更新是只读动作，误开无害，误关则用户永远收不到安全更新。
#[must_use]
#[cfg(any(desktop, target_os = "android", test))]
pub fn should_auto_check_update(config: &Value) -> bool {
    config.get("autoCheckUpdate").and_then(Value::as_bool) != Some(false)
}

/// Register the mobile startup sequence on the already published process owner.
#[cfg(mobile)]
pub(crate) fn start_native_mobile(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    probe_exit_ip: impl FnOnce(&Arc<AppRuntime>, &tokio::runtime::Handle, u64) + Send + 'static,
    #[cfg(target_os = "ios")] foreground: tokio::sync::watch::Receiver<bool>,
    #[cfg(target_os = "android")] app_cache_dir: impl FnOnce() -> Result<std::path::PathBuf, String>
        + Send
        + 'static,
) -> bool {
    let mut probe = Some(probe_exit_ip);
    #[cfg(target_os = "android")]
    let mut cache_dir = Some(app_cache_dir);
    runtime.startup_jobs.install_once(
        StartupJobPolicy {
            app_update_supported: cfg!(target_os = "android"),
            independent_exit_probe: cfg!(target_os = "android"),
        },
        |job| match job {
            StartupJob::AutoConnect => {
                spawn_mobile_auto_connect(
                    runtime,
                    executor,
                    #[cfg(target_os = "ios")]
                    probe.take(),
                    #[cfg(target_os = "ios")]
                    foreground.clone(),
                );
            }
            StartupJob::CheckAppUpdate =>
            {
                #[cfg(target_os = "android")]
                if let Some(cache) = cache_dir.take() {
                    spawn_android_startup_update(runtime, executor, cache);
                }
            }
            StartupJob::ProbeExitIp => {
                if let Some(probe) = probe.take() {
                    probe(runtime, executor, EXIT_IP_PROBE_DELAY_MS);
                }
            }
            StartupJob::RegisterHelperCore => {
                // Helper registration applies only to the desktop platform owner.
            }
        },
    )
}

#[cfg(target_os = "android")]
fn spawn_android_startup_update(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    cache: impl FnOnce() -> Result<std::path::PathBuf, String> + Send + 'static,
) {
    let runtime = Arc::downgrade(runtime);
    executor.spawn(async move {
        let Some(runtime) = runtime.upgrade() else {
            return;
        };
        run_startup_update(
            &runtime,
            env!("CARGO_PKG_VERSION").to_owned(),
            |_| async { Ok(()) },
            |info| {
                crate::commands::updater::run_app_update_download(
                    &runtime,
                    info,
                    #[cfg(test)]
                    None,
                    cache,
                )
            },
        )
        .await;
    });
}

/// Start the same post-ready sequence for the installed native desktop host.
/// The caller supplies shell effects while this owner admits jobs just once.
#[cfg(desktop)]
pub(crate) fn start_native(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    check_app_update: impl FnOnce(),
    probe_exit_ip: impl FnOnce(u64),
    publish_helper: impl FnOnce(StartupHelperCoreNotice) + Send + 'static,
) -> bool {
    let mut check_app_update = Some(check_app_update);
    let mut probe_exit_ip = Some(probe_exit_ip);
    let mut publish_helper = Some(publish_helper);
    runtime.startup_jobs.install_once(
        StartupJobPolicy {
            app_update_supported: crate::commands::updater::github_app_updates_supported(),
            independent_exit_probe: true,
        },
        |job| match job {
            StartupJob::AutoConnect => spawn_native_auto_connect(runtime, executor),
            StartupJob::CheckAppUpdate => {
                if let Some(check_app_update) = check_app_update.take() {
                    check_app_update();
                }
            }
            StartupJob::ProbeExitIp => {
                if let Some(probe_exit_ip) = probe_exit_ip.take() {
                    probe_exit_ip(EXIT_IP_PROBE_DELAY_MS);
                }
            }
            StartupJob::RegisterHelperCore => {
                if let Some(publish_helper) = publish_helper.take() {
                    let helper = runtime.helper.clone();
                    executor.spawn(async move {
                        if let Some(notice) = run_helper_core_registration(&helper).await {
                            publish_helper(notice);
                        }
                    });
                }
            }
        },
    )
}

#[cfg(desktop)]
fn spawn_native_auto_connect(runtime: &Arc<AppRuntime>, executor: &tokio::runtime::Handle) {
    let Some(admission) = automatic_admission(runtime) else {
        return;
    };
    let runtime = Arc::downgrade(runtime);
    executor.spawn(async move {
        tokio::time::sleep(Duration::from_millis(AUTO_CONNECT_DELAY_MS)).await;
        if let Some(runtime) = runtime.upgrade() {
            run_admitted_auto_connect(&runtime, Some(admission)).await;
        }
    });
}

#[cfg(mobile)]
fn spawn_mobile_auto_connect(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    #[cfg(target_os = "ios")] probe_exit_ip: Option<
        impl FnOnce(&Arc<AppRuntime>, &tokio::runtime::Handle, u64) + Send + 'static,
    >,
    #[cfg(target_os = "ios")] mut foreground: tokio::sync::watch::Receiver<bool>,
) {
    // Capture before the delay so a newer explicit Start or Stop can supersede it.
    let admission = automatic_admission(runtime);
    let runtime = Arc::downgrade(runtime);
    #[cfg(target_os = "ios")]
    let probe_executor = executor.clone();
    executor.spawn(async move {
        let delay = tokio::time::sleep(Duration::from_millis(AUTO_CONNECT_DELAY_MS));
        #[cfg(target_os = "ios")]
        {
            let Some(runtime) = runtime.upgrade() else {
                return;
            };
            // Reconcile before automatic Start even when the preference is off.
            let reconcile = async {
                let proxy = &runtime.proxy;
                let permits_start = proxy.reconcile_ios_session_on_startup().await;
                if let (false, Some(probe)) = (
                    proxy.activate_observed_ios_reads(proxy.core_generation()),
                    probe_exit_ip,
                ) {
                    probe(&runtime, &probe_executor, EXIT_IP_PROBE_DELAY_MS);
                }
                permits_start
            };
            let (permits_start, ()) = tokio::join!(reconcile, delay);
            // App Intents may load the process without opening a UIKit scene.
            // Keep NE reconciliation above independent of foreground activation.
            if permits_start && foreground.wait_for(|active| *active).await.is_ok() {
                run_admitted_auto_connect(&runtime, admission, &foreground).await;
            }
        }
        #[cfg(target_os = "android")]
        {
            delay.await;
            // A cold window may still be drawing its first unlocked frame or
            // handling Android's LAN consent when the startup delay expires.
            // Re-read configuration and system VPN custody after waiting.
            let may_start = admission.is_some()
                && runtime.upgrade().is_some_and(|owner| {
                    owner
                        .config()
                        .with_current(|config| {
                            matches!(
                                decide_auto_connect(config, false),
                                AutoConnectDecision::Connect { .. }
                            )
                        })
                        .unwrap_or(false)
                });
            if may_start && !crate::android_ui::wait_for_vpn_start_window().await {
                return;
            }
            if let Some(owner) = runtime.upgrade() {
                run_admitted_auto_connect(&owner, admission).await;
            }
        }
    });
}

async fn run_admitted_auto_connect(
    runtime: &AppRuntime,
    admission: Option<crate::runtime::proxy::StartupAdmission>,
    #[cfg(target_os = "ios")] foreground: &tokio::sync::watch::Receiver<bool>,
) {
    use crate::commands::proxy::{start_runtime_proxy, RuntimeProxyStartIntent};
    use crate::i18n;

    let Some(admission) = admission else { return };
    let Some(config) = load_startup_connect_config(runtime) else {
        return;
    };
    #[cfg(target_os = "android")]
    let system_vpn_active = !crate::runtime::proxy::android_bridge::system_start_confirmed_idle()
        .await
        || runtime.proxy().status().running;
    #[cfg(not(target_os = "android"))]
    let system_vpn_active = false;
    if !should_dispatch_auto_connect(runtime, &config, system_vpn_active) {
        return;
    }
    #[cfg(target_os = "ios")]
    let Some(_background) =
        acquire_foreground_lease(foreground, polaris_ios_services::background_time()).await
    else {
        return;
    };
    let reply = start_runtime_proxy(
        runtime,
        RuntimeProxyStartIntent::automatic(admission),
        || {
            i18n::t(
                i18n::runtime_lang(Some(runtime)),
                i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
            )
        },
    )
    .await;
    record_auto_connect_result(reply);
}

#[cfg(any(target_os = "ios", test))]
async fn acquire_foreground_lease<T>(
    foreground: &tokio::sync::watch::Receiver<bool>,
    acquire: impl std::future::Future<Output = T>,
) -> Option<T> {
    if !*foreground.borrow() {
        return None;
    }
    let lease = acquire.await;
    (*foreground.borrow()).then_some(lease)
}

fn automatic_admission(runtime: &AppRuntime) -> Option<crate::runtime::proxy::StartupAdmission> {
    runtime
        .proxy()
        .startup_admission()
        .inspect_err(|error| log::warn!("启动时自动连接准入拒绝: {error}"))
        .ok()
}

fn allow_startup_config(state: &AppRuntime) -> bool {
    #[cfg(not(target_os = "android"))]
    if let Err(error) = state.config().admit_legacy_start() {
        log::warn!("启动时自动连接准入拒绝: {error}");
        return false;
    }
    #[cfg(target_os = "android")]
    let _ = state;
    true
}

fn load_startup_connect_config(state: &AppRuntime) -> Option<Value> {
    if !allow_startup_config(state) {
        return None;
    }
    match state.config().load_full() {
        Ok(config) => Some(config),
        Err(error) => {
            log::error!("启动时自动连接：读取配置失败，跳过 - {error}");
            None
        }
    }
}

fn should_dispatch_auto_connect(
    state: &AppRuntime,
    config: &Value,
    system_vpn_active: bool,
) -> bool {
    match decide_auto_connect(config, system_vpn_active) {
        AutoConnectDecision::Disabled => false,
        AutoConnectDecision::NoServerSelected => {
            log::warn!("启动时自动连接已启用，但未选择服务器");
            false
        }
        AutoConnectDecision::Connect { server_id } => {
            if !allow_startup_config(state) {
                return false;
            }
            log::info!("启动时自动连接（节点 {server_id}）");
            true
        }
    }
}

fn record_auto_connect_result(reply: crate::response::ApiResponse<()>) {
    if !reply.success {
        log::error!(
            "启动时自动连接失败: {}",
            reply.error.as_deref().unwrap_or("未知错误")
        );
    }
}

/// Shared post-admission startup task. The selected host supplies the actual
/// window and download observers and uses its current runtime's executor.
#[cfg(any(desktop, target_os = "android"))]
pub(crate) async fn run_startup_update<Present, PresentResult, Download, DownloadResult>(
    state: &AppRuntime,
    current: String,
    present_popup: Present,
    download: Download,
) where
    Present: FnOnce(polaris_updater::popup::UpdatePopupState) -> PresentResult,
    PresentResult: std::future::Future<Output = Result<(), String>>,
    Download: FnOnce(Value) -> DownloadResult,
    DownloadResult: std::future::Future<Output = Result<crate::response::ApiResponse<Value>, ()>>,
{
    tokio::time::sleep(Duration::from_millis(AUTO_CHECK_UPDATE_DELAY_MS)).await;
    let config = match state.config().load_full() {
        Ok(config) => config,
        Err(error) => {
            log::error!("自动检查更新：读取配置失败，跳过 - {error}");
            return;
        }
    };
    if !should_auto_check_update(&config) {
        return;
    }
    log::info!("正在自动检查更新...");
    let include_prerelease = crate::commands::updater::app_update_channel_is_prerelease(&config);
    let request = crate::commands::updater::AppUpdateCheckRequest::newer(
        current.clone(),
        Some(include_prerelease),
    );
    let resp = crate::commands::updater::run_app_update_check(state, request).await;
    if !resp.success {
        log::warn!(
            "自动检查更新失败: {}",
            resp.error.as_deref().unwrap_or("未知错误")
        );
        return;
    }
    let data = resp.data.unwrap_or(Value::Null);
    let invitation =
        match PopupInvitation::from_successful_check(Some(&data), current, include_prerelease) {
            Ok(Some(invitation)) => invitation,
            Ok(None) => {
                log::info!("自动检查应用更新：当前渠道暂无可用更新");
                return;
            }
            Err(_) => {
                log::warn!("自动检查更新：hasUpdate 为真但缺 updateInfo.version，跳过弹窗");
                return;
            }
        };
    log::info!("发现新版本: {}", invitation.version());
    #[cfg(desktop)]
    state
        .updater()
        .offer_startup_update(include_prerelease, invitation.version());
    #[cfg(target_os = "android")]
    if let Some(info) = data.get("updateInfo") {
        state
            .updater()
            .record_android_startup_offer(include_prerelease, info.clone());
        crate::android_ui::signal_host();
    }
    let popup = invitation.into_state();
    if let Err(error) = present_popup(popup).await {
        log::warn!("更新提醒弹窗打开失败: {error}");
    }
    // The user may change the channel or download preference, or skip this offer.
    let Ok(config) = state.config().load_full() else {
        return;
    };
    if crate::commands::updater::app_update_channel_is_prerelease(&config) != include_prerelease {
        return;
    }
    let Some((file_name, info)) =
        startup_download_candidate(&config, data.get("updateInfo").cloned())
    else {
        return;
    };
    #[cfg(desktop)]
    if info["version"]
        .as_str()
        .is_some_and(|version| state.updater().update_is_skipped(version))
    {
        return;
    }
    log::info!("自动下载更新已启用：后台下载 {file_name}（下载完成后不自动安装）");
    match download(info).await {
        Ok(r) if r.success => {
            let path = r
                .data
                .as_ref()
                .and_then(|d| d.get("filePath"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            log::info!("自动下载更新完成：{path}（等待用户在更新页点「立即安装」）");
        }
        Ok(r) => log::warn!(
            "自动下载更新失败: {}",
            r.error.as_deref().unwrap_or("未知错误")
        ),
        Err(()) => log::warn!("自动下载更新异常：命令层返回错误"),
    }
}

/// 纯决策：检查到新版本后要不要**后台下载**（`autoDownloadUpdate === true`，**缺省关**）。
///
/// # 为什么缺省关（与 `autoCheckUpdate` 缺省开相反）
///
/// 检查只是一次几 KB 的 JSON；下载是几十 MB 的安装包，可能跑在计费/移动网络上。
/// 用户没说要，就不该替他花流量。前端那个开关的默认值同样是关。
///
/// **本开关不越过 `autoCheckUpdate`**：下载腿挂在自动检查腿的内部，用户关掉检查 ⇒ 根本没有
/// 「检查到新版本」这一刻 ⇒ 下载腿一次都不会跑。这是结构性的，不靠这里再判一次。
#[must_use]
#[cfg(any(desktop, target_os = "android", test))]
pub fn should_auto_download_update(config: &Value) -> bool {
    config.get("autoDownloadUpdate").and_then(Value::as_bool) == Some(true)
}

/// 纯决策：这份资产在**当前运行形态**下将来装得上吗？装不上就别下（下了也只能交给系统打开）。
///
/// 复用安装侧的**同一个**纯判定 [`decide_install_plan`]（`installer_path` 只被读文件名 + 做路径
/// 拼接，不碰 FS ⇒ 可拿「下载后的落点」提前问）。各写一套「什么资产能装」必然与安装侧漂移。
///
/// 典型跳过：release 里只有 `.tar.gz` 这类本仓不认识的资产（`UnknownAsset`），
/// 或 AppImage 运行形态却拿到 `.deb`（`FormMismatch` —— 那是**绝不自动提权装 deb** 的安全闸）。
///
/// # Errors
///
/// 资产名为空 / 后缀不认识 / 与当前运行形态错配 —— 一律返回可读原因（只进日志，不打断启动）。
#[cfg(any(desktop, target_os = "android", test))]
pub fn auto_download_applicable(
    os: &str,
    file_name: &str,
    exe_path: &std::path::Path,
    appimage_env: Option<&std::path::Path>,
    portable_exe: Option<&std::path::Path>,
) -> Result<(), String> {
    if file_name.trim().is_empty() {
        return Err("updateInfo.fileName 为空".to_string());
    }
    let run_form = decide_run_form(os, appimage_env, portable_exe);
    // 下载落点与 `update_download` 一致的**文件名**即可（本判定只看名字 + 目录拼接）。
    let installer = std::path::Path::new(file_name);
    decide_install_plan(
        os,
        run_form,
        installer,
        exe_path,
        appimage_env,
        portable_exe,
    )
    .map(|_| ())
    .map_err(|reject| format!("{reject:?}"))
}

/// 后台下载新版安装包（**只下载，绝不安装**）。
///
/// # 为什么不顺手装了
///
/// 安装是两段式的：`update_install` 会先返 `needConfirm + advisory`（ad-hoc 签名会被 macOS
/// Gatekeeper / Windows SmartScreen 拦、Linux deb 要弹 polkit），确认后**停代理 + 退出应用**。
/// 这三件事一件都不该在用户没点确认时发生 —— 后台悄悄把用户的代理停了并重启 App，
/// 是比「没自动更新」严重得多的问题。故本腿止于「包已就位」，安装仍由用户点。
///
/// # 起始时刻
///
/// 本腿不占固定时刻：它排在自动检查腿（T+5s）**返回之后**，起始时刻由那次 HTTP 往返决定。
///
/// # 弹窗不受影响
///
/// 下载进度经 `update:progress` 广播（设置页据此显示进度），但**不会**顶掉刚弹出的 remind
/// 提示或别的进度：后台下载没有该弹窗的操作回执，不发布弹窗状态。
#[cfg(any(desktop, target_os = "android", test))]
fn startup_download_candidate(
    config: &Value,
    update_info: Option<Value>,
) -> Option<(String, Value)> {
    if !should_auto_download_update(config) {
        return None;
    }
    let Some(info) = update_info.filter(|v| !v.is_null()) else {
        log::warn!("自动下载更新：hasUpdate 为真但缺 updateInfo，跳过");
        return None;
    };
    let file_name = info
        .get("fileName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    // 形态适配预判（**下载前**）：装不上的资产下了也白下。
    let os = std::env::consts::OS;
    let Ok(exe_path) = std::env::current_exe() else {
        log::warn!("自动下载更新：无法解析当前可执行文件路径，跳过");
        return None;
    };
    #[cfg(any(desktop, test))]
    let appimage = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from);
    #[cfg(any(desktop, test))]
    let portable =
        crate::commands::updater::is_portable_layout(&exe_path).then(|| exe_path.clone());
    #[cfg(not(any(desktop, test)))]
    let (appimage, portable): (Option<std::path::PathBuf>, Option<std::path::PathBuf>) =
        (None, None);
    if let Err(reason) = auto_download_applicable(
        os,
        &file_name,
        &exe_path,
        appimage.as_deref(),
        portable.as_deref(),
    ) {
        log::info!(
            "自动下载更新：资产「{file_name}」在当前运行形态下不适用（{reason}），跳过下载 —— \
             用户仍可在更新页手动下载并交系统处理"
        );
        return None;
    }

    Some((file_name, info))
}

#[cfg(desktop)]
async fn run_helper_core_registration(
    helper: &Arc<HelperRuntime>,
) -> Option<StartupHelperCoreNotice> {
    tokio::time::sleep(Duration::from_millis(HELPER_CORE_REGISTRATION_DELAY_MS)).await;
    let job = helper.startup_trusted_core_registration_job()?;
    tokio::task::spawn_blocking(job).await.ok().flatten()
}

#[cfg(test)]
mod tests;
