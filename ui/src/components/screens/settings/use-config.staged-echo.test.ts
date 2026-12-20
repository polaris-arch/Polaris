/**
 * 设置页第二份 config 副本的门 —— 「`onChanged` 静默重拉不得抹掉暂存值」（本轮硬性不变式 4）。
 *
 * # 这里在防什么
 *
 * `useConfig` 自持一份 `UserConfig`（不经 app-store），`configApi.onChanged` 到达时**整份重拉覆盖**。
 * 后台写盘者很多（订阅调度器写 `subscriptions[].etag`、规则资源调度器写 `updatedAt`、托盘切模式、
 * 后端自愈），任何一次都会广播。若暂存值写在那份 state 里，一次回声就把用户刚拨的开关弹回原位，
 * 而暂存条上还记着一条 —— 与「节点列表不回显」完全同型的静默回退。
 *
 * 修法：state 只装**磁盘副本**，对外交出 `effectiveConfigOf(磁盘副本, 条目)`。判断收口在 `useConfig`
 * 一处，**不下放到 9 个设置子页**。
 *
 * # 本文件证明什么
 *
 * 把「重拉覆盖」这个序列在纯函数上跑一遍 —— 换一份新的磁盘副本之后，暂存键还在、磁盘侧的新值
 * 也进来了。真 hook 的写盘与暂存时序由 `use-config.browser.test.ts` 在 Chromium 里跑。
 */
import { describe, it, expect } from 'vitest';
import type { UserConfig } from '@/contracts/types';
import type { StagedEntry } from '@/lib/staged-config';
import { effectiveConfigOf } from '@/store/app-store';

/** 用户打开设置页那一刻磁盘上的那份。 */
const DISK_1 = {
  mixedPort: 7890,
  desktopNotifications: true,
  subscriptions: [{ id: 's1', name: '主订阅', etag: 'aaa' }],
} as unknown as UserConfig;

/** 后台订阅调度器刷了一次 etag 之后的磁盘那份（`onChanged` 回声带回来的就是它）。 */
const DISK_2 = {
  mixedPort: 7890,
  desktopNotifications: true,
  subscriptions: [{ id: 's1', name: '主订阅', etag: 'bbb' }],
} as unknown as UserConfig;

/** 用户在设置页改了 `mixedPort`（Class B ⇒ 进暂存，`useConfig` 里 `entityPath: [key]` 的形态）。 */
const stagedPort: StagedEntry = {
  id: 'setting:mixedPort',
  kind: 'setting',
  label: '修改设置 · mixedPort',
  entityPath: ['mixedPort'],
  nextValue: 1080,
};

describe('行为：onChanged 整份重拉之后，暂存值仍在界面上', () => {
  it('重拉前：设置页显示的是暂存值', () => {
    expect(effectiveConfigOf(DISK_1, [stagedPort])!.mixedPort).toBe(1080);
  });

  it('重拉后：暂存值还在，且磁盘侧的新值也进来了', () => {
    const shown = effectiveConfigOf(DISK_2, [stagedPort])!;
    // 变异对照（已实跑）：把 useConfig 改回「对外直接交出 state 那份」，等价于这里读 DISK_2 本身，
    // 本断言红（7890）—— 那正是「开关弹回原位、暂存条上还记着一条」的现场。
    expect(shown.mixedPort).toBe(1080);
    // 正向对照：不是靠「不更新」蒙对的 —— 磁盘侧真变了的字段必须跟着变。
    expect(shown.subscriptions?.[0].etag).toBe('bbb');
  });

  it('无暂存时逐字节不变：交出的**就是**重拉回来的那份本体', () => {
    // 总开关关着 ⇒ 条目恒空 ⇒ 这条就是设置页今天的全部行为。`toBe` 不可换成 `toEqual`：
    // 等值副本照样过，而副本会让 9 个子页每次回声全量重渲染。
    expect(effectiveConfigOf(DISK_2, [])).toBe(DISK_2);
  });
});
