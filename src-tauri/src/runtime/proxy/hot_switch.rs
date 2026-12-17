//! H3/A4 热切与 selector 校正域：`switch_mode` 判定—执行两段式、selector 运行态校正与自证。
//!
//! 本模块的两条主线互不化简：**热切判定**（[`ProxyRuntime::classify_switch`] → [`ClassifiedSwitch`]，
//! 纯判定不含动作）与 **selector 校正**（H3：起核后把核里被 `cache_file.store_selected` 覆盖的
//! selector 选择拨回 config 意图）。前者回答「这次配置变更要不要重启」，后者回答「核当下真正选中的
//! 出口是不是 config 说的那个」——两个物理问题，各自的世代协调也各成一套（`generation` 是核世代、
//! `intent_generation` 是 selector 意图世代，latest-wins 由 [`super::selector_reconcile`] 持有）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
// `TestPutSink` 的记账原语（调用序 / 失败回放 / panic 注入）只在测试编译单元里存在。
#[cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicU32};
#[cfg(test)]
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::MutexGuard as AsyncMutexGuard;

use polaris_config_engine::builder::custom_rule_files::build_custom_rule_files;
use polaris_config_engine::builder::helpers::ServerLike;
use polaris_config_engine::builder::hotswitch::{
    can_skip_restart_for_added_unreferenced, plan_hot_switch, resolve_global_exit_tag,
    HotSwitchDeps, HotSwitchPut, RuleTargetEntry,
};
use polaris_config_engine::builder::mesh_mode::{
    dashboard_mode_selector, has_compiled_modes, selected_mode, DASHBOARD_SELECTOR, MESH_DIRECT,
    NORMAL,
};
use polaris_config_engine::builder::orchestration::{config_generation_norm, stable_stringify};
use polaris_config_engine::builder::outbounds::{build_outbounds, OutboundsDeps};
use polaris_config_engine::builder::{build_id_to_tag_map, GenerateConfigDeps};
use polaris_config_engine::singbox::{InboundUser, SingBoxConfig};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::dns_constants::{
    is_block_selection, is_direct_selection, is_sentinel_selection, DIRECT_TAG, PROXY_SELECTOR_TAG,
};
use polaris_config_engine::user_config::rule::RuleAction;
use polaris_config_engine::user_config::server_config::{
    is_mesh_node, lands_in_endpoints, Protocol, ServerConfig,
};
use polaris_core_supervisor::LifecycleKind;
use polaris_helper_proto::Platform;
use polaris_stats_engine::RuleIdentity;
use polaris_switch_engine::ConnectionSnapshot;
use polaris_switch_engine::{
    close_selected_connections, decide, select_connections_to_close, switched_pairs_from_puts,
    DecisionInput, HotSwitchOutcome, ManagementApi, ManagementError, PrecisionDisconnectOutcome,
    SwitchDecision, SwitchExecutor,
};

use crate::commands::speedtest::current_server_fingerprints;
use crate::runtime::management_api::{ClashModeStatus, GroupSelection, GrpcManagementApi};
use crate::runtime::node_fingerprints;

use super::network_settle::NetworkSettleGuard;
use super::route_replan::runtime_binding_roots_covered;
use super::runtime_config::StagedSaveOwner;
use super::selector_reconcile::{SelectorReconcileOutcome, SelectorReconcileRequest};
use super::{code, ProxyRuntime};
// `TestPutSink` 的解锁失效记录句柄按 §A.3 归 `unlock_refresh.rs`（尚未搬），当前仍在 façade。
#[cfg(test)]
use super::UnlockInvalidationProbe;

/// `config:classifyStaged` 的返回体（spec §2.3.4）：候选配置若落盘会走哪条腿。
///
/// `decision` 用 `&'static str` 而非枚举：它是**前端契约的字面量联合**
/// （`'hotSwitch' | 'noOp' | 'defer' | 'restart'`），派生 `Serialize` 的枚举会引入 tag 重命名这层
/// 无谓的间接。四个取值由 [`ProxyRuntime::classify_staged`] 单点产生，跨语言一致性由
/// `ui/src/contracts/staged-classification.test.ts` 从本文件解析后锁死。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedClassification {
    pub decision: &'static str,
    /// True only for an identified structural restart boundary. Pending Apply
    /// is separate: a daily HOT change can be pending without needing a restart.
    pub restart_required: bool,
    pub pending_apply: bool,
}

/// [`ProxyRuntime::classify_switch`] 的产物：判定结果，不含任何执行动作。
///
/// 四个变体一一对应 `switch_mode` 里**除 lifecycle 忙态之外**的全部早退腿 + 正式决策。
/// 变体本身携带执行侧需要的载荷（`new_cfg`），使执行侧无需重新解析一遍配置。
pub(super) enum ClassifiedSwitch {
    /// 核未运行：无核可切，配置留给下次 start 生成。
    NotRunning,
    /// 与运行核当前配置逐字节全等（键序无关）：什么都不用做。
    Unchanged,
    /// 判不出来 → 保守重启。载荷是**给日志用的原因**，不参与判定。
    Fallback(&'static str),
    /// 正式决策（switch-engine `decide` 的产物）+ 已解析的新配置。
    Decided {
        decision: SwitchDecision,
        /// `Box` 是因为 `UserConfig` 远大于其余变体，不装箱会把整个枚举撑到它的大小
        /// （clippy `large_enum_variant`）。
        new_cfg: Box<UserConfig>,
    },
}

/// 纯谓词：config 的 `selectedServerId` 是否指向 `servers` 里**真实存在**的节点。
///
/// 1:1 对齐 上游 `AutoSwitchService.runHeartbeat` 的 `config.servers.find(s => s.id === selectedServerId)`
/// 守卫。返回 `false` 的三种形态（自动换节点心跳据此**跳过**本 tick，防 direct 网络抖动误切走）：
/// - 无选中（`selectedServerId` 缺失）；
/// - direct 哨兵（`__direct__` 从不在 `servers` 数组里，故 find 不到 → false）；
/// - 选中节点已被删（订阅刷新 / 手动删）→ 悬挂 id 找不到。
pub(super) fn selected_server_present(config: &Value) -> bool {
    let Some(selected) = config.get("selectedServerId").and_then(Value::as_str) else {
        return false;
    };
    config
        .get("servers")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|s| s.get("id").and_then(Value::as_str) == Some(selected))
        })
}

/// 起核时刻的热切换基准快照（上游 ProxyManager 的三个 `this.*` 运行态字段的合并镜像）。
///
/// **只在起核路径刷新**（上游 :672 注释「仅此起核路径刷新（switchMode 的 defer/no-op 分支不刷）」）——
/// 热切换/defer 腿绝不动它：它描述的是「运行中的核实际起于什么」，而非「用户最新想要什么」。
/// 停核清空（上游 :1386-1388）。
#[derive(Debug, Clone, Default)]
pub(super) struct SwitchSnapshot {
    pub(super) mesh_mode_ready: bool,
    pub(super) dashboard_mode_selector: bool,
    /// id → outbound tag（上游 `currentIdToTagMap`，:3480 = `buildIdToTagMap(config.servers)`）。
    pub(super) id_to_tag: BTreeMap<String, String>,
    /// ruleKey → rule-sel 元数据（上游 `currentRuleTargetMap`，:3607）。
    pub(super) rule_target: BTreeMap<String, RuleTargetEntry>,
    /// 起核时真实 route 产物可证明的 raw 条件→用户名称；热切/暂存不改写。
    pub(super) named_rule_by_raw: BTreeMap<String, RuleIdentity>,
    /// 生成产物里落在 `endpoints[]` 的 tag（测速 `binding` 块的请求种类取材）。
    pub(super) endpoint_tags: BTreeSet<String>,
    /// 生成产物里带前置出站的 tag → 它的 `detour`（测速 `binding` 块的 `staticDetour` 取材）。
    pub(super) static_detours: BTreeMap<String, String>,
    /// id → **全维**指纹（[`modified_fingerprint`]，上游 `runningServersFingerprint`，:672）。
    ///
    /// 两个消费面，同一个问题的两种问法：
    /// - `switch-engine` 的重启判据（喂 `HotSwitchDeps::running_servers_fingerprint` 与
    ///   `can_skip_restart_for_added_unreferenced`）——「这改动会不会改变生成产物」。
    /// - `pending_changes().modified`——「运行核里跑的还是不是用户当前配置」。
    ///
    /// **与 [`Self::dirty_fingerprints`] 不可合并**：那一张回答「池里那个出口还能不能代表这个节点」，
    /// 是另一个问题，正确粒度本就更粗（改 `name` 要重启、但出口没变，测速值仍准）。
    ///
    /// [`modified_fingerprint`]: crate::runtime::node_fingerprints::modified_fingerprint
    pub(super) fingerprints: BTreeMap<String, String>,
    /// id → **5 维**指纹（[`dirty_fingerprint`]），测速 dirty 判据的「旧」侧。
    ///
    /// 与 `fingerprints` **同刻同源**（同一份 `user_config`、同一次 `build_switch_snapshot`），只是投影更粗。
    ///
    /// **为什么必须单独存一张而不是复用 `fingerprints`**：`partition_dirty` 的「新」侧
    /// （`commands/speedtest::current_server_fingerprints`）算的是 5 维串；拿全维表当「旧」侧 ⇒ 两种串永不相等
    /// ⇒ 凡在快照里的节点一律判 dirty ⇒ **整个测速波前每次都被免测**。收口前正是这个形态。
    ///
    /// [`dirty_fingerprint`]: crate::runtime::node_fingerprints::dirty_fingerprint
    pub(super) dirty_fingerprints: BTreeMap<String, String>,
    /// Full measurement identity resolved from the actual running input, including interface policy.
    pub(super) measurement_fingerprints: BTreeMap<String, String>,
    /// **§15**：运行核的测速探测池端口（`probe-in-k`，起核分配）。空 = 池未注入（分配失败/回滚）。
    /// 与 `running` 同生共死（起核就绪时随本快照置、停核清）→「有池端口 ⟺ 运行核有池」；`server_speed_test`
    /// 据此裁定走「主核 K 槽测速」还是回退「仅活跃出口」。`poolPorts[k] ↔ probe-selector-k`（1:1 槽绑定）。
    pub(super) probe_pool_ports: Vec<u16>,
    /// 运行核的专用出口探针端口（`probe-proxy-in`，固定走 `proxy-selector`）。`None` = 分配失败未注入。
    ///
    /// Android 上没有 `mixed-in`，解锁检测 / 出口 IP / 测速回退 / warm RTT 四条「经本机代理出网」的腿
    /// 改走它（见 [`ProxyRuntime::local_http_proxy`](super::ProxyRuntime::local_http_proxy)）。与本快照同生共死，
    /// 故「有端口 ⟺ 运行核里真有这个入站」。
    pub(super) probe_proxy_port: Option<u16>,
    /// 运行核回环探针/更新入站的一次性凭据（本次起核 CSPRNG 生成；桌面恒 `None`）。
    ///
    /// **只存内存**：不进 [`ProxyStatus`](super::ProxyStatus)（那个结构体序列化给渲染端、也会被整份打进日志），
    /// `Debug` 经 `InboundUser` 自身抹掉口令。停核随快照一起清掉。
    pub(super) loopback_auth: Option<InboundUser>,
}

/// `switch_mode` 的结果（供 command 层 / 测试断言；上游 switchMode 返 void，此处显式化以便可测）。
///
/// **可测性即门的射程**：上游的 switchMode 吞掉了走哪条腿的信息，测试只能从副作用反推；
/// 显式返回让「切节点走了热切腿而非重启腿」成为可直接断言的事实（§K7：门要能看见它守的东西）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// 热切换成功（selector PUT 全成功，核进程未重启）。
    HotSwitched,
    /// 生成无关变更（norm 等价 + 节点未变）→ 零热切零重启。
    NoOp,
    /// 仅变更未引用节点 → 免整核重启（下次被选中/重启时生效）。
    Deferred,
    /// The original selector response was lost and admits no exact recovery lookup.
    SelectionUnconfirmed { saved_revision: u64 },
    /// Core confirmed that the explicit exit selection did not apply.
    Rejected { saved_revision: u64 },
    /// 等待生命周期排队重放或其他尚未跟踪的收敛。
    Pending,
    /// 原选择的 Core 事务正在由后台对账，终态反馈仍归该意图。
    PendingReconciliation,
    /// 核未运行 → 仅更新配置引用（下次 start 按新配置生成）。
    NotRunning,
    /// 配置逐字节全等 → 仅更新引用即返回（上游 bug#5：防外化规则写失败时的无限重启循环）。
    Unchanged,
}

/// 生命周期在飞时保留的最新配置意图。显式选节点只重放选中 ID，settle 后再从当时的
/// 运行态构造投影；不能在 stop/start 空窗里缓存一份可能过期的完整 D 配置。
#[derive(Debug, Clone)]
pub(super) enum PendingSwitch {
    Config {
        config: Value,
        defer_restart: bool,
    },
    Selected {
        server_id: String,
        intent_generation: u64,
    },
}

pub(super) fn copy_selection_projection(destination: &mut Value, source: &Value) {
    let Some(object) = destination.as_object_mut() else {
        return;
    };
    for key in ["selectedServerId", "selectionIntent"] {
        match source.get(key) {
            Some(value) => {
                object.insert(key.into(), value.clone());
            }
            None => {
                object.remove(key);
            }
        }
    }
}

pub(super) enum SwitchApplyScope<'a> {
    Full,
    SelectedOnly {
        desired: &'a Value,
        owner: StagedSaveOwner,
    },
}

/// SelectOutbound 的 Ok 只证明请求被接受；显式选择的成功收据必须逐一读到本次目标。
/// None、空帧或缺任一 group 都是“尚无证据”，不能冒充成功。
fn selectors_match_puts(puts: &[HotSwitchPut], groups: Option<&[GroupSelection]>) -> bool {
    let Some(groups) = groups else { return false };
    !puts.is_empty()
        && puts.iter().all(|put| {
            groups
                .iter()
                .any(|group| group.tag == put.selector_tag && group.selected == put.member_tag)
        })
}

/// 自动故障切换比普通热切多一条运行态自证要求：PUT 成功后还要读回 selector 的真实选择。
/// 把这条最小能力抽象出来，生产接真实 gRPC，事务测试接内存替身；否则只能分别测试 executor 和
/// gRPC wire，中间“落盘但未自证/夹带完整 D 重启”的缝仍不可观测。
#[async_trait::async_trait]
pub(super) trait RuntimeSelectionApi: ManagementApi {
    async fn groups_snapshot(&self) -> Result<Vec<GroupSelection>, ManagementError>;
}

#[async_trait::async_trait]
impl RuntimeSelectionApi for GrpcManagementApi {
    async fn groups_snapshot(&self) -> Result<Vec<GroupSelection>, ManagementError> {
        GrpcManagementApi::groups_snapshot(self).await
    }
}

/// 单测用管理 API PUT 落点：**按调用序**记录 `(selectorTag, memberTag)` + 回放预置失败 + 可注入 panic。
///
/// 绝不碰宿主网络（不连 gRPC、不开端口）—— 真 PUT 属真机门。装配见
/// [`ProxyRuntime::management_api_stub`]。
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestPutSink {
    pub(super) mode: Mutex<Option<String>>,
    pub(super) mode_noop: AtomicBool,
    pub(super) on_mode: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) operations: Mutex<Vec<String>>,
    pub(super) follow_puts: AtomicBool,
    /// 全部 PUT 的调用序（含失败那几次 —— 重试腿的行为正是靠它断言的）。
    pub(super) calls: Mutex<Vec<(String, String)>>,
    /// 前 N 次 PUT 返回失败（模拟「管理 API 刚起还没接上」），其后成功。
    pub(super) fail_first: AtomicU32,
    pub(super) selection_response_lost: AtomicBool,
    /// 置真 → PUT 直接 panic（验续延的 `.finally()` 语义：panic 展开也必跑续延）。
    pub(super) panic_on_put: AtomicBool,
    /// 续延探针：装上 `RecordingErrorEmitter` 的解锁失效记录句柄后，每次 PUT 都抄一份**当时**的长度。
    ///
    /// 「续延必须晚于校正」是一条**时序**不变式 —— 只看终态（两件事都发生了）验不出顺序。抄这个长度
    /// 等于在 PUT 那一刻给续延拍一张照：全为 0 ⟺ 每一次 PUT 都发生在续延之前。
    pub(super) invalidation_probe: Mutex<Option<UnlockInvalidationProbe>>,
    /// 每次 PUT 时观测到的续延次数（见 `invalidation_probe`）。
    pub(super) observed_invalidations: Mutex<Vec<usize>>,
    /// 运行期 selector **读回**的预置快照（`SubscribeGroups` 首帧的桩）。
    ///
    /// `None`（默认）= 读不到 → 自证本轮不判定，与生产「管理 API 读失败」同一条码路 —— 于是既有
    /// H3 用例不必逐个预置也不会凭空多出告警。要驱动「运行期与意图分叉」必须显式摆上快照。
    pub(super) groups: Mutex<Option<Vec<GroupSelection>>>,
    /// Native snapshot including member/history metadata, using the same PUT harness.
    pub(super) native_groups: Mutex<Option<Vec<polaris_singbox_grpc::daemon::Group>>>,
    pub(super) connections: Mutex<Vec<ConnectionSnapshot>>,
    pub(super) closed_ids: Mutex<Vec<String>>,
    pub(super) on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) connection_snapshot_calls: AtomicU32,
    pub(super) legacy_selector_snapshot: AtomicBool,
    pub(super) connection_snapshot_error: Mutex<Option<ManagementError>>,
    pub(super) fail_at: Mutex<BTreeSet<usize>>,
    /// 在 PUT 边界制造新用户意图或 stop 世代跃迁，验证旧回执不会提交/起核。
    pub(super) on_put: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// 在运行期 group 读回边界制造 Full restart claim 或更新意图。
    pub(super) on_groups: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) groups_pause: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    /// 在 mode 状态读回边界抢占，覆盖 Get → Set 之间的检查点。
    pub(super) on_mode_status: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// Keep the plan's management channel pinned and reject each new RPC if stop/start has
/// replaced the core while an earlier RPC was awaiting a response.
struct GenerationManagementApi<'a> {
    runtime: &'a ProxyRuntime,
    api: &'a dyn ManagementApi,
    generation: u64,
    intent_generation: u64,
}

impl GenerationManagementApi<'_> {
    fn current_api(&self) -> Result<&dyn ManagementApi, ManagementError> {
        self.runtime
            .selector_operation_is_current(self.generation, self.intent_generation)
            .then_some(self.api)
            .ok_or(ManagementError::NotReady)
    }
}

#[async_trait::async_trait]
impl ManagementApi for GenerationManagementApi<'_> {
    async fn select_outbound(
        &self,
        selector_tag: &str,
        member_tag: &str,
    ) -> Result<(), ManagementError> {
        self.current_api()?
            .select_outbound(selector_tag, member_tag)
            .await
    }

    async fn close_connection(&self, id: &str) -> Result<(), ManagementError> {
        self.current_api()?.close_connection(id).await
    }

    async fn first_connection_snapshot(&self) -> Result<Vec<ConnectionSnapshot>, ManagementError> {
        self.current_api()?.first_connection_snapshot().await
    }

    async fn selector_connection_snapshot(
        &self,
    ) -> Result<(Vec<ConnectionSnapshot>, bool), ManagementError> {
        self.current_api()?.selector_connection_snapshot().await
    }
}

/// Freeze the existing scope helper's old IDs before PUT, but do not close them
/// until the caller has attested and published the logical exit change.
pub(super) struct PendingLogicalExitDisconnect {
    outcome: Option<PrecisionDisconnectOutcome>,
    /// Puts re-read at close for old-member connections opened after the capture.
    late_puts: Vec<HotSwitchPut>,
}

impl PendingLogicalExitDisconnect {
    pub(super) async fn capture(
        api: &dyn ManagementApi,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        interrupt: bool,
    ) -> Self {
        let mut late_puts = Vec::new();
        let outcome = if interrupt {
            let pairs = switched_pairs_from_puts(&plan.puts);
            Some(if pairs.is_empty() {
                PrecisionDisconnectOutcome::default()
            } else {
                match api.selector_connection_snapshot().await {
                    Ok((snapshot, _)) => {
                        late_puts = plan.puts.clone();
                        select_connections_to_close(&snapshot, &pairs)
                    }
                    Err(error) => PrecisionDisconnectOutcome {
                        snapshot_error: Some(error.to_string()),
                        ..PrecisionDisconnectOutcome::default()
                    },
                }
            })
        } else {
            None
        };
        Self { outcome, late_puts }
    }

    pub(super) async fn close(self, api: &dyn ManagementApi) -> Option<PrecisionDisconnectOutcome> {
        let mut outcome = self.outcome?;
        // Snapshot errors carry no IDs; they never trigger a late replacement read.
        // The selection is committed, so a live chain through (selector, old member)
        // that lacks the new member was opened on the old member after the capture.
        if !self.late_puts.is_empty() {
            match api.selector_connection_snapshot().await {
                Ok((snapshot, complete)) => {
                    // A native interrupt may already have removed captured IDs.
                    // Keep survivors by ID even if their displayed chain changed.
                    let captured: BTreeSet<_> = outcome.selected_ids.iter().collect();
                    let mut live = BTreeSet::new();
                    let mut late = Vec::new();
                    for c in snapshot {
                        if c.closed_at != 0 {
                            continue;
                        }
                        if captured.contains(&c.id) {
                            if complete {
                                live.insert(c.id);
                            }
                        } else if self.late_puts.iter().any(|p| {
                            p.old_member_tag.as_ref().is_some_and(|old| {
                                c.chains.contains(&p.selector_tag)
                                    && c.chains.contains(old)
                                    && !c.chains.contains(&p.member_tag)
                            })
                        }) {
                            late.push(c.id);
                        }
                    }
                    if complete {
                        outcome.selected_ids.retain(|id| live.contains(id));
                    }
                    outcome.selected_ids.extend(late);
                }
                Err(error) => outcome.snapshot_error = Some(error.to_string()),
            }
        }
        close_selected_connections(api, &mut outcome).await;
        if let Some(error) = &outcome.snapshot_error {
            log::warn!("logical exit disconnect snapshot failed: {error}");
        }
        if !outcome.failed_ids.is_empty() {
            log::warn!(
                "logical exit disconnect failed for {} captured IDs",
                outcome.failed_ids.len()
            );
        }
        Some(outcome)
    }
}

#[cfg(test)]
impl TestPutSink {
    fn put(&self, selector_tag: &str, member_tag: &str) -> Result<(), String> {
        self.operations
            .lock()
            .unwrap()
            .push(format!("selector:{selector_tag}:{member_tag}"));
        if let Some(probe) = self.invalidation_probe.lock().unwrap().as_ref() {
            let n = probe.lock().unwrap().len();
            self.observed_invalidations.lock().unwrap().push(n);
        }
        if self.panic_on_put.load(Ordering::SeqCst) {
            panic!("单测注入：PUT panic");
        }
        // 先记录再判失败：失败轮同样要留在序列里，否则「重试跟最新选中节点」这条断言无从取证。
        self.calls
            .lock()
            .unwrap()
            .push((selector_tag.to_string(), member_tag.to_string()));
        if let Some(callback) = self.on_put.lock().unwrap().take() {
            callback();
        }
        if self
            .fail_at
            .lock()
            .unwrap()
            .contains(&self.calls.lock().unwrap().len())
        {
            return Err("injected ordinal PUT failure".into());
        }
        if self.fail_first.load(Ordering::SeqCst) > 0 {
            self.fail_first.fetch_sub(1, Ordering::SeqCst);
            return Err("单测注入：PUT 失败（管理 API 未就绪）".into());
        }
        if self.follow_puts.load(Ordering::SeqCst) {
            if let Some(groups) = self.native_groups.lock().unwrap().as_mut() {
                if let Some(group) = groups.iter_mut().find(|group| group.tag == selector_tag) {
                    group.selected = member_tag.into();
                }
            }
            if let Some(groups) = self.groups.lock().unwrap().as_mut() {
                if let Some(group) = groups.iter_mut().find(|g| g.tag == selector_tag) {
                    group.selected = member_tag.into();
                }
            }
        }
        Ok(())
    }

    /// 已记录的 PUT 序列快照。
    pub(super) fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }

    /// 预置的运行期 group 快照（见 `groups` 字段）。
    fn groups(&self) -> Option<Vec<GroupSelection>> {
        if let Some(callback) = self.on_groups.lock().unwrap().take() {
            callback();
        }
        self.groups.lock().unwrap().clone()
    }

    fn clash_mode_status(&self) -> Option<ClashModeStatus> {
        if let Some(callback) = self.on_mode_status.lock().unwrap().take() {
            callback();
        }
        self.mode
            .lock()
            .ok()
            .and_then(|mode| mode.clone())
            .map(|current_mode| ClashModeStatus {
                mode_list: vec![NORMAL.into(), MESH_DIRECT.into()],
                current_mode,
            })
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl ManagementApi for TestPutSink {
    async fn select_outbound(
        &self,
        selector_tag: &str,
        member_tag: &str,
    ) -> Result<(), ManagementError> {
        self.put(selector_tag, member_tag)
            .map_err(ManagementError::Call)?;
        if self.selection_response_lost.load(Ordering::SeqCst) {
            return Err(ManagementError::SelectionUnconfirmed(
                "test deadline".into(),
            ));
        }
        Ok(())
    }

    async fn close_connection(&self, id: &str) -> Result<(), ManagementError> {
        if let Some(callback) = self.on_close.lock().unwrap().take() {
            callback();
        }
        self.closed_ids.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    async fn first_connection_snapshot(&self) -> Result<Vec<ConnectionSnapshot>, ManagementError> {
        self.connection_snapshot_calls
            .fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.connection_snapshot_error.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(self.connections.lock().unwrap().clone())
    }

    async fn selector_connection_snapshot(
        &self,
    ) -> Result<(Vec<ConnectionSnapshot>, bool), ManagementError> {
        Ok((
            self.first_connection_snapshot().await?,
            !self.legacy_selector_snapshot.load(Ordering::SeqCst),
        ))
    }
}

/// **H3 selector 校正的续延守卫** = 上游 `reassertSelectorSelection(...).finally(...)` 的 Rust 等价物。
///
/// 校正腿的任一出口（正常跑完 / 中途 `return` 放弃 / panic 展开）都必须跑续延
/// （[`ProxyRuntime::after_selector_reasserted`]）。写成「`await` 之后跟一行调用」在 panic 展开时会被
/// 跳过 —— 后果是解锁缓存永不失效，boot 窗口那轮经旧出口探到的脏结果永久留在缓存里，且零可见迹象。
struct ReassertSettledGuard {
    runtime: Arc<ProxyRuntime>,
    generation: u64,
    /// 只为把 network-settle RAII 生命期延长到 selector reassert 终局；Drop 即是它的消费点。
    _network_settle_guard: Option<NetworkSettleGuard>,
}
impl Drop for ReassertSettledGuard {
    fn drop(&mut self) {
        self.runtime
            .selector_reconcile
            .mark_reasserted(self.generation);
        self.runtime.after_selector_reasserted(self.generation);
    }
}

struct SelectorReconcileTaskGuard {
    runtime: Arc<ProxyRuntime>,
    armed: bool,
}

impl SelectorReconcileTaskGuard {
    fn new(runtime: Arc<ProxyRuntime>) -> Self {
        Self {
            runtime,
            armed: true,
        }
    }

    /// 正常退出已在状态锁内原子释放所有权；解除 panic/取消兜底，避免旧 guard 覆盖接班 worker。
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SelectorReconcileTaskGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // 正常退出前 worker 已在同锁内把 active=false。这里处理 panic/取消：先释放所有权；若期间
        // 已有新请求，重新走 enqueue 启动接班 worker，不能让一次 task 展开永久卡死单飞位。
        let pending = self.runtime.selector_reconcile.abort_active();
        if let Some(request) = pending {
            self.runtime
                .spawn_selector_reconciliation(request.generation, request.intent_generation);
        }
    }
}

/// **H3 校正腿的终局**——「运行期 selector 与生成产物分叉」这条轴上唯一有信息量的那一刻。
///
/// 校正腿此前是纯 best-effort：成功、放弃、PUT 全失败在调用方眼里**完全一样**（都是返回 `()`）。
/// 而「放弃 / PUT 全失败」恰恰就是 `cache_file` 旧选择原样留任的那个状态 —— 本 bug 的现场。
/// 把终局显式带回来，才谈得上告诉用户。
pub(super) struct ReassertOutcome {
    pub(super) stage1: Stage1Outcome,
    /// 阶段 2 **尝试过**的 `(selector_tag, member_tag)`。PUT 成败不记：成败由读回来的运行期值裁决，
    /// 记 PUT 返回值等于又退回「拿意图对账意图」。
    pub(super) rule_intents: Vec<(String, String)>,
}

/// [`ReassertOutcome`] 的阶段 1（`proxy-selector` 全局出口）终局。
pub(super) enum Stage1Outcome {
    /// PUT 成功，目标成员 tag（**已折入登录期让位**：未登录 TS 出口时这里是 `direct`，那是设计语义）。
    Applied { member_tag: String },
    /// Block mode has no global selector; rule selectors still require attestation.
    NoGlobalSelector,
    /// 选中节点不在运行核 tag 映射里 ⇒ 从未 PUT（上游 bug#5 的那条腿）。
    UnresolvedTag { selected_id: String },
    /// 跑满 [`ProxyRuntime::REASSERT_MAX_ROUNDS`] 轮，每轮 PUT 都失败（管理 API 不可用/恒拒）。
    PutExhausted { member_tag: String },
    /// 核已停 / 世代已变 → **主动退场，不是缺陷**：那个核已经不是用户在看的那个了。
    Abandoned,
}

/// 运行期 selector 自证的判定（纯值；[`Self::user_message`] 是它唯一的用户可见形态）。
///
/// 与 [`ExitAttestation`](super::startup::ExitAttestation) 的分工（**别合并**）：那个量的是「生成产物解出的出口」对「盘上选中节点」，
/// 两边都是**意图**，故对 `cache_file` 在起核时覆盖运行期选择这层恒盲 —— 真机血证下它必判 `Match`。
/// 本枚举量的是「核**现在实际**指着谁」对「校正腿的意图」，是唯一能看见那层覆盖的轴。
pub(super) enum SelectorAttestation {
    /// 运行期选择与校正意图一致，或本轮无从判定（见 [`attest_runtime_selection`] 的「没证据」约定）。
    Match,
    /// 校正腿**从未 PUT**：选中节点不在运行核 tag 映射里 ⇒ selector 原样停在 cache_file 的旧选择上。
    NeverReasserted { selected_id: String },
    /// 校正腿 PUT 跑满重试仍全失败 ⇒ 同上，selector 停在旧选择上。
    ReassertFailed { member_tag: String },
    /// PUT 成功了，但读回来的**全局**出口仍不是意图那个（核未采纳 / 被别的东西改回去了）。
    GlobalDrift {
        want: String,
        got: String,
        /// 同一快照里另有多少条分流规则也不一致（并进同一条文案，别刷屏）。
        rule_drifts: usize,
    },
    /// 全局出口对上了，但有 N 条分流规则的 selector 停在别处。
    RuleDrift {
        count: usize,
        sample_tag: String,
        want: String,
        got: String,
    },
}

impl SelectorAttestation {
    /// 用户可见文案。**统一以「未走/未按设置走」开头**，与 [`ExitAttestation::user_message`](super::startup::ExitAttestation::user_message) 同语气 ——
    /// 两者共用 [`code::EXIT_MISMATCH`]，渲染端归在同一条「出口误导腿」，文案风格不该分家。
    ///
    /// 三条放弃腿都以「请重新连接」收尾：校正腿是 best-effort，重连是用户手上**真能收敛**这件事的动作
    /// （下一次起核重跑整条校正），而不是一句无处着力的「请检查」。
    pub(super) fn user_message(&self) -> String {
        match self {
            Self::Match => String::new(),
            Self::NeverReasserted { selected_id } => format!(
                "启动后未能把出口切到选中节点（{selected_id} 不在本次启动的节点表中），流量可能仍走上一次的出口。请重新连接。"
            ),
            Self::ReassertFailed { member_tag } => format!(
                "启动后未能把出口切到选中节点「{member_tag}」（管理接口无响应），流量可能仍走上一次的出口。请重新连接。"
            ),
            Self::GlobalDrift {
                want,
                got,
                rule_drifts,
            } => {
                let tail = if *rule_drifts > 0 {
                    format!("，另有 {rule_drifts} 条分流规则的出口也不一致")
                } else {
                    String::new()
                };
                format!("流量未走选中节点「{want}」，核实际出口为「{got}」{tail}。请重新连接。")
            }
            Self::RuleDrift {
                count,
                sample_tag,
                want,
                got,
            } => format!(
                "有 {count} 条分流规则未走设定的节点（如「{sample_tag}」实际走「{got}」，应为「{want}」）。请重新连接。"
            ),
        }
    }
}

/// 运行期 selector 自证的**纯判定**（零 I/O）：拿校正腿的终局 + 读回来的运行期快照出结论。
///
/// # 「没证据」与「有问题」必须分开
///
/// `groups = None`（读不到：管理 API 连不上 / 首帧超时 / 核正在停）→ 判 [`SelectorAttestation::Match`]，
/// 只留日志。理由不是宽容，是**告警一旦有假就会被整体无视**（同 [`attest_effective_exit`](super::startup::attest_effective_exit) 门② 的取舍）：
/// 「没读到」根本不是「出口错了」的证据，而「读不到」这一侧本来就已经被
/// [`Stage1Outcome::PutExhausted`] 那条腿覆盖了 —— 管理 API 真的不可用时，PUT 早就先一步跑满重试并
/// 报出来了。两条腿一读一写盯同一件事，不需要在读侧再造一次同因异名的告警。
///
/// 同理，快照里**查不到** `proxy-selector` 这个 group（`sel(...) == None`）也只当没证据：能走到
/// `Applied` 说明这个 group 刚刚还接受过 PUT，读不到它属于核状态自身的异常，不是出口走错。
pub(super) fn attest_runtime_selection(
    outcome: &ReassertOutcome,
    groups: Option<&[GroupSelection]>,
) -> SelectorAttestation {
    let member_tag = match &outcome.stage1 {
        // 主动退场：那个核已被停/被换，读它、报它都是对着一个不存在的对象说话。
        Stage1Outcome::Abandoned => return SelectorAttestation::Match,
        Stage1Outcome::UnresolvedTag { selected_id } => {
            return SelectorAttestation::NeverReasserted {
                selected_id: selected_id.clone(),
            }
        }
        Stage1Outcome::PutExhausted { member_tag } => {
            return SelectorAttestation::ReassertFailed {
                member_tag: member_tag.clone(),
            }
        }
        Stage1Outcome::Applied { member_tag } => Some(member_tag),
        Stage1Outcome::NoGlobalSelector => None,
    };
    let Some(groups) = groups else {
        return SelectorAttestation::Match; // 没证据 ≠ 有问题，见上方
    };
    let selected_of = |tag: &str| {
        groups
            .iter()
            .find(|g| g.tag == tag)
            .map(|g| g.selected.as_str())
    };
    // 分流规则侧：只统计**读得到且值不对**的，读不到的一律不计（同上「没证据」约定）。
    let rule_drifts: Vec<(&str, &str, &str)> = outcome
        .rule_intents
        .iter()
        .filter_map(|(tag, want)| match selected_of(tag) {
            Some(got) if got != want => Some((tag.as_str(), want.as_str(), got)),
            _ => None,
        })
        .collect();
    // 全局出口优先报：它决定「所有未命中规则的流量从哪出去」，量级压过单条规则。
    if let (Some(got), Some(member_tag)) = (selected_of(PROXY_SELECTOR_TAG), member_tag) {
        if got != member_tag {
            return SelectorAttestation::GlobalDrift {
                want: member_tag.clone(),
                got: got.to_string(),
                rule_drifts: rule_drifts.len(),
            };
        }
    }
    match rule_drifts.first() {
        Some((tag, want, got)) => SelectorAttestation::RuleDrift {
            count: rule_drifts.len(),
            sample_tag: (*tag).to_string(),
            want: (*want).to_string(),
            got: (*got).to_string(),
        },
        None => SelectorAttestation::Match,
    }
}

/// Project one newly selected node onto the running graph. Android may also offer a new
/// Tailscale endpoint to the scoped graph transaction and its native writer admission.
pub(super) fn append_selected_outbound<'a>(
    runtime: &mut Value,
    desired: &'a Value,
    server_id: &str,
    platform: Platform,
) -> Option<&'a Value> {
    let running = runtime.get("servers")?.as_array()?;
    if running
        .iter()
        .any(|node| node.get("id").and_then(Value::as_str) == Some(server_id))
    {
        return None;
    }
    let mut matches = desired
        .get("servers")
        .and_then(Value::as_array)?
        .iter()
        .filter(|node| node.get("id").and_then(Value::as_str) == Some(server_id));
    let node = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let typed = serde_json::from_value::<ServerConfig>(node.clone()).ok()?;
    if platform == Platform::Android && typed.protocol == Protocol::Tailscale {
        if !super::tailnet_rules::selected_tailnet_identity_matches(runtime, desired, &typed) {
            log::debug!("显式 Tailscale 节点选择：目标身份尚未在当前运行配置中确认");
            return None;
        }
    } else if is_mesh_node(&typed) || lands_in_endpoints(typed.protocol) {
        return None;
    }
    runtime
        .get_mut("servers")?
        .as_array_mut()?
        .push(node.clone());
    Some(node)
}

impl ProxyRuntime {
    async fn clash_mode_status(&self) -> Option<ClashModeStatus> {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(Arc::clone))
        {
            return sink.clash_mode_status();
        }
        self.management_api().await.clash_mode_status().await.ok()
    }

    pub(super) async fn set_clash_mode_strict(
        &self,
        generation: u64,
        intent_generation: Option<u64>,
        mode: &str,
    ) -> bool {
        let is_current = || {
            intent_generation.map_or_else(
                || self.gate.generation() == generation,
                |intent| self.selector_operation_is_current(generation, intent),
            )
        };
        if !is_current() {
            return false;
        }
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone))
        {
            let Some(before) = sink.clash_mode_status() else {
                return false;
            };
            if before.mode_list.len() != 2
                || ![NORMAL, MESH_DIRECT]
                    .iter()
                    .all(|want| before.mode_list.iter().any(|name| name == want))
                || !before.mode_list.iter().any(|name| name == mode)
            {
                return false;
            }
            if !is_current() {
                return false;
            }
            if before.current_mode == mode {
                return true;
            }
            sink.operations.lock().unwrap().push(format!("mode:{mode}"));
            if !sink.mode_noop.load(Ordering::SeqCst) {
                *sink.mode.lock().unwrap() = Some(mode.into());
            }
            if let Some(callback) = sink.on_mode.lock().unwrap().take() {
                callback();
            }
            if !is_current() {
                return false;
            }
            return sink
                .clash_mode_status()
                .is_some_and(|s| s.current_mode == mode)
                && is_current();
        }
        // Keep one management client/channel for all three legs, and recheck the owner
        // after each await. A tonic channel can reconnect to the same port: these local
        // checks reject subsequent RPCs and stale receipts, but cannot revoke a single
        // RPC already in flight when another process takes over that port.
        let api = self.management_api().await;
        if !is_current() {
            return false;
        }
        let Ok(before) = api.clash_mode_status().await else {
            return false;
        };
        if !is_current() {
            return false;
        }
        if before.mode_list.len() != 2
            || ![NORMAL, MESH_DIRECT]
                .iter()
                .all(|want| before.mode_list.iter().any(|candidate| candidate == want))
            || !before.mode_list.iter().any(|candidate| candidate == mode)
        {
            return false;
        }
        if !is_current() {
            return false;
        }
        if before.current_mode == mode {
            return true;
        }
        #[cfg(target_os = "ios")]
        if !self
            .pause_ios_tailnet_writer(generation, None, Some((&before.current_mode, mode)))
            .await
            || !is_current()
        {
            return false;
        }
        if api.set_clash_mode(mode).await.is_err() {
            return false;
        }
        if !is_current() {
            return false;
        }
        api.clash_mode_status()
            .await
            .is_ok_and(|s| s.current_mode == mode)
            && is_current()
    }

    async fn rollback_selector_puts(
        &self,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        generation: u64,
    ) {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone))
        {
            for put in plan.puts.iter().rev() {
                if self.gate.generation() != generation {
                    return;
                }
                if let Some(old) = put.old_member_tag.as_deref() {
                    let _ = sink.put(&put.selector_tag, old);
                }
            }
            return;
        }
        let api = self.management_api().await;
        for put in plan.puts.iter().rev() {
            if self.gate.generation() != generation {
                return;
            }
            if let Some(old) = put.old_member_tag.as_deref() {
                let _ = api.select_outbound(&put.selector_tag, old).await;
            }
        }
    }

    /// Roll back a superseded transaction in an order that never exposes a split-only
    /// Tailscale endpoint under the normal public policy.
    pub(super) async fn rollback_mode_transition(
        &self,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        old_mode: &str,
        generation: u64,
    ) {
        if old_mode == MESH_DIRECT {
            if self.set_clash_mode_strict(generation, None, old_mode).await {
                self.rollback_selector_puts(plan, generation).await;
            }
        } else {
            self.rollback_selector_puts(plan, generation).await;
            if let Some(old_proxy) = plan
                .puts
                .iter()
                .find(|put| put.selector_tag == PROXY_SELECTOR_TAG)
                .and_then(|put| put.old_member_tag.as_deref())
            {
                if self.read_selector_groups().await.is_some_and(|groups| {
                    groups
                        .iter()
                        .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == old_proxy)
                }) {
                    let _ = self.set_clash_mode_strict(generation, None, old_mode).await;
                }
            }
        }
    }

    /// Runtime apply leaves split-only TS on the running graph in the hot-switch order:
    /// select direct, then make normal route/DNS live. A failed leg is rolled back;
    /// `Err(false)` means the old selector and mode could not be read back.
    pub(super) async fn leave_mesh_direct_before_publish(
        &self,
        generation: u64,
        intent_generation: u64,
    ) -> Result<polaris_config_engine::builder::hotswitch::HotSwitchPlan, bool> {
        let Some(old) = self.read_selector_groups().await.and_then(|groups| {
            groups
                .into_iter()
                .find(|group| group.tag == PROXY_SELECTOR_TAG)
                .map(|group| group.selected)
        }) else {
            return Err(true);
        };
        let plan = polaris_config_engine::builder::hotswitch::HotSwitchPlan {
            puts: vec![HotSwitchPut {
                selector_tag: PROXY_SELECTOR_TAG.into(),
                member_tag: DIRECT_TAG.into(),
                old_member_tag: Some(old),
            }],
            ..Default::default()
        };
        if self
            .put_outbound(PROXY_SELECTOR_TAG, DIRECT_TAG)
            .await
            .is_ok()
            && selectors_match_puts(&plan.puts, self.read_selector_groups().await.as_deref())
            && self
                .set_clash_mode_strict(generation, Some(intent_generation), NORMAL)
                .await
        {
            return Ok(plan);
        }
        Err(self.restore_mesh_direct(&plan, generation).await)
    }

    /// Roll back [`leave_mesh_direct_before_publish`](Self::leave_mesh_direct_before_publish)
    /// and prove the split-only endpoint is again under mesh-direct rules.
    pub(super) async fn restore_mesh_direct(
        &self,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        generation: u64,
    ) -> bool {
        self.rollback_mode_transition(plan, MESH_DIRECT, generation)
            .await;
        self.clash_mode_status()
            .await
            .is_some_and(|status| status.current_mode == MESH_DIRECT)
            && self.read_selector_groups().await.is_some_and(|groups| {
                plan.puts.iter().all(|put| {
                    groups.iter().any(|group| {
                        group.tag == put.selector_tag
                            && put.old_member_tag.as_deref() == Some(group.selected.as_str())
                    })
                })
            })
    }

    /// The current R snapshot can lag a superseded mode RPC. Verify the native mode and the
    /// dashboard's separate exit selector before any new intent, including an ordinary-only
    /// switch or an unchanged selection, is allowed to claim success.
    pub(super) async fn mesh_live_state_matches_current(&self, generation: u64) -> bool {
        if self.gate.generation() != generation {
            return false;
        }
        let running = self
            .current_config
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .and_then(|raw| serde_json::from_value::<UserConfig>(raw).ok());
        let Some(running) = running else {
            return false;
        };
        self.mesh_live_state_matches_config(&running, generation)
            .await
    }

    async fn mesh_live_state_matches_config(&self, expected: &UserConfig, generation: u64) -> bool {
        if self.gate.generation() != generation {
            return false;
        }
        let snapshot = self
            .switch_snapshot
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        let Some(snapshot) = snapshot else {
            return false;
        };
        if !snapshot.mesh_mode_ready {
            return true;
        }
        let expected_mode = selected_mode(expected);
        let status = self.clash_mode_status().await;
        if self.gate.generation() != generation {
            return false;
        }
        if !status.is_some_and(|status| {
            status.current_mode == expected_mode
                && status.mode_list.len() == 2
                && [NORMAL, MESH_DIRECT]
                    .iter()
                    .all(|mode| status.mode_list.iter().any(|name| name == mode))
        }) {
            return false;
        }
        let Some(expected_proxy) = resolve_global_exit_tag(
            expected.selected_server_id.as_deref(),
            Some(&snapshot.id_to_tag),
        ) else {
            return false;
        };
        let groups = self.read_selector_groups().await;
        if self.gate.generation() != generation {
            return false;
        }
        groups.is_some_and(|groups| {
            let proxy_matches = groups
                .iter()
                .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == expected_proxy);
            let dashboard_matches = !snapshot.dashboard_mode_selector
                || groups.iter().any(|group| {
                    group.tag == DASHBOARD_SELECTOR
                        && group.selected
                            == if expected_mode == MESH_DIRECT {
                                DIRECT_TAG
                            } else {
                                PROXY_SELECTOR_TAG
                            }
                });
            proxy_matches && dashboard_matches
        })
    }
    /// 起核时刻建热切换基准快照（上游 在 generateSingBoxConfig / startInternal 内回填三个 `this.*`）。
    ///
    /// 三份基准各自的真值来源（**逐条对齐 上游，不自创**）：
    /// - `id_to_tag`：`build_id_to_tag_map(servers)` —— 与 上游 :3480 同一函数、同一入参。
    ///   注：`build_outbounds` 内部另持一份**可变**副本（detour 死引用剔除会删 entry），但 上游的
    ///   `currentIdToTagMap` 存的正是**未剔除**的那份，且 config-engine 的 `generate.rs:204` 也用它
    ///   喂 route/dns → 此处保持一致。
    /// - `rule_target`：`build_outbounds` 产的 `pending_rule_selectors`，**再按「该 selector 是否真的
    ///   存在于生成出来的 outbounds」过滤** —— 1:1 复刻 上游 :3601-3610 的 `liveSelectorTags` 过滤
    ///   （detour 死引用剔除可能删空 rule-sel → 该 entry 不进 map）。
    /// - `fingerprints`：`server_fingerprint` 逐节点（上游 :672 `computeServersFingerprint`）。
    ///
    /// **为什么要重跑一次 `build_outbounds`**：`generate_sing_box_config` 只返回 `SingBoxConfig`，
    /// 不外露 `pending_rule_selectors`（上游 靠 `this.pendingRuleSelectors` 实例态取，Rust 侧是纯函数
    /// 无实例态），而 config-engine 本批**只读复用不可改签名** → 只能用其公开的 `build_outbounds` 重算。
    /// 重算使用同一保存配置；原生 DNS 策略不依赖 App 端口或快照特例。
    /// live-selector 过滤仍以真实生成产物为准，重算不一致的条目不会进入快照。
    pub(super) fn build_switch_snapshot(
        user_config: &UserConfig,
        singbox_config: &SingBoxConfig,
        deps: &GenerateConfigDeps,
    ) -> SwitchSnapshot {
        // ── id→tag ──
        struct SrvLike<'a>(&'a polaris_config_engine::user_config::server_config::ServerConfig);
        impl ServerLike for SrvLike<'_> {
            fn id(&self) -> &str {
                &self.0.id
            }
            fn name(&self) -> &str {
                &self.0.name
            }
        }
        let wrappers: Vec<SrvLike> = user_config.servers.iter().map(SrvLike).collect();
        let mut id_to_tag = build_id_to_tag_map(&wrappers);
        // The input list also contains pruned/login-only mesh nodes. Only actual
        // generated outbounds/endpoints are valid runtime selector or route evidence.
        let emitted: BTreeSet<&str> = singbox_config
            .outbounds
            .iter()
            .map(|outbound| outbound.tag.as_str())
            .chain(
                singbox_config
                    .endpoints
                    .iter()
                    .flatten()
                    .map(|endpoint| endpoint.tag.as_str()),
            )
            .collect();
        id_to_tag.retain(|_, tag| emitted.contains(tag.as_str()));

        // ── 节点指纹（两张表，两个问题；公式单点在 runtime::node_fingerprints，见其模块文档）──
        // ① 全维：喂 switch-engine 重启判据 + pending_changes().modified。
        let fingerprints = node_fingerprints::modified_table(&user_config.servers);
        // ② 5 维：喂测速 partition_dirty 的「旧」侧。必须与 speedtest 的「新」侧同公式，否则恒不等。
        let dirty_fingerprints = node_fingerprints::dirty_table(&user_config.servers);

        // ── rule-sel 映射（重算 + live 过滤）──
        // OutboundsDeps 逐字段镜像 config-engine `generate.rs:208-219`；漏一个字段就可能算出与运行核
        // 不同的 selector 集合（→ 被 live 过滤兜住，退化为「该规则不热切」而非 PUT 到错的 selector）。
        let system_interface_available =
            polaris_config_engine::builder::endpoint_routes::mesh_system_interface_available(
                user_config.proxy_mode_type,
                &deps.platform,
            );
        let mut outbounds_deps = OutboundsDeps {
            platform: deps.platform.clone(),
            arch: deps.arch.clone(),
            // 类型随 `OutboundsDeps` 由 `BTreeSet<String>` 改为 `BTreeMap<String, &'static str>`
            // （值 = 剔除原因 token，供 UI 说清「这个节点为什么不可用」）。此处是**预置为空**的
            // 入参，语义未变：`build_outbounds` 只往里写，不读预置内容。
            gate_invalid_nodes: std::collections::BTreeMap::new(),
            system_interface_available,
            probe_pool_ports: deps.probe_pool_ports.clone(),
            tailscale_state_dir_prefix: deps.tailscale_state_dir_prefix.clone(),
            has_cronet_lib: deps.has_cronet,
            log: deps.log,
        };
        let effective = polaris_config_engine::user_config::rules::project_process_conditions(
            user_config,
            Platform::parse(&deps.platform),
        );
        let rule_target = match build_outbounds(&effective, &mut outbounds_deps) {
            Ok(res) => {
                // live 裁判：真实生成产物里仍在的 selector tag（上游 liveSelectorTags）。
                let live: BTreeSet<&str> = singbox_config
                    .outbounds
                    .iter()
                    .filter(|o| o.type_field == "selector")
                    .map(|o| o.tag.as_str())
                    .collect();
                res.pending_rule_selectors
                    .into_iter()
                    .filter(|r| live.contains(r.selector_tag.as_str()))
                    .map(|r| {
                        (
                            r.rule_key,
                            RuleTargetEntry {
                                selector_tag: r.selector_tag,
                                member_tag: r.member_tag,
                            },
                        )
                    })
                    .collect()
            }
            // 重算失败（生成已成功却重算报错 = 二者已分叉）→ 空 map。空 map ≠ None：
            // 空 map 下规则热切换查不到 entry → 跳过该规则（上游 同款语义）；而 id_to_tag 仍在 →
            // 全局切节点仍可热切。分叉本身响亮记日志。
            Err(e) => {
                log::warn!("rule-sel 快照重算失败（规则热切换将退化为跳过）: {e}");
                BTreeMap::new()
            }
        };

        let named_rule_by_raw = super::rule_names::build_named_rule_snapshot(
            user_config,
            singbox_config,
            deps,
            &id_to_tag,
        );
        SwitchSnapshot {
            mesh_mode_ready: has_compiled_modes(singbox_config),
            dashboard_mode_selector: dashboard_mode_selector(singbox_config).is_some(),
            id_to_tag,
            rule_target,
            named_rule_by_raw,
            endpoint_tags: singbox_config
                .endpoints
                .iter()
                .flatten()
                .map(|endpoint| endpoint.tag.clone())
                .collect(),
            static_detours: singbox_config
                .outbounds
                .iter()
                .map(|outbound| (&outbound.tag, &outbound.detour))
                .chain(
                    singbox_config
                        .endpoints
                        .iter()
                        .flatten()
                        .map(|endpoint| (&endpoint.tag, &endpoint.detour)),
                )
                .filter_map(|(tag, detour)| Some((tag.clone(), detour.clone()?)))
                .collect(),
            fingerprints,
            dirty_fingerprints,
            measurement_fingerprints: node_fingerprints::measurement_table_config(user_config),
            // §15：与运行核 config 同源（deps.probe_pool_ports 正是本次 generate 注入的池端口）→ 快照即池真值。
            probe_pool_ports: deps.probe_pool_ports.clone(),
            // 同源同刻：本次 generate 实际注入的探针端口与凭据（凭据是否被发射由生成侧按平台决定，
            // 桌面上 `deps.loopback_auth` 本就是 `None`）。
            probe_proxy_port: deps.probe_proxy_port,
            loopback_auth: deps.loopback_auth.clone(),
        }
    }

    /// 应用一次配置变更（上游 `ProxyManager.switchMode`，:1746-1890）。
    ///
    /// **本仓此前无此路径** —— `server:switch` 等命令只落盘 + 广播 UI 事件，从不触达运行核；
    /// 唯一的入核手段是 `apply_pending`（恒全量重启）。本方法把既有的三腿决策接上生产路径：
    ///
    /// 1. lifecycle 在飞（depth>0）→ 暂存 + `set_switch_pending`，由 `end()` 排空重放（上游 :1752）。
    ///    **必须先于「核未运行」判**：restart 的 stop→start 空窗内核看起来没在跑，先判会把本次变更
    ///    永久丢弃（与 `apply_pending` 的 H-1 同型陷阱）。
    /// 2. 核未运行 → 仅更新 `current_config`（下次 start 按新配置生成）（上游 :1757）。
    /// 3. 与 `current_config` 逐字节全等 → 仅更新引用（上游 bug#5，:1767）。
    /// 4. `plan_hot_switch` + `decide` 三腿分发（switch-engine 既有纯逻辑，本处只喂参数 + 执行）。
    ///
    /// 返回 [`SwitchOutcome`] 供 command 层与测试断言走了哪条腿。
    #[cfg(test)]
    pub async fn switch_mode(self: &Arc<Self>, new_config: Value) -> SwitchOutcome {
        self.switch_mode_with(new_config, false).await
    }

    /// `Self::switch_mode` 带「保存只持久化」标志的形态（暂存层「保存」腿）。
    ///
    /// `defer_restart=true` 把所有会改变运行核的腿（selector PUT、must-restart、普通结构重启）
    /// 统一降为 Defer：磁盘已更新，但运行快照与 `current_config` 仍代表旧核，直到用户点击「立即应用」。
    /// 生成无关的 NoOp 保持原样，不凭空制造待应用提示。完整因果见 [`DecisionInput::defer_restart`]。
    ///
    /// **默认入口仍是 `Self::switch_mode`**（等价于本方法传 `false`）：配置写的十余个生产路径
    /// 全部经 `broadcast_config_changed` 汇流，只有那一处会按前端是否传 `deferRestart` 决定传什么。
    /// 新增写路径若直接调本方法并硬编码 `true`，等于绕过用户意图 —— 不要这么做。
    pub async fn switch_mode_with(
        self: &Arc<Self>,
        new_config: Value,
        defer_restart: bool,
    ) -> SwitchOutcome {
        let intent_generation = self.register_selector_intent();
        // 管理 API PUT、current_config commit 与重启判定必须是一个串行事务。尤其要排在 lifecycle
        // busy 判定之前：等待期间可能恰好进入/退出重启，拿锁后必须重新看当下 gate，而非沿用旧快照。
        let switch_guard = self.switch_serial.lock().await;
        self.switch_mode_locked(
            new_config,
            defer_restart,
            intent_generation,
            SwitchApplyScope::Full,
            &switch_guard,
        )
        .await
    }

    pub(crate) fn selector_operation_is_current(
        &self,
        generation: u64,
        intent_generation: u64,
    ) -> bool {
        self.gate.generation() == generation
            && self.core_running()
            && self.selector_reconcile.intent_generation() == intent_generation
    }

    /// The debounced Full restart claims the same intent lock before stopping the core. Keep
    /// the final selected-only check and R commit together, so a completed PUT cannot publish
    /// an obsolete running projection after that restart has claimed ownership. No disk config
    /// is read under this lock (config writers acquire their lock before publishing intent).
    pub(super) fn with_selected_projection_claim(
        self: &Arc<Self>,
        projected: &Value,
        generation: u64,
        intent_generation: u64,
        on_current: impl FnOnce(),
    ) -> bool {
        self.selector_reconcile.with_intent_claim(|current_intent| {
            if current_intent != intent_generation {
                return false;
            }
            if self.gate.generation() != generation || self.gate.is_busy() || !self.core_running() {
                if self.gate.is_busy() {
                    if let Some(server_id) =
                        projected.get("selectedServerId").and_then(Value::as_str)
                    {
                        self.queue_selected_switch(server_id, intent_generation);
                    }
                }
                return false;
            }
            on_current();
            true
        })
    }

    /// IPC 最终回执必须重新看意图与起停所有权。旧 PUT 即使返回 Pending，若已被
    /// 新选择或 Stop 接管，也不能伪称仍有一条属于它的排队操作。
    pub(crate) fn settle_selected_switch_receipt(
        &self,
        outcome: Option<SwitchOutcome>,
        starting_generation: u64,
        intent_generation: u64,
    ) -> Option<SwitchOutcome> {
        if !self.selector_intent_is_current(intent_generation) {
            return None;
        }
        let (generation, owner, lifecycle_busy) = self.gate.generation_state();
        if generation == starting_generation {
            // Start/Restart remains the last claimant after settling. Stop can
            // claim before entering its active scope, so keep that fence too.
            if matches!(outcome, Some(SwitchOutcome::Rejected { saved_revision } |
                SwitchOutcome::SelectionUnconfirmed { saved_revision })
                if lifecycle_busy || owner == Some(LifecycleKind::Stop)
                    || !self.core_running() || self.config.saved_revision() != saved_revision)
            {
                return None;
            }
            return outcome;
        }
        match owner {
            Some(LifecycleKind::Stop) => Some(SwitchOutcome::NotRunning),
            Some(LifecycleKind::Start | LifecycleKind::Restart)
                if matches!(outcome, Some(SwitchOutcome::Pending))
                    && self.pending_switch.read().ok().is_some_and(|pending| {
                        pending.as_ref().is_some_and(|(id, switch)| {
                            self.gate.pending().switch_id == Some(*id)
                                && matches!(switch, PendingSwitch::Selected { intent_generation: queued, .. }
                                    if *queued == intent_generation)
                        })
                    }) =>
            {
                Some(SwitchOutcome::Pending)
            }
            _ => None,
        }
    }

    /// Serialize immediate settings patches with live selector and config commits.
    pub(crate) async fn lock_config_patch(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.switch_serial.lock().await
    }

    /// App-only writes refresh process projections in publication order without
    /// acquiring a selector intent or offering any persisted graph to the Core.
    pub(crate) async fn project_latest_saved_config(&self, on_current: impl FnOnce(&Value) + Send) {
        let _serial = self.lock_config_patch().await;
        if let Ok(current) = self.config.current() {
            on_current(&current);
        }
    }

    /// 持久配置广播的专用入口。后端 writer 虽已串行落盘，解锁后各自 spawn 的 `switchMode`
    /// task 仍可能乱序。候选在取得 `switch_serial` 后已不是当前磁盘真值时必须作废；否则
    /// “新配置先入核、旧广播后入核”会让运行态最终退回旧版，而前端/磁盘都显示新版。
    pub async fn switch_persisted_config_if_current<F>(
        self: &Arc<Self>,
        mut candidate: Value,
        defer_restart: bool,
        intent_generation: u64,
        on_current: F,
    ) -> Option<SwitchOutcome>
    where
        F: FnOnce(&Value) + Send,
    {
        let switch_guard = self.switch_serial.lock().await;
        if self.selector_reconcile.intent_generation() != intent_generation {
            log::info!("switchMode：过期配置意图已被更新代次取代 → 作废");
            return None;
        }
        let mut latest = match self.config.current() {
            Ok(latest) => latest,
            Err(error) => {
                log::warn!("switchMode 落盘真值复核失败 → 保守作废本次广播: {error}");
                return None;
            }
        };
        // 隐私锁字段不参与代理生成，而广播入核侧一直剥除它们。两侧同投影后再判等，
        // 不能因磁盘有 hash、候选无 hash 就把每条合法广播都误判为过期。
        crate::commands::config::strip_privacy_secrets(&mut latest);
        crate::commands::config::strip_privacy_secrets(&mut candidate);
        // Geo 落位持同一把锁，只新增或更新标记。带上已落位的版本，保留恢复出厂删除标记的过期判定。
        if let (Some(next), Some(landed)) = (
            candidate.as_object_mut(),
            latest.get("builtinGeoMeta").filter(|meta| meta.is_object()),
        ) {
            let previous = next.get("builtinGeoMeta");
            if previous != Some(landed)
                && previous
                    .and_then(Value::as_object)
                    .is_none_or(|meta| meta.keys().all(|tag| landed.get(tag).is_some()))
            {
                next.insert("builtinGeoMeta".into(), landed.clone());
            }
        }
        if stable_stringify(&latest) != stable_stringify(&candidate) {
            log::info!("switchMode：过期配置广播已被更新磁盘版本取代 → 作废");
            return None;
        }
        // 应用侧投影（日志级别/原生主题）与入核共用同一个过期判定点。若留在命令层
        // 同步执行，旧广播虽不再退核，仍可最后把原生窗口主题/日志级别退回旧值。
        on_current(&candidate);
        Some(
            self.switch_mode_locked(
                candidate,
                defer_restart,
                intent_generation,
                SwitchApplyScope::Full,
                &switch_guard,
            )
            .await,
        )
    }

    /// 显式选择只下发出口意图及一个尚未进入 R 的合格目标节点。
    /// 修改已有运行节点与 D 中其它未应用的改动仍走显式 Apply。
    pub async fn switch_selected_server_if_current(
        self: &Arc<Self>,
        server_id: &str,
        intent_generation: u64,
    ) -> Result<Option<SwitchOutcome>, String> {
        let switch_guard = self.switch_serial.lock().await;
        if self.selector_reconcile.intent_generation() != intent_generation {
            return Ok(None);
        }
        let saved_revision = self.config.saved_revision();
        let latest = self.config.current().map_err(|e| e.to_string())?;
        if latest.get("selectedServerId").and_then(Value::as_str) != Some(server_id) {
            return Ok(None);
        }
        if self.gate.is_busy() {
            self.queue_selected_switch(server_id, intent_generation);
            return Ok(Some(SwitchOutcome::Pending));
        }
        if !self.core_running() || self.provider_exited() {
            return Ok(Some(SwitchOutcome::NotRunning));
        }
        let generation = self.gate.generation();
        let runtime = self
            .current_config
            .read()
            .map_err(|e| e.to_string())?
            .clone()
            .ok_or("运行核缺少当前配置基准")?;
        // D may already contain a non-direct mode that was never Applied. Projecting
        // block onto an actually direct R would not reject any traffic.
        if is_block_selection(Some(server_id))
            && runtime.get("proxyMode").and_then(Value::as_str) == Some("direct")
        {
            self.defer_selected_switch("运行核仍处于直连模式，阻断选择需要先应用模式变更");
            return Ok(Some(SwitchOutcome::Deferred));
        }
        let clean_member = self.switch_snapshot.read().ok().and_then(|g| {
            let snapshot = g.as_ref()?;
            if is_direct_selection(Some(server_id)) || is_block_selection(Some(server_id)) {
                return Some(true);
            }
            let expected = snapshot.fingerprints.get(server_id)?;
            let actual = node_fingerprints::modified_table_json(&latest);
            snapshot.id_to_tag.get(server_id)?;
            Some(actual.get(server_id) == Some(expected))
        }) == Some(true);
        let staged = self.config.staged_node_mask();
        if staged.pending && (!staged.scope_known || staged.node_ids.contains(server_id)) {
            self.defer_selected_switch("目标节点尚未在运行核中，或节点修改尚未应用");
            return Ok(Some(SwitchOutcome::Deferred));
        }
        let block_change =
            is_block_selection(runtime.get("selectedServerId").and_then(Value::as_str))
                != is_block_selection(Some(server_id));
        let mut projected = runtime;
        let Some(object) = projected.as_object_mut() else {
            self.defer_selected_switch("运行态配置无法构造节点选择投影");
            return Ok(Some(SwitchOutcome::Deferred));
        };
        object.insert(
            "selectedServerId".to_string(),
            Value::String(server_id.to_string()),
        );
        object.remove(polaris_store::SELECTION_INTENT_KEY);
        let owner = StagedSaveOwner {
            generation,
            intent: intent_generation,
            revision: saved_revision,
        };
        if !clean_member {
            if let Some(node) =
                append_selected_outbound(&mut projected, &latest, server_id, self.helper.platform())
            {
                let result =
                    Box::pin(self.apply_selected_runtime_candidate(projected, &latest, owner))
                        .await;
                let outcome = Self::runtime_result_outcome(&result);
                // Apply can first settle a retained receipt for another candidate.
                if outcome == SwitchOutcome::HotSwitched
                    && !self.current_config_snapshot().is_some_and(|running| {
                        running.get("selectedServerId").and_then(Value::as_str) == Some(server_id)
                            && running["servers"]
                                .as_array()
                                .is_some_and(|nodes| nodes.contains(node))
                    })
                {
                    return Ok(Some(SwitchOutcome::Pending));
                }
                return Ok(Some(outcome));
            }
            self.defer_selected_switch("目标节点尚未在运行核中，或节点修改尚未应用");
            return Ok(Some(SwitchOutcome::Deferred));
        }
        let recovers_mesh_modes = !is_sentinel_selection(Some(server_id))
            && self.runtime_config_baseline.read().is_ok_and(|baseline| {
                baseline.as_ref().is_some_and(|baseline| {
                    baseline.generation == generation && baseline.dormant_mesh_modes()
                })
            });
        if block_change || recovers_mesh_modes {
            let result =
                Box::pin(self.apply_selected_runtime_candidate(projected, &latest, owner)).await;
            let outcome = Self::runtime_result_outcome(&result);
            if outcome == SwitchOutcome::HotSwitched
                && !self.current_config_snapshot().is_some_and(|running| {
                    running.get("selectedServerId").and_then(Value::as_str) == Some(server_id)
                })
            {
                return Ok(Some(SwitchOutcome::Pending));
            }
            return Ok(Some(outcome));
        }
        // Auto and a concrete node are distinct user exits, even at the same leaf.
        // Retain dormant native groups until the next authorized structural reload.
        if let Some(outcome) = self.native_manual_exit(&projected, server_id, owner).await {
            return Ok(Some(outcome));
        }

        Ok(Some(
            self.switch_mode_locked(
                projected,
                false,
                intent_generation,
                SwitchApplyScope::SelectedOnly {
                    desired: &latest,
                    owner,
                },
                &switch_guard,
            )
            .await,
        ))
    }

    fn queue_selected_switch(&self, server_id: &str, intent_generation: u64) {
        let id = self.switch_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut pending) = self.pending_switch.write() {
            *pending = Some((
                id,
                PendingSwitch::Selected {
                    server_id: server_id.to_string(),
                    intent_generation,
                },
            ));
        }
        self.gate.set_switch_pending(id);
    }

    fn defer_selected_switch(&self, reason: &str) {
        log::info!("显式节点选择待应用：{reason}");
        self.push_pending_changes();
    }

    /// 选择命令的落盘前绑定校验应看本次**将入核的 R 投影**。D 里无关的“保存未应用”
    /// 绑定/规则不得阻止选择一个运行成员；若核未运行则仍验证完整启动候选。
    pub fn validate_selected_server_candidate_blocking(
        &self,
        candidate: &UserConfig,
    ) -> Result<(), String> {
        if !self.core_running() {
            return self.validate_required_bind_interfaces_blocking(candidate);
        }
        let runtime = self.current_config.read().map_err(|e| e.to_string())?;
        let Some(mut projected) = runtime.clone() else {
            return Err("运行核缺少当前配置基准".into());
        };
        let Some(selected) = candidate.selected_server_id.as_ref() else {
            return Err("未选择出口节点".into());
        };
        let Some(object) = projected.as_object_mut() else {
            return Err("运行态配置不是对象".into());
        };
        object.insert("selectedServerId".into(), Value::String(selected.clone()));
        object.remove(polaris_store::SELECTION_INTENT_KEY);
        let projected: UserConfig =
            serde_json::from_value(projected).map_err(|e| format!("运行态配置解析失败: {e}"))?;
        self.validate_required_bind_interfaces_blocking(&projected)
    }

    /// 调用方已持有 `switch_serial` 的执行半边。
    pub(super) async fn switch_mode_locked(
        self: &Arc<Self>,
        new_config: Value,
        defer_restart: bool,
        intent_generation: u64,
        scope: SwitchApplyScope<'_>,
        switch_guard: &AsyncMutexGuard<'_, ()>,
    ) -> SwitchOutcome {
        let selected_only = matches!(scope, SwitchApplyScope::SelectedOnly { .. });
        let switch_generation = self.gate.generation();
        // ── 腿 0：lifecycle 在飞 → 暂存重放（顺序门，见方法文档）──
        if self.gate.is_busy() {
            if selected_only {
                if let Some(server_id) = new_config.get("selectedServerId").and_then(Value::as_str)
                {
                    self.queue_selected_switch(server_id, intent_generation);
                }
            } else {
                let id = self.switch_seq.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut g) = self.pending_switch.write() {
                    *g = Some((
                        id,
                        PendingSwitch::Config {
                            config: new_config,
                            defer_restart,
                        },
                    ));
                }
                self.gate.set_switch_pending(id);
            }
            log::info!("switchMode：lifecycle 在飞（depth>0）→ 暂存，settle 后重放");
            return SwitchOutcome::Pending;
        }
        // D is the next Start's input; R and deferred deletions wait for the confirmed Stop/Start.
        if self.provider_exited() {
            log::info!("switchMode：iOS provider 已退出 → 仅保存（下次 start 生效）");
            return SwitchOutcome::NotRunning;
        }

        // Graph changes use the additive transaction; ordinary selector/no-op
        // controls retain their proven path. Save-only never mutates the runtime.
        if !defer_restart && self.core_running() {
            let graph_change = !matches!(
                self.classify_switch(&new_config, false),
                ClassifiedSwitch::Decided {
                    decision: SwitchDecision::HotSwitch(_) | SwitchDecision::NoOp,
                    ..
                } | ClassifiedSwitch::Unchanged
            );
            if graph_change {
                // 隔离大事务 future，避免普通 selector 热切也携带其内联状态机。
                let result = match scope {
                    SwitchApplyScope::Full => {
                        Box::pin(self.apply_runtime_candidate(new_config, true)).await
                    }
                    SwitchApplyScope::SelectedOnly { desired, owner } => {
                        Box::pin(self.apply_selected_runtime_candidate(new_config, desired, owner))
                            .await
                    }
                };
                return Self::runtime_result_outcome(&result);
            }
        }

        // 网卡绑定是 fail-closed 变更：目标接口不存在 / down 时，运行核继续保留旧配置，磁盘改动进入
        // 待应用态并提醒用户；绝不为了让热切换“成功”而把 bind_interface 去掉、静默走系统默认出口。
        // 解析失败仍由 classify_switch 保守判定为待应用；本门不授权重启。
        if let Ok(candidate) = serde_json::from_value::<UserConfig>(new_config.clone()) {
            if let Err(message) = self.validate_required_bind_interfaces(&candidate).await {
                self.set_nonfatal_error(&message, code::OUTBOUND_INTERFACE_UNAVAILABLE);
                self.restart_deferred.store(true, Ordering::SeqCst);
                self.push_pending_changes();
                return SwitchOutcome::Deferred;
            }
        }

        // R is only a committed snapshot. A superseded intent can have changed the native
        // mode (or dashboard selector) while leaving R untouched. Check the live controls
        // before every decision, including ordinary→ordinary and Unchanged/NoOp paths.
        let mesh_mode_ready = self
            .switch_snapshot
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().map(|snapshot| snapshot.mesh_mode_ready))
            .unwrap_or(false);
        if mesh_mode_ready
            && !self
                .mesh_live_state_matches_current(switch_generation)
                .await
        {
            if !self.selector_operation_is_current(switch_generation, intent_generation) {
                return SwitchOutcome::Pending;
            }
            self.selector_reconcile.mark_required();
            log::warn!("TS 双态运行核与当前配置基准不符 → 禁止虚报热切");
            if selected_only {
                if !self.with_selected_projection_claim(
                    &new_config,
                    switch_generation,
                    intent_generation,
                    || {},
                ) {
                    return SwitchOutcome::Pending;
                }
                return self.defer_selected_projection(
                    &new_config,
                    switch_generation,
                    intent_generation,
                );
            }
            if defer_restart {
                // D may also contain saved DNS/TUN/rule edits. Live-control drift does not
                // grant permission to apply those edits: keep R and the running core intact
                // until the user explicitly Applies the pending configuration.
                self.restart_deferred.store(true, Ordering::SeqCst);
                log::info!("TS 双态漂移但本次仅保存 → 留待显式 Apply，不调度重启");
                self.push_pending_changes();
                return SwitchOutcome::Deferred;
            }
            self.defer_runtime_apply();
            return SwitchOutcome::Deferred;
        }
        if self.gate.generation() != switch_generation
            || self.selector_reconcile.intent_generation() != intent_generation
        {
            return SwitchOutcome::Pending;
        }

        if self.gate.generation() != switch_generation
            || self.selector_reconcile.intent_generation() != intent_generation
        {
            return SwitchOutcome::Pending;
        }
        // Repair prior side effects to R, including save-only and equal projections.
        // Never let an expired owner restore bytes over a newer owner.
        if self.core_running() && self.has_uncommitted_rule_content() {
            let applied = self
                .current_config
                .read()
                .ok()
                .and_then(|v| v.clone())
                .and_then(|v| serde_json::from_value::<UserConfig>(v).ok());
            let repaired = if let Some(applied) = applied {
                self.sync_custom_rule_files(&applied, switch_generation, intent_generation)
                    .await
            } else {
                false
            };
            if !self.selector_operation_is_current(switch_generation, intent_generation) {
                self.push_pending_changes();
                return SwitchOutcome::Pending;
            }
            if !repaired {
                self.set_nonfatal_error("规则内容尚未确认，保留待应用状态", code::EXIT_MISMATCH);
                self.push_pending_changes();
                if defer_restart {
                    return SwitchOutcome::Deferred;
                }
                if selected_only {
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || {},
                    ) {
                        return SwitchOutcome::Pending;
                    }
                    return self.defer_selected_projection(
                        &new_config,
                        switch_generation,
                        intent_generation,
                    );
                }
                self.defer_runtime_apply();
                return SwitchOutcome::Deferred;
            }
        }

        // ── 腿 0.5 起的**判定**全部下沉 [`Self::classify_switch`]（纯读，无副作用）──
        // 本方法自此只负责「执行」：判据与 `config:classifyStaged` 逐字共用同一份。
        let (decision, new_cfg) = match self.classify_switch(&new_config, defer_restart) {
            ClassifiedSwitch::NotRunning => {
                if !selected_only {
                    self.commit_coex_current_config(new_config);
                    if !cfg!(target_os = "android") {
                        self.process_deferred_config_deletions().await;
                    }
                    self.selector_reconcile.clear_required();
                }
                // 停核时磁盘期望态天然就是下一次运行态；保存/订阅刷新写下的不可逆删除不应悬到
                // 下次连接才完成。journal 内仍按最新配置复核，重新加入的实体不会被误删。
                // Android 的独立 VPN 可能仍在用旧源，留给确认的 Stop 或运行中 Apply。
                log::info!("switchMode：核未运行 → 仅更新配置（下次 start 生效）");
                return SwitchOutcome::NotRunning;
            }
            ClassifiedSwitch::Unchanged => {
                if selected_only {
                    if !self.strict_confirm_selected(&new_config).await {
                        if !self.with_selected_projection_claim(
                            &new_config,
                            switch_generation,
                            intent_generation,
                            || {},
                        ) {
                            return SwitchOutcome::Pending;
                        }
                        return self.defer_selected_projection(
                            &new_config,
                            switch_generation,
                            intent_generation,
                        );
                    }
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || self.commit_selected_projection(&new_config, intent_generation),
                    ) {
                        return SwitchOutcome::Pending;
                    }
                } else {
                    self.commit_coex_current_config(new_config.clone());
                }
                self.reassert_if_selector_reconcile_required_locked(
                    &new_config,
                    switch_generation,
                    intent_generation,
                    switch_guard,
                )
                .await;
                #[cfg(target_os = "macos")]
                if self.scoped_exit_pending(switch_generation)
                    && !self
                        .reconcile_emitted_exit_route_then_probe(switch_generation, false)
                        .await
                {
                    return SwitchOutcome::Pending;
                }
                if self.scoped_exit_pending(switch_generation) {
                    return SwitchOutcome::Pending;
                }
                return SwitchOutcome::Unchanged;
            }
            ClassifiedSwitch::Fallback(why) => {
                if selected_only {
                    self.defer_selected_switch(why);
                    return SwitchOutcome::Deferred;
                }
                log::warn!("switchMode：{why} → 保持待应用，不隐式重启");
                self.defer_runtime_apply();
                return SwitchOutcome::Deferred;
            }
            ClassifiedSwitch::Decided { decision, new_cfg } => (decision, *new_cfg),
        };

        // ── 腿 3：三腿分发（决策全在 switch-engine，本处只执行）──
        if defer_restart {
            let rules_changed = self
                .current_config
                .read()
                .ok()
                .and_then(|v| v.clone())
                .and_then(|v| serde_json::from_value::<UserConfig>(v).ok())
                .map(|v| build_custom_rule_files(&v) != build_custom_rule_files(&new_cfg))
                .unwrap_or(true);
            if rules_changed {
                self.restart_deferred.store(true, Ordering::SeqCst);
                self.push_pending_changes();
                return SwitchOutcome::Deferred;
            }
        }

        // Do not commit R until exact loaded bytes are confirmed by this core.
        let applies_without_restart = !matches!(&decision, SwitchDecision::Restart)
            && !(matches!(&decision, SwitchDecision::Defer) && (defer_restart || selected_only));
        if applies_without_restart {
            let accepted = !self.custom_rule_files_degraded()
                && self
                    .sync_custom_rule_files(&new_cfg, switch_generation, intent_generation)
                    .await;
            if !self.selector_operation_is_current(switch_generation, intent_generation) {
                return SwitchOutcome::Pending;
            }
            if !accepted {
                if selected_only {
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || {},
                    ) {
                        return SwitchOutcome::Pending;
                    }
                    return self.defer_selected_projection(
                        &new_config,
                        switch_generation,
                        intent_generation,
                    );
                }
                self.defer_runtime_apply();
                return SwitchOutcome::Deferred;
            }
        }

        let outcome = match decision {
            SwitchDecision::HotSwitch(plan) => {
                // Block is expressed by generated reject routes, never by selector PUT.
                // The builder already classifies entry/exit as structural; keep the
                // executor fail-closed if that classification ever regresses.
                let old_is_block = self.current_config.read().ok().is_some_and(|current| {
                    is_block_selection(
                        current
                            .as_ref()
                            .and_then(|config| config.get("selectedServerId"))
                            .and_then(Value::as_str),
                    )
                });
                if selected_only
                    && (old_is_block
                        || is_block_selection(
                            new_config.get("selectedServerId").and_then(Value::as_str),
                        ))
                {
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || {},
                    ) {
                        return SwitchOutcome::Pending;
                    }
                    return self.defer_selected_projection(
                        &new_config,
                        switch_generation,
                        intent_generation,
                    );
                }
                let interrupt = new_cfg.interrupt_connections_on_switch == Some(true);
                let old_mode = self
                    .current_config
                    .read()
                    .ok()
                    .and_then(|raw| raw.as_ref().cloned())
                    .and_then(|raw| serde_json::from_value::<UserConfig>(raw).ok())
                    .map(|old| selected_mode(&old));
                let new_mode = selected_mode(&new_cfg);
                let mode_change = old_mode.filter(|old| *old != new_mode);
                if let Some(old_mode) = mode_change {
                    let ready = self
                        .switch_snapshot
                        .read()
                        .ok()
                        .and_then(|s| s.as_ref().map(|s| s.mesh_mode_ready))
                        .unwrap_or(false);
                    let current = self.clash_mode_status().await;
                    if !ready
                        || !current.is_some_and(|s| {
                            s.current_mode == old_mode
                                && s.mode_list.len() == 2
                                && [NORMAL, MESH_DIRECT]
                                    .iter()
                                    .all(|want| s.mode_list.iter().any(|m| m == want))
                        })
                    {
                        if !self.selector_operation_is_current(switch_generation, intent_generation)
                        {
                            return SwitchOutcome::Pending;
                        }
                        log::warn!("TS mode 热切前运行态无法自证 → 保持待应用，不隐式重启");
                        if selected_only {
                            return self.defer_selected_projection(
                                &new_config,
                                switch_generation,
                                intent_generation,
                            );
                        }
                        self.defer_runtime_apply();
                        return SwitchOutcome::Deferred;
                    }
                    // Entering a TS without an exit node: route/DNS must fall back to direct
                    // before proxy-selector points at a split-only endpoint.
                    if new_mode == MESH_DIRECT
                        && !self
                            .set_clash_mode_strict(
                                switch_generation,
                                Some(intent_generation),
                                MESH_DIRECT,
                            )
                            .await
                    {
                        if self.gate.generation() == switch_generation {
                            let _ = self
                                .set_clash_mode_strict(switch_generation, None, old_mode)
                                .await;
                        }
                        if !self.selector_operation_is_current(switch_generation, intent_generation)
                        {
                            self.selector_reconcile.mark_required();
                            self.push_pending_changes();
                            return SwitchOutcome::Pending;
                        }
                        if self.gate.generation() != switch_generation {
                            return SwitchOutcome::Pending;
                        }
                        log::warn!("TS mode 预切失败或读回不符 → 保持待应用，不隐式重启");
                        if selected_only {
                            return self.defer_selected_projection(
                                &new_config,
                                switch_generation,
                                intent_generation,
                            );
                        }
                        self.defer_runtime_apply();
                        return SwitchOutcome::Deferred;
                    }
                    if new_mode == MESH_DIRECT
                        && !self.selector_operation_is_current(switch_generation, intent_generation)
                    {
                        if self.gate.generation() == switch_generation {
                            let _ = self
                                .set_clash_mode_strict(switch_generation, None, old_mode)
                                .await;
                        }
                        self.selector_reconcile.mark_required();
                        return SwitchOutcome::Pending;
                    }
                }
                log::info!(
                    "switchMode：热切换腿（kind={:?}，{} 个 selector PUT，断连开关={interrupt}）",
                    plan.kind,
                    plan.puts.len()
                );
                // Capture old-member IDs before PUT; close them only after readback commits.
                let (outcome, captured) = self
                    .execute_hot_switch_plan_with_pre_switch_snapshot(
                        &plan,
                        interrupt,
                        switch_generation,
                        intent_generation,
                    )
                    .await;
                match outcome {
                    HotSwitchOutcome::Applied { .. } => {
                        // Leaving split-only TS: select a usable public exit first, then make
                        // normal route/DNS rules live. Strict mode readback is the commit gate.
                        if mode_change.is_some()
                            && new_mode == NORMAL
                            && (!selectors_match_puts(
                                &plan.puts,
                                self.read_selector_groups().await.as_deref(),
                            ) || !self
                                .set_clash_mode_strict(
                                    switch_generation,
                                    Some(intent_generation),
                                    NORMAL,
                                )
                                .await)
                        {
                            if !self
                                .selector_operation_is_current(switch_generation, intent_generation)
                            {
                                if self.gate.generation() == switch_generation {
                                    if let Some(old_mode) = mode_change {
                                        self.rollback_mode_transition(
                                            &plan,
                                            old_mode,
                                            switch_generation,
                                        )
                                        .await;
                                    }
                                }
                                self.selector_reconcile.mark_required();
                                self.push_pending_changes();
                                return SwitchOutcome::Pending;
                            }
                            if self.gate.generation() != switch_generation {
                                return SwitchOutcome::Pending;
                            }
                            if let Some(old_mode) = mode_change {
                                self.rollback_mode_transition(&plan, old_mode, switch_generation)
                                    .await;
                            }
                            log::warn!(
                                "TS mode 切回普通出口失败或读回不符 → 保持待应用，不隐式重启"
                            );
                            if selected_only {
                                return self.defer_selected_projection(
                                    &new_config,
                                    switch_generation,
                                    intent_generation,
                                );
                            }
                            self.defer_runtime_apply();
                            return SwitchOutcome::Deferred;
                        }
                        if mesh_mode_ready {
                            let groups = self.read_selector_groups().await;
                            if !selectors_match_puts(&plan.puts, groups.as_deref())
                                || !self
                                    .mesh_live_state_matches_config(&new_cfg, switch_generation)
                                    .await
                            {
                                if self.gate.generation() != switch_generation {
                                    return SwitchOutcome::Pending;
                                }
                                if let Some(old_mode) = mode_change {
                                    self.rollback_mode_transition(
                                        &plan,
                                        old_mode,
                                        switch_generation,
                                    )
                                    .await;
                                } else {
                                    self.rollback_selector_puts(&plan, switch_generation).await;
                                }
                                log::warn!("TS 热切 mode/proxy/dashboard 读回不符 → 保持待应用，不隐式重启");
                                if selected_only {
                                    return self.defer_selected_projection(
                                        &new_config,
                                        switch_generation,
                                        intent_generation,
                                    );
                                }
                                self.defer_runtime_apply();
                                return SwitchOutcome::Deferred;
                            }
                        }
                        let current = if selected_only {
                            self.with_selected_projection_claim(
                                &new_config,
                                switch_generation,
                                intent_generation,
                                || {},
                            )
                        } else {
                            self.selector_operation_is_current(switch_generation, intent_generation)
                        };
                        if !current {
                            if let Some(old_mode) = mode_change {
                                if self.gate.generation() == switch_generation {
                                    self.rollback_mode_transition(
                                        &plan,
                                        old_mode,
                                        switch_generation,
                                    )
                                    .await;
                                }
                            }
                            self.selector_reconcile.mark_required();
                            log::info!(
                                "switchMode：selector PUT 后发现更新配置意图/内核世代 → 交给新所有者收敛"
                            );
                            self.push_pending_changes();
                            return SwitchOutcome::Pending;
                        }
                        if selected_only {
                            let groups = self.read_selector_groups().await;
                            if !self.with_selected_projection_claim(
                                &new_config,
                                switch_generation,
                                intent_generation,
                                || {},
                            ) {
                                if let Some(old_mode) = mode_change {
                                    if self.gate.generation() == switch_generation {
                                        self.rollback_mode_transition(
                                            &plan,
                                            old_mode,
                                            switch_generation,
                                        )
                                        .await;
                                    }
                                }
                                self.selector_reconcile.mark_required();
                                return SwitchOutcome::Pending;
                            }
                            if !selectors_match_puts(&plan.puts, groups.as_deref()) {
                                if let Some(old_mode) = mode_change {
                                    self.rollback_mode_transition(
                                        &plan,
                                        old_mode,
                                        switch_generation,
                                    )
                                    .await;
                                }
                                log::warn!(
                                    "显式节点热切：PUT 未获严格运行态读回 → 保持选择投影待应用，不隐式重启"
                                );
                                return self.defer_selected_projection(
                                    &new_config,
                                    switch_generation,
                                    intent_generation,
                                );
                            }
                            if !self.with_selected_projection_claim(
                                &new_config,
                                switch_generation,
                                intent_generation,
                                || self.commit_selected_projection(&new_config, intent_generation),
                            ) {
                                if let Some(old_mode) = mode_change {
                                    if self.gate.generation() == switch_generation {
                                        self.rollback_mode_transition(
                                            &plan,
                                            old_mode,
                                            switch_generation,
                                        )
                                        .await;
                                    }
                                }
                                self.selector_reconcile.mark_required();
                                return SwitchOutcome::Pending;
                            }
                            // The `proxy-selector` PUT read back under `switch_serial` and is now
                            // App's record for this generation, as in the startup reassert.
                            if plan
                                .puts
                                .iter()
                                .any(|put| put.selector_tag == PROXY_SELECTOR_TAG)
                            {
                                self.selector_reconcile.mark_calibrated(switch_generation);
                            }
                        } else {
                            self.commit_applied(&new_config);
                        }
                        #[cfg(target_os = "ios")]
                        if mode_change.is_some() {
                            self.rebind_ios_tailnet_writer(switch_generation).await;
                        }
                        self.selector_reconcile.clear_required();
                        // C5：热切换可能切换了全局出口节点（到/离 TS System 全隧道出口）→ 对齐出口路由。
                        // 重启腿的出口路由由重启后 start_inner 的就绪后 reconcile 覆盖，故仅热切腿需在此显式对齐。
                        let scoped_exit_confirmed =
                            self.reconcile_emitted_exit_route(switch_generation).await;
                        let disconnect = self
                            .finish_logical_exit_disconnect(
                                captured,
                                switch_generation,
                                intent_generation,
                            )
                            .await;
                        if let Some(error) = disconnect
                            .as_ref()
                            .and_then(|d| d.snapshot_error.as_deref())
                        {
                            log::warn!("热切换完成，但精准断连快照失败：{error}");
                        }
                        // Report the running graph's own proxy-selector flag, generated
                        // only without auto members; selection PUTs never change it.
                        log::info!(
                            "switchMode：selector 已热切（核未重启），出口路由确认={scoped_exit_confirmed}，内核 selector 中断={}；应用侧补关 选中 {} / 确认 {} / 失败 {}",
                            if self.runtime_config_baseline.read().is_ok_and(|baseline| {
                                baseline.as_ref().is_some_and(|baseline| {
                                    baseline.generated.outbounds.iter().any(|outbound| {
                                        outbound.tag == PROXY_SELECTOR_TAG
                                            && outbound.interrupt_exist_connections == Some(true)
                                    })
                                })
                            }) {
                                "是"
                            } else {
                                "否"
                            },
                            disconnect.as_ref().map_or(0, |d| d.selected_ids.len()),
                            disconnect.as_ref().map_or(0, |d| d.closed_ids.len()),
                            disconnect.as_ref().map_or(0, |d| d.failed_ids.len())
                        );
                        // M1（上游 `proxyManager.on('unlock-invalidate')`，`index.ts:2006-2008`）：**任何**热切换
                        // ——切全局节点 / 改规则目标节点 / 两者——都可能换掉解锁检测走的出口或分流，故一律失效重测。
                        // 与 `commands/config.rs` 的 `selected_exit_changed` 腿的分工：那条只覆盖「选中出口变」，
                        // **kind=rules 的纯规则热切换它看不见**（selectedServerId 没动）→ 漏失效，正是 上游 M1 要堵的洞。
                        // 两条重叠触发无害：1500ms 去抖窗把它们合并成一轮（这正是去抖存在的理由之一）。
                        self.invalidate_unlock_cache(true, false);
                        // 同理（上游「节点热切换」触发点）：热切换换掉的正是出口本身 ⇒ 状态栏 IP + 旗面
                        // + 伴测延迟全部作废，须重探。留着旧值 = 用上一个出口冒充当前出口。
                        if scoped_exit_confirmed {
                            self.schedule_exit_ip_refresh(true);
                            SwitchOutcome::HotSwitched
                        } else {
                            SwitchOutcome::Pending
                        }
                    }
                    // Failure or missing readiness remains visibly pending. Do not
                    // fall through to no-op success or authorize an implicit restart.
                    // Explicit Apply performs capability-aware negotiation later.
                    other => {
                        if let Some(old_mode) = mode_change {
                            if self.gate.generation() == switch_generation {
                                self.rollback_mode_transition(&plan, old_mode, switch_generation)
                                    .await;
                            }
                        }
                        if !self.selector_operation_is_current(switch_generation, intent_generation)
                        {
                            self.selector_reconcile.mark_required();
                            self.push_pending_changes();
                            return SwitchOutcome::Pending;
                        }
                        if selected_only
                            && !self.with_selected_projection_claim(
                                &new_config,
                                switch_generation,
                                intent_generation,
                                || {},
                            )
                        {
                            self.selector_reconcile.mark_required();
                            return SwitchOutcome::Pending;
                        }
                        if let (
                            SwitchApplyScope::SelectedOnly { owner, .. },
                            HotSwitchOutcome::Failed {
                                error: ManagementError::SelectionUnconfirmed(_),
                                ..
                            },
                        ) = (&scope, &other)
                        {
                            log::warn!("显式节点热切结果未确认：{other:?}");
                            // The saved choice and last confirmed runtime still
                            // differ, so the normal Apply action stays available.
                            self.push_pending_changes();
                            return SwitchOutcome::SelectionUnconfirmed {
                                saved_revision: owner.revision,
                            };
                        }
                        log::warn!(
                            "switchMode：热切换失败（{other:?}）→ 保持待应用，等待显式 Apply"
                        );
                        if selected_only {
                            return self.defer_selected_projection(
                                &new_config,
                                switch_generation,
                                intent_generation,
                            );
                        } else {
                            self.defer_runtime_apply();
                        }
                        SwitchOutcome::Deferred
                    }
                }
            }
            SwitchDecision::NoOp => {
                log::info!("switchMode：生成无关变更（norm 等价 + 节点未变）→ 零重启");
                if selected_only {
                    if !self.strict_confirm_selected(&new_config).await {
                        if !self.with_selected_projection_claim(
                            &new_config,
                            switch_generation,
                            intent_generation,
                            || {},
                        ) {
                            return SwitchOutcome::Pending;
                        }
                        return self.defer_selected_projection(
                            &new_config,
                            switch_generation,
                            intent_generation,
                        );
                    }
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || self.commit_selected_projection(&new_config, intent_generation),
                    ) {
                        return SwitchOutcome::Pending;
                    }
                } else {
                    self.commit_applied(&new_config);
                }
                #[cfg(target_os = "macos")]
                if self.scoped_exit_pending(switch_generation)
                    && !self
                        .reconcile_emitted_exit_route_then_probe(switch_generation, false)
                        .await
                {
                    return SwitchOutcome::Pending;
                }
                if self.scoped_exit_pending(switch_generation) {
                    SwitchOutcome::Pending
                } else {
                    SwitchOutcome::NoOp
                }
            }
            SwitchDecision::Defer => {
                if selected_only {
                    self.defer_selected_switch("目标需要生成新的内核配置");
                    return SwitchOutcome::Deferred;
                }
                if defer_restart {
                    // 记账：这次落盘没进核。**不得**调用 commit_applied——current_config 是后续热切
                    // 规划的旧侧，必须继续代表真实运行核；把磁盘期望态写进去会让下一次后台变更基于
                    // 一个从未入核的中间态规划 PUT。节点差集看不见非节点变更，故另留 debt 标志。
                    self.restart_deferred.store(true, Ordering::SeqCst);
                    log::info!(
                        "switchMode：「保存只持久化」→ 运行核保持原样，等用户点「立即应用」"
                    );
                } else {
                    log::info!("switchMode：仅变更未引用节点 → 免重启（下次启动/被选中时生效）");
                    self.commit_applied(&new_config);
                }
                SwitchOutcome::Deferred
            }
            SwitchDecision::Restart => {
                if selected_only {
                    if !self.with_selected_projection_claim(
                        &new_config,
                        switch_generation,
                        intent_generation,
                        || {},
                    ) {
                        return SwitchOutcome::Pending;
                    }
                    return self.defer_selected_projection(
                        &new_config,
                        switch_generation,
                        intent_generation,
                    );
                }
                log::info!("switchMode：结构性变更 → 等待显式 Apply/重启确认");
                self.defer_runtime_apply();
                SwitchOutcome::Deferred
            }
        };
        // A4 触发点②：非重启腿提交后对账登录期出口让位。覆盖两类驱动——
        //  · 切出口（HotSwitched）：切走原让位出口 → stale 复位（清 flag，不 PUT，selector 已被 planHotSwitch 移走）；
        //  · 切「meshLoginFallbackDirect 开关」（NoOp：该字段排除出 norm → 走 no-op 腿）：关开关须即刻 disengage 切回出口。
        // 重启腿不在此对账——重启后 start_inner 的预置 + 首帧 reconcile 覆盖。
        if !matches!(outcome, SwitchOutcome::Deferred)
            && !(defer_restart && matches!(outcome, SwitchOutcome::Deferred))
        {
            if let Some(reconcile_config) = self
                .current_config
                .read()
                .ok()
                .and_then(|guard| guard.clone())
            {
                self.reassert_if_selector_reconcile_required_locked(
                    &reconcile_config,
                    switch_generation,
                    intent_generation,
                    switch_guard,
                )
                .await;
            }
            self.reconcile_login_fallback_locked(switch_guard).await;
        }
        // R2 待应用差集 PUSH（单点，最小 runtime 面）：任何经 switch_mode 的落盘（增/删/改节点、排序、
        // `server:switch`）= 上游 `configChanged` 触发点 → 推当下差集给 UI。Defer 腿 added 非空 → 操作条现；
        // 重启腿此刻起核快照未刷、added 仍非空 = **真·待应用**（重启落地后由前端 onStarted pull 清），与 上游
        // 「configChanged 显示、started 清空」同型，非 bug。emitter 未接线（单测）静默跳过，不打断本腿。
        self.push_pending_changes();
        outcome
    }

    /// 双不自证后的最小恢复事务：只把 D.selectedServerId 对应的 clean 运行成员写回
    /// `proxy-selector`，绝不把 D 中其它待 Apply 字段送入运行核，也绝不以整核重启兜底。
    pub(super) async fn reconcile_persisted_selector_with_api(
        self: &Arc<Self>,
        generation: u64,
        intent_generation: u64,
        api: &dyn RuntimeSelectionApi,
    ) -> SelectorReconcileOutcome {
        let switch_guard = self.switch_serial.lock().await;
        if !self.selector_operation_is_current(generation, intent_generation) {
            return SelectorReconcileOutcome::Superseded;
        }
        if self.gate.is_busy() {
            return SelectorReconcileOutcome::Failed;
        }

        let disk = match self.config.current() {
            Ok(config) => config,
            Err(error) => {
                log::warn!("selector 后台对账读取 D 失败：{error}");
                return SelectorReconcileOutcome::Failed;
            }
        };
        let Some(target_id) = disk
            .get("selectedServerId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return SelectorReconcileOutcome::NotEligible;
        };
        let Some(mut reconciled_runtime) = self
            .current_config
            .read()
            .ok()
            .and_then(|guard| guard.clone())
        else {
            return SelectorReconcileOutcome::NotEligible;
        };
        if reconciled_runtime
            .get("selectedServerId")
            .and_then(Value::as_str)
            == Some(target_id)
        {
            return SelectorReconcileOutcome::Converged;
        }

        let staged = self.config.staged_node_mask();
        if staged.pending && (!staged.scope_known || staged.node_ids.contains(target_id)) {
            return SelectorReconcileOutcome::NotEligible;
        }
        let Some((target_tag, running_fingerprint)) =
            self.switch_snapshot.read().ok().and_then(|guard| {
                guard.as_ref().and_then(|snapshot| {
                    Some((
                        snapshot.id_to_tag.get(target_id)?.clone(),
                        snapshot.dirty_fingerprints.get(target_id)?.clone(),
                    ))
                })
            })
        else {
            return SelectorReconcileOutcome::NotEligible;
        };
        if current_server_fingerprints(&disk).get(target_id) != Some(&running_fingerprint) {
            return SelectorReconcileOutcome::NotEligible;
        }
        let Some(runtime_object) = reconciled_runtime.as_object_mut() else {
            return SelectorReconcileOutcome::NotEligible;
        };
        runtime_object.insert(
            "selectedServerId".to_string(),
            Value::String(target_id.to_string()),
        );
        let Ok(_) = serde_json::from_value::<UserConfig>(reconciled_runtime.clone()) else {
            return SelectorReconcileOutcome::NotEligible;
        };
        if !self.runtime_physical_targets_ready(&reconciled_runtime) {
            return SelectorReconcileOutcome::NotEligible;
        }

        if api
            .select_outbound(PROXY_SELECTOR_TAG, &target_tag)
            .await
            .is_err()
        {
            if !self.selector_operation_is_current(generation, intent_generation) {
                return SelectorReconcileOutcome::Superseded;
            }
            return SelectorReconcileOutcome::Failed;
        }
        if !self.selector_operation_is_current(generation, intent_generation) {
            return SelectorReconcileOutcome::Superseded;
        }
        let attested = api.groups_snapshot().await.ok().is_some_and(|groups| {
            groups
                .iter()
                .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == target_tag)
        });
        if !self.selector_operation_is_current(generation, intent_generation) {
            return SelectorReconcileOutcome::Superseded;
        }
        if !attested {
            return SelectorReconcileOutcome::Failed;
        }

        self.commit_applied(&reconciled_runtime);
        self.selector_reconcile.clear_required();
        let scoped_exit_confirmed = self.reconcile_emitted_exit_route(generation).await;
        if !self.selector_operation_is_current(generation, intent_generation) {
            return SelectorReconcileOutcome::Superseded;
        }
        self.invalidate_unlock_cache(true, false);
        if scoped_exit_confirmed {
            self.schedule_exit_ip_refresh(true);
        }
        self.reconcile_login_fallback_locked(&switch_guard).await;
        if !self.selector_operation_is_current(generation, intent_generation) {
            return SelectorReconcileOutcome::Superseded;
        }
        self.push_pending_changes();
        self.clear_nonfatal_error_if(code::EXIT_MISMATCH);
        if let Some(emitter) = self.error_emitter.get() {
            emitter.emit_config_changed();
        }
        SelectorReconcileOutcome::Applied
    }

    pub(super) fn spawn_selector_reconciliation(
        self: &Arc<Self>,
        generation: u64,
        intent_generation: u64,
    ) {
        let request = SelectorReconcileRequest {
            generation,
            intent_generation,
        };
        let should_spawn = self.selector_reconcile.enqueue(request);
        if !should_spawn {
            return;
        }
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut active = SelectorReconcileTaskGuard::new(Arc::clone(&me));
            let mut delay = Duration::from_millis(200);
            let mut retry = None;
            loop {
                let Some(request) = me.selector_reconcile.take_latest_or_finish(retry.take())
                else {
                    active.disarm();
                    break;
                };
                let api = me.management_api().await;
                match me
                    .reconcile_persisted_selector_with_api(
                        request.generation,
                        request.intent_generation,
                        &api,
                    )
                    .await
                {
                    SelectorReconcileOutcome::Applied => {
                        log::info!("selector 后台对账完成：D/R 已收敛");
                    }
                    SelectorReconcileOutcome::Converged
                    | SelectorReconcileOutcome::Superseded
                    | SelectorReconcileOutcome::NotEligible => {}
                    SelectorReconcileOutcome::Failed => {
                        retry = Some(request);
                    }
                }
                if retry.is_some() {
                    // Notify 保存单个 permit；新请求即使发生在 select 建 waiter 之前，也会让这一轮立即
                    // 返回并在循环顶部以 pending 覆盖旧 retry，不会白等当前退避。
                    if me.selector_reconcile.wait_for_retry_or_newer(delay).await {
                        delay = Duration::from_millis(200);
                        continue;
                    }
                    delay = std::cmp::min(delay.saturating_mul(2), Duration::from_secs(5));
                } else {
                    delay = Duration::from_millis(200);
                }
            }
        });
    }

    /// [`Self::switch_mode_with`] 的**纯判定半边**：候选配置会落哪条腿，不产生任何副作用。
    ///
    /// `config:classifyStaged` 与选择器切换共用本地判据。涉及 Core 配置的改动继续由 Core Plan 确认。
    ///
    /// # 不含 lifecycle 在飞那一腿（腿 0）
    ///
    /// 「lifecycle 在飞 → 暂存重放」是**时机**而非判据：暂存的那份配置排空后仍会走完整判定。
    /// 把瞬时的忙态算进预告，会让同一批改动在核重启窗口内被预告成另一种结果。
    pub(super) fn classify_switch(
        &self,
        new_config: &Value,
        defer_restart: bool,
    ) -> ClassifiedSwitch {
        // 腿 0.5：核未运行 → 无核可切（下次 start 按新配置生成）。
        if !self.core_running() {
            return ClassifiedSwitch::NotRunning;
        }

        // 核在跑却无 current_config = 不可能态（start 就绪时必置）。保守走重启，绝不猜。
        let Some(old_value) = self.current_config.read().ok().and_then(|g| g.clone()) else {
            return ClassifiedSwitch::Fallback("核在跑但无 current_config 基准");
        };

        // 腿 1：逐字节全等 → 仅更新引用（上游 bug#5）。
        // 键序无关比较：ConfigManager 落盘/回读可能改键序，裸 == 会把「没变」误判成「变了」→ 无谓重启。
        if stable_stringify(new_config) == stable_stringify(&old_value) {
            return ClassifiedSwitch::Unchanged;
        }

        // This host effect is deliberately absent from the typed Core norm.
        // Never let NoOp or selector PUT accept it on behalf of a full Apply.
        if super::dns_takeover::host_dns_takeover_changed(
            self.helper.platform(),
            &old_value,
            new_config,
        ) {
            let Ok(new_cfg) = serde_json::from_value::<UserConfig>(new_config.clone()) else {
                return ClassifiedSwitch::Fallback("配置解析失败");
            };
            return ClassifiedSwitch::Decided {
                decision: if defer_restart {
                    SwitchDecision::Defer
                } else {
                    SwitchDecision::Restart
                },
                new_cfg: Box::new(new_cfg),
            };
        }

        // A raw binding change can filter accepted planning hosts even when the
        // typed norm and selector plan are equal. Save keeps R intact; explicit
        // Apply must generate from the accepted baseline and retain its physical
        // TUN restart-choice gate. Never let selector/no-op commit this debt.
        if super::tailnet_rules::tailnet_generation_identity(&old_value)
            != super::tailnet_rules::tailnet_generation_identity(new_config)
        {
            return ClassifiedSwitch::Fallback("Tailnet 生成身份待显式应用");
        }

        // 腿 2：解析 + 规划。
        // 任一侧解析失败 → 保守重启（fail-closed）：热切换靠精确 diff，解析不出就无从判断，
        // 保持待应用并等待显式处理，不能把无法判定的变更当成无操作成功。
        use super::runtime_config::user_config_for_runtime_comparison;
        let platform = self.helper.platform();
        let (Ok(old_cfg), Ok(new_cfg)) = (
            user_config_for_runtime_comparison(old_value, platform),
            user_config_for_runtime_comparison(new_config.clone(), platform),
        ) else {
            return ClassifiedSwitch::Fallback("配置解析失败");
        };

        // TUN 的逐目的网卡事实只在起核前（TUN 尚未接管路由时）可信。当前会话未覆盖的 automatic
        // physical root 不能靠 selector PUT 临时补算：活 TUN 下查询会命中 Polaris 自己，得到错误接口。
        // 因此切全局/规则到未覆盖根必须先走 stop→start，由 start_inner 在撤 TUN 后重新规划。
        // 接管方式取**本平台生效值**（[`ProxyModeType::effective_on`]）。Android 上零行为差：
        // `runtime_binding_roots_covered` 里的 `automatic_runtime_binding_root_ids` 走
        // `runtime_binding_planning_supported(Android) == false` 恒返空集，空集是任何集合的子集。
        if new_cfg
            .proxy_mode_type
            .effective_on(self.helper.platform())
            .is_tun()
        {
            let binding_plan = self
                .runtime_binding_state
                .lock()
                .map(|state| state.plan.clone())
                .unwrap_or_default();
            if !runtime_binding_roots_covered(&new_cfg, &binding_plan)
                || !self.runtime_route_targets_reusable(&old_cfg, &new_cfg, &binding_plan)
            {
                return ClassifiedSwitch::Fallback("目标包含本核未规划或已改变的自动物理出口");
            }
        }

        // 核在跑却无基准 → 无法判热切换（PUT 目标 tag 无从解析）→ 重启（今日行为）。
        let Some(snapshot) = self.switch_snapshot.read().ok().and_then(|g| g.clone()) else {
            return ClassifiedSwitch::Fallback("无热切换基准快照");
        };

        let deps = HotSwitchDeps {
            mesh_mode_ready: snapshot.mesh_mode_ready,
            dashboard_mode_selector: snapshot.dashboard_mode_selector,
            current_id_to_tag_map: Some(snapshot.id_to_tag.clone()),
            running_servers_fingerprint: Some(snapshot.fingerprints.clone()),
            current_rule_target_map: Some(snapshot.rule_target.clone()),
            // 登录期出口让位（TS 未就绪时 proxy-selector 实指 direct）属 mesh 批次，未接线 → false。
            // 保守方向正确：false 时旧成员 tag 按 config 选中节点解析，最坏是精准断连漏关几条旧连接
            // （它们会自然结束），绝不影响 PUT 正确性。
            bootstrap_fallback_engaged: false,
        };
        let plan = plan_hot_switch(&old_cfg, &new_cfg, &deps);

        // 决策输入：三个布尔全部由 config-engine 的纯函数现算（不缓存、不自己判等价）。
        let input = DecisionInput {
            norm_equal: config_generation_norm(&old_cfg, None)
                == config_generation_norm(&new_cfg, None),
            selected_server_id_equal: old_cfg.selected_server_id == new_cfg.selected_server_id,
            only_added_unreferenced: can_skip_restart_for_added_unreferenced(
                &old_cfg,
                &new_cfg,
                &snapshot.fingerprints,
            ),
            // `restartOnNodeChange` **不在 Polaris 的 UserConfig 结构体里**（config-engine 的 norm 排除
            // 清单 `orchestration.rs:119` 列了它，但结构体从未建模该字段 → 那条排除对它恒是空转）。
            // 故只能从原始 JSON 读。语义对齐 上游 `validateConfig`（ConfigManager.ts:916）：
            // **非 true 一律 false**（缺键/null/非布尔都按 false=进待应用差集）。
            restart_on_node_change: new_config
                .get("restartOnNodeChange")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            defer_restart,
        };

        ClassifiedSwitch::Decided {
            decision: decide(&plan, &input),
            new_cfg: Box::new(new_cfg),
        }
    }

    /// `config:classifyStaged`（spec §2.3.4）的运行时半边：候选配置**若现在落盘**会走哪条腿。
    ///
    /// 判定使用 [`Self::classify_switch`] 的本地结果，`defer_restart` 恒传 `false`，
    /// 以识别已有选择器路径与已知的结构差异。保存时的 Core Plan 给出实际结果。
    ///
    /// 本地预览映射：
    /// - 核未运行 → `noOp` / 不需重启：落盘不触发任何核动作，改动在下次起核时自然生效；
    /// - 逐字节全等 → `noOp`；
    /// - 无基准 / 解析失败 / 需要 Core Plan → `defer`，留给运行时事务确认。
    pub fn classify_staged(&self, candidate: &Value) -> StagedClassification {
        let decision = match self.classify_switch(candidate, false) {
            ClassifiedSwitch::NotRunning | ClassifiedSwitch::Unchanged => "noOp",
            ClassifiedSwitch::Fallback(_) => "defer",
            ClassifiedSwitch::Decided { decision, .. } => match decision {
                SwitchDecision::HotSwitch(_) => "hotSwitch",
                SwitchDecision::NoOp => "noOp",
                SwitchDecision::Defer => "defer",
                SwitchDecision::Restart => {
                    let current = self.current_config_snapshot();
                    if current.as_ref().is_some_and(|old| {
                        super::runtime_config::structural_runtime_change(
                            old,
                            candidate,
                            self.helper.platform(),
                        )
                    }) {
                        "restart"
                    } else {
                        "defer"
                    }
                }
            },
        };
        StagedClassification {
            decision,
            // 保存不改变运行核：hotSwitch/defer/restart 三腿落盘后都仍待 Apply；只有 NoOp 没有运行差集。
            restart_required: decision == "restart",
            pending_apply: decision != "noOp",
        }
    }

    /// Reconcile accepted R after a non-restart operation. Legacy queued
    /// snapshots may follow the selected projection; explicit confirmed payloads
    /// are immutable and must pass their saved-state/intent fence at dispatch.
    pub(super) fn commit_applied(&self, new_config: &Value) {
        self.commit_coex_current_config(new_config.clone());
        if let Ok(mut g) = self.pending_force_restart.write() {
            if let Some((id, snapshot, source)) = g.take() {
                *g = Some(
                    if matches!(source, super::ForceRestartSource::Confirmed { .. }) {
                        (id, snapshot, source)
                    } else {
                        (id, new_config.clone(), super::ForceRestartSource::Full)
                    },
                );
            }
        }
    }

    /// 显式选择只提交运行态投影。已排程的用户 Apply 快照保留全部获授权字段，
    /// 只将其 selectedServerId 刷到最新选择，不能被较窄的 R 投影整份覆盖。
    pub(super) fn commit_selected_projection(
        self: &Arc<Self>,
        projected: &Value,
        intent_generation: u64,
    ) {
        self.commit_coex_current_config(projected.clone());
        if let Ok(mut pending) = self.pending_force_restart.write() {
            if let Some((id, config, source)) = pending.as_mut() {
                if matches!(source, super::ForceRestartSource::Confirmed { .. }) {
                    return;
                }
                let pending_mode = config.get("autoSelectEnabled")
                    != projected.get("autoSelectEnabled")
                    || config.get("autoSelectPins") != projected.get("autoSelectPins");
                copy_selection_projection(config, projected);
                if matches!(source, super::ForceRestartSource::Selected { .. }) {
                    if !pending_mode && !self.custom_rule_files_degraded() {
                        let old_id = *id;
                        *pending = None;
                        self.debounced.invalidate_pending();
                        if self.gate.pending().force_restart_id == Some(old_id) {
                            self.gate.clear_force_restart();
                        }
                    } else {
                        *source = super::ForceRestartSource::Selected { intent_generation };
                    }
                }
            }
        }
    }

    /// Failed selector readback or graph changes remain pending. This helper
    /// never schedules restart or widens an existing confirmed restart snapshot.
    pub(super) fn defer_selected_projection(
        self: &Arc<Self>,
        _projected: &Value,
        expected_generation: u64,
        intent_generation: u64,
    ) -> SwitchOutcome {
        // A failed HOT/selection cannot grant restart permission. Keep R and make
        // the pending change visible; explicit Apply negotiates the capability
        // and returns an exact-candidate restart choice when necessary.
        if !self.selector_operation_is_current(expected_generation, intent_generation) {
            return SwitchOutcome::Pending;
        }
        self.defer_runtime_apply();
        SwitchOutcome::Deferred
    }

    async fn strict_confirm_selected(&self, projected: &Value) -> bool {
        if let Some(target) = polaris_store::auto_select::target(projected) {
            let expected = polaris_config_engine::user_config::auto_select::wrapper_tag(&target);
            return self.read_selector_groups().await.is_some_and(|groups| {
                groups
                    .iter()
                    .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == expected)
            });
        }
        let Some(server_id) = projected.get("selectedServerId").and_then(Value::as_str) else {
            return false;
        };
        if is_block_selection(Some(server_id)) {
            // No selector member exists for block. Only the ready core's startup
            // snapshot and current R together prove that reject routes were emitted.
            // The caller's selected-projection claim checks generation and intent
            // before publishing an applied receipt.
            let started_blocked = self.startup_snapshot.read().ok().is_some_and(|snapshot| {
                snapshot.as_ref().is_some_and(|config| {
                    config.get("selectedServerId").and_then(Value::as_str) == Some(server_id)
                        && config.get("proxyMode").and_then(Value::as_str) != Some("direct")
                })
            });
            return started_blocked
                && self.core_running()
                && self.current_config.read().ok().is_some_and(|current| {
                    current.as_ref().is_some_and(|config| {
                        config.get("selectedServerId").and_then(Value::as_str) == Some(server_id)
                            && config.get("proxyMode").and_then(Value::as_str) != Some("direct")
                    })
                });
        }
        let target = if is_direct_selection(Some(server_id)) {
            Some(DIRECT_TAG.to_string())
        } else {
            self.switch_snapshot
                .read()
                .ok()
                .and_then(|snapshot| snapshot.as_ref()?.id_to_tag.get(server_id).cloned())
        };
        let Some(target) = target else { return false };
        self.read_selector_groups().await.is_some_and(|groups| {
            groups
                .iter()
                .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == target)
        })
    }

    pub(super) async fn execute_hot_switch_plan(
        &self,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        interrupt: bool,
        generation: u64,
        intent_generation: u64,
    ) -> HotSwitchOutcome {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone))
        {
            let guarded = GenerationManagementApi {
                runtime: self,
                api: sink.as_ref(),
                generation,
                intent_generation,
            };
            return SwitchExecutor.execute(&guarded, plan, interrupt).await;
        }
        let api = self.management_api().await;
        let guarded = GenerationManagementApi {
            runtime: self,
            api: &api,
            generation,
            intent_generation,
        };
        SwitchExecutor.execute(&guarded, plan, interrupt).await
    }

    /// Auto/manual logical exit changes capture their old connections before PUT.
    /// Close re-reads for old-member connections opened after the capture.
    pub(super) async fn execute_hot_switch_plan_with_pre_switch_snapshot(
        &self,
        plan: &polaris_config_engine::builder::hotswitch::HotSwitchPlan,
        interrupt: bool,
        generation: u64,
        intent_generation: u64,
    ) -> (HotSwitchOutcome, PendingLogicalExitDisconnect) {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone))
        {
            let guarded = GenerationManagementApi {
                runtime: self,
                api: sink.as_ref(),
                generation,
                intent_generation,
            };
            let captured = PendingLogicalExitDisconnect::capture(&guarded, plan, interrupt).await;
            return (
                SwitchExecutor.execute(&guarded, plan, false).await,
                captured,
            );
        }
        let api = self.management_api().await;
        let guarded = GenerationManagementApi {
            runtime: self,
            api: &api,
            generation,
            intent_generation,
        };
        let captured = PendingLogicalExitDisconnect::capture(&guarded, plan, interrupt).await;
        (
            SwitchExecutor.execute(&guarded, plan, false).await,
            captured,
        )
    }

    pub(super) async fn finish_logical_exit_disconnect(
        &self,
        captured: PendingLogicalExitDisconnect,
        generation: u64,
        intent_generation: u64,
    ) -> Option<PrecisionDisconnectOutcome> {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone))
        {
            let guarded = GenerationManagementApi {
                runtime: self,
                api: sink.as_ref(),
                generation,
                intent_generation,
            };
            return captured.close(&guarded).await;
        }
        let api = self.management_api().await;
        let guarded = GenerationManagementApi {
            runtime: self,
            api: &api,
            generation,
            intent_generation,
        };
        captured.close(&guarded).await
    }

    /// A4：热切 selector（`select_outbound` PUT，零重启）。核未起/未就绪 → `management_api` 返 not_ready →
    /// `select_outbound` Err → false（不改 flag，下次 tick 重试）。上游 `hotSwitchSelector`。
    pub(super) async fn hot_switch_selector(&self, selector_tag: &str, member_tag: &str) -> bool {
        if member_tag.is_empty() {
            return false;
        }
        match self.put_outbound(selector_tag, member_tag).await {
            Ok(()) => {
                log::info!("已热切换 {selector_tag} → {member_tag}（管理 API，无重启）");
                true
            }
            Err(e) => {
                log::warn!("管理 API 热切换 {selector_tag} 失败：{e}");
                false
            }
        }
    }

    /// `proxy-selector` / `rule-sel-*` 的唯一锁内 PUT 原语。`probe-selector-*` 属独立测速槽，仍走
    /// [`Self::hot_switch_selector`]；任何会改变用户流量选择的写者必须把 guard 显式传进来。
    pub(super) async fn hot_switch_selector_locked(
        &self,
        _switch_guard: &AsyncMutexGuard<'_, ()>,
        selector_tag: &str,
        member_tag: &str,
    ) -> bool {
        self.hot_switch_selector(selector_tag, member_tag).await
    }

    /// PUT 落点：生产 = 真管理 API gRPC `SelectOutbound`；单测经 `management_api_stub` 注入
    /// （同 [`core_binary_for_start`](Self::core_binary_for_start) 的先例，见该字段文档）。
    ///
    /// 只替换**最末端的那一次调用**，成败映射 / 日志 / 上层决策全部走生产同一条码路。
    async fn put_outbound(&self, selector_tag: &str, member_tag: &str) -> Result<(), String> {
        #[cfg(test)]
        if let Some(sink) = self
            .management_api_stub
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(Arc::clone))
        {
            return sink.put(selector_tag, member_tag);
        }
        self.management_api()
            .await
            .select_outbound(selector_tag, member_tag)
            .await
            .map_err(|e| e.to_string())
    }

    // ══════════════ H3：起核后把 selector 选择校正回 config 意图 ══════════════
    //
    // 1:1 移植 上游 `reassertSelectorSelection` + `reassertRuleSelectors`（`ProxyManager.ts:1176-1237`）
    // 与其调用点的 `.finally()` 串接（:1144-1165）。
    //
    // **根因**：随包 b609（1.15.0-alpha.8）的 `experimental.cache_file` 保留隐式 selector 持久化：
    // `StoreSelected` 把**运行期**选择写进 `cache.db` 的 `selected` bucket，`LoadSelected`
    // 在起核时用它**覆盖**新生成 config 里的 `default`。于是「盘上选 Hk01、生成的
    // `proxy-selector.default = "Hk01"`」与「核实际跑上一轮残留的
    // `Tailscale`」可以同时成立，且**全链路零告警**（`attest_selected_exit` 是纯静态自证，量的是生成
    // 产物不是运行态，看不见这层覆盖）。
    //
    // **为什么不是关掉 `store_selected`**：那要往生成产物里下发 `cache_file.store_selected:false`，
    // 而 上游 不下发该键 ⇒ `golden_config_snapshot` 的 37 例逐字对拍立刻红。金样门是对的——修法必须是
    // 「起核后用管理 API 把 selector 拨回 config 意图」，让 config 成为单一真值、压过缓存。

    /// H3 selector 校正阶段 1 的最大轮数（上游 `for (let i = 0; i < 10; i++)`）。
    ///
    /// 重试的对象是「管理 API 刚起可能未就绪」：核进程已就绪 ≠ 它的 api service 已能接 gRPC。
    pub(super) const REASSERT_MAX_ROUNDS: usize = 10;

    /// H3 selector 校正阶段 1 的轮间退避（上游 `await new Promise((r) => setTimeout(r, 300))`）。
    const REASSERT_RETRY_DELAY_MS: u64 = 300;

    /// **H3 修复的后台腿 + 续延**（= 上游 `void this.reassertSelectorSelection(config).finally(...)`）。
    ///
    /// # 为什么是 spawn 而不是 `.await` 在起核主链上
    ///
    /// 阶段 1 最坏 10 轮 × 300ms ≈ 3s（管理 API 迟迟不就绪时）。挂在 `start_inner` 主链上 = 每次起核
    /// 都可能凭空多等 3s，而校正**不是起核成功的前提**（校正失败时 cache/default 仍是一个有效节点，
    /// 只是可能不是用户选的那个）。best-effort 的东西不该卡住关键路径。
    ///
    /// # 为什么续延用 Drop 守卫而不是「跑完再调一行」
    ///
    /// 上游 那里是 `.finally()`：**reassert 抛异常也要跑续延**。Rust 里等价物就是 Drop 守卫——把续延
    /// 写在 `await` 之后，一旦 reassert 内部 panic，展开会跳过它，解锁缓存永远不失效（症状：boot 窗口
    /// 内那轮解锁检测的脏结果永久留在缓存里，且没有任何可见迹象）。
    ///
    /// # 世代守卫
    ///
    /// `my_gen` 是起核那一刻的世代快照。这条 `'static` 任务能活过停核/换核/新 start，而它的每个动作
    /// （PUT 到当前核、广播 `{running:true}`）都是**对着那个核**的 —— 世代变了必须整腿退场。
    pub(super) fn spawn_reassert_selector_selection(
        self: &Arc<Self>,
        user_config: UserConfig,
        my_gen: u64,
    ) {
        let me = Arc::clone(self);
        // 在 task 入队前冻结所有权；若用户配置先于 task 首次 poll 前进，旧起核校正必须直接退场。
        let intent_generation = self.selector_reconcile.intent_generation();
        // TUN 接管按实际启动配置和平台生效值判断。在起核 guard 归还前同步接棒，直至校正结束。
        let network_settle = user_config
            .proxy_mode_type
            .effective_on(self.helper.platform())
            .is_tun()
            .then(|| self.network_settle.begin("tun-selector-reassert"));
        // `tauri::async_runtime::spawn` 而非裸 `tokio::spawn`：同 `spawn_ts_exit_recovery` 的理由
        // （两者在 tauri 运行时下等价，但前者在无 tokio 上下文时不当场 panic）。
        tauri::async_runtime::spawn(async move {
            #[cfg(target_os = "ios")]
            let _background = tauri_plugin_polaris_ios::background_time().await;
            // 在校正结束时归还守卫并排程解锁失效、出口 IP 重探；其后的只读自证不延长稳定门。
            let outcome = {
                let _settled = ReassertSettledGuard {
                    runtime: Arc::clone(&me),
                    generation: my_gen,
                    _network_settle_guard: network_settle,
                };
                me.reassert_selector_selection_for_intent(&user_config, my_gen, intent_generation)
                    .await
            };
            // Quick controls may reuse this run only after its selector is read back.
            #[cfg(target_os = "android")]
            me.push_pending_changes();
            // reassert 内部 panic 时展开会跳过这一行 —— 那是对的：守卫已把续延跑掉（`.finally()` 语义），
            // 而自证是**观测**，观测不到就该沉默，不该在展开路径上再造一条半截结论。
            me.attest_runtime_selector(&outcome, my_gen, intent_generation)
                .await;
        });
    }

    /// H3 校正的**续延**：校正完成 / 放弃 / panic 后都必跑（见 [`ReassertSettledGuard`]）。
    ///
    /// **F-C 解锁污染根治**（上游 同名修复）：校正可能**真的翻转** selector（cache_file 复活的旧选择
    /// 被拨回 config 选中节点，含 rule-sel）。这次翻转不经 `switch_mode`，原本**不在解锁失效契约内**
    /// ⇒ boot 窗口内起跑的解锁检测轮经的是**旧出口**，其结果会被当成新鲜数据 commit 进缓存（epoch
    /// 守卫对它失明）。此处把校正补进契约：作废 boot 窗口那批在飞轮，让它们在校正后的出口上重跑。
    ///
    /// 校正是同值 no-op 时也会多失效一次 —— 与前端自身的去抖合并，无害（宁可多重跑一轮，不可留脏值）。
    ///
    /// **出口 IP 重探同理，也必须排在校正之后**（`exit_ip_wiring_guard` 的配对契约在此处成立）：它量的
    /// 就是「我现在从哪出去」。留在起核主链上则校正一旦真翻转 selector，那次探测拿到的是**旧出口**的
    /// 公网 IP，并被当成当前出口写进 ipinfo 缓存。上游 那边这条是靠 S1 `whenSelectorSettled` 让探测
    /// 自己等校正落定（Polaris 未港该门）；把排程本身挂到续延上是同一条保证的等价形态。
    ///
    /// **世代守卫是本移植的有意加强，不是 上游的逐字形态**：上游的 `finally` 里 `emit('unlock-invalidate')`
    /// 无守卫。但 Polaris 这两条都带 `running:true` 参数，而「校正在飞时核已被停/换」这个窗口是**把它们
    /// 从主链挪进异步续延才产生的**（原来就在主链上、紧跟 status 提交，不存在这个窗口）。不守卫等于亲手
    /// 造一个「核已停却广播 running:true / 对着死核排一次 4s 后的出口探测」的假信号。
    fn after_selector_reasserted(&self, my_gen: u64) {
        if self.gate.generation() != my_gen {
            log::debug!(
                "selector 校正续延：世代已变（{my_gen}→{}）→ 退场",
                self.gate.generation()
            );
            return;
        }
        // A Stop may claim while the invalidation callback runs.
        self.invalidate_unlock_cache(true, false);
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() == my_gen && !self.scoped_exit_pending(my_gen) {
            self.schedule_exit_ip_refresh(true);
        }
    }

    /// **H3 阶段 1**：把 `proxy-selector` 校正回用户意图（带短重试，等管理 API 就绪）。成功/放弃后跑阶段 2。
    ///
    /// 逐条时序都有来历，别自己发明顺序：
    /// - **每轮重读最新 `selectedServerId`**（而不是复用起核那刻的值）：起核窗口内用户完全可能已经热切到
    ///   别的节点，此时校正必须跟最新意图，绝不能把它 revert 回起核时那个（上游 同处注释明写）。
    /// - **tag 从起核那刻的 `switch_snapshot.id_to_tag` 解析**：PUT 的成员必须是**运行核里真实存在**的
    ///   tag，而运行核的 tag 集合定格在它启动的那份 config 上（`current_config` 可能已被并发推进）。
    /// - **解析不出 tag 不静默 break**（上游 bug#5）：选中节点不在运行核的 tag 映射里（config 被并发
    ///   推进）时，静默放弃会让 selector 无声地停在 cache_file 的旧选择上 —— 那正是本 bug 的症状放大器。
    ///   留 warn 日志，保留未确认状态并等待后续对账或显式 Apply。
    /// - **停核 / 被接管中直接放弃**：别在杀核窗口里重连一个将死的管理 API（上游 `this.stopping` 守卫，
    ///   Polaris 侧等价物是「`running` 已假」或「世代已变」两条腿的析取）。
    ///
    /// # 返回值：为什么不再是 `()`
    ///
    /// 「PUT 成功」「解析不出 tag 就放弃」「跑满重试仍全失败」这三种终局，对**用户**的意义完全不同：
    /// 后两种就是 selector 原样停在 `cache_file` 旧选择上的那个状态 —— 即本 bug 的现场 —— 而它们此前
    /// 只落一行 `log::warn`，用户什么都看不到。把终局带回给调用方（[`Self::attest_runtime_selector`]），
    /// 才谈得上经 `set_nonfatal_error` 告知。
    async fn reassert_if_selector_reconcile_required_locked(
        &self,
        raw_config: &Value,
        my_gen: u64,
        intent_generation: u64,
        switch_guard: &AsyncMutexGuard<'_, ()>,
    ) {
        if !self.selector_reconcile.is_required() {
            return;
        }
        let Ok(config) = serde_json::from_value::<UserConfig>(raw_config.clone()) else {
            self.set_nonfatal_error(
                "selector 所有权交接后无法解析运行配置，请重新应用配置以完成对账",
                code::EXIT_MISMATCH,
            );
            return;
        };
        let outcome = self
            .reassert_selector_selection_locked(&config, my_gen, intent_generation, switch_guard)
            .await;
        if matches!(
            outcome.stage1,
            Stage1Outcome::Applied { .. } | Stage1Outcome::NoGlobalSelector
        ) {
            self.selector_reconcile.clear_required();
        } else if !matches!(outcome.stage1, Stage1Outcome::Abandoned) {
            let attestation = attest_runtime_selection(&outcome, None);
            self.set_nonfatal_error(&attestation.user_message(), code::EXIT_MISMATCH);
        }
    }

    #[cfg(test)]
    pub(super) async fn reassert_selector_selection(
        &self,
        config: &UserConfig,
        my_gen: u64,
    ) -> ReassertOutcome {
        let intent_generation = self.selector_reconcile.intent_generation();
        self.reassert_selector_selection_for_intent(config, my_gen, intent_generation)
            .await
    }

    async fn reassert_selector_selection_for_intent(
        &self,
        config: &UserConfig,
        my_gen: u64,
        intent_generation: u64,
    ) -> ReassertOutcome {
        let switch_guard = self.switch_serial.lock().await;
        if !self.selector_operation_is_current(my_gen, intent_generation) {
            return ReassertOutcome {
                stage1: Stage1Outcome::Abandoned,
                rule_intents: Vec::new(),
            };
        }
        self.reassert_selector_selection_locked(config, my_gen, intent_generation, &switch_guard)
            .await
    }

    async fn reassert_selector_selection_locked(
        &self,
        config: &UserConfig,
        my_gen: u64,
        intent_generation: u64,
        switch_guard: &AsyncMutexGuard<'_, ()>,
    ) -> ReassertOutcome {
        // 循环跑满 ⟺ 每轮 PUT 都失败；`member_tag` 逐轮覆盖为**当轮**意图，故落到循环外时它是最后一轮
        // 的意图（重试腿每轮重读最新选中节点，最后一轮才是最新的那个）。初值只在
        // `REASSERT_MAX_ROUNDS == 0` 这个构型下逃逸，而该常量恒 10。
        let mut stage1 = Stage1Outcome::PutExhausted {
            member_tag: String::new(),
        };
        for _ in 0..Self::REASSERT_MAX_ROUNDS {
            if !self.selector_operation_is_current(my_gen, intent_generation) {
                // 主动 stop/restart 接管中：勿在杀核窗口里 PUT，也别对着将死的核出自证结论。
                return ReassertOutcome {
                    stage1: Stage1Outcome::Abandoned,
                    rule_intents: Vec::new(),
                };
            }
            // 每轮现读 `current_config`（**最新意图**）；读不到/解析不出则退回起核那份。
            let raw = self.current_config.read().ok().and_then(|g| g.clone());
            let latest: Option<UserConfig> = raw
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let cur = latest.as_ref().unwrap_or(config);
            let target_id = cur.selected_server_id.clone().filter(|s| !s.is_empty());
            let native_target = cur
                .selection_intent
                .as_ref()
                .filter(|intent| intent.mode == "auto");
            let tag = if let Some(intent) = native_target {
                Some(polaris_config_engine::user_config::auto_select::wrapper_tag(&intent.target))
            } else if is_direct_selection(target_id.as_deref()) {
                Some(DIRECT_TAG.to_string())
            } else {
                target_id.as_deref().and_then(|id| {
                    self.switch_snapshot
                        .read()
                        .ok()
                        .and_then(|g| g.as_ref().and_then(|s| s.id_to_tag.get(id).cloned()))
                })
            };
            if native_target.is_none() && is_block_selection(target_id.as_deref()) {
                stage1 = Stage1Outcome::NoGlobalSelector;
                break;
            }
            let Some(tag) = tag else {
                log::warn!(
                    "selector 校正放弃：选中节点 {} 不在运行核 tag 映射，待启动后对账收敛",
                    target_id.as_deref().unwrap_or("<未选中>")
                );
                stage1 = Stage1Outcome::UnresolvedTag {
                    selected_id: target_id.unwrap_or_else(|| "<未选中>".to_string()),
                };
                break;
            };
            // 登录期出口让位【预置】折入本阶段（上游 同款）：选中的是账号制 TS 全隧道出口且**未登录过**
            // （state 目录不存在）→ 本轮 PUT `direct` 而不是那个连不上的 TS tag，消除「核起→首帧」黑洞。
            // 判据用 fresh 值（eligible + !stateExists）而非读 flag；且**只在 PUT 成功后**才 markEngaged
            // —— flag 与 selector 必须同进退，否则会出现「flag 说已让位、selector 指着未登录的 TS 出口」。
            // `raw` 缺失时按 `Value::Null` 求值：`meshLoginFallbackDirect` 取不到键 ⇒ 缺省开，与 上游
            // 回退到 `config` 对象的语义一致。
            let null = Value::Null;
            let raw_ref = raw.as_ref().unwrap_or(&null);
            let want_direct = native_target.is_none()
                && self.login_fallback_eligible(cur, raw_ref)
                && target_id.as_ref().is_some_and(|id| {
                    !self
                        .mesh
                        .tailscale_state_exists(std::slice::from_ref(id))
                        .get(id)
                        .copied()
                        .unwrap_or(false)
                });
            let member_tag = if want_direct {
                DIRECT_TAG
            } else {
                tag.as_str()
            };
            // 先记「本轮意图」，PUT 成功再升级成 `Applied`：跑满退出时它就是最后一轮的意图。
            stage1 = Stage1Outcome::PutExhausted {
                member_tag: member_tag.to_string(),
            };
            if self
                .hot_switch_selector_locked(switch_guard, PROXY_SELECTOR_TAG, member_tag)
                .await
            {
                if !self.selector_operation_is_current(my_gen, intent_generation) {
                    self.selector_reconcile.mark_required();
                    return ReassertOutcome {
                        stage1: Stage1Outcome::Abandoned,
                        rule_intents: Vec::new(),
                    };
                }
                if want_direct {
                    if let Some(id) = target_id.as_deref() {
                        self.mark_login_fallback_engaged(id, cur);
                    }
                }
                stage1 = Stage1Outcome::Applied {
                    member_tag: member_tag.to_string(),
                };
                break;
            }
            // 管理 API 未就绪 / 瞬时失败 → 短退避后重试。
            tokio::time::sleep(std::time::Duration::from_millis(
                Self::REASSERT_RETRY_DELAY_MS,
            ))
            .await;
            if !self.selector_operation_is_current(my_gen, intent_generation) {
                return ReassertOutcome {
                    stage1: Stage1Outcome::Abandoned,
                    rule_intents: Vec::new(),
                };
            }
        }
        let Ok(rule_intents) = self
            .reassert_rule_selectors_locked(config, my_gen, intent_generation, switch_guard)
            .await
        else {
            return ReassertOutcome {
                stage1: Stage1Outcome::Abandoned,
                rule_intents: Vec::new(),
            };
        };
        if let Stage1Outcome::Applied { member_tag } = &stage1 {
            self.confirm_selector_calibrated(member_tag, my_gen).await;
        }
        ReassertOutcome {
            stage1,
            rule_intents,
        }
    }

    /// Core replays the cached `proxy-selector` choice at start, so App's record proves the
    /// subscription egress only once this generation's PUT reads back. Runs under `switch_serial`:
    /// no App write lands between the PUT and the readback, and later writes are App-tracked.
    async fn confirm_selector_calibrated(&self, member_tag: &str, my_gen: u64) {
        let confirmed = self.read_selector_groups().await.is_some_and(|groups| {
            groups
                .iter()
                .any(|group| group.tag == PROXY_SELECTOR_TAG && group.selected == member_tag)
        });
        if confirmed {
            self.selector_reconcile.mark_calibrated(my_gen);
        }
    }

    /// **H3 阶段 2**：把各 `rule-sel-<id>` 校正回对应规则的 `targetServerId`（防 cache_file 把规则选择
    /// 回弹到旧节点）。
    ///
    /// - **无 `targetServerId` 的规则跳过**：它们生成时 `default = proxy-selector`（嵌套跟随全局），
    ///   而 sing-box 重载不擦 selector 的 default ⇒ 跟随关系本身不需要校正（上游 同处注释明写此语义）。
    /// - **不重试**：阶段 1 成功已经证明管理 API 可用；失败由 cache/default 兜底。
    /// - **selector tag 取自 `switch_snapshot.rule_target`**，绝不自己 `format!("rule-sel-{id}")`：生成侧
    ///   撞名时会追加 ` (n)` 后缀（`builder/outbounds.rs` 的 `emit`），手拼模板会 PUT 到一个不存在的 tag。
    ///   那份快照本身还经「该 selector 是否真在生成产物里」过滤过，是运行核 rule-sel 的唯一真值。
    /// - **逐条串行 await**（上游 是 fire-and-forget 并发）：best-effort 语义等价（`hot_switch_selector`
    ///   已把失败吞成 `false`），但顺序确定 ⇒ 可断言、可复现。
    ///
    /// 返回**尝试过**的 `(selector_tag, member_tag)` 序列，交给 [`Self::attest_runtime_selector`] 读回对账
    /// （PUT 返回值不带出去：那是意图侧的东西，成败以核里读回来的运行期值为准）。
    async fn reassert_rule_selectors_locked(
        &self,
        config: &UserConfig,
        my_gen: u64,
        intent_generation: u64,
        switch_guard: &AsyncMutexGuard<'_, ()>,
    ) -> Result<Vec<(String, String)>, ()> {
        let mut intents: Vec<(String, String)> = Vec::new();
        let Some(snapshot) = self.switch_snapshot.read().ok().and_then(|g| g.clone()) else {
            return Ok(intents); // 无快照（核未起/已停）→ 无从解析 rule-sel tag
        };
        let latest: Option<UserConfig> = self
            .current_config
            .read()
            .ok()
            .and_then(|g| g.clone())
            .and_then(|v| serde_json::from_value(v).ok());
        let cur = latest.as_ref().unwrap_or(config);

        use polaris_config_engine::user_config::auto_select as native;
        // Cache-selected overrides generator defaults, including a formerly frozen wrapper.
        for target in native::referenced_targets(cur) {
            let wrapper = native::wrapper_tag(&target);
            let member = if cur.auto_select_enabled {
                Some(native::urltest_tag(&target))
            } else {
                native::pin(cur, &target)
                    .and_then(|id| snapshot.id_to_tag.get(id))
                    .cloned()
            };
            let Some(member) = member else {
                return Err(());
            };
            if !self.selector_operation_is_current(my_gen, intent_generation) {
                return Err(());
            }
            let _ = self
                .hot_switch_selector_locked(switch_guard, &wrapper, &member)
                .await;
            intents.push((wrapper, member));
        }
        let targets = cur
            .effective_traffic_rules()
            .iter()
            .filter(|rule| rule.enabled && rule.route_action() == Some(RuleAction::Proxy))
            .map(|rule| {
                (
                    format!("custom:{}", rule.id),
                    rule.route_target_auto_select()
                        .map(native::wrapper_tag)
                        .or_else(|| {
                            rule.route_target_server_id()
                                .and_then(|id| snapshot.id_to_tag.get(id))
                                .cloned()
                        })
                        .unwrap_or_else(|| PROXY_SELECTOR_TAG.into()),
                )
            })
            .chain(
                cur.app_rules
                    .iter()
                    .filter(|rule| rule.enabled && rule.action == RuleAction::Proxy)
                    .map(|rule| {
                        (
                            format!("app:{}", rule.app_id),
                            rule.target_auto_select
                                .as_ref()
                                .map(native::wrapper_tag)
                                .or_else(|| {
                                    rule.target_server_id
                                        .as_ref()
                                        .and_then(|id| snapshot.id_to_tag.get(id))
                                        .cloned()
                                })
                                .unwrap_or_else(|| PROXY_SELECTOR_TAG.into()),
                        )
                    }),
            );
        for (key, member) in targets {
            if !self.selector_operation_is_current(my_gen, intent_generation) {
                return Err(());
            }
            let Some(entry) = snapshot.rule_target.get(&key) else {
                continue;
            };
            let _ = self
                .hot_switch_selector_locked(switch_guard, &entry.selector_tag, &member)
                .await;
            intents.push((entry.selector_tag.clone(), member));
        }
        Ok(intents)
    }

    /// **H3 阶段 3：运行期出口自证** —— 把「实际生效出口 ≠ 选中节点」这条轴变成可观测的。
    ///
    /// # 为什么非有这一步不可
    ///
    /// [`attest_selected_exit`](Self::attest_selected_exit) 自述「纯函数、零 I/O、不用探针 / 不查
    /// selector」，它比的是**生成 config 解出的出口**对**盘上 `selectedServerId`** —— 本 bug 下这两个
    /// 都写着选中节点，故必判 `Match`。真机血证（盘上 Hk01、生成的 `proxy-selector.default = "Hk01"`、
    /// 核实走 `Tailscale`）就是从它眼皮底下走过去并打了「通过」的那一次。**两份同源的意图对账，
    /// 永远量不出运行期的分叉。**
    ///
    /// 本方法是它的读侧对偶：一半靠校正腿的终局（写侧：PUT 到底做成了没有），一半靠
    /// [`SingBoxApiClient::first_groups_snapshot`](polaris_singbox_grpc::SingBoxApiClient::first_groups_snapshot)
    /// 读回核**此刻实际**指着谁（读侧）。
    ///
    /// # 为什么不是「起核后探一次出口 IP」
    ///
    /// 那条腿仓里已经有了（[`schedule_exit_ip_refresh`](Self::schedule_exit_ip_refresh)，且已挂在校正
    /// 续延上），再探一次既重复又慢一整个网络 RTT。本方法零网络出站：只对 loopback 上的管理 API 读一帧。
    ///
    /// # 世代/存活守卫
    ///
    /// 读回来的是**当前核**的状态，而这条 `'static` 任务能活过停核/换核。世代已变或核已停 → 整段退场：
    /// 此时无论读到什么，它都不是「用户正在看的那个核」的事实，报出来就是假信号。
    ///
    /// # 射程外：`probe-selector-*`（**有意不接线**）
    ///
    /// 真机 `cache.db` 的 `selected` bucket 里除了 `proxy-selector → Tailscale`，还躺着
    /// `probe-selector-0..15 →` 上一轮测速残留的节点 —— 它们同样在分叉。但那 16 个槽是**测速探测池**，
    /// 起核时校正腿一次都不 PUT（槽位由 `probe_select_slot` 在每次测速临选临用），此刻**没有可对账的
    /// 意图**：拿「上一轮残留」去比「本轮还没发生的选择」只会得出一堆无意义的告警。真要覆盖，正确的
    /// 位置是测速自己选槽之后，不是起核自证这里。快照本身是全量的（`SubscribeGroups` 返回所有 group），
    /// 将来要接线不必再动读侧。
    pub(super) async fn attest_runtime_selector(
        self: &Arc<Self>,
        outcome: &ReassertOutcome,
        my_gen: u64,
        intent_generation: u64,
    ) {
        if !self.selector_operation_is_current(my_gen, intent_generation) {
            log::debug!("运行期出口自证：世代已变 / 核已停 → 退场");
            return;
        }
        // 只有「PUT 成功」这一支需要读回来对账：另外三支的结论不依赖运行期值（放弃腿本身就是结论，
        // 主动退场则不出结论），此时再去连一次管理 API 纯属多余。
        let groups = match outcome.stage1 {
            Stage1Outcome::Applied { .. } | Stage1Outcome::NoGlobalSelector => {
                self.read_selector_groups().await
            }
            _ => None,
        };
        if !self.selector_operation_is_current(my_gen, intent_generation) {
            return;
        }
        if matches!(outcome.stage1, Stage1Outcome::Abandoned) {
            return;
        }
        if matches!(
            outcome.stage1,
            Stage1Outcome::Applied { .. } | Stage1Outcome::NoGlobalSelector
        ) {
            let complete = groups.as_deref().is_some_and(|groups| {
                (matches!(outcome.stage1, Stage1Outcome::NoGlobalSelector)
                    || groups.iter().any(|g| g.tag == PROXY_SELECTOR_TAG))
                    && outcome
                        .rule_intents
                        .iter()
                        .all(|(tag, _)| groups.iter().any(|g| g.tag == *tag))
            });
            if !complete {
                log::info!("运行期出口自证未完成：selector 读回缺失，本轮不判定");
                return;
            }
        }
        self.selector_reconcile.with_intent_claim(|current_intent| {
            if current_intent != intent_generation {
                return;
            }
            let _publication = self.gate.lock_generation_publication();
            if !self.selector_operation_is_current(my_gen, intent_generation) {
                return;
            }
            match attest_runtime_selection(outcome, groups.as_deref()) {
                SelectorAttestation::Match => {
                    log::info!("运行期出口自证通过：selector 实际选择 == 校正意图");
                }
                other => self.set_nonfatal_error(&other.user_message(), code::EXIT_MISMATCH),
            }
        });
    }

    /// 读回各 group 的运行期选择。读不到（管理 API 连不上 / 首帧超时 / 核正在停）→ `None`
    /// （**不是**空 `Vec`：空 `Vec` 是「核确实没有 group」，两者在
    /// [`attest_runtime_selection`] 里处置相同但语义不同，别在这一层就抹平）。
    ///
    /// 单测经 `management_api_stub` 注入（同 [`put_outbound`](Self::put_outbound) 的先例）：
    /// 桩未预置 → `None` → 自证本轮不判定，与生产读失败**同一条码路**，测试环境不比生产宽容。
    async fn read_selector_groups(&self) -> Option<Vec<GroupSelection>> {
        #[cfg(test)]
        {
            let sink = self
                .management_api_stub
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(Arc::clone));
            if let Some(sink) = sink {
                let pause = sink.groups_pause.lock().unwrap().take();
                if let Some((entered, release)) = pause {
                    entered.notify_one();
                    release.notified().await;
                }
                return sink.groups();
            }
        }
        match self.management_api().await.groups_snapshot().await {
            Ok(groups) => Some(groups),
            Err(e) => {
                log::warn!("运行期 selector 读回失败（本轮不判定）：{e:?}");
                None
            }
        }
    }

    /// 取出并清除 pending switch 配置（id 对得上才取；对不上回落 None）。与 force-restart 同构。
    ///
    /// 返回排队的完整配置或显式节点意图；id 不匹配时不消费更新一代的请求。
    pub(super) fn take_pending_switch(&self, id: Option<u64>) -> Option<PendingSwitch> {
        let mut g = self.pending_switch.write().ok()?;
        match (&*g, id) {
            (Some((sid, _)), Some(want)) if *sid == want => g.take().map(|(_, pending)| pending),
            _ => None,
        }
    }
}
