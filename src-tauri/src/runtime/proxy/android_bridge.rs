//! Android 起停核桥（Rust → Kotlin/libbox）的 Rust 半边。
//!
//! 设计与判据：`~/docs/polaris/design/polaris-android-rust-kotlin-bridge-design-2026-09-04.md`。
//! Kotlin 半边：`src-tauri/gen/android/app/src/main/java/com/polaris2/app/vpn/PolarisVpnPlugin.kt`。
//! 两侧的命令面由 `scripts/check-android-bridge.mjs` 双向对拍（改一侧不改另一侧 ⇒ 门红）。
//!
//! # 为什么走 Tauri plugin 而不是裸 JNI
//!
//! 硬要求是「Android 起核失败 ⇒ Rust 侧一个**有码**的 `StartError`」，而
//! `invoke.reject(msg, code)` → `ErrorResponse.code` 是这条链上唯一不用自己造轮子的实现
//! （裸 JNI 要自己定义「返回串怎么编码 code」，那是第二份约定且没人守）。零新增依赖也是承重的：
//! `jni` 在 lock 里同时存在 0.21.1 与 0.22.4 两个传递版本，直接依赖必须挑一个，挑错是链接期才炸。
//!
//! # 🔴 超时是**判据的一部分**，不是保险丝
//!
//! `run_command`（`tauri-2.11.5/src/plugin/mobile.rs:440`）把调用投递到 `run_on_android_context`，
//! 后者在 `tauri-runtime-wry-2.11.4/src/lib.rs:2863` 直接转 wry 的 `dispatch(f)` —— 即压进主线程
//! （activity looper）的队列。**若 activity 不在，闭包只是排队、永不执行，`await` 永久挂起**，
//! 而 `PluginInvokeError` 自身**没有** timeout 变体。不套 `tokio::time::timeout` 就是挂死，
//! 那正是本批明令禁止的「静默没起来」。
//!
//! 起停核的**桥调用**今天仍只从 WebView 里的 IPC 发起（activity 必在）。但隧道本身已不止这一个
//! 入口（2026-09-25）：always-on VPN 与开机自动连接（Kotlin `BootReceiver`）会在**没有 Rust** 的
//! 时候由系统直接拉起 `PolarisVpnService`，配置读 Rust 上次落盘的同一份文件（Kotlin `SystemStart`）。
//! Rust 读取该进程的阶段供界面显示。用户显式重新连接时才经既有停核和起核链路接手。

#[cfg(target_os = "android")]
use std::time::Duration;

use polaris_core_supervisor::config_gate::{verdict_from_libbox_check, ConfigCheckVerdict};

use super::android_capacity::CapacityClosed;
use super::code;

/// The old Android bridge starts and stops through detached tasks. A dropped
/// waiter or timeout leaves a request that may still mutate the service; no
/// later global `stop: ()` ACK can clear that uncertainty for this registry.
#[derive(Clone)]
pub(super) struct AndroidRequestBirth {
    pub(super) identity: std::sync::Arc<()>,
    pub(super) main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
}

impl AndroidRequestBirth {
    pub(super) fn same(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.identity, &other.identity)
    }
}

/// 桥的 Kotlin 侧插件标识（`register_android_plugin` 会拼成 `com/polaris2/app/vpn/PolarisVpnPlugin`）。
#[cfg(target_os = "android")]
const PLUGIN_IDENTIFIER: &str = "com.polaris2.app.vpn";

/// 桥的 Kotlin 侧类名。改它必须同时改 Kotlin 侧的文件名与类名 —— 反射失配是运行期才炸。
#[cfg(target_os = "android")]
const PLUGIN_CLASS: &str = "PolarisVpnPlugin";

/// Tauri 插件名（`run_mobile_plugin_async` 按它找 Kotlin 侧 `PluginManager` 里的 handle）。
#[cfg(target_os = "android")]
const PLUGIN_NAME: &str = "polaris-vpn";

/// 起核桥超时。取 30s 的依据：Kotlin 侧 `startOrReloadService` 同步走完内核启动，生产规模配置
/// （二十余个 `.srs` + naive 出站逐个建 Cronet Engine）在低端机上可达十几秒；再短会把慢起误判成挂死。
///
/// 三个常量一律 `cfg(android)` 而不是 `#[allow(dead_code)]`：allow 会把**真正**变成死代码的那天
/// 一并盖住（本仓既定口径，见 `app_language.rs:68`）。相对大小由下方编译期断言守。
#[cfg(target_os = "android")]
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// 停核桥超时。停机只做「关 fd → 关内核 → stopSelf」，比起核短一档。
#[cfg(target_os = "android")]
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// 闸门 `checkConfig` 超时。纯 CPU 的 decode+initialize（不 `Start`、不绑端口、不开 `cache.db`），
/// 与桌面 `CONFIG_CHECK_TIMEOUT` 同量级；超时走 `Unavailable` ⇒ fail-open 放行到起核。
#[cfg(target_os = "android")]
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// 交互授权单独给两分钟；超时后的回调只结算授权，不得自行起核。
#[cfg(target_os = "android")]
const AUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Native APK permission waiting expires at 90s; this also bounds delayed Activity dispatch.
#[cfg(target_os = "android")]
const APK_PERMISSION_TIMEOUT: Duration = Duration::from_secs(120);

/// 本地状态读写超时（系统起核对账 `systemStartStatus`、开机自动连接开关的读/写）。Kotlin 侧只读桥内存
/// 两位 / 读写 `noBackupFilesDir` 里一个标记文件。
#[cfg(target_os = "android")]
const LOCAL_STATE_TIMEOUT: Duration = Duration::from_secs(5);

/// 交系统安装器超时（W-21）。Kotlin 侧只做「查一次安装权限 + `FileProvider.getUriForFile` +
/// `startActivity`」，全是本地调用与一次 binder 往返，比 `checkConfig` 的 decode+initialize 还轻。
///
/// **它不是「装完」的预算**：`startActivity` 一返回这条腿就结束了，之后是系统安装器与用户的事，
/// 我们既不等也等不到。把它设成分钟级只会让「交不出去」这件事晚几十秒才被说出来。
#[cfg(target_os = "android")]
const INSTALL_APK_TIMEOUT: Duration = Duration::from_secs(10);

/// 已装应用枚举超时（W-09b）。它是六档里**唯一随机器规模变的**一档：一台装了两三百个应用的
/// 机器要为每条结果 `loadLabel`（读对方 APK 的资源），实测量级是几百毫秒到几秒。
///
/// 取 20s 的依据：比 `stop`（只拆隧道）宽，比 `start`（同步走完内核启动）窄 —— 它比停核重、
/// 比起核轻。再短会把「应用装得多」误判成挂死，而那条腿失败的用户可见后果是「挑不了应用」。
#[cfg(target_os = "android")]
const INSTALLED_APPS_TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BindableInterface {
    pub name: String,
    pub display_name: String,
    pub is_up: bool,
    pub addresses: Vec<String>,
}

#[cfg(target_os = "android")]
pub(crate) async fn bindable_interfaces() -> Result<Vec<BindableInterface>, String> {
    #[derive(serde::Deserialize)]
    struct BindableInterfacesResponse {
        interfaces: Vec<BindableInterface>,
    }
    let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
    call_with_budget::<BindableInterfacesResponse, _>(
        plugin,
        "listBindableInterfaces",
        (),
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    .map(|response| response.interfaces)
    .map_err(|error| match error {
        BridgeCallError::Invoke(_) => "Android network interface enumeration failed".to_owned(),
        BridgeCallError::TimedOut => "Android network interface enumeration timed out".to_owned(),
        BridgeCallError::TaskFailed(_) => {
            "Android network interface enumeration unavailable".to_owned()
        }
    })
}

#[cfg(target_os = "android")]
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceConditionsArgs {
    query_id: String,
}

/// Optional versioned native history is decoded separately: malformed/missing history never invents zero
/// and never erases valid metered/power-save policy readings from an older bridge.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceConditionsWire {
    metered: bool,
    power_save: bool,
    #[serde(default)]
    network_offline: bool,
    #[serde(default)]
    query_id: serde_json::Value,
    #[serde(default)]
    network_observation: serde_json::Value,
}

#[cfg(any(target_os = "android", test))]
#[derive(Debug)]
pub(crate) struct QueriedDeviceConditions {
    pub metered: bool,
    pub power_save: bool,
    pub network_offline: bool,
    pub network: Option<crate::runtime::auto_select::NativeNetworkObservation>,
}

#[cfg(any(target_os = "android", test))]
fn exact_decimal(value: &serde_json::Value) -> Option<u64> {
    let text = value.as_str()?;
    let integer = text.parse::<u64>().ok()?;
    (integer.to_string() == text).then_some(integer)
}

#[cfg(any(target_os = "android", test))]
fn decode_network(
    query: u64,
    response: &DeviceConditionsWire,
) -> Option<crate::runtime::auto_select::NativeNetworkObservation> {
    if exact_decimal(&response.query_id)? != query {
        return None;
    }
    let object = response.network_observation.as_object()?;
    if object.get("version")?.as_u64()? != 1 {
        return None;
    }
    let source = object.get("sourceEpoch")?.as_str()?;
    let uuid = uuid::Uuid::parse_str(source).ok()?;
    if uuid.to_string() != source {
        return None;
    }
    let seq = exact_decimal(object.get("seq")?)?;
    // Kotlin's producer is Long: reject integers outside its exact nonnegative domain.
    if seq > i64::MAX as u64 {
        return None;
    }
    Some(crate::runtime::auto_select::NativeNetworkObservation {
        query,
        source: source.to_owned(),
        seq,
        current_known: object.get("currentKnown")?.as_bool()?,
        coverage_gap: object.get("coverageGap")?.as_bool()?,
    })
}

/// Issue and completion/publication admission share one short metadata lock, never held across native I/O.
#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct DeviceQueryGate {
    issued: u64,
}

#[cfg(any(target_os = "android", test))]
impl DeviceQueryGate {
    fn issue(&mut self) -> Option<u64> {
        self.issued = self.issued.checked_add(1)?;
        Some(self.issued)
    }
    fn finish(&self, query: u64, wire: DeviceConditionsWire) -> Option<QueriedDeviceConditions> {
        if query == 0 || query != self.issued {
            return None;
        }
        Some(QueriedDeviceConditions {
            metered: wire.metered,
            power_save: wire.power_save,
            network_offline: wire.network_offline,
            network: decode_network(query, &wire),
        })
    }
    fn publish<R>(
        &self,
        observation: &crate::runtime::auto_select::NativeNetworkObservation,
        consume: impl FnOnce(&crate::runtime::auto_select::NativeNetworkObservation) -> R,
    ) -> Option<R> {
        (observation.query != 0 && observation.query == self.issued).then(|| consume(observation))
    }
}

#[cfg(target_os = "android")]
static DEVICE_QUERIES: std::sync::Mutex<DeviceQueryGate> =
    std::sync::Mutex::new(DeviceQueryGate { issued: 0 });

#[cfg(target_os = "android")]
pub(crate) fn publish_device_network(
    observation: &crate::runtime::auto_select::NativeNetworkObservation,
    consume: impl FnOnce(&crate::runtime::auto_select::NativeNetworkObservation),
) {
    DEVICE_QUERIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .publish(observation, consume);
}

/// The actual query orchestration, with native I/O injected for host tests. No response-side cache mutation.
#[cfg(any(target_os = "android", test))]
async fn read_device_conditions_from<F>(
    queries: &std::sync::Mutex<DeviceQueryGate>,
    invoke: impl FnOnce(u64) -> F,
) -> Result<QueriedDeviceConditions, String>
where
    F: std::future::Future<Output = Result<DeviceConditionsWire, String>>,
{
    let query = queries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .issue()
        .ok_or_else(|| "Android device query sequence exhausted".to_owned())?;
    let wire = invoke(query).await?;
    queries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(query, wire)
        .ok_or_else(|| "Android device conditions query superseded".to_owned())
}

/// Read-only bounded query. Detached timeout callbacks cannot publish, and superseded results cannot switch source.
#[cfg(target_os = "android")]
pub(crate) async fn device_conditions() -> Result<QueriedDeviceConditions, String> {
    read_device_conditions_from(&DEVICE_QUERIES, invoke_device_conditions).await
}

/// Subscription admission only consumes a fresh offline bit and owns no measurement history.
#[cfg(target_os = "android")]
pub(crate) async fn device_network_offline() -> bool {
    invoke_device_conditions(0)
        .await
        .is_ok_and(|wire| wire.network_offline)
}

#[cfg(target_os = "android")]
async fn invoke_device_conditions(query: u64) -> Result<DeviceConditionsWire, String> {
    let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
    call_with_budget::<DeviceConditionsWire, _>(
        plugin,
        "deviceConditions",
        DeviceConditionsArgs {
            query_id: query.to_string(),
        },
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    .map_err(|error| match error {
        BridgeCallError::Invoke(_) => "Android device conditions query failed".to_owned(),
        BridgeCallError::TimedOut => "Android device conditions query timed out".to_owned(),
        BridgeCallError::TaskFailed(_) => "Android device conditions query unavailable".to_owned(),
    })
}

/// 编译期核对 Android 桥的相对超时预算。
///
/// 本地状态读写的预算短于配置校验。停核、枚举已装应用、起核依次允许更长的等待。
#[cfg(target_os = "android")]
const _: () = {
    assert!(CHECK_TIMEOUT.as_secs() < STOP_TIMEOUT.as_secs());
    assert!(STOP_TIMEOUT.as_secs() < START_TIMEOUT.as_secs());
    assert!(START_TIMEOUT.as_secs() <= 60);
    // 新两档各自挂在链条上，而不是硬塞进那条全序里：`installApk` 与 `checkConfig` 允许同档
    // （两者都是「一次本地重活」量级），故这里用 `<=` 而不是 `<` —— 写 `<` 会逼下一个人为了
    // 满足一条并不存在的约束去改一个与它无关的数。
    assert!(INSTALL_APK_TIMEOUT.as_secs() <= CHECK_TIMEOUT.as_secs());
    assert!(STOP_TIMEOUT.as_secs() < INSTALLED_APPS_TIMEOUT.as_secs());
    assert!(INSTALLED_APPS_TIMEOUT.as_secs() < START_TIMEOUT.as_secs());
    assert!(LOCAL_STATE_TIMEOUT.as_secs() < CHECK_TIMEOUT.as_secs());
};

/// 一条**用户可见的**已装应用（Kotlin `installedApp(…)` 工厂造的回包元素）。
///
/// 消费方是「自定义应用分流」的包名选择器：`CustomAppPreset` 只带 `processNames`（桌面语义），
/// 而 Android 侧 `addDisallowedApplication` 认的是 applicationId，故
/// `crates/config-engine/src/user_config/app_rules_preset.rs` 里自定义预设的 `package_names`
/// 今天恒空 —— 「自定义应用设成直连」在 Android 上一条规则都命不中，且是静默的。本类型是那一格
/// 的数据源。
///
/// 字段名与 Kotlin `installedApp` 里的三个 `put(…)` 逐字对齐，由
/// `scripts/check-android-bridge.mjs` 的 A12 双向对拍（函数名 `installedApp` ⇄ 结构体名
/// `InstalledApp` 同源，不维护映射表）。
///
/// `allow(dead_code)` **只挂在非 Android**：那里 [`installed_apps`] 结构上只可能返回 `Err`，
/// 三个字段自然没有读点。Android 编译单元里不挂 —— 真有一格变死时它照常自曝（本仓既定口径）。
#[cfg_attr(
    not(target_os = "android"),
    allow(
        dead_code,
        reason = "non-Android has no package manager; installed_apps() can only return Err"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledApp {
    /// 显示名（`ResolveInfo.loadLabel`）。同一个包在不同语言下不同，故**不能**当标识用。
    pub label: String,
    /// applicationId —— 这才是标识，也是路由规则真正要存的那一列。
    pub package_name: String,
    /// 是否系统应用（`FLAG_SYSTEM`）。只给渲染端分组用，后端不消费。
    pub system: bool,
}

/// 「把 APK 交给系统安装器」这一次的结局。
///
/// 🔴 `handed_off == false` **不是错误**，是一个有原因的事实：用户没授予「安装未知应用」是
/// 最常见的一种，而它的下一步（去那一页按开关）与「桥挂了」完全不同。把两者压成同一个 `Err`
/// 会让界面只能说一句「安装失败」—— 那正是本条腿要消灭的形态。
///
/// `reason` 的取值集由 Kotlin 侧 `PolarisVpnPlugin` 的 `REASON_*` 常量收口（本侧不解释、不翻译、
/// 不兜底，原样转述给调用方）。
#[cfg_attr(
    not(target_os = "android"),
    allow(
        dead_code,
        reason = "non-Android has no system package installer; the handoff only returns Err"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApkHandoff {
    /// 系统安装器真的被拉起来了。之后是用户与系统的事，本进程既不等也等不到结果。
    pub handed_off: bool,
    /// 没交出去的原因码（Kotlin 侧 `REASON_*`）。`handed_off == true` 时恒 `None`。
    pub reason: Option<String>,
}

/// 桥失败的两轴：用户可见消息 + [`code`] 模块里的结构化码。
pub(super) type BridgeError = (String, &'static str);

/// Builder calls accepted before `establish()` and fd ownership accepted by the exact
/// main-core attempt. This is observed scope, not a `PlatformReceipt::Complete` verdict.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidTunScope {
    pub auto_route: bool,
    pub routes: Vec<String>,
    pub excluded_routes: Vec<String>,
    pub skipped_excludes: Vec<String>,
    pub allowed_packages: Vec<String>,
    pub excluded_packages: Vec<String>,
    pub skipped_packages: Vec<String>,
}

/// Only a successful, same-attempt libbox start can produce this bridge response.
/// `tun=None` means OS protection is unknown, even when the core started.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidStartReceipt {
    pub run_id: String,
    pub birth_nonce: String,
    pub config_digest: String,
    pub claim: Option<String>,
    pub tun: Option<AndroidTunScope>,
}

impl AndroidStartReceipt {
    #[cfg(any(target_os = "android", test))]
    fn matches_request(&self, run_id: &str, config_digest: &str, claim: Option<&str>) -> bool {
        self.exact_target().is_valid()
            && self.run_id == run_id
            && self.config_digest == config_digest
            && self.claim.as_deref() == claim
    }

    pub(super) fn exact_target(&self) -> AndroidExactTarget {
        AndroidExactTarget {
            run_id: self.run_id.clone(),
            birth_nonce: self.birth_nonce.clone(),
        }
    }

    /// Necessary observed facts only. The coordinator still has to compare plan Q,
    /// app scope, excluded routes, claim, and live generation before any Complete.
    #[cfg(any(target_os = "android", test))]
    pub(super) fn managed_tun_evidence(&self) -> Option<&AndroidTunScope> {
        let tun = self.tun.as_ref()?;
        (self.claim.is_some()
            && tun.auto_route
            && !tun.routes.is_empty()
            && tun.skipped_excludes.is_empty()
            && tun.skipped_packages.is_empty())
        .then_some(tun)
    }
}

/// The attempt's birth nonce comes from Kotlin, not from the request or Service instance.
/// A run ID alone may be reused after Service recreation and is not a stop authority.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidExactTarget {
    pub run_id: String,
    pub birth_nonce: String,
}

impl AndroidExactTarget {
    pub(super) fn is_valid(&self) -> bool {
        !self.run_id.is_empty()
            && self.run_id.trim() == self.run_id
            && self.run_id.encode_utf16().count() <= 128
            && !self.birth_nonce.is_empty()
            && self.birth_nonce.trim() == self.birth_nonce
            && self.birth_nonce.encode_utf16().count() <= 128
    }
}

/// Apply only a new native exclusion table to the original acknowledged Android TUN.
#[cfg(target_os = "android")]
pub(super) enum AndroidTailnetRouteOutcome {
    Applied,
    Retained(String),
    Unconfirmed(String),
}

#[cfg(target_os = "android")]
pub(super) async fn apply_tailnet_route_exclusions(
    attempt: &AndroidExactTarget,
    incarnation: &str,
    applied_revision: u64,
    effective_digest: &str,
    control_revision: u64,
    expected: &[String],
    target: &[String],
) -> AndroidTailnetRouteOutcome {
    use AndroidTailnetRouteOutcome::{Applied, Retained, Unconfirmed};
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TailnetRouteArgs {
        run_id: String,
        birth_nonce: String,
        nonce: String,
        incarnation: String,
        applied_revision: String,
        effective_digest: String,
        control_revision: String,
        deadline_elapsed_millis: String,
        positive_routes: bool,
        expected: Vec<String>,
        target: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct RouteReceipt {
        run_id: String,
        birth_nonce: String,
        nonce: String,
        applied: bool,
    }
    if !attempt.is_valid() {
        return Retained("Android 路由更新缺少确切主核身份".into());
    }
    let nonce = uuid::Uuid::new_v4().to_string();
    let plugin = match plugin_handle() {
        Ok(plugin) => plugin,
        Err((message, _)) => return Retained(message),
    };
    // Before API 33 VpnService accepts included ranges only, the same
    // complement that Libbox installs when opening the original interface.
    let Some(api) = android_system_properties::AndroidSystemProperties::new()
        .get("ro.build.version.sdk")
        .and_then(|value| value.parse::<u32>().ok())
    else {
        return Retained("Android 无法读取系统路由 API 版本".into());
    };
    let positive_routes = api < 33;
    let project = |excluded: &[String]| {
        if positive_routes {
            polaris_config_engine::user_config::cidr::subtract_cidrs(
                &["0.0.0.0/0".into(), "::/0".into()],
                excluded,
            )
        } else {
            excluded.to_vec()
        }
    };
    // Same clock as Android SystemClock.elapsedRealtime, including device sleep.
    // A Tauri invoke queued past its waiter must not start a late VPN change.
    let Ok(boot_time) = nix::time::clock_gettime(nix::time::ClockId::CLOCK_BOOTTIME) else {
        return Retained("Android 无法确认路由更新时限".into());
    };
    let elapsed_millis =
        boot_time.tv_sec() as u128 * 1_000 + boot_time.tv_nsec() as u128 / 1_000_000;
    let response = match call_with_budget::<RouteReceipt, _>(
        plugin,
        "applyTailnetRouteExclusions",
        TailnetRouteArgs {
            run_id: attempt.run_id.clone(),
            birth_nonce: attempt.birth_nonce.clone(),
            nonce: nonce.clone(),
            incarnation: incarnation.into(),
            applied_revision: applied_revision.to_string(),
            effective_digest: effective_digest.into(),
            control_revision: control_revision.to_string(),
            deadline_elapsed_millis: (elapsed_millis + STOP_TIMEOUT.as_millis()).to_string(),
            positive_routes,
            expected: project(expected),
            target: project(target),
        },
        STOP_TIMEOUT,
        None,
    )
    .await
    {
        Ok(response) => response,
        Err(BridgeCallError::Invoke(tauri::plugin::mobile::PluginInvokeError::InvokeRejected(
            rejection,
        ))) => {
            return match rejection.code.as_deref() {
                Some("ANDROID_TUN_ROUTE_UNSUPPORTED") => {
                    Retained("此 Android 环境不支持在线更新 VPN 路由，请重新连接".into())
                }
                Some("ANDROID_TUN_ROUTE_RETAINED") => Retained("Android 未改动 VPN 路由".into()),
                _ => Unconfirmed("Android 未确认路由切换，当前路由状态待核实".into()),
            }
        }
        Err(_) => return Unconfirmed("Android 未确认路由切换，当前路由状态待核实".into()),
    };
    if response.run_id != attempt.run_id
        || response.birth_nonce != attempt.birth_nonce
        || response.nonce != nonce
    {
        return Unconfirmed("Android 路由切换回执与原主核不匹配".into());
    }
    if !response.applied {
        return Retained("Android 路由切换失败，已恢复原路由".into());
    }
    Applied
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[cfg(any(target_os = "android", test))]
pub(super) enum AndroidExactStopState {
    Closed,
    AlreadyGone,
    Busy,
    Unknown,
}

/// Closed/AlreadyGone require the Kotlin registry's exact native-close tombstone.
/// Busy is custody only; Unknown never authorizes a replacement start.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidExactStopReceipt {
    pub run_id: String,
    pub birth_nonce: String,
    pub state: AndroidExactStopState,
    pub reason: Option<String>,
}

#[cfg(any(target_os = "android", test))]
impl AndroidExactStopReceipt {
    fn matches_target(&self, target: &AndroidExactTarget) -> bool {
        self.run_id == target.run_id
            && self.birth_nonce == target.birth_nonce
            && match self.state {
                AndroidExactStopState::Unknown => self
                    .reason
                    .as_ref()
                    .is_some_and(|reason| !reason.is_empty()),
                _ => self.reason.is_none(),
            }
    }

    pub(super) fn confirms_closed(&self) -> bool {
        // Target-local native close only: not registry vacancy or Android OS Complete.
        matches!(
            self.state,
            AndroidExactStopState::Closed | AndroidExactStopState::AlreadyGone
        )
    }
}

#[cfg(target_os = "android")]
fn exact_main_core_result(
    result: Result<AndroidExactStopReceipt, BridgeCallError>,
    target: &AndroidExactTarget,
) -> Result<AndroidExactStopReceipt, String> {
    let receipt = result.map_err(|error| match error {
        BridgeCallError::Invoke(e) => format!("Android 确切主核桥失败：{e}"),
        BridgeCallError::TimedOut => "Android 确切主核桥超时，目标状态未知".to_string(),
        BridgeCallError::TaskFailed(e) => format!("Android 确切主核桥投递失败：{e}"),
    })?;
    if receipt.matches_target(target) {
        Ok(receipt)
    } else {
        Err("Android 确切主核回执身份或形状无效，目标状态未知".into())
    }
}

/** Read only: absent registry state, a lost process, and a different owner remain Unknown. */
#[cfg(any(target_os = "android", test))]
pub(super) async fn main_core_exact_status(
    target: &AndroidExactTarget,
) -> Result<AndroidExactStopReceipt, String> {
    if !target.is_valid() {
        return Err("Android 确切主核目标无效".into());
    }
    #[cfg(target_os = "android")]
    {
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        let result = call_with_budget::<AndroidExactStopReceipt, _>(
            plugin,
            "mainCoreExactStatus",
            AndroidExactTarget {
                run_id: target.run_id.clone(),
                birth_nonce: target.birth_nonce.clone(),
            },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await;
        exact_main_core_result(result, target)
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("本平台没有 Android 确切主核状态来源".into())
    }
}

/** Request close of only this exact attempt; request delivery is never an exit receipt. */
#[cfg(any(target_os = "android", test))]
pub(super) async fn stop_core_exact(
    target: &AndroidExactTarget,
) -> Result<AndroidExactStopReceipt, String> {
    if !target.is_valid() {
        return Err("Android 确切主核目标无效".into());
    }
    #[cfg(target_os = "android")]
    {
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        let result = call_with_budget::<AndroidExactStopReceipt, _>(
            plugin,
            "stopMainCoreExact",
            AndroidExactTarget {
                run_id: target.run_id.clone(),
                birth_nonce: target.birth_nonce.clone(),
            },
            STOP_TIMEOUT,
            None,
        )
        .await;
        exact_main_core_result(result, target)
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("本平台没有 Android 确切主核停机来源".into())
    }
}

/// A registry snapshot is not a liveness probe, nor a NoOldCore receipt by itself.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidMainCoreOwnership {
    pub state: String,
    pub run_id: Option<String>,
}

#[cfg(any(target_os = "android", test))]
pub(super) async fn main_core_ownership() -> Result<AndroidMainCoreOwnership, String> {
    #[cfg(target_os = "android")]
    {
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        let result = call_with_budget::<AndroidMainCoreOwnership, _>(
            plugin,
            "mainCoreOwnership",
            (),
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        .map_err(|error| match error {
            BridgeCallError::Invoke(e) => format!("Android 主核归属读取失败：{e}"),
            BridgeCallError::TimedOut => "Android 主核归属读取超时，归属未知".to_string(),
            BridgeCallError::TaskFailed(e) => format!("Android 主核归属投递失败：{e}"),
        })?;
        match (result.state.as_str(), result.run_id.as_deref()) {
            ("absent", None) => Ok(result),
            ("starting" | "acknowledged" | "closing" | "cleanupUnknown", Some(id))
                if !id.is_empty() =>
            {
                Ok(result)
            }
            _ => Err("Android 主核归属回执形状无效，归属未知".to_string()),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("本平台没有 Android 主核归属来源".to_string())
    }
}

/// Process-local fence status only. This does not acquire the fence, publish a
/// Preparing marker, or establish a global NoOldCore receipt.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AndroidLegacyDrainStatus {
    pub fence_id: String,
    pub process_nonce: String,
    pub state: String,
    pub run_id: Option<String>,
    pub closed_run_id: Option<String>,
    pub reason: Option<String>,
}

#[cfg(any(target_os = "android", test))]
impl AndroidLegacyDrainStatus {
    fn matches_request(&self, fence_id: &str) -> bool {
        if self.fence_id != fence_id || self.process_nonce.is_empty() {
            return false;
        }
        match self.state.as_str() {
            "vacant" => {
                self.run_id.is_none()
                    && self.reason.is_none()
                    && self.closed_run_id.as_ref().is_none_or(|id| !id.is_empty())
            }
            "owned" => {
                self.run_id.as_ref().is_some_and(|id| !id.is_empty())
                    && self.closed_run_id.is_none()
                    && self.reason.is_none()
            }
            "unknown" => self
                .reason
                .as_ref()
                .is_some_and(|reason| !reason.is_empty()),
            _ => false,
        }
    }
}

#[cfg(any(target_os = "android", test))]
pub(super) async fn legacy_drain_status(
    fence_id: &str,
) -> Result<AndroidLegacyDrainStatus, String> {
    if fence_id.is_empty() || fence_id.trim() != fence_id {
        return Err("Android legacy fence ID 无效".into());
    }
    #[cfg(target_os = "android")]
    {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct FenceArgs {
            fence_id: String,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        let status = call_with_budget::<AndroidLegacyDrainStatus, _>(
            plugin,
            "legacyDrainStatus",
            FenceArgs {
                fence_id: fence_id.to_owned(),
            },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        .map_err(|error| match error {
            BridgeCallError::Invoke(e) => format!("Android legacy fence 读取失败：{e}"),
            BridgeCallError::TimedOut => "Android legacy fence 读取超时，旧核未知".into(),
            BridgeCallError::TaskFailed(e) => format!("Android legacy fence 投递失败：{e}"),
        })?;
        if status.matches_request(fence_id) {
            Ok(status)
        } else {
            Err("Android legacy fence 回执身份或形状无效，旧核未知".into())
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("本平台没有 Android legacy fence 来源".into())
    }
}

/// Kotlin 侧 `reject(msg, code)` 的 code → 本仓码的**白名单**映射。
///
/// **必须是白名单而不是原样透传**：`code` 模块的头注写死了「只收录控制流位置能诚实断言的码」，
/// 而透传等于让 Kotlin 侧可以凭空造一个本仓从未声明的码，直接绕过前端覆盖门
/// （`proxy-error-key-coverage.test.ts` 的 G1 只对账 Rust `mod code` 的声明集）。
/// 认不出来的一律降到 `STARTUP_FAILED`：那是「起核腿失败」这一事实本身，不是猜测。
fn map_rejected_code(code: Option<&str>) -> &'static str {
    match code {
        Some(c) if c == code::VPN_PERMISSION_DENIED => code::VPN_PERMISSION_DENIED,
        Some(c) if c == code::SYSTEM_INTERFACE_UNSUPPORTED => code::SYSTEM_INTERFACE_UNSUPPORTED,
        Some(c) if CapacityClosed::from_code(Some(c)).is_some() => {
            code::ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED
        }
        Some(c) if c == ENDPOINT_RETIRED_NO_BIRTH => ENDPOINT_RETIRED_NO_BIRTH,
        Some(c) if c == MAIN_BUSY_NO_BIRTH => MAIN_BUSY_NO_BIRTH,
        _ => code::STARTUP_FAILED,
    }
}

/// Kotlin emits this only before VpnBridge.beginStart/native attempt creation.
/// It is an internal retry receipt, never exposed as a ProxyStatus error code.
pub(super) const ENDPOINT_RETIRED_NO_BIRTH: &str = "API_ENDPOINT_RETIRED";
pub(super) const MAIN_BUSY_NO_BIRTH: &str = "ANDROID_MAIN_BUSY_NO_BIRTH";

#[cfg(any(target_os = "android", test))]
mod lifecycle_observation;

#[cfg(target_os = "android")]
mod handle {
    use super::lifecycle_observation::{LifecycleEvent, Observation, SystemStatusEvent};
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use tauri::plugin::PluginHandle;
    use tauri::Wry;

    /// 插件句柄。
    ///
    /// **`OnceLock` 而非构造参数**（同 `ProxyRuntime::error_emitter` 的理由）：`PluginApi` 只在
    /// Tauri `setup` 之后才有，而 `ProxyRuntime` 在 `AppRuntime::new(config_dir)` 里就得造出来。
    /// 未接线（setup 前的极早期失败）⇒ 起停核返一个**有码**的错误，绝不 panic、也绝不静默成功。
    pub(super) static PLUGIN: OnceLock<PluginHandle<Wry>> = OnceLock::new();

    // One process channel, not a new permanent Tauri callback per start.
    static EVENTS: OnceLock<tauri::ipc::Channel> = OnceLock::new();
    static OBSERVATION: OnceLock<Mutex<Observation>> = OnceLock::new();
    pub(super) fn observation() -> &'static Mutex<Observation> {
        OBSERVATION.get_or_init(|| Mutex::new(Observation::default()))
    }
    /// 系统侧停掉或拉起了核：收掉停掉的，接管起来的。
    fn follow_system_core() {
        if let Some(app) = PLUGIN.get().map(|plugin| plugin.app().clone()) {
            tauri::async_runtime::spawn(async move {
                use tauri::Manager;
                if let Some(state) = app.try_state::<crate::AppRuntime>() {
                    state.proxy.adopt_system_core().await;
                }
            });
        }
    }
    pub(super) fn events() -> tauri::ipc::Channel {
        EVENTS
            .get_or_init(|| {
                tauri::ipc::Channel::new(|body| {
                    if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                        let changed = match serde_json::from_str::<LifecycleEvent>(&json) {
                            Ok(LifecycleEvent::SystemStatus(
                                SystemStatusEvent::SystemStartChanged,
                            )) => {
                                follow_system_core();
                                true
                            }
                            Ok(LifecycleEvent::SystemStatus(SystemStatusEvent::SetRouting(
                                mode,
                            ))) => {
                                if let Some(plugin) = PLUGIN.get() {
                                    let app = plugin.app().clone();
                                    tauri::async_runtime::spawn(async move {
                                        super::super::quick_connect::set_quick_mode(&app, mode)
                                            .await;
                                        super::refresh_quick_controls(Some(mode));
                                    });
                                }
                                false
                            }
                            Ok(LifecycleEvent::Terminal(event)) => {
                                let changed = observation()
                                    .lock()
                                    .is_ok_and(|mut state| state.observe(event));
                                if changed {
                                    follow_system_core();
                                }
                                changed
                            }
                            Err(_) => false,
                        };
                        if changed {
                            super::publish_status_invalidation();
                        }
                    }
                    Ok(())
                })
            })
            .clone()
    }
}

/// Ask the Android WebView to reread the projected status.
pub(super) fn publish_status_invalidation() {
    #[cfg(target_os = "android")]
    if let Some(plugin) = plugin() {
        crate::events::broadcast(
            plugin.app(),
            crate::events::channel::EVENT_ANDROID_PROXY_STATUS_CHANGED,
            (),
        );
    }
}

/// 注册 Android 侧插件。**只在 `lib.rs` 的 builder 链上调用一次**。
///
/// 非泛型（恒 `Wry`）是为了让句柄能进一个 `OnceLock` 静态：`PluginHandle<R>` 带泛型参数就没法
/// 存成静态，而本仓的 app 恒是 `Wry`，为一个不存在的第二 runtime 付泛型的账是 YAGNI。
#[cfg(target_os = "android")]
pub(crate) fn init() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new(PLUGIN_NAME)
        .setup(|_app, api| {
            let plugin = api.register_android_plugin(PLUGIN_IDENTIFIER, PLUGIN_CLASS)?;
            // 重复注册（理论上不会发生：builder 链上只有一处）⇒ 记日志不 panic，
            // 先到的那个句柄照样能用。
            if handle::PLUGIN.set(plugin).is_err() {
                log::warn!("Android 起停核桥插件被注册了两次，沿用先到的句柄");
            }
            log::info!("Android 起停核桥已注册：{PLUGIN_IDENTIFIER}/{PLUGIN_CLASS}");
            Ok(())
        })
        .build()
}

/// 一次跨桥调用的结局（[`call_with_budget`] 的返回三态）。
///
/// `TimedOut` 与 `TaskFailed` 分开：前者是「预算内没等到」（可能只是慢），后者是
/// 「投递腿自己塌了」（tauri 内部 panic / runtime 关停），两者的用户可见文案与后续动作不同。
#[cfg(target_os = "android")]
enum BridgeCallError {
    Invoke(tauri::plugin::mobile::PluginInvokeError),
    TimedOut,
    TaskFailed(String),
}

/// 跨桥调用一次 Kotlin 命令，带**不丢 future** 的超时预算。
///
/// # 🔴 为什么不能直接 `tokio::time::timeout(D, plugin.run_mobile_plugin_async(..))`
///
/// 超时腿会 **drop 掉** 那个 future，连同它内部持有的 `oneshot::Receiver`
/// （`tauri-2.11.5/src/plugin/mobile.rs:298` 的 `rx`）。而它注册给 Kotlin 的回执闭包写的是
/// `tx.lock().unwrap().take().unwrap().send(response).unwrap()`（同文件 :307）——
/// 接收端已经没了，`tokio::sync::oneshot::Sender::send` 返回 `Err(v)`，那个 `.unwrap()`
/// 就在**投递回执的那个线程**上 panic。该闭包由 wry 的 dispatch 在 activity looper 上执行、
/// 调用栈来自 JNI，panic 穿不过 `extern "C"` 边界 ⇒ 进程 abort，现场只剩一行 tombstone。
///
/// 触发条件不是理论上的：闭包排在 activity looper 队列里，**activity 不在时只排队不执行**
/// （见模块头注）。用户在起核期间把应用切到后台 → 预算先到 → 之后又切回前台 → 队列被排空
/// → 迟到回执落地 → abort。这正是「超时是判据的一部分」那条设计给自己留的反噬面。
///
/// # 改法：超时 = 不再等它，而不是把它丢掉
///
/// 调用交给一个**分离的 task** 持有到底（`JoinHandle` 被 drop **不**取消 task），超时只放弃
/// `JoinHandle`。接收端因此始终活着：迟到的回执被正常收下然后丢弃，panic 面整个不存在。
/// 代价是超时后那条 task 可能长期挂着（activity 再也不回来时）—— 一个 idle 的 `await`，
/// 不占 CPU、不持锁，比一次 abort 便宜得多。
///
/// # 与 K5 数据面那条「把超时判据搬到 Kotlin」**刻意不同**
///
/// 那一条盖的是「Kotlin 被调到了但慢」；本模块要盖的是「Kotlin 根本没被调到（前台无 Activity）」。
/// 后者 Kotlin 自己计不了时（它压根没跑），deadline 必须留在 Rust 侧 —— 照抄 K5 的改法会把
/// 那条腿退化成永久挂起，也就是本批明令禁止的「静默没起来」。
#[cfg(target_os = "android")]
async fn call_with_budget<T, P>(
    plugin: &'static tauri::plugin::PluginHandle<tauri::Wry>,
    command: &'static str,
    payload: P,
    budget: Duration,
    request_birth: Option<super::AndroidRequestBirth>,
) -> Result<T, BridgeCallError>
where
    T: serde::de::DeserializeOwned + Send + 'static,
    P: serde::Serialize + Send + 'static,
{
    let task = tokio::spawn(async move {
        // The detached task, not its cancellable waiter, keeps the birth
        // alive through a delayed Kotlin callback or Rust-side timeout.
        let _request_birth = request_birth;
        plugin.run_mobile_plugin_async::<T>(command, payload).await
    });
    match tokio::time::timeout(budget, task).await {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(e))) => Err(BridgeCallError::Invoke(e)),
        Ok(Err(join)) => Err(BridgeCallError::TaskFailed(join.to_string())),
        Err(_) => Err(BridgeCallError::TimedOut),
    }
}

#[cfg(target_os = "android")]
pub(crate) async fn screen_orientation(
    follow_screen_orientation: Option<bool>,
) -> Result<bool, String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ScreenOrientationArgs {
        follow_screen_orientation: Option<bool>,
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OrientationPreference {
        follow_screen_orientation: bool,
    }

    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    plugin
        .run_mobile_plugin_async::<OrientationPreference>(
            "screenOrientation",
            ScreenOrientationArgs {
                follow_screen_orientation,
            },
        )
        .await
        .map(|preference| preference.follow_screen_orientation)
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct WifiScenePermission {
    granted: bool,
}

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct DeviceSecure {
    secure: bool,
}

/// 隐私锁：设备是否设了锁屏（`KeyguardManager.isDeviceSecure`）。没设锁屏才判系统认证不可用。
#[cfg(target_os = "android")]
pub(crate) async fn device_secure() -> Result<bool, String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<DeviceSecure, _>(plugin, "deviceSecure", (), Duration::from_secs(3), None)
        .await
        .map(|device| device.secure)
        .map_err(|error| match error {
            BridgeCallError::Invoke(error) => error.to_string(),
            BridgeCallError::TimedOut => "Android device lock query timed out".into(),
            BridgeCallError::TaskFailed(error) => error,
        })
}

/// 隐私锁：打开系统安全设置让用户设锁屏（设计 §4.2）；设备上没有这一页时退到设置首页。
#[cfg(target_os = "android")]
pub(crate) async fn open_security_settings() -> Result<(), String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<(), _>(
        plugin,
        "openSecuritySettings",
        (),
        Duration::from_secs(3),
        None,
    )
    .await
    .map_err(|error| match error {
        BridgeCallError::Invoke(error) => error.to_string(),
        BridgeCallError::TimedOut => "Android security settings request timed out".into(),
        BridgeCallError::TaskFailed(error) => error,
    })
}

#[cfg(target_os = "android")]
pub(crate) async fn wifi_choices() -> Result<crate::commands::rules::WifiChoices, String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<crate::commands::rules::WifiChoices, _>(
        plugin,
        "wifiChoices",
        (),
        Duration::from_secs(3),
        None,
    )
    .await
    .map_err(wifi_scene_permission_error)
}

#[cfg(target_os = "android")]
pub(crate) async fn wifi_scene_permission() -> Result<bool, String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<WifiScenePermission, _>(
        plugin,
        "wifiScenePermission",
        (),
        Duration::from_secs(3),
        None,
    )
    .await
    .map(|permission| permission.granted)
    .map_err(wifi_scene_permission_error)
}

#[cfg(target_os = "android")]
pub(crate) async fn request_wifi_scene_permission() -> Result<bool, String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<WifiScenePermission, _>(
        plugin,
        "requestWifiScenePermission",
        (),
        Duration::from_secs(90),
        None,
    )
    .await
    .map(|permission| permission.granted)
    .map_err(wifi_scene_permission_error)
}

#[cfg(target_os = "android")]
pub(crate) async fn open_wifi_scene_settings() -> Result<(), String> {
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<(), _>(
        plugin,
        "openWifiSceneSettings",
        (),
        Duration::from_secs(3),
        None,
    )
    .await
    .map_err(wifi_scene_permission_error)
}

#[cfg(target_os = "android")]
fn wifi_scene_permission_error(error: BridgeCallError) -> String {
    match error {
        BridgeCallError::Invoke(error) => error.to_string(),
        BridgeCallError::TimedOut => "Wi-Fi scene permission request timed out".into(),
        BridgeCallError::TaskFailed(error) => error,
    }
}

#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) async fn collect_debug_diagnostics(language_tag: &str) -> Result<String, String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct DiagnosticRequest {
        language_tag: String,
    }

    #[derive(serde::Deserialize)]
    struct Diagnostics {
        text: String,
    }
    let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
    match call_with_budget::<Diagnostics, _>(
        plugin,
        "collectDebugDiagnostics",
        DiagnosticRequest {
            language_tag: language_tag.to_owned(),
        },
        Duration::from_secs(10),
        None,
    )
    .await
    {
        Ok(result) => Ok(result.text),
        Err(_) => Err("Android diagnostics unavailable".into()),
    }
}

#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) async fn share_debug_report(report: String) -> Result<(), String> {
    #[derive(serde::Serialize)]
    struct Report {
        report: String,
    }
    let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
    match call_with_budget::<(), _>(
        plugin,
        "shareDebugReport",
        Report { report },
        Duration::from_secs(10),
        None,
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(_) => Err("Could not open Android report sharing".into()),
    }
}

/// 连接前请求系统授权。沿用不丢回执 future 的调用器，防止超时后的授权回调触发 JNI panic。
#[cfg(target_os = "android")]
pub(super) async fn request_vpn_permission() -> Result<(), BridgeError> {
    let plugin = plugin_handle()?;
    match call_with_budget::<(), _>(
        plugin,
        "requestVpnPermission",
        (),
        AUTH_REQUEST_TIMEOUT,
        None,
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(BridgeCallError::Invoke(e)) => Err(invoke_error(&e)),
        Err(BridgeCallError::TimedOut) => Err((
            "等待 VPN 授权超时，请完成系统授权后再次点击连接".to_string(),
            code::VPN_PERMISSION_DENIED,
        )),
        Err(BridgeCallError::TaskFailed(e)) => Err((
            format!("Android VPN 授权请求失败：{e}"),
            code::STARTUP_FAILED,
        )),
    }
}

/// 起核：把 config-engine 产出的**那一份字符串**交给 Kotlin 侧的 libbox。
///
/// 传的是内存字符串而不是盘上路径，且它与 `std::fs::write(config_path, &json)` 写下去的是
/// **同一个 `json` 变量**（不是两次序列化）⇒ 诊断包里那份与内核实际吃的那份不可能漂。
/// 一旦有人改成「从盘上读回来再传给 libbox」，诊断与内核就有了两条路径。
pub(super) fn main_start_dispatch_available() -> Result<(), BridgeError> {
    #[cfg(target_os = "android")]
    {
        plugin_handle().map(|_| ())
    }
    #[cfg(not(target_os = "android"))]
    {
        Err(("Android 起核桥在本平台不存在".into(), code::STARTUP_FAILED))
    }
}

pub(super) struct AndroidMainPreparation {
    run_id: Option<String>,
}

impl AndroidMainPreparation {
    pub(super) fn run_id(&self) -> &str {
        self.run_id
            .as_deref()
            .expect("held Android Start reservation")
    }

    pub(super) async fn release(mut self) {
        if let Some(run_id) = self.run_id.take() {
            release_main_start(run_id).await;
        }
    }

    pub(super) fn confirm_consumed(mut self) {
        self.run_id = None;
    }
}

impl Drop for AndroidMainPreparation {
    fn drop(&mut self) {
        if let Some(run_id) = self.run_id.take() {
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(release_main_start(run_id));
            }
        }
    }
}

#[cfg(target_os = "android")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MainReservationKey {
    run_id: String,
}

async fn release_main_start(run_id: String) {
    #[cfg(target_os = "android")]
    if let Ok(plugin) = plugin_handle() {
        if call_with_budget::<(), _>(
            plugin,
            "releaseMainStart",
            MainReservationKey { run_id },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        .is_err()
        {
            log::warn!("Android 未启动的主核准入未确认释放");
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = run_id;
}

#[cfg(target_os = "android")]
pub(super) async fn reserve_main_start() -> Result<AndroidMainPreparation, BridgeError> {
    let plugin = plugin_handle()?;
    let run_id = format!(
        "legacy-{}{}",
        polaris_store::fs::random_tmp_suffix(),
        polaris_store::fs::random_tmp_suffix()
    );
    let reservation = AndroidMainPreparation {
        run_id: Some(run_id.clone()),
    };
    // The detached delivery owns release until the caller accepts the exact reply.
    // If its waiter times out, a late response drops the guard rather than stranding it.
    let task = tokio::spawn(async move {
        match plugin
            .run_mobile_plugin_async::<MainReservationKey>(
                "reserveMainStart",
                MainReservationKey { run_id },
            )
            .await
        {
            Ok(reply) if reply.run_id == reservation.run_id() => Ok(reservation),
            Ok(_) => Err(("Android 起核准入身份不符".into(), code::STARTUP_FAILED)),
            Err(error) => Err(invoke_error(&error)),
        }
    });
    match tokio::time::timeout(LOCAL_STATE_TIMEOUT, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err((
            format!("Android 起核准入投递失败：{error}"),
            code::STARTUP_FAILED,
        )),
        Err(_) => Err(("Android 起核准入无回应".into(), code::STARTUP_FAILED)),
    }
}

#[cfg(test)]
pub(super) async fn start_core(config_json: &str) -> Result<AndroidStartReceipt, BridgeError> {
    let run_id = format!(
        "legacy-{}{}",
        polaris_store::fs::random_tmp_suffix(),
        polaris_store::fs::random_tmp_suffix()
    );
    start_core_with_claim_and_birth(config_json, &run_id, None, None).await
}

pub(super) async fn start_core_with_birth(
    config_json: &str,
    request_birth: super::AndroidRequestBirth,
    reservation: &AndroidMainPreparation,
) -> Result<AndroidStartReceipt, BridgeError> {
    start_core_with_claim_and_birth(config_json, reservation.run_id(), None, Some(request_birth))
        .await
}

async fn start_core_with_claim_and_birth(
    config_json: &str,
    run_id: &str,
    claim: Option<&str>,
    request_birth: Option<super::AndroidRequestBirth>,
) -> Result<AndroidStartReceipt, BridgeError> {
    if run_id.trim().is_empty() || run_id.trim() != run_id || claim.is_some_and(str::is_empty) {
        return Err(("Android 起核身份无效".to_string(), code::STARTUP_FAILED));
    }
    let config_digest = polaris_updater::verify::sha256_hex(config_json.as_bytes());
    #[cfg(target_os = "android")]
    {
        // 载荷持有的是 `String` 而不是 `&str`：调用交给分离 task 持有到底（见
        // [`call_with_budget`]），故它必须 `'static`。**同源不变式没变**：这一份是
        // `std::fs::write(config_path, &json)` 那个 `json` 变量的逐字节副本（一次克隆，不是
        // 第二次序列化），诊断包里那份与内核实际吃的那份依然不可能漂。
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct MainStartArgs {
            config_content: String,
            run_id: String,
            config_digest: String,
            claim: Option<String>,
            lifecycle_events: tauri::ipc::Channel,
        }
        let plugin = plugin_handle()?;
        handle::observation()
            .lock()
            .map_err(|_| {
                (
                    "Android 生命周期状态不可用".to_owned(),
                    code::STARTUP_FAILED,
                )
            })?
            .begin(run_id);
        let result = call_with_budget::<AndroidStartReceipt, _>(
            plugin,
            "start",
            MainStartArgs {
                config_content: config_json.to_owned(),
                run_id: run_id.to_owned(),
                config_digest: config_digest.clone(),
                claim: claim.map(str::to_owned),
                lifecycle_events: handle::events(),
            },
            START_TIMEOUT,
            request_birth,
        )
        .await;
        let accepted = match &result {
            Ok(receipt) if receipt.matches_request(run_id, &config_digest, claim) => {
                handle::observation()
                    .lock()
                    .map(|mut s| s.confirm(receipt.exact_target()))
                    .unwrap_or(false)
            }
            _ => false,
        };
        if !accepted {
            if let Ok(mut state) = handle::observation().lock() {
                state.abort(run_id);
            }
        }
        match result {
            Ok(receipt) if accepted => Ok(receipt),
            Ok(_) => Err((
                "Android 起核回执身份不符（内核可能仍在，须核实并关闭确切 run）".to_string(),
                code::STARTUP_FAILED,
            )),
            Err(BridgeCallError::Invoke(e)) => Err(invoke_error(&e)),
            Err(BridgeCallError::TimedOut) => Err((
                format!(
                    "Android 起核桥 {}s 无回应（前台无 Activity？）",
                    START_TIMEOUT.as_secs()
                ),
                code::STARTUP_FAILED,
            )),
            Err(BridgeCallError::TaskFailed(e)) => Err((
                format!("Android 起核桥投递腿异常：{e}"),
                code::STARTUP_FAILED,
            )),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (config_json, config_digest, claim, request_birth);
        Err((
            "Android 起核桥在本平台不存在（调用点应由 cfg! 守住）".to_string(),
            // 走同一个白名单取默认码：这条腿与 Android 腿的「认不出来的码降级到什么」必须是同一个
            // 答案，各写各的迟早分叉。
            map_rejected_code(None),
        ))
    }
}

/// 停核：**要确定回执**（与 `kill_core_via_helper` 同构）。
///
/// 停不掉就返 `Err`，调用方不得据此继续清运行态或起第二个核 —— Android 上 tun fd 由
/// `VpnService.prepare()` 仲裁，同一时刻只授权一个应用，前一条隧道没拆干净就起第二个必然打架。
#[cfg(test)]
pub(super) async fn stop_core() -> Result<(), String> {
    stop_core_with_birth(super::AndroidRequestBirth {
        identity: std::sync::Arc::new(()),
        main_token: None,
    })
    .await
}

/// Kotlin answered this exact Stop with a rejection, so no part of it remains in
/// flight. Timeouts and task failures stay unknown.
pub(super) const STOP_REJECTED: &str = "Android 停核桥失败：";

pub(super) async fn stop_core_with_birth(
    request_birth: super::AndroidRequestBirth,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        let target = handle::observation().lock().ok().and_then(|s| s.target());
        let r =
            match call_with_budget::<(), _>(plugin, "stop", (), STOP_TIMEOUT, Some(request_birth))
                .await
            {
                Ok(()) => Ok(()),
                Err(BridgeCallError::Invoke(e)) => Err(format!("{STOP_REJECTED}{e}")),
                Err(BridgeCallError::TimedOut) => Err(format!(
                    "Android 停核桥 {}s 无回应（隧道可能仍在）",
                    STOP_TIMEOUT.as_secs()
                )),
                Err(BridgeCallError::TaskFailed(e)) => {
                    Err(format!("Android 停核桥投递腿异常：{e}（隧道可能仍在）"))
                }
            };
        // 记账只在**确认停下**时清：桥失败时隧道可能还在，把记账清成「没核」会让下一次起核
        // 以为现场是干净的。
        if r.is_ok() {
            if let Ok(mut state) = handle::observation().lock() {
                state.clear_exact(target.as_ref());
            }
        }
        r
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = request_birth;
        Err("Android 停核桥在本平台不存在（调用点应由 cfg! 守住）".to_string())
    }
}

/// 起核前的内核闸门（`config_gate`）在 Android 上的取证腿：问 libbox `CheckConfig` 收不收这份配置。
///
/// 三态映射（含「桥挂了 ⇒ `Unavailable`」这条收口）在
/// [`verdict_from_libbox_check`] 里，本函数只负责把桥的两种失败折成它的 `Err`。
///
/// `pub(crate)`：`commands/proxy.rs::kernel_probe_outbound`（custom 协议兼容性探测）在 Android 上
/// 走同一条腿 —— 两处各问各的，迟早有一处的超时 / 失败折叠跟不上另一处。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_code: Option<String>,
    #[cfg(any(target_os = "android", test))]
    #[serde(default)]
    tailscale_validation_envelope: Option<String>,
}

fn check_response_verdict(response: CheckResponse) -> Result<ConfigCheckVerdict, CapacityClosed> {
    if let Some(error) = CapacityClosed::from_code(response.error_code.as_deref()) {
        return Err(error);
    }
    Ok(verdict_from_libbox_check(Ok(response.error)))
}

pub(crate) async fn check_config(config_json: &str) -> ConfigCheckVerdict {
    match check_config_admitted(config_json).await {
        Ok(verdict) => verdict,
        // The primary config gate retains its old fail-open behavior. Its next
        // owner reservation independently rejects with the explicit capacity code.
        Err(error) => ConfigCheckVerdict::Unavailable(error.to_string()),
    }
}

pub(crate) async fn check_config_admitted(
    config_json: &str,
) -> Result<ConfigCheckVerdict, CapacityClosed> {
    match check_config_reply(config_json).await {
        Ok(response) => check_response_verdict(response),
        Err(error) => Ok(verdict_from_libbox_check(Err(error))),
    }
}

async fn check_config_reply(config_json: &str) -> Result<CheckResponse, String> {
    #[cfg(target_os = "android")]
    {
        // 拥有式载荷的理由同 `start_core`：调用由分离 task 持有到底（见 [`call_with_budget`]）。
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CheckArgs {
            config_content: String,
        }
        let plugin = match plugin_handle() {
            Ok(p) => p,
            Err((msg, _)) => return Err(msg),
        };
        match call_with_budget::<CheckResponse, _>(
            plugin,
            "checkConfig",
            CheckArgs {
                config_content: config_json.to_owned(),
            },
            CHECK_TIMEOUT,
            None,
        )
        .await
        {
            Ok(r) => Ok(r),
            Err(BridgeCallError::Invoke(e)) => Err(format!("{e}")),
            Err(BridgeCallError::TimedOut) => {
                Err(format!("checkConfig 超时（>{}s）", CHECK_TIMEOUT.as_secs()))
            }
            Err(BridgeCallError::TaskFailed(e)) => Err(format!("checkConfig 投递腿异常：{e}")),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = config_json;
        // 非 Android 走不到这里（调用点在解析不到核二进制时已经 fail-open 早退）。真走到了也
        // 只是多一条 fail-open 的放行，绝不 panic —— 起核路径上不接受「判据本身把进程搞崩」。
        Err("本平台没有 Android 起核桥".to_string())
    }
}

pub(crate) async fn system_started_core_running() -> bool {
    system_start_phase().await == Some(super::AndroidSystemVpnPhase::Ready)
}

/// Kotlin 对系统起的核的回答：阶段，以及这一轮的确切身份。
#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SystemStartStatus {
    phase: Option<super::AndroidSystemVpnPhase>,
    run_id: Option<String>,
    birth_nonce: Option<String>,
}

/// Read-only observation of Kotlin's exact system-start attempt. This carries no Rust ownership.
pub(crate) async fn system_start_phase() -> Option<super::AndroidSystemVpnPhase> {
    #[cfg(target_os = "android")]
    {
        system_start_status().await?.phase
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

#[cfg(target_os = "android")]
async fn system_start_status() -> Option<SystemStartStatus> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SystemStartStatusArgs {
        lifecycle_events: tauri::ipc::Channel,
    }
    let Ok(plugin) = plugin_handle() else {
        log::warn!("系统起核状态未知：桥未接线");
        return None;
    };
    match call_with_budget::<SystemStartStatus, _>(
        plugin,
        "systemStartStatus",
        SystemStartStatusArgs {
            lifecycle_events: handle::events(),
        },
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    {
        Ok(status) => Some(status),
        Err(BridgeCallError::Invoke(e)) => {
            log::warn!("系统起核对账读不到（Kotlin 侧拒绝）：{e}");
            None
        }
        Err(BridgeCallError::TimedOut) => {
            log::warn!(
                "系统起核对账读不到（{}s 无回应）",
                LOCAL_STATE_TIMEOUT.as_secs()
            );
            None
        }
        Err(BridgeCallError::TaskFailed(e)) => {
            log::warn!("系统起核对账读不到（投递腿异常）：{e}");
            None
        }
    }
}

/// 正在跑的系统核的身份；没有或还没就绪时为 `None`。
#[cfg(target_os = "android")]
pub(super) async fn ready_system_core() -> Option<AndroidExactTarget> {
    let status = system_start_status().await?;
    if status.phase != Some(super::AndroidSystemVpnPhase::Ready) {
        return None;
    }
    Some(AndroidExactTarget {
        run_id: status.run_id?,
        birth_nonce: status.birth_nonce?,
    })
    .filter(AndroidExactTarget::is_valid)
}

/// 告诉 Kotlin 这一轮系统核归 App 管。只有它此刻仍在跑才成立。
#[cfg(target_os = "android")]
pub(super) async fn adopt_system_start(target: &AndroidExactTarget) -> bool {
    #[derive(serde::Deserialize)]
    struct AdoptedSystemStart {
        adopted: bool,
    }
    let Ok(plugin) = plugin_handle() else {
        return false;
    };
    // 先登记再询问：随后到的关闭事件不会漏掉。
    if let Ok(mut observation) = handle::observation().lock() {
        observation.begin(&target.run_id);
    }
    call_with_budget::<AdoptedSystemStart, _>(
        plugin,
        "adoptSystemStart",
        AndroidExactTarget {
            run_id: target.run_id.clone(),
            birth_nonce: target.birth_nonce.clone(),
        },
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    .is_ok_and(|answer| answer.adopted)
}

#[cfg(target_os = "android")]
pub(super) fn confirm_system_start(target: &AndroidExactTarget) {
    if let Ok(mut observation) = handle::observation().lock() {
        observation.confirm(target.clone());
    }
}

#[cfg(target_os = "android")]
pub(super) fn abandon_system_start(target: &AndroidExactTarget) {
    if let Ok(mut observation) = handle::observation().lock() {
        observation.abort(&target.run_id);
        observation.clear_exact(Some(target));
    }
}

/// 让磁贴和桌面小组件按最新的已保存配置重画。不等结果：它们下次重画时会自己再读一遍。
/// `settled_routing` 是小组件上点的、刚处理完的分流策略，不论成败。
#[cfg(target_os = "android")]
pub(super) fn refresh_quick_controls(
    settled_routing: Option<polaris_config_engine::user_config::ProxyMode>,
) {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RefreshQuickControlsArgs {
        settled_routing: Option<polaris_config_engine::user_config::ProxyMode>,
    }
    let Ok(plugin) = plugin_handle() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if call_with_budget::<(), _>(
            plugin,
            "refreshQuickControls",
            RefreshQuickControlsArgs { settled_routing },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        .is_err()
        {
            log::warn!("通知快捷磁贴和小组件重画失败");
        }
    });
}

/// 写「开机自动连接」开关（`auto_start_set` 的 Android 腿）。真值住 Kotlin：开机那一刻只有
/// `BootReceiver` 在跑，Rust 不在 —— 与桌面「写 OS launch agent」同构。
#[cfg(target_os = "android")]
pub(crate) async fn set_boot_auto_connect(enabled: bool) -> Result<(), String> {
    {
        #[derive(serde::Serialize)]
        struct BootAutoConnectArgs {
            enabled: bool,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<(), _>(
            plugin,
            "setBootAutoConnect",
            BootAutoConnectArgs { enabled },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        {
            Ok(()) => Ok(()),
            Err(BridgeCallError::Invoke(e)) => Err(format!("写开机自动连接开关失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "写开机自动连接开关 {}s 无回应",
                LOCAL_STATE_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => {
                Err(format!("写开机自动连接开关投递腿异常：{e}"))
            }
        }
    }
}

/// 读「开机自动连接」开关（`auto_start_get_status` 的 Android 腿）。
#[cfg(target_os = "android")]
pub(crate) async fn boot_auto_connect() -> Result<bool, String> {
    {
        /// 字段名与 Kotlin `bootAutoConnectStatus` 的 `put("enabled", …)` 由 A10 双向对拍。
        #[derive(serde::Deserialize)]
        struct BootAutoConnectStatus {
            enabled: bool,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<BootAutoConnectStatus, _>(
            plugin,
            "bootAutoConnectStatus",
            (),
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        {
            Ok(r) => Ok(r.enabled),
            Err(BridgeCallError::Invoke(e)) => Err(format!("读开机自动连接开关失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "读开机自动连接开关 {}s 无回应",
                LOCAL_STATE_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => {
                Err(format!("读开机自动连接开关投递腿异常：{e}"))
            }
        }
    }
}

/// 写「系统备份」开关（`system_backup_set`）。真值住 Kotlin `noBackupFilesDir`：系统做备份时只有
/// `PolarisBackupAgent` 在跑（受限模式，Rust 不在），它读的就是这一份 —— 与开机自动连接同构。
///
/// 非 Android 平台没有「系统自动备份」这个对象 ⇒ `Err`，不静默 `Ok`（静默成功会让调用方以为写进去了）。
pub(crate) async fn set_system_backup(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        #[derive(serde::Serialize)]
        struct SystemBackupArgs {
            enabled: bool,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<(), _>(
            plugin,
            "setSystemBackup",
            SystemBackupArgs { enabled },
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        {
            Ok(()) => Ok(()),
            Err(BridgeCallError::Invoke(e)) => Err(format!("写系统备份开关失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "写系统备份开关 {}s 无回应",
                LOCAL_STATE_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => Err(format!("写系统备份开关投递腿异常：{e}")),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = enabled;
        Err("system backup toggle is not available on this platform".to_string())
    }
}

/// 读「系统备份」开关（`system_backup_get_status`）。读不到就说读不到（`Err`），不折成 `false`：
/// 「关着」与「不知道」在设置页上是两句话。非 Android 同 [`set_system_backup`]。
pub(crate) async fn system_backup() -> Result<bool, String> {
    #[cfg(target_os = "android")]
    {
        /// 字段名与 Kotlin `systemBackupStatus` 的 `put("enabled", …)` 由 A10 双向对拍。
        #[derive(serde::Deserialize)]
        struct SystemBackupStatus {
            enabled: bool,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<SystemBackupStatus, _>(
            plugin,
            "systemBackupStatus",
            (),
            LOCAL_STATE_TIMEOUT,
            None,
        )
        .await
        {
            Ok(r) => Ok(r.enabled),
            Err(BridgeCallError::Invoke(e)) => Err(format!("读系统备份开关失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "读系统备份开关 {}s 无回应",
                LOCAL_STATE_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => Err(format!("读系统备份开关投递腿异常：{e}")),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("system backup toggle is not available on this platform".to_string())
    }
}

/// 枚举**用户可见的**已装应用（W-09b：「自定义应用」表单的包名来源）。
///
/// # 为什么是 `Result` 而不是「读不到就给空表」
///
/// 空表与「这台机器上真的一个第三方应用都没有」在渲染端不可区分，而后者几乎不可能、前者
/// （包可见性没声明对 / 桥没接线）很可能。给空表等于**编一个事实**，而且方向有害：用户会以为
/// 自己的应用「不支持分流」。故三种失败一律 `Err(原因)`，界面照实说「读不到」。
///
/// # 本平台没有这件事 ⇒ 同样是 `Err`，不是空表
///
/// 桌面上「已装应用」这个对象存在，但它与 Android 的 applicationId 不是一回事（桌面走进程名，
/// 见 `commands::system::system_list_processes`）。在这里返空表会让一个跨平台的调用点以为
/// 「桌面上没有应用」。
pub(crate) async fn installed_apps() -> Result<Vec<InstalledApp>, String> {
    #[cfg(target_os = "android")]
    {
        /// Kotlin 侧 `invoke.resolve(JSObject)` 的回包。
        ///
        /// 顶层只有一个 `apps` 键（A10 对拍这一层），元素的三列由 A12 对拍 —— 两层分开守是刻意的：
        /// A10 拿的是 `@Command` 方法体里**全部深度**的 `put("键")`，把逐条目的 put 写进命令体
        /// 会让它拿元素的键去比顶层结构体的字段面。
        #[derive(serde::Deserialize)]
        struct InstalledAppsResponse {
            apps: Vec<InstalledApp>,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<InstalledAppsResponse, _>(
            plugin,
            "listInstalledApps",
            (),
            INSTALLED_APPS_TIMEOUT,
            None,
        )
        .await
        {
            Ok(r) => Ok(r.apps),
            Err(BridgeCallError::Invoke(e)) => Err(format!("Android 已装应用枚举失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "Android 已装应用枚举 {}s 无回应（前台无 Activity？）",
                INSTALLED_APPS_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => {
                Err(format!("Android 已装应用枚举投递腿异常：{e}"))
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Err(
            "已装应用枚举只有 Android 腿（桌面的对应物是进程名，见 system_list_processes）"
                .to_string(),
        )
    }
}

/// Permission alone: even a late response cannot launch an installer.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApkInstallPermissionResponse {
    pub(crate) granted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

#[cfg(target_os = "android")]
fn apk_request_expires_at_epoch_ms(budget: Duration) -> Result<u64, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "无法确认安装请求的有效期".to_owned())?;
    u64::try_from(now.as_millis())
        .ok()
        .zip(u64::try_from(budget.as_millis()).ok())
        .and_then(|(now, remaining)| now.checked_add(remaining))
        .ok_or_else(|| "无法确认安装请求的有效期".to_owned())
}

pub(crate) async fn request_apk_install_permission() -> Result<ApkInstallPermissionResponse, String>
{
    #[cfg(target_os = "android")]
    {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ApkInstallPermissionArgs {
            expires_at_epoch_ms: u64,
        }
        let expires_at_epoch_ms = apk_request_expires_at_epoch_ms(Duration::from_secs(90))?;
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<ApkInstallPermissionResponse, _>(
            plugin,
            "requestApkInstallPermission",
            ApkInstallPermissionArgs {
                expires_at_epoch_ms,
            },
            APK_PERMISSION_TIMEOUT,
            None,
        )
        .await
        {
            Ok(response) => Ok(response),
            Err(BridgeCallError::Invoke(_)) => Err("无法完成安装授权，请回到应用重试".to_owned()),
            Err(BridgeCallError::TimedOut) => {
                Err("等待安装授权超时，请完成系统授权后再次点击安装".to_owned())
            }
            Err(BridgeCallError::TaskFailed(_)) => Err("安装授权请求不可用，请重试".to_owned()),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("本平台不需要 Android 安装授权".to_owned())
    }
}

/// 把已下载的 APK 交给系统安装器（W-21 的第二段；第一段「下载」在 `update_download`）。
///
/// # 返回三态，而不是两态
///
/// - `Ok(handed_off: true)` —— 系统安装器已拉起。**不等于装成了**：之后是用户按不按确认的事，
///   本进程既不等也等不到（Android 上装完新包会把旧进程杀掉）。
/// - `Ok(handed_off: false, reason)` —— 交不出去，且**知道为什么**（最常见：没授予「安装未知
///   应用」或刚撤销授权）。设置授权由独立命令完成，交付不会再次打开设置。
/// - `Err` —— 桥本身出了问题（没接线 / 超时 / Kotlin 抛异常）。
///
/// 把中间那一态压进 `Err` 是本条腿最容易犯的错：它会让界面只剩「安装失败」一句话可说，
/// 而用户明明按一下开关就能继续。
pub(crate) async fn hand_apk_to_system_installer(apk_path: &str) -> Result<ApkHandoff, String> {
    #[cfg(target_os = "android")]
    {
        /// 拥有式载荷的理由同 `start_core`：调用由分离 task 持有到底（见 [`call_with_budget`]）。
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct InstallApkArgs {
            apk_path: String,
            expires_at_epoch_ms: u64,
        }
        /// Kotlin 侧 `invoke.resolve(JSObject)` 的回包。
        ///
        /// `#[serde(default)]` 是承重的：`org.json.JSONObject.put(key, null)` 会**删掉**这个键，
        /// 所以交付成功时回包是 `{"handedOff":true}` 而不是 `{"handedOff":true,"reason":null}`。
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct InstallApkResponse {
            handed_off: bool,
            #[serde(default)]
            reason: Option<String>,
        }
        let plugin = plugin_handle().map_err(|(msg, _)| msg)?;
        match call_with_budget::<InstallApkResponse, _>(
            plugin,
            "installApk",
            InstallApkArgs {
                apk_path: apk_path.to_owned(),
                expires_at_epoch_ms: apk_request_expires_at_epoch_ms(INSTALL_APK_TIMEOUT)?,
            },
            INSTALL_APK_TIMEOUT,
            None,
        )
        .await
        {
            Ok(r) => Ok(ApkHandoff {
                handed_off: r.handed_off,
                // 原样转述，不翻译、不兜底：码的取值集由 Kotlin 侧 `REASON_*` 常量收口，
                // 在这里补一个「其他」会让一个本侧从未见过的码静默变成同一句话。
                reason: r.reason,
            }),
            Err(BridgeCallError::Invoke(e)) => Err(format!("Android 交系统安装器失败：{e}")),
            Err(BridgeCallError::TimedOut) => Err(format!(
                "Android 交系统安装器 {}s 无回应（前台无 Activity？）",
                INSTALL_APK_TIMEOUT.as_secs()
            )),
            Err(BridgeCallError::TaskFailed(e)) => {
                Err(format!("Android 交系统安装器投递腿异常：{e}"))
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = apk_path;
        Err("交系统安装器只有 Android 腿（桌面走 update_install 的脚本腿）".to_string())
    }
}

/// Android availability: exact run/birth native terminal events override the start ACK.
/// This is not a retirement receipt and never releases native custody or reconnects.
pub(super) fn core_started() -> bool {
    #[cfg(target_os = "android")]
    {
        handle::observation()
            .lock()
            .map(|s| s.running())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "android"))]
    {
        false
    }
}

/// 数据面桥（`runtime/stats/source.rs`）取同一个插件句柄。
///
/// **刻意不注册第二个插件**：Kotlin 侧的数据面命令与起停核命令同住 `PolarisVpnPlugin`
/// （它们共享 `VpnBridge` 的生命周期与 `BoxService` 的线程约束），再登记一个插件只会多出一份
/// 可以和它漂开的注册面。`None` = 桥还没接线（setup 未跑完）⇒ 数据面这一轮不建流、退避重试，
/// 与桌面「管理 API 连不上」那条腿同语义 —— 数据面缺席不该把起核也拖下水，故这里不返有码错误。
#[cfg(target_os = "android")]
pub(crate) fn plugin() -> Option<&'static tauri::plugin::PluginHandle<tauri::Wry>> {
    handle::PLUGIN.get()
}

/// 取插件句柄；没接线就是一个**有码**的失败（绝不静默成功）。
#[cfg(target_os = "android")]
fn plugin_handle() -> Result<&'static tauri::plugin::PluginHandle<tauri::Wry>, BridgeError> {
    handle::PLUGIN.get().ok_or_else(|| {
        (
            "Android 起停核桥未注册（setup 未跑完？）".to_string(),
            code::STARTUP_FAILED,
        )
    })
}

/// `PluginInvokeError` → 两轴。
///
/// **按码分流必须从 `InvokeRejected(r)` 里取 `r.code`**，不能读 `to_string()`：`ErrorResponse` 的
/// `Display` 把两者拼成 `[CODE] - message`（`src/plugin/mobile.rs:147`），从那串里再解析一次
/// 就是第二份约定。
#[cfg(target_os = "android")]
fn invoke_error(e: &tauri::plugin::mobile::PluginInvokeError) -> BridgeError {
    match e {
        tauri::plugin::mobile::PluginInvokeError::InvokeRejected(r) => (
            r.message
                .clone()
                .unwrap_or_else(|| "Android 起核失败（Kotlin 侧未带消息）".to_string()),
            map_rejected_code(r.code.as_deref()),
        ),
        other => (
            format!("Android 起核桥调用失败：{other}"),
            code::STARTUP_FAILED,
        ),
    }
}

#[cfg(test)]
mod tests;

/// A speedtest host is identified by its own ID. A bridge timeout is not a
/// native close acknowledgement: Kotlin retains the ID until cleanup finishes.
#[cfg(any(target_os = "android", test))]
#[derive(Debug)]
pub(crate) enum SpeedtestStartError {
    Failed(String),
    CleanupUnknown(String),
    CapacityClosed(CapacityClosed),
}

#[cfg(target_os = "android")]
#[derive(Debug)]
pub(crate) enum LoginStartError {
    Failed(String),
    ConfigurationCheckFailed,
    CapacityClosed(CapacityClosed),
    CleanupUnknown { capacity: Option<CapacityClosed> },
}

#[cfg(any(target_os = "android", test))]
#[derive(Debug)]
enum TransientCloseError {
    Failed(String),
    CapacityClosed(CapacityClosed),
}

#[cfg(any(target_os = "android", test))]
impl std::fmt::Display for TransientCloseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(message) => f.write_str(message),
            Self::CapacityClosed(error) => error.fmt(f),
        }
    }
}

#[cfg(any(target_os = "android", test))]
fn speedtest_start_failure(
    capacity: Option<CapacityClosed>,
    close: Result<(), TransientCloseError>,
) -> SpeedtestStartError {
    match close {
        // A real Close failure has precedence over an admission-only diagnostic.
        Err(TransientCloseError::Failed(_)) => SpeedtestStartError::CleanupUnknown(
            "Android 测速临时核关闭结果未知；本轮已停止".to_owned(),
        ),
        Ok(()) | Err(TransientCloseError::CapacityClosed(_)) if capacity.is_some() => {
            SpeedtestStartError::CapacityClosed(capacity.unwrap())
        }
        Ok(()) => SpeedtestStartError::Failed("Android 测速临时核启动失败或超时".to_owned()),
        Err(TransientCloseError::CapacityClosed(error)) => {
            SpeedtestStartError::CleanupUnknown(format!("Android 测速临时核关闭结果未知；{error}"))
        }
    }
}

#[cfg(target_os = "android")]
fn transient_capacity(error: &BridgeCallError) -> Option<CapacityClosed> {
    match error {
        BridgeCallError::Invoke(tauri::plugin::mobile::PluginInvokeError::InvokeRejected(
            rejection,
        )) => CapacityClosed::from_code(rejection.code.as_deref()),
        _ => None,
    }
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TransientSpeedtestState {
    Starting,
    Running,
    Closing,
    CleanupUnknown,
    Closed,
    Unknown,
}

#[cfg(target_os = "android")]
pub(crate) async fn start_transient_speedtest(
    instance_id: &str,
    config_content: &str,
) -> Result<(), SpeedtestStartError> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct StartArgs {
        instance_id: String,
        config_content: String,
    }
    let plugin = plugin_handle()
        .map_err(|_| SpeedtestStartError::Failed("Android 测速桥不可用".to_owned()))?;
    let result = call_with_budget::<(), _>(
        plugin,
        "startTransientSpeedtest",
        StartArgs {
            instance_id: instance_id.to_owned(),
            config_content: config_content.to_owned(),
        },
        START_TIMEOUT,
        None,
    )
    .await;
    if result.is_ok() {
        return Ok(());
    }
    // Even if start has not reached Kotlin yet, close records a permanent
    // tombstone for this ID and prevents a late callback from starting it.
    let capacity = result.as_ref().err().and_then(transient_capacity);
    Err(speedtest_start_failure(
        capacity,
        close_transient_speedtest_admitted(instance_id).await,
    ))
}

#[cfg(target_os = "android")]
pub(crate) async fn close_transient_speedtest(instance_id: &str) -> Result<(), String> {
    close_transient_speedtest_admitted(instance_id)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "android")]
async fn close_transient_speedtest_admitted(instance_id: &str) -> Result<(), TransientCloseError> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct CloseArgs {
        instance_id: String,
    }
    let plugin = plugin_handle()
        .map_err(|_| TransientCloseError::Failed("Android 测速桥不可用".to_owned()))?;
    call_with_budget::<(), _>(
        plugin,
        "closeTransientSpeedtest",
        CloseArgs {
            instance_id: instance_id.to_owned(),
        },
        STOP_TIMEOUT,
        None,
    )
    .await
    .map(|_| ())
    .map_err(|error| match transient_capacity(&error) {
        Some(capacity) => TransientCloseError::CapacityClosed(capacity),
        None => TransientCloseError::Failed("Android 测速临时核关闭未确认".to_owned()),
    })
}

#[cfg(target_os = "android")]
pub(crate) async fn transient_speedtest_status(
    instance_id: &str,
) -> Result<TransientSpeedtestState, String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct StatusArgs {
        instance_id: String,
    }
    #[derive(serde::Deserialize)]
    struct StatusResponse {
        state: TransientSpeedtestState,
    }
    let plugin = plugin_handle().map_err(|_| "Android 测速桥不可用".to_owned())?;
    call_with_budget::<StatusResponse, _>(
        plugin,
        "transientSpeedtestStatus",
        StatusArgs {
            instance_id: instance_id.to_owned(),
        },
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    .map(|status| status.state)
    .map_err(|_| "Android 测速临时核状态不可用".to_owned())
}

/// Independent, non-VPN Tailscale login instances. The native host owns only the supplied attempt.
#[cfg(target_os = "android")]
pub(crate) async fn start_transient_login(
    instance_id: &str,
    config_content: &str,
) -> Result<(), LoginStartError> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TransientStartArgs {
        instance_id: String,
        config_content: String,
    }
    let plugin = plugin_handle().map_err(|(message, _)| LoginStartError::Failed(message))?;
    let result = call_with_budget::<(), _>(
        plugin,
        "startTransientLogin",
        TransientStartArgs {
            instance_id: instance_id.to_owned(),
            config_content: config_content.to_owned(),
        },
        START_TIMEOUT,
        None,
    )
    .await
    .map_err(|error| {
        if let Some(capacity) = transient_capacity(&error) {
            return LoginStartError::CapacityClosed(capacity);
        }
        LoginStartError::Failed(match error {
            BridgeCallError::Invoke(tauri::plugin::mobile::PluginInvokeError::InvokeRejected(
                ref rejection,
            )) if rejection.code.as_deref() == Some("TAILSCALE_LOGIN_CONFIG_CHECK_FAILED") => {
                return LoginStartError::ConfigurationCheckFailed;
            }
            BridgeCallError::Invoke(error) => {
                format!("Android 独立登录桥拒绝: {}", invoke_error(&error).0)
            }
            BridgeCallError::TimedOut => "Android 独立登录启动桥超时".to_owned(),
            BridgeCallError::TaskFailed(_) => "Android 独立登录启动桥投递失败".to_owned(),
        })
    });
    if let Err(error) = result {
        // Close also fences a Start invocation that has not reached Kotlin yet.
        return match close_transient_login(instance_id).await {
            Ok(()) => Err(error),
            Err(_) => Err(LoginStartError::CleanupUnknown {
                capacity: match error {
                    LoginStartError::CapacityClosed(capacity) => Some(capacity),
                    _ => None,
                },
            }),
        };
    }
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) async fn close_transient_login(instance_id: &str) -> Result<(), String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TransientCloseArgs {
        instance_id: String,
    }
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<(), _>(
        plugin,
        "closeTransientLogin",
        TransientCloseArgs {
            instance_id: instance_id.to_owned(),
        },
        STOP_TIMEOUT,
        None,
    )
    .await
    .map(|_| ())
    .map_err(|error| {
        transient_capacity(&error).map_or_else(
            || "Android 独立登录关闭未确认".to_owned(),
            |capacity| capacity.to_string(),
        )
    })
}

#[cfg(target_os = "android")]
pub(crate) async fn transient_login_running(instance_id: &str) -> Result<bool, String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TransientStatusArgs {
        instance_id: String,
    }
    #[derive(serde::Deserialize)]
    struct TransientStatusResponse {
        running: bool,
    }
    let plugin = plugin_handle().map_err(|(message, _)| message)?;
    call_with_budget::<TransientStatusResponse, _>(
        plugin,
        "transientLoginStatus",
        TransientStatusArgs {
            instance_id: instance_id.to_owned(),
        },
        LOCAL_STATE_TIMEOUT,
        None,
    )
    .await
    .map(|status| status.running)
    .map_err(|_| "Android 独立登录状态不可用".to_owned())
}

/// Android's original native Entry supplies provenance; these pure decoding
/// checks never promote ordinary/global close to owner or SDK disposal proof.
#[cfg(any(target_os = "android", test))]
pub(crate) mod tailscale_store;

#[cfg(target_os = "android")]
pub(super) async fn tls_fingerprint_capabilities() -> crate::runtime::tls_fingerprints::Snapshot {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct TLSFingerprintCapabilitiesResponse {
        document: Option<String>,
        binary_sha256: String,
    }
    let plugin = match plugin_handle() {
        Ok(plugin) => plugin,
        Err((reason, _)) => return crate::runtime::tls_fingerprints::Snapshot::unavailable(reason),
    };
    match call_with_budget::<TLSFingerprintCapabilitiesResponse, _>(
        plugin,
        "tlsFingerprintCapabilities",
        (),
        Duration::from_secs(5),
        None,
    )
    .await
    {
        Ok(reply) => crate::runtime::tls_fingerprints::Snapshot::from_native(
            reply.document.as_deref(),
            &reply.binary_sha256,
            "loaded-jni-so",
        ),
        Err(_) => crate::runtime::tls_fingerprints::Snapshot::unavailable(
            "Loaded libbox TLS capabilities unavailable",
        ),
    }
}
