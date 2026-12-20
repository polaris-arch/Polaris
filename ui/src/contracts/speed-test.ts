/**
 * 节点测速 —— 渲染端持有的最小面：`api.speedTest()` 的 invoke 返回契约（①类跨语言类型镜像）。
 *
 * **测速逻辑的单一真值全在 Rust**：
 *  - 目标 URL 解析 + 探测池编排 + 让位中断：`src-tauri/src/commands/speedtest.rs`
 *    （`DEFAULT_SPEED_TEST_URL` / `resolve_speed_test_url` / `drive_pool_slots`）；
 *  - 探测池槽数 K + 槽热切：`src-tauri/src/runtime/proxy.rs` 的 `PROBE_POOL_SIZE` / `probe_select_slot`；
 *  - 池 inbound 注入（probe-in-k）：`crates/config-engine/src/builder/inbounds.rs` 的 `probe_pool_ports`。
 *
 * 曾另有 `crates/speedtest`（照 Electron 三路径形态 1:1 建的纯逻辑层：`MainCoreProbe` trait /
 * `run_with_limit` / `aggregator` / 带宽 / RTT 统计）。应用层接线时就地重写了一遍，该 crate 除
 * `DEFAULT_SPEED_TEST_URL` 外**无任何消费者**，其抽象也与 Tauri 侧实际形态不符（无 ICMP 路径、
 * 无带宽测量、排序在渲染端、槽↔端口 1:1 绑定不能过 worker 池）⇒ 已整体删除，常量就近落在消费者处。
 *
 * 原 TS 副本是 上游 主进程 SpeedTestService / ProxyManager 的照搬（要开 socket、要分配端口、要 gRPC 热切
 * selector）——在 Tauri 的 webview 里结构性跑不起来，留着=假装能力还在，故第二轮 shared 清理已删（审计 §D，
 * 同 §A3 DNS race 的处置先例）。设置页测速 URL 的输入校验走提交时 invoke，不在前端复算。
 */

/** 测速本次运行结局（§16.2）：completed=本次入参全部有结果（含真实 -1 超时）；interrupted=有入参节点缺席
 *  （核 stop/restart/regen 跃迁或崩溃打断，保留旧值不写假 -1）。「起测即知不可测」（skipped）不产生 interrupted。 */
export type SpeedTestOutcome = 'completed' | 'interrupted';

/**
 * 中断的**具体成因**（后端 `runtime/speedtest.rs::InterruptReason`；DONE 载荷的可选字段）。
 *
 * # 为什么不是把 `SpeedTestOutcome` 加成三值
 *
 * `interrupted` 的既有语义「有入参节点缺席、保留旧值不写假 -1」对三种成因逐字成立，续测/重测两个
 * 恢复动作也原样适用 —— 唯一要变的是那一行文案。加第三个 outcome 值要动三处消费（invoke 返回、
 * DONE 事件、toast reducer），收益只是把一个字段拆成两个。
 *
 * - `superseded`：主核起来了/已跃迁 → 临时核让路。下一步是**连上主核后经主核测速池重测**。
 * - `core_exited`：本机的测速临时核在测量途中自己退出了。下一步是**看日志页 `sing-box` 来源里
 *   那段 `speedtest-core` 的行**（后端已把临时核的 stdout/stderr 排空进日志）。
 * - `core_unresponsive`：核还活着但已不再接受连接（连败满一窗后复探失败）。同上。
 * - `cancelled`：用户停止了本轮。未测的节点缺席，可续测。
 * - `preempted`：本轮被更高优先级的测速抢占。同上。
 */
export type SpeedTestInterruptReason =
  | 'superseded'
  | 'core_exited'
  | 'core_unresponsive'
  | 'cancelled'
  | 'preempted'
  | 'native_pending';

/** 单节点失败时所处的阶段：热切、建隧道、预热（第一次 GET）、计时（第二次 GET）。 */
export type SpeedTestFailurePhase = 'select' | 'connect' | 'warmup' | 'measure';

/** 单节点失败的成因。`rejected` = 热切没成功，或预热后的连接不可复用。 */
export type SpeedTestFailureKind = 'timeout' | 'transport' | 'http_status' | 'rejected';

/** 「真的测了，没有通过」的阶段与成因（`latency === -1` 时随结果事件带出）。 */
export interface SpeedTestFailure {
  phase: SpeedTestFailurePhase;
  kind: SpeedTestFailureKind;
  /** 仅 `kind === 'http_status'` 时有。 */
  httpStatus?: number;
}

/** 承载这次测量的核。`temp` 即「未连接测量」，不带世代。 */
export type SpeedTestInstance =
  | { kind: 'main'; generation: number; startTime: number | null }
  | { kind: 'temp' };

/**
 * 逐节点结果的身份块（后端 `commands/speedtest.rs::ResultIdentity`）。与 `measurementContext` 并存。
 *
 * 值为 `null` 的字段语义是「未知 / 不适用」，不是「未变」：`networkEpoch` 在移动端恒为 `null`。
 */
export interface SpeedTestResultIdentity {
  /** 运行号，十进制字符串，与顶层 `runId` 同一序列。 */
  run: string;
  /** 本轮内的事件序号（结果、进度、终态共用一个计数，严格递增）。 */
  seq: number;
  origin: 'manual' | 'failover' | 'schedule' | 'companion';
  /** 调用方自带的不透明标签，原样回显。 */
  scope: string | null;
  /**
   * `candidate` = 只测指定节点；`system` = 经本机代理入站，走用户的完整路由与 DNS；
   * `selected` = 钉到当前选中的出口、不经用户规则（没有 `mixed-in` 入站的平台上的回退测量与出口伴测）。
   */
  path: 'candidate' | 'system' | 'selected';
  metric: 'warm_ttfb_v1';
  /** 测速 URL 的 sha256（不出原文）。 */
  urlDigest: string;
  /** `disconnected` = 经停止态临时核测得（未连接测量）。 */
  context: 'connected' | 'disconnected';
  instance: SpeedTestInstance;
  configDigest: string | null;
  /** Hash of observed CLI/JNI, or containing PacketTunnel executable; absent on historical receipts. */
  coreBinarySha256?: string | null;
  nodeFingerprint: string | null;
  networkEpoch: number | null;
  /** 后端出结果那一刻的 Unix 毫秒。 */
  measuredAt: number;
}

/**
 * 这条测量连接在内核里实际受的路由策略：`slot_pin` 钉到探针槽，`node_pin` 钉到临时核里的节点，
 * `selected_pin` 钉到当前选中的出口，`user_route` 不钉、走用户的全部规则。
 */
export type SpeedTestRoutePolicy = 'slot_pin' | 'node_pin' | 'selected_pin' | 'user_route';

/**
 * 读回的结论：`confirmed` 承载出站就是请求的节点；`mismatch` 不是；`unverified` 限时内没读到；
 * `static` 由配置结构保证、没有运行期对账（临时核）；`observed` 没有指定节点、读到了实际承载者。
 */
export type SpeedTestBindingVerdict = 'confirmed' | 'mismatch' | 'unverified' | 'static' | 'observed';

/**
 * 逐节点结果的 `binding` 块（后端 `commands/speedtest.rs::Binding`）：请求的是谁、实际由谁承载。
 * 全部字段可选。读回只到叶子出站为止：它内部的前置链、实际拨到的远端地址、拨号成败与 DNS 路径都读不到。
 */
export interface SpeedTestResultBinding {
  policy?: SpeedTestRoutePolicy;
  /** 请求的节点在运行核里的 tag；没有指定节点的测量没有这一项。 */
  requestedTag?: string;
  requestedKind?: 'outbound' | 'endpoint';
  /** 读回关闭时没有这一项及其后各项。 */
  verdict?: SpeedTestBindingVerdict;
  /** 结论的依据：内核的连接记录、生成配置的结构，或没有依据。 */
  source?: 'connection' | 'config' | 'none';
  /** 实际承载这条连接的叶子出站。 */
  carriedBy?: { tag: string; type: string };
  /** 出站链，从叶子到路由选中的出站。 */
  chain?: string[];
  /** 命中的路由规则描述；没有命中任何规则时为空串。 */
  rule?: string;
  /** 这条规则在用户配置里的名字（起核时的映射里有才带）。 */
  ruleName?: string;
  /** 承载出站自带的前置出站 tag。来自生成配置，不是读回。 */
  staticDetour?: string;
  /** 目的地址与嗅探域名的 sha256（不出原文）。 */
  destinationDigest?: string;
  domainDigest?: string;
}

/** Emitted by the ready producer, before target measurement starts. */
export interface SpeedTestMeasurementContext {
  runId: string;
  requestId: string;
  mainGeneration: number;
  startTime: number | null;
  iosMeasurementEpoch?: string;
}

export interface SpeedTestCountProgress {
  runId?: string;
  /** 本轮内的事件序号；旧后端没有。 */
  seq?: number;
  tested: number;
  ok: number;
  total: number;
  measurementContext?: SpeedTestMeasurementContext | null;
}

export type SpeedTestProgressPayload = SpeedTestCountProgress
  /** 多于一个节点的手动测速开始与结束时各一条；中间可以按 `runId` 停止。 */
  | { runId: string; phase: 'started' | 'ended' }
  | { runId: string; phase: 'preparingConnection' | 'waitingForReady' }
  | { runId: string; phase: 'measuring'; measurementContext: SpeedTestMeasurementContext };

export interface SpeedTestResultPayload {
  /** 只有手动发起的前台运行才带；被动结果（出口伴测等）的运行号在 `identity.run`。 */
  runId?: string;
  serverId: string;
  latency: number;
  status?: 'ok' | 'failed';
  failure?: SpeedTestFailure;
  identity?: SpeedTestResultIdentity;
  binding?: SpeedTestResultBinding;
  measurementContext?: SpeedTestMeasurementContext | null;
}

export function isSpeedTestCountProgress(event: SpeedTestProgressPayload): event is SpeedTestCountProgress {
  return 'tested' in event;
}

/** SERVER_SPEED_TEST invoke 返回（renderer 消费 §16.2/§16.3.3）：Record 化结果（null→-1）+ outcome + 按原因分组的跳过列表。
 *
 *  `notInPool` = 请求了但不在**运行核**测速池里的节点（订阅新增/改址后未重启核 ⇒ 出站 tag 尚不是
 *  `probe-selector-k` 成员）→ 本轮如实缺席，绝不伪造 -1。NodesScreen/HomeScreen 据此 toast「N 个节点
 *  未纳入本次测速（重启内核后纳入）」。
 *
 *  探针池已接线（`run_pool_speed_test` 批量是常规路径）；仅当起核时池端口分配失败回退，才降级到
 *  「只测当前活跃出口」并返 `SPEEDTEST_PROBE_POOL_UNWIRED`（码名是历史遗留，语义是**本次不可用**）。 */
export interface SpeedTestInvokeResult {
  /** Process-local monotonic decimal identity; optional for older backends. */
  runId?: string;
  measurementContext?: SpeedTestMeasurementContext | null;
  dirty?: string[];
  results: Record<string, number>;
  outcome: SpeedTestOutcome;
  notInPool: string[];
  tsNotReady: string[];
  /** System endpoints cannot run in an unmanaged temporary core. */
  systemInterfaceBlocked?: string[];
}

export function speedTestSkippedCount(result: SpeedTestInvokeResult): number {
  return new Set([
    ...result.notInPool, ...result.tsNotReady, ...(result.dirty ?? []), ...(result.systemInterfaceBlocked ?? []),
  ]).size;
}

/**
 * `event:speedTestDone` 载荷（后端 `events.rs::EVENT_SPEED_TEST_DONE`，三条腿各在唯一出口发一次）。
 *
 * # 为什么终态要走事件，而不是继续读上面那个 invoke 返回值
 *
 * `SpeedTestInvokeResult.outcome` 只有**发起那次 invoke 的 JS 堆**拿得到。托盘浮层是独立 webview /
 * 独立 JS 堆 ⇒ 托盘发起的那轮测速，主窗的进度 toast 结构上收不到终态，只能靠静默超时去猜「是不是
 * 被打断了」。而后端在让位判据命中那一刻就已经知道并返回了 `interrupted`。改成广播后主窗**当场**收敛。
 *
 * `serverIds` = 本轮已裁定要测的原始节点范围（= 中断后「重新测速」的输入）。
 * `pending` = 本轮已裁定要测、但**没拿到值**的节点 id（= 中断后「继续剩余」的输入）。差集由后端算：
 * 前端只在自己发起时才知道请求集。波前预筛掉的 notInPool/dirty/tsNotReady **不在**其中。
 */
export interface SpeedTestDonePayload {
  runId?: string;
  /** 本轮最后一个事件序号；旧后端没有。 */
  seq?: number;
  measurementContext?: SpeedTestMeasurementContext | null;
  outcome: SpeedTestOutcome;
  /** 已出值的节点数（含真实 -1）。 */
  tested: number;
  /** 获得有效延迟的节点数。旧后端可能缺省。 */
  ok?: number;
  /** 本轮已裁定要测的节点数（与进度事件的 `total` 同一口径）。 */
  total: number;
  /** 本轮原始可测范围；重测必须复用它，不能扩大成当前全部节点。 */
  serverIds: string[];
  /** 没拿到值的节点 id —— 续测的输入。 */
  pending: string[];
  /**
   * 中断成因。**`completed` 时该键整个缺席**（不是 `null`）：发 `null` 会让「旧后端没这字段」与
   * 「本轮没有成因」在前端长得一样。`interrupted` 时后端保证有值。
   */
  reason?: SpeedTestInterruptReason;
}

/** 周期测速设置项的取值范围与缺省值。由后端给出：并发上限随平台不同，界面不自己写死。 */
export interface SpeedTestScheduleLimits {
  concurrencyMin: number;
  /** 本设备的并发上限。 */
  concurrencyMax: number;
  intervalMinutesMin: number;
  intervalMinutesMax: number;
  intervalMinutesDefault: number;
  /** 全局总开关的缺省值。 */
  enabledDefault: boolean;
  /** 每订阅「周期测速」开关的缺省值。 */
  subscriptionDefault: boolean;
  meteredPolicyDefault: 'reduced' | 'pause' | 'normal';
}

/** 计划里一个订阅的状态。计划没建起来时只有 `periodMinutes` 与 `blockedBy`。 */
export interface SpeedTestScheduleSubscription {
  periodMinutes: number;
  /**
   * 订阅里开着、却没有进计划的原因（与顶层 `reason` 同一组取值）：`userDisabled` 是被全局总开关
   * 关闭，`platformNotEnabled` 是本平台未启用，`coreNotRunning` 是代理未运行。
   */
  blockedBy?: string;
  /** 最近一次覆盖该订阅全部可测节点、且以完成收尾的一轮的结束时刻（Unix 毫秒）。 */
  lastFullRoundAt?: number | null;
  lastRound?: {
    run: string;
    startedAt: number;
    endedAt: number;
    ok: number;
    failed: number;
    unmeasured: number;
    skipped: Record<string, number>;
  } | null;
  /** 最近一次到期而未执行的时刻与原因。 */
  lastSkip?: { at: number; reason: string; holder?: string; skipped?: Record<string, number> } | null;
  nextDueAt?: number;
  periodTooShort?: boolean;
  /** 读时投影：距上次完整轮次已超过周期的 3 倍。 */
  overdue?: boolean;
}

/**
 * 周期测速的计划状态（`speed_test_schedule_status` 的返回，也是 `event:speedTestSchedule` 的载荷；
 * 单一真值在后端 `runtime/measurement_scheduler.rs`）。
 */
export interface SpeedTestScheduleStatus {
  state: 'disabled' | 'waiting' | 'running' | 'paused';
  /**
   * `disabled` 时：`switchedOff` / `userDisabled` / `platformNotEnabled` / `coreNotRunning` /
   * `noSubscription`；`paused` 时：`background` / `metered` / `powerSave`；其余为 `null`。
   */
  reason: string | null;
  subscriptions?: Record<string, SpeedTestScheduleSubscription>;
  /** 上一轮开始时的并发，以及那一轮内是否因本机侧报错减半过。 */
  concurrency?: { width: number; halved: boolean } | null;
  /** 当前网络的计费状态。`unavailable` 是「识别不了」，按照常处理，不等于非计费。 */
  metered?: 'metered' | 'unmetered' | 'unavailable';
  /** 生效的计费网络策略。`metered` 为 `metered` 且本项为 `reduced` 即正在降频（周期乘 4）。 */
  meteredPolicy?: 'reduced' | 'pause' | 'normal';
  /** Actual multiplier from the scheduler; never inferred from elapsed wall time. */
  periodFactor?: number;
  lastTickAt?: number;
  /** 原调度器前台恢复及有界轮次记录，供静默窗口核对。 */
  foregroundReturnAt?: number | null;
  roundTraceSerial?: number;
  roundStarts?: { serial: number; startedAt: number; endedAt: number }[];
  /** 读时投影：代理在运行、应用在前台，而调度器很久没有走过一拍。 */
  stalled: boolean;
  limits?: SpeedTestScheduleLimits;
}
