/**
 * 测速反馈文案（Home / Nodes 共用，纯函数）。
 *
 * 两屏都调 `api.server.speedTest`，反馈口径必须一致——否则同一个后端 code 在两处显示成不同说法，
 * 用户会以为是两种毛病。抽这里而非各屏内联，也让 vitest（node 环境，不引 jsdom）能直接测。
 */

import type { TFunction } from 'i18next';
import { IpcError } from '@/ipc';
import type { SpeedTestInvokeResult } from '@/contracts/speed-test';
import type { ProxyStatus } from '@/contracts/types';
import { iosMeasurementSession, isObservedIosVpn, speedTestPoolReady } from '@/domain/actual-exit';
import type { SpeedTestBlockReason } from '../nodes/nodes-logic';

/**
 * 测速失败 → 展示文案。按后端结构化 code 分流：笼统报「测速失败」会让用户以为节点坏了，
 * 而真实原因是「本轮测不了这些节点」（见 `commands/speedtest.rs` 的 `SpeedTestPlan` 边界登记）。
 *
 * `SPEEDTEST_PROBE_POOL_UNWIRED` 的**语义已变**（码名是历史遗留）：探针池早已接线
 * （`run_pool_speed_test` 批量测速是常规路径），该码现在只在**本次起核时池端口分配失败已回退**
 * 的降级态下出现 ⇒ 文案必须说成「本次不可用」的暂态，不能说成「产品只支持测当前节点」的常态。
 */
export function speedTestErrorMessage(err: unknown, t: TFunction): string {
  const code = err instanceof IpcError ? err.code : undefined;
  switch (code) {
    case 'IOS_FOREGROUND_REQUIRED':
      return t('prerequisite.foregroundRequired');
    case 'IOS_VPN_PERMISSION_DENIED':
      return t('prerequisite.permissionDenied');
    case 'IOS_READY_UNKNOWN':
    case 'apiViewStale':
    case 'readyUnknown':
      return t('prerequisite.readyUnknown');
    case 'IOS_START_CANCELLED':
    case 'cancelled':
      return t('prerequisite.cancelled');
    case 'configurationPending':
    case 'unsavedConfiguration':
      return t('prerequisite.saveConfiguration');
    case 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED':
      return t('errors.androidNativeCapacityClosed');
    case 'SYSTEM_INTERFACE_REQUIRES_HELPER':
      return t('nodes.speedTestSystemInterfaceRequiresHelper');
    case 'SPEEDTEST_NO_ACTIVE_EXIT':
      return t('nodes.speedTestNoActiveExit');
    case 'SPEEDTEST_PROBE_POOL_UNWIRED':
      return t('nodes.speedTestOnlyActive');
    case 'SPEEDTEST_NONE_IN_POOL':
    case 'SPEEDTEST_TEMP_CORE_NONE_TESTABLE':
      return t('nodes.speedTestNotApplicable');
    // 🔴 规模超限**必须**与就绪超时分流。合并到下面那组 ⇒ 屏幕上显示「测速中断」，与「核起不来」
    // 逐字相同，用户会去查网络/端口，而真因是本轮 naive 节点太多、少选一些当场就能测。
    // 后端的对应码来自 `TempCoreOutcome::Oversized`（起核前拒绝，一个端口都没烧）。
    case 'SPEEDTEST_TEMP_CORE_OVERSIZED':
      return t('nodes.speedTestTooManyNaive');
    case 'SPEEDTEST_ALL_DIRTY':
      return t('nodes.speedTestSkippedDirty');
    case 'SPEEDTEST_TS_NOT_READY':
      return t('nodes.speedTestBlockedTsCoreNotReady');
    case 'SPEEDTEST_IN_FLIGHT':
    case 'SPEEDTEST_CORE_STARTING':
    case 'SPEEDTEST_TEMP_CORE_FAILED':
      return t('nodes.speedTestInterrupted');
    default:
      // 诊断串仍由 IpcError/后端日志保留；UI 只能落在当前语种的安全总结。
      return t('nodes.speedTestInterrupted');
  }
}

/**
 * 本波「请求了但没测」的节点 → 提示文案；全测到则返 null（不打扰）。
 *
 * 分别报告运行核测速池缺席、配置未生效、Tailscale 登录未就绪与系统接口限制，沿用后端分类。
 */
export function notInPoolMessage(
  r: Pick<SpeedTestInvokeResult, 'notInPool' | 'dirty' | 'tsNotReady' | 'systemInterfaceBlocked'>,
  t: TFunction
): string | null {
  const parts: string[] = [];
  const notInPool = r?.notInPool?.length ?? 0;
  const tsNotReady = r?.tsNotReady?.length ?? 0;
  if (notInPool > 0) {
    parts.push(
      t('nodes.speedTestSkipped', {
        count: notInPool,
      })
    );
  }
  if (r?.dirty?.length) parts.push(t('nodes.speedTestSkippedDirty'));
  if (tsNotReady > 0) {
    parts.push(
      t('nodes.speedTestSkippedTsNotReady', {
        count: tsNotReady,
      })
    );
  }
  if (r?.systemInterfaceBlocked?.length) {
    parts.push(t('nodes.speedTestSkippedSystemInterface', { count: r.systemInterfaceBlocked.length }));
  }
  return parts.length > 0 ? parts.join('\n') : null;
}

/**
 * 接管中的 iOS 连接此刻为什么不能批量测速；可以测、或不是接管的连接则返 undefined。
 *
 * 能不能测由后端的 `iosMeasurement.pool` 决定，这里只把它换成文案，首页与节点页同一份。
 */
export function observedSpeedTestBlock(
  status: ProxyStatus | null | undefined,
  t: (key: string) => string,
): string | undefined {
  if (!isObservedIosVpn(status) || speedTestPoolReady(status)) return undefined;
  if (status?.iosSystemVpn === 'starting') return t('home.statusStarting');
  if (status?.iosSystemVpn === 'closing') return t('home.statusStopping');
  const session = iosMeasurementSession(status);
  if (!session) return t('prerequisite.readyUnknown');
  // 出口对不上已保存的节点：配置在连接之后改过，重连后运行的才是现在这份。
  return t(session.serverId === null ? 'home.nativeReconnectRequired' : 'nodes.speedTestOnlyActive');
}

/**
 * 不可测原因码 → 已本地化说明。**Home / Nodes 共用同一份措辞**。
 *
 * 原本只在 `NodesScreen` 内联（挂灰 ⚡ 的 tooltip）。首页「网络检测」改成只测当前出口后，
 * 它在「当前出口结构上不可测」时同样要把原因讲出来（不然按钮点下去毫无动静，与失灵无从区分）——
 * 两处若各写一套 switch，同一个 `ts-no-exit` 会在 tooltip 和 toast 里说成两种话。
 *
 * **逐分支静态 `t('...')`，不做键名拼接**：i18n 的可寻址性门（`locale-parity.test.ts::extractTKeys`）
 * 只扫得到字面量键，动态拼键会绕过它、把缺译留到运行期才发现。
 */
export function speedTestBlockedMessage(reason: SpeedTestBlockReason, t: TFunction): string {
  switch (reason) {
    case 'staged-only':
      return t('nodes.speedTestBlockedStagedOnly');
    case 'system-interface':
      return t('nodes.speedTestBlockedSystem');
    case 'system-interface-requires-helper':
      return t('nodes.speedTestSystemInterfaceRequiresHelper');
    case 'ts-no-exit':
      return t('nodes.speedTestBlockedTsNoExit');
    case 'lan-only':
      return t('nodes.speedTestBlockedLanOnly');
    case 'ts-core-not-ready':
      return t('nodes.speedTestBlockedTsCoreNotReady');
    case 'custom-endpoint':
      return t('nodes.speedTestBlockedCustomEndpoint');
    default:
      return t('nodes.speedTestNotApplicable');
  }
}
