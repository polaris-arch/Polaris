//! Native activity and traffic observations share one worker per Core source.
//! Connection frames build an authoritative census and bounded closed history.
//! Status is observed on demand and measured over actual sampling intervals.
//! iOS reads the PacketTunnel's own history with its session and cursor checks.

#![forbid(unsafe_code)]

use std::time::Duration;

/// `SubscribeStatus` 请求里的 `interval`（纳秒）—— **服务端推 Status 帧的节奏**。
///
/// 取 1s：一帧 Status 就是 StatusBar 上那五个数字，而它们是「秒级平均」的语义。推得更勤只会放大
/// 内核累计字节的采样抖动（速率读数更跳而不是更准），并让渲染端按同样的频率白重渲。
///
/// ⚠️ **本值不参与速率计算**，别把它当分母：服务端 `interval <= 0` 会兜底成 1s，且实际间隔含
/// ticker 调度抖动，wire 上也不回传实际值。速率的分母恒是 [`StatsAggregator::on_status`](polaris_stats_engine::StatsAggregator::on_status) 的
/// **实测 Δt**（见该方法文档）。本值改成 500ms 或 2s，速率读数都仍然正确。
#[cfg(not(target_os = "android"))]
const STATS_STREAM_INTERVAL_NS: i64 = 1_000_000_000;

/// 已结束连接只保留最近 1000 条，对齐 sing-box 重置帧能重放的历史上限。
/// 再高只在本进程期间有效，连接流重订后无法补回，反而会制造不一致。
const MAX_CLOSED_HISTORY: usize = 1_000;

/// Requested interval for per-connection traffic counters. New and closed
/// connections arrive independently of this ticker.
#[cfg(not(target_os = "android"))]
const CONNECTIONS_STREAM_INTERVAL_NS: i64 = 1_000_000_000;

/// Bounded recheck for generation and visibility while a source is parked.
const PARK_RECHECK_INTERVAL: Duration = Duration::from_secs(1);

mod desktop_mailbox;
mod gate;
mod projection;
#[cfg(desktop)]
pub(crate) use projection::ClosedHistory as DashboardClosedHistory;
pub(crate) mod relay;
/// 两条长驻流的传输层与它**唯一**的平台分叉（桌面 daemon gRPC / Android libbox 命令通道）。
mod source;
mod subscription;

/// Desktop status delivery follows the displayed main window, not focus.
/// A hidden window does not need another native query. The host retains its
/// error policy and observes the actual window on its own UI thread.
#[cfg(any(desktop, test))]
pub(crate) fn main_window_status_visibility<E>(
    visible: bool,
    read_minimized: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    if visible {
        read_minimized().map(|minimized| !minimized)
    } else {
        Ok(false)
    }
}

#[cfg(any(desktop, target_os = "android"))]
pub use source::NativeRateObservation;
pub use subscription::StatsRelay;
#[cfg(desktop)]
pub(crate) use subscription::{
    DashboardCoreStatus, NativeActivityLease as DesktopActivityLease,
    NativeStatsLease as DesktopStatsLease,
};
#[cfg(mobile)]
pub(crate) use subscription::{
    NativeActivityLease as NativeMobileActivityLease, NativeStatsLease as NativeMobileStatsLease,
};

/// Read the clock used by the Android bridge when it observes a Status frame.
#[cfg(target_os = "android")]
pub(crate) fn native_mobile_rate_now_ms() -> Option<u64> {
    let now = nix::time::clock_gettime(nix::time::ClockId::CLOCK_BOOTTIME).ok()?;
    let seconds = u64::try_from(now.tv_sec()).ok()?;
    let nanos = u64::try_from(now.tv_nsec()).ok()?;
    seconds.checked_mul(1_000)?.checked_add(nanos / 1_000_000)
}

#[cfg(test)]
mod tests;
