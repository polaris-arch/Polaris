import type { LogLevel, RuntimeLogLevel } from '@/contracts/types';

/**
 * 核读回级别与控件不一致时，只有磁盘值已知且不同才报告所选级别尚未保存。
 * 其余情况只报告读回不一致。是否需要重启由应用事务判定。
 */
export type RuntimeLevelDrift = 'unsaved' | 'mismatch';

/** 徽标的四个互斥态。`pending` = 还没拿到第一份回答（不显示任何东西，别急着说「读不到」）。 */
export type RuntimeLevelView =
  | { kind: 'pending' }
  | { kind: 'notRunning' }
  | { kind: 'unavailable' }
  /** 读到了核在跑的级别。`drift` = 非 null 即分叉现形的时刻，取值说明见 [`RuntimeLevelDrift`]。 */
  | { kind: 'known'; level: string; drift: RuntimeLevelDrift | null };

/**
 * 把后端回答 + 控件当前显示值 + 盘上值，投影成徽标要呈现的态。
 *
 * @param resp 后端 `logs:runtimeLevel` 的回答；`null` = 尚未取回（首次渲染 / IPC 抛错后仍留空）。
 * @param shown 级别分段控件此刻高亮的那个值（= staged 合并后「我写下的值」）。
 * @param savedLevel 磁盘上的 `logLevel`。未水合时只显示可证实的读回差异。
 */
export function runtimeLevelView(
  resp: RuntimeLogLevel | null,
  shown: LogLevel,
  savedLevel: LogLevel | null,
): RuntimeLevelView {
  if (!resp) return { kind: 'pending' };
  if (resp.level === null || resp.level === undefined) {
    // 后端只有两种「读不到」的理由；出现第三种（或字段缺失）也一律按 unavailable 呈现 ——
    // 宁可说「读不到」，也不能悄悄编一个级别出来。
    return resp.reason === 'notRunning' ? { kind: 'notRunning' } : { kind: 'unavailable' };
  }
  return { kind: 'known', level: resp.level, drift: driftOf(resp.level, shown, savedLevel) };
}

/** 「改动还在暂存区」= staged 合并后的值与盘上的值不一致。 */
function pendingCause(shown: LogLevel, savedLevel: LogLevel | null): RuntimeLevelDrift {
  return savedLevel !== null && savedLevel !== shown ? 'unsaved' : 'mismatch';
}

function driftOf(
  core: string,
  shown: LogLevel,
  savedLevel: LogLevel | null,
): RuntimeLevelDrift | null {
  if (core === shown) return null;
  return pendingCause(shown, savedLevel);
}
