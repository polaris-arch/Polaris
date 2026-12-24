//! Unlock invalidation and exit IP or network recovery refresh scheduling.

use super::ProxyRuntime;

impl ProxyRuntime {
    /// Revoke the previous exit's unlock results and schedule the next applicable probe.
    pub(crate) fn invalidate_unlock_cache(&self, running: bool, exit_blocked: bool) {
        self.notify_native_service(super::NativeServiceEvent::UnlockInvalidation {
            running,
            exit_blocked,
        });
    }

    /// **出口 IP / 延迟自动重探（核 start/stop/热切）**：出口换了一次 ⇒ 状态栏出口 IP 与其下游的伴测
    /// 延迟都须重探。经 [`ProxyErrorEmitter::schedule_exit_ip_refresh`](super::ProxyErrorEmitter::schedule_exit_ip_refresh) 收口（排程 + 检测中占位 + 探测
    /// 广播三合一）。emitter 未接线（单测 / setup 前极早期）→ 静默跳过，绝不打断起停本身（同
    /// [`invalidate_unlock_cache`] 范式）。
    ///
    /// 对齐 上游 `IpInfoService` 的事件驱动触发表；**不引入周期轮询**（上游 也没有）。
    ///
    /// [`invalidate_unlock_cache`]: Self::invalidate_unlock_cache
    pub(super) fn schedule_exit_ip_refresh(&self, running: bool) {
        #[cfg(mobile)]
        if self.notify_native_service(super::NativeServiceEvent::RefreshExit(running)) {
            return;
        }
        if let Some(emitter) = self.error_emitter.get() {
            emitter.schedule_exit_ip_refresh(running);
        }
    }

    /// OS 网络变化后的恢复探测。事件源只负责报告「网络拓扑变了」，是否真的恢复由出口探测判定；
    /// 能力检测也只在恢复/出口变化/旧快照低置信时重跑。
    #[cfg(any(desktop, test))]
    pub(super) fn schedule_network_recovery_refresh(&self) {
        if let Some(emitter) = self.error_emitter.get() {
            emitter.schedule_network_recovery_refresh();
        }
    }

    /// **R2 出口无效终态**：经 [`ProxyErrorEmitter::mark_exit_blocked`](super::ProxyErrorEmitter::mark_exit_blocked) 把出口 IP 快照落成「出口无效」
    /// （无探测、即时）。emitter 未接线 → 静默跳过（同 [`invalidate_unlock_cache`] 范式）。
    ///
    /// [`invalidate_unlock_cache`]: Self::invalidate_unlock_cache
    pub(super) fn mark_exit_blocked(&self, reason: &str) {
        #[cfg(mobile)]
        if self.notify_native_service(super::NativeServiceEvent::ExitBlocked(reason.to_owned())) {
            return;
        }
        if let Some(emitter) = self.error_emitter.get() {
            emitter.mark_exit_blocked(reason);
        }
    }
}
