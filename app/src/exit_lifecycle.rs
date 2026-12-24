//! 进程级正常退出协调。所有可控桌面退出先关闭 Start admission，再确认本地 owner 全量收口。
//! 准备失败保留 custody 与运行时；只有持有 Ready 才能提交退出、重启或 detached 安装。
//! 崩溃、强杀及平台直接终止不在此门的保证范围内。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
#[cfg(desktop)]
use std::time::Duration;

#[cfg(desktop)]
use async_trait::async_trait;
#[cfg(desktop)]
use tokio::sync::{Mutex, OwnedMutexGuard};

#[cfg(not(target_os = "ios"))]
use crate::runtime::AppRuntime;

#[cfg(desktop)]
const EXIT_PREPARE_BUDGET: Duration = Duration::from_secs(15);

#[cfg(desktop)]
const COMMITTING: u8 = 1;
const FINISHED: u8 = 2;

#[cfg(desktop)]
type RuntimeIdentity = [usize; 3];

#[cfg(desktop)]
#[derive(Default)]
enum ExitPhase {
    #[default]
    Pending,
    Ready(RuntimeIdentity),
    Committed,
}

#[derive(Default)]
pub(crate) struct ExitCleanupState {
    #[cfg(desktop)]
    phase: Arc<Mutex<ExitPhase>>,
    progress: Arc<AtomicU8>,
}

impl ExitCleanupState {
    /// Once committed to exit, the host stops admitting new window work.
    pub(crate) fn is_committed(&self) -> bool {
        self.progress.load(Ordering::SeqCst) != 0
    }

    #[cfg(desktop)]
    /// OS acknowledgement and lease release require completed commit effects.
    pub(crate) fn is_finished(&self) -> bool {
        self.progress.load(Ordering::SeqCst) == FINISHED
    }

    #[cfg(desktop)]
    pub(crate) async fn wait_for_commit(&self) -> bool {
        if self.is_committed() && !self.is_finished() {
            // The Ready holder owns this lock through the synchronous commit effects.
            let _phase = self.phase.lock().await;
        }
        self.is_finished()
    }
}

/// 私有构造、绑定实际 runtime，且从准备成功到外部动作完成始终持有协调锁。
/// 安装脚本 spawn 失败时 drop 只释放锁，Ready 与永久关闭的 admission 仍保留供重试。
#[cfg(desktop)]
pub(crate) struct DesktopExitReady {
    phase: OwnedMutexGuard<ExitPhase>,
    progress: Arc<AtomicU8>,
    runtime: RuntimeIdentity,
}

#[cfg(desktop)]
#[async_trait]
trait ExitPorts: Sync {
    fn identity(&self) -> RuntimeIdentity;
    fn fence_main(&self) -> Result<(), String>;
    fn fence_login(&self) -> Result<(), String>;
    fn fence_temp(&self) -> Result<(), String>;
    fn fence_check(&self) -> Result<(), String>;
    async fn drain_main(&self) -> Result<(), String>;
    async fn drain_login(&self) -> Result<(), String>;
    async fn drain_temp(&self) -> Result<(), String>;
    async fn drain_check(&self) -> Result<(), String>;
}

#[cfg(desktop)]
fn fence_all(ports: &impl ExitPorts) -> Result<(), String> {
    // 即使第一条失败，也必须尝试关闭其它 admission；这里没有任何 await。
    let results = [
        ports.fence_main(),
        ports.fence_login(),
        ports.fence_temp(),
        ports.fence_check(),
    ];
    collect_errors(results)
}

#[cfg(desktop)]
fn collect_errors<const N: usize>(results: [Result<(), String>; N]) -> Result<(), String> {
    let errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(desktop)]
impl ExitCleanupState {
    async fn prepare(
        &self,
        ports: &impl ExitPorts,
        budget: Duration,
    ) -> Result<DesktopExitReady, String> {
        fence_all(ports)?;
        let runtime = ports.identity();
        tokio::time::timeout(budget, async {
            let mut phase = self.phase.clone().lock_owned().await;
            match &*phase {
                ExitPhase::Committed => return Err("退出已提交".into()),
                ExitPhase::Ready(ready_runtime) if *ready_runtime != runtime => {
                    return Err("退出凭据与当前运行时不匹配".into());
                }
                ExitPhase::Ready(_) => {}
                ExitPhase::Pending => {
                    // 每个 owner 都得到 drain 机会；任何 Pending/Unknown/Err 均不能产 Ready。
                    let (main, login, temp, check) = tokio::join!(
                        ports.drain_main(),
                        ports.drain_login(),
                        ports.drain_temp(),
                        ports.drain_check()
                    );
                    collect_errors([main, login, temp, check])?;
                    *phase = ExitPhase::Ready(runtime);
                }
            }
            Ok(DesktopExitReady {
                phase,
                progress: self.progress.clone(),
                runtime,
            })
        })
        .await
        .map_err(|_| "等待本地内核关闭超时".to_string())?
    }

    /// Execute normal Quit on one already-selected owner. The post-commit
    /// effects run only after all owners have drained and the fresh identity
    /// still matches the private Ready receipt.
    async fn request_quit_with(
        &self,
        ports: &impl ExitPorts,
        budget: Duration,
        on_committed: impl FnOnce(),
    ) -> Result<(), String> {
        let ready = self.prepare(ports, budget).await?;
        ready.commit(ports.identity(), on_committed)
    }
}

#[cfg(desktop)]
impl DesktopExitReady {
    /// A normal quit may defer restoring a disabled network service. Full
    /// removal would delete the only copy of its proxy or DNS settings.
    pub(crate) fn for_uninstall(mut self, config_dir: &std::path::Path) -> Result<Self, String> {
        let error = match crate::desktop_profile_transfer::pending_takeover(config_dir) {
            Ok(false) => return Ok(self),
            Ok(true) => "系统代理或 DNS 仍有待恢复的设置".to_owned(),
            Err(e) => format!("无法核对系统网络恢复记录（{e}）"),
        };
        // A retry after re-enabling the service must run the owners' restore
        // paths again, even in the same application process.
        *self.phase = ExitPhase::Pending;
        Err(error)
    }

    fn commit(mut self, runtime: RuntimeIdentity, commit: impl FnOnce()) -> Result<(), String> {
        if runtime != self.runtime
            || !matches!(&*self.phase, ExitPhase::Ready(id) if *id == runtime)
        {
            return Err("退出凭据失效".into());
        }
        *self.phase = ExitPhase::Committed;
        // Close UI admission immediately. OS acknowledgement and lease release
        // must wait for the subscription shutdown, marker and restart handoff.
        self.progress.store(COMMITTING, Ordering::SeqCst);
        commit();
        self.progress.store(FINISHED, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct DesktopExitPorts<'a> {
    runtime: &'a AppRuntime,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl<'a> DesktopExitPorts<'a> {
    fn from_runtime(runtime: &'a AppRuntime) -> Self {
        Self { runtime }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[async_trait]
impl ExitPorts for DesktopExitPorts<'_> {
    fn identity(&self) -> RuntimeIdentity {
        [
            std::ptr::from_ref(self.runtime) as usize,
            Arc::as_ptr(&self.runtime.proxy) as usize,
            Arc::as_ptr(&self.runtime.mesh) as usize,
        ]
    }

    fn fence_main(&self) -> Result<(), String> {
        self.runtime.proxy.begin_shutdown()
    }

    fn fence_login(&self) -> Result<(), String> {
        self.runtime.mesh.begin_shutdown();
        Ok(())
    }

    fn fence_temp(&self) -> Result<(), String> {
        crate::runtime::speedtest::begin_shutdown();
        Ok(())
    }

    fn fence_check(&self) -> Result<(), String> {
        polaris_core_supervisor::begin_check_shutdown().map_err(|error| error.to_string())
    }

    async fn drain_main(&self) -> Result<(), String> {
        self.runtime.proxy.shutdown_for_exit().await
    }

    async fn drain_login(&self) -> Result<(), String> {
        self.runtime.mesh.shutdown_for_exit().await
    }

    async fn drain_temp(&self) -> Result<(), String> {
        crate::runtime::speedtest::shutdown_for_exit().await
    }

    async fn drain_check(&self) -> Result<(), String> {
        polaris_core_supervisor::shutdown_checks_for_exit()
            .await
            .map_err(|error| error.to_string())
    }
}

/// Borrow the already published desktop runtime. The host still owns the
/// process coordinator, lookups and any platform-specific exit callback.
#[cfg(desktop)]
pub(crate) async fn prepare_desktop_runtime_exit(
    runtime: &AppRuntime,
    state: &ExitCleanupState,
) -> Result<DesktopExitReady, String> {
    let ports = DesktopExitPorts::from_runtime(runtime);
    state.prepare(&ports, EXIT_PREPARE_BUDGET).await
}

/// Commit only for the same runtime that prepared the Ready receipt. The
/// business shutdown and clean marker belong to that runtime. Host effects
/// (exit, restart or Debian acknowledgement) must follow the marker decision.
#[cfg(desktop)]
pub(crate) fn commit_desktop_runtime_exit(
    runtime: &AppRuntime,
    ready: DesktopExitReady,
    kind: ExitKind,
    on_commit_started: impl FnOnce(),
    on_committed: impl FnOnce(),
) -> Result<(), String> {
    let identity = DesktopExitPorts::from_runtime(runtime).identity();
    ready.commit(identity, || {
        finish_committed_desktop_exit(runtime, kind, on_commit_started, on_committed)
    })
}

/// Only callable from a committed Ready receipt. Normal Quit, restart, and
/// final teardown use the same subscriptions and clean-marker order.
#[cfg(desktop)]
fn finish_committed_desktop_exit(
    runtime: &AppRuntime,
    kind: ExitKind,
    on_commit_started: impl FnOnce(),
    on_committed: impl FnOnce(),
) {
    on_commit_started();
    runtime.subscription_create().shutdown_begin();
    runtime.subscription_parse().shutdown();
    runtime.subscription_create().shutdown_wait();
    crate::clean_exit::mark_unless_restarting(runtime.config.dir(), kind.restarting());
    on_committed();
}

#[cfg(desktop)]
#[derive(Clone, Copy)]
pub(crate) enum ExitKind {
    Quit,
    Restart,
    Final,
}

#[cfg(desktop)]
impl ExitKind {
    fn restarting(self) -> bool {
        matches!(self, Self::Restart)
    }
}

/// Normal desktop Quit uses the same borrowed runtime for readiness and commit.
/// Hosts supply only the window policy signal and final process effect.
#[cfg(desktop)]
pub(crate) async fn request_desktop_runtime_quit(
    runtime: &AppRuntime,
    state: &ExitCleanupState,
    on_commit_started: impl FnOnce(),
    on_committed: impl FnOnce(),
) -> Result<(), String> {
    let ports = DesktopExitPorts::from_runtime(runtime);
    state
        .request_quit_with(&ports, EXIT_PREPARE_BUDGET, || {
            finish_committed_desktop_exit(runtime, ExitKind::Quit, on_commit_started, on_committed)
        })
        .await
}

#[cfg(target_os = "android")]
#[must_use]
pub(crate) struct AndroidIdleExit<'a>(&'a AppRuntime);

#[cfg(target_os = "android")]
impl ExitCleanupState {
    /// The NativeActivity owner serializes this decision against a replacement window.
    pub(crate) fn admit_android_idle_exit<'a>(
        &self,
        runtime: &'a AppRuntime,
    ) -> Option<AndroidIdleExit<'a>> {
        if self.is_committed() || !runtime.proxy.fence_android_idle_exit() {
            return None;
        }
        self.progress.store(FINISHED, Ordering::SeqCst);
        Some(AndroidIdleExit(runtime))
    }
}

/// Run only after the last-window caller commits against an idle runtime.
/// The caller runs on the existing blocking executor, off the Android main thread.
#[cfg(target_os = "android")]
pub(crate) fn finish_android_idle_exit(
    ready: AndroidIdleExit<'_>,
    executor: &tokio::runtime::Handle,
) {
    let AndroidIdleExit(runtime) = ready;
    runtime.subscription_create().shutdown_begin();
    runtime.subscription_parse().shutdown();
    runtime.subscription_create().shutdown_wait();
    crate::clean_exit::mark(runtime.config.dir());
    let killed = crate::runtime::speedtest::kill_inflight_temp_cores();
    if killed > 0 {
        log::warn!("Android exit requested closing {killed} active temporary cores");
    }
    if let Err(error) = executor.block_on(runtime.proxy.stop()) {
        log::error!("Android idle exit could not finish local proxy cleanup: {error}");
    }
}

#[cfg(test)]
mod tests;
