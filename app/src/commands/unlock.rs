//! 解锁检测类 command（上游 `unlock-handlers.ts`）。
//!
//! 映射 channel：
//! - 手动网络检测走现有 generation 绑定，force 可绕 TTL。
//! - 页面从现有只读层获取最近快照（零网络）。
//!
//! 编排（run/get/快照/事件/出口 pin/TTL/归属 bracket/受限收敛/warm 补测）全在
//! [`crate::runtime::unlock::UnlockRuntime`]；本层只做「gating + 出口 pin 客户端注入 + 调度 warm 补测」。

use std::{sync::Arc, time::Duration};

use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::proxy_mode::ProxyMode;
use polaris_unlock::detector::unix_millis;
use polaris_unlock::{is_restricted_egress_region, UnlockSnapshot, UnlockStatus};

use crate::runtime::proxy::LocalHttpProxy;
use crate::runtime::tailscale_status::{
    is_definitive_logged_out, selected_ts_exit_blocked, TsExitWarningInput,
};
use crate::runtime::unlock::{
    unlock_gate_reason, UnlockEventSink, UnlockRuntime, WARM_RECHECK_DELAY_MS,
};
use crate::runtime::AppRuntime;
use polaris_unlock_transport::UnlockClient;

use super::manual_network::{GuardedUnlock, ManualBindingGuard, ManualCheckFailure};

struct UnlockBinding<'a, G> {
    main: &'a G,
    unlock: &'a crate::runtime::unlock::UnlockRuntime,
    epoch: u64,
}

#[async_trait::async_trait]
impl<G: ManualBindingGuard> ManualBindingGuard for UnlockBinding<'_, G> {
    fn measurement_epoch(&self) -> Option<&str> {
        self.main.measurement_epoch()
    }
    fn is_observed_session(&self) -> bool {
        self.main.is_observed_session()
    }
    fn commit<T>(
        &self,
        commit: impl FnOnce() -> Result<T, ManualCheckFailure>,
    ) -> Result<T, ManualCheckFailure> {
        self.main.commit(commit)
    }
    fn check(&self) -> Result<(), ManualCheckFailure> {
        self.main.check()?;
        if self.unlock.epoch() != self.epoch {
            return Err(ManualCheckFailure::new("superseded"));
        }
        Ok(())
    }
    async fn validate(&self) -> Result<(), ManualCheckFailure> {
        self.main.validate().await?;
        self.check()
    }
}

struct BoundUnlockSink<'a, G, S> {
    sink: S,
    guard: &'a G,
}

struct BoundUnlockClient<'a, G> {
    client: UnlockClient,
    guard: &'a G,
}

#[async_trait::async_trait]
impl<G: ManualBindingGuard> polaris_unlock::UnlockHttp for BoundUnlockClient<'_, G> {
    async fn request(
        &self,
        request: &polaris_unlock::UnlockRequest,
    ) -> polaris_unlock::UnlockResponse {
        let check = || self.guard.check().map_err(|error| error.code);
        if self.guard.is_observed_session() {
            return self.client.request_guarded(request, &check).await;
        }
        self.client
            .request_fresh_guarded(request, &check, &|| async {
                self.guard.validate().await.map_err(|error| error.code)
            })
            .await
    }
}

impl<G: ManualBindingGuard, S: UnlockEventSink> UnlockEventSink for BoundUnlockSink<'_, G, S> {
    fn ios_measurement_epoch(&self) -> Option<String> {
        self.guard.measurement_epoch().map(str::to_owned)
    }
    fn confirm_publication(&self) -> impl std::future::Future<Output = bool> + Send {
        let guard = self.guard;
        async move { !guard.is_observed_session() || guard.validate().await.is_ok() }
    }
    fn with_current_commit(&self, commit: &mut dyn FnMut() -> bool) -> bool {
        self.guard.commit(|| Ok(commit())).unwrap_or(false)
    }
    fn is_current(&self) -> bool {
        self.guard.check().is_ok()
    }
    fn progress(&self, service_id: &str, result: &polaris_unlock::UnlockResult) {
        if !self.guard.is_observed_session() && self.is_current() {
            self.sink.progress(service_id, result);
        }
    }
    fn updated(&self, snapshot: &UnlockSnapshot) {
        if self.is_current() {
            self.sink.updated(snapshot);
        }
    }
    fn invalidated(&self, running: bool, exit_blocked: bool) {
        if self.is_current() {
            self.sink.invalidated(running, exit_blocked);
        }
    }
    // `with_current_commit` already holds the producer/action locks. Checking again here
    // would reenter those non-reentrant locks; the detector also holds its epoch fence.
    fn progress_committed(
        &self,
        _fence: &crate::runtime::unlock::UnlockPublicationFence,
        service_id: &str,
        result: &polaris_unlock::UnlockResult,
    ) {
        // The observed provider is revalidated once before the complete round is published.
        if !self.guard.is_observed_session() {
            self.sink.progress(service_id, result);
        }
    }
    fn updated_committed(
        &self,
        _fence: &crate::runtime::unlock::UnlockPublicationFence,
        snapshot: &UnlockSnapshot,
    ) {
        self.sink.updated(snapshot);
    }
    fn invalidated_committed(
        &self,
        _fence: &crate::runtime::unlock::UnlockPublicationFence,
        running: bool,
        exit_blocked: bool,
    ) {
        self.sink.invalidated(running, exit_blocked);
    }
    // A manual bracket loss cannot enqueue an unbound follow-up through the ordinary self-run path.
}

pub(super) async fn run_bound_runtime_unlock_cycle<G, S>(
    unlock: &Arc<UnlockRuntime>,
    local_proxy: &LocalHttpProxy,
    exit_blocked: bool,
    force: bool,
    main: &G,
    events: S,
    executor: &tokio::runtime::Handle,
) -> Result<UnlockSnapshot, ManualCheckFailure>
where
    G: ManualBindingGuard + Clone + 'static,
    S: UnlockEventSink + Clone + Send + Sync + 'static,
{
    if let Some(measurement) = main.measurement_epoch() {
        unlock.drop_other_ios_epoch(measurement);
    }
    let epoch = unlock.epoch();
    let guard = UnlockBinding {
        main,
        unlock,
        epoch,
    };
    guard.check()?;
    let sink = BoundUnlockSink {
        sink: events.clone(),
        guard: &guard,
    };
    if let Some(reason) = unlock_gate_reason(true, local_proxy.port, exit_blocked) {
        if guard.is_observed_session() {
            guard.validate().await?;
        }
        let mut snapshot = UnlockSnapshot::blocked(reason);
        snapshot.ios_measurement_epoch = sink.ios_measurement_epoch();
        if !unlock.publish_terminal(&sink, epoch, &snapshot) {
            return Err(ManualCheckFailure::new("superseded"));
        }
        return Ok(snapshot);
    }
    let auth = local_proxy
        .auth
        .as_ref()
        .map(|auth| (auth.username.as_str(), auth.password.as_str()));
    let http = UnlockClient::via_local_proxy(local_proxy.port, auth)
        .map_err(|_| ManualCheckFailure::new("unlockFailed"))?;
    let http = BoundUnlockClient {
        client: http,
        guard: &guard,
    };
    let pinned = GuardedUnlock {
        http: &http,
        guard: &guard,
    };
    let snapshot = unlock.run(&pinned, &sink, force, unix_millis).await;
    guard.check()?;

    let restricted = is_restricted_egress_region(
        snapshot
            .egress
            .as_ref()
            .and_then(|egress| egress.region.as_deref()),
    );
    let has_timeout = snapshot
        .results
        .values()
        .any(|result| result.status == UnlockStatus::Timeout);
    if snapshot.checked_at.is_some()
        && has_timeout
        && !restricted
        && snapshot.low_confidence != Some(true)
    {
        let unlock = Arc::clone(unlock);
        let local_proxy = local_proxy.clone();
        let main = main.clone();
        executor.spawn(async move {
            tokio::time::sleep(Duration::from_millis(WARM_RECHECK_DELAY_MS)).await;
            let guard = UnlockBinding {
                main: &main,
                unlock: &unlock,
                epoch,
            };
            if guard.check().is_err() {
                return;
            }
            let auth = local_proxy
                .auth
                .as_ref()
                .map(|auth| (auth.username.as_str(), auth.password.as_str()));
            if let Ok(http) = UnlockClient::via_local_proxy(local_proxy.port, auth) {
                let http = BoundUnlockClient {
                    client: http,
                    guard: &guard,
                };
                let http = GuardedUnlock {
                    http: &http,
                    guard: &guard,
                };
                let sink = BoundUnlockSink {
                    sink: events,
                    guard: &guard,
                };
                let _ = unlock.run_recheck(&http, &sink, epoch, unix_millis).await;
            }
        });
    }
    Ok(snapshot)
}

/// 接管一个仍在运行的 iOS 会话后的自动检测，与同一时刻的自动出口 IP 检测并行。只经已证实的探测
/// 入站出网，不启动 VPN，所以不经「测量说明」；身份没变时命中 TTL 缓存，不重复请求。
#[cfg(target_os = "ios")]
pub(crate) fn spawn_observed_ios_unlock(
    owner: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    events: crate::runtime::unlock::UnlockEventPublisher,
    proof: Arc<crate::runtime::proxy::ColdIosMeasurement>,
) {
    let Some(route) = proof.http_probe() else {
        return;
    };
    let unlock = Arc::clone(&owner.unlock);
    let guard = super::misc::ObservedIosRead {
        proxy: Arc::clone(&owner.proxy),
        proof,
    };
    let worker = executor.clone();
    executor.spawn(async move {
        let exit_blocked = guard.proof.exit_blocked();
        if let Err(error) = run_bound_runtime_unlock_cycle(
            &unlock,
            &route,
            exit_blocked,
            false,
            &guard,
            events,
            &worker,
        )
        .await
        {
            log::debug!("接管会话的解锁检测未落定：{}", error.code);
        }
    });
}

/// item6：选中 TS 出口是否直判无效（`unlock_gate_reason` 的 `exit_blocked` 输入）。
///
/// 组装 [`TsExitWarningInput`]：运行核 R 的选中出口 + 直连模式 + 主核 running + 该节点 STATUS 末帧
/// （`peers`/`logged_in`）→ 纯谓词 [`selected_ts_exit_blocked`]。config 读失败/无选中 → false（保守，不误挡）。
///
/// 本函数是**拉侧**（`unlock:run` 时按需求值）。磁盘 D 可能已选新节点但尚未 Apply；
/// 此时检测传输仍经旧 R 出口，gating 必须用同一份 R，不能拿 D 的 TS 状态阻断旧出口。
/// TS STATUS 的逐帧翻转对账由运行时侧
/// `reconcile_ts_exit_block` 负责，并通过 invalidate/自跑腿触发需要的重检；这里仅负责读取当前配置并
/// 计算本轮 gating 输入。
pub(super) fn compute_selected_exit_blocked(state: &AppRuntime, running: bool) -> bool {
    if !running {
        return false;
    }
    let Some(value) = state.proxy.current_config_snapshot() else {
        return false;
    };
    let Ok(cfg) = serde_json::from_value::<UserConfig>(value) else {
        return false;
    };
    let Some(sel_id) = cfg.selected_server_id.as_deref() else {
        return false;
    };
    let selected = cfg.servers.iter().find(|s| s.id == sel_id);
    let event = state.mesh.ts_status_event(sel_id);
    let (logged_in, peers, definitive_logged_out) =
        event.as_ref().map_or((false, &[][..], false), |e| {
            (e.logged_in, e.peers.as_slice(), is_definitive_logged_out(e))
        });
    selected_ts_exit_blocked(&TsExitWarningInput {
        selected,
        logged_in,
        proxy_mode_direct: cfg.proxy_mode == ProxyMode::Direct,
        proxy_running: running,
        peers,
        definitive_logged_out,
    })
}

/// **一轮解锁检测的完整编排**（gating → 出口 pin → run → warm 补测调度），**手动与自跑共用**。
///
/// # 为何抽出来
///
/// 触发源有两个：用户点「网络检测」（force=true）与 invalidate 后的**主进程侧
/// 去抖自跑**（[`UnlockEventSink::schedule_self_run`]，
/// force=false）。两者必须走**同一条**编排，否则会重演本批修的缺陷形态：驱动侧和被驱动侧各持一份逻辑、
/// 其中一份漏了某个收口动作，UI 就永远停在「检测中」。
///
/// # 每条返回路径都 emit 终态
///
/// gating 短路 → emit blocked 快照；正常轮 → `UnlockRuntime::run` 内部 emit（TTL 快路 / S-gate / force-min /
/// notReady / commit 各路径均 emit）。唯一不 emit 的是归属校验丢弃腿，那条自带 invalidate → 排下一轮自跑。
/// 故前端拿得到终态是不变式，不靠调用方补。
///
/// `Err` = 建出口 pin 客户端失败（唯一硬失败面）。
pub(crate) async fn run_runtime_unlock_cycle(
    runtime: &AppRuntime,
    sink: impl UnlockEventSink + Clone + Send + Sync + 'static,
    force: bool,
) -> Result<UnlockSnapshot, String> {
    let cycle = prepare_unlock_cycle(runtime, &sink)?;
    execute_unlock_cycle(cycle, sink, force).await
}

enum UnlockCycle {
    Terminal(UnlockSnapshot),
    Live {
        unlock: Arc<UnlockRuntime>,
        local_proxy: LocalHttpProxy,
        epoch: u64,
    },
}

fn prepare_unlock_cycle(
    state: &AppRuntime,
    sink: &impl UnlockEventSink,
) -> Result<UnlockCycle, String> {
    // Capture epoch before gate inputs. Publication holds the lifecycle and detector fences.
    let epoch = state.unlock.epoch();
    state.proxy.with_unlock_gate_commit(|running, local_proxy| {
        let port = local_proxy.as_ref().map_or(0, |proxy| proxy.port);
        let blocked = compute_selected_exit_blocked(state, running);
        if let Some(reason) = unlock_gate_reason(running, port, blocked) {
            let snapshot = UnlockSnapshot::blocked(reason);
            return if state.unlock.publish_terminal(sink, epoch, &snapshot) {
                Ok(UnlockCycle::Terminal(snapshot))
            } else {
                Err("superseded".to_string())
            };
        }
        let local_proxy = local_proxy.ok_or_else(|| "unlock proxy unavailable".to_string())?;
        Ok(UnlockCycle::Live {
            unlock: state.unlock.clone(),
            local_proxy,
            epoch,
        })
    })
}

async fn execute_unlock_cycle(
    cycle: UnlockCycle,
    sink: impl UnlockEventSink + Clone + Send + Sync + 'static,
    force: bool,
) -> Result<UnlockSnapshot, String> {
    let (unlock, local_proxy, epoch0) = match cycle {
        UnlockCycle::Terminal(snapshot) => return Ok(snapshot),
        UnlockCycle::Live {
            unlock,
            local_proxy,
            epoch,
        } => (unlock, local_proxy, epoch),
    };
    let proxy_port = local_proxy.port;

    // ── 出口 pin：经本机 http 代理入站建客户端（桌面 mixed 口走当前分流出口；Android probe-proxy-in 走 proxy-selector）──
    //
    // **传输层 = `UnlockClient`（wreq + Chrome 131 指纹伪装），不是共享的 reqwest `HttpRuntime`**：
    // CF 按 TLS/JA3 指纹判自动化，rustls 形态会吃 1020/403（见 `polaris-unlock-transport` 模块文档）。
    // 出口 pin 语义与原 `HttpRuntime::via_local_proxy` 等价（同一本机 http 代理口的 HTTP CONNECT）。
    // gating 放行 ⟹ `proxy_port != 0` ⟹ `local_proxy` 为 `Some`（`unlock_gate_reason` 判 0 即短路）。
    let auth = local_proxy.auth.map(|auth| (auth.username, auth.password));
    let auth_ref = || auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
    let http = UnlockClient::via_local_proxy(proxy_port, auth_ref()).map_err(|e| {
        // warn：建不出客户端 = 这一轮**零 emit**，前端停在检测中。属「没有最终结果」的一种，必须可见。
        log::warn!("解锁检测：建出口 pin 客户端失败（proxy_port={proxy_port}）：{e}");
        e
    })?;
    let snap = unlock
        .run_at_epoch(&http, &sink, force, unix_millis, epoch0)
        .await;

    // ── warm 补测调度（#6）：partial-timeout（含 timeout 但非全超/受限）→ 5s 后定向重打 ──
    let restricted =
        is_restricted_egress_region(snap.egress.as_ref().and_then(|e| e.region.as_deref()));
    let has_timeout = snap
        .results
        .values()
        .any(|r| r.status == UnlockStatus::Timeout);
    let schedule_recheck = snap.checked_at.is_some()
        && has_timeout
        && !restricted
        && snap.low_confidence != Some(true);
    if schedule_recheck {
        let unlock2 = unlock.clone();
        let port = proxy_port;
        let auth2 = auth;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(WARM_RECHECK_DELAY_MS)).await;
            // epoch 守卫：调度期间有 invalidate（切节点/起停）→ 取消（别测旧出口）。
            if unlock2.epoch() != epoch0 {
                return;
            }
            let auth2 = auth2.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
            if let Ok(h) = UnlockClient::via_local_proxy(port, auth2) {
                let _ = unlock2.run_recheck(&h, &sink, epoch0, unix_millis).await;
            }
        });
    }

    Ok(snap)
}

#[cfg(test)]
mod tests;
