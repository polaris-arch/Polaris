//! 进程级正常退出协调。所有可控桌面退出先关闭 Start admission，再确认本地 owner 全量收口。
//! 准备失败保留 custody 与运行时；只有持有 Ready 才能提交退出、重启或 detached 安装。
//! 崩溃、强杀及平台直接终止不在此门的保证范围内。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(desktop)]
use std::time::Duration;

#[cfg(desktop)]
use async_trait::async_trait;
use tauri::Manager;
#[cfg(desktop)]
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::startup::{LightweightState, QuitState};
#[cfg(not(target_os = "ios"))]
use crate::runtime::AppRuntime;
#[cfg(target_os = "android")]
use crate::startup::RestartState;

#[cfg(desktop)]
const EXIT_PREPARE_BUDGET: Duration = Duration::from_secs(15);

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
    committed: Arc<AtomicBool>,
}

/// A read-only view of the exact exit coordinator already registered by
/// the product. It cannot prepare, publish or commit an exit.
#[cfg(target_os = "linux")]
pub(crate) struct LinuxExitCommitRead(Arc<AtomicBool>);

#[cfg(target_os = "linux")]
impl LinuxExitCommitRead {
    pub(crate) fn is_committed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[cfg(target_os = "linux")]
impl ExitCleanupState {
    pub(crate) fn linux_commit_read(&self) -> LinuxExitCommitRead {
        LinuxExitCommitRead(Arc::clone(&self.committed))
    }
}

/// 私有构造、绑定实际 runtime，且从准备成功到外部动作完成始终持有协调锁。
/// 安装脚本 spawn 失败时 drop 只释放锁，Ready 与永久关闭的 admission 仍保留供重试。
pub(crate) struct DesktopExitReady {
    #[cfg(desktop)]
    phase: OwnedMutexGuard<ExitPhase>,
    #[cfg(desktop)]
    committed: Arc<AtomicBool>,
    #[cfg(desktop)]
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
                committed: self.committed.clone(),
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
        // AppHandle.exit 可能同步进入事件回调；先公布已提交，使兜底不会再次排队。
        self.committed.store(true, Ordering::SeqCst);
        commit();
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

/// Resolve the existing host-managed owner pair. A missing owner is not a
/// NoOwner receipt: retain the established admission fences and fail closed.
#[cfg(desktop)]
fn desktop_exit_owners(
    app: &tauri::AppHandle,
) -> Result<(tauri::State<'_, AppRuntime>, tauri::State<'_, ExitCleanupState>), String> {
    let Some(runtime) = app.try_state::<AppRuntime>() else {
        crate::runtime::speedtest::begin_shutdown();
        let _ = polaris_core_supervisor::begin_check_shutdown();
        return Err("运行时尚未装配，无法确认本地内核已关闭".into());
    };
    let Some(state) = app.try_state::<ExitCleanupState>() else {
        fence_all(&DesktopExitPorts::from_runtime(&runtime))?;
        return Err("退出协调尚未装配，无法确认本地内核已关闭".into());
    };
    Ok((runtime, state))
}

/// 唯一桌面退出准备门；没有装配实际 runtime 不代表 NoOwner，须明确失败。
pub(crate) async fn prepare_desktop_exit(
    app: &tauri::AppHandle,
) -> Result<DesktopExitReady, String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let (runtime, state) = desktop_exit_owners(app)?;
        prepare_desktop_runtime_exit(&runtime, &state).await
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = app;
        Err("桌面退出准备不适用于移动端".into())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ExitKind {
    Quit,
    #[cfg(desktop)]
    Restart,
    #[cfg(desktop)]
    Final,
}

#[cfg(desktop)]
impl ExitKind {
    fn restarting(self) -> bool {
        matches!(self, Self::Restart)
    }
}

/// Host adapter: signal the window policy and perform the selected process
/// effect only through the matching runtime's exit commit.
pub(crate) fn commit_desktop_exit(
    app: &tauri::AppHandle,
    ready: DesktopExitReady,
    kind: ExitKind,
) -> Result<(), String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let runtime = app
            .try_state::<AppRuntime>()
            .ok_or_else(|| "运行时已不可用，拒绝提交退出".to_string())?;
        commit_desktop_runtime_exit(
            &runtime,
            ready,
            kind,
            || app.state::<QuitState>().0.store(true, Ordering::SeqCst),
            || match kind {
                ExitKind::Quit => app.exit(0),
                ExitKind::Restart => app.request_restart(),
                // The initiating host owns the final transport and termination.
                ExitKind::Final => {}
            },
        )
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (app, ready, kind);
        Err("桌面退出提交不适用于移动端".into())
    }
}

pub(crate) fn exit_is_committed(app: &tauri::AppHandle) -> bool {
    app.try_state::<ExitCleanupState>()
        .is_some_and(|state| state.committed.load(Ordering::SeqCst))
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

pub(crate) async fn request_quit(app: &tauri::AppHandle) -> Result<(), String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let (runtime, state) = desktop_exit_owners(app)?;
        request_desktop_runtime_quit(
            &runtime,
            &state,
            || app.state::<QuitState>().0.store(true, Ordering::SeqCst),
            || app.exit(0),
        )
        .await
    }
    #[cfg(target_os = "android")]
    {
        app.state::<QuitState>().0.store(true, Ordering::SeqCst);
        app.exit(0);
        Ok(())
    }
    #[cfg(target_os = "ios")]
    {
        // The system-owned Packet Tunnel outlives the host. Quitting the host
        // is neither an explicit VPN stop nor a resource cleanup receipt.
        app.state::<QuitState>().0.store(true, Ordering::SeqCst);
        app.exit(0);
        Ok(())
    }
}

/// 菜单与原生窗口没有 IPC 回包表面，失败须保留窗口并给出可见原因和重试动作。
pub(crate) fn queue_quit(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = request_quit(&app).await {
            if exit_is_committed(&app) {
                return; // 并发的另一个退出请求已经成功提交。
            }
            log::error!("退出被阻止: {error}");
            crate::show_main_window(&app);
            use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
            app.dialog()
                .message(crate::i18n::t(
                    crate::i18n::app_lang(&app),
                    crate::i18n::key::NATIVE_EXIT_BLOCKED,
                ))
                .title("Polaris")
                .kind(MessageDialogKind::Error)
                .show(|_| {});
        }
    });
}

/// C16 轻量驻留豁免必须先于准备门；消费陈旧转场位不影响显式退出。
pub(crate) enum ExitRequestedAction {
    PreserveLightweight,
    Exit,
}

pub(crate) fn exit_requested_action(app: &tauri::AppHandle) -> ExitRequestedAction {
    let lightweight = app
        .state::<LightweightState>()
        .0
        .swap(false, Ordering::SeqCst);
    let quitting = app.state::<QuitState>().0.load(Ordering::SeqCst);
    if lightweight && !quitting && crate::tray::tray_present(app) {
        ExitRequestedAction::PreserveLightweight
    } else {
        ExitRequestedAction::Exit
    }
}

/// 最终 Exit 无法 veto。仅作同门 best effort；Unknown/超时/错误不写正常退出标记。
pub(crate) fn final_exit_best_effort(app: &tauri::AppHandle) {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        if exit_is_committed(app) {
            return;
        }
        // WM_ENDSESSION reaches final Exit directly, bypassing ExitRequested.
        // Normal Quit/Restart have already committed and retain their DNS flush.
        #[cfg(windows)]
        polaris_system_integration::windows_session::begin_final_exit();
        tauri::async_runtime::block_on(async {
            match prepare_desktop_exit(app).await {
                Ok(ready) => {
                    if let Err(error) = commit_desktop_exit(app, ready, ExitKind::Final) {
                        log::error!("平台已终止应用，退出提交未确认: {error}");
                    }
                }
                Err(error) => log::error!("平台已终止应用，本地内核关闭未确认: {error}"),
            }
        });
    }
    #[cfg(target_os = "android")]
    run_android_exit_once(app);
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        log::info!("iOS host exiting; preserve the running Packet Tunnel session");
    }
}

#[cfg(target_os = "android")]
pub(crate) fn connection_active(app: &tauri::AppHandle) -> bool {
    app.try_state::<AppRuntime>().is_some_and(|runtime| {
        let status = runtime.proxy.status();
        status.running || status.starting
    })
}

/// Android 沿用原退出腿，本批桌面 admission gate 不改变移动端生命周期。
#[cfg(target_os = "android")]
pub(crate) fn run_android_exit_once(app: &tauri::AppHandle) {
    if app
        .state::<ExitCleanupState>()
        .committed
        .swap(true, Ordering::SeqCst)
    {
        return;
    }
    if let Some(runtime) = app.try_state::<AppRuntime>() {
        runtime.subscription_create().shutdown_begin();
        runtime.subscription_parse().shutdown();
        runtime.subscription_create().shutdown_wait();
    }
    mark_clean_exit(app);
    let killed = crate::runtime::speedtest::kill_inflight_temp_cores();
    if killed > 0 {
        log::warn!("退出清理：强杀了 {killed} 个在飞测速临时核");
    }
    if let Some(runtime) = app.try_state::<AppRuntime>() {
        let proxy = runtime.proxy.clone();
        tauri::async_runtime::block_on(async move {
            if let Err(error) = proxy.stop().await {
                log::error!("退出清理：停核失败（不阻断 Android 退出）: {error}");
            }
        });
    }
}

#[cfg(target_os = "android")]
fn consume_restart_state(app: &tauri::AppHandle) -> bool {
    app.try_state::<RestartState>()
        .is_some_and(|s| s.0.swap(false, Ordering::SeqCst))
}

#[cfg(target_os = "android")]
fn mark_clean_exit(app: &tauri::AppHandle) {
    let restarting = consume_restart_state(app);
    if let Some(runtime) = app.try_state::<AppRuntime>() {
        crate::clean_exit::mark_unless_restarting(runtime.config.dir(), restarting);
    }
}

#[cfg(test)]
mod tests;
