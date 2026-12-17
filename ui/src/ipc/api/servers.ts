import type { IdentityConflicts, IdentityRepairRequest, IdentityRepairReceipt } from '@/domain/identity-repair/model';
import i18n from '@/i18n';
import { invoke, listen, listenReady } from '../ipc-client';
import { IPC_CHANNELS } from '../../domain/ipc-channels';
import type { ServerConfig } from '../../contracts/types';
import type { WarpWireGuardDraft } from '../../domain/warp';
import type { TailscaleStatusSnapshot } from '../../contracts/tailscale-status';
import type { TaildropInbox, TaildropSaveResult, TaildropSendResult, TaildropTaskSnapshot } from '../../contracts/taildrop';
import type { SpeedTestDonePayload, SpeedTestInvokeResult, SpeedTestProgressPayload, SpeedTestResultPayload, SpeedTestScheduleStatus } from '../../contracts/speed-test';
import type { ServerSwitchReceipt } from '../../contracts/server-switch';
import type { NativeAutoReceipt as AutoSelectReceipt, NativeAutoStatus as AutoSelectStatus } from '../../contracts/auto-select';
import type { MeasurementSnapshot } from '../../contracts/measurement-display';

export type TailscaleProfileSave =
  | { status: 'saved' | 'runtimePending' }
  | { status: 'deferred'; reason: 'tailscaleLoginInFlight' };

// This query is non-void. Reject an unavailable/malformed projection so both
// recovery consumers use their existing failure path, rather than treating it
// as an empty conflict set. The version is opaque; no digest format is assumed.
function isIdentityConflicts(value: unknown): value is IdentityConflicts {
  const object = (item: unknown): item is Record<string, unknown> => typeof item === 'object' && item !== null && !Array.isArray(item);
  const index = (item: unknown): item is number => typeof item === 'number' && Number.isSafeInteger(item) && item >= 0;
  if (!object(value) || typeof value.version !== 'string' || !Array.isArray(value.groups)) return false;
  const seen = new Set<number>();
  let previousFirst = -1;
  for (const group of value.groups) {
    if (!object(group) || typeof group.repairable !== 'boolean' || !Array.isArray(group.indices)
      || group.indices.length < 2 || !Array.isArray(group.records) || group.records.length !== group.indices.length) return false;
    let previous = -1;
    for (let position = 0; position < group.indices.length; position++) {
      const item: unknown = group.indices[position];
      const record: unknown = group.records[position];
      if (!index(item) || item <= previous || seen.has(item) || (position === 0 && item <= previousFirst)
        || !object(record) || record.index !== item || typeof record.name !== 'string' || typeof record.protocol !== 'string'
        || !(record.address === null || typeof record.address === 'string')
        // JSON's u64::MAX rounds to 2**64 in a JavaScript number.
        || !(record.port === null || (typeof record.port === 'number' && Number.isInteger(record.port) && record.port >= 0 && record.port <= 2 ** 64))) return false;
      if (position === 0) previousFirst = item;
      previous = item; seen.add(item);
    }
  }
  return true;
}

// ============================================================================
// serverApi
// ============================================================================

export const serverApi = {
  /** 新增节点。调用方需要新节点的 id 时，应在提交前生成并传入。 */
  async add(server: Omit<ServerConfig, 'id'> | ServerConfig): Promise<void> {
    return invoke(IPC_CHANNELS.SERVER_ADD, { server });
  },

  async addTailscaleLoginProfile(server: ServerConfig, provisionalAttemptId?: string): Promise<TailscaleProfileSave> {
    return invoke(IPC_CHANNELS.SERVER_ADD, { server, forTailscaleLogin: true, ...(provisionalAttemptId ? { provisionalAttemptId } : {}) });
  },

  /** 批量添加自建节点（本地导入，一次写盘） */
  async addBulk(servers: ServerConfig[]): Promise<{ added: number }> {
    return invoke(IPC_CHANNELS.SERVER_ADD_BULK, { servers });
  },

  async update(server: ServerConfig, provisionalAttemptId?: string): Promise<void> {
    // Rust server_update(server: Value) —— 参数袋 key = `server`。
    return invoke(IPC_CHANNELS.SERVER_UPDATE, { server, ...(provisionalAttemptId ? { provisionalAttemptId } : {}) });
  },

  /**
   * 即时删除服务器。只供停核运行或暂存功能关闭时的兼容腿；运行中所有协议都先暂存，
   * TS state/WARP 注销等副作用由 Apply 的持久删除事务执行。
   * fallbackSelectedId：删的是当前选中节点时的兜底出口（最快剩余盘上节点）；后端据此把
   * selectedServerId 置兜底并广播。
   */
  async delete(serverId: string, fallbackSelectedId?: string | null): Promise<void> {
    return invoke(IPC_CHANNELS.SERVER_DELETE, { serverId, fallbackSelectedId });
  },

  /** 批量删除服务器（一次配置写，避免并发单删竞态）。返回实际删除数。 */
  async deleteBatch(
    serverIds: string[],
    fallbackSelectedId?: string | null
  ): Promise<number> {
    return invoke(IPC_CHANNELS.SERVER_DELETE_BATCH, {
      serverIds,
      fallbackSelectedId,
    });
  },

  /** Reserve an exact login attempt before saving or preparing the normal main connection. */
  async tailscaleLoginPrepare(serverId: string, attemptId: string, formId?: string): Promise<void> {
    return invoke(IPC_CHANNELS.TAILSCALE_LOGIN_PREPARE, { serverId, attemptId, formId });
  },

  /** Read the last native result for this request after a browser foreground transition. */
  async tailscaleLoginProgress(serverId: string, attemptId: string): Promise<import('@/domain/tailscale-login-progress').TailscaleLoginProgress | null> {
    return invoke(IPC_CHANNELS.TAILSCALE_LOGIN_PROGRESS, { serverId, attemptId });
  },

  async tailscaleLogin(server: ServerConfig, request: { attemptId: string; mode: 'browser' | 'authkey'; replaceIdentity?: boolean;
    reuseRetainedAuthKey?: boolean; expectedCredentialRevision?: string }): Promise<{
    started: boolean;
    reason?: 'inMainCore' | 'cancelled';
    configurationPending?: boolean;
  }> {
    return invoke(IPC_CHANNELS.TAILSCALE_LOGIN, { server, request: { ...request, replaceIdentity: request.replaceIdentity ?? false,
      reuseRetainedAuthKey: request.reuseRetainedAuthKey ?? false } });
  },

  /** Cancels this exact login request; it does not certify retirement of the main proxy. */
  async tailscaleLoginCancel(serverId: string, attemptId: string, discardProvisionalProfile?: boolean): Promise<void> {
    return invoke(IPC_CHANNELS.TAILSCALE_LOGIN_CANCEL, { serverId, attemptId, discardProvisionalProfile });
  },

  /** 退出登录：只清目标认证记录，保留 Taildrop；iOS 的正常连接/停止由后端负责。 */
  async tailscaleLogout(serverId: string, keepAttemptId?: string): Promise<{ runningNeedsRestart: boolean }> {
    return invoke(IPC_CHANNELS.TAILSCALE_LOGOUT, { serverId, keepAttemptId });
  },

  /** Default: directory presence. Opt-in: cached identity presence; neither is writer retirement proof. */
  async tailscaleStateExists(serverIds: string[], cachedSessionOnly = false): Promise<Record<string, boolean>> {
    return invoke(IPC_CHANNELS.TAILSCALE_STATE_EXISTS, { serverIds, cachedSessionOnly });
  },

  /** L2：主动拉各 TS 节点状态末帧(self IP/peers) + 新鲜度(connected)。 */
  async tailscaleGetStatus(): Promise<TailscaleStatusSnapshot> {
    return invoke(IPC_CHANNELS.TAILSCALE_GET_STATUS);
  },

  /** 读一次该 TS 节点的 Taildrop 收件箱（首帧快照）。失败抛 `IpcError`，`code` 见 `domain/taildrop.ts`。 */
  async taildropList(serverId: string): Promise<TaildropInbox> {
    return invoke(IPC_CHANNELS.TAILDROP_LIST, { serverId });
  },

  /** 清未读角标。**不删文件** —— 待处理数不变。 */
  async taildropMarkRead(serverId: string): Promise<void> {
    return invoke(IPC_CHANNELS.TAILDROP_MARK_READ, { serverId });
  },

  /** 删除收件箱里的一个文件。 */
  async taildropDelete(serverId: string, name: string): Promise<void> {
    return invoke(IPC_CHANNELS.TAILDROP_DELETE, { serverId, name });
  },

  /** 取消一个接收中的文件。`senderId` + `name` 必须成对（同名文件可来自不同发件人）。 */
  async taildropCancel(serverId: string, senderId: string, name: string): Promise<void> {
    return invoke(IPC_CHANNELS.TAILDROP_CANCEL, { serverId, senderId, name });
  },

  /** 发件：后端开原生多文件选择框，经指定 peer stableID 发送。 */
  async taildropSend(serverId: string, peerStableId: string): Promise<TaildropSendResult> {
    return invoke(IPC_CHANNELS.TAILDROP_SEND, { serverId, peerStableId });
  },

  /** 有界发件任务快照。省略 serverId 用于主窗口重建时水合全部任务。 */
  async taildropTasks(serverId?: string): Promise<TaildropTaskSnapshot[]> {
    return invoke(IPC_CHANNELS.TAILDROP_TASKS, { serverId: serverId ?? null });
  },

  /** taskId 定位的发件取消；重复取消终态任务幂等返回原快照。 */
  async taildropTaskCancel(taskId: string): Promise<TaildropTaskSnapshot> {
    return invoke(IPC_CHANNELS.TAILDROP_TASK_CANCEL, { taskId });
  },

  onTaildropTaskUpdated(listener: (snapshot: TaildropTaskSnapshot) => void): Promise<() => void> {
    return listenReady(IPC_CHANNELS.EVENT_TAILDROP_TASK_UPDATED, listener);
  },

  /** 取件：后端开原生保存框再写盘。`canceled:true` = 用户取消，**不是失败**。 */
  async taildropSave(serverId: string, name: string): Promise<TaildropSaveResult> {
    return invoke(IPC_CHANNELS.TAILDROP_SAVE, { serverId, name });
  },

  async identityConflicts(): Promise<IdentityConflicts> {
    const preview = await invoke<unknown>(IPC_CHANNELS.SERVER_IDENTITY_CONFLICTS);
    if (!isIdentityConflicts(preview)) throw new Error(i18n.t('identityRepair.loadFailed'));
    return preview;
  },
  async identityRepair(request: IdentityRepairRequest): Promise<IdentityRepairReceipt> {
    return invoke(IPC_CHANNELS.SERVER_IDENTITY_REPAIR, { request });
  },
  async switch(serverId: string): Promise<ServerSwitchReceipt> {
    return invoke(IPC_CHANNELS.SERVER_SWITCH, { serverId });
  },

  async generateUrl(server: ServerConfig): Promise<string> {
    return invoke(IPC_CHANNELS.SERVER_GENERATE_URL, { server });
  },

  /**
   * Tailcat 客户端密钥对（D5）：不传私钥 ⇒ 生成新的；传了 ⇒ 只推导公钥（与 sing-box 同一 X25519 推导）。
   * 私钥只在表单与本次调用里流转，调用方不得打日志。
   */
  async tailcatKeypair(privateKey?: string): Promise<{ privateKey: string; publicKey: string }> {
    return invoke(IPC_CHANNELS.TAILCAT_KEYPAIR, { privateKey });
  },

  /** Cloudflare WARP：注册匿名设备 → 返回 WireGuard 草稿。 */
  async registerWarp(licenseKey?: string): Promise<WarpWireGuardDraft> {
    return invoke(IPC_CHANNELS.WARP_REGISTER, { licenseKey });
  },

  /** 放弃未保存的 WARP 注册：设备凭据入待注销队列（凭据不打日志）。 */
  async deregisterWarp(deviceId: string, token: string): Promise<void> {
    return invoke(IPC_CHANNELS.WARP_DEREGISTER, { deviceId, token });
  },

  /** 对已注册 WARP 节点原地应用 WARP+ license（升级免重建）。 */
  async applyWarpLicense(
    serverId: string,
    license: string
  ): Promise<{ ok: boolean; warpPlus?: boolean; error?: string }> {
    return invoke(IPC_CHANNELS.WARP_APPLY_LICENSE, { serverId, license });
  },

  /** 测试指定服务器延迟，不传则测试所有服务器。 */
  async speedTest(serverIds?: string[], allowStart = false, currentOnly = false): Promise<SpeedTestInvokeResult> {
    return invoke(IPC_CHANNELS.SERVER_SPEED_TEST, { serverIds, allowStart, currentOnly });
  },

  /** 停止正在跑的手动测速；返回是否真的停到了 `runId` 那一轮。 */
  async stopSpeedTest(runId: string): Promise<boolean> {
    return invoke(IPC_CHANNELS.SERVER_SPEED_TEST_STOP, { runId });
  },

  /** 订阅测速单个节点完成事件（流式增量显示，不等队列）。 */
  onSpeedTestResult(
    listener: (data: SpeedTestResultPayload) => void
  ): () => void {
    return listen(IPC_CHANNELS.EVENT_SPEED_TEST_RESULT, listener);
  },

  /** 订阅测速进度事件（已测/成功/总数）。 */
  onSpeedTestProgress(
    listener: (data: SpeedTestProgressPayload) => void
  ): () => void {
    return listen(IPC_CHANNELS.EVENT_SPEED_TEST_PROGRESS, listener);
  },

  /**
   * 订阅一轮测速的**终态**（`{outcome,tested,total,serverIds,pending}`）。
   *
   * 广播通道 ⇒ **不管是谁发起的**（主窗 / 托盘浮层）都收得到。进度 toast 的终态判定以它为主路径，
   * 静默超时降级为纯兜底。载荷语义见 `contracts/speed-test.ts` 的 `SpeedTestDonePayload`。
   */
  onSpeedTestDone(listener: (data: SpeedTestDonePayload) => void): () => void {
    return listen(IPC_CHANNELS.EVENT_SPEED_TEST_DONE, listener);
  },

  /** 周期测速的计划状态（只读）：四态与原因、逐订阅的上次完整轮次、设置项的取值范围。 */
  async speedTestScheduleStatus(): Promise<SpeedTestScheduleStatus> {
    return invoke(IPC_CHANNELS.SPEED_TEST_SCHEDULE_STATUS);
  },

  /** Hydrate the existing ledger after a window restart, or a result/lifecycle change. */
  async speedTestResultSnapshot(): Promise<MeasurementSnapshot> {
    return invoke(IPC_CHANNELS.SPEED_TEST_RESULT_SNAPSHOT);
  },

  /** 计划状态变化（状态或其原因变了、一轮刚收尾）。 */
  onSpeedTestSchedule(listener: (data: SpeedTestScheduleStatus) => void): () => void {
    return listen(IPC_CHANNELS.EVENT_SPEED_TEST_SCHEDULE, listener);
  },

  /**
   * 把选择意图置为「自动选择（该订阅）」。当前出口在订阅外且有可选数据时完成首次落点；
   * 否则只写意图，后续按共享裁决评估，不因启用而替换订阅内出口。被拒时信封带 `AUTO_SELECT_*` 稳定码
   * （本平台未开放、订阅不存在、订阅为空）。清掉意图不需要命令：点任一节点即回到手动。
   */
  async autoSelectEnable(subscriptionId?: string, scope?: import('@/contracts/auto-select').AutoSelectScope): Promise<AutoSelectReceipt> {
    return invoke(IPC_CHANNELS.AUTO_SELECT_ENABLE, { subscriptionId, scope });
  },

  /**
   * 自动意图下按共享裁决请求换点，保留连胜、驻留和限频条件；意图保留。用于需要重启时由用户
   * 显式发起：与手动点节点同级，允许重启内核。
   */
  async autoSelectSetEnabled(enabled: boolean): Promise<AutoSelectReceipt> {
    return invoke(IPC_CHANNELS.AUTO_SELECT_SET_ENABLED, { enabled });
  },

  async autoSelectDisable(): Promise<AutoSelectReceipt> {
    return invoke(IPC_CHANNELS.AUTO_SELECT_DISABLE);
  },

  async autoSelectSwitchNow(): Promise<AutoSelectReceipt> {
    return invoke(IPC_CHANNELS.AUTO_SELECT_SWITCH_NOW);
  },

  /** 选择状态（只读）：意图、实际出口、模式与原因、上次换点、最近一次评估、自曝标记。 */
  async autoSelectStatus(): Promise<AutoSelectStatus> {
    return invoke(IPC_CHANNELS.AUTO_SELECT_STATUS);
  },

  /** 等待监听登记完成；登记失败由调用方展示并重试。 */
  onAutoSelectStatusReady(listener: (data: AutoSelectStatus) => void): Promise<() => void> {
    return listenReady(IPC_CHANNELS.EVENT_AUTO_SELECT_STATUS, listener);
  },

  /** 选择状态变化。 */
  onAutoSelectStatus(listener: (data: AutoSelectStatus) => void): () => void {
    return listen(IPC_CHANNELS.EVENT_AUTO_SELECT_STATUS, listener);
  },
};
