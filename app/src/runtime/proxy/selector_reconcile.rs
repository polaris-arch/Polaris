//! Selector 意图与后台对账单飞的状态 owner。
//!
//! 这里只拥有与业务 I/O 正交的协调状态：用户意图代次、必须重申的脏位、以及
//! worker/pending 的无缝交接。真实 gRPC/config/lifecycle 事务仍由 [`ProxyRuntime`]
//! 持有；它们消费本 owner 给出的所有权事实，不另存一份协调状态。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Notify;

use super::ProxyRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitSelectionSource {
    Renderer,
    #[cfg(any(desktop, test))]
    NativeMenu {
        action_key: &'static str,
    },
    #[cfg(desktop)]
    TrayOverlay {
        presentation_id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectorReconcileOutcome {
    Applied,
    Converged,
    Superseded,
    NotEligible,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SelectorReconcileRequest {
    pub(super) generation: u64,
    pub(super) intent_generation: u64,
}

/// `active` 与最新 `pending` 共用一把锁，关闭「旧 worker 决定退出、新请求观测
/// 到仍 active 而被吞」的交接窗口。
#[derive(Debug, Default)]
struct WorkerState {
    active: bool,
    pending: Option<SelectorReconcileRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AutomaticSelection {
    generation: u64,
    intent: u64,
    revision: u64,
    server_id: String,
    source: ExitSelectionSource,
}

pub(crate) struct AutomaticSelectionGuard<'a> {
    runtime: &'a ProxyRuntime,
    owner: AutomaticSelection,
    committed: bool,
}

impl AutomaticSelectionGuard<'_> {
    pub(crate) fn mark_committed(&mut self) {
        self.committed = true;
    }
}

impl Drop for AutomaticSelectionGuard<'_> {
    fn drop(&mut self) {
        let removed = self
            .runtime
            .selector_reconcile
            .automatic_selection
            .lock()
            .is_ok_and(|mut active| {
                if active.as_ref() == Some(&self.owner) {
                    *active = None;
                    true
                } else {
                    false
                }
            });
        // An unsuccessful write drops its provisional owner under ConfigManager's
        // writer lock. Only a published write may emit a new public diff here.
        if removed && self.committed {
            self.runtime.push_pending_changes();
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct SelectorReconcileOwner {
    intent_generation: AtomicU64,
    /// Serializes intent publication with a selected-only timer's lifecycle claim. The claim
    /// closure may take only the pending-snapshot and lifecycle locks; it must never read D.
    intent_claim: Mutex<()>,
    automatic_selection: Mutex<Option<AutomaticSelection>>,
    required: AtomicBool,
    /// One past the last core generation whose `proxy-selector` App wrote and read back. Core
    /// replays the cached choice at start, so a new generation is uncalibrated until then.
    calibrated_generation: AtomicU64,
    /// One past the last core generation whose startup reassert has finished, in any outcome.
    reasserted_generation: AtomicU64,
    reasserted: Notify,
    worker: Mutex<WorkerState>,
    wake: Notify,
}

impl SelectorReconcileOwner {
    /// 同一目标被再选一次也是新意图；所有权不能只靠目标 id 推断。
    pub(super) fn register_intent(&self) -> u64 {
        let _claim = self
            .intent_claim
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.intent_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1)
    }

    pub(super) fn with_intent_claim<T>(&self, claim: impl FnOnce(u64) -> T) -> T {
        let _guard = self
            .intent_claim
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        claim(self.intent_generation())
    }

    /// Reserve the successor under the saved writer and keep intent publication
    /// fenced until the caller's synchronous commit settles.
    pub(super) fn try_register_intent(
        &self,
        expected: u64,
    ) -> Option<(std::sync::MutexGuard<'_, ()>, u64)> {
        let claim = self.intent_claim.try_lock().ok()?;
        if self.intent_generation() != expected {
            return None;
        }
        let next = expected.wrapping_add(1);
        self.intent_generation.store(next, Ordering::SeqCst);
        Some((claim, next))
    }

    pub(super) fn try_with_intent_claim<T>(&self, claim: impl FnOnce(u64) -> T) -> Option<T> {
        let _guard = self.intent_claim.try_lock().ok()?;
        Some(claim(self.intent_generation()))
    }

    pub(super) fn intent_generation(&self) -> u64 {
        self.intent_generation.load(Ordering::SeqCst)
    }

    pub(super) fn is_required(&self) -> bool {
        self.required.load(Ordering::SeqCst)
    }

    pub(super) fn mark_required(&self) {
        self.required.store(true, Ordering::SeqCst);
    }

    pub(super) fn clear_required(&self) {
        self.required.store(false, Ordering::SeqCst);
    }

    pub(super) fn mark_calibrated(&self, generation: u64) {
        self.calibrated_generation
            .fetch_max(generation.wrapping_add(1), Ordering::SeqCst);
    }

    pub(super) fn is_calibrated(&self, generation: u64) -> bool {
        self.calibrated_generation.load(Ordering::SeqCst) == generation.wrapping_add(1)
    }

    pub(super) fn mark_reasserted(&self, generation: u64) {
        self.reasserted_generation
            .fetch_max(generation.wrapping_add(1), Ordering::SeqCst);
        self.reasserted.notify_waiters();
    }

    /// Returns once `generation` (or a later one) has finished its startup reassert.
    pub(super) async fn wait_reasserted(&self, generation: u64) {
        loop {
            let notified = self.reasserted.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.reasserted_generation.load(Ordering::SeqCst) > generation {
                return;
            }
            notified.await;
        }
    }

    /// 登记最新请求；返回 `true` 表示调用方取得 worker 启动权。
    pub(super) fn enqueue(&self, request: SelectorReconcileRequest) -> bool {
        let mut state = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending = Some(request);
        if state.active {
            drop(state);
            self.wake.notify_one();
            false
        } else {
            state.active = true;
            true
        }
    }

    /// pending 优先于旧请求重试；都没有时在同一临界区释放 worker 所有权。
    pub(super) fn take_latest_or_finish(
        &self,
        retry: Option<SelectorReconcileRequest>,
    ) -> Option<SelectorReconcileRequest> {
        let mut state = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(request) = state.pending.take().or(retry) {
            return Some(request);
        }
        state.active = false;
        None
    }

    /// panic/取消兜底：释放 worker 所有权并取走期间到达的最新请求。
    pub(super) fn abort_active(&self) -> Option<SelectorReconcileRequest> {
        let mut state = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active = false;
        state.pending.take()
    }

    /// 新请求可以立即打断旧请求的退避；`Notify` 保存单 permit，不会丢等待窗口。
    pub(super) async fn wait_for_retry_or_newer(&self, delay: Duration) -> bool {
        tokio::select! {
            () = tokio::time::sleep(delay) => false,
            () = self.wake.notified() => true,
        }
    }
}

impl ProxyRuntime {
    /// 声明一次新的 selector 配置意图并返回其所有权代次。调用点必须在对应配置
    /// 写事务内（显式 `server:switch`）或紧邻落盘后的广播入口调用，才能让同目标
    /// 的两次选择仍可区分先后。
    pub(crate) fn register_selector_intent(&self) -> u64 {
        self.selector_reconcile.register_intent()
    }

    pub(crate) fn selector_intent_is_current(&self, intent_generation: u64) -> bool {
        self.selector_reconcile.intent_generation() == intent_generation
    }

    /// Sample before entering the config writer. A lifecycle claim can itself
    /// take the writer, so their locks cannot be acquired in reverse order.
    pub(crate) fn automatic_selection_generation(&self) -> Option<u64> {
        let generation = self.core_generation();
        (!self.gate.is_busy() && self.core_running()).then_some(generation)
    }

    /// Register against the next revision inside the config writer. Pending
    /// observation rechecks the sampled generation against the live core.
    pub(crate) fn own_automatic_selection(
        &self,
        server_id: &str,
        intent: u64,
        generation: Option<u64>,
        source: ExitSelectionSource,
    ) -> Option<AutomaticSelectionGuard<'_>> {
        let generation = generation?;
        if !self.selector_intent_is_current(intent) {
            return None;
        }
        let owner = AutomaticSelection {
            generation,
            intent,
            revision: self.config.saved_revision().checked_add(1)?,
            server_id: server_id.to_owned(),
            source,
        };
        *self.selector_reconcile.automatic_selection.lock().ok()? = Some(owner.clone());
        Some(AutomaticSelectionGuard {
            runtime: self,
            owner,
            committed: false,
        })
    }

    pub(super) fn executing_automatic_selection(
        &self,
        server_id: &str,
        revision: u64,
    ) -> Option<ExitSelectionSource> {
        let generation = self.core_generation();
        if self.gate.is_busy() || !self.core_running() {
            return None;
        }
        let (intent, source) = self
            .selector_reconcile
            .automatic_selection
            .lock()
            .ok()
            .and_then(|active| {
                active
                    .as_ref()
                    .filter(|owner| {
                        owner.revision == revision
                            && owner.server_id == server_id
                            && generation == owner.generation
                    })
                    .map(|owner| (owner.intent, owner.source))
            })?;
        (self.selector_intent_is_current(intent) && self.config.saved_revision() == revision)
            .then_some(source)
    }
}

#[cfg(test)]
mod tests;
