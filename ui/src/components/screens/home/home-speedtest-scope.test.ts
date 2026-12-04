/**
 * 首页测速**射程**不变量守卫 —— 钉死「网络检测 = 只测当前出口」与「全部测速 = 仍是全量」的分工。
 *
 * # 为什么是源码结构守卫，而不是又一组逻辑单测
 *
 * 被守的东西不在算法里：`speedTestableIds` / `speedTestBlockReason` 都对、都有自己的单测
 * （`domain/speed-testable-ids.test.ts`、`nodes-logic.test.ts`），缺陷是**调用点选错了集合**。
 * 「网络检测」这颗按钮此前把延迟腿接到 `speedTestableIds(servers, …)`（全量），而它的另两条腿
 * （解锁重检、出口 IP 重探）只针对当前出口 —— 同一次点击两种射程，且与出口选单的「全部测速」
 * 逐字同集合（那颗按钮的合并理由恰恰是「不要重复入口」）。逻辑单测全绿、缺陷照旧。
 *
 * 守的是**形态**不是措辞：断言都跑在**剥掉注释**的源码上（本仓注释习惯逐字引用被替换掉的旧形态，
 * 扫原文会被说明文字误伤；反过来只在注释里提一句函数名也能让 `toContain` 假绿）。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const RAW = readFileSync(fileURLToPath(new URL('./HomeScreen.tsx', import.meta.url)), 'utf8');

/** 去注释（`[^:]` 前瞻避免把 `https://` 当行注释切掉）。 */
function code(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');
}
const SRC = code(RAW);

/** 取顶层 `const <name> = useCallback(` 到其收尾（列 2 缩进的 `);`）为止的函数体。 */
function callbackBody(name: string): string {
  const anchor = `const ${name} = useCallback(`;
  const start = SRC.indexOf(anchor);
  expect(start, `锚点消失，守卫已失去判据: ${anchor}`).toBeGreaterThan(-1);
  const rest = SRC.slice(start);
  const end = rest.indexOf('\n  );');
  expect(end, `找不到 ${name} 的 useCallback 收尾`).toBeGreaterThan(-1);
  return rest.slice(0, end);
}

describe('网络检测（onSpeedTest）只测当前出口', () => {
  const body = () => callbackBody('onSpeedTest');

  it('不再取全量集合（`speedTestableIds` 不得出现在本腿）', () => {
    // 变异对照：把这一腿改回 `speedTestableIds(servers, …)` → 本条转红。
    expect(body()).not.toContain('speedTestableIds');
  });
});
