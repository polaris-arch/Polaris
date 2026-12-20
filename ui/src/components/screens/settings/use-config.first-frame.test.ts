/**
 * 设置页首帧的门 —— 「进设置页先闪一次转圈」那条缺陷的常驻防线。
 *
 * # 守的是什么
 *
 * 转圈的来源不是代码分割的挂起（导航层的 `React.lazy` 已整个删掉），是 `useConfig` 自己那个
 * `loading` 初值恒 `true`：挂载后才去 `config.get()`，于是每次进设置页都先渲染一屏 Spinner。而
 * app-store 在启动期就把**同一份磁盘副本**拉好了（`loadConfig` 存进 store 的就是 `config.get()` 的
 * 原始返回），设置页那次自拉只是「对齐磁盘最新值」。首帧拿 store 那份当种子 ⇒ `loading` 首帧即
 * `false` ⇒ 转圈**结构上**不出现。
 *
 * # 三条硬约束
 *
 *  1. **种子是磁盘副本口径，不是 effective 值**。本 hook 自持的 state 只装磁盘上有的那份，对外交出去
 *     的才是 `effectiveConfigOf(磁盘副本, staged)`。把暂存值烧进种子 = 它会随下一次整份事务写进
 *     `config.json`，且会被 `onChanged` 的整份重拉抹掉（与「节点列表不回显」同型的静默回退）。
 *  2. **store 为 `null` 时回落今天的行为**（`loading=true` → 拉取 → 渲染）。设置页并非只能从首页进，
 *     托盘「打开设置」、启动即进 settings scope 都可达，store 未必已 hydrate。
 *  3. **落盘基准仍取纯磁盘副本** —— 由 `use-config.browser.test.ts` 的写盘用例守，本文件不重复。
 *
 * # 本文件证明什么
 *
 * `configFirstFrame` 是纯函数，直测。本仓 vitest 跑 node 环境、刻意不装 jsdom / testing-library
 * （见 `vite.config.ts` test 段），真 hook 一行都跑不起来 —— 故首帧决策被抽成纯函数正是为了让
 * 「首帧那两个初值是什么」可测。同款做法见 `settings-logic.ts` 的 `wireUpdateProgress` 与
 * `tray/tray-menu-height.ts`。真 hook 首帧吃种子由 `use-config.browser.test.ts` 在 Chromium 里跑。
 */
import { describe, it, expect } from 'vitest';
import type { UserConfig } from '@/contracts/types';
import type { StagedEntry } from '@/lib/staged-config';
import { effectiveConfigOf } from '@/store/app-store';
import { configFirstFrame } from './use-config';

/** 启动期 `loadConfig` 存进 app-store 的那份 —— `api.config.get()` 的原始返回，即磁盘副本。 */
const HYDRATED = {
  mixedPort: 7890,
  desktopNotifications: true,
} as unknown as UserConfig;

/** 用户此前在设置页改了 `mixedPort`（Class B ⇒ 进暂存，`useConfig` 里 `entityPath: [key]` 的形态）。 */
const stagedPort: StagedEntry = {
  id: 'setting:mixedPort',
  kind: 'setting',
  label: '修改设置 · mixedPort',
  entityPath: ['mixedPort'],
  nextValue: 1080,
};

describe('首帧决策：store 已 hydrate 就不该再转圈', () => {
  it('正面：store 已有 config ⇒ 首帧 `loading === false`，且种子**就是 store 里那一份**', () => {
    const frame = configFirstFrame(HYDRATED);
    expect(frame.loading, 'loading 首帧仍为 true = 那屏 Spinner 照旧出现').toBe(false);
    // `toBe` 而非 `toEqual`：要的是**同一引用**，不是等值副本。两个理由，缺一都不够——
    //  ① 引用相同才能证明种子路上没发生任何合并/拷贝（`effectiveConfigOf` 的结果在无暂存时也
    //     `toEqual` 通过，等值断言分不出这两种实现）；
    //  ② `effectiveConfigOf` 的记忆化按**入参引用**做 key（见 app-store 那段双层 WeakMap 注释），
    //     种子若是副本，设置页与全局读点会各自击穿一次缓存。
    expect(frame.config).toBe(HYDRATED);
  });

  it('正面（回落腿）：store 为 `null` ⇒ 首帧 `loading === true`，config 仍是 null', () => {
    // 托盘「打开设置」/ 启动即进 settings scope：store 未必已 hydrate，这条路必须还是
    // 「转圈 → 拉取 → 渲染」，否则那两条路会渲染一个 `config` 为空的设置页。
    const frame = configFirstFrame(null);
    expect(frame.loading).toBe(true);
    expect(frame.config).toBeNull();
  });

  it('正面（关键）：种子是**磁盘副本**，暂存值只出现在对外那份上', () => {
    // 这条钉的是硬约束 1。构造「store 有 config + staged 有条目」——
    // 把种子换成 `effectiveConfigOf(...)` 的结果时，下面第一条断言读到 1080 而红。
    const frame = configFirstFrame(HYDRATED);
    expect(frame.config!.mixedPort, '暂存值被烧进磁盘副本 = 下一次整份事务把它写进 config.json').toBe(
      7890,
    );
    // 而对外交出去的那份（`useConfig` 返回值那一行做的事）**必须**含暂存值，否则用户刚拨的开关
    // 会在首帧弹回原位 —— 「种子不含暂存值」不等于「界面上看不到暂存值」，两件事在这里同时成立。
    expect(effectiveConfigOf(frame.config, [stagedPort])!.mixedPort).toBe(1080);
  });
});
