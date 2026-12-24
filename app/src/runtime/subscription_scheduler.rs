//! 订阅自动更新调度器（上游 `SubscriptionScheduler` 1:1 移植）。
//!
//! 职责：在不打断当前连接的前提下，按需自动刷新订阅节点。
//! - **启动补更**：启动后延迟一段时间（8s，避开启动高峰），对启用自动更新的订阅补一次更新（忽略陈旧
//!   阈值，仅守 10min 地板——开了「启动时更新」就应更新，而非"距上次≥间隔阈值才更"）。
//! - **周期巡检**：每 30 分钟扫一遍，更新到期（陈旧）的订阅。
//! - **退避**：单个订阅失败后指数退避（5min→…→上限 6h），避免对故障源高频重试。
//! - **不打断连接**：默认路径（内容变则经 `perform_subscription_update` 广播 → 汇流点热切换；无变化
//!   跳广播）已在共用核心里处理；选中节点被下架则 reconcile 内 reselect 兜底出口。
//! - **经代理开关**：全局三态策略 `subscriptionProxyPolicy`（follow=按 per-sub / proxy=全强制 / direct=全直连）
//!   作用于各订阅；经代理订阅若代理未运行则只跳过该订阅（冷启动鸡生蛋），挂起待代理就绪（`onProxyStarted`）
//!   按各自挂起时的到期策略补更，直连订阅照常更新。
//!
//! **纯决策 / 计时分离**（§禁真起定时器碰网络）：陈旧/退避/经代理可用性判定收在纯函数 [`select_due`] +
//! [`BackoffTracker`]（`now` 由调用方注入，全单测覆盖）；定时器/事件接线是薄壳，逐个 due 订阅调共用核心
//! [`crate::commands::subscription::perform_subscription_update`]（唯一生产路径，§K7.1）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use polaris_net_stack::subscription_error::SubscriptionErrorKind;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::commands::subscription::{
    copy_subscription_error_metadata, perform_subscription_update, resolve_subscription_via_proxy,
    SubscriptionEvents,
};
use crate::runtime::AppRuntime;

const TICK_MS: u64 = 30 * 60_000; // 30 分钟巡检
const STARTUP_DELAY_MS: u64 = 8_000; // 启动延迟
const BACKOFF_BASE_MS: u64 = 5 * 60_000; // 退避基数 5 分钟
const BACKOFF_MAX_MS: u64 = 6 * 60 * 60_000; // 退避上限 6 小时
const DEFAULT_INTERVAL_HOURS: u64 = 12;
const STARTUP_MIN_GAP_MS: u64 = 10 * 60_000; // 启动补更最小间隔
/// 等起核 selector 校正的上限：覆盖 10 轮 PUT 重试与读回，超时按原路径拿见证。
const SELECTOR_REASSERT_WAIT: Duration = Duration::from_secs(20);

/// 指数退避状态机（按 id）。上游 `BackoffTracker` 1:1。`now` 由调用方注入（确定性、可单测）。
#[derive(Debug)]
pub struct BackoffTracker {
    base_ms: u64,
    max_ms: u64,
    state: HashMap<String, BackoffEntry>,
}

#[derive(Debug, Clone, Copy)]
struct BackoffEntry {
    failures: u32,
    recorded_at: u64,
    next_eligible_at: u64,
}

impl BackoffTracker {
    #[must_use]
    pub fn new(base_ms: u64, max_ms: u64) -> Self {
        Self {
            base_ms,
            max_ms,
            state: HashMap::new(),
        }
    }

    /// 是否到了可再次尝试的时刻（无记录=可以）。
    #[must_use]
    pub fn is_eligible(&self, id: &str, now: u64) -> bool {
        self.state
            .get(id)
            // 墙钟回拨到失败记录之前时，旧 deadline 已失去意义；立即放行一轮并由本轮结果重建退避。
            // 否则一次 NTP/手工校时可能把 5 分钟退避冻结成数小时甚至数天。
            .is_none_or(|bo| now < bo.recorded_at || now >= bo.next_eligible_at)
    }

    pub fn record_success(&mut self, id: &str) {
        self.state.remove(id);
    }

    /// 记录失败并推进退避：`min(base * 2^(n-1), max)`。返回 `(failures, delay_ms)`。
    pub fn record_failure(&mut self, id: &str, now: u64) -> (u32, u64) {
        let failures = self.state.get(id).map_or(0, |e| e.failures) + 1;
        // base * 2^(n-1)，饱和防溢出。
        let delay_ms = self
            .base_ms
            .saturating_mul(1u64.checked_shl(failures - 1).unwrap_or(u64::MAX))
            .min(self.max_ms);
        self.state.insert(
            id.to_string(),
            BackoffEntry {
                failures,
                recorded_at: now,
                next_eligible_at: now.saturating_add(delay_ms),
            },
        );
        (failures, delay_ms)
    }

    /// 剪除不在活跃集合内的陈旧键（订阅被删后清理，防内存无界增长）。
    pub fn prune(&mut self, active_ids: &std::collections::HashSet<String>) {
        self.state.retain(|id, _| active_ids.contains(id));
    }
}

/// 持久化 epoch 时间戳的「到期」判据：正常前进按 elapsed 比；墙钟回拨到 last 之前则视为到期。
///
/// 这类时间戳必须继续用 epoch（跨进程重启持久化），不能换 `Instant`；但也不能用
/// `saturating_sub` 把回拨折成 0——那会在时钟追上旧值前永久阻止自动更新。
#[must_use]
pub(crate) fn elapsed_or_clock_rollback(now: u64, last: u64, threshold: u64) -> bool {
    last == 0 || now < last || now - last >= threshold
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuePolicy {
    Startup,
    Periodic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Round {
    Scheduled(DuePolicy),
    ProxyReady,
}

#[derive(Clone, Copy)]
enum RefreshScope<'a> {
    Scheduled(DuePolicy),
    ProxyReady(&'a HashMap<String, DuePolicy>),
}

/// 到期选择结果。
#[derive(Debug, Default, PartialEq, Eq)]
struct DueSelection {
    /// 本轮应更新的订阅 id（声明序）。
    due_ids: Vec<String>,
    /// 每项保留进入等待时的到期策略。
    pending_proxy_catchup: HashMap<String, DuePolicy>,
}

pub(crate) fn configured_update_interval_hours(config: &Value) -> u64 {
    config["subscriptionUpdateIntervalHours"]
        .as_u64()
        .unwrap_or(DEFAULT_INTERVAL_HOURS)
}

/// None disables automatic updates. Zero permits only the startup catch-up.
pub(crate) fn automatic_update_interval_hours(config: &Value) -> Option<u64> {
    (config["autoUpdateSubscriptionOnStart"].as_bool() == Some(true))
        .then(|| configured_update_interval_hours(config))
}

/// 纯决策：从 config + now + 退避状态选出本轮到期订阅。上游 `runDueUpdates` 阶段 1 的选择逻辑。
///
/// - 总开关 `autoUpdateSubscriptionOnStart` 未开 → 空。
/// - `subscriptionUpdateIntervalHours == 0`（UI「仅手动」）→ **周期巡检路径一律空**（见下）。
/// - per-sub `autoUpdate` 关 → 跳过。
/// - 陈旧判断：启动补更守 10min 地板，周期巡检遵循配置间隔。
/// - 退避未到 → 跳过。
/// - 代理就绪只续办此前到期、等待代理且当前仍需经代理的订阅。
#[must_use]
fn select_due(
    config: &Value,
    now_ms: u64,
    backoff: &BackoffTracker,
    proxy_running: bool,
    scope: RefreshScope<'_>,
) -> DueSelection {
    let mut out = DueSelection::default();
    let Some(interval_hours) = automatic_update_interval_hours(config) else {
        return out;
    };
    if interval_hours == 0 && matches!(scope, RefreshScope::Scheduled(DuePolicy::Periodic)) {
        return out;
    }
    let interval_ms = interval_hours * 3_600_000;
    let policy = config
        .get("subscriptionProxyPolicy")
        .and_then(Value::as_str);
    let Some(subs) = config.get("subscriptions").and_then(Value::as_array) else {
        return out;
    };

    for sub in subs {
        if sub.get("autoUpdate").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(id) = sub.get("id").and_then(Value::as_str) else {
            continue;
        };
        let due_policy = match scope {
            RefreshScope::Scheduled(policy) => policy,
            RefreshScope::ProxyReady(pending) => match pending.get(id) {
                Some(policy) => *policy,
                None => continue,
            },
        };
        let threshold = match due_policy {
            DuePolicy::Startup => STARTUP_MIN_GAP_MS,
            DuePolicy::Periodic if interval_ms == 0 => continue,
            DuePolicy::Periodic => interval_ms,
        };
        let last = sub
            .get("lastUpdated")
            .and_then(Value::as_str)
            .and_then(rfc3339_to_epoch_ms)
            .unwrap_or(0);
        let stale = elapsed_or_clock_rollback(now_ms, last, threshold);
        if !stale {
            continue;
        }
        if !backoff.is_eligible(id, now_ms) {
            continue;
        }
        let via_proxy = resolve_subscription_via_proxy(
            policy,
            sub.get("updateViaProxy").and_then(Value::as_bool),
        );
        if matches!(scope, RefreshScope::ProxyReady(_)) && !via_proxy {
            continue;
        }
        if via_proxy && !proxy_running {
            out.pending_proxy_catchup.insert(id.to_string(), due_policy);
            continue;
        }
        out.due_ids.push(id.to_string());
    }
    out
}

/// 解析 `current_iso` 产出的 RFC3339（`YYYY-MM-DDTHH:MM:SS.mmmZ`，UTC）→ epoch 毫秒。
///
/// 只需覆盖本仓 `current_iso`（=`created_at_to_rfc3339`）的输出形态：宽松抽取数字段，缺毫秒/末 `Z` 亦容忍；
/// 无 time 依赖（days_from_civil，Howard Hinnant，与 stats-engine `unix_to_civil` 互逆）。解析失败 → `None`
/// （调用方视作 last=0 → 立即到期，宁可多更一次不漏更）。
#[must_use]
pub fn rfc3339_to_epoch_ms(s: &str) -> Option<u64> {
    // 抽取前 6 个整数段（year month day hour min sec）+ 可选毫秒。
    let mut nums: Vec<u64> = Vec::with_capacity(7);
    let mut cur = String::new();
    let mut millis: u64 = 0;
    let mut seen_dot = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            cur.push(c);
        } else {
            if !cur.is_empty() {
                if seen_dot {
                    // 毫秒段：取前 3 位（截/补）。
                    let ms3: String = cur.chars().take(3).collect();
                    millis = format!("{ms3:0<3}").parse().unwrap_or(0);
                    cur.clear();
                    break;
                }
                nums.push(cur.parse().ok()?);
                cur.clear();
            }
            if c == '.' {
                seen_dot = true;
            }
            if nums.len() >= 6 && !seen_dot {
                break; // 已够 6 段且非毫秒分隔 → 结束
            }
        }
    }
    if !cur.is_empty() && nums.len() < 6 {
        nums.push(cur.parse().ok()?);
    }
    if nums.len() < 6 {
        return None;
    }
    let (year, month, day, hour, min, sec) =
        (nums[0] as i64, nums[1], nums[2], nums[3], nums[4], nums[5]);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    let secs = days * 86_400 + (hour * 3600 + min * 60 + sec) as i64;
    if secs < 0 {
        return None;
    }
    Some((secs as u64) * 1000 + millis)
}

/// civil → 自 1970-01-01 的天数（Howard Hinnant days_from_civil）。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + (i64::from(d) - 1); // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// 当前 epoch 毫秒。`pub(crate)` 是为让 `rule_resource_scheduler` 复用同一时钟入口
/// （两调度器的 `now` 语义必须一致，各写一份必然漂移）。
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 从 config 按 id 取订阅显示名（用于失败日志 + 事件 payload）。缺失 → 空串。
fn sub_name<'a>(config: &'a Value, id: &str) -> &'a str {
    config
        .get("subscriptions")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
        })
        .and_then(|s| s.get("name").and_then(Value::as_str))
        .unwrap_or("")
}

/// 由 `perform_subscription_update` 的返回构造 `EVENT_SUBSCRIPTION_AUTOUPDATE` payload（纯函数，可单测）。
///
/// 成功态透传 added/updated/deleted/unchanged 计数；失败态透传后端真实 `error`（缺省兜底文案）。
/// 渲染端只对 `success:false` 弹 toast（对齐 上游 后台更新只入日志、成功静默的 UX）。
fn build_autoupdate_payload(id: &str, name: &str, result: &Value) -> Value {
    let success = result.get("success").and_then(Value::as_bool) == Some(true);
    if success {
        json!({
            "subscriptionId": id,
            "name": name,
            "success": true,
            "addedServers": result.get("addedServers").and_then(Value::as_u64).unwrap_or(0),
            "updatedServers": result.get("updatedServers").and_then(Value::as_u64).unwrap_or(0),
            "deletedServers": result.get("deletedServers").and_then(Value::as_u64).unwrap_or(0),
            "unchanged": result.get("unchanged").and_then(Value::as_bool).unwrap_or(false),
        })
    } else {
        let mut payload = json!({
            "subscriptionId": id,
            "name": name,
            "success": false,
            "error": result.get("error").and_then(Value::as_str).unwrap_or("订阅更新失败"),
        });
        copy_subscription_error_metadata(result, &mut payload);
        payload
    }
}

/// A superseded refresh belongs to the replacement edit, not scheduler failure/backoff.
fn refresh_completion_status(result: &Value) -> Option<bool> {
    if result.get("superseded").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    Some(result.get("success").and_then(Value::as_bool) == Some(true))
}

fn refresh_transport_failed(result: &Value, completion: Option<bool>) -> bool {
    completion == Some(false)
        && matches!(
            result
                .get("errorKind")
                .and_then(|kind| SubscriptionErrorKind::deserialize(kind).ok()),
            Some(
                SubscriptionErrorKind::Dns
                    | SubscriptionErrorKind::Timeout
                    | SubscriptionErrorKind::Refused
            )
        )
}

fn crossed_network_epoch(before: Option<u64>, after: Option<u64>) -> bool {
    matches!((before, after), (Some(before), Some(after)) if before != after)
}

/// 订阅自动更新调度器（含退避 + 防重入 + 挂起补更）。
pub struct SubscriptionScheduler {
    inner: Arc<Mutex<Inner>>,
}

/// The process holds one scheduler across windows and renderer replacement.
/// The selected host still owns when the established tasks are started.
#[derive(Default)]
pub(crate) struct SubscriptionSchedulerOwner(OnceLock<Arc<SubscriptionScheduler>>);

impl SubscriptionSchedulerOwner {
    pub(crate) fn install(&self) -> &Arc<SubscriptionScheduler> {
        self.0.get_or_init(Arc::default)
    }

    pub(crate) fn start_native(
        runtime: &Arc<AppRuntime>,
        executor: &tokio::runtime::Handle,
        events: Arc<dyn SubscriptionEvents>,
    ) -> Option<SubscriptionSchedulerTask> {
        let scheduler = runtime.subscription_scheduler.install();
        scheduler.start_tasks(Arc::downgrade(runtime), executor.clone(), events)
    }
}

/// One driver for the existing startup, periodic, and recovery rounds.
#[derive(Clone)]
pub(crate) struct SubscriptionSchedulerTask {
    scheduler: Arc<SubscriptionScheduler>,
    runtime: std::sync::Weak<AppRuntime>,
    events: Arc<dyn SubscriptionEvents>,
    executor: tokio::runtime::Handle,
}

impl SubscriptionSchedulerTask {
    /// Use the host's committed Core-ready and network-recovered signals.
    pub(crate) fn proxy_or_network_ready(&self) {
        let task = self.clone();
        self.executor.spawn(async move {
            task.run(Round::ProxyReady).await;
        });
    }

    /// False when the host's runtime has been released and the timer should exit.
    async fn run(&self, round: Round) -> bool {
        let Some(state) = self.runtime.upgrade() else {
            return false;
        };
        self.scheduler
            .run_due_updates(&state, &self.events, round)
            .await;
        true
    }
}

struct Inner {
    backoff: BackoffTracker,
    is_running: bool,
    pending_proxy_catchup: HashMap<String, DuePolicy>,
    scheduled_requested: Option<DuePolicy>,
    // A ready event may arrive before selection records the skipped proxy subscriptions.
    proxy_ready_requested: bool,
    started: bool,
}

impl Inner {
    fn record_selection(&mut self, selection: DueSelection, round: Round) -> Vec<String> {
        let DueSelection {
            due_ids,
            pending_proxy_catchup: pending,
        } = selection;
        match round {
            // Keep due work until completion. Loss of connectivity can defer an
            // in-flight transport failure as well as the rest of a catch-up round.
            Round::ProxyReady => self
                .pending_proxy_catchup
                .retain(|id, _| pending.contains_key(id) || due_ids.contains(id)),
            Round::Scheduled(DuePolicy::Startup) => self.pending_proxy_catchup.extend(pending),
            Round::Scheduled(DuePolicy::Periodic) => {
                // A periodic pass must preserve anything still owed from startup.
                for (id, policy) in pending {
                    self.pending_proxy_catchup.entry(id).or_insert(policy);
                }
            }
        }
        due_ids
    }

    fn queue_round(&mut self, round: Round) {
        match round {
            Round::Scheduled(policy) => {
                // A real startup pass already covers everything a simultaneous tick could select.
                if policy == DuePolicy::Startup || self.scheduled_requested.is_none() {
                    self.scheduled_requested = Some(policy);
                }
            }
            Round::ProxyReady => self.proxy_ready_requested = true,
        }
    }

    fn begin_round(&mut self, requested: Round) -> Option<Round> {
        self.queue_round(requested);
        if self.is_running {
            return None;
        }
        let round = self.take_next_round()?;
        self.is_running = true;
        Some(round)
    }

    fn take_next_round(&mut self) -> Option<Round> {
        self.scheduled_requested
            .take()
            .map(Round::Scheduled)
            .or_else(|| {
                // A wake can precede the selection that establishes pending work.
                (std::mem::take(&mut self.proxy_ready_requested)
                    && !self.pending_proxy_catchup.is_empty())
                .then_some(Round::ProxyReady)
            })
    }
}

fn lock_inner(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for SubscriptionScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl SubscriptionScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                backoff: BackoffTracker::new(BACKOFF_BASE_MS, BACKOFF_MAX_MS),
                is_running: false,
                pending_proxy_catchup: HashMap::new(),
                scheduled_requested: None,
                proxy_ready_requested: false,
                started: false,
            })),
        }
    }

    fn start_tasks(
        self: &Arc<Self>,
        runtime: std::sync::Weak<AppRuntime>,
        executor: tokio::runtime::Handle,
        events: Arc<dyn SubscriptionEvents>,
    ) -> Option<SubscriptionSchedulerTask> {
        {
            let mut inner = lock_inner(&self.inner);
            if inner.started {
                return None;
            }
            inner.started = true;
        }

        let task = SubscriptionSchedulerTask {
            scheduler: self.clone(),
            runtime,
            events,
            executor,
        };
        let startup = task.clone();
        task.executor.spawn(async move {
            tokio::time::sleep(Duration::from_millis(STARTUP_DELAY_MS)).await;
            startup.run(Round::Scheduled(DuePolicy::Startup)).await;
        });

        let periodic = task.clone();
        task.executor.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(TICK_MS));
            interval.tick().await; // startup owns the first check
            loop {
                interval.tick().await;
                if !periodic.run(Round::Scheduled(DuePolicy::Periodic)).await {
                    break;
                }
            }
        });
        Some(task)
    }

    /// 一轮到期更新：防重入 → 选到期 → 逐个调共用核心 → 记退避。
    async fn run_due_updates(
        self: &Arc<Self>,
        state: &AppRuntime,
        events: &Arc<dyn SubscriptionEvents>,
        requested: Round,
    ) {
        // 防重入闸。
        let Some(mut round) = lock_inner(&self.inner).begin_round(requested) else {
            return;
        };
        // 无论中途 return/panic 都要清 is_running（用 guard）。
        let mut guard = RunningGuard {
            inner: self.inner.clone(),
            armed: true,
        };
        'rounds: loop {
            if guard.defer_if_offline(round, || state.proxy().network_offline()) {
                return;
            }
            // 起核及 selector 校正结束后，再用稳定的出口发起订阅补更。
            log::debug!(
                "[订阅自动更新] 进入代理网络稳定门：pending={} round={round:?}",
                state.proxy().network_settle_pending()
            );
            state.proxy().wait_for_network_settled().await;
            // 强制经代理的拉取要本代 selector 已校正；先等校正结束，免得抢先拿锁被拒后进退避。
            state
                .proxy()
                .wait_for_selector_reasserted(SELECTOR_REASSERT_WAIT)
                .await;
            log::debug!("[订阅自动更新] 代理网络稳定门已放行");
            let config = match state.config().load_full() {
                Ok(c) => c,
                Err(_) => {
                    // The next existing trigger can consume the wake after a successful read.
                    if round == Round::ProxyReady {
                        lock_inner(&self.inner).proxy_ready_requested = true;
                    }
                    return;
                }
            };
            let proxy_running = state.proxy().status().running;
            let now = now_ms();

            // 选到期 + 剪退避（读退避在锁内，尽量短持）。
            let (due_ids, waiting_for_proxy) = {
                let mut inner = lock_inner(&self.inner);
                let active: std::collections::HashSet<String> = config
                    .get("subscriptions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                inner.backoff.prune(&active);
                inner
                    .pending_proxy_catchup
                    .retain(|id, _| active.contains(id));
                let scope = match round {
                    Round::Scheduled(policy) => RefreshScope::Scheduled(policy),
                    Round::ProxyReady => RefreshScope::ProxyReady(&inner.pending_proxy_catchup),
                };
                let selection = select_due(&config, now, &inner.backoff, proxy_running, scope);
                let due_ids = inner.record_selection(selection, round);
                (due_ids, !inner.pending_proxy_catchup.is_empty())
            };
            log::debug!(
                "[订阅自动更新] 到期选择完成：due={} pendingProxyCatchup={waiting_for_proxy}",
                due_ids.len()
            );

            // 逐个更新（不持调度器锁跨 await）。
            for id in due_ids {
                if guard.defer_if_network_offline(round, state).await {
                    return;
                }
                let request_epoch = state.proxy().network_epoch();
                let result = perform_subscription_update(events.clone(), state, &id, false).await;
                let completion = refresh_completion_status(&result);
                if refresh_transport_failed(&result, completion) {
                    // Progress already settled. Keep the catch-up debt and skip the
                    // scheduler's failure event and backoff when the path changed.
                    if guard.defer_if_network_offline(round, state).await {
                        return;
                    }
                    if crossed_network_epoch(request_epoch, state.proxy().network_epoch()) {
                        // Recovery can arrive before the old transport fails. Keep
                        // the runner and its queued wake while reselecting due work.
                        continue 'rounds;
                    }
                }
                lock_inner(&self.inner).pending_proxy_catchup.remove(&id);
                let Some(ok) = completion else {
                    continue; // no stale toast, no failure backoff for the replacement URL
                };
                // 失败落日志（对齐 上游 SubScheduler logManager.addLog('warn', ...)：后台失败的用户可见面 =
                // 日志）+ 发事件让渲染端弹 toast（补 上游 无、Polaris 原本静默的缺口——退避已限频，不刷屏）。
                let name = sub_name(&config, &id).to_string();
                if !ok {
                    let err = result
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("订阅更新失败");
                    log::warn!("[订阅自动更新] 订阅「{name}」更新失败: {err}");
                }
                events.automatic_update(build_autoupdate_payload(&id, &name, &result));
                let mut inner = lock_inner(&self.inner);
                if ok {
                    inner.backoff.record_success(&id);
                } else {
                    inner.backoff.record_failure(&id, now_ms());
                }
            }
            let Some(next) = guard.next_round() else {
                break;
            };
            round = next;
        }
    }
}

/// 清 is_running 的 RAII 守卫（中途 return/panic 均复位）。
struct RunningGuard {
    inner: Arc<Mutex<Inner>>,
    armed: bool,
}

impl RunningGuard {
    async fn defer_if_network_offline(&mut self, round: Round, state: &AppRuntime) -> bool {
        #[cfg(target_os = "android")]
        let device_offline = crate::runtime::proxy::android_bridge::device_network_offline().await;
        #[cfg(target_os = "ios")]
        let device_offline = polaris_ios_services::device_conditions()
            .await
            .is_ok_and(|conditions| conditions.network_offline);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let device_offline = false;

        self.defer_if_offline(round, || device_offline || state.proxy().network_offline())
    }

    fn defer_if_offline(&mut self, round: Round, network_offline: impl FnOnce() -> bool) -> bool {
        let mut inner = lock_inner(&self.inner);
        if !network_offline() {
            return false;
        }
        // Observe and release under the admission lock: a concurrent recovery will either
        // be visible above or find the requeued round after we release the runner.
        inner.queue_round(round);
        inner.is_running = false;
        self.armed = false;
        true
    }

    fn next_round(&mut self) -> Option<Round> {
        let mut inner = lock_inner(&self.inner);
        let next = inner.take_next_round();
        if next.is_none() {
            // Releasing ownership and deciding there is no wake to drain are one atomic step.
            // Disarm Drop before another trigger can acquire the gate.
            inner.is_running = false;
            self.armed = false;
        }
        next
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if self.armed {
            lock_inner(&self.inner).is_running = false;
        }
    }
}

#[cfg(test)]
mod tests;
