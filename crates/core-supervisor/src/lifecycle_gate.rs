//! 生命周期单飞守卫 —— 上游 `ProxyManager` 生命周期世代 + lifecycle_depth 单飞逻辑的纯逻辑移植
//! （维度7 #1/#2/#3/#4，源 `ProxyManager.ts:1522/1533/1573/364`）。
//!
//! 本模块只做「并发串行化的不变式机」，不持有进程/IPC/系统代理——那部分由上层 actor 编排。状态机可单测：
//! - [`LifecycleGate::begin`] / [`LifecycleGate::end`] = `beginLifecycleOp`/`endLifecycleOp`（:1522/:1533）。
//! - [`LifecycleGate::bump_generation`] = `lifecycleGeneration++`（start/stop 入口，:632/:1347）。
//! - [`LifecycleGate::generation`] = 世代快照供 readiness/recovery 比对让位（#2/#5/#6）。
//! - [`PendingSnapshot`] / [`StopDiscard`] / [`PendingDrain`] = depth>0 时变更暂存 + depth 归零排空 + stop 终态丢弃。
//!
//! 不变式（capability-registry-special-logic.md §1 #1/#3/#4）：
//! 1. depth>0 时新 lifecycle 变更只置 pending；depth 归 0 时**恰好排空一次**。
//! 2. kind=stop（终态停止）**必须丢弃全部 pending**（停止优先，不得停后又被拉起）。
//! 3. 去抖回调**必须先判 depth>0**（置 pending 返回），再判核是否已停（清 force-restart 快照返回）；顺序颠倒即回归。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// lifecycle 操作种类（endLifecycleOp kind 参数，:1533）。
///
/// - `Start` / `Restart` 收尾时若 depth 归 0 且有 pending → 排空一次尾随重启。
/// - `Stop` 是终态 → depth 归 0 时丢弃全部 pending（:1536-1540）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleKind {
    Start,
    Stop,
    Restart,
}

/// 待决变更快照（issue #176 三轴：去抖重启 / 强制重启配置 / switchMode 对账）。
///
/// Polaris 用三个独立布尔/字段（restartPending / pendingForceRestartConfig / pendingSwitchConfig），
/// 本 crate 不耦合 UserConfig 类型，故泛化成「待决变更是否存在」+ 调用方持有的不透明载荷 id。
/// 上层用 id 关联到真正的 config 快照——本模块只管「是否要排空 / 是否要丢弃」的时序不变式。
#[derive(Debug, Default, Clone)]
pub struct PendingSnapshot {
    /// 去抖重启待决（restartPending，:1573）。
    pub restart_pending: bool,
    /// 强制重启配置快照 id（pendingForceRestartConfig，H-1 栈式 stale 快照防护）。
    /// `Some` 表示有一条「必须用这份 config 重启」的待决项；排空时调用方据此取最新 config。
    pub force_restart_id: Option<u64>,
    /// switchMode 对账待决（pendingSwitchConfig，bug#5）。
    pub switch_id: Option<u64>,
}

impl PendingSnapshot {
    /// 全空（无任何待决）。
    pub fn is_empty(&self) -> bool {
        !self.restart_pending && self.force_restart_id.is_none() && self.switch_id.is_none()
    }
}

/// 终态 stop 丢弃的待决项（endLifecycleOp kind=stop 分支返回，便于上层观测丢弃了什么）。
#[derive(Debug, Default, Clone)]
pub struct StopDiscard {
    pub discarded_restart: bool,
    pub discarded_force_restart_id: Option<u64>,
    pub discarded_switch_id: Option<u64>,
}

/// depth 归 0 排空时返回的动作指令（endLifecycleOp kind=start/restart 分支，:1542-1557）。
///
/// 调用方据此决定排空动作的顺序：先重放 switch（其内部分流热切/重启），再排空尾随重启（与 switch 的重启
/// 经去抖天然合并为一次）。对应 TS 的 `void this.switchMode(...)` + `scheduleDebouncedRestart()`。
#[derive(Debug, Default, Clone)]
pub struct PendingDrain {
    /// The lifecycle generation observed when the gate drained.
    pub generation: u64,
    /// 待重放的 switchMode config id（如有）。
    pub replay_switch_id: Option<u64>,
    /// 是否须排空一次尾随重启。
    pub schedule_restart: bool,
}

/// 生命周期单飞守卫（lifecycle_depth 引用计数 + 世代 token + pending 暂存）。
///
/// 全状态经 [`Mutex`] 保护，begin/end/bump/pending 操作同步、无 await——与 TS 单线程语义对齐
/// （Polaris 主线程同步 begin/end，await 仅发生在 begin/end 之间）。
#[derive(Debug, Default)]
pub struct LifecycleGate {
    // Lock order for a generation publication is publication -> external
    // runtime state locks -> inner. All generation writers acquire publication
    // first, so a caller may commit status under inner, release inner and its
    // state locks, then synchronously emit while still holding publication.
    // Ordinary generation readers only take inner and remain callable by an
    // event listener during that emission.
    publication: Mutex<()>,
    inner: Mutex<Inner>,
    // Writers publish the new generation under both locks after updating Inner.
    generation: AtomicU64,
}

/// A non-forgeable, synchronous proof that a lifecycle generation remains
/// current. It holds the gate lock until the caller's closure returns. Never
/// await, call another gate method, or perform IPC while holding this guard.
pub struct LiveClaimGuard<'a> {
    gate: &'a LifecycleGate,
    inner: std::sync::MutexGuard<'a, Inner>,
}

impl LiveClaimGuard<'_> {
    /// The guard is valid only for the gate that minted it.
    pub fn belongs_to(&self, gate: &LifecycleGate) -> bool {
        std::ptr::eq(self.gate, gate)
    }

    pub fn generation(&self) -> u64 {
        self.gate.load_generation()
    }

    pub fn is_busy(&self) -> bool {
        self.inner.depth > 0
    }

    pub fn owner(&self) -> Option<LifecycleKind> {
        self.inner.generation_owner
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// 引用计数（重入：restart 内嵌 stop+start 时 depth=2，:1519-1521）。
    depth: u32,
    /// 最后一次起停世代认领者；旧 restart 收尾须沿用最新意图。
    generation_owner: Option<LifecycleKind>,
    pending: PendingSnapshot,
}

impl LifecycleGate {
    /// Serialize a synchronous status/error publication with every generation
    /// claim. Never claim/bump/try_begin_restart while holding this guard; the
    /// publisher should release its own state locks before calling listeners.
    pub fn lock_generation_publication(&self) -> std::sync::MutexGuard<'_, ()> {
        self.publication
            .lock()
            .expect("lifecycle publication lock poisoned")
    }

    /// A saved writer must not wait for publication while it owns the config mutex.
    pub fn try_lock_generation_publication(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        self.publication.try_lock().ok()
    }

    /// Recheck a generation and execute one synchronous commit under the same
    /// lock as Stop/Start claims. The closure may take the config write lock
    /// and durably rename its document, but must not await or reenter this gate.
    pub fn with_current_generation<T>(
        &self,
        expected: u64,
        commit: impl FnOnce(&LiveClaimGuard<'_>) -> T,
    ) -> Option<T> {
        let inner = self.inner.lock().expect("lifecycle lock poisoned");
        if self.load_generation() != expected {
            return None;
        }
        let live = LiveClaimGuard { gate: self, inner };
        Some(commit(&live))
    }

    /// 进入一次 lifecycle 操作（beginLifecycleOp，:1522）。depth += 1。
    pub fn begin(&self) {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        g.depth += 1;
    }

    /// 退出一次 lifecycle 操作（endLifecycleOp，:1533）。
    ///
    /// depth -= 1（clamp 0）。仅在回到 idle（depth=0）时处理 pending：
    /// - kind=Stop → 丢弃全部 pending（停止优先），返回 [`StopDiscard`]。
    /// - kind=Start/Restart → 排空一次（重放 switch + 调度重启），返回 [`PendingDrain`]。
    ///
    /// depth>0（仍在更外层操作内）→ 返回 `StillBusy`，留给最外层。
    pub fn end(&self, kind: LifecycleKind) -> LifecycleEndResult {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        self.end_locked(&mut g, kind)
    }

    /// 被新起停接管的旧 restart 退出时，以最新世代的 Stop 意图决定是否丢弃 pending。
    /// 判定与 depth 归零同锁，不能让新 start 插在「读 owner → end」之间。
    pub fn end_restart_after(&self, owned_generation: Option<u64>) -> LifecycleEndResult {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        let superseded = owned_generation.is_none_or(|owned| owned != self.load_generation());
        let kind = if superseded && g.generation_owner == Some(LifecycleKind::Stop) {
            LifecycleKind::Stop
        } else {
            LifecycleKind::Restart
        };
        self.end_locked(&mut g, kind)
    }

    fn end_locked(&self, g: &mut Inner, kind: LifecycleKind) -> LifecycleEndResult {
        g.depth = g.depth.saturating_sub(1);
        if g.depth > 0 {
            return LifecycleEndResult::StillBusy(g.depth);
        }
        // depth 归 0。
        match kind {
            LifecycleKind::Stop => {
                let snap = std::mem::take(&mut g.pending);
                LifecycleEndResult::Stopped(StopDiscard {
                    discarded_restart: snap.restart_pending,
                    discarded_force_restart_id: snap.force_restart_id,
                    discarded_switch_id: snap.switch_id,
                })
            }
            LifecycleKind::Start | LifecycleKind::Restart => {
                let restart_pending = std::mem::take(&mut g.pending.restart_pending);
                LifecycleEndResult::Drained(PendingDrain {
                    generation: self.load_generation(),
                    replay_switch_id: g.pending.switch_id.take(),
                    // The next timer claims the exact force id; a Stop still discards it.
                    schedule_restart: restart_pending || g.pending.force_restart_id.is_some(),
                })
            }
        }
    }

    /// 生命周期世代 +1（start()/stop() 入口，:632/:1347）。返回新世代值。
    pub fn bump_generation(&self) -> u64 {
        let _publication = self.lock_generation_publication();
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        g.generation_owner = None;
        self.advance_generation()
    }

    /// 同锁认领新世代。`expected` 有值时，旧 restart 只能在旧 stop 世代仍当权时接续 start。
    pub fn claim_generation(&self, expected: Option<u64>, owner: LifecycleKind) -> Option<u64> {
        let _publication = self.lock_generation_publication();
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        if expected.is_some_and(|expected| expected != self.load_generation()) {
            return None;
        }
        g.generation_owner = Some(owner);
        Some(self.advance_generation())
    }

    /// Atomically claim a debounced restart and enter its outer lifecycle scope. A competing
    /// lifecycle operation cannot enter between the generation check and `begin`. If already
    /// busy, leave one trailing restart for the current owner to drain.
    pub fn try_begin_restart(
        &self,
        expected_generation: u64,
        force_id: Option<u64>,
    ) -> Option<u64> {
        let _publication = self.lock_generation_publication();
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        if self.load_generation() != expected_generation
            || g.generation_owner == Some(LifecycleKind::Stop)
            || g.pending.force_restart_id != force_id
        {
            return None;
        }
        if g.depth != 0 {
            g.pending.restart_pending = true;
            return None;
        }
        g.pending.force_restart_id = None;
        // This is an owned restart, even though its first leg stops the old core. Only a
        // separate explicit Stop claim may turn its final receipt into NotRunning and discard
        // pending work; the transient stop leg remains nested under this outer restart.
        g.generation_owner = Some(LifecycleKind::Restart);
        g.depth = 1;
        Some(self.advance_generation())
    }

    fn advance_generation(&self) -> u64 {
        self.generation
            .fetch_add(1, Ordering::Release)
            .wrapping_add(1)
    }

    fn load_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// 当前世代（供 readiness/recovery 比对让位，:4522/5960）。
    pub fn generation(&self) -> u64 {
        let _inner = self.inner.lock().expect("lifecycle lock poisoned");
        self.load_generation()
    }

    /// Nonblocking observation for a foreign controller's mutation guard.
    /// Contention or poison is unknown and must not authorize a stale mutation.
    pub fn try_generation(&self) -> Option<u64> {
        let _inner = self.inner.try_lock().ok()?;
        Some(self.load_generation())
    }

    /// Check only the generation under a controller that serializes its own mutations.
    /// A read of lifecycle state must not prevent the current owner from restoring it.
    pub fn is_current_for_controller(&self, expected: u64) -> bool {
        self.load_generation() == expected && !self.inner.is_poisoned()
    }

    /// Observe generation and activity under the same nonblocking claim.
    pub fn try_generation_activity(&self) -> Option<(u64, bool)> {
        let inner = self.inner.try_lock().ok()?;
        Some((self.load_generation(), inner.depth > 0))
    }

    /// Observe a stable idle generation without waiting under a saved writer.
    pub fn try_idle_generation(&self) -> Option<u64> {
        self.try_generation_activity()
            .and_then(|(generation, busy)| (!busy).then_some(generation))
    }

    /// Read the generation, last claimant, and active lifecycle state together.
    pub fn generation_state(&self) -> (u64, Option<LifecycleKind>, bool) {
        let g = self.inner.lock().expect("lifecycle lock poisoned");
        (self.load_generation(), g.generation_owner, g.depth > 0)
    }

    /// 是否有 lifecycle 操作在飞（isLifecycleBusy，:1561）。
    pub fn is_busy(&self) -> bool {
        self.inner.lock().expect("lifecycle lock poisoned").depth > 0
    }

    /// 当前 depth（测试/诊断用）。
    pub fn depth(&self) -> u32 {
        self.inner.lock().expect("lifecycle lock poisoned").depth
    }

    /// 置去抖重启待决（scheduleDebouncedRestart trailing 命中且 depth>0，:1579-1581）。
    pub fn set_restart_pending(&self) {
        self.inner
            .lock()
            .expect("lifecycle lock poisoned")
            .pending
            .restart_pending = true;
    }

    /// 置强制重启配置快照 id（pendingForceRestartConfig，H-1 #4）。
    /// 调用方须保证 id 指向「最新 config」（非结构腿更新 currentConfig 后同步刷新；结构腿清 None）。
    pub fn set_force_restart(&self, config_id: u64) {
        self.inner
            .lock()
            .expect("lifecycle lock poisoned")
            .pending
            .force_restart_id = Some(config_id);
    }

    /// 仅当前起停世代仍当权且没有 lifecycle 操作在飞时认领尾随重启。
    /// selector PUT 失败可能与用户 Stop 交错，不能在旧腿失败后无条件给新世代挂重启。
    pub fn set_force_restart_if_current(&self, expected_generation: u64, config_id: u64) -> bool {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        if self.load_generation() != expected_generation || g.depth != 0 {
            return false;
        }
        g.pending.force_restart_id = Some(config_id);
        true
    }

    /// 清强制重启快照（结构性重启腿：newer 胜，:1894-1895）。
    pub fn clear_force_restart(&self) {
        self.inner
            .lock()
            .expect("lifecycle lock poisoned")
            .pending
            .force_restart_id = None;
    }

    /// 置 switchMode 对账待决（pendingSwitchConfig，bug#5）。
    pub fn set_switch_pending(&self, config_id: u64) {
        self.inner
            .lock()
            .expect("lifecycle lock poisoned")
            .pending
            .switch_id = Some(config_id);
    }

    /// 快照当前 pending（诊断用）。
    pub fn pending(&self) -> PendingSnapshot {
        self.inner
            .lock()
            .expect("lifecycle lock poisoned")
            .pending
            .clone()
    }

    /// 去抖重启守卫顺序门（scheduleDebouncedRestart trailing 回调，:1573-1600）。
    ///
    /// **必须先判 depth>0**（置 pending 返回 [`DebouncedDecision::Defer`]），再判核是否已停
    /// （返回 [`DebouncedDecision::CoreStopped`]，调用方须清 force-restart 快照），最后才返回
    /// [`DebouncedDecision::Proceed`]（执行重启）。顺序颠倒即回归 H-1 丢重启（#3）。
    ///
    /// `core_running`：当前核是否运行（singboxProcess||singboxPid 非空）。
    ///
    /// # `Proceed` **消费** `force_restart_id`（不是只读一眼）
    ///
    /// 返回 `Proceed` 的语义是「这条待决重启现在就被执行」——调用方紧接着真去重启。把 id 留在
    /// pending 里会让它在同一条腿上被数第二遍：执行中 depth>0，重启收尾 [`end`](Self::end)`(Restart)`
    /// 在 depth 归 0 时看见 `force_restart_id.is_some()` → [`PendingDrain::schedule_restart`] 为真
    /// → 再排一次整核重启。实测（陈先生 2026-07-30 真机）：每点一次「立即应用」核重启两遍
    /// （「排空一次尾随重启」紧跟在首次就绪之后），代价是 TUN 出口再夺一次、DNS 再接管一次、
    /// 旧连接再 RST 一次、解锁检测因 epoch 变丢弃整轮结果。
    ///
    /// **只消费 `force_restart_id`，不动 `restart_pending`**：后者只由「depth>0 时 trailing 命中」
    /// 这一条腿置（下方 `Defer`），而那条腿必然经 `end()` 的 `mem::take` 排空后才可能再见 depth=0
    /// —— 到 `Proceed` 时它恒为假，写它是无因果的多余动作。`switch_id` 属另一根轴（switch 重放，
    /// 不是重启），一律不碰。
    pub fn debounced_restart_decision(&self, core_running: bool) -> DebouncedDecision {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        let decision = Self::debounced_restart_decision_locked(&mut g, core_running);
        if matches!(decision, DebouncedDecision::Proceed(_)) {
            g.pending.force_restart_id = None;
        }
        decision
    }

    /// A timer observes the force id. It remains pending until its active callback claims
    /// the same id and generation, so replacement timers can carry it forward.
    pub fn debounced_restart_decision_if_current(
        &self,
        expected_generation: u64,
        core_running: bool,
    ) -> Option<DebouncedDecision> {
        let mut g = self.inner.lock().expect("lifecycle lock poisoned");
        if self.load_generation() != expected_generation {
            return None;
        }
        Some(Self::debounced_restart_decision_locked(
            &mut g,
            core_running,
        ))
    }

    fn debounced_restart_decision_locked(g: &mut Inner, core_running: bool) -> DebouncedDecision {
        // 1. depth>0 → 置 pending，由 end 排空（#1/#3，顺序不可颠倒）。
        if g.depth > 0 {
            g.pending.restart_pending = true;
            return DebouncedDecision::Defer;
        }
        // 2. 核已停 → 清 force-restart 快照（H-1：陈旧快照勿被后续去抖消费）。
        if !core_running {
            g.pending.force_restart_id = None;
            return DebouncedDecision::CoreStopped;
        }
        DebouncedDecision::Proceed(g.pending.force_restart_id)
    }
}

/// end() 返回值（depth 仍 >0 / 终态停止丢弃 / 排空排空一次）。
#[derive(Debug, Clone)]
pub enum LifecycleEndResult {
    /// depth 仍 >0（在更外层操作内），未处理 pending。
    StillBusy(u32),
    /// kind=Stop 终态：丢弃了这些 pending（停止优先）。
    Stopped(StopDiscard),
    /// kind=Start/Restart 且 depth 归 0：排空这些待决（可能为空集）。
    Drained(PendingDrain),
}

/// 去抖重启 trailing 决策（#3 顺序门）。
#[derive(Debug, Clone)]
pub enum DebouncedDecision {
    /// depth>0 → 置 pending 待排空（已置 restart_pending=true）。
    Defer,
    /// depth=0 但核已停 → 清 force-restart 快照，不重启。
    CoreStopped,
    /// 可执行重启：Option<force_restart_id>（Some=必须用该 config；None=用 currentConfig）。
    Proceed(Option<u64>),
}

#[cfg(test)]
mod tests;
