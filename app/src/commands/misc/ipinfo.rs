use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::runtime::http::{app_user_agent, HttpRuntime, SystemDnsLookup};
use crate::runtime::proxy::runtime_config::ExitIpHttpRoute;
#[cfg(mobile)]
use crate::runtime::proxy::runtime_config::RuntimeExitIpRoute;
use crate::runtime::proxy::{LocalHttpProxy, ProxyRuntime, ProxyStatus};
use crate::runtime::AppRuntime;
use polaris_config_engine::user_config::dns_constants::is_sentinel_selection;
#[cfg(test)]
use polaris_config_engine::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};
use polaris_net_stack::safe_redirect::{
    safe_redirect_fetch, FetchInit, HttpClient, SafeFetchRejectReason, SafeRedirectFetchOptions,
};
#[cfg(mobile)]
use polaris_singbox_grpc::ExitIpProbeError;

use crate::commands::manual_network::{GuardedHttp, ManualBindingGuard, ManualCheckFailure};
use crate::commands::speedtest::spawn_runtime_warm_rtt_probe;
use crate::commands::speedtest::WarmRttRequest;

const IPINFO_TIMEOUT_MS: u64 = 8_000;
/// trace 响应体上限（cdn-cgi/trace 仅数百字节，64 KiB 足够且防滥用）。
const IPINFO_MAX_BODY: usize = 64 * 1024;

// ── 探测重试预算（1:1 移植 上游 `IpInfoService.ts:15-47`）──
//
// 为什么必须有：正常刷新由事件驱动，一次失败会先落一帧
// `{direct:null, proxy:null, error}` 落地 —— 状态栏 IP 与旗面双双空、`proxy_probed=false`
// 连伴测都不 fire ⇒ 延迟格也空。不可达终态虽会接上低频自愈复查，但首轮至少等待
// [`IPINFO_UNREACHABLE_RETRY_INITIAL_MS`]；单腿内的定额重试仍是吸收起核 +4s 时 DNS 接管 / FakeIP
// 瞬态抖动、避免用户先看到失败的第一道门。
//
// ⚠️ 重试**不是**轮询：它收在单次探测腿内、有硬预算封顶，腿结束即止。§12.4 禁的是周期轮询。

/// 单条探测腿的总预算（ms）—— 上游 `TOTAL_PROBE_BUDGET_MS`。
///
/// 上游 在 JS 里靠「循环内逐次查 deadline + 一个赛跑的 `setTimeout`」两道保险，因为 JS 的 promise
/// **不可取消**；Rust 的 [`tokio::time::timeout`] 直接取消整个 future，故这里只留外层一道 ——
/// 行为等价（到点即返回失败），少一半代码。
const IPINFO_PROBE_BUDGET_MS: u64 = 10_000;

/// direct 腿重试 —— 上游 `DIRECT_MAX_PROBE_ATTEMPTS` / `DIRECT_RETRY_DELAY_MS`。
const IPINFO_DIRECT_ATTEMPTS: u32 = 3;
const IPINFO_DIRECT_RETRY_MS: u64 = 1_000;

/// proxy 腿常规重试（停核 / 手点检测 / 启动首探）—— 上游 `MAX_PROBE_ATTEMPTS` / `RETRY_DELAY_MS`。
const IPINFO_PROXY_ATTEMPTS: u32 = 2;
const IPINFO_PROXY_RETRY_MS: u64 = 1_000;

/// proxy 腿**接通后**重试（起核 / 热切，即走选路收敛延迟的那些腿）——
/// 上游 `POST_CONNECT_MAX_PROBE_ATTEMPTS` / `POST_CONNECT_RETRY_DELAY_MS`。
///
/// 间隔比常规腿宽 4 倍：这条腿跑在隧道热身窗口里，失败是「还没好」而非「坏了」，密集重试只是空转。
const IPINFO_PROXY_POST_CONNECT_ATTEMPTS: u32 = 4;
const IPINFO_PROXY_POST_CONNECT_RETRY_MS: u64 = 4_000;
/// 事件驱动重探的**选路收敛等待**（对齐 上游 `whenSelectorSettled(4000)`）：核就绪 / 热切完成那一刻
/// selector 的 PUT 才刚落，出口隧道未必已能跑流量 —— 立刻探会打到旧出口或直接失败。停核腿无此问题
/// （出口已确定性消失），故用 0。
pub const IPINFO_SETTLE_DELAY_MS: u64 = 4_000;
#[cfg(any(mobile, test))]
const FIRST_PROXY_LOCAL_CLAIM_ATTEMPTS: usize = 3;
#[cfg(any(mobile, test))]
const FIRST_PROXY_LOCAL_CLAIM_INTERVAL: Duration = Duration::from_millis(75);

/// 出口明确不可达后的按需自愈退避。只在失败终态存续期间运行；任意更新事件都会通过排程线取消旧腿。
const IPINFO_UNREACHABLE_RETRY_INITIAL_MS: u64 = 15_000;
const IPINFO_UNREACHABLE_RETRY_MAX_MS: u64 = 60_000;

// Keep QA timings in Debug builds without requiring the user to change the log level.
macro_rules! ipinfo_stage {
    ($($arg:tt)*) => {{
        #[cfg(debug_assertions)]
        log::info!(target: "polaris::exit_ip_stage", $($arg)*);
    }};
}

/// 缓存、可见快照和排程票据共用一把锁。序列宣告与结果落地也在此锁内，避免
/// “旧腿过闸 → 新 pending 落地 → 旧腿覆写”的 check-then-act 窗口。
static IPINFO_STATE: OnceLock<Mutex<IpinfoState>> = OnceLock::new();

struct IpinfoState {
    /// Most recent terminal result for TTL reads. A live partial only updates the visible frame.
    cache: Option<Value>,
    /// 最近一次权威发布帧。事件、peek 与手动响应复用其中的 revision。
    visible: Value,
    /// The Core generation of the visible proxy leg, assigned at commit by
    /// the same route proof as the result. Direct and pending frames clear it.
    visible_proxy_generation: Option<u64>,
    #[cfg(target_os = "android")]
    visible_direct_generation: Option<u64>,
    revision: u64,
    /// 延迟排程的归属。手动探测不取消它；更新的起停/热切事件会替换它。
    pending_seq: Option<u64>,
    /// Latest route-driven schedule or blocked verdict. A manual request does not revoke it.
    automatic_revocation: watch::Sender<u64>,
}

impl Default for IpinfoState {
    fn default() -> Self {
        Self {
            cache: None,
            visible: empty_ipinfo_snapshot(),
            visible_proxy_generation: None,
            #[cfg(target_os = "android")]
            visible_direct_generation: None,
            revision: 0,
            pending_seq: None,
            automatic_revocation: watch::channel(0).0,
        }
    }
}

impl IpinfoState {
    fn publish(&mut self, mut snapshot: Value, cache: bool) -> Value {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("ipinfo revision exhausted");
        snapshot["revision"] = json!(self.revision);
        if cache {
            // 自动复查成功会覆盖当前帧。只在失败原因改变时保留一条脱敏记录。
            if let Some(summary) = snapshot["exitProbe"].as_str() {
                if (snapshot.get("error").is_some()
                    || snapshot["proxyReachability"] == "unreachable")
                    && self.visible["exitProbe"] != summary
                {
                    log::info!("exit probe: {summary}");
                }
            }
            self.cache = Some(snapshot.clone());
        }
        self.visible = snapshot.clone();
        self.visible_proxy_generation = None;
        #[cfg(target_os = "android")]
        {
            self.visible_direct_generation = None;
        }
        snapshot
    }

    fn publish_bound_exit(
        &mut self,
        snapshot: Value,
        cache: bool,
        generation: Option<u64>,
    ) -> Value {
        let result = self.publish(snapshot, cache);
        self.visible_proxy_generation = generation.filter(|_| !result["proxy"].is_null());
        #[cfg(target_os = "android")]
        {
            self.visible_direct_generation = generation.filter(|_| !result["direct"].is_null());
        }
        result
    }
}

fn ipinfo_state() -> &'static Mutex<IpinfoState> {
    IPINFO_STATE.get_or_init(|| Mutex::new(IpinfoState::default()))
}

/// 出口 IP 探测的**世代线**：每条会落地的探测腿开工前领一个世代号，落地前再比对。世代已变 ⇒ 后面有
/// 更新的腿，本腿结果已过期，直接退场。「后来者胜」正是这里要的语义。
///
/// **手点「网络检测」腿（[`run_runtime_bound_ipinfo`]）与事件驱动排程腿（[`schedule_native_ipinfo_refresh`]）共用这一条线**
/// ——两条线各管各的等于没管：用户在起核 4s 收敛窗口内点一下检测，就会有两条探测并行，谁先落地纯看
/// 网络抖动，后落地的可能反而是先发起的那条。
static IPINFO_REFRESH_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 领一个新世代，作废所有在飞的旧腿。每条会写缓存 / 广播的探测腿都必须**在开探那一刻**领一次
/// （不是在排程那一刻 —— 理由见 [`schedule_native_ipinfo_refresh`] 的「按开探顺序发号」一节）。
#[cfg(test)]
fn next_ipinfo_epoch() -> u64 {
    let _state = ipinfo_state().lock().unwrap();
    IPINFO_REFRESH_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// 出口 IP 探测的**排程线**：每次「出口世界要变了」的事件（起核 / 停核 / 热切 / TS 就绪 / 启动腿 /
/// 用户手点检测）宣告一次，**在事件那一刻**自增，与 [`IPINFO_REFRESH_EPOCH`] 的开探时刻正交。
///
/// # 为什么一个计数器不够（🔴 2026-07-21 第三轮复审）
///
/// 世代号回答的是「**谁的世界快照最新**」——故必须在**开探**那一刻领（在排程时领会让 4s 收敛窗口内
/// 的手点腿把收敛腿静默作废，见 [`schedule_native_ipinfo_refresh`] 的 🟠 一节）。但这样一来，「**谁最新**」
/// 这件事在「已排程、尚未开探」的整个收敛窗口里**无人记录**：
///
/// - t=0 热切到 B → L1 置在飞 + 广播置空，睡到 t=4；
/// - t=4.0 L1 醒 → 领世代 1 → 读 status/config（selected=B）→ 开探（走 B 的隧道）；
/// - t=4.1 热切到 C → L2 排程，睡到 t=8.1（**它要到 t=8.1 才领世代 2**）；
/// - t=5.0 L1 探完落地：`IPINFO_REFRESH_EPOCH` 仍是 1 = 自己的号 ⇒ **过闸** ⇒ 广播 B 的出口
///   （用户已在 C），并把 **B 的隧道之外量到的 warm RTT 记进 B 的延迟徽标**。
///
/// 显示错误 4s 后自愈，**延迟徽标的错误却是持久的**（`latencyMap[B]` 保留错值直到下次测 B），而这
/// 正是 [`crate::commands::speedtest::spawn_runtime_warm_rtt_probe`] 那道复查存在的全部理由。
///
/// # 两条判据的分工（缺任一条都只对一半）
///
/// | 判据 | 宣告时刻 | 回答 |
/// |---|---|---|
/// | [`IPINFO_REFRESH_EPOCH`] | **开探**（sleep 之后） | 两条已开探的腿，谁的世界快照新 |
/// | `IPINFO_SCHEDULE_SEQ` | **排程 / 事件**（sleep 之前） | 我开探之后，有没有更新的事件宣告过 |
///
/// 腿在**开探那一刻**快照当前值（不是自己自增的那个值 —— 它读 status/config 也在这一刻，两者必须
/// 同一时点），落地时比对「快照 == 当前」：不等 ⇒ 我开探后世界又变了 ⇒ 退场。
static IPINFO_SCHEDULE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 宣告一次「出口世界要变了」（排程 / 手点那一刻调，**不是**开探那一刻）。返回值无消费方：腿要的是
/// 开探时刻的 [`current_ipinfo_schedule_seq`] 快照，不是自己自增出来的号。
#[cfg(test)]
fn next_ipinfo_schedule_seq() -> u64 {
    let _state = ipinfo_state().lock().unwrap();
    IPINFO_SCHEDULE_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

/// 已持有状态锁时宣告排程；与后续 pending/terminal 提交构成单个临界区。
fn declare_schedule_locked() -> u64 {
    IPINFO_SCHEDULE_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

fn begin_manual_probe() -> (u64, u64) {
    let _state = ipinfo_state().lock().unwrap();
    let seq = declare_schedule_locked();
    let epoch = IPINFO_REFRESH_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    (epoch, seq)
}

/// 返回本次排程的票据和已落地、待广播的占位/停核帧。
fn declare_scheduled_refresh(delay_ms: u64) -> (u64, Value) {
    let mut state = ipinfo_state().lock().unwrap();
    let seq = declare_schedule_locked();
    let snapshot = if delay_ms > 0 {
        state.pending_seq = Some(seq);
        // 整帧替换须带上可见帧的起核前 DoH 结论，否则出口刷新窗口内横幅闪隐。
        let mut pending = pending_ipinfo_snapshot();
        if let Some(notice) = state.visible.get("dohBlocked") {
            pending["dohBlocked"] = notice.clone();
        }
        state.publish(pending, false)
    } else {
        state.pending_seq = None;
        let mut stopped = state.cache.clone().unwrap_or_else(empty_ipinfo_snapshot);
        stopped["proxy"] = Value::Null;
        stopped["proxyReachability"] = json!("unknown");
        stopped["updatedAt"] = json!(u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX));
        if let Some(obj) = stopped.as_object_mut() {
            obj.remove("loading");
            obj.remove("error");
            obj.remove("proxyBlocked");
            obj.remove("dohBlocked");
            obj.remove("exitProbe");
        }
        state.publish(stopped, true)
    };
    state.automatic_revocation.send_replace(seq);
    (seq, snapshot)
}

/// Cancel the sleep, requests and retry budget of a superseded background owner.
/// The epoch and sequence checks still guard publication when a future completes
/// concurrently with invalidation.
async fn run_automatic_ipinfo_probe(ticket: u64, task: impl std::future::Future<Output = ()>) {
    let mut revocation = ipinfo_state()
        .lock()
        .unwrap()
        .automatic_revocation
        .subscribe();
    tokio::select! {
        biased;
        _ = revocation.wait_for(|seq| *seq > ticket) => {
            ipinfo_stage!("stage=superseded ticket={ticket}");
        }
        () = task => {}
    }
}

/// 旧排程醒来时不得抢新起停事件的 pending；手动检测不替换排程票据，
/// 故窗口内的手点不会取消自动的长热身腿。
fn begin_scheduled_probe(ticket: u64, delayed: bool) -> Option<(u64, u64)> {
    let state = ipinfo_state().lock().unwrap();
    if delayed {
        if state.pending_seq != Some(ticket) {
            return None;
        }
    } else if IPINFO_SCHEDULE_SEQ.load(Ordering::SeqCst) != ticket {
        return None;
    }
    let epoch = IPINFO_REFRESH_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    let seq = IPINFO_SCHEDULE_SEQ.load(Ordering::SeqCst);
    Some((epoch, seq))
}

fn finish_scheduled_probe(ticket: u64, rejected_partial: Option<u64>) -> Option<Value> {
    let mut state = ipinfo_state().lock().unwrap();
    if state.pending_seq == Some(ticket) {
        state.pending_seq = None;
        if state.visible.get("loading") == Some(&json!(true)) {
            // Every newer route event replaces this frame under the same lock.
            // A manual probe only advances the publication fence and cannot have
            // produced a loading frame. Keep this ticket's committed proxy result
            // when the old automatic direct leg loses its right to publish.
            if proxy_ip(&state.visible).is_some()
                && snapshot_has_proxy_reachability(&state.visible, "reachable")
                && state.visible["revision"].as_u64() != rejected_partial
            {
                let mut terminal = state.visible.clone();
                terminal["loading"] = json!(false);
                let generation = state.visible_proxy_generation;
                return Some(state.publish_bound_exit(terminal, true, generation));
            }
            let mut empty = empty_ipinfo_snapshot();
            empty["updatedAt"] = json!(u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX));
            if let Some(notice) = state.visible.get("dohBlocked") {
                empty["dohBlocked"] = notice.clone();
            }
            return Some(state.publish(empty, true));
        }
    }
    None
}

/// 开探那一刻的排程线快照（与领世代、读 status/config 同一时点取）。
pub(super) fn current_ipinfo_schedule_seq() -> u64 {
    IPINFO_SCHEDULE_SEQ.load(Ordering::SeqCst)
}

/// 自愈腿的排程认领与世代领取必须同锁：若隔开，一条更新的手点/起停腿可在
/// 两者之间领号，而旧自愈腿随后反推 epoch，使两条合法结果都失效。
fn claim_unreachable_retry_probe(expected: u64) -> Option<(u64, u64)> {
    let _state = ipinfo_state().lock().unwrap();
    let seq = claim_schedule_seq(&IPINFO_SCHEDULE_SEQ, expected)?;
    let epoch = IPINFO_REFRESH_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    Some((epoch, seq))
}

fn claim_schedule_seq(counter: &AtomicU64, expected: u64) -> Option<u64> {
    let claimed = expected.wrapping_add(1);
    counter
        .compare_exchange(expected, claimed, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| claimed)
}

fn next_unreachable_retry_delay_ms(current: u64) -> u64 {
    current
        .saturating_mul(2)
        .min(IPINFO_UNREACHABLE_RETRY_MAX_MS)
}

/// 本腿的「世界」是否仍是当前的：世代未被更新的腿超越 **且** 开探之后无更新事件宣告。
///
/// [`commit_ipinfo_snapshot_bound`] 与**探测腿的下游异步**（当前唯一消费方是出口伴测
/// [`crate::commands::speedtest::spawn_runtime_warm_rtt_probe`]：它在探测落地后才 fire，测量期间可能又换了
/// 节点，不复查就会把新节点的 RTT 记到旧节点 id 上）共用这一条判据 —— 两处各写一半必然漂移，而
/// 漂移出来的那一半正是本模块两轮复审各挨了一次的洞。
pub(crate) fn ipinfo_probe_is_current(epoch: u64, seq: u64) -> bool {
    IPINFO_REFRESH_EPOCH.load(Ordering::SeqCst) == epoch
        && IPINFO_SCHEDULE_SEQ.load(Ordering::SeqCst) == seq
}

/// 延迟排程的 pending 是独立于 TTL 缓存的可见帧。它在排程时原样写入
/// [`IpinfoState::visible`]，而非在 peek 时临时生成；新事件的 revision 因此总是更大。
/// 旧排程以 `pending_seq` 验票，不能在新停核或热切后抢先开探。
/// 落地一次探测结果：[`ipinfo_probe_is_current`] 两条判据同时成立 ⇒ 写缓存、回 `true`（调用方随即
/// 广播 + 伴测）；被更新的腿超越、或开探后又有更新事件宣告 ⇒ 什么都不做、回 `false`。
///
/// 不改延迟排程票据：它只由对应排程收尾或更新的出口事件替换，手点腿完成后自动长热身仍可运行。
///
/// # 为什么闸必须在**探测之后**再查一次
///
/// [`build_ipinfo_snapshot`] 最长跑 `IPINFO_PROBE_BUDGET_MS × 2 = 20s`（direct 和 proxy 各自封顶），
/// 而排程间隔只有 [`IPINFO_SETTLE_DELAY_MS`] = 4s ——
/// **探测窗口远大于排程间隔**（移植重试后差距进一步拉大），先发起的慢腿完全可能在后
/// 发起的快腿之后落地。只在探测**前**查闸挡不住这段窗口，旧腿会同时污染可见快照与广播。
///
/// 三个真实序列（本函数即这三条的共同闸；时刻均为**开探**时刻 = 领号时刻）：
/// - **冷启动**：startup 腿 t=3s 领号开探（此刻核未起，只有 direct），autoconnect 同期起核、其 4s 腿
///   t≈6.5s 领号开探并发布代理出口；startup 腿慢探 t≈11s 落地，把它盖成 `proxy=null` ⇒ 状态栏回退
///   `—`、旗面消失。号按开探顺序发 ⇒ startup(3s) < ready(6.5s)，本闸认得出谁旧。
/// - **停核→1.5s 后起核**：停核腿零延迟、t=0 就领号开探；起核腿 t≈5.5s 才领号（1.5 + 4s 收敛）。
///   停核腿探得慢、后落地，其 `proxy=null` 会覆盖起核腿已发布的新出口。
/// - **连点热切 B→C**：B 腿 t=4s 开探（慢），C 腿 t=9s 开探（快）先发布，B 腿后到 ⇒ 状态栏
///   长期显示 B 的出口 IP 与旗面。
///
/// 🔴 第四条序列**世代号一条也认不出**（第三轮复审）：两次热切间隔 >4s 时，L1 已开探（领了号）而
/// L2 还在睡（尚未领号）—— L1 落地那一刻世代仍是它自己的，过闸。挡它的是 [`IPINFO_SCHEDULE_SEQ`]
/// 那一半判据（L1 开探时快照 seq=1，L2 一排程即 seq=2 ⇒ 不等 ⇒ 退场），详见该 static 的文档。
///
/// 世代/排程检查和帧提交在同一把锁内；所有序列变更也取得此锁。
/// 因此旧腿即使在新 pending 之后结束，也不能领一个更新的 revision。
#[cfg(test)]
fn commit_ipinfo_snapshot(epoch: u64, seq: u64, snap: &Value) -> Option<Value> {
    commit_ipinfo_snapshot_bound(epoch, seq, snap, None)
}

fn commit_ipinfo_snapshot_bound(
    epoch: u64,
    seq: u64,
    snap: &Value,
    generation: Option<u64>,
) -> Option<Value> {
    let mut state = ipinfo_state().lock().unwrap();
    if !ipinfo_probe_is_current(epoch, seq) {
        return None;
    }
    let complete = snap.get("loading").and_then(Value::as_bool) != Some(true);
    Some(state.publish_bound_exit(snap.clone(), complete, generation))
}

struct ManualIpinfoBinding<'a, G> {
    main: &'a G,
    epoch: u64,
    seq: u64,
}

#[async_trait::async_trait]
impl<G: ManualBindingGuard> ManualBindingGuard for ManualIpinfoBinding<'_, G> {
    fn main_generation(&self) -> Option<u64> {
        self.main.main_generation()
    }
    fn is_observed_session(&self) -> bool {
        self.main.is_observed_session()
    }
    fn check(&self) -> Result<(), ManualCheckFailure> {
        self.main.check()?;
        self.check_local()
    }
    fn check_local(&self) -> Result<(), ManualCheckFailure> {
        if !ipinfo_probe_is_current(self.epoch, self.seq) {
            return Err(ManualCheckFailure::new("superseded"));
        }
        Ok(())
    }
    fn commit<T>(
        &self,
        commit: impl FnOnce() -> Result<T, ManualCheckFailure>,
    ) -> Result<T, ManualCheckFailure> {
        self.main.commit(commit)
    }
    async fn validate(&self) -> Result<(), ManualCheckFailure> {
        self.main.validate().await?;
        self.check()
    }
}

fn commit_bound_ipinfo<G: ManualBindingGuard>(
    guard: &G,
    snapshot: &Value,
    publish: impl FnOnce(&Value),
) -> Result<Value, ManualCheckFailure> {
    let result = guard.commit(|| {
        let mut state = ipinfo_state().lock().unwrap();
        // Main/config/cancel were checked under producer locks. Only local epoch/seq here.
        guard.check_local()?;
        Ok(state.publish_bound_exit(snapshot.clone(), true, guard.main_generation()))
    })?;
    publish(&result);
    Ok(result)
}

/// Original retry budgets and explicit direct/proxy fields; only the proxy transport can fill proxy.
/// Injecting the two fetch closures makes this actual production round testable without DNS/network.
async fn bound_ipinfo_round<G, D, DFut, P, PFut>(
    guard: &G,
    direct: D,
    proxy: P,
) -> Result<Value, ManualCheckFailure>
where
    G: ManualBindingGuard,
    D: FnMut() -> DFut,
    DFut: std::future::Future<Output = ProbeResult>,
    P: FnMut() -> PFut,
    PFut: std::future::Future<Output = ProbeResult>,
{
    guard.check()?;
    let direct =
        with_ipinfo_retry(direct, IPINFO_DIRECT_ATTEMPTS, IPINFO_DIRECT_RETRY_MS, None).await;
    guard.check()?;
    let proxy = with_ipinfo_retry(proxy, IPINFO_PROXY_ATTEMPTS, IPINFO_PROXY_RETRY_MS, None).await;
    guard.check()?;
    let proxy_failed = proxy.is_err();
    let direct_failed = direct.is_err();
    let mut snapshot = probe_snapshot(Some(direct), proxy);
    snapshot["proxyReachability"] = json!(if proxy_failed {
        "unreachable"
    } else {
        "reachable"
    });
    if direct_failed || proxy_failed {
        snapshot["error"] = json!("ipInfoFailed");
    }
    Ok(snapshot)
}

/// Explicit manual consumer bound to the admitted exit.
pub(in crate::commands) async fn run_runtime_bound_ipinfo<G: ManualBindingGuard>(
    direct: &HttpRuntime,
    local_proxy: &LocalHttpProxy,
    main: &G,
    proxy: &ProxyRuntime,
    publish: impl FnOnce(&Value) + Send,
) -> Result<Value, ManualCheckFailure> {
    main.check()?;
    run_claimed_ipinfo_for_host(
        direct,
        local_proxy,
        main,
        begin_manual_probe(),
        || proxy.doh_blocked_notice(),
        publish,
    )
    .await
}

#[cfg(target_os = "android")]
pub(in crate::commands) async fn run_android_direct_ipinfo<G: ManualBindingGuard>(
    direct: &HttpRuntime,
    main: &G,
    publish: impl FnOnce(&Value) + Send,
) -> Result<Value, ManualCheckFailure> {
    let (epoch, seq) = begin_manual_probe();
    let guard = ManualIpinfoBinding { main, epoch, seq };
    guard.check()?;
    let client = GuardedHttp {
        http: direct,
        guard: main,
    };
    let result = with_ipinfo_retry(
        || async {
            guard.check().map_err(|_| ProbeFailure::NotReady)?;
            fetch_ipip_ipinfo(&client).await
        },
        IPINFO_DIRECT_ATTEMPTS,
        IPINFO_DIRECT_RETRY_MS,
        None,
    )
    .await;
    let failed = result.is_err();
    let mut snapshot = probe_snapshot(Some(result), Ok(Value::Null));
    snapshot["proxyReachability"] = json!("unknown");
    if failed {
        snapshot["error"] = json!("ipInfoFailed");
    }
    guard.validate().await?;
    let published = commit_bound_ipinfo(&guard, &snapshot, publish)?;
    if failed {
        Err(ManualCheckFailure::new("ipInfoFailed"))
    } else {
        Ok(published)
    }
}

async fn run_claimed_ipinfo_for_host<G: ManualBindingGuard>(
    direct: &HttpRuntime,
    local_proxy: &LocalHttpProxy,
    main: &G,
    (epoch, seq): (u64, u64),
    doh_blocked: impl FnOnce() -> Option<&'static str>,
    publish: impl FnOnce(&Value),
) -> Result<Value, ManualCheckFailure> {
    let guard = ManualIpinfoBinding { main, epoch, seq };
    guard.check()?;
    let proxy = HttpRuntime::via_local_proxy(local_proxy.port, local_proxy.auth.as_ref())
        .map_err(|_| ManualCheckFailure::new("ipInfoFailed"))?;
    let direct = GuardedHttp {
        http: direct,
        guard: &guard,
    };
    let proxy = GuardedHttp {
        http: &proxy,
        guard: &guard,
    };
    let mut snapshot = bound_ipinfo_round(
        &guard,
        || fetch_ipip_ipinfo(&direct),
        || fetch_trace_ipinfo(&proxy),
    )
    .await?;
    // 手点检测整帧替换缓存，须带上同一份起核前 DoH 结论，否则横幅会被手点抹掉。
    if let Some(notice) = doh_blocked() {
        snapshot["dohBlocked"] = json!(notice);
    }
    if let Some(epoch) = main.measurement_epoch() {
        snapshot["iosMeasurementEpoch"] = json!(epoch);
    }
    guard.validate().await?;
    // Background IP probes keep their existing warm RTT path. This explicit action has only IP/unlock.
    commit_bound_ipinfo(&guard, &snapshot, publish)
}

#[cfg(target_os = "ios")]
#[derive(Clone)]
pub(in crate::commands) struct ObservedIosRead {
    pub(in crate::commands) proxy: std::sync::Arc<crate::runtime::proxy::ProxyRuntime>,
    pub(in crate::commands) proof: std::sync::Arc<crate::runtime::proxy::ColdIosMeasurement>,
}

#[cfg(target_os = "ios")]
#[async_trait::async_trait]
impl ManualBindingGuard for ObservedIosRead {
    fn main_generation(&self) -> Option<u64> {
        // Read inside the measurement proof's commit fence.
        Some(self.proxy.core_generation())
    }

    fn measurement_epoch(&self) -> Option<&str> {
        Some(self.proof.epoch())
    }

    fn check(&self) -> Result<(), ManualCheckFailure> {
        self.proof
            .is_current(&self.proxy)
            .then_some(())
            .ok_or_else(|| ManualCheckFailure::new("superseded"))
    }

    fn commit<T>(
        &self,
        commit: impl FnOnce() -> Result<T, ManualCheckFailure>,
    ) -> Result<T, ManualCheckFailure> {
        self.proof
            .with_current(&self.proxy, commit)
            .ok_or_else(|| ManualCheckFailure::new("superseded"))?
    }

    async fn validate(&self) -> Result<(), ManualCheckFailure> {
        self.check()?;
        self.proxy.recheck_ios_measurement(&self.proof).await?;
        self.check()
    }
}

#[cfg(target_os = "ios")]
async fn run_observed_ios_ipinfo_for_owner(
    owner: &AppRuntime,
    proof: Arc<crate::runtime::proxy::ColdIosMeasurement>,
    claim: (u64, u64),
    notify: impl FnOnce() + Send,
) {
    if let Some(route) = proof.http_probe() {
        let guard = ObservedIosRead {
            proxy: Arc::clone(&owner.proxy),
            proof,
        };
        let _ = run_claimed_ipinfo_for_host(
            owner.http(),
            &route,
            &guard,
            claim,
            || owner.proxy.doh_blocked_notice(),
            |_| notify(),
        )
        .await;
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn schedule_native_observed_ios_ipinfo(
    owner: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    proof: Arc<crate::runtime::proxy::ColdIosMeasurement>,
    notify: impl Fn() + Send + Sync + 'static,
) {
    let owner = Arc::downgrade(owner);
    executor.spawn(async move {
        let Some(owner) = owner.upgrade() else { return };
        // Use the existing local-claim budget if the saved-config writer
        // briefly holds the fence. A superseded proof never issues a ticket.
        let deadline = Instant::now() + Duration::from_millis(IPINFO_SETTLE_DELAY_MS);
        let Some((ticket, _)) = retry_first_proxy_local_claim(deadline, || {
            proof.with_current(&owner.proxy, || declare_scheduled_refresh(0))
        })
        .await
        else {
            return;
        };
        notify();
        run_automatic_ipinfo_probe(ticket, async {
            if let Some(claim) = begin_scheduled_probe(ticket, false) {
                run_observed_ios_ipinfo_for_owner(&owner, proof, claim, &notify).await;
            }
        })
        .await;
    });
}

/// Read the latest published frame without issuing a probe or changing its revision.
fn peek_ipinfo_snapshot() -> Value {
    ipinfo_state().lock().unwrap().visible.clone()
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HomeProxyIp {
    pub(crate) ip: std::net::IpAddr,
    pub(crate) region: Option<String>,
}

pub(crate) fn peek_home_proxy_ip(
    generation: u64,
    observed_epoch: Option<&str>,
) -> Option<HomeProxyIp> {
    ipinfo_state()
        .lock()
        .ok()?
        .home_proxy_ip(generation, observed_epoch)
}

impl IpinfoState {
    fn home_proxy_ip(&self, generation: u64, observed_epoch: Option<&str>) -> Option<HomeProxyIp> {
        if self.visible_proxy_generation != Some(generation)
            || self.visible["iosMeasurementEpoch"].as_str() != observed_epoch
        {
            return None;
        }
        home_ip(&self.visible["proxy"])
    }
}

fn home_ip(leg: &Value) -> Option<HomeProxyIp> {
    let ip = leg["ip"].as_str()?.parse().ok()?;
    let region = leg["countryCode"]
        .as_str()
        .filter(|code| code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase);
    Some(HomeProxyIp { ip, region })
}

#[cfg(target_os = "android")]
pub(crate) fn peek_android_home_direct_ip(generation: u64) -> Option<HomeProxyIp> {
    let state = ipinfo_state().lock().ok()?;
    if state.visible_direct_generation != Some(generation) {
        return None;
    }
    home_ip(&state.visible["direct"])
}

#[cfg(desktop)]
pub(crate) fn peek_desktop_direct_exit() -> Option<HomeProxyIp> {
    let state = ipinfo_state().lock().ok()?;
    let direct = &state.visible["direct"];
    let mut exit = home_ip(direct)?;
    if exit.region.is_none() {
        exit.region = direct["country"].as_str().map(str::to_owned);
    }
    Some(exit)
}

#[cfg(desktop)]
pub(crate) fn peek_native_exit_ip(running: bool) -> Option<String> {
    let state = ipinfo_state().lock().ok()?;
    let leg = if running { "proxy" } else { "direct" };
    state.visible[leg]["ip"]
        .as_str()
        .filter(|ip| !ip.is_empty())
        .map(str::to_owned)
}

/// **出口无效直判终态的纯逻辑折叠**（1:1 上游 `IpInfoService.markProxyBlocked`，`IpInfoService.ts:187-197`
/// 的 `{...this.snapshot, proxy:null, updatedAt, loading:false, error:undefined, proxyBlocked}`）。
///
/// 输入 = 当前权威缓存快照（`None` = 从未探过 → 取 [`empty_ipinfo_snapshot`]），输出 = 合并后的新快照。
/// **合并而非重建**：`direct`（本机直连出口 IP + 旗面）与代理出口无效**互不相干** —— 整帧重建会把
/// 状态栏那格已探到的本地出口一并抹成 `—`，用户看到的是「网络全挂」而不是「代理出口无效」。
///
/// `error` 必须**删键**（不是置 null）：`blocked` 与 `error` 是互斥语义（blocked = 已知无效、压根没探；
/// error = 探了但失败）。留着上一轮的 `error` 会让 UI 同时收到两个互斥终态。
fn fold_proxy_blocked(cached: Option<Value>, reason: &str) -> Value {
    let mut snap = cached.unwrap_or_else(empty_ipinfo_snapshot);
    if !snap.is_object() {
        // 缓存被写坏（非 object）→ 从空快照重建，绝不 panic、也不把坏值当基底往下传。
        snap = empty_ipinfo_snapshot();
    }
    if let Some(obj) = snap.as_object_mut() {
        obj.insert("proxy".to_string(), Value::Null);
        obj.insert(
            "updatedAt".to_string(),
            json!(u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX)),
        );
        obj.insert("loading".to_string(), json!(false));
        obj.insert("proxyReachability".to_string(), json!("blocked"));
        obj.remove("error");
        obj.remove("exitProbe");
        obj.insert("proxyBlocked".to_string(), json!(reason));
    }
    snap
}

/// **出口无效直判终态落地**（`ProxyErrorEmitter::mark_exit_blocked` 的唯一实现腿）：把「代理出口已知
/// 无效」同时写进**权威缓存**与广播帧。
///
/// # 为什么必须写缓存（本函数存在的全部理由）
///
/// `EVENT_IP_INFO_UPDATED` 只喂**订阅方**（状态栏）。`peek` 型消费方（托盘浮层每次弹出即 peek、主窗
/// 窗口重建水合）**不订阅**，只读权威可见帧 —— 只广播不写快照 ⇒ 那两处继续吐**上一次探到的
/// 代理出口 IP**，而该出口此刻已被直判无效。同屏两处对「我现在从哪出去」给出互相矛盾的答案，且错的
/// 那个正是「用旧出口冒充一个已知无效的出口」，与 [`pending_ipinfo_snapshot`] 要挡的是同一类失真。
///
/// # 为什么不走 [`commit_ipinfo_snapshot_bound`]
///
/// 那条闸是给**探测腿**用的（领了世代号、可能被更新的腿超越）。本函数不是探测：它是「已知无效」的
/// **直判终态**，没有开探时刻、没有领号，拿别人的号去过闸只会随机被吞。直判终态由调用点（TS 出口
/// 警告跨态）本身保证时序，故此处无条件落地。
///
/// # 🔴 但**必须宣告排程线**（否则在飞的探测腿会把终态盖回去）
///
/// 「出口被直判无效」本身就是一次「出口世界变了」的事件 —— 与起核 / 停核 / 热切同性质，故按本模块
/// 既有的**「排程即宣告」**契约（见 [`IPINFO_SCHEDULE_SEQ`]）在写缓存前自增一次。
///
/// 不宣告的后果（reviewer 复现路径：TS ready 边沿排了 refresh 后 4–24s 内 exit peer 掉线）：
/// 那条腿开探时快照的 `(epoch, seq)` 两个计数器**在整段无人自增** ⇒ 它落地时
/// [`ipinfo_probe_is_current`] 恒过闸 ⇒ 用一个对已知无效出口的探测结果（`proxy:null` + `error`）
/// **覆盖** `proxyBlocked` 终态。而 `reconcile_ts_exit_block` 是边沿触发、同态帧直接早退 ⇒ 终态
/// **不会重落**，错误显示一直挂到下一次真跨态。探测腿的预算最长 20s，收敛窗口 4s，两者都远大于
/// 「掉线到落地」的间隔，所以这不是理论窗口。
///
/// 宣告只作废「**已开探**的腿」；仍在收敛窗口里睡着的腿醒来会快照到这个新号，其结果按本模块既定的
/// 「后开探者胜」语义仍算当前世界的真值 —— 与停核腿宣告后紧跟起核腿的既有形态一致，不另立规矩。
pub(crate) fn mark_native_ipinfo_proxy_blocked(publish: &NativeIpinfoPublisher, reason: &str) {
    commit_proxy_blocked_snapshot(reason);
    publish(NativeIpinfoEvent::SnapshotUpdated);
}

/// Revoke outstanding probes and retain the direct leg in the blocked publication.
fn commit_proxy_blocked_snapshot(reason: &str) -> Value {
    let mut state = ipinfo_state().lock().unwrap();
    let seq = declare_schedule_locked();
    state.pending_seq = None;
    let snap = fold_proxy_blocked(state.cache.clone(), reason);
    let snap = state.publish(snap, true);
    state.automatic_revocation.send_replace(seq);
    snap
}

/// 空快照（无缓存时 peek 的回退：direct/proxy 均 null）。
fn empty_ipinfo_snapshot() -> Value {
    json!({
        "direct": Value::Null,
        "proxy": Value::Null,
        "proxyReachability": "unknown",
        "updatedAt": 0,
        "revision": 0,
    })
}

/// 当前 epoch 毫秒（快照 updatedAt 用）。
fn now_epoch_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

// 诊断只记录可枚举的失败阶段和 HTTP 状态，不保留传输层原文、解析出的地址或响应体。
#[derive(Debug, PartialEq, Eq)]
enum ProbeFailure {
    Dns,
    AddressRejected,
    Connect,
    ProxyAuth,
    ProxyTunnel,
    Tls,
    Timeout,
    BodyRead,
    Http(u16),
    Redirect,
    TooLarge,
    Parse,
    Transport,
    NotReady,
    #[cfg(any(mobile, test))]
    Unconfirmed,
}

type ProbeResult = Result<Value, ProbeFailure>;

impl ProbeFailure {
    fn transport(message: &str) -> Self {
        // HttpRuntime 的脱敏错误分类。未知文本（包括会话取消原因）不进入报告。
        match message {
            "dns resolution failed" => Self::Dns,
            "tls handshake failed" => Self::Tls,
            "proxy authentication required" => Self::ProxyAuth,
            "proxy tunnel failed" => Self::ProxyTunnel,
            "connection failed" | "connection refused or unreachable" => Self::Connect,
            text if text.starts_with("response body read failed: ") => Self::BodyRead,
            "request timeout" | "request timeout while reading response body" => Self::Timeout,
            text if text.starts_with("response body too large") => Self::TooLarge,
            _ => Self::Transport,
        }
    }
}

/// 与能力检测一样，由已绑定的本机代理解析固定 HTTPS 目标。只允许这一跳，
/// 不消费 Location。用户可配置的 URL 和直连查询仍逐跳校验地址。
async fn fetch_trace_ipinfo<H: HttpClient>(client: &H) -> ProbeResult {
    let init = FetchInit {
        user_agent: app_user_agent(),
        timeout_ms: Some(IPINFO_TIMEOUT_MS),
        max_body_bytes: Some(IPINFO_MAX_BODY),
        ..Default::default()
    };
    let resp = tokio::time::timeout(
        Duration::from_millis(IPINFO_TIMEOUT_MS),
        client.fetch(polaris_unlock::endpoints::EGRESS_TRACE_URL, &init),
    )
    .await
    .map_err(|_| ProbeFailure::Timeout)?
    .map_err(|error| ProbeFailure::transport(&error))?;
    if resp.status != 200 {
        return Err(ProbeFailure::Http(resp.status));
    }
    trace_ipinfo(&resp.body)
}

fn trace_ipinfo(bytes: &[u8]) -> ProbeResult {
    if bytes.len() > IPINFO_MAX_BODY {
        return Err(ProbeFailure::TooLarge);
    }
    let body = String::from_utf8_lossy(bytes);
    let info = polaris_unlock::parse_trace(&body).ok_or(ProbeFailure::Parse)?;
    let mut out = json!({ "ip": info.ip });
    if let Some(cc) = info.country_code {
        out["countryCode"] = json!(cc);
    }
    Ok(out)
}

/// 经指定 HTTP client 拉 `myip.ipip.net/json` → `{ ip, country?, countryCode? }`（渲染端 `IpInfo`）。
///
/// **direct 腿专用**：本地直连出口**只信国内** ipip 端点。旁路由/软路由的透明分流会把国外端点
/// （cloudflare/ip-api/ipify）劫持走代理出口 → 直连出口被误标为境外节点 IP（真机实证）。对齐 上游
/// `IpInfoService.queryDirectChain`（EP_IPIP-only，绝不 fallback 国外端点）；与 [`fetch_trace_ipinfo`]
/// （cloudflare，仅 proxy 腿）互斥。
///
/// **SSRF**：走 [`safe_redirect_fetch`]（逐跳 `assert_host_allowed`）——URL 为固定常量 `DIRECT_IPINFO_URL`
/// （myip.ipip.net，解析为公网 IP），既非用户可控、又逐跳复检，绝不可被诱导打 127/169.254 控制面 / 元数据。
async fn fetch_ipip_ipinfo<H: HttpClient>(client: &H) -> ProbeResult {
    let resp = safe_redirect_fetch(SafeRedirectFetchOptions {
        fetch_impl: client,
        url: polaris_unlock::endpoints::DIRECT_IPINFO_URL,
        user_agent: app_user_agent(),
        headers: None,
        exempt_fake_ip: false,
        max_redirects: Some(2),
        timeout_ms: Some(IPINFO_TIMEOUT_MS),
        max_body_bytes: Some(IPINFO_MAX_BODY),
        lookup: &SystemDnsLookup,
    })
    .await
    .map_err(|e| match e.reason {
        SafeFetchRejectReason::Dns => ProbeFailure::Dns,
        SafeFetchRejectReason::Ssrf => ProbeFailure::AddressRejected,
        SafeFetchRejectReason::RedirectProtocol | SafeFetchRejectReason::TooManyRedirects => {
            ProbeFailure::Redirect
        }
        SafeFetchRejectReason::Timeout => ProbeFailure::Timeout,
        SafeFetchRejectReason::Network => ProbeFailure::transport(&e.message),
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(ProbeFailure::Http(resp.status));
    }
    let body = String::from_utf8_lossy(&resp.body);
    let info = polaris_unlock::parse_ipip(&body).ok_or(ProbeFailure::Parse)?;
    let mut out = json!({ "ip": info.ip });
    if let Some(c) = info.country {
        out["country"] = json!(c);
    }
    if let Some(cc) = info.country_code {
        out["countryCode"] = json!(cc);
    }
    Ok(out)
}

/// 定额重试一次探测动作 —— 1:1 移植 上游 `IpInfoService.withRetry`（`IpInfoService.ts:257-290`）。
///
/// 语义：至多 `attempts` 次，失败之间隔 `retry_delay_ms`（**定间隔，无指数退避** —— 上游 同），
/// 整体由 [`IPINFO_PROBE_BUDGET_MS`] 封顶。返回**最后一次**的错误（诊断时要看最终态，不是首次抖动）。
///
/// 预算内已无法再发起请求时保留实际失败，不让等待重试把 HTTP 等错误改写为超时。
async fn with_ipinfo_retry<F, Fut>(
    mut attempt: F,
    attempts: u32,
    retry_delay_ms: u64,
    cutoff: Option<Instant>,
) -> ProbeResult
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ProbeResult>,
{
    let deadline =
        cutoff.unwrap_or_else(|| Instant::now() + Duration::from_millis(IPINFO_PROBE_BUDGET_MS));
    let mut last = Err(ProbeFailure::NotReady);
    for i in 0..attempts {
        if Instant::now() >= deadline {
            break;
        }
        last = tokio::time::timeout_at(deadline, attempt())
            .await
            .map_err(|_| ProbeFailure::Timeout)?;
        let next = Instant::now() + Duration::from_millis(retry_delay_ms);
        if last.is_ok() || i + 1 == attempts || next >= deadline {
            break;
        }
        tokio::time::sleep_until(next).await;
    }
    last
}

#[derive(Clone, Copy)]
enum FirstProxyAttempt {
    NotAttempted,
    #[cfg(any(mobile, test))]
    Completed(Option<u64>),
    #[cfg(any(mobile, test))]
    Unconfirmed,
}

enum ProxyProbe {
    Standard {
        with_latency: bool,
    },
    PostConnect(FirstProxyAttempt),
    #[cfg(mobile)]
    Verified {
        runtime: Arc<ProxyRuntime>,
        route: RuntimeExitIpRoute,
        trace: Value,
        observed_at: u64,
    },
}

async fn probe_post_connect_ipinfo<D, P, PFut>(
    direct: D,
    proxy: P,
    first: FirstProxyAttempt,
    on_early_proxy: impl FnOnce(&Value),
) -> (ProbeResult, ProbeResult)
where
    D: std::future::Future<Output = ProbeResult>,
    P: FnOnce(u32, Instant) -> PFut,
    PFut: std::future::Future<Output = ProbeResult>,
{
    let attempts = match first {
        FirstProxyAttempt::NotAttempted => IPINFO_PROXY_POST_CONNECT_ATTEMPTS,
        #[cfg(any(mobile, test))]
        FirstProxyAttempt::Completed(_) => IPINFO_PROXY_POST_CONNECT_ATTEMPTS - 1,
        // A canceled RPC can retain a native connection after its caller exits.
        // This ticket finishes direct-only unless Core confirmed the drain.
        #[cfg(any(mobile, test))]
        FirstProxyAttempt::Unconfirmed => return (direct.await, Err(ProbeFailure::Unconfirmed)),
    };
    // Route admission and all requests consume the same proxy leg budget.
    let cutoff = Instant::now() + Duration::from_millis(IPINFO_PROBE_BUDGET_MS);
    let proxy = async {
        tokio::time::timeout_at(cutoff, proxy(attempts, cutoff))
            .await
            .unwrap_or(Err(ProbeFailure::Timeout))
    };
    // Keep the same proxy future running even when the direct leg finishes first.
    tokio::pin!(direct, proxy);
    tokio::select! {
        biased;
        direct = &mut direct => (direct, proxy.await),
        proxy = &mut proxy => {
            if let Ok(value) = &proxy {
                on_early_proxy(value);
            }
            (direct.await, proxy)
        },
    }
}

/// 构造出口 IP 快照：direct（经直连传输层单点）+ proxy（经专用探针入口，核未运行 → null）。
///
/// `post_connect` = 本腿是否跑在**隧道热身窗口**里（起核 / 热切，即走选路收敛延迟那些腿）：
/// 决定 proxy 腿吃哪套重试预算。对照 上游 触发点全表（§10.1 / `main/index.ts`）：
///
/// | 触发点 | 上游 | Polaris | |
/// |---|---|---|---|
/// | 启动首探 | `refresh(true)`（`index.ts:1762`）= 常规 | `delay=3s` → 常规 | ✅ |
/// | 起核就绪 | `refreshProxyPostConnect()`（`index.ts:1966`） | `delay=4s` → post-connect | ✅ |
/// | 停核 | `refresh(true)`（`index.ts:2014`）= 常规 | `delay=0` → 常规 | ✅ |
/// | 手点检测 | `refresh(true, true)` = 常规 | [`run_runtime_bound_ipinfo`] 传 `false` | ✅ |
/// | 节点热切 | **仅 `accountBased` 走 post-connect**，IP 类节点走常规（`index.ts:1997-2001`） | 一律 post-connect | ⚠️ |
///
/// ⚠️ **登记一处有意偏离**（勿当遗漏改掉）：热切腿 Polaris 不区分 `accountBased`。
/// 上游 `schedule_exit_ip_refresh` 只拿得到 `running`，要区分得把节点类型一路串下来 —— 而代价不对等：
/// 猜宽了只是 IP 类节点失败时多等一个 4s 间隔（仍在 10s 预算内截断，最坏多两次尝试）；
/// 猜窄了则账号制节点在隧道热身期被 2×1s 耗尽 ⇒ 回落到本轮要根治的那个症状（空 IP + 空旗 + 空延迟）。
/// **非对称风险下取宽**。真要区分，前置是给 [`schedule_native_ipinfo_refresh`] 传节点类型，不是改这里。
async fn build_ipinfo_snapshot(
    inputs: &IpinfoProbeInputs,
    direct: impl std::future::Future<Output = ProbeResult>,
    tested_route: &OnceLock<(ExitIpHttpRoute, Option<Value>)>,
    prepare_proxy: impl std::future::Future<Output = Option<PreparedHttpProbe>>,
    probe_kind: &ProxyProbe,
    probe: (u64, u64),
    publish_early: impl FnOnce(&Value),
) -> Value {
    let proxy_request = |attempts, retry_delay_ms, cutoff: Option<Instant>| async move {
        let PreparedHttpProbe {
            runtime,
            route,
            config,
        } = prepare_proxy.await.ok_or(ProbeFailure::NotReady)?;
        let lp = &route.proxy;
        let client = HttpRuntime::via_local_proxy(lp.port, lp.auth.as_ref())
            .map_err(|_| ProbeFailure::NotReady)?;
        let mut first_request = Some((route, config));
        with_ipinfo_retry(
            || {
                let confirmed = first_request
                    .as_ref()
                    .or_else(|| tested_route.get())
                    .is_some_and(|(route, _)| {
                        runtime.with_exit_ip_http_route(route, || ()).is_some()
                    });
                let first_request = if confirmed {
                    first_request.take()
                } else {
                    None
                };
                let client = &client;
                async move {
                    if !confirmed || !ipinfo_probe_is_current(probe.0, probe.1) {
                        return Err(ProbeFailure::NotReady);
                    }
                    if let Some(route) = first_request {
                        let _ = tested_route.set(route);
                    }
                    ipinfo_stage!(
                        "stage=proxy_request_begin epoch={} seq={}",
                        probe.0,
                        probe.1
                    );
                    #[cfg(debug_assertions)]
                    let at = std::time::Instant::now();
                    let result = fetch_trace_ipinfo(client).await;
                    ipinfo_stage!(
                        "stage=proxy_request_end epoch={} seq={} elapsed_ms={} success={}",
                        probe.0,
                        probe.1,
                        at.elapsed().as_millis(),
                        result.is_ok()
                    );
                    result
                }
            },
            attempts,
            retry_delay_ms,
            cutoff,
        )
        .await
    };
    let (direct, proxy) = match probe_kind {
        #[cfg(mobile)]
        ProxyProbe::Verified { trace, .. } => {
            publish_early(trace);
            (direct.await, Ok(trace.clone()))
        }
        _ if !inputs.status.running => (direct.await, Ok(Value::Null)),
        ProxyProbe::PostConnect(first) => {
            probe_post_connect_ipinfo(
                direct,
                |attempts, cutoff| {
                    proxy_request(attempts, IPINFO_PROXY_POST_CONNECT_RETRY_MS, Some(cutoff))
                },
                *first,
                publish_early,
            )
            .await
        }
        ProxyProbe::Standard { .. } => {
            let direct = direct.await;
            let proxy = proxy_request(IPINFO_PROXY_ATTEMPTS, IPINFO_PROXY_RETRY_MS, None).await;
            (direct, proxy)
        }
    };
    let tested_proxy = tested_route.get().map(|(route, _)| &route.proxy);
    ipinfo_snapshot(
        &inputs.status,
        tested_proxy,
        inputs.doh_blocked,
        Some(direct),
        proxy,
    )
}

fn probe_snapshot(direct: Option<ProbeResult>, proxy: ProbeResult) -> Value {
    fn outcome(result: Option<&ProbeResult>) -> String {
        match result {
            Some(Err(stage)) => format!("{stage:?}"),
            Some(Ok(value)) if !value.is_null() => "ok".into(),
            _ => "not_sampled".into(),
        }
    }
    let summary = format!(
        "direct={} proxy={}",
        outcome(direct.as_ref()),
        outcome(Some(&proxy))
    );
    json!({
        "direct": direct.and_then(Result::ok),
        "proxy": proxy.ok(),
        "exitProbe": summary,
        "updatedAt": u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX),
    })
}

/// 只读上一次真正发布的探测结果。导出不发请求，不复制 IP、节点名或传输错误正文。
pub(super) fn diagnostic_exit_probe(seq: u64, observed_epoch: Option<&str>) -> Option<String> {
    let state = ipinfo_state().lock().ok()?;
    if seq != current_ipinfo_schedule_seq()
        || state.visible["iosMeasurementEpoch"].as_str() != observed_epoch
    {
        return None;
    }
    let summary = state.visible.get("exitProbe")?.as_str()?;
    let at = polaris_stats_engine::created_at_to_rfc3339(state.visible["updatedAt"].as_i64()?)?;
    Some(format!("{at} {summary}"))
}

fn ipinfo_snapshot(
    status: &ProxyStatus,
    local_proxy: Option<&LocalHttpProxy>,
    doh_blocked: Option<&'static str>,
    direct: Option<ProbeResult>,
    proxy: ProbeResult,
) -> Value {
    let direct_failed = direct.as_ref().is_some_and(Result::is_err);
    let mut snap = probe_snapshot(direct, proxy);
    snap["proxyReachability"] = json!(proxy_reachability(status, local_proxy, &snap["proxy"]));
    if direct_failed {
        snap["error"] = json!("ipInfoFailed");
    }
    // Bootstrap DoH 阻断（起核前探得）：有 dns-lan 回退 → fallback，没有 → unprotected。
    if let Some(notice) = doh_blocked.filter(|_| status.running) {
        snap["dohBlocked"] = json!(notice);
    }
    snap
}

/// 代理出口探测的可观测终态。这里只投影「本轮能否经本机 http 代理入站取回出口信息」，不从错误文本推断
/// TLS / QUIC / 认证等底层原因；那些原因在未 patch 内核时没有稳定的结构化信号。
fn proxy_reachability(
    status: &ProxyStatus,
    local_proxy: Option<&LocalHttpProxy>,
    proxy: &Value,
) -> &'static str {
    if !status.running {
        "unknown"
    } else if !proxy.is_null() {
        "reachable"
    } else if local_proxy.is_some() {
        "unreachable"
    } else {
        "unknown"
    }
}

/// Owned inputs for an exit observation and its optional companion measurement.
struct IpinfoProbeInputs {
    /// 直连传输层（探 direct 出口）。
    http: std::sync::Arc<HttpRuntime>,
    /// 探测时刻的核状态（决定是否探 proxy 出口 + 伴测门控）。
    status: ProxyStatus,
    /// 探测时刻的专用代理入口和运行核身份。
    http_route: Option<ExitIpHttpRoute>,
    /// Bootstrap DoH 阻断投影（未阻断 → `None`）。
    doh_blocked: Option<&'static str>,
    /// 运行时 R 配置（伴测取真实出口 `selectedServerId` / 测速 URL）；停核时可读磁盘 D。
    config: Value,
}

/// 从 `AppRuntime` 摘出 [`IpinfoProbeInputs`]（同步，无 await —— 借用在本函数内即结束）。
fn ipinfo_probe_inputs(state: &AppRuntime) -> IpinfoProbeInputs {
    let status = state.proxy().status();
    let http_route = state.proxy().exit_ip_http_route(status.main_generation);
    // 代理探测走当前运行入口。D 可能已保存新选择但仍待 Apply；以 D 归属 warm RTT
    // 会把经旧 R 隧道量到的时延记到新节点。运行中缺 R 时保守不给任何节点归属。
    let config = ipinfo_probe_config(
        status.running,
        state.proxy().current_config_snapshot(),
        (!status.running).then(|| state.config().current().unwrap_or_default()),
    );
    IpinfoProbeInputs {
        http: state.http().clone(),
        status,
        http_route,
        doh_blocked: state.proxy().doh_blocked_notice(),
        config,
    }
}

fn ipinfo_probe_config(running: bool, runtime: Option<Value>, disk: Option<Value>) -> Value {
    if running {
        runtime.unwrap_or_default()
    } else {
        disk.unwrap_or_default()
    }
}

/// 当前配置是否选中了真实存在的节点。复用 config-engine 的哨兵判定，不在 command 层复制哨兵 ID。
fn ipinfo_config_has_real_exit(config: &Value) -> bool {
    let Some(selected) = config.get("selectedServerId").and_then(Value::as_str) else {
        return false;
    };
    if is_sentinel_selection(Some(selected)) {
        return false;
    }
    config
        .get("servers")
        .and_then(Value::as_array)
        .is_some_and(|servers| {
            servers
                .iter()
                .any(|server| server.get("id").and_then(Value::as_str) == Some(selected))
        })
}

struct PreparedHttpProbe {
    runtime: std::sync::Arc<ProxyRuntime>,
    route: ExitIpHttpRoute,
    config: Option<Value>,
}

struct IpinfoProbeHost<'a> {
    proxy: Option<Arc<ProxyRuntime>>,
    notify: &'a (dyn Fn() + Sync),
    warm_rtt: &'a (dyn Fn(WarmRttRequest<'_>) + Sync),
}

/// Publish only on the route, epoch and schedule sequence captured by the caller.
async fn probe_publish_ipinfo_for_host(
    host: IpinfoProbeHost<'_>,
    mut inputs: IpinfoProbeInputs,
    epoch: u64,
    seq: u64,
    probe_kind: ProxyProbe,
) -> (Value, bool, Option<u64>) {
    let tested_route: OnceLock<(ExitIpHttpRoute, Option<Value>)> = OnceLock::new();
    let (verified_route, initial_route) = match &probe_kind {
        #[cfg(mobile)]
        ProxyProbe::Verified { .. } => (inputs.http_route.take(), None),
        _ => (None, inputs.http_route.take()),
    };
    let local_route = || {
        tested_route
            .get()
            .map(|(route, _)| route)
            .or(verified_route.as_ref())
    };
    let prepare_proxy = async {
        let runtime = host.proxy.as_ref()?.clone();
        let (route, config) = if let Some(initial) =
            initial_route.filter(|route| runtime.with_exit_ip_http_route(route, || ()).is_some())
        {
            (initial, None)
        } else if matches!(&probe_kind, ProxyProbe::PostConnect(_)) {
            runtime
                .wait_for_exit_ip_http_route(inputs.status.main_generation)
                .await?
        } else {
            return None;
        };
        Some(PreparedHttpProbe {
            runtime,
            route,
            config,
        })
    };
    let publish = |snap: Value, warm_rtt| {
        #[cfg(mobile)]
        let snap = match &probe_kind {
            ProxyProbe::Verified { observed_at, .. } => {
                let mut snap = snap;
                snap["updatedAt"] = json!(observed_at);
                snap
            }
            _ => snap,
        };
        // 早到的代理帧和最终双腿帧走同一道闸；旧腿只读当前权威帧。
        let commit =
            || commit_ipinfo_snapshot_bound(epoch, seq, &snap, Some(inputs.status.main_generation));
        let committed = match &probe_kind {
            #[cfg(mobile)]
            ProxyProbe::Verified { runtime, route, .. } => {
                runtime.with_pinned_exit_ip_route(route, commit).flatten()
            }
            _ => match tested_route.get() {
                Some((route, _)) => host
                    .proxy
                    .as_ref()
                    .and_then(|proxy| proxy.with_exit_ip_http_route(route, commit).flatten()),
                None if snap["proxy"].is_null() => commit(),
                None => None,
            },
        };
        let Some(snap) = committed else {
            return (peek_ipinfo_snapshot(), false);
        };
        ipinfo_stage!(
            "stage=publish epoch={epoch} seq={seq} revision={} proxy={} partial={}",
            snap["revision"].as_u64().unwrap_or_default(),
            !snap["proxy"].is_null(),
            snap["loading"].as_bool().unwrap_or_default()
        );
        (host.notify)();

        // IP 先显、延迟后到。伴测沿用开探时的配置和世代/排程线，异步完成时再次验票。
        let proxy_probed = snap.get("proxy").is_some_and(|v| !v.is_null());
        if warm_rtt
            && !matches!(
                probe_kind,
                ProxyProbe::Standard {
                    with_latency: false
                }
            )
        {
            (host.warm_rtt)(WarmRttRequest {
                config: tested_route
                    .get()
                    .and_then(|(_, config)| config.as_ref())
                    .unwrap_or(&inputs.config),
                proxy_probed,
                running: inputs.status.running,
                route: local_route().cloned(),
                epoch,
                seq,
            });
        }
        (snap, true)
    };

    let mut early_revision = None;
    let snap = build_ipinfo_snapshot(
        &inputs,
        with_ipinfo_retry(
            || fetch_ipip_ipinfo(inputs.http.as_ref()),
            IPINFO_DIRECT_ATTEMPTS,
            IPINFO_DIRECT_RETRY_MS,
            None,
        ),
        &tested_route,
        prepare_proxy,
        &probe_kind,
        (epoch, seq),
        |proxy| {
            // 让代理结果立即可见，直连仍在检测，完整缓存保持不变。
            let mut early = ipinfo_snapshot(
                &inputs.status,
                local_route().map(|route| &route.proxy),
                inputs.doh_blocked,
                None,
                Ok(proxy.clone()),
            );
            early["loading"] = json!(true);
            let (early, committed) = publish(early, true);
            if committed {
                early_revision = early["revision"].as_u64();
            }
        },
    )
    .await;
    let (snapshot, committed) = publish(snap, early_revision.is_none());
    (snapshot, committed, early_revision)
}

/// 收敛窗口占位快照：direct/proxy 双 null + `loading:true`。
///
/// 延迟腿在稳定等待之前先发它，对齐 上游「started 瞬间清空 → `whenSelectorSettled` 后才真探」。
/// 不发的话，起核 / 热切后的收敛窗口里状态栏会继续显示**上一个出口**的 IP 与旗面 —— 把旧出口冒充成
/// 新出口，比留空更糟（与「不得用入口域名派生出口位置」是同一条纪律）。
///
/// 移动首页用 `loading` 标记「检测中」。桌面状态栏只读出口信息，探测完成前显示 `—`。
fn pending_ipinfo_snapshot() -> Value {
    json!({
        "direct": Value::Null,
        "proxy": Value::Null,
        "proxyReachability": "checking",
        "updatedAt": u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX),
        "loading": true,
    })
}

fn proxy_ip(snapshot: &Value) -> Option<&str> {
    snapshot.get("proxy")?.get("ip")?.as_str()
}

/// 网络变化后的能力复查门：先证实代理出口已经恢复，再判断是否有必要失效解锁快照。
///
/// - 上一帧不可达 → 本轮可达：网络/节点发生了真实恢复；
/// - 前后都可达但出口 IP 改变：能力结论的出口归属已变化；
/// - 上一轮能力快照本就低置信：利用本次恢复事件补一次高置信检测。
fn should_recheck_unlock_after_exit_recovery(
    previous: Option<&Value>,
    current: &Value,
    unlock_degraded: bool,
) -> bool {
    if current.get("proxyReachability").and_then(Value::as_str) != Some("reachable") {
        return false;
    }
    let was_unreachable = previous
        .and_then(|snapshot| snapshot.get("proxyReachability"))
        .and_then(Value::as_str)
        == Some("unreachable");
    let exit_changed = previous
        .and_then(proxy_ip)
        .zip(proxy_ip(current))
        .is_some_and(|(before, after)| before != after);
    was_unreachable || exit_changed || unlock_degraded
}

fn snapshot_has_proxy_reachability(snapshot: &Value, expected: &str) -> bool {
    snapshot.get("proxyReachability").and_then(Value::as_str) == Some(expected)
}

/// 出口不可达期间的**按需**自愈复查：15s 起步、指数退避到 60s；一旦恢复、停核、切节点、手动检测、
/// 网络变化或 TS 出口直判无效即退出。它复用完整出口探测/缓存/广播/伴测链，不另造第二套结果口径。
///
/// 与普通排程腿有两处刻意差异：
/// - 等待/探测期间不广播 pending，警示态持续可见，旧测速值不会重新冒充当前延迟；
/// - 醒来靠 [`claim_unreachable_retry_probe`] CAS 认领并同锁领取世代，旧腿不能跨越更新事件落地。
async fn run_unreachable_ipinfo_recheck<F>(
    mut expected_seq: u64,
    read: impl Fn() -> Option<IpinfoProbeInputs>,
    probe: impl Fn(IpinfoProbeInputs, u64, u64) -> F,
    recovered: impl Fn(Option<&Value>, &Value),
) where
    F: std::future::Future<Output = (Value, bool, Option<u64>)>,
{
    let mut delay_ms = IPINFO_UNREACHABLE_RETRY_INITIAL_MS;
    loop {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        let Some((epoch, seq)) = claim_unreachable_retry_probe(expected_seq) else {
            return;
        };
        let previous_snapshot = ipinfo_state()
            .lock()
            .ok()
            .and_then(|state| state.cache.clone());
        let Some(inputs) = read() else { return };
        if !inputs.status.running
            || inputs.http_route.is_none()
            || !ipinfo_config_has_real_exit(&inputs.config)
        {
            return;
        }
        let (snapshot, committed, _) = probe(inputs, epoch, seq).await;
        if !committed || !ipinfo_probe_is_current(epoch, seq) {
            return;
        }
        recovered(previous_snapshot.as_ref(), &snapshot);
        if !snapshot_has_proxy_reachability(&snapshot, "unreachable") {
            return;
        }
        expected_seq = seq;
        delay_ms = next_unreachable_retry_delay_ms(delay_ms);
    }
}

pub(crate) enum NativeIpinfoEvent {
    SnapshotUpdated,
    ExitRecovered,
}

pub(crate) type NativeIpinfoPublisher = Arc<dyn Fn(NativeIpinfoEvent) + Send + Sync>;

/// Native host's delayed entry into the shared exit probe, dynamic
/// route proof, publication fence, and companion measurement.
pub(crate) fn schedule_native_ipinfo_refresh(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    delay_ms: u64,
    publish: NativeIpinfoPublisher,
) {
    schedule_native_ipinfo_refresh_inner(runtime, executor, delay_ms, false, publish);
}

#[cfg(desktop)]
pub(crate) fn schedule_native_network_recovery_refresh(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    publish: NativeIpinfoPublisher,
) {
    schedule_native_ipinfo_refresh_inner(runtime, executor, IPINFO_SETTLE_DELAY_MS, true, publish);
}

fn schedule_native_ipinfo_refresh_inner(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    delay_ms: u64,
    recheck: bool,
    publish: NativeIpinfoPublisher,
) {
    let previous = if recheck {
        ipinfo_state()
            .lock()
            .ok()
            .and_then(|state| state.cache.clone())
    } else {
        None
    };
    let (ticket, _pending) = declare_scheduled_refresh(delay_ms);
    ipinfo_stage!(
        "stage=schedule ticket={ticket} revision={} delay_ms={delay_ms} recovery={recheck}",
        _pending["revision"].as_u64().unwrap_or_default()
    );
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    publish(NativeIpinfoEvent::SnapshotUpdated);
    let runtime = Arc::downgrade(runtime);
    let effects = executor.clone();
    executor.spawn(run_automatic_ipinfo_probe(ticket, async move {
        let post_connect = delay_ms == IPINFO_SETTLE_DELAY_MS;
        #[cfg(mobile)]
        let (already_published, first_attempt) = match runtime.upgrade() {
            Some(owner) if post_connect && !recheck => {
                try_first_proxy_probe(
                    &owner,
                    ticket,
                    deadline,
                    IpinfoProbeHost {
                        proxy: Some(owner.proxy.clone()),
                        notify: &|| publish(NativeIpinfoEvent::SnapshotUpdated),
                        warm_rtt: &|probe| {
                            spawn_runtime_warm_rtt_probe(owner.proxy.clone(), &effects, probe);
                        },
                    },
                )
                .await
            }
            _ => (false, FirstProxyAttempt::NotAttempted),
        };
        #[cfg(not(mobile))]
        let (already_published, first_attempt) = (false, FirstProxyAttempt::NotAttempted);
        if !already_published && delay_ms > 0 {
            tokio::time::sleep_until(deadline).await;
        }
        #[cfg(any(mobile, test))]
        let mut rejected_partial = match first_attempt {
            FirstProxyAttempt::Completed(partial) if !already_published => partial,
            _ => None,
        };
        #[cfg(not(any(mobile, test)))]
        let mut rejected_partial = None;
        let claim = (!already_published)
            .then(|| begin_scheduled_probe(ticket, delay_ms > 0))
            .flatten();
        if let (Some((epoch, seq)), Some(owner)) = (claim, runtime.upgrade()) {
            ipinfo_stage!("stage=probe_begin ticket={ticket} epoch={epoch} seq={seq}");
            #[cfg(target_os = "ios")]
            if let Some(proof) = owner.proxy.ios_observed_read(owner.proxy.core_generation()) {
                run_observed_ios_ipinfo_for_owner(&owner, proof, (epoch, seq), || {
                    publish(NativeIpinfoEvent::SnapshotUpdated);
                })
                .await;
                if finish_scheduled_probe(ticket, rejected_partial).is_some() {
                    publish(NativeIpinfoEvent::SnapshotUpdated);
                }
                return;
            }

            let inputs = ipinfo_probe_inputs(&owner);
            let real_exit = ipinfo_config_has_real_exit(&inputs.config);
            let kind = if post_connect {
                ProxyProbe::PostConnect(first_attempt)
            } else {
                ProxyProbe::Standard { with_latency: true }
            };
            let (snapshot, committed, partial) = run_native_ipinfo_probe(
                &owner.proxy,
                &effects,
                &publish,
                inputs,
                (epoch, seq),
                kind,
            )
            .await;
            if !committed {
                rejected_partial = partial;
            } else if ipinfo_probe_is_current(epoch, seq) {
                if recheck {
                    emit_native_exit_recovery(&owner, &publish, previous.as_ref(), &snapshot);
                }
                if real_exit && snapshot_has_proxy_reachability(&snapshot, "unreachable") {
                    let proxy = owner.proxy.clone();
                    let runtime = runtime.clone();
                    let publisher = publish.clone();
                    let worker = effects.clone();
                    effects.spawn(run_automatic_ipinfo_probe(seq, async move {
                        run_unreachable_ipinfo_recheck(
                            seq,
                            || {
                                runtime
                                    .upgrade()
                                    .map(|runtime| ipinfo_probe_inputs(&runtime))
                            },
                            |inputs, epoch, seq| {
                                run_native_ipinfo_probe(
                                    &proxy,
                                    &worker,
                                    &publisher,
                                    inputs,
                                    (epoch, seq),
                                    ProxyProbe::Standard { with_latency: true },
                                )
                            },
                            |before, after| {
                                let Some(runtime) = runtime.upgrade() else {
                                    return;
                                };
                                emit_native_exit_recovery(&runtime, &publisher, before, after);
                            },
                        )
                        .await;
                    }));
                }
            }
        }
        if finish_scheduled_probe(ticket, rejected_partial).is_some() {
            publish(NativeIpinfoEvent::SnapshotUpdated);
        }
    }));
}

fn emit_native_exit_recovery(
    runtime: &AppRuntime,
    publish: &NativeIpinfoPublisher,
    before: Option<&Value>,
    after: &Value,
) {
    if should_recheck_unlock_after_exit_recovery(
        before,
        after,
        runtime.unlock.should_recheck_after_connectivity_recovery(),
    ) {
        publish(NativeIpinfoEvent::ExitRecovered);
    }
}

async fn run_native_ipinfo_probe(
    proxy: &Arc<ProxyRuntime>,
    executor: &tokio::runtime::Handle,
    publish: &NativeIpinfoPublisher,
    inputs: IpinfoProbeInputs,
    (epoch, seq): (u64, u64),
    kind: ProxyProbe,
) -> (Value, bool, Option<u64>) {
    probe_publish_ipinfo_for_host(
        IpinfoProbeHost {
            proxy: Some(proxy.clone()),
            notify: &|| publish(NativeIpinfoEvent::SnapshotUpdated),
            warm_rtt: &|probe| spawn_runtime_warm_rtt_probe(proxy.clone(), executor, probe),
        },
        inputs,
        epoch,
        seq,
        kind,
    )
    .await
}

/// Retry only the nonblocking local checks, within the original fallback window.
#[cfg(any(mobile, test))]
async fn retry_first_proxy_local_claim<T>(
    fallback_at: Instant,
    mut claim: impl FnMut() -> Option<T>,
) -> Option<T> {
    for attempt in 0..FIRST_PROXY_LOCAL_CLAIM_ATTEMPTS {
        if attempt != 0 {
            let retry_at = Instant::now() + FIRST_PROXY_LOCAL_CLAIM_INTERVAL;
            if retry_at >= fallback_at {
                return None;
            }
            tokio::time::sleep_until(retry_at).await;
        }
        if Instant::now() >= fallback_at {
            return None;
        }
        if let Some(claimed) = claim() {
            return Some(claimed);
        }
    }
    None
}

#[cfg(mobile)]
async fn try_first_proxy_probe(
    owner: &AppRuntime,
    ticket: u64,
    fallback_at: Instant,
    host: IpinfoProbeHost<'_>,
) -> (bool, FirstProxyAttempt) {
    let runtime = &owner.proxy;
    #[cfg(debug_assertions)]
    let settle_started = Instant::now();
    if tokio::time::timeout_at(fallback_at, runtime.wait_for_network_settled())
        .await
        .is_err()
    {
        ipinfo_stage!("stage=first_proxy_fallback ticket={ticket} reason=settle_deadline");
        return (false, FirstProxyAttempt::NotAttempted);
    }
    ipinfo_stage!(
        "stage=first_proxy_settled ticket={ticket} elapsed_ms={}",
        settle_started.elapsed().as_millis()
    );
    let Some(route) =
        retry_first_proxy_local_claim(fallback_at, || runtime.pinned_exit_ip_route()).await
    else {
        ipinfo_stage!("stage=first_proxy_fallback ticket={ticket} reason=initial_local_claim");
        return (false, FirstProxyAttempt::NotAttempted);
    };
    let request = match tokio::time::timeout_at(
        fallback_at,
        runtime.prepare_pinned_exit_ip(&route, fallback_at),
    )
    .await
    {
        Ok(Ok(request)) => request,
        Ok(Err(_reason)) => {
            ipinfo_stage!(
                "stage=first_proxy_fallback ticket={ticket} reason=capabilities_{_reason:?}"
            );
            return (false, FirstProxyAttempt::NotAttempted);
        }
        Err(_) => {
            ipinfo_stage!(
                "stage=first_proxy_fallback ticket={ticket} reason=capabilities_deadline"
            );
            return (false, FirstProxyAttempt::NotAttempted);
        }
    };
    // Keep the exact captured graph, control receipt, selector and settle epoch.
    // A stale receipt cannot qualify through a retry or a second capability read.
    if retry_first_proxy_local_claim(fallback_at, || {
        runtime.with_pinned_exit_ip_route(&route, || ())
    })
    .await
    .is_none()
    {
        ipinfo_stage!("stage=first_proxy_fallback ticket={ticket} reason=confirmed_local_claim");
        return (false, FirstProxyAttempt::NotAttempted);
    }
    if Instant::now() >= fallback_at {
        ipinfo_stage!("stage=first_proxy_fallback ticket={ticket} reason=dispatch_deadline");
        return (false, FirstProxyAttempt::NotAttempted);
    }
    let Some((epoch, seq)) = begin_scheduled_probe(ticket, true) else {
        return (false, FirstProxyAttempt::NotAttempted);
    };
    ipinfo_stage!("stage=first_proxy_request_begin ticket={ticket} epoch={epoch} seq={seq}");
    #[cfg(debug_assertions)]
    let at = std::time::Instant::now();
    let result = tokio::time::timeout_at(
        fallback_at,
        runtime.probe_pinned_exit_ip(&route, request, fallback_at),
    )
    .await
    .unwrap_or(Err(ExitIpProbeError::Unknown))
    .and_then(|body| trace_ipinfo(&body).map_err(|_| ExitIpProbeError::CompletedFailure));
    ipinfo_stage!(
        "stage=first_proxy_request_end ticket={ticket} elapsed_ms={} success={}",
        at.elapsed().as_millis(),
        result.is_ok()
    );
    let trace = match result {
        Ok(trace) => trace,
        Err(ExitIpProbeError::NotAttempted) => {
            ipinfo_stage!(
                "stage=first_proxy_fallback ticket={ticket} reason=dispatch_local_not_admitted"
            );
            return (false, FirstProxyAttempt::NotAttempted);
        }
        Err(ExitIpProbeError::RejectedBeforeDial(_code)) => {
            ipinfo_stage!(
                "stage=first_proxy_fallback ticket={ticket} reason=dispatch_core_{_code:?}"
            );
            return (false, FirstProxyAttempt::NotAttempted);
        }
        Err(ExitIpProbeError::CompletedFailure) => {
            return (false, FirstProxyAttempt::Completed(None))
        }
        Err(ExitIpProbeError::Unknown) => return (false, FirstProxyAttempt::Unconfirmed),
    };
    let inputs = ipinfo_probe_inputs(owner);
    if !inputs.status.running
        || !ipinfo_probe_is_current(epoch, seq)
        || runtime.with_pinned_exit_ip_route(&route, || ()).is_none()
    {
        return (false, FirstProxyAttempt::Completed(None));
    }
    let (_, committed, partial) = probe_publish_ipinfo_for_host(
        host,
        inputs,
        epoch,
        seq,
        ProxyProbe::Verified {
            runtime: runtime.clone(),
            route,
            trace,
            observed_at: u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX),
        },
    )
    .await;
    (committed, FirstProxyAttempt::Completed(partial))
}

#[cfg(test)]
mod tests;
