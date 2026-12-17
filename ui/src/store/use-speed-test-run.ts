/**
 * 正在跑的批量手动测速：谁在跑、是不是已经点了停止。
 *
 * 只认后端广播的事件，不认发起它的那次调用：托盘浮层是独立 JS 堆，切屏也会卸载发起的组件，
 * 而「停止」在每个能发起全部测速的入口都要可用。窗口生命周期内由根组件订阅一次。
 */
import { create } from 'zustand';
import { api } from '@/ipc';
import { isSpeedTestCountProgress, type SpeedTestProgressPayload } from '@/contracts/speed-test';

interface SpeedTestRunState {
  runId: string | null;
  stopping: boolean;
}

export const useSpeedTestRunStore = create<SpeedTestRunState>(() => ({ runId: null, stopping: false }));

export function receiveSpeedTestRun(event: SpeedTestProgressPayload): void {
  const { runId } = useSpeedTestRunStore.getState();
  if (!event.runId) return;
  if (!isSpeedTestCountProgress(event) && event.phase === 'ended') {
    // 晚到的上一轮结束不得清掉已经开始的下一轮。
    if (runId === event.runId) useSpeedTestRunStore.setState({ runId: null, stopping: false });
    return;
  }
  // 计数帧也能认领：窗口可能在一轮中途才打开。单节点测速没有「停止」。
  const batch = isSpeedTestCountProgress(event) ? event.total > 1 : event.phase === 'started';
  if (batch && runId !== event.runId) useSpeedTestRunStore.setState({ runId: event.runId, stopping: false });
}

export function subscribeSpeedTestRun(): () => void {
  return api.server.onSpeedTestProgress(receiveSpeedTestRun);
}

export async function stopSpeedTest(): Promise<void> {
  const { runId, stopping } = useSpeedTestRunStore.getState();
  if (runId === null || stopping) return;
  useSpeedTestRunStore.setState({ stopping: true });
  let running = false;
  try {
    running = await api.server.stopSpeedTest(runId);
  } catch (err) {
    console.error('[speedtest] stop failed:', err);
    if (useSpeedTestRunStore.getState().runId === runId) useSpeedTestRunStore.setState({ stopping: false });
    return;
  }
  // 后端说这一轮已经不在了（结束事件没收到）：按钮直接恢复。
  if (!running && useSpeedTestRunStore.getState().runId === runId) {
    useSpeedTestRunStore.setState({ runId: null, stopping: false });
  }
}

/** 有批量测速在跑时给出停止动作，否则 `null`（按钮照常是「全部测速」）。 */
export function useStopSpeedTest(): { pending: boolean; run: () => void } | null {
  const runId = useSpeedTestRunStore((s) => s.runId);
  const stopping = useSpeedTestRunStore((s) => s.stopping);
  return runId === null ? null : { pending: stopping, run: () => void stopSpeedTest() };
}
