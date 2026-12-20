/**
 * 节点屏测速接线不变量守卫 —— 钉死「三个测速入口 + 卡上 ⚡ 同一条过滤线」的**接线形态**。
 *
 * 为什么必须是源码结构守卫（而不是又一组逻辑单测）：被守的缺陷根本不在算法里。
 * `isSpeedTestable` / `speedTestableIds` 一直是对的、也一直有单测（`domain/speed-testable-ids.test.ts`），
 * 但节点屏**零消费**它们，自己另起了一条弱判定 `lanOnly = allowInternet === false`：
 *  - reverseMesh（System 内核接口）的 WireGuard 照样显 ⚡ → dial 走 OS default → 测出**直连的假好值**，
 *    挂在组网节点名下；
 *  - 无 exitNode 的 Tailscale 照样显 ⚡ → 公网黑洞 → 必假超时（`-1` 在 UI 上读作「真实超时」而非「未测」）；
 *  - 页头「全部测速」`api.server.speedTest()` 连 id 集都不传 → 同一句「全部测速」在首页与本屏**不同义**。
 * 三条全是「谓词在、调用点没用」——逻辑单测全绿、缺陷照旧。故沿用本仓既有的源码不变量守卫模式
 * （`store/latency-wiring-invariants.test.ts`、`domain/speed-testable-ids.test.ts` 的消费面守卫段、
 * `i18n/locale-parity.test.ts`）。
 *
 * 守的是**形态**不是措辞：断言的都是「哪条腿调了哪个函数 / 状态存在哪」这类结构事实；
 * 改注释、改文案、改变量名不会误伤，把调用点换回弱判定则必然转红。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const read = (rel: string): string =>
  readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

/**
 * 去掉注释后的源码 —— **所有断言都跑在它上面**，两个方向都必要：
 *  - 负向：本仓注释习惯逐字引用「被替换掉的旧形态」（`allowInternet === false`、`speedTest()`），
 *    直接扫原文会被自己的说明文字误伤；
 *  - 正向：只在注释里提一句 `speedTestableIds` 就能让 `toContain` 变绿 —— 那是假绿，
 *    守卫要守的是**代码真的这么写**，不是文档里这么说。
 * `[^:]` 前瞻避免把 `https://` 当行注释切掉。
 */
function code(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');
}

const NODES_RAW = read('./NodesScreen.tsx');
const SPEEDTEST_RAW = read('./use-node-speed-test.ts');
const CARD_RAW = read('./NodeCard.tsx');
/** `<NodeCard>` 调用点（含每卡可测性判定 / lanOnly 角标）已随 5B 拆分外提到 `NodesGrid.tsx`——
 *  同 `NODES` 的道理，取材面必须跟着落点走，写死 `NodesScreen.tsx` 一个路径会漏掉真正的接线处。 */
const GRID_RAW = read('./NodesGrid.tsx');
const NODES = code(NODES_RAW);
const SPEEDTEST = code(SPEEDTEST_RAW);
const CARD = code(CARD_RAW);
const GRID = code(GRID_RAW);

describe('T1：全量、分组和选中节点沿用同一测速能力判定', () => {
  it('「全部」明确传入已过滤的全量 ID，不交给后端推断范围', () => {
    expect(SPEEDTEST).toContain('speedTestableIds(servers, speedTestCaps, stagedOnly)');
    expect(SPEEDTEST).toContain('runSpeedTest(allIds,');
    expect(SPEEDTEST).not.toMatch(/api\.server\.speedTest\(\s*\)/);
  });

  it('「分组」用完整分组，「当前」用筛选后勾选项，两个范围不混用', () => {
    expect(NODES).toContain('groupServers: activeGroup?.isAll ? undefined : activeGroup?.servers');
    expect(SPEEDTEST).toContain('speedTestableIds(groupServers ?? [], speedTestCaps, stagedOnly)');
    expect(SPEEDTEST).toContain('runSpeedTest(groupIds,');
    expect(SPEEDTEST).toContain('speedTestIdsForSelection(visibleServers, selectedIds, speedTestCaps, stagedOnly)');
    expect(SPEEDTEST).toContain('runSpeedTest(selectionIds,');
    expect(NODES).toContain('testScoped={batchMode ? testSelected : testGroup}');
    expect(NODES + GRID).not.toMatch(/speedTest\(\s*activeGroup/);
  });
});

describe('T2：节点卡不得再自造弱判定（谓词在、调用点却绕开它，是本轮的根因形态）', () => {
  it('NodesScreen **不得**出现 `allowInternet === false` 这条自造判定', () => {
    // 被替换掉的原文形态：`const lanOnly = isMesh && server.wireguardSettings?.allowInternet === false;`
    // 它漏掉 Tailscale 一族（TS 的外网出口由 exitNode 派生），也管不了 reverseMesh。
    // `lanOnly` 的实际计算已随 `<NodeCard>` 调用点搬进 NodesGrid，负向断言须一并扫它。
    expect(NODES + GRID).not.toMatch(/allowInternet\s*===\s*false/);
  });

  it('每张卡的可测性由 speedTestBlockReason 单点给出，并传给 NodeCard', () => {
    // 第三个入参是 staged-only 位（`ENTITY_ACTION_TABLE` 的 `block` 腿）：盘上还没有这个节点时
    // 卡上的 ⚡ 必须置灰。**断言收紧而非放宽** —— 少传它，卡会对一个测不出真值的节点亮着 ⚡。
    // 这一整段判定连同 `<NodeCard>` 调用点已随 5B 拆分搬进 `NodesGrid.tsx`。
    expect(GRID).toMatch(
      /speedTestBlockReason\(server,\s*speedTestCaps,\s*stagedOnly\.has\(server\.id\)\)/
    );
    expect(GRID).toContain('speedTestable={');
    expect(GRID).toContain('speedTestBlockedHint={');
  });
});

describe('T3：不可测的 ⚡ 是「置灰 + 说明原因」，不是整个藏起来', () => {
  it('理由必须进 aria-label —— 只挂 title 时键盘/读屏用户拿不到（2026-07-28 复审 LOW #8）', () => {
    // `title` 是 hover-only，而 `disabled` 按钮不可聚焦 ⇒ 读屏用户读到的只有通用的「测速」，
    // 「为什么这个不能测」对他们完全不可达。故不可测时把原因拼进无障碍名。
    // 定位到 ⚡ 那个按钮（`className="nd-a speed"`）之后的第一个 aria-label，取其花括号块。
    const at = CARD.indexOf('nd-a speed');
    expect(at, '找不到 ⚡ 按钮（className="nd-a speed"）').toBeGreaterThan(-1);
    const start = CARD.indexOf('aria-label={', at);
    expect(start, '⚡ 按钮没有 aria-label').toBeGreaterThan(-1);
    let depth = 0;
    let end = -1;
    for (let i = start + 'aria-label='.length; i < CARD.length; i++) {
      if (CARD[i] === '{') depth++;
      else if (CARD[i] === '}' && --depth === 0) {
        end = i + 1;
        break;
      }
    }
    expect(end, 'aria-label 的花括号没配平').toBeGreaterThan(-1);
    const ariaLabel = CARD.slice(start, end);
    expect(ariaLabel, 'aria-label 仍是通用文案，没带原因').toContain('speedTestBlockedHint');
    // 可测时必须保持**通用**文案（把原因无条件拼上去会让正常节点的无障碍名变成一句废话）。
    expect(ariaLabel).toMatch(/testable\s*\|\|\s*!speedTestBlockedHint/);
  });
});
