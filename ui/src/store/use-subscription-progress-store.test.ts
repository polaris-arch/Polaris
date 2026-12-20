/**
 * 订阅更新进度 reducer 的纯逻辑门。
 *
 * 覆盖的是本模块**唯一**有分支的地方：终态该删还是该留。这条规则错了的后果是不对称的 ——
 * 「该删没删」= 更新成功后订阅栏永远挂着一个转圈，「该留删了」= 失败彻底静默（回到本次改动之前的
 * 那个缺陷）。故两个方向各钉一条。
 *
 * 接线形态由文件下半段的源码守卫钉住；文案与呈现由组件门 `SubInfoBar.progress.test.tsx` 钉住。
 *
 * **明确不在射程**（如实标注，不假装覆盖）：真事件在 Tauri 运行时里是否真的送达（`listen` 的
 * 投递面无法在 node 里复演）；后端真拉取时各阶段的时序与耗时；CSS 在浅/深两档下的实际观感。
 * 这三样归真机门。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import {
  reduceSubscriptionProgress,
  type SubscriptionProgressMap,
} from './use-subscription-progress-store';
import type { SubscriptionUpdateProgress } from '@/contracts/subscription-progress';

const frame = (p: Partial<SubscriptionUpdateProgress> & { phase: SubscriptionUpdateProgress['phase'] }) =>
  ({ subscriptionId: 'sub-a', ...p }) as SubscriptionUpdateProgress;

describe('reduceSubscriptionProgress', () => {
  it('过程帧写入并覆盖前一帧', () => {
    let m: SubscriptionProgressMap = {};
    m = reduceSubscriptionProgress(m, frame({ phase: 'fetching' }));
    expect(m['sub-a'].phase).toBe('fetching');
    m = reduceSubscriptionProgress(m, frame({ phase: 'providers', done: 1, total: 3 }));
    expect(m['sub-a']).toMatchObject({ phase: 'providers', done: 1, total: 3 });
    m = reduceSubscriptionProgress(m, frame({ phase: 'reconciling' }));
    expect(m['sub-a'].phase).toBe('reconciling');
  });

  it('done / unchanged 清空条目', () => {
    for (const phase of ['done', 'unchanged'] as const) {
      const running = reduceSubscriptionProgress({}, frame({ phase: 'fetching' }));
      const after = reduceSubscriptionProgress(running, frame({ phase }));
      // 变异锁：把终态一律写进 map → 更新成功后订阅栏永远挂着一个转圈的徽标。
      expect(after['sub-a'], `${phase} 必须清空`).toBeUndefined();
    }
  });

  it('failed 留在 map 里（不与其它终态同处理）', () => {
    const running = reduceSubscriptionProgress({}, frame({ phase: 'fetching' }));
    const after = reduceSubscriptionProgress(running, frame({ phase: 'failed', error: '连接超时' }));
    // 变异锁：把 failed 也当成「终态 → 删」→ 失败彻底静默，退回本次改动之前的形态
    //（toast 2.2s 散掉后屏幕上再无痕迹；后台自动更新失败时用户根本不在场）。
    expect(after['sub-a']).toMatchObject({ phase: 'failed', error: '连接超时' });
  });

  it('新一轮的 fetching 顶掉上一次残留的失败徽标', () => {
    const failed = reduceSubscriptionProgress({}, frame({ phase: 'failed', error: 'x' }));
    const retry = reduceSubscriptionProgress(failed, frame({ phase: 'fetching' }));
    expect(retry['sub-a'].phase).toBe('fetching');
    // 且这一轮成功后彻底清干净（失败徽标不该跨轮存活）。
    expect(reduceSubscriptionProgress(retry, frame({ phase: 'done' }))['sub-a']).toBeUndefined();
  });

  it('只影响自己那条订阅', () => {
    const m = reduceSubscriptionProgress(
      { 'sub-b': frame({ phase: 'failed', error: 'b 坏了' }) },
      frame({ phase: 'fetching' })
    );
    // 变异锁：写入时整表替换 / 删除时清空全表 → 多订阅场景下互相抹掉状态。
    expect(m['sub-b']).toMatchObject({ phase: 'failed' });
    expect(m['sub-a'].phase).toBe('fetching');
    const cleared = reduceSubscriptionProgress(m, frame({ phase: 'done' }));
    expect(cleared['sub-b']).toMatchObject({ phase: 'failed' });
  });

  it('无归属的帧被丢弃', () => {
    const m: SubscriptionProgressMap = {};
    // 空 subscriptionId 写进去只会以空键挂住，没有任何一条订阅栏读得到。
    expect(reduceSubscriptionProgress(m, { subscriptionId: '', phase: 'fetching' })).toBe(m);
  });

  it('对空条目的终态帧不制造新引用（省一次全表重渲染）', () => {
    const m: SubscriptionProgressMap = { 'sub-b': frame({ phase: 'fetching' }) };
    expect(reduceSubscriptionProgress(m, frame({ phase: 'done' }))).toBe(m);
  });
});

describe('订阅进度事件名', () => {
  const SRC = resolve(__dirname, '..');
  const read = (rel: string): string => readFileSync(resolve(SRC, rel), 'utf8');

  it('后端通道名与前端常量逐字一致（跨语言字符串派发，编译器管不到）', () => {
    const rust = readFileSync(
      resolve(SRC, '../../src-tauri/src/events.rs'),
      'utf8'
    );
    const ts = read('domain/ipc-channels.ts');
    // 变异锁：任一侧改了字面量而另一侧没跟 → 事件永远送不到，两侧各自的单测全绿。
    expect(rust).toContain('EVENT_SUBSCRIPTION_UPDATE_PROGRESS: &str = "event:subscriptionUpdateProgress"');
    expect(ts).toContain("EVENT_SUBSCRIPTION_UPDATE_PROGRESS: 'event:subscriptionUpdateProgress'");
  });
});

import { useSubscriptionProgressStore } from './use-subscription-progress-store';
describe('refresh owner generation', () => {
  it('does not let superseded frames overwrite newer progress, even after terminal deletion', () => {
    useSubscriptionProgressStore.setState({progress: {}, generations: {}});
    const apply = useSubscriptionProgressStore.getState().applyProgress;
    apply(frame({phase: 'fetching', generation: 1}));
    apply(frame({phase: 'fetching', generation: 2}));
    apply(frame({phase: 'failed', generation: 1}));
    expect(useSubscriptionProgressStore.getState().progress['sub-a'].generation).toBe(2);
    apply(frame({phase: 'done', generation: 2}));
    expect(useSubscriptionProgressStore.getState().progress['sub-a']).toBeUndefined();
    apply(frame({phase: 'providers', generation: 1}));
    apply(frame({phase: 'failed'}));
    expect(useSubscriptionProgressStore.getState().progress['sub-a']).toBeUndefined();
    apply(frame({phase: 'fetching', generation: 3}));
    expect(useSubscriptionProgressStore.getState().progress['sub-a'].generation).toBe(3);
  });
});


it('rejects malformed owner generations without clearing the current result', () => {
  useSubscriptionProgressStore.setState({progress: {}, generations: {}});
  const apply = useSubscriptionProgressStore.getState().applyProgress;
  apply(frame({phase:'fetching',generation:2}));
  for (const generation of [0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
    apply(frame({phase:'done',generation}));
    expect(useSubscriptionProgressStore.getState().progress['sub-a'].generation).toBe(2);
  }
});
