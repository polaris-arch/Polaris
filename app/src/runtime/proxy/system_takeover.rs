//! 系统代理接管 owner。
//!
//! 本模块持有系统代理 controller、marker 生命周期与「残留提示每会话一次」门闩。controller API 是
//! 同步且可能执行系统命令，因此全部在这里统一隔离到 `spawn_blocking`；[`ProxyRuntime`] 只保留
//! 生命周期世代校验、错误事件投影和公开 facade。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::system_proxy_bypass::{effective_bypass_lan, BypassConfig};
use polaris_config_engine::user_config::ProxyModeType;
use polaris_helper_proto::Platform;
use polaris_system_integration::error::SystemIntegrationError;
use polaris_system_integration::proxy::MarkerFs;
use polaris_system_integration::proxy_ops::{
    PreparedProxyEffect, ProxyEnableRequest, SystemProxyController, SystemProxyOps,
    TakeoverOutcome, TakeoverReceipt,
};

use crate::runtime::config::LegacyStartLease;

use super::{code, ProxyRuntime, ProxyStatus, StartError};

/// 系统代理「清理收口」能力——失败腿的最小注入面。
///
/// 生产控制器会执行 `networksetup`/`gsettings`/`reg`；trait 让单测注入只记录调用的替身，保证本机测试
/// 不触碰宿主系统代理。`Send` 是 controller 跨 `spawn_blocking` 线程的结构约束。
pub(crate) trait SystemProxyClearer: Send {
    /// 系统代理确由我们设置且仍指向我们（已死的）端口 → 清并返回 `true`；否则幂等 no-op。
    fn ensure_cleared(&mut self) -> bool;

    /// 检测「不是我们设的」系统代理，返回其 `host:port`（无则 `None`）。只读不动手。
    fn detect_foreign_proxy(&self) -> Option<String>;

    /// 把 OS 系统代理指向本地 mixed 入站。
    fn enable_system_proxy(&mut self, req: &ProxyEnableRequest) -> Result<(), String>;

    /// 恢复本应用 marker 持有的代理；无 marker 返回 `Ok(false)`，失败显式返回 Err。
    /// 启动自愈与退出确认共用此释放状态机；不能用 best-effort bool 代替退出确认。
    fn recover_from_marker(&mut self) -> Result<bool, String>;

    fn prepare_host_effect(
        &self,
        _request: Option<&ProxyEnableRequest>,
    ) -> Result<PreparedProxyEffect, SystemIntegrationError> {
        Err(SystemIntegrationError::UnsupportedPlatform(
            "exact live proxy effect unavailable".into(),
        ))
    }
    fn host_effect_facts_match(&self, _prepared: &PreparedProxyEffect) -> Result<bool, String> {
        Ok(false)
    }
    fn apply_host_effect(
        &mut self,
        _prepared: &PreparedProxyEffect,
        operation_id: &str,
    ) -> TakeoverReceipt {
        TakeoverReceipt {
            operation_id: operation_id.to_owned(),
            outcome: TakeoverOutcome::Unsupported,
            marker_id: None,
            cleanup_pending: false,
            reason: Some("exact live proxy effect unavailable".into()),
        }
    }
}

impl<Ops, Fs> SystemProxyClearer for SystemProxyController<Ops, Fs>
where
    Ops: SystemProxyOps + Send,
    Fs: MarkerFs + Send,
{
    fn ensure_cleared(&mut self) -> bool {
        SystemProxyController::ensure_cleared(self)
    }

    fn detect_foreign_proxy(&self) -> Option<String> {
        SystemProxyController::detect_foreign_proxy(self)
    }

    fn enable_system_proxy(&mut self, req: &ProxyEnableRequest) -> Result<(), String> {
        SystemProxyController::enable(self, req).map_err(|e| e.to_string())
    }

    fn recover_from_marker(&mut self) -> Result<bool, String> {
        SystemProxyController::recover_from_marker(self)
            .map(|marker| marker.is_some())
            .map_err(|error| error.to_string())
    }
    fn prepare_host_effect(
        &self,
        request: Option<&ProxyEnableRequest>,
    ) -> Result<PreparedProxyEffect, SystemIntegrationError> {
        self.prepare_effect(request)
    }
    fn host_effect_facts_match(&self, prepared: &PreparedProxyEffect) -> Result<bool, String> {
        self.effect_facts_match(prepared).map_err(|e| e.to_string())
    }
    fn apply_host_effect(
        &mut self,
        prepared: &PreparedProxyEffect,
        operation_id: &str,
    ) -> TakeoverReceipt {
        self.apply_effect(prepared, operation_id)
    }
}

/// 同步 controller 与会话门闩的唯一 owner。
pub(super) struct SystemProxyTakeover {
    controller: Arc<Mutex<Box<dyn SystemProxyClearer>>>,
    residual_warned: AtomicBool,
    session_epoch: Arc<AtomicU64>,
}

impl SystemProxyTakeover {
    pub(super) fn new(controller: Box<dyn SystemProxyClearer>) -> Self {
        Self {
            controller: Arc::new(Mutex::new(controller)),
            residual_warned: AtomicBool::new(false),
            session_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(super) fn host_epoch(&self) -> u64 {
        self.session_epoch.load(Ordering::SeqCst)
    }

    pub(super) fn prepare_host_effect(
        &self,
        request: Option<&ProxyEnableRequest>,
    ) -> Result<PreparedProxyEffect, SystemIntegrationError> {
        let epoch = self.host_epoch();
        if epoch & 1 != 0 {
            return Err(SystemIntegrationError::proxy(
                "session query prevents live proxy preparation",
            ));
        }
        let controller = self
            .controller
            .lock()
            .map_err(|_| SystemIntegrationError::proxy("proxy controller poisoned"))?;
        let prepared = controller.prepare_host_effect(request)?;
        if self.host_epoch() != epoch {
            return Err(SystemIntegrationError::proxy(
                "session epoch changed during proxy preparation",
            ));
        }
        Ok(prepared)
    }

    pub(super) fn host_effect_facts_match(
        &self,
        prepared: &PreparedProxyEffect,
        epoch: u64,
    ) -> bool {
        if epoch & 1 != 0 || self.host_epoch() != epoch {
            return false;
        }
        self.controller.lock().is_ok_and(|controller| {
            self.host_epoch() == epoch
                && controller
                    .host_effect_facts_match(prepared)
                    .unwrap_or(false)
        })
    }

    /// Executed by the retained host worker; the current-owner predicate travels
    /// inside the same controller mutex as every real OS write.
    pub(super) fn apply_host_effect_when(
        &self,
        prepared: &PreparedProxyEffect,
        operation_id: &str,
        epoch: u64,
        still_current: impl FnOnce() -> bool,
    ) -> TakeoverReceipt {
        let fail = |outcome, cleanup_pending, reason: &str| TakeoverReceipt {
            operation_id: operation_id.to_owned(),
            outcome,
            marker_id: None,
            cleanup_pending,
            reason: Some(reason.to_owned()),
        };
        let Ok(mut controller) = self.controller.lock() else {
            return fail(TakeoverOutcome::Unknown, true, "proxy controller poisoned");
        };
        if epoch & 1 != 0 || self.host_epoch() != epoch || !still_current() {
            return fail(
                TakeoverOutcome::Superseded,
                false,
                "proxy host owner or session epoch superseded",
            );
        }
        controller.apply_host_effect(prepared, operation_id)
    }

    /// marker 门控清理。无 marker 时 controller 自身幂等 no-op。
    #[cfg(target_os = "ios")]
    async fn clear(&self, blocking_lease: Option<LegacyStartLease>) -> bool {
        self.clear_when(blocking_lease, || true).await
    }

    async fn clear_when(
        &self,
        blocking_lease: Option<LegacyStartLease>,
        still_current: impl FnOnce() -> bool + Send + 'static,
    ) -> bool {
        let controller = Arc::clone(&self.controller);
        let outcome = tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            controller
                .lock()
                .map(|mut guard| {
                    // The predicate travels with the blocking operation, even if its async
                    // waiter is dropped. Enable uses this same controller mutex.
                    still_current() && guard.ensure_cleared()
                })
                .unwrap_or_else(|error| {
                    log::error!("system proxy controller 锁中毒: {error} → 跳过系统代理清理");
                    false
                })
        })
        .await;
        match outcome {
            Ok(true) => {
                log::info!("系统代理曾指向我们（已死的）端口，已清（维度7 #8 收口）");
                true
            }
            Ok(false) => false,
            Err(error) => {
                log::error!("系统代理收口 spawn_blocking join 失败: {error}");
                false
            }
        }
    }

    /// Result 保留 OS 恢复、marker 持久化、锁与 blocking 任务的全部失败。
    async fn restore_owned(
        &self,
        blocking_lease: Option<LegacyStartLease>,
    ) -> Result<bool, String> {
        let controller = Arc::clone(&self.controller);
        tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            controller
                .lock()
                .map_err(|_| "system proxy controller 锁中毒".to_string())?
                .recover_from_marker()
        })
        .await
        .map_err(|error| format!("系统代理恢复任务失败: {error}"))?
    }

    /// 启动期 marker 恢复；此调用者仍按既有规则告警并保留 marker 供重试。
    #[cfg(any(desktop, test))]
    async fn recover(&self) -> bool {
        match self.restore_owned(None).await {
            Ok(true) => {
                log::info!(
                    "启动期检测到上次未清的系统代理 marker（上次崩溃/强杀）→ 已清残留（维度7 #8）"
                );
                true
            }
            Ok(false) => false,
            Err(error) => {
                log::error!("启动期系统代理恢复失败，marker 已保留供重试：{error}");
                false
            }
        }
    }

    /// 同步 enable 经 blocking 池执行；外层保留错误事件投影，因为事件/status 属于 runtime facade。
    async fn enable(
        &self,
        request: ProxyEnableRequest,
        blocking_lease: Option<LegacyStartLease>,
    ) -> Result<Result<(), String>, tokio::task::JoinError> {
        let controller = Arc::clone(&self.controller);
        let session = self.session_epoch.clone();
        // Capture before queueing: a delayed enable from before a query cannot write
        // after cancellation reopens admission, even if its port is still the same.
        let ticket = session.load(Ordering::SeqCst);
        tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            let mut guard = controller
                .lock()
                .map_err(|_| "system proxy controller 锁中毒".to_string())?;
            if ticket & 1 != 0 || session.load(Ordering::SeqCst) != ticket {
                return Err("Windows 结束会话期间系统代理接管已暂停".into());
            }
            guard.enable_system_proxy(&request)
        })
        .await
    }

    /// 同步只读残留探测经 blocking 池执行。
    async fn detect_foreign_proxy(&self) -> Result<Option<String>, tokio::task::JoinError> {
        let controller = Arc::clone(&self.controller);
        tokio::task::spawn_blocking(move || {
            controller
                .lock()
                .map(|guard| guard.detect_foreign_proxy())
                .unwrap_or_else(|error| {
                    log::error!("system proxy controller 锁中毒: {error} → 跳过系统代理残留检测");
                    None
                })
        })
        .await
    }

    pub(super) fn session_query_active(&self) -> bool {
        self.session_epoch.load(Ordering::SeqCst) & 1 != 0
    }

    #[cfg(any(windows, test))]
    fn begin_session_query(&self) -> u64 {
        let mut previous = self.session_epoch.load(Ordering::SeqCst);
        loop {
            let next = previous.wrapping_add(if previous & 1 == 0 { 1 } else { 2 });
            match self.session_epoch.compare_exchange_weak(
                previous,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return next,
                Err(current) => previous = current,
            }
        }
    }

    #[cfg(any(windows, test))]
    fn cancel_session_query(&self, epoch: u64) -> bool {
        self.session_epoch
            .compare_exchange(
                epoch,
                epoch.wrapping_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    fn residual_warning_claimed(&self) -> bool {
        self.residual_warned.load(Ordering::SeqCst)
    }

    /// 只有第一条仍有效的探测结果取得发射权；陈旧世代在调用本方法前已被 facade 丢弃。
    fn claim_residual_warning(&self) -> bool {
        !self.residual_warned.swap(true, Ordering::SeqCst)
    }
}

/// 仅 `systemProxy` 模式需把 OS 系统代理指向本地 mixed 入站。
///
/// # 为什么必须过 [`ProxyModeType::effective_on`]（这是今天真机上就能看见的症状）
///
/// `proxy_mode_type` 的存盘缺省值是 `systemProxy`，**全新安装的 Android 客户端拿到的就是它**
/// （老用户、备份恢复、手改过的 config 同理）。而 Android 上根本没有「系统代理」这个承载物：
/// 非 root 应用无权改全局 HTTP 代理设置，`crates/system-integration` 的
/// [`SystemProxyOpsImpl`](polaris_system_integration::proxy_ops::SystemProxyOpsImpl) 每一条
/// Android 臂都返 `Err(UnsupportedPlatform)`。
///
/// 照读裸值 ⇒ 每次起核成功后都会走进 [`ProxyRuntime::maybe_enable_system_proxy`] 去调
/// `enable_system_proxy` ⇒ 拿到那条 `Err` ⇒ `set_nonfatal_error(SYSTEM_PROXY_FAILED)` ⇒
/// **用户当场看到一条「系统代理启用失败，流量未经代理」的错误**，而那条提示在 Android 上从头到尾
/// 是假的：流量正经由 `VpnService` 的 tun fd 走着。
///
/// 平台收成入参而不是在函数里读 `Platform::current()`：判定要在任何 host 上都跑得到。
///
/// The startup and live paths share exactly the same policy projection.
pub(super) fn runtime_system_proxy_request(
    user_config: &UserConfig,
    platform: Platform,
) -> Option<ProxyEnableRequest> {
    if !should_enable_system_proxy(user_config.proxy_mode_type, platform) {
        return None;
    }
    struct BypassCfg<'a>(&'a UserConfig);
    impl BypassConfig for BypassCfg<'_> {
        fn bypass_lan(&self) -> Option<bool> {
            self.0.bypass_lan
        }
        fn bypass_lan_list(&self) -> Option<&[String]> {
            self.0.bypass_lan_list.as_deref()
        }
    }
    let port = polaris_config_engine::user_config::proxy_ports::local_proxy_port(user_config);
    Some(ProxyEnableRequest {
        address: "127.0.0.1".into(),
        http_port: port,
        socks_port: port,
        bypass_list: effective_bypass_lan(&BypassCfg(user_config)),
    })
}

fn should_enable_system_proxy(mode: ProxyModeType, platform: Platform) -> bool {
    matches!(mode.effective_on(platform), ProxyModeType::SystemProxy)
}

/// 重启空窗里仅 `SystemProxy → Tun/Manual` 需要收掉旧会话系统代理。
///
/// 两侧都过 [`should_enable_system_proxy`] ⇒ 都读本平台生效值：Android 上两侧恒 `Tun`，
/// 于是「跨模式离开 systemProxy」永不成立 —— 那是对的，那个平台上压根没有旧会话系统代理可收。
pub(super) fn should_clear_system_proxy_between_restart(
    old_mode: Option<ProxyModeType>,
    new_mode: Option<ProxyModeType>,
    platform: Platform,
) -> bool {
    old_mode.is_some_and(|mode| should_enable_system_proxy(mode, platform))
        && new_mode.is_some_and(|mode| !should_enable_system_proxy(mode, platform))
}

impl ProxyRuntime {
    /// start 失败腿的系统代理收口；成功腿与已被新世代接管的腿均让位。
    pub(super) async fn maybe_clear_system_proxy_on_start_failure(
        &self,
        result: &Result<ProxyStatus, StartError>,
        my_generation: u64,
    ) {
        if result.is_ok() {
            return;
        }
        let current_generation = self.gate.generation();
        if current_generation != my_generation {
            log::info!(
                "起核失败但已被更新的 stop/start 接管（世代 {my_generation}→{current_generation}）→ 不清系统代理，交接管方收口"
            );
            return;
        }
        let gate = Arc::clone(&self.gate);
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        self.system_proxy
            .clear_when(blocking_lease, move || {
                gate.is_current_for_controller(my_generation)
            })
            .await;
    }

    /// Late Stop/restart cleanup must hold the same state gate as Start's takeover.
    /// The blocking mutation also checks the authoritative generation under its controller
    /// mutex, so cancelling this async waiter cannot expose a late clear to a new takeover.
    /// Start-failure cleanup already owns the state gate and calls clear_when directly.
    pub(super) async fn clear_system_proxy_if_current(&self, generation: u64) {
        let _state_gate = self.mesh.tailscale_state_gate().await;
        if self.gate.generation() != generation {
            return;
        }
        let gate = Arc::clone(&self.gate);
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        self.system_proxy
            .clear_when(blocking_lease, move || {
                gate.is_current_for_controller(generation)
            })
            .await;
    }

    /// A confirmed retired Core may still have DNS/mesh cleanup debt. Its callers
    /// must not leave a system proxy pointing at the dead port when returning Err.
    /// The caller already owns the state gate; never acquire it a second time.
    pub(super) async fn clear_system_proxy_under_gate_if_current(
        &self,
        generation: u64,
        _state_gate: &tokio::sync::MutexGuard<'_, ()>,
    ) {
        if self.gate.generation() != generation {
            return;
        }
        let gate = Arc::clone(&self.gate);
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        self.system_proxy
            .clear_when(blocking_lease, move || {
                gate.is_current_for_controller(generation)
            })
            .await;
    }

    /// iOS 原始启动请求取消后的 marker 清理。
    #[cfg(target_os = "ios")]
    pub async fn clear_system_proxy(&self) -> bool {
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        self.system_proxy.clear(blocking_lease).await
    }

    #[cfg(desktop)]
    pub(crate) fn system_proxy_residual_clear_generation(&self) -> Option<u64> {
        let status = self.status();
        (self.gate.try_idle_generation() == Some(status.main_generation)
            && !status.starting
            && (!status.running
                || matches!(
                    status.applied_proxy_mode_type,
                    Some(ProxyModeType::Tun | ProxyModeType::Manual)
                )))
        .then_some(status.main_generation)
    }

    #[cfg(desktop)]
    pub(crate) async fn clear_system_proxy_residual(&self, generation: u64) -> Option<bool> {
        let _state_gate = self.mesh.tailscale_state_gate().await;
        if self.system_proxy_residual_clear_generation() != Some(generation) {
            return None;
        }
        let gate = Arc::clone(&self.gate);
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        Some(
            self.system_proxy
                .clear_when(blocking_lease, move || {
                    gate.try_idle_generation() == Some(generation)
                })
                .await,
        )
    }

    /// 退出收据只在原有 marker 释放状态机确认成功后产生；无需恢复亦是确认结果。
    /// 失败保留 marker、运行时与关闭的 admission，允许退出准备重试。
    pub(crate) async fn restore_system_proxy_for_exit(&self) -> Result<(), String> {
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        self.system_proxy
            .restore_owned(blocking_lease)
            .await
            .map(|_| ())
            .map_err(|error| format!("系统代理恢复未确认，不能完成退出: {error}"))
    }

    /// Reversible system-proxy gate, independent of permanent core exit admission.
    #[cfg(any(windows, test))]
    pub(crate) fn begin_windows_session_query(&self) -> Result<u64, String> {
        let _admission = self
            .desktop_shutdown
            .try_lock()
            .map_err(|_| "proxy shutdown admission busy or poisoned".to_string())?;
        let epoch = self.system_proxy.begin_session_query();
        #[cfg(all(windows, not(test)))]
        polaris_system_integration::windows_session::begin_query();
        Ok(epoch)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn cancel_windows_session_query(&self, epoch: u64) -> bool {
        // Keep the local cache/optional-command flag and proxy generation together:
        // a late cancellation must not reopen a newer native session query.
        let Ok(_admission) = self.desktop_shutdown.lock() else {
            log::error!("session cancellation admission poisoned; keeping it closed");
            return false;
        };
        let reopened = self.system_proxy.cancel_session_query(epoch);
        #[cfg(all(windows, not(test)))]
        if reopened {
            polaris_system_integration::windows_session::cancel_query();
        }
        reopened
    }

    /// Rejecting QUERY must not synchronously wait for the cancellation lock.
    /// Keep the gate closed until the worker applies the matching epoch CAS.
    #[cfg(any(windows, test))]
    pub(crate) fn defer_windows_session_query_cancel(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        epoch: u64,
        completed: impl FnOnce(bool) + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        let proxy = self.clone();
        executor.spawn_blocking(move || {
            completed(proxy.cancel_windows_session_query(epoch));
        })
    }

    #[cfg(any(windows, test))]
    pub(crate) fn windows_session_query_is_current(&self, epoch: u64) -> bool {
        self.system_proxy.session_epoch.load(Ordering::SeqCst) == epoch
    }

    /// 启动期恢复系统代理 marker，并在同一启动汇流点恢复系统 DNS marker。
    #[cfg(any(desktop, test))]
    pub async fn recover_system_proxy_on_startup(self: &Arc<Self>) -> bool {
        let recovered = self.system_proxy.recover().await;
        self.restore_system_dns_best_effort().await;
        recovered
    }

    /// `systemProxy` 起核成功后把 OS 代理指向本地 mixed 入站；失败只落非终态错误。
    pub(super) async fn maybe_enable_system_proxy(
        &self,
        user_config: &UserConfig,
        mixed_port: u16,
    ) {
        let Some(mut request) = runtime_system_proxy_request(user_config, self.helper.platform())
        else {
            return;
        };
        // Startup may have resolved an actual port different from the configured default.
        request.http_port = mixed_port;
        request.socks_port = mixed_port;
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        match self.system_proxy.enable(request, blocking_lease).await {
            Ok(Ok(())) => {
                log::info!(
                    "系统代理已指向本地 mixed 入站（127.0.0.1:{mixed_port}）→ 流量经本地核（A1）"
                );
            }
            Ok(Err(error)) => {
                self.set_nonfatal_error(
                    &format!("系统代理启用失败，流量未经代理（当前为直连）：{error}"),
                    code::SYSTEM_PROXY_FAILED,
                );
            }
            Err(error) => {
                self.set_nonfatal_error(
                    &format!("系统代理启用结果未知，流量可能未经代理：{error}"),
                    code::SYSTEM_PROXY_FAILED,
                );
            }
        }
    }

    /// TUN 起核后检测无 marker 的第三方系统代理；每会话只允许一条仍有效的结果发提示。
    pub(super) async fn maybe_warn_system_proxy_residual(
        &self,
        mode: ProxyModeType,
        my_generation: Option<u64>,
    ) {
        // 接管方式取**本平台生效值**：Android 上恒 TUN，于是这条 advisory 在那里恒进场。
        // 那里的结局是**静默的 `None`** —— `SystemProxyController::detect_foreign_proxy` 里
        // `self.ops.get_proxy_status().ok()?` 撞上 Android 臂的 `Err(UnsupportedPlatform)`
        // 直接短路返 `None`，不发事件、不打日志、不跑任何命令。为一次 marker 读加平台早退，
        // 换来的是又一处「今天还成立吗」需要人工复核的例外，不值。
        if !mode.effective_on(self.helper.platform()).is_tun()
            || self.system_proxy.residual_warning_claimed()
        {
            return;
        }
        let found = self.system_proxy.detect_foreign_proxy().await;
        if my_generation.is_some_and(|generation| {
            self.gate.generation() != generation || !self.status().running
        }) {
            log::debug!("系统代理残留检测完成时起核世代已失效或核已停止 → 丢弃陈旧结果");
            return;
        }
        if !self.system_proxy.claim_residual_warning() {
            return;
        }
        match found {
            Ok(Some(proxy)) => {
                log::info!("TUN 模式下检测到非 Polaris 设置的系统代理（{proxy}）→ 提示用户");
                match self.error_emitter.get() {
                    Some(emitter) => emitter.emit_system_proxy_residual(&proxy),
                    None => log::debug!("emitter 未接线 → 跳过 event:systemProxyResidual"),
                }
            }
            Ok(None) => {}
            Err(error) => {
                log::error!("系统代理残留检测 spawn_blocking join 失败: {error}");
            }
        }
    }

    /// advisory 探测移出起核关键路径；世代守卫在探测完成后裁掉陈旧结果。
    pub(super) fn spawn_system_proxy_residual_warning(
        self: &Arc<Self>,
        mode: ProxyModeType,
        my_generation: u64,
    ) {
        // 同 [`Self::maybe_warn_system_proxy_residual`]，取本平台生效值（该处有 Android 结局说明）。
        if !mode.effective_on(self.helper.platform()).is_tun() {
            return;
        }
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            runtime
                .maybe_warn_system_proxy_residual(mode, Some(my_generation))
                .await;
            log::info!(
                "后台系统代理残留检测耗时={}ms（不阻塞起核）",
                started.elapsed().as_millis()
            );
        });
    }
}

#[cfg(test)]
mod tests;
