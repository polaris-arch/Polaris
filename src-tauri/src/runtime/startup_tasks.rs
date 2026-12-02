//! 启动期延迟任务（上游 `src/main/startup-tasks.ts` 1:1 移植）。
//!
//! 四条腿，全部 fire-and-forget、绝不阻断启动（**各占各的时刻**，见
//! `startup_leg_delays_are_all_distinct`）：
//! - **2s：启动时自动连接**（`config.autoConnect` + `selectedServerId`）；Android 上另有一条
//!   **收编**腿：系统（always-on / 开机自动连接）在 Rust 不在时拉起的核，由同一条 `proxy_start` 收编。
//! - **3s：首次出口 IP 探测**。
//! - **5s：启动后自动检查更新**（`config.autoCheckUpdate !== false`）→ 有更新走既有 mini 弹窗；
//!   若 `config.autoDownloadUpdate` 也开着，**顺带后台下载安装包但绝不安装**（见 [`spawn_auto_download`]）。
//! - **7s：后台核对配套内核**（macOS / Windows），其它平台沿用 helper 可升级探测。
//!
//! WARP drain 在 `lib.rs` setup 单独接（`spawn_warp_drain`），不在本模块。
//!
//! **纯决策 / 副作用分离**（与 `subscription_scheduler` 同纪律）：能判定的全收在
//! [`decide_auto_connect`] / [`should_auto_check_update`] / [`should_auto_download_update`] /
//! [`auto_download_applicable`] / [`should_notify_helper_upgradeable`]
//! 五个纯函数（环境真值由调用方注入，全单测覆盖）；[`spawn`] 只剩「睡多久 + 调哪个既有命令 +
//! 记什么日志」的薄壳。

use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::events::channel::EVENT_HELPER_UPGRADEABLE;
use crate::runtime::helper::HelperStatusSnapshot;
use crate::runtime::update_install::{decide_install_plan, detect_run_form as decide_run_form};
use crate::runtime::AppRuntime;

/// 启动时自动连接延迟（上游 `setTimeout(..., 2000)`：等窗口 / 服务初始化完）。
const AUTO_CONNECT_DELAY_MS: u64 = 2_000;
/// 启动后自动检查更新延迟（上游 `setTimeout(..., 5000)`：避开启动高峰）。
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
/// helper 可升级探测延迟：错开上面 2s/3s/5s 三个高峰。探测会连一次 helper socket（已装时）。
const HELPER_UPGRADEABLE_DELAY_MS: u64 = 7_000;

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
pub fn should_auto_check_update(config: &Value) -> bool {
    config.get("autoCheckUpdate").and_then(Value::as_bool) != Some(false)
}

/// 挂上四条启动期延迟任务。在 `lib.rs` setup 内、主窗建好之后调用一次。
pub fn spawn(app: AppHandle) {
    spawn_auto_connect(app.clone());
    if crate::commands::updater::github_app_updates_supported() {
        spawn_auto_check_update(app.clone());
    }
    spawn_helper_upgradeable_probe(app.clone());
    spawn_exit_ip_probe(app);
}

/// 3s：首次出口 IP 探测（上游 `IpInfoService` 启动腿，错开 2s 自动连接高峰）。
/// **冷启动状态栏那格 `—` 的根治点**——
/// 在此之前 `IPINFO_CACHE` 恒空，除非用户亲手点首页「网络检测」，出口 IP 与其下游的伴测延迟一直不显。
///
/// 无条件跑：**未连核时探到的是本地直连出口**，那正是断开态状态栏该显示的真值（不是「无值」）。
/// 排程/探测/广播全收在 `commands::misc::schedule_ipinfo_refresh`（与起核/热切/停核三点同一实现），
/// 本处只负责「睡多久 + 调哪个既有编排」，不复制第二套逻辑。
fn spawn_exit_ip_probe(app: AppHandle) {
    crate::commands::misc::schedule_ipinfo_refresh(&app, EXIT_IP_PROBE_DELAY_MS);
}

/// 2s：启动时自动连接。走**既有命令** `proxy_start` 而非直接调 `ProxyRuntime::start`——命令层
/// 带 helper-missing 闸门 + 发 `EVENT_PROXY_STARTED`（托盘图标 / 前端连接态的同一真值源），
/// 绕过它就得在这里重造两份逻辑且必然漂移。
fn spawn_auto_connect(app: AppHandle) {
    // Capture before the delay so a newer explicit Start or Stop supersedes this request.
    let admission = app
        .state::<AppRuntime>()
        .proxy()
        .startup_admission()
        .inspect_err(|error| log::warn!("启动时自动连接准入拒绝: {error}"))
        .ok();
    tauri::async_runtime::spawn(async move {
        let delay = tokio::time::sleep(Duration::from_millis(AUTO_CONNECT_DELAY_MS));
        let state = app.state::<AppRuntime>();
        #[cfg(target_os = "ios")]
        {
            // Always reconcile the cold host, even if automatic Start is disabled.
            let (can_start, ()) =
                tokio::join!(state.proxy().reconcile_ios_session_on_startup(), delay);
            if !can_start {
                return;
            }
        }
        #[cfg(not(target_os = "ios"))]
        delay.await;
        let Some(admission) = admission else {
            return;
        };
        #[cfg(not(target_os = "android"))]
        if let Err(error) = state.config().admit_legacy_start() {
            log::warn!("启动时自动连接准入拒绝: {error}");
            return;
        }
        let Some(config) = load_config(&app, "启动时自动连接") else {
            return;
        };
        let android_system_started = crate::runtime::proxy::android_bridge::system_start_phase()
            .await
            .is_some();
        match decide_auto_connect(&config, android_system_started) {
            AutoConnectDecision::Disabled => {}
            AutoConnectDecision::NoServerSelected => {
                log::warn!("启动时自动连接已启用，但未选择服务器");
            }
            AutoConnectDecision::Connect { server_id } => {
                #[cfg(not(target_os = "android"))]
                if let Err(error) = state.config().admit_legacy_start() {
                    log::warn!("启动时自动连接准入拒绝: {error}");
                    return;
                }
                log::info!("启动时自动连接（节点 {server_id}）");
                // 不再把 `config` 传进去：命令层自己读盘（见 `proxy_start` 头注）。上面那份
                // 只用于 `decide_auto_connect` 的判定，与起核用哪份配置无关。
                match crate::commands::proxy::proxy_start_automatic(app.clone(), state, admission)
                    .await
                {
                    Ok(resp) if resp.success => {}
                    Ok(resp) => log::error!(
                        "启动时自动连接失败: {}",
                        resp.error.as_deref().unwrap_or("未知错误")
                    ),
                    // 命令层 Err(()) 在本仓不可达（信封化返回），仍如实记而非 unwrap panic。
                    Err(()) => log::error!("启动时自动连接失败：命令层返回错误"),
                }
            }
        }
    });
}

/// 5s：启动后自动检查更新。有更新 → 走既有 `update_popup_show`（真弹 mini 窗，对齐 上游
/// `showUpdateDialog`）+ 按 `autoDownloadUpdate` 决定要不要**后台下载**（见 [`spawn_auto_download`]）。
/// 无更新 / 失败一律只记日志——后台检查不该抢用户注意力。
fn spawn_auto_check_update(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(AUTO_CHECK_UPDATE_DELAY_MS)).await;
        let Some(config) = load_config(&app, "自动检查更新") else {
            return;
        };
        if !should_auto_check_update(&config) {
            return;
        }
        log::info!("正在自动检查更新...");
        let state = app.state::<AppRuntime>();
        let include_prerelease =
            crate::commands::updater::app_update_channel_is_prerelease(&config);
        let resp =
            match crate::commands::update_check(app.clone(), state, Some(include_prerelease), None)
                .await
            {
                Ok(r) => r,
                Err(()) => {
                    log::error!("自动检查更新异常：命令层返回错误");
                    return;
                }
            };
        if !resp.success {
            log::warn!(
                "自动检查更新失败: {}",
                resp.error.as_deref().unwrap_or("未知错误")
            );
            return;
        }
        let data = resp.data.unwrap_or(Value::Null);
        if data.get("hasUpdate").and_then(Value::as_bool) != Some(true) {
            log::info!("当前已经是最新版本");
            return;
        }
        let Some(version) = data
            .pointer("/updateInfo/version")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            // hasUpdate:true 却无 updateInfo.version = 后端契约破损，宁可不弹也不弹个空版本号。
            log::warn!("自动检查更新：hasUpdate 为真但缺 updateInfo.version，跳过弹窗");
            return;
        };
        log::info!("发现新版本: {version}");
        // Mobile uses its existing inline update entry; Tauri mobile has no secondary windows.
        // Checking and optional background downloading remain enabled on every platform.
        #[cfg(desktop)]
        {
            let current = app.package_info().version.to_string();
            let r = crate::commands::update_popup_show(
                app.clone(),
                version,
                current,
                Some(include_prerelease),
            )
            .await;
            if !r.success {
                log::warn!(
                    "更新提醒弹窗打开失败: {}",
                    r.error.as_deref().unwrap_or("未知错误")
                );
            }
        }
        // 「自动下载更新」——只下载，不安装（见 spawn_auto_download）。
        spawn_auto_download(&app, &config, data.get("updateInfo").cloned());
    });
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
/// 提示：镜像闸 `should_mirror_to_popup` 只放行用户亲手推进 progress 的弹窗。
fn spawn_auto_download(app: &AppHandle, config: &Value, update_info: Option<Value>) {
    if !should_auto_download_update(config) {
        return;
    }
    let Some(info) = update_info.filter(|v| !v.is_null()) else {
        log::warn!("自动下载更新：hasUpdate 为真但缺 updateInfo，跳过");
        return;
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
        return;
    };
    let appimage = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from);
    let portable = crate::commands::is_portable_layout(&exe_path).then(|| exe_path.clone());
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
        return;
    }

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        log::info!("自动下载更新已启用：后台下载 {file_name}（下载完成后不自动安装）");
        let state = app.state::<AppRuntime>();
        match crate::commands::update_download(app.clone(), state, info).await {
            Ok(r) if r.success => {
                let path = r
                    .data
                    .as_ref()
                    .and_then(|d| d.get("filePath"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                log::info!("自动下载更新完成：{path}（等待用户在更新页点「立即安装」）");
            }
            Ok(r) => log::warn!(
                "自动下载更新失败: {}",
                r.error.as_deref().unwrap_or("未知错误")
            ),
            Err(()) => log::warn!("自动下载更新异常：命令层返回错误"),
        }
    });
}

/// 纯决策：是否发 `event:helperUpgradeable`（proto 落后，或同 proto 的 helper build 与随包不一致，
/// 或助手兼容但本版本配套内核未安装）。
///
/// `installed && (upgradeable || selected_core_missing)`，内核缺失口径同起核门（`proxy.rs` 的配套内核安装腿）。`ready` **刻意不再查一遍** —— `helper-client` 的
/// `compute_status` 里 `upgradeable` 已经合取 `ready`；
/// 在这里重复只会制造「两处判据、改一处漏一处」。留 `installed` 是给它变异牙齿：
/// 未装的机器上 `upgradeable` 恒 false，但把判据写成恒真的形态（如直接 `true`）时这条会转红。
///
/// 事件语义 = **一次性引导**（前端 `SettingsHelper` 收到就重拉 status 并提示可升级），不是状态推送，
/// 故只在启动期发一次，不做周期重发。
#[must_use]
pub fn should_notify_helper_upgradeable(status: &HelperStatusSnapshot) -> bool {
    status.installed && (status.upgradeable || status.selected_core_missing())
}

/// A newly launched macOS or Windows App can register its own Core quietly.
/// The updater being replaced still has the previous compiled identity.
fn spawn_helper_upgradeable_probe(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(HELPER_UPGRADEABLE_DELAY_MS)).await;
        let Some(state) = app.try_state::<AppRuntime>() else {
            return;
        };
        let helper = state.helper.clone();
        use crate::runtime::helper::{
            can_try_trusted_release_registration, uses_trusted_release_registration,
            TrustedReleaseCore,
        };
        if uses_trusted_release_registration(helper.platform()) {
            let outcome = tokio::task::spawn_blocking(move || {
                let status = helper.status();
                if status.selected_core_missing()
                    && can_try_trusted_release_registration(helper.platform(), &status)
                {
                    let outcome = helper.prepare_trusted_release_core(true);
                    log::debug!("startup trusted release Core registration: {outcome:?}");
                    return outcome == Ok(TrustedReleaseCore::Registered);
                }
                false
            })
            .await;
            if matches!(outcome, Ok(true)) {
                crate::events::emit_to_main(
                    &app,
                    crate::events::channel::EVENT_HELPER_CORE_REGISTERED,
                    (),
                );
            }
            return;
        }
        let Ok(status) = tokio::task::spawn_blocking(move || helper.status()).await else {
            return;
        };
        if !should_notify_helper_upgradeable(&status) {
            return;
        }
        log::info!(
            "提权 helper 需要处理（可升级={} 配套内核缺失={}，当前 proto {:?}, helper build {:?}, expected build {}）：已通知渲染端引导",
            status.upgradeable,
            status.selected_core_missing(),
            status.version,
            status.helper_build_id,
            status.expected_build_id,
        );
        crate::events::broadcast(
            &app,
            EVENT_HELPER_UPGRADEABLE,
            json!({
                "version": status.version,
                "expectedProtocolVersion": status.expected_protocol_version,
                "helperBuildId": status.helper_build_id,
                "expectedBuildId": status.expected_build_id,
                "installed": status.installed,
                "ready": status.ready,
            }),
        );
    });
}

/// 读全量 config；失败只记日志返 None（启动期任务绝不因配置读失败 panic 或阻断）。
fn load_config(app: &AppHandle, task: &str) -> Option<Value> {
    let state = app.try_state::<AppRuntime>()?;
    match state.config().load_full() {
        Ok(c) => Some(c),
        Err(e) => {
            log::error!("{task}：读取配置失败，跳过 - {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests;
