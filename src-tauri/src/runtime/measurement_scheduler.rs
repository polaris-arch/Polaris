//! 周期测速调度器：应用运行期间，按订阅各自的周期对它的节点发一轮周期来源的测速。
//!
//! 调度器不持有测量逻辑，只做三件事：
//! - 决定何时对哪些节点发一轮（[`Planner`]：每拍裁决、到期与重试、补测、冻结检测）；
//! - 把目标排好序交给测量层（[`order_targets`]），结果由测量层的发布口入账
//!   （[`crate::runtime::measurement_ledger`]）；
//! - 对外报告自己的状态（[`Planner::status`]）。
//!
//! 形态与订阅自动更新调度器相同：进程级单例，装配时启动一次，自己按拍读核世代、运行态与配置，
//! 不挂在起核流程上。核不在运行即未启用；周期来源在任何平台都不启动代理。
//!
//! **纯决策 / 计时分离**：[`decide_tick`] 与 [`Planner`] 不做任何 I/O，时刻全部由调用方注入；
//! 定时器、事件接线与起一轮是 [`MeasurementScheduler`] 这层薄壳。
//!
//! 两个时钟各管一件事：到期用单调时刻，冻结检测与离开时长只比墙钟（各平台单调时钟在进程被
//! 冻结期间是否前进并不一致）。墙钟被回拨时冻结会漏判一次，后果是一批可能的假失败，由下一轮覆盖。

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use futures::FutureExt;
use polaris_helper_proto::Platform;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Listener, Manager};
use tokio::sync::Notify;

use crate::commands::speedtest::{
    current_server_fingerprints, resolve_speed_test_url, run_scheduled_round, RoundAbort,
    RoundReport, ScheduledRound, SpeedTestOrigin,
};
use crate::events::channel::{
    EVENT_CONFIG_CHANGED, EVENT_NETWORK_AVAILABILITY_CHANGED, EVENT_PROXY_STARTED,
    EVENT_SPEED_TEST_SCHEDULE,
};
use crate::runtime::measurement_ledger::{
    self, EvictContext, LedgerEntry, MeasurementLedger, ReadContext,
};
use crate::runtime::speedtest::InterruptReason;
use crate::runtime::subscription_scheduler::now_ms;
use crate::runtime::{auto_select, AppRuntime};

/// 调度器总开关。`false`：不发起任何一轮，状态恒为未启用（结果入账照常，无行为影响）。
/// 回退 = 改这个常量后重新出包；两种取值各有单测。
const SCHEDULER_ENABLED: bool = true;

/// 运行与等待态的拍长。
const TICK_ACTIVE_MS: u64 = 5_000;
/// 暂停与未启用态的拍长。生命周期事件、配置变更与一轮收尾会立即唤醒，不等整拍。
const TICK_IDLE_MS: u64 = 30_000;
/// 相邻两拍的墙钟间隔超过拍长的这么多倍，判为进程被冻结过。读状态时同一个倍数用来判调度器停滞。
const TICK_GAP_FACTOR: u64 = 3;
/// 每个核世代的首轮在核就绪后这么久发起（让开起核后的选择器校正与出口探测）。
const FIRST_ROUND_DELAY_MS: u64 = 15_000;
/// 闸被占用时的重试间隔与同一次到期的重试上限；用完后并入下一个到期。
const BUSY_RETRY_MS: u64 = 60_000;
const BUSY_RETRY_MAX: u8 = 3;
/// 被更高优先级抢占后，隔这么久只对仍缺当前结果的目标补发。
const PREEMPT_RESEND_MS: u64 = 30_000;
/// 离开前台不少于这么久，回来时前台代次加一。
const AWAY_EPOCH_MS: u64 = 5 * 60_000;
/// 一轮内相邻两条结果的墙钟间隔超过它即判设备冻结：单节点最坏耗时 12 秒加 3 秒余量。
/// 取 `u64::MAX` 即关掉这条判据。
const FREEZE_GAP_MS: u64 = 15_000;
/// 桌面网络代次变化后，等它这么久不再变化才补测；两次由切网触发的补测之间的最小间隔。
const NET_SETTLE_MS: u64 = 10_000;
const NET_RETEST_MIN_GAP_MS: u64 = 5 * 60_000;
/// 没有订阅到期时，设备状况（计费、省电）隔这么久查一次，用来发现翻转。
const CONDITIONS_POLL_MS: u64 = 60_000;
/// 配置快照的最长使用时间（配置变更事件会提前作废它）。
const CONFIG_REFRESH_MS: u64 = 30_000;
/// 计费网络下选「降频」时周期乘的倍数。
const METERED_REDUCED_FACTOR: u64 = 4;
/// 单轮时间预算的上限；实际取它与周期一半中较小者。
const ROUND_BUDGET_MAX_MS: u64 = 10 * 60_000;
/// 到期时刻相差不超过合并窗的订阅并入同一轮：周期的十分之一，至多这么久。
const MERGE_WINDOW_MAX_MS: u64 = 3 * 60_000;
/// 新鲜期上限：节点实际测量间隔的 2 倍，不低于这个值。
const FRESHNESS_FLOOR_MS: u64 = 10 * 60_000;
/// 连续这么多轮失败的节点进入退避：此后每跳过这么多轮测一次。
pub(crate) const BACKOFF_AFTER_FAILURES: u32 = 3;
pub(crate) const BACKOFF_SKIP_ROUNDS: u32 = 3;
/// 连续这么多轮被时间预算截断即置「周期过短」。
const SHORT_PERIOD_STREAK: u8 = 3;
/// 读状态时：距上次完整轮次超过周期的这么多倍即逾期。
const OVERDUE_FACTOR: u64 = 3;

/// 一个时刻的两个读数：单调毫秒（到期）与墙钟 Unix 毫秒（冻结检测、对外时间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Now {
    pub(crate) mono: u64,
    pub(crate) wall: u64,
}

/// 当前网络是否计费。「不可得」是独立的一态，不当作非计费，按「照常」处理并如实报出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Metered {
    Yes,
    No,
    Unavailable,
}

impl Metered {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "metered",
            Self::No => "unmetered",
            Self::Unavailable => "unavailable",
        }
    }
}

/// 每轮准入前拉一次的设备状况。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeviceConditions {
    pub(crate) metered: Metered,
    /// 省电模式。信号不可得时按未开启处理。
    pub(crate) power_save: bool,
    /// Fresh UIKit applicationState; absent/failed observations never admit iOS work.
    pub(crate) app_active: Option<bool>,
}

impl DeviceConditions {
    const UNAVAILABLE: Self = Self {
        metered: Metered::Unavailable,
        power_save: false,
        app_active: None,
    };
}

/// 计费网络下周期测速的行为（全局一项，五个平台同一套取值与缺省）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MeteredPolicy {
    Pause,
    /// 周期乘 [`METERED_REDUCED_FACTOR`]。
    Reduced,
    Normal,
}

impl MeteredPolicy {
    fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or(polaris_store::SPEED_TEST_METERED_POLICY_DEFAULT) {
            "pause" => Self::Pause,
            "normal" => Self::Normal,
            _ => Self::Reduced,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Reduced => "reduced",
            Self::Normal => "normal",
        }
    }
}

/// 没有可执行的计划的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Idle {
    /// 源码里的总开关关着。
    SwitchedOff,
    /// 用户在设置里关掉了周期测速。
    UserDisabled,
    /// 本平台未启用。
    PlatformNotEnabled,
    CoreNotRunning,
    /// 没有任何订阅开启周期测速。
    NoSubscription,
}

impl Idle {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SwitchedOff => "switchedOff",
            Self::UserDisabled => "userDisabled",
            Self::PlatformNotEnabled => "platformNotEnabled",
            Self::CoreNotRunning => "coreNotRunning",
            Self::NoSubscription => "noSubscription",
        }
    }
}

/// 有计划、但到期也不执行的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pause {
    Background,
    Metered,
    PowerSave,
}

impl Pause {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Metered => "metered",
            Self::PowerSave => "powerSave",
        }
    }
}

/// 一拍的裁决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Idle(Idle),
    Paused(Pause),
    /// 一轮在飞。
    Running,
    /// 有计划，未到期（或到期后在等重试 / 静默期）。
    Waiting,
    /// 发一轮。
    Start,
}

/// 一拍裁决的全部输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TickFacts {
    pub(crate) switched_on: bool,
    pub(crate) user_enabled: bool,
    pub(crate) platform_enabled: bool,
    pub(crate) core_running: bool,
    pub(crate) has_plan: bool,
    pub(crate) foreground: bool,
    pub(crate) round_in_flight: bool,
    pub(crate) power_save: bool,
    pub(crate) metered: Metered,
    pub(crate) policy: MeteredPolicy,
    pub(crate) due: bool,
}

/// **每拍裁决**（纯函数）。次序即优先级：先判有没有计划，再判该不该暂停，最后才看到没到期。
pub(crate) const fn decide_tick(facts: &TickFacts) -> Verdict {
    if !facts.switched_on {
        return Verdict::Idle(Idle::SwitchedOff);
    }
    if !facts.user_enabled {
        return Verdict::Idle(Idle::UserDisabled);
    }
    if !facts.platform_enabled {
        return Verdict::Idle(Idle::PlatformNotEnabled);
    }
    if !facts.core_running {
        return Verdict::Idle(Idle::CoreNotRunning);
    }
    if !facts.has_plan {
        return Verdict::Idle(Idle::NoSubscription);
    }
    if !facts.foreground {
        return Verdict::Paused(Pause::Background);
    }
    if facts.round_in_flight {
        return Verdict::Running;
    }
    if facts.power_save {
        return Verdict::Paused(Pause::PowerSave);
    }
    // 计费状态不可得时不暂停：按「照常」处理。
    if matches!(facts.metered, Metered::Yes) && matches!(facts.policy, MeteredPolicy::Pause) {
        return Verdict::Paused(Pause::Metered);
    }
    if !facts.due {
        return Verdict::Waiting;
    }
    Verdict::Start
}

/// iOS periodic work is foreground-only and requires a fresh native active reading.
/// This enables no background execution or wake service.
pub(crate) const fn platform_enabled(_platform: Platform) -> bool {
    true
}

/// iOS needs a fresh didBecomeActive observation; resume alone is not proof.
/// Keep this exhaustive so a new platform cannot silently inherit either policy.
const fn native_active_gate(platform: Platform) -> bool {
    match platform {
        Platform::Ios => true,
        Platform::Mac | Platform::Win | Platform::Linux | Platform::Android | Platform::Other => {
            false
        }
    }
}

/// 只有手机按前后台判定；桌面以「进程活着且未休眠」为准。
pub(crate) const fn is_mobile(platform: Platform) -> bool {
    match platform {
        Platform::Android | Platform::Ios => true,
        Platform::Mac | Platform::Win | Platform::Linux | Platform::Other => false,
    }
}

/// 一个进入计划的订阅。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubPlan {
    pub(crate) period_ms: u64,
    /// 订阅 id 相同的节点，按配置里的顺序。
    pub(crate) members: Vec<String>,
}

/// 逐订阅的周期（毫秒）：缺省或非法值取缺省周期。
fn period_ms_of(subscription: &Value) -> u64 {
    subscription
        .get("speedTestIntervalMinutes")
        .and_then(Value::as_u64)
        .filter(|minutes| polaris_store::SPEED_TEST_INTERVAL_MINUTES.contains(minutes))
        .unwrap_or(polaris_store::SPEED_TEST_INTERVAL_MINUTES_DEFAULT)
        * 60_000
}

/// 从原始配置现算计划：开了周期测速的订阅，加上被自动选择意图指向的订阅（`auto_intent`）。
/// 一个节点只属于一个订阅，各订阅的成员集合天然不相交。
pub(crate) fn plan_subscriptions(
    config: &Value,
    auto_intent: &BTreeSet<String>,
) -> BTreeMap<String, SubPlan> {
    let servers = config.get("servers").and_then(Value::as_array);
    config
        .get("subscriptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|subscription| {
            let id = subscription.get("id").and_then(Value::as_str)?;
            let enabled = subscription
                .get("periodicSpeedTest")
                .and_then(Value::as_bool)
                .unwrap_or(polaris_store::PERIODIC_SPEED_TEST_SUBSCRIPTION_DEFAULT);
            if !enabled && !auto_intent.contains(id) {
                return None;
            }
            let members = servers
                .into_iter()
                .flatten()
                .filter(|server| server.get("subscriptionId").and_then(Value::as_str) == Some(id))
                .filter_map(|server| server.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            Some((
                id.to_string(),
                SubPlan {
                    period_ms: period_ms_of(subscription),
                    members,
                },
            ))
        })
        .collect()
}

/// 节点的新鲜期上限：它实际测量间隔的 2 倍，不低于 10 分钟。
///
/// 实际测量间隔是所属订阅的周期，再乘上调度器自己安排的两种拉长：计费网络降频时每
/// [`METERED_REDUCED_FACTOR`] 个周期才发一轮（`period_factor`，取那条结果**入账时**的倍数，记在
/// 账本条目上：一条结果的新鲜期在它产生时就定下，此后倍数变大不会让已过期的结果重新变新鲜）；
/// 连续失败达到退避门槛的节点每 `BACKOFF_SKIP_ROUNDS + 1` 轮才测一次（`consecutive_failures`
/// 是那条记录的连续失败次数）。上限若不跟着放宽，结果会在调度器按计划不去测它的那段时间里
/// 过期：降频期间约一半时间没有可选点，退避中的节点约一半时间被读成「没有当前结果」。
///
/// 不属于任何计划内订阅的节点（只被手动测过）按缺省周期算。
pub(crate) fn freshness_cap_ms(
    plan: &BTreeMap<String, SubPlan>,
    node_id: &str,
    period_factor: u64,
    consecutive_failures: u32,
) -> u64 {
    let period = plan
        .values()
        .find(|sub| sub.members.iter().any(|member| member == node_id))
        .map_or(
            polaris_store::SPEED_TEST_INTERVAL_MINUTES_DEFAULT * 60_000,
            |sub| sub.period_ms,
        );
    let backoff = if consecutive_failures >= BACKOFF_AFTER_FAILURES {
        u64::from(BACKOFF_SKIP_ROUNDS) + 1
    } else {
        1
    };
    (period * period_factor * backoff * 2).max(FRESHNESS_FLOOR_MS)
}

/// 账本里一条记录的新鲜期上限：降频倍数与连续失败次数都取自这条记录本身。
pub(crate) fn entry_freshness_cap_ms(
    plan: &BTreeMap<String, SubPlan>,
    node_id: &str,
    entry: &LedgerEntry,
) -> u64 {
    freshness_cap_ms(
        plan,
        node_id,
        entry.period_factor,
        entry.consecutive_failures,
    )
}

/// Build once per ledger read instead of scanning every group's members per node.
pub(crate) fn freshness_period_index(plan: &BTreeMap<String, SubPlan>) -> BTreeMap<String, u64> {
    let mut index = BTreeMap::new();
    for sub in plan.values() {
        for id in &sub.members {
            index.entry(id.clone()).or_insert(sub.period_ms);
        }
    }
    index
}
pub(crate) fn indexed_entry_freshness_cap_ms(
    periods: &BTreeMap<String, u64>,
    id: &str,
    entry: &LedgerEntry,
) -> u64 {
    let period = periods
        .get(id)
        .copied()
        .unwrap_or(polaris_store::SPEED_TEST_INTERVAL_MINUTES_DEFAULT * 60_000);
    let backoff = if entry.consecutive_failures >= BACKOFF_AFTER_FAILURES {
        u64::from(BACKOFF_SKIP_ROUNDS) + 1
    } else {
        1
    };
    (period * entry.period_factor * backoff * 2).max(FRESHNESS_FLOOR_MS)
}

/// 用户是否开着周期测速的全局总开关。
fn user_enabled(config: &Value) -> bool {
    config
        .get("periodicSpeedTestEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(polaris_store::PERIODIC_SPEED_TEST_ENABLED_DEFAULT)
}

/// 到期而未执行的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkipReason {
    Background,
    Metered,
    PowerSave,
    /// 闸被占用，附占用方来源。
    GateBusy(Option<SpeedTestOrigin>),
    Preempted,
    /// 超出单轮时间预算。
    Budget,
    Frozen,
    PoolUnavailable,
    /// 本轮零可测，附预筛分布。
    NothingTestable(BTreeMap<&'static str, usize>),
    /// 本轮没有目标（都已有当前结果，或都在退避里）。
    NoTargets,
    /// 这一轮的任务异常终止，没有回执。
    Crashed,
}

impl SkipReason {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Metered => "metered",
            Self::PowerSave => "powerSave",
            Self::GateBusy(_) => "gateBusy",
            Self::Preempted => "preempted",
            Self::Budget => "budget",
            Self::Frozen => "frozen",
            Self::PoolUnavailable => "poolUnavailable",
            Self::NothingTestable(_) => "nothingTestable",
            Self::NoTargets => "noTargets",
            Self::Crashed => "crashed",
        }
    }

    fn to_json(&self, at: u64) -> Value {
        let mut skip = json!({ "at": at, "reason": self.as_str() });
        match self {
            Self::GateBusy(Some(holder)) => skip["holder"] = json!(holder.as_str()),
            Self::NothingTestable(skipped) => skip["skipped"] = json!(skipped),
            _ => {}
        }
        skip
    }
}

/// 调度器为什么取消了在飞的一轮（测量层只知道「被取消」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbortCause {
    Background,
    Frozen,
    Budget,
    /// 丢弃本轮收尾：主核、调度计划或可用网络已失效。
    Reset,
}

#[derive(Debug, Clone, Default)]
struct SubState {
    period_ms: u64,
    members: Vec<String>,
    /// 下次到期的单调时刻。
    next_due: u64,
    /// 同一次到期因闸被占用已重试的次数。
    busy_retries: u8,
    /// 下一轮只对仍缺当前结果的目标补发（上一轮被抢占 / 被打断）。
    resend: bool,
    /// 最近一次以完成收尾、覆盖本订阅全部可测成员的一轮的结束时刻（墙钟）。
    last_full_round: Option<u64>,
    last_round: Option<Value>,
    last_skip: Option<(u64, SkipReason)>,
    /// 当前这次到期已经为同一个原因记过日志。
    skip_logged: Option<SkipReason>,
    truncated_streak: u8,
    period_too_short: bool,
    /// 本订阅最近一次收尾的一轮的序号（见 [`Planner::round_serial`]）。
    last_round_serial: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveRound {
    subs: Vec<String>,
    started_mono: u64,
    budget_ms: u64,
    /// 准入那一刻的降频倍数（1 或 [`METERED_REDUCED_FACTOR`]）。
    period_factor: u64,
    abort_cause: Option<AbortCause>,
}

/// 调度器发一轮时交给外壳的指令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoundStart {
    /// 并入这一轮的订阅 id（已排序）。
    pub(crate) subs: Vec<String>,
    /// 到期订阅 id 以逗号连接。
    pub(crate) scope: String,
    /// 只测仍缺当前结果的目标。
    pub(crate) only_missing: bool,
}

/// 一拍的输入。
pub(crate) struct TickInput<'a> {
    pub(crate) now: Now,
    pub(crate) user_enabled: bool,
    /// 当前主核世代；核不在运行为 `None`。
    pub(crate) generation: Option<u64>,
    pub(crate) plan: &'a BTreeMap<String, SubPlan>,
    pub(crate) network_epoch: Option<u64>,
    pub(crate) network_offline: bool,
    /// 这一拍刚拉到的设备状况；没拉则沿用上一次的。
    pub(crate) conditions: Option<DeviceConditions>,
    pub(crate) policy: MeteredPolicy,
    /// 换核世代或切网时，这本账里的连续失败数清零。
    pub(crate) ledger: &'a MeasurementLedger,
}

/// 一拍的输出。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TickOutput {
    /// 取消在飞的一轮。
    pub(crate) abort: bool,
    pub(crate) start: Option<RoundStart>,
    pub(crate) sleep_ms: u64,
}

/// 调度器的状态机（不做 I/O；时刻、配置与平台信号全部注入）。
pub(crate) struct Planner {
    switched_on: bool,
    platform: Platform,
    platform_enabled: bool,
    generation: Option<u64>,
    ready: Now,
    subs: BTreeMap<String, SubState>,
    foreground: bool,
    /// 离开前台的墙钟时刻。
    left_at: Option<u64>,
    foreground_return_at: Option<u64>,
    round_trace_serial: u64,
    round_starts: std::collections::VecDeque<(u64, u64, u64)>,
    foreground_epoch: u64,
    /// 最近一拍的墙钟时刻，与那一拍计划睡多久。
    last_tick: (u64, u64),
    network_epoch: Option<u64>,
    network_changed_at: Option<u64>,
    last_network_retest: Option<u64>,
    conditions: DeviceConditions,
    conditions_at: Option<u64>,
    /// 最近一次**已知**的计费状态（是 / 否）。中间隔着「不可得」的迁移也据它判翻转。
    last_known_metered: Option<bool>,
    /// 已观测的已知计费翻转序号：只供故障排除消费，不改变择优有效范围。
    metered_change_epoch: u64,
    native_network: auto_select::NativeNetworkHistory,
    round: Option<ActiveRound>,
    /// 上一轮被时间预算截断时没测到的节点：下一轮排在最前。
    carry_over: Vec<String>,
    /// 退避中的节点已经跳过的轮数。
    backoff_skips: BTreeMap<String, u32>,
    /// 出过换核世代或切网（含视同切网的计费翻转、久离返回）而账本的连续失败数还没清零。
    forgive_failures: bool,
    verdict: Verdict,
    /// 最近一拍生效的计费网络策略。
    policy: MeteredPolicy,
    /// 上一轮开始时的并发，以及那一轮内是否减半过。
    last_width: Option<(usize, bool)>,
    /// 已收尾的轮次数（进程内单调，不随核世代清零）。一轮算收尾：测完了、被时间预算截断、
    /// 没有目标、或零可测；被抢占、被离开前台或冻结打断的不算，它们还要补发。
    round_serial: u64,
}

/// 调度器给自动选点读的几个量（见 [`signals`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signals {
    /// 手机是否在前台；桌面恒为真。
    pub(crate) foreground: bool,
    /// 最近一拍的裁决：计划没在执行时，原因在这里。
    pub(crate) verdict: Verdict,
    /// 已收尾的轮次数。
    pub(crate) round_serial: u64,
    /// 进程内单调的已知计费翻转序号，不随核世代或前台变化清零。
    pub(crate) metered_change_epoch: u64,
    /// Last admitted history, retained while querying is unavailable; flags describe that snapshot, not live connectivity.
    pub(crate) native_network: Option<auto_select::NativeNetworkObservation>,
    /// 逐订阅：最近一次收尾的一轮的序号，与最近一次到期未执行的原因。
    pub(crate) subscriptions: BTreeMap<String, (Option<u64>, Option<&'static str>)>,
}

impl Signals {
    pub(crate) const fn idle() -> Self {
        Self {
            foreground: true,
            verdict: Verdict::Idle(Idle::CoreNotRunning),
            round_serial: 0,
            metered_change_epoch: 0,
            native_network: None,
            subscriptions: BTreeMap::new(),
        }
    }
}

impl Signals {
    /// 周期计划没在执行的原因（未启用或暂停）；在执行时为 `None`。
    pub(crate) const fn blocked_by(&self) -> Option<&'static str> {
        match self.verdict {
            Verdict::Idle(idle) => Some(idle.as_str()),
            Verdict::Paused(pause) => Some(pause.as_str()),
            Verdict::Running | Verdict::Waiting | Verdict::Start => None,
        }
    }
}

static SIGNALS: Mutex<Signals> = Mutex::new(Signals::idle());

/// 调度器最近一拍对外公布的读数。调度器没启动时是初值：在前台、不降频、没有任何一轮。
pub(crate) fn signals() -> Signals {
    SIGNALS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Resolve the production intent before building the subscription plan.
fn effective_plan(config: &Value, platform: Platform) -> BTreeMap<String, SubPlan> {
    let auto_intent =
        auto_select::effective_subscription(config, auto_select::Switches::PRODUCTION, platform)
            .map(str::to_string)
            .into_iter()
            .collect();
    let mut plan = plan_subscriptions(config, &auto_intent);
    if plan.is_empty() {
        return plan;
    }
    // Only native-owned candidates yield. Feature ON with a manual default and no
    // Auto rule leaves ordinary HTTP periodic measurements intact.
    let native = crate::runtime::proxy::native_auto::native_owned_members(config);
    for subscription in plan.values_mut() {
        subscription.members.retain(|id| !native.contains(id));
    }
    plan.retain(|_, subscription| !subscription.members.is_empty());
    plan
}

impl Planner {
    pub(crate) fn new(platform: Platform, now: Now) -> Self {
        Self::with_switch(SCHEDULER_ENABLED, platform, now)
    }

    /// 总开关作参数传入，使两种取值都能被单测覆盖；生产只经 [`Planner::new`]。
    fn with_switch(switched_on: bool, platform: Platform, now: Now) -> Self {
        Self {
            switched_on,
            platform,
            platform_enabled: platform_enabled(platform),
            generation: None,
            ready: now,
            subs: BTreeMap::new(),
            foreground: !native_active_gate(platform),
            left_at: None,
            foreground_return_at: None,
            round_trace_serial: 0,
            round_starts: std::collections::VecDeque::new(),
            foreground_epoch: 0,
            last_tick: (now.wall, TICK_IDLE_MS),
            network_epoch: None,
            network_changed_at: None,
            last_network_retest: None,
            conditions: DeviceConditions::UNAVAILABLE,
            conditions_at: None,
            last_known_metered: None,
            metered_change_epoch: 0,
            native_network: auto_select::NativeNetworkHistory::default(),
            round: None,
            carry_over: Vec::new(),
            backoff_skips: BTreeMap::new(),
            forgive_failures: false,
            verdict: Verdict::Idle(Idle::CoreNotRunning),
            policy: MeteredPolicy::parse(None),
            last_width: None,
            round_serial: 0,
        }
    }

    fn observe_native_network(&mut self, observation: &auto_select::NativeNetworkObservation) {
        if self.platform == Platform::Android {
            self.native_network.observe(observation);
        }
    }

    /// 当前的降频倍数：计费网络且策略为降频时每 [`METERED_REDUCED_FACTOR`] 个周期发一轮。
    /// 准入时定下一轮的到期间隔；同步给账本后，此后入账的结果带着它定各自的新鲜期上限。
    pub(crate) const fn period_factor(&self) -> u64 {
        if matches!(self.conditions.metered, Metered::Yes)
            && matches!(self.policy, MeteredPolicy::Reduced)
        {
            METERED_REDUCED_FACTOR
        } else {
            1
        }
    }

    /// 给自动选点读的几个量。
    pub(crate) fn signals(&self) -> Signals {
        Signals {
            foreground: self.foreground,
            verdict: self.verdict,
            round_serial: self.round_serial,
            metered_change_epoch: self.metered_change_epoch,
            native_network: self.native_network.current(),
            subscriptions: self
                .subs
                .iter()
                .map(|(id, sub)| {
                    (
                        id.clone(),
                        (
                            sub.last_round_serial,
                            sub.last_skip.as_ref().map(|(_, reason)| reason.as_str()),
                        ),
                    )
                })
                .collect(),
        }
    }

    pub(crate) const fn foreground_epoch(&self) -> u64 {
        self.foreground_epoch
    }

    /// 这一拍之前要不要先拉一次设备状况：有订阅到期（准入前必查），或距上次查询已久。
    pub(crate) fn wants_conditions(&self, now: Now) -> bool {
        // iOS must refresh active proof even while a round is running or paused.
        if native_active_gate(self.platform) {
            return !self.subs.is_empty() || self.round.is_some();
        }
        if self.subs.is_empty() || self.round.is_some() {
            return false;
        }
        self.subs.values().any(|sub| sub.next_due <= now.mono)
            || self
                .conditions_at
                .is_none_or(|at| now.mono.saturating_sub(at) >= CONDITIONS_POLL_MS)
    }

    /// 手机上没有网络代次，只能靠设备状况发现 Wi-Fi 与蜂窝互换：没有周期计划、但有测速值在
    /// 展示时也要查，否则换网后旧值仍显示为有效。
    fn watches_network(&self, now: Now) -> bool {
        is_mobile(self.platform)
            && self.round.is_none()
            && (self.foreground || native_active_gate(self.platform))
            && self
                .conditions_at
                .is_none_or(|at| now.mono.saturating_sub(at) >= CONDITIONS_POLL_MS)
    }

    fn due_now(&mut self, now: Now) {
        for sub in self.subs.values_mut() {
            sub.next_due = sub.next_due.min(now.mono);
        }
    }

    /// 回到前台（或解冻）后的评估：离开够久则前台代次加一并立即补测。手机上旧结果随代次不可用于
    /// 选点；桌面休眠醒来后网络多半已变。这一次计入切网补测的最小间隔，紧随其后的网络代次变化
    /// 不再立刻另发一轮。离开不久、且没有订阅到期时沿用原到期时刻。
    fn returned(&mut self, now: Now, away_ms: u64) {
        if away_ms < AWAY_EPOCH_MS {
            return;
        }
        self.foreground_epoch += 1;
        self.forgive_failures = true;
        self.last_network_retest = Some(now.mono);
        self.due_now(now);
    }
}

/// 前后台信号只在手机上有来源；桌面构型里这一组没有调用方。
#[cfg_attr(not(mobile), allow(dead_code))]
impl Planner {
    /// Inactive is a closed gate until a new native active observation arrives.
    pub(crate) fn on_suspended(&mut self, now: Now) -> bool {
        match self.platform {
            Platform::Android => self.foreground = false,
            Platform::Ios => {
                if self.foreground && self.round.is_some() {
                    // Even a short inactive interval spoils the round in flight, including its
                    // late receipts. Settled values keep their time window.
                    self.foreground_epoch = self.foreground_epoch.saturating_add(1);
                }
                self.foreground = false;
            }
            Platform::Mac | Platform::Win | Platform::Linux | Platform::Other => return false,
        }
        self.left_at.get_or_insert(now.wall);
        self.abort(AbortCause::Background)
    }

    /// 回到前台。
    pub(crate) fn on_resumed(&mut self, now: Now) {
        // iOS Resumed is willEnterForeground, not didBecomeActive.
        if native_active_gate(self.platform) {
            return;
        }
        self.became_active(now);
    }

    fn became_active(&mut self, now: Now) {
        self.foreground = true;
        if let Some(left_at) = self.left_at.take() {
            self.foreground_return_at = Some(now.wall);
            self.returned(now, now.wall.saturating_sub(left_at));
        }
    }
}

impl Planner {
    fn abort(&mut self, cause: AbortCause) -> bool {
        match self.round.as_mut() {
            Some(round) => {
                // 重置盖过已标而未收尾的成因：那一轮属于旧世代，收尾时不得按旧成因给新计划记账。
                if cause == AbortCause::Reset {
                    round.abort_cause = Some(cause);
                } else {
                    round.abort_cause.get_or_insert(cause);
                }
                true
            }
            None => false,
        }
    }

    fn skip(&mut self, id: &str, now: Now, reason: SkipReason) {
        let Some(sub) = self.subs.get_mut(id) else {
            return;
        };
        // 同一原因连续出现只在首次记一行，不每拍重复。
        if sub.skip_logged.as_ref().map(SkipReason::as_str) != Some(reason.as_str()) {
            log::info!("周期测速：订阅 {id} 到期未执行，原因 {}", reason.as_str());
            sub.skip_logged = Some(reason.clone());
        }
        sub.last_skip = Some((now.wall, reason));
    }

    /// Publish admission conditions to subsequent measurement receipts in the
    /// same production step as planning, so reduced rounds retain their factor.
    fn tick_and_sync_ledger(&mut self, input: &TickInput<'_>) -> TickOutput {
        let output = self.tick(input);
        input.ledger.set_foreground_epoch(self.foreground_epoch());
        if let Some(metered) = self.last_known_metered.filter(|_| is_mobile(self.platform)) {
            input.ledger.set_metered(metered);
        }
        input.ledger.set_period_factor(self.period_factor());
        output
    }

    /// **一拍**：推进状态机，返回要外壳做的事。
    pub(crate) fn tick(&mut self, input: &TickInput<'_>) -> TickOutput {
        let now = input.now;
        let mut out = TickOutput::default();
        if native_active_gate(self.platform) {
            if input
                .conditions
                .and_then(|conditions| conditions.app_active)
                == Some(true)
            {
                self.became_active(now);
            } else {
                out.abort |= self.on_suspended(now);
            }
        }

        // 相邻两拍的墙钟间隔远超拍长 ⇒ 进程被冻结过（休眠 / 被系统挂起 / 定时器被推迟）。
        let (last_wall, last_sleep) = self.last_tick;
        let gap = now.wall.saturating_sub(last_wall);
        if gap > last_sleep * TICK_GAP_FACTOR {
            log::warn!("周期测速：两拍相隔 {gap}ms，判定进程被冻结过");
            out.abort |= self.abort(AbortCause::Frozen);
            if self.left_at.is_none() {
                self.returned(now, gap);
            }
        }

        // 核世代变化（含停核）：到期时刻、重试计数、轮转与退避全部清空，按新世代重来。
        // 旧世代的结果留在账本里，读取时判为过期。
        let generation = input
            .generation
            .filter(|_| self.switched_on && self.platform_enabled && input.user_enabled);
        if generation != self.generation {
            out.abort |= self.abort(AbortCause::Reset);
            self.generation = generation;
            self.ready = now;
            self.subs.clear();
            self.carry_over.clear();
            self.backoff_skips.clear();
            self.forgive_failures = true;
            self.network_epoch = input.network_epoch;
            self.network_changed_at = None;
            if generation.is_some() {
                if input.plan.is_empty() {
                    log::info!("周期测速：未启用（没有订阅开启周期测速）");
                } else {
                    let summary: Vec<String> = input
                        .plan
                        .iter()
                        .map(|(id, sub)| {
                            format!(
                                "{id}（每 {} 分钟，{} 个节点）",
                                sub.period_ms / 60_000,
                                sub.members.len()
                            )
                        })
                        .collect();
                    log::info!(
                        "周期测速：本次连接的计划含 {} 个订阅：{}",
                        summary.len(),
                        summary.join("、")
                    );
                }
            }
        }
        self.policy = input.policy;

        // 计划每拍现算：订阅的开关与周期读自原始配置，不重启内核，下一拍生效。
        if self.generation.is_some() {
            self.subs.retain(|id, _| input.plan.contains_key(id));
            let period_factor = self.period_factor();
            let first_due = (self.ready.mono + FIRST_ROUND_DELAY_MS).max(now.mono);
            for (id, plan) in input.plan {
                let sub = self.subs.entry(id.clone()).or_insert_with(|| SubState {
                    next_due: first_due,
                    ..SubState::default()
                });
                sub.period_ms = plan.period_ms;
                sub.members.clone_from(&plan.members);
                // 周期被改短时不必等旧的到期时刻。
                // 降频解除（含计费状态变成不可得）时同理：到期时刻不留在 4 倍周期之外。
                sub.next_due = sub.next_due.min(now.mono + plan.period_ms * period_factor);
            }
            if self.subs.is_empty() {
                out.abort |= self.abort(AbortCause::Reset);
            }
        }

        // 桌面切网：代次变了先等它稳定，再补测一轮；两次补测之间有最小间隔。核换代时由新世代的
        // 首轮接管（上面已把观察到的代次对齐）。在飞的一轮不必处理，跨代次的节点测量层已单独作废。
        if let (Some(seen), Some(current)) = (self.network_epoch, input.network_epoch) {
            if seen != current {
                self.network_changed_at = Some(now.mono);
                self.forgive_failures = true;
            }
        }
        self.network_epoch = input.network_epoch;
        if !input.network_offline
            && self.network_changed_at.is_some_and(|at| {
                now.mono.saturating_sub(at) >= NET_SETTLE_MS
                    && self
                        .last_network_retest
                        .is_none_or(|last| now.mono.saturating_sub(last) >= NET_RETEST_MIN_GAP_MS)
            })
        {
            self.network_changed_at = None;
            self.last_network_retest = Some(now.mono);
            self.due_now(now);
        }

        // 计费状态翻转：这一次已知的取值与上一次已知的取值相反（中间隔着「不可得」也算，手机上
        // Wi-Fi 断开到蜂窝接上之间常有一段读不到）。多半是 Wi-Fi 与蜂窝互换，视同切网，立即补测；
        // 手机上没有网络代次，另把前台代次加一使旧结果作废。补测与切网共用最小间隔：间隔内的翻转
        // 记作一次待处理的切网，满间隔后补一轮，来回翻转绕不过降频。
        if let Some(conditions) = input.conditions {
            let known = match conditions.metered {
                Metered::Yes => Some(true),
                Metered::No => Some(false),
                Metered::Unavailable => None,
            };
            let flipped = known.is_some()
                && self.last_known_metered.is_some()
                && known != self.last_known_metered;
            if known.is_some() {
                self.last_known_metered = known;
            }
            self.conditions = conditions;
            self.conditions_at = Some(now.mono);
            if flipped {
                // 先记录事实，再判断补测节流；间隔内来回翻转也不能丢失。
                self.metered_change_epoch = self.metered_change_epoch.saturating_add(1);
                self.forgive_failures = true;
                if is_mobile(self.platform) {
                    self.foreground_epoch += 1;
                }
                if self
                    .last_network_retest
                    .is_none_or(|last| now.mono.saturating_sub(last) >= NET_RETEST_MIN_GAP_MS)
                {
                    self.last_network_retest = Some(now.mono);
                    self.due_now(now);
                } else {
                    self.network_changed_at = Some(now.mono);
                }
            }
        }

        // 换核世代或切网之后，此前的连续失败不再作数：清零，否则断网期间进了退避的节点在补测轮
        // 里一个也排不上。先于本拍可能发起的一轮，排目标时读到的已是清零后的计数。
        if std::mem::take(&mut self.forgive_failures) {
            input.ledger.forgive_failures();
        }

        if input.network_offline {
            // Keep the due time and retry budget. Results crossing the network epoch are
            // already discarded by the probe runner.
            out.abort |= self.abort(AbortCause::Reset);
        }

        // 一轮超出时间预算即取消，没测到的节点轮转到下一轮最前。
        if self
            .round
            .as_ref()
            .is_some_and(|round| now.mono.saturating_sub(round.started_mono) > round.budget_ms)
        {
            out.abort |= self.abort(AbortCause::Budget);
        }

        let due: Vec<String> = self
            .subs
            .iter()
            .filter(|(_, sub)| sub.next_due <= now.mono)
            .map(|(id, _)| id.clone())
            .collect();
        self.verdict = decide_tick(&TickFacts {
            switched_on: self.switched_on,
            user_enabled: input.user_enabled,
            platform_enabled: self.platform_enabled,
            core_running: input.generation.is_some(),
            has_plan: !self.subs.is_empty(),
            foreground: self.foreground,
            round_in_flight: self.round.is_some(),
            power_save: self.conditions.power_save,
            metered: self.conditions.metered,
            policy: input.policy,
            due: !input.network_offline && !due.is_empty(),
        });
        match self.verdict {
            Verdict::Start => {
                // 合并：到期时刻落在合并窗内的订阅并入同一轮，只抢一次闸。
                let mut subs: Vec<String> = self
                    .subs
                    .iter()
                    .filter(|(_, sub)| {
                        sub.next_due <= now.mono + (sub.period_ms / 10).min(MERGE_WINDOW_MAX_MS)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                subs.sort();
                let included = |id: &String| self.subs.get(id);
                let only_missing = subs.iter().filter_map(included).all(|sub| sub.resend);
                let budget_ms = subs
                    .iter()
                    .filter_map(included)
                    .map(|sub| sub.period_ms / 2)
                    .min()
                    .unwrap_or(ROUND_BUDGET_MAX_MS)
                    .min(ROUND_BUDGET_MAX_MS);
                for id in &subs {
                    if let Some(sub) = self.subs.get_mut(id) {
                        if sub.skip_logged.take().is_some() {
                            log::info!("周期测速：订阅 {id} 恢复执行");
                        }
                    }
                }
                self.round = Some(ActiveRound {
                    subs: subs.clone(),
                    started_mono: now.mono,
                    budget_ms,
                    period_factor: self.period_factor(),
                    abort_cause: None,
                });
                out.start = Some(RoundStart {
                    scope: subs.join(","),
                    subs,
                    only_missing,
                });
                self.verdict = Verdict::Running;
            }
            Verdict::Paused(pause) => {
                let reason = match pause {
                    Pause::Background => SkipReason::Background,
                    Pause::Metered => SkipReason::Metered,
                    Pause::PowerSave => SkipReason::PowerSave,
                };
                for id in &due {
                    self.skip(id, now, reason.clone());
                }
            }
            Verdict::Idle(_) | Verdict::Running | Verdict::Waiting => {}
        }

        out.sleep_ms = match self.verdict {
            Verdict::Idle(_) | Verdict::Paused(_) => TICK_IDLE_MS,
            Verdict::Running | Verdict::Waiting | Verdict::Start => TICK_ACTIVE_MS,
        };
        self.last_tick = (now.wall, out.sleep_ms);
        out
    }

    /// 一轮收尾：按结局安排各订阅的下次到期，并记下观测量。
    pub(crate) fn on_round_end(&mut self, now: Now, outcome: &ScheduledRound) {
        let Some(round) = self.round.take() else {
            return;
        };
        if round.abort_cause == Some(AbortCause::Reset) {
            return;
        }
        let next_regular =
            |sub: &SubState| round.started_mono + sub.period_ms * round.period_factor;
        match outcome {
            // 闸被手动或故障切换占着：没有任何节点被测。隔一会儿重试，次数有上界。
            ScheduledRound::Busy(holder) => {
                for id in &round.subs {
                    self.skip(id, now, SkipReason::GateBusy(*holder));
                    let Some(sub) = self.subs.get_mut(id) else {
                        continue;
                    };
                    sub.busy_retries += 1;
                    if sub.busy_retries > BUSY_RETRY_MAX {
                        sub.busy_retries = 0;
                        sub.next_due = now.mono + sub.period_ms;
                    } else {
                        sub.next_due = now.mono + BUSY_RETRY_MS;
                    }
                }
            }
            ScheduledRound::PoolUnavailable => {
                for id in &round.subs {
                    self.skip(id, now, SkipReason::PoolUnavailable);
                    if let Some(sub) = self.subs.get_mut(id) {
                        sub.next_due = next_regular(sub);
                    }
                }
            }
            ScheduledRound::Ran(report) => {
                // Original start/completion times, including failed/interrupted
                // rounds, make absence windows auditable without last-only loss.
                self.round_trace_serial += 1;
                self.round_starts.push_back((
                    self.round_trace_serial,
                    report.started_at,
                    report.ended_at,
                ));
                if self.round_starts.len() > 32 {
                    self.round_starts.pop_front();
                }
                self.last_width = Some((report.width, report.halved));
                let frozen = report.frozen || round.abort_cause == Some(AbortCause::Frozen);
                let skip = if frozen {
                    Some(SkipReason::Frozen)
                } else {
                    match (report.interrupted, round.abort_cause) {
                        // Cancellation wins even if completion raced the inactive notification.
                        (_, Some(AbortCause::Background)) => Some(SkipReason::Background),
                        (Some(InterruptReason::Preempted), _) => Some(SkipReason::Preempted),
                        (Some(_), Some(AbortCause::Budget)) => Some(SkipReason::Budget),
                        // 核换代 / 停核打断的一轮：状态在下一拍整体重置，这里不记账。
                        (Some(_), _) => return,
                        (None, _)
                            if report.measured.is_empty()
                                && report.unmeasured.is_empty()
                                && report.skipped.is_empty() =>
                        {
                            Some(SkipReason::NoTargets)
                        }
                        (None, _) if report.measured.is_empty() && report.unmeasured.is_empty() => {
                            let mut skipped = BTreeMap::new();
                            for (_, reason) in &report.skipped {
                                *skipped.entry(*reason).or_insert(0) += 1;
                            }
                            Some(SkipReason::NothingTestable(skipped))
                        }
                        (None, _) => None,
                    }
                };
                // 这一轮算不算收尾（首轮完成的判据之一）：被抢占或被打断的还要补发，不算。
                if matches!(
                    skip,
                    None | Some(
                        SkipReason::Budget | SkipReason::NoTargets | SkipReason::NothingTestable(_)
                    )
                ) {
                    self.round_serial += 1;
                    for id in &round.subs {
                        if let Some(sub) = self.subs.get_mut(id) {
                            sub.last_round_serial = Some(self.round_serial);
                        }
                    }
                }
                // 被时间预算截断：没测到的节点下一轮排在最前。
                if skip == Some(SkipReason::Budget) {
                    self.carry_over.clone_from(&report.unmeasured);
                } else if report.interrupted.is_none() {
                    self.carry_over.clear();
                }
                for id in &round.subs {
                    if let Some(reason) = &skip {
                        self.skip(id, now, reason.clone());
                    }
                    let Some(sub) = self.subs.get_mut(id) else {
                        continue;
                    };
                    sub.busy_retries = 0;
                    let summary = round_summary(report, &sub.members);
                    sub.last_round = Some(summary);
                    match &skip {
                        Some(SkipReason::Preempted) => {
                            sub.resend = true;
                            sub.next_due = now.mono + PREEMPT_RESEND_MS;
                        }
                        // 被离开前台或冻结打断：到期时刻不动，回来后只补仍缺的。
                        Some(SkipReason::Background | SkipReason::Frozen) => sub.resend = true,
                        Some(SkipReason::Budget) => {
                            sub.resend = false;
                            sub.next_due = next_regular(sub);
                            sub.truncated_streak = sub.truncated_streak.saturating_add(1);
                            if sub.truncated_streak >= SHORT_PERIOD_STREAK && !sub.period_too_short
                            {
                                sub.period_too_short = true;
                                log::warn!(
                                    "周期测速：订阅 {id} 连续 {} 轮在时间预算内测不完，周期过短",
                                    sub.truncated_streak
                                );
                            }
                        }
                        _ => {
                            sub.resend = false;
                            sub.truncated_streak = 0;
                            sub.period_too_short = false;
                            sub.next_due = next_regular(sub);
                            // 完整轮次要有成员真被测到：空轮与成员全被预筛跳过的一轮不算。
                            let measured = sub
                                .members
                                .iter()
                                .any(|member| report.measured.contains_key(member));
                            if measured
                                && !sub
                                    .members
                                    .iter()
                                    .any(|member| report.unmeasured.contains(member))
                            {
                                sub.last_full_round = Some(report.ended_at);
                            }
                        }
                    }
                }
            }
        }
    }

    /// 一轮的任务异常终止，没有回执：记下原因，按正常周期排下次到期，不立即重试。
    pub(crate) fn on_round_crashed(&mut self, now: Now) {
        let Some(round) = self.round.take() else {
            return;
        };
        if round.abort_cause == Some(AbortCause::Reset) {
            return;
        }
        for id in &round.subs {
            self.skip(id, now, SkipReason::Crashed);
            if let Some(sub) = self.subs.get_mut(id) {
                sub.next_due = round.started_mono + sub.period_ms * round.period_factor;
            }
        }
    }

    /// 给一轮排目标（见 [`order_targets`]）；退避计数随之推进。
    pub(crate) fn round_targets(
        &mut self,
        start: &RoundStart,
        selected: Option<&str>,
        view: &dyn Fn(&str) -> Option<EntryView>,
        current: &BTreeSet<String>,
    ) -> Vec<String> {
        let mut members: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for id in start.subs.iter().filter_map(|id| self.subs.get(id)) {
            for member in &id.members {
                // 按节点 id 去重：今天各订阅的成员不相交，这一步是为全局自动选择预留的。
                if seen.insert(member.clone()) {
                    members.push(member.clone());
                }
            }
        }
        order_targets(
            &members,
            selected,
            &self.carry_over,
            view,
            start.only_missing.then_some(current),
            &mut self.backoff_skips,
        )
    }

    /// 计划状态（读时投影）。逾期与停滞只依赖几个时间戳，调度器任务即使已经停了，读取方也看得出来。
    ///
    /// `plan` 是配置里要求周期测速的订阅。计划没建起来时（全局总开关关着、本平台未启用、核不在
    /// 运行），这些订阅照样列出并带上 `blockedBy`：订阅里开着却不测，要让人看得出为什么。
    pub(crate) fn status(
        &self,
        now: Now,
        core_running: bool,
        plan: &BTreeMap<String, SubPlan>,
    ) -> Value {
        let (state, reason) = match self.verdict {
            Verdict::Idle(idle) => ("disabled", Some(idle.as_str())),
            Verdict::Paused(pause) => ("paused", Some(pause.as_str())),
            Verdict::Running | Verdict::Start => ("running", None),
            Verdict::Waiting => ("waiting", None),
        };
        let active = matches!(self.verdict, Verdict::Running | Verdict::Waiting);
        let blocked = plan
            .iter()
            .filter(|(id, _)| !self.subs.contains_key(*id))
            .map(|(id, sub)| {
                (
                    id.as_str(),
                    json!({ "periodMinutes": sub.period_ms / 60_000, "blockedBy": reason }),
                )
            });
        let subscriptions: BTreeMap<&str, Value> = self
            .subs
            .iter()
            .map(|(id, sub)| {
                let since = sub.last_full_round.unwrap_or(self.ready.wall);
                (
                    id.as_str(),
                    json!({
                        "periodMinutes": sub.period_ms / 60_000,
                        "lastFullRoundAt": sub.last_full_round,
                        "lastRound": sub.last_round,
                        "lastSkip": sub.last_skip.as_ref().map(|(at, reason)| reason.to_json(*at)),
                        "nextDueAt": now.wall + sub.next_due.saturating_sub(now.mono),
                        "periodTooShort": sub.period_too_short,
                        "overdue": active
                            && now.wall.saturating_sub(since) > sub.period_ms * OVERDUE_FACTOR,
                    }),
                )
            })
            .chain(blocked)
            .collect();
        let (last_tick, last_sleep) = self.last_tick;
        json!({
            "state": state,
            "reason": reason,
            "subscriptions": subscriptions,
            "foregroundReturnAt": self.foreground_return_at,
            "roundTraceSerial": self.round_trace_serial,
            "roundStarts": self.round_starts.iter().map(|(serial, started, ended)| json!({
                "serial": serial, "startedAt": started, "endedAt": ended
            })).collect::<Vec<_>>(),
            "concurrency": self.last_width.map(|(width, halved)| json!({ "width": width, "halved": halved })),
            // 当前网络的计费状态与生效的策略：两者合起来才说得清是「降频」「暂停」还是「照常」。
            "metered": self.conditions.metered.as_str(),
            "meteredPolicy": self.policy.as_str(),
            "periodFactor": self.period_factor(),
            "lastTickAt": last_tick,
            "stalled": core_running
                && self.foreground
                && now.wall.saturating_sub(last_tick) > last_sleep * TICK_GAP_FACTOR,
            // 设置项的取值范围与缺省值：界面从这里取，不自己写死（并发上限随平台不同）。
            "limits": {
                "concurrencyMin": polaris_store::SPEED_TEST_CONCURRENCY_MIN,
                "concurrencyMax": polaris_store::speed_test_slot_cap(self.platform),
                "intervalMinutesMin": polaris_store::SPEED_TEST_INTERVAL_MINUTES.start(),
                "intervalMinutesMax": polaris_store::SPEED_TEST_INTERVAL_MINUTES.end(),
                "intervalMinutesDefault": polaris_store::SPEED_TEST_INTERVAL_MINUTES_DEFAULT,
                "enabledDefault": polaris_store::PERIODIC_SPEED_TEST_ENABLED_DEFAULT,
                "subscriptionDefault": polaris_store::PERIODIC_SPEED_TEST_SUBSCRIPTION_DEFAULT,
                "meteredPolicyDefault": polaris_store::SPEED_TEST_METERED_POLICY_DEFAULT,
            },
        })
    }
}

/// 上一轮在某个订阅上的摘要。
fn round_summary(report: &RoundReport, members: &[String]) -> Value {
    let ok = members
        .iter()
        .filter(|id| report.measured.get(*id) == Some(&true))
        .count();
    let failed = members
        .iter()
        .filter(|id| report.measured.get(*id) == Some(&false))
        .count();
    let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, reason) in &report.skipped {
        if members.contains(id) {
            *skipped.entry(reason).or_insert(0) += 1;
        }
    }
    json!({
        "run": report.run,
        "startedAt": report.started_at,
        "endedAt": report.ended_at,
        "ok": ok,
        "failed": failed,
        "unmeasured": members.iter().filter(|id| report.unmeasured.contains(id)).count(),
        "skipped": skipped,
    })
}

/// 排序与退避要看的那一点账本内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntryView {
    /// 这条结果是不是本核世代测的。
    pub(crate) this_generation: bool,
    pub(crate) ok: bool,
    pub(crate) measured_at: u64,
    pub(crate) consecutive_failures: u32,
}

/// **一轮的目标顺序**（纯函数）。空出来的槽按这个顺序取节点：
/// 当前选中的节点；上一轮被截断没测到的；本核世代还没有结果的；上次成功的（测量时刻从旧到新）；
/// 上次失败的。上次失败的排在最后，免得不可达节点先占住槽、拖慢能出值的节点。
///
/// 退避：连续失败达到阈值的节点，此后每跳过若干轮才测一次；成功、被手动测过、换核世代或切网后
/// 连续失败数归零，即恢复每轮都测。`only_missing` 给出时是补发：已有当前结果的节点不重测，退避计数不动。
pub(crate) fn order_targets(
    members: &[String],
    selected: Option<&str>,
    carry_over: &[String],
    view: &dyn Fn(&str) -> Option<EntryView>,
    only_missing: Option<&BTreeSet<String>>,
    backoff_skips: &mut BTreeMap<String, u32>,
) -> Vec<String> {
    let mut ranked: Vec<((u8, u64), &String)> = Vec::new();
    for (index, id) in members.iter().enumerate() {
        let entry = view(id);
        if only_missing.is_some_and(|current| current.contains(id)) {
            continue;
        }
        if entry.is_some_and(|entry| entry.consecutive_failures >= BACKOFF_AFTER_FAILURES) {
            let skips = backoff_skips.entry(id.clone()).or_insert(0);
            if only_missing.is_some() {
                continue;
            }
            if *skips < BACKOFF_SKIP_ROUNDS {
                *skips += 1;
                continue;
            }
            *skips = 0;
        } else {
            backoff_skips.remove(id);
        }
        let carried = carry_over.iter().position(|carried| carried == id);
        let rank = if selected == Some(id.as_str()) {
            (0, 0)
        } else if let Some(position) = carried {
            (1, position as u64)
        } else {
            match entry {
                Some(entry) if entry.this_generation && entry.ok => (3, entry.measured_at),
                Some(entry) if entry.this_generation => (4, index as u64),
                _ => (2, index as u64),
            }
        };
        ranked.push((rank, id));
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, id)| id.clone()).collect()
}

/// NetworkManager 全局 `Metered` 属性（`busctl get-property` 的输出，形如 `u 4`）→ 三态。
/// 1 / 3 是计费与猜测计费，2 / 4 是非计费与猜测非计费，0 是未知。
pub(crate) fn parse_network_manager_metered(output: &str) -> Metered {
    match output.split_whitespace().nth(1) {
        Some("1" | "3") => Metered::Yes,
        Some("2" | "4") => Metered::No,
        _ => Metered::Unavailable,
    }
}

/// Linux：问 NetworkManager 主连接是否计费。没有 NetworkManager（或没有 `busctl`）的系统
/// 一律「不可得」。主连接由 NetworkManager 按它自己管理的连接选出，代理的 TUN 网卡不归它管，
/// 所以读到的是底层网络。
async fn linux_metered() -> Metered {
    let query = tokio::process::Command::new("busctl")
        .args([
            "--system",
            "get-property",
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
            "Metered",
        ])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(3), query).await {
        Ok(Ok(output)) if output.status.success() => {
            parse_network_manager_metered(&String::from_utf8_lossy(&output.stdout))
        }
        _ => Metered::Unavailable,
    }
}

/// 系统原生查询的回答（`None` 是不可得）→ 三态。
pub(crate) const fn metered_of(answer: Option<bool>) -> Metered {
    match answer {
        Some(true) => Metered::Yes,
        Some(false) => Metered::No,
        None => Metered::Unavailable,
    }
}

/// Windows 与 macOS：问系统的联网成本接口。查询会阻塞，放到阻塞线程上并限时；超时或任务异常
/// 一律「不可得」。
async fn native_metered() -> Metered {
    let query = tokio::task::spawn_blocking(polaris_system_integration::network_cost::metered);
    match tokio::time::timeout(Duration::from_secs(3), query).await {
        Ok(Ok(answer)) => metered_of(answer),
        _ => Metered::Unavailable,
    }
}

struct DeviceReadings {
    conditions: DeviceConditions,
    native_network: Option<auto_select::NativeNetworkObservation>,
    network_offline: bool,
}

impl From<DeviceConditions> for DeviceReadings {
    fn from(conditions: DeviceConditions) -> Self {
        Self {
            conditions,
            native_network: None,
            network_offline: false,
        }
    }
}

#[cfg(target_os = "android")]
async fn android_conditions() -> DeviceReadings {
    match crate::runtime::proxy::android_bridge::device_conditions().await {
        Ok(conditions) => DeviceReadings {
            conditions: DeviceConditions {
                metered: if conditions.metered {
                    Metered::Yes
                } else {
                    Metered::No
                },
                power_save: conditions.power_save,
                app_active: None,
            },
            native_network: conditions.network,
            network_offline: conditions.network_offline,
        },
        Err(error) => {
            log::debug!("周期测速：设备状况不可得：{error}");
            DeviceConditions::UNAVAILABLE.into()
        }
    }
}

#[cfg(not(target_os = "android"))]
async fn android_conditions() -> DeviceReadings {
    DeviceConditions::UNAVAILABLE.into()
}

/// 拉一次设备状况。拿不到的平台如实报「不可得」，不当作非计费。
#[cfg(target_os = "ios")]
async fn ios_conditions() -> DeviceReadings {
    match tauri_plugin_polaris_ios::device_conditions().await {
        Ok(conditions) => DeviceReadings {
            conditions: DeviceConditions {
                metered: metered_of(conditions.metered),
                power_save: conditions.power_save,
                app_active: Some(conditions.app_active),
            },
            native_network: None,
            network_offline: conditions.network_offline,
        },
        Err(error) => {
            log::debug!("周期测速：iOS 设备状况不可得：{error}");
            DeviceConditions::UNAVAILABLE.into()
        }
    }
}

#[cfg(not(target_os = "ios"))]
async fn ios_conditions() -> DeviceReadings {
    DeviceConditions::UNAVAILABLE.into()
}

/// Native cost is a read-only observation, not evidence of core/NE ownership.
async fn device_conditions(platform: Platform) -> DeviceReadings {
    match platform {
        Platform::Android => android_conditions().await,
        Platform::Ios => ios_conditions().await,
        Platform::Linux => DeviceConditions {
            metered: linux_metered().await,
            power_save: false,
            app_active: None,
        }
        .into(),
        Platform::Win | Platform::Mac => DeviceConditions {
            metered: native_metered().await,
            power_save: false,
            app_active: None,
        }
        .into(),
        Platform::Other => DeviceConditions::UNAVAILABLE.into(),
    }
}

/// A query is usable only in its original lifecycle interval and core generation.
fn current_device_readings(
    platform: Platform,
    requested: (u64, Option<u64>),
    current: (u64, Option<u64>),
    readings: Option<DeviceReadings>,
) -> Option<DeviceReadings> {
    if native_active_gate(platform) && requested != current {
        None
    } else {
        readings
    }
}

fn consume_device_readings(planner: &mut Planner, readings: &DeviceReadings) {
    if let Some(network) = readings.native_network.as_ref() {
        #[cfg(target_os = "android")]
        crate::runtime::proxy::android_bridge::publish_device_network(network, |network| {
            planner.observe_native_network(network)
        });
        #[cfg(not(target_os = "android"))]
        planner.observe_native_network(network);
    }
}

/// 等一轮跑完。任务 panic 时返回 `None` 而不把 panic 传出去：收尾必须照常发生，否则在飞标记与
/// 取消槽一直留着，调度器到进程退出都不再发任何一轮。
async fn settle(round: impl Future<Output = ScheduledRound>) -> Option<ScheduledRound> {
    let outcome = AssertUnwindSafe(round).catch_unwind().await;
    if outcome.is_err() {
        log::error!("周期测速：一轮的任务异常终止");
    }
    outcome.ok()
}

struct Shared {
    /// Invalidates a device query that spans either lifecycle notification.
    lifecycle_revision: u64,
    planner: Planner,
    /// 在飞一轮的取消槽。
    abort: Option<Arc<RoundAbort>>,
    plan: BTreeMap<String, SubPlan>,
    /// 最近一次发给前端的（状态，原因）。
    announced: Option<(String, Option<String>)>,
}

/// Process-owned slot. Installation does not start timers or register events.
#[derive(Default)]
pub(crate) struct MeasurementSchedulerOwner(OnceLock<Arc<MeasurementScheduler>>);

impl MeasurementSchedulerOwner {
    pub(crate) fn install(&self) -> &Arc<MeasurementScheduler> {
        self.0.get_or_init(|| Arc::new(MeasurementScheduler::new()))
    }

    pub(crate) fn get(&self) -> Option<&Arc<MeasurementScheduler>> {
        self.0.get()
    }
}

/// 周期测速调度器（进程级单例，`lib.rs` 在现有装配点安装后启动）。
pub struct MeasurementScheduler {
    shared: Mutex<Shared>,
    wake: Notify,
    config_stale: AtomicBool,
    started: AtomicBool,
    epoch: tokio::time::Instant,
}

impl Default for MeasurementScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl MeasurementScheduler {
    #[must_use]
    pub fn new() -> Self {
        let epoch = tokio::time::Instant::now();
        Self {
            shared: Mutex::new(Shared {
                lifecycle_revision: 0,
                planner: Planner::new(
                    Platform::current(),
                    Now {
                        mono: 0,
                        wall: now_ms(),
                    },
                ),
                abort: None,
                plan: BTreeMap::new(),
                announced: None,
            }),
            wake: Notify::new(),
            config_stale: AtomicBool::new(true),
            started: AtomicBool::new(false),
            epoch,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Now {
        Now {
            mono: u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX),
            wall: now_ms(),
        }
    }

    /// 启动拍循环，订阅配置、代理启动及网络可用性事件。幂等。
    pub fn start(self: &Arc<Self>, app: AppHandle) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        for event in [EVENT_CONFIG_CHANGED, EVENT_PROXY_STARTED] {
            let this = Arc::clone(self);
            app.listen(event, move |_| {
                this.config_stale.store(true, Ordering::SeqCst);
                this.wake.notify_one();
            });
        }
        let this = Arc::clone(self);
        app.listen_any(EVENT_NETWORK_AVAILABILITY_CHANGED, move |_| {
            this.wake.notify_one();
        });
        let this = Arc::clone(self);
        tauri::async_runtime::spawn(async move { this.run(app).await });
    }
}

#[cfg(mobile)]
impl MeasurementScheduler {
    /// 应用离开前台。在飞的一轮立即取消。
    pub fn on_suspended(&self) {
        let now = self.now();
        let mut shared = self.lock();
        shared.lifecycle_revision = shared.lifecycle_revision.wrapping_add(1);
        if shared.planner.on_suspended(now) {
            if let Some(abort) = shared.abort.as_ref() {
                abort.abort();
            }
        }
        measurement_ledger::global().set_foreground_epoch(shared.planner.foreground_epoch());
        publish(&shared.planner);
        drop(shared);
        self.wake.notify_one();
    }

    /// 应用回到前台。
    pub fn on_resumed(&self) {
        let now = self.now();
        let mut shared = self.lock();
        shared.lifecycle_revision = shared.lifecycle_revision.wrapping_add(1);
        shared.planner.on_resumed(now);
        publish(&shared.planner);
        drop(shared);
        self.wake.notify_one();
    }
}

impl MeasurementScheduler {
    async fn run(self: Arc<Self>, app: AppHandle) {
        let ledger = measurement_ledger::global();
        let platform = Platform::current();
        let mut config = Arc::new(Value::Null);
        let mut config_at = None;
        loop {
            let now = self.now();
            let (generation, network_epoch) = {
                let state = app.state::<AppRuntime>();
                let proxy = state.proxy();
                if self.config_stale.swap(false, Ordering::SeqCst)
                    || config_at
                        .is_none_or(|at: u64| now.mono.saturating_sub(at) >= CONFIG_REFRESH_MS)
                {
                    if let Ok(current) = state.config().current_snapshot() {
                        config = current;
                        config_at = Some(now.mono);
                        // 被自动选择意图指向的订阅即使没开周期测速也进计划。
                        self.lock().plan = effective_plan(&config, platform);
                    }
                }
                (
                    proxy.status().running.then(|| proxy.core_generation()),
                    proxy.network_epoch(),
                )
            };
            let queried_generation = generation;
            let lifecycle_revision = self.lock().lifecycle_revision;
            let query = {
                let planner = &self.lock().planner;
                planner.wants_conditions(now)
                    || ledger.has_display_records() && planner.watches_network(now)
            };
            let mut conditions = if query {
                Some(device_conditions(platform).await)
            } else {
                None
            };
            let (generation, network_epoch) = if native_active_gate(platform) {
                let state = app.state::<AppRuntime>();
                let proxy = state.proxy();
                let current_generation = proxy.status().running.then(|| proxy.core_generation());
                (current_generation, proxy.network_epoch())
            } else {
                (generation, network_epoch)
            };
            let (output, targets) = {
                let mut shared = self.lock();
                // A reply from before suspend/resume cannot reopen the admission gate.
                conditions = current_device_readings(
                    platform,
                    (lifecycle_revision, queried_generation),
                    (shared.lifecycle_revision, generation),
                    conditions,
                );
                let Shared { planner, plan, .. } = &mut *shared;
                if let Some(readings) = conditions.as_ref() {
                    consume_device_readings(planner, readings);
                }
                let output = planner.tick_and_sync_ledger(&TickInput {
                    now: self.now(),
                    user_enabled: user_enabled(&config),
                    generation,
                    plan,
                    network_epoch,
                    network_offline: conditions
                        .as_ref()
                        .is_some_and(|readings| readings.network_offline)
                        || app.state::<AppRuntime>().proxy().network_offline(),
                    conditions: conditions.as_ref().map(|readings| readings.conditions),
                    policy: MeteredPolicy::parse(
                        config.get("speedTestMeteredPolicy").and_then(Value::as_str),
                    ),
                    ledger,
                });
                publish(planner);
                if output.abort {
                    if let Some(abort) = shared.abort.as_ref() {
                        abort.abort();
                    }
                }
                let targets = output.start.as_ref().map(|start| {
                    let state = app.state::<AppRuntime>();
                    let proxy = state.proxy();
                    let context = LedgerView::new(&config, generation, network_epoch, platform)
                        .with_core_binary_sha256(proxy.measurement_core_sha256());
                    let Shared { planner, plan, .. } = &mut *shared;
                    let periods = freshness_period_index(plan);
                    let cap = |id: &str, entry: &LedgerEntry| {
                        indexed_entry_freshness_cap_ms(&periods, id, entry)
                    };
                    let graph =
                        generation.and_then(|generation| proxy.current_pool_graph(generation));
                    let mut read = context.read(&cap, ledger, now.wall);
                    read.pool_graph = graph.as_deref();
                    let current = ledger.current_results(
                        &start
                            .subs
                            .iter()
                            .filter_map(|id| plan.get(id))
                            .flat_map(|sub| sub.members.iter().cloned())
                            .collect::<Vec<_>>(),
                        &read,
                    );
                    let targets = planner.round_targets(
                        start,
                        config.get("selectedServerId").and_then(Value::as_str),
                        &|id| context.entry(ledger, id, graph.as_deref()),
                        &current,
                    );
                    let abort = Arc::new(RoundAbort::default());
                    shared.abort = Some(Arc::clone(&abort));
                    (targets, start.scope.clone(), abort)
                });
                (output, targets)
            };
            if let Some((targets, scope, abort)) = targets {
                let this = Arc::clone(&self);
                let app = app.clone();
                let config = Arc::clone(&config);
                tauri::async_runtime::spawn(async move {
                    let outcome = settle(async {
                        if targets.is_empty() {
                            // 没有要测的（都已有当前结果，或都在退避里）：按完成收尾。
                            let at = now_ms();
                            ScheduledRound::Ran(RoundReport {
                                started_at: at,
                                ended_at: at,
                                ..RoundReport::default()
                            })
                        } else {
                            run_scheduled_round(
                                &app,
                                ledger,
                                &targets,
                                scope,
                                &abort,
                                FREEZE_GAP_MS,
                            )
                            .await
                        }
                    })
                    .await;
                    let now = this.now();
                    let mut shared = this.lock();
                    shared.abort = None;
                    match &outcome {
                        Some(outcome) => shared.planner.on_round_end(now, outcome),
                        None => shared.planner.on_round_crashed(now),
                    }
                    publish(&shared.planner);
                    let plan = shared.plan.clone();
                    drop(shared);
                    // 每轮收尾时按软上限淘汰一次。
                    let periods = freshness_period_index(&plan);
                    ledger.evict(&EvictContext {
                        nodes: &current_server_fingerprints(&config).into_keys().collect(),
                        url_digest: &polaris_updater::sha256_hex(
                            resolve_speed_test_url(&config).as_bytes(),
                        ),
                        now_ms: now.wall,
                        freshness_cap_ms: &|id, entry| {
                            indexed_entry_freshness_cap_ms(&periods, id, entry)
                        },
                    });
                    this.announce(&app, true);
                    this.wake.notify_one();
                });
            }
            self.announce(&app, false);
            // Recovery polling runs only while there is scheduled work to admit.
            let sleep_ms = if native_active_gate(platform) && !self.lock().planner.subs.is_empty() {
                output.sleep_ms.min(TICK_ACTIVE_MS)
            } else {
                output.sleep_ms
            };
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
                () = self.wake.notified() => {}
            }
        }
    }

    /// 状态（或其原因）变了、或一轮刚收尾时，把计划状态发给前端。
    fn announce(&self, app: &AppHandle, force: bool) {
        let status = status(app);
        let key = (
            status["state"].as_str().unwrap_or_default().to_string(),
            status["reason"].as_str().map(str::to_string),
        );
        let mut shared = self.lock();
        if force || shared.announced.as_ref() != Some(&key) {
            shared.announced = Some(key);
            drop(shared);
            let _ = app.emit(EVENT_SPEED_TEST_SCHEDULE, status);
        }
    }
}

/// 把状态机的读数公布给 [`signals`] 的读取方。
fn publish(planner: &Planner) {
    *SIGNALS.lock().unwrap_or_else(PoisonError::into_inner) = planner.signals();
}

/// 读账本要用的对照面（由一份配置快照与当前运行态现算）。调度器与自动选点共用这一份：
/// 一条结果还能不能用于选点，只有这一套判据。
pub(crate) struct LedgerView {
    core_binary_sha256: Option<Option<String>>,
    generation: Option<u64>,
    fingerprints: BTreeMap<String, String>,
    main_connections: BTreeMap<String, String>,
    network_epoch: Option<u64>,
    pub(crate) url_digest: String,
    mobile: bool,
}

impl LedgerView {
    pub(crate) fn new(
        config: &Value,
        generation: Option<u64>,
        network_epoch: Option<u64>,
        platform: Platform,
    ) -> Self {
        Self::with_main_connections(
            config,
            generation,
            network_epoch,
            platform,
            crate::runtime::node_fingerprints::measurement_table_json(config),
        )
    }

    pub(crate) fn with_main_connections(
        config: &Value,
        generation: Option<u64>,
        network_epoch: Option<u64>,
        platform: Platform,
        main_connections: BTreeMap<String, String>,
    ) -> Self {
        Self {
            core_binary_sha256: None,
            generation,
            fingerprints: current_server_fingerprints(config),
            main_connections,
            network_epoch,
            url_digest: polaris_updater::sha256_hex(resolve_speed_test_url(config).as_bytes()),
            mobile: is_mobile(platform),
        }
    }

    pub(crate) fn with_core_binary_sha256(mut self, digest: Option<String>) -> Self {
        self.core_binary_sha256 = Some(digest);
        self
    }

    /// 当前配置中主核测量连接的完整身份（包括策略及依赖）。
    pub(crate) const fn main_connections(&self) -> &BTreeMap<String, String> {
        &self.main_connections
    }

    pub(crate) fn read<'a>(
        &'a self,
        freshness_cap_ms: &'a dyn Fn(&str, &LedgerEntry) -> u64,
        ledger: &MeasurementLedger,
        now_ms: u64,
    ) -> ReadContext<'a> {
        ReadContext {
            pool_graph: None,
            ios_measurement_epoch: None,
            core_binary_sha256: self.core_binary_sha256.as_ref().map(|v| v.as_deref()),
            main_generation: self.generation,
            fingerprints: &self.fingerprints,
            main_connections: &self.main_connections,
            network_epoch: self.network_epoch,
            url_digest: &self.url_digest,
            now_ms,
            foreground_epoch: self.mobile.then(|| ledger.foreground_epoch()),
            freshness_cap_ms,
        }
    }

    pub(crate) fn entry(
        &self,
        ledger: &MeasurementLedger,
        node_id: &str,
        graph_current: Option<&str>,
    ) -> Option<EntryView> {
        let entry = ledger.candidate_entry(node_id, &self.url_digest)?;
        if entry
            .pool_graph
            .as_deref()
            .is_some_and(|graph| graph_current != Some(graph))
        {
            return None;
        }
        Some(EntryView {
            this_generation: matches!(
                entry.identity.instance,
                crate::commands::speedtest::CoreInstance::Main { generation, .. }
                    if Some(generation) == self.generation
            ),
            ok: entry.measured.is_ok(),
            measured_at: entry.identity.measured_at,
            consecutive_failures: entry.consecutive_failures,
        })
    }
}

/// 计划状态（状态命令与状态事件共用）。调度器没装上时也答得出来：如实报停滞。
pub(crate) fn status(app: &AppHandle) -> Value {
    let runtime = app.state::<AppRuntime>();
    status_for(runtime.proxy(), || {
        runtime.measurement_scheduler.get().map(Arc::as_ref)
    })
}

pub(crate) fn status_for<'a>(
    proxy: &crate::runtime::proxy::ProxyRuntime,
    scheduler: impl FnOnce() -> Option<&'a MeasurementScheduler>,
) -> Value {
    let core_running = proxy.status().running;
    match scheduler() {
        Some(scheduler) => {
            let now = scheduler.now();
            let shared = scheduler.lock();
            shared.planner.status(now, core_running, &shared.plan)
        }
        None => json!({ "state": "disabled", "reason": null, "stalled": core_running }),
    }
}

#[cfg(test)]
mod tests;
