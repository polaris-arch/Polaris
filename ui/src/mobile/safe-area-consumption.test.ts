/**
 * 安全区**消费侧**的门 —— 与 `mobile-entry.test.ts` ⑦ 配对，补掉那两扇门之间的缝。
 *
 * # 这道门为什么必须单独存在
 *
 * ⑦ 证明的是**原生侧把值送进来了**（`MainActivity.kt` 从 `WindowInsetsCompat` 读四个方向、
 * 两条通道投递）。它一个字都没说**贴边容器有没有真的用这个值**。缝就在中间，而 2026-09-05
 * 真机缺陷①的成因恰好落在缝里：注入是新加的、消费是旧代码，未来任何一次样式重排都能把消费侧
 * 删掉而八道门全绿。
 *
 * 实测过的复发形态（协调者设计的变异 `V-M3`）：只把 `mobile.css` 的
 * `.m-dock { padding-bottom: var(--safe-b) }` 改成 `padding-bottom: 0px`，缺陷①原样复发，
 * 而 `src/mobile/` + `src/styles/` 共 12 文件 516 条**全绿**。本文件就是为这条变异写的。
 *
 * # 判据形态：按**层叠后的胜出值**判，不是按「文件里出现过这个字符串」判
 *
 * grep 字符串会被两件事骗过，两件本仓都亲手踩过：
 *
 *  1. **写了但被后面的规则覆盖掉。** 2026-09-05 缺陷② 就是 `.m-section` 靠**进包顺序**赢下
 *     `.mn` 那条同特异度的取消规则 —— 文件里两条都在，真机上只有一条算数。
 *  2. **写在错误的分量里。** 早期 `.mr-top` 用的是 4 值 `padding` 简写
 *     （`var(--sp-3) calc(…--safe-r) 0 calc(…--safe-l)`）。「这条声明里出现过 `--safe-r`」
 *     对右边距而言是**弱证据** —— 把两个变量对调，字符串判据照样绿，真机上左右安全区互换。
 *     故本文件把简写按 1/2/3/4 值展开到 TRBL，逐**分量**判。
 *
 * 层叠顺序不是猜的：从 `MobileMain.tsx` 起按 ESM 求值序（依赖先于自身、同层按源码顺序）做一次
 * 后序遍历，得出 CSS 进包的真实次序 —— 与 Vite 的 CSS 发射同源。这条顺序本身就是缺陷②的成因，
 * 把它写成代码而不是写进注释，是让那类缺陷下次能被机器看见的唯一办法。
 *
 * # 取材面的两个方向都要自检（单向会烂）
 *
 *  · **正向**：登记表里的选择器必须在树上真的存在，且胜出声明确实读到了那个变量。
 *    登记一个不存在的选择器 = 那一格空跑，是最典型的「门在但没牙」。
 *  · **反向（僵尸自检）**：树上每一处 `var(--safe-*)` 消费点都必须在登记表里。
 *    新增一个贴边容器却忘了登记 ⇒ 当场红，而不是等下一次真机验收。
 *
 * ⚠️ **本门测不到的**（登记，别把绿读成"安全区全对"）：一个**新的**贴边容器**从一开始就没写**
 * 安全区 —— 它既不在登记表里、也不在消费点集合里，两个方向都碰不到它。CSS 里没有可机械判定的
 * 「这个元素贴着屏幕边」谓词（`.mn-top` 是 `position:sticky;top:0` 却**不该**吃 `--safe-t`，
 * 因为 `.m-shell` 已经在外层让过了）。新弹层必须先审包含块与安全区归属，再登记消费边。
 */

import { describe, it, expect } from 'vitest';
import {
  ALL,
  context,
  expandDecl,
  explain,
  resolve,
  selectorKey,
  shorthandComponent,
  type Decl,
  type Dir,
  type Edge,
} from '@/styles/css-cascade.test-support';

// ════════════════════════════════════════════════════════════════════════════
// ① 解析器：全仓共用的那一份
// ════════════════════════════════════════════════════════════════════════════

/**
 * 剥噪 / 进包顺序 / 规则解析 / 简写展开原本在本文件里各写一份（且与 `dynamic-type.test.ts`
 * **逐字**重复两份），2026-09-05 起统一到 `styles/css-cascade.test-support.ts`。
 *
 * 换过去多出来的东西正是本文件此前判不了的形状：同族属性（`padding-inline` 认得出
 * `padding-left`）、`!important` 决胜、选择器归一化键、以及「更窄选择器」自曝。
 * `shorthandComponent` 与它那组 1/2/3/4 值 + calc 分量 + 双向错位单测一并搬进
 * `css-cascade.test.ts` ⑧，一行没改。
 *
 * 一处**判据变严**：旧的 `edgeChain('.不存在的选择器', …)` 返回 `[]`（然后其上的否定断言恒真），
 * 新的 `resolve` 对「一条规则都没命中」直接抛 —— 那正是本轮全部缺陷的同一个源头。
 */
const MOBILE = context('mobile');
const CSS_ORDER = MOBILE.files;
const DECLS = MOBILE.decls;

type Family = 'padding' | 'margin';
const EDGES: readonly Edge[] = ['top', 'right', 'bottom', 'left'] as const;

/** 某条声明为 `family` 的 `edge` 这条边贡献的值；不贡献则 null（简写与逻辑属性都已展开）。 */
const edgeValueOf = (d: Decl, family: Family, edge: Edge): string | null =>
  expandDecl(d).get(`${family}-${edge}`) ?? null;

/**
 * 该选择器该条边的层叠结果。
 *
 * `where: ALL` —— 条件块里的覆写**要看**：某个断点下把安全区悄悄丢掉，正是本门要抓的形状之一。
 * 边仍是物理边；现在 iOS rail 有真实 `[dir]` 覆写，显式度量 ltr/rtl，不能让默认环境隐去它。
 */
const edgeResolution = (selector: string, family: Family, edge: Edge, dir: Dir = 'ltr') =>
  resolve({ sel: selector, prop: `${family}-${edge}`, ctx: 'mobile', where: ALL, env: { dir } });

const variableReferences = (value: string) => [...value.matchAll(/var\(\s*(--[\w-]+)/g)].map((match) => match[1]);

// .m-page defines both physical insets. Its descendants (including the
// edge-to-edge Connections header) use those same values by inheritance.
const PAGE_EDGE_ALIASES = new Map(['--m-page-left', '--m-page-right'].map((prop) => [
  prop, resolve({ sel: '.m-page', prop, ctx: 'mobile', where: ALL }).winner?.value ?? '',
]));

function variablesRead(value: string, aliases: ReadonlyMap<string, string> = PAGE_EDGE_ALIASES): Set<string> {
  const refs = variableReferences(value);
  return new Set(refs.flatMap((ref) => [ref, ...variableReferences(aliases.get(ref) ?? '')]));
}

const readsVar = (value: string, name: string) => variablesRead(value).has(name);

const ios = (selector: string, attributes = '') => selectorKey(`:root[data-mobile-os="ios"]${attributes} ${selector}`);
const androidRail = (selector: string, side = 'left') => selectorKey(`:root:where([data-mobile-os="android"][data-mobile-navigation-rail="${side}"]) ${selector}`);
const iosBar = selectorKey(':root[data-mobile-os="ios"]:is([data-mobile-navigation-rail="left"], [data-mobile-navigation-rail="right"]) .m-nav');
const iosBottomNavShell = ios('.m-shell[data-navigation="visible"]', '[data-ios-bottom-nav-edge]');
const iosBottomNav = ios('.m-shell[data-navigation="visible"] .m-nav', '[data-ios-bottom-nav-edge]');
const iosWidePhoneBottomNav = ios('.m-shell[data-navigation="visible"] .m-nav',
  '[data-ios-bottom-nav-edge]:not([data-ios-pad], [data-mobile-navigation-rail], [data-fold-posture])');
const fullWidthConnectionsHeader = selectorKey(':where(.mc:not([data-log-book])) > .mc-top');
const iosScreenModal = (selector: string) => selectorKey(
  `:root:not(:has([data-bottom-rail-sheet])):has(.m-screen-viewport [role="dialog"][aria-modal="true"]:not([hidden], [hidden] *))[data-mobile-os="ios"] ${selector}`,
);
const iosScreenModalShell = selectorKey(
  ':root:not([data-ios-native-bar], :has([data-bottom-rail-sheet])):has(.m-screen-viewport [role="dialog"][aria-modal="true"]:not([hidden], [hidden] *))[data-mobile-os="ios"] .m-shell',
);
const iosFlatForm = (selector: string) => ios(selector, ':not([data-fold-posture="book"], [data-fold-posture="tabletop"])');
const androidActionRail = selectorKey(":root[data-mobile-os='android'][data-mobile-navigation-rail] .m-dock[data-action-rail-layout] > .m-nav");
const androidShortRail = selectorKey(":root[data-mobile-os='android'][data-mobile-navigation-rail] .m-dock[data-action-rail-short] > .m-nav");
// The fullscreen shell override is only a fallback while a sheet has no
// measured rail bounds. Once measured, the shell keeps its rail slot and the
// active physical inset is already spent outside .m-screen-viewport.
const androidUnmeasuredScreenModal = selectorKey(
  ":root[data-mobile-os='android'][data-mobile-navigation-rail]:not(:has([data-bottom-rail-sheet])):has(.m-screen-viewport [role='dialog'][aria-modal='true']:not([hidden], [hidden] *)) .m-shell[data-navigation='visible']",
);
const measuredScreenViewport = (side: 'left' | 'right') => selectorKey(
  `:root[data-mobile-navigation-rail='${side}']:has([data-bottom-rail-sheet]) .m-shell[data-navigation='visible'] > .m-screen-viewport`,
);
const androidSettingsSideBack = (side: 'left' | 'right') => selectorKey(
  `.m-page[data-settings-side-back='${side}']:has(> .ms-layout[data-split='false'])`,
);

// ════════════════════════════════════════════════════════════════════════════
// ② 登记表：(贴边容器, 边, 盒属性族, 必须消费的变量)
// ════════════════════════════════════════════════════════════════════════════

/**
 * 全树 `var(--safe-*)` 消费点的全集。反向自检钉着这个「全集」。
 *
 * 三类：
 *  · **外壳**（`mobile.css`）：`.m-shell` 顶 / `.m-page` 左右 / `.m-dock` 底与左右 ——
 *    契约「安全区归 shell 管」的落点，缺陷①就在 `.m-dock` 那一格。
 *  · **满幅吸顶块**（三个屏各一）：负外边距把自己拉到滚动区边沿，再用等量内边距把内容推回原位
 *    ⇒ **margin 与 padding 两族都得读同一个变量**，只改一边会让吸顶块自己错位。
 *  · **底部 sheet**（三个屏各一）：`position:fixed;bottom:0` 或落在 fixed 容器的 flex-end，
 *    盖在 `.m-dock` 之上 ⇒ 各自吃一份 `--safe-b`，不是与外壳重复计。
 */
const REGISTRY: ReadonlyArray<readonly [string, Edge, Family, string]> = [
  // ── 外壳：安全区归 shell 管 ──
  ['.m-shell', 'top', 'padding', '--safe-t'],
  ['.m-page', 'left', 'padding', '--safe-l'],
  ['.m-page', 'right', 'padding', '--safe-r'],
  [androidSettingsSideBack('left'), 'left', 'padding', '--safe-l'],
  [androidSettingsSideBack('right'), 'right', 'padding', '--safe-r'],
  ['.m-dock', 'bottom', 'padding', '--safe-b'], // ← 缺陷① / 变异 V-M3 的那一格
  ['.m-dock', 'left', 'padding', '--safe-l'],
  ['.m-dock', 'right', 'padding', '--safe-r'],
  [androidRail('.m-shell[data-navigation="visible"]'), 'left', 'padding', '--safe-l'],
  [androidRail('.m-nav'), 'top', 'padding', '--safe-t'],
  [androidRail('.m-nav'), 'bottom', 'padding', '--safe-b'],
  [androidRail('.m-nav'), 'left', 'padding', '--safe-l'],
  [androidRail('.m-shell[data-navigation="visible"]', 'right'), 'right', 'padding', '--safe-r'],
  [androidRail('.m-nav', 'right'), 'top', 'padding', '--safe-t'],
  [androidRail('.m-nav', 'right'), 'bottom', 'padding', '--safe-b'],
  [androidRail('.m-nav', 'right'), 'right', 'padding', '--safe-r'],
  [androidActionRail, 'bottom', 'padding', '--safe-b'],
  [androidShortRail, 'top', 'padding', '--safe-t'],
  // 节点顶栏是内嵌卡片，依赖上方已登记的 .m-page 安全区，不再负边距拉满。
  [fullWidthConnectionsHeader, 'left', 'margin', '--safe-l'],
  [fullWidthConnectionsHeader, 'right', 'margin', '--safe-r'],
  [fullWidthConnectionsHeader, 'left', 'padding', '--safe-l'],
  [fullWidthConnectionsHeader, 'right', 'padding', '--safe-r'],
  // ── 底部 sheet ──
  ['.h-sheet', 'bottom', 'padding', '--safe-b'],
  ['.h-sheet', 'left', 'padding', '--safe-l'],
  ['.h-sheet', 'right', 'padding', '--safe-r'],
  ['.mn-sheet', 'bottom', 'padding', '--safe-b'],
  ['.mn-sheet', 'left', 'padding', '--safe-l'],
  ['.mn-sheet', 'right', 'padding', '--safe-r'],
  ['.mc-sheet', 'bottom', 'padding', '--safe-b'],
  ['.mc-sheet', 'left', 'padding', '--safe-l'],
  ['.mc-sheet', 'right', 'padding', '--safe-r'],
  ['.mr-sheet', 'bottom', 'padding', '--safe-b'],
  ['.mr-sheet', 'left', 'padding', '--safe-l'],
  ['.mr-sheet', 'right', 'padding', '--safe-r'],
  /* 表单宿主的脚（2026-09-06 批 2）。吃安全区的是**脚**而不是面板本身：面板是三段式，
     中间那段滚、脚是 sticky 贴底 —— 安全区加在面板上会在滚动区末尾多出一段空白，
     而手势条底下那颗提交按钮照旧被压住。 */
  ['.m-form-foot', 'bottom', 'padding', '--safe-b'],
  // Read-only details have no footer; their scrolling body owns the bottom inset.
  ['.m-info-layer .m-info-body', 'bottom', 'padding', '--safe-b'],
  ['.m-form-layer', 'top', 'padding', '--safe-t'],
  ['.m-form-layer', 'left', 'padding', '--safe-l'],
  ['.m-form-layer', 'right', 'padding', '--safe-r'],
  ['.m-select-layer', 'top', 'padding', '--safe-t'],
  ['.m-select-panel', 'bottom', 'padding', '--safe-b'],
  ['.m-select-panel', 'left', 'padding', '--safe-l'],
  ['.m-select-panel', 'right', 'padding', '--safe-r'],
  ['.m-lock-content', 'top', 'padding', '--safe-t'],
  ['.m-lock-content', 'right', 'padding', '--safe-r'],
  ['.m-lock-content', 'bottom', 'padding', '--safe-b'],
  ['.m-lock-content', 'left', 'padding', '--safe-l'],
  // iOS-specific consumers: the shell owns bottom, panels own side insets.
  [ios('.mn-sheet'), 'left', 'padding', '--safe-l'],
  [ios('.mn-sheet'), 'right', 'padding', '--safe-r'],
  [iosScreenModal('.mn-sheet'), 'bottom', 'padding', '--safe-b'],
  [ios('.mn-sheet[data-bottom-rail-sheet]'), 'bottom', 'padding', '--safe-b'],
  [iosFlatForm('.m-form-layer > .m-form-panel'), 'bottom', 'padding', '--ios-form-safe-bottom'],
  [ios('.m-form-panel'), 'left', 'padding', '--safe-l'],
  [ios('.m-form-panel'), 'right', 'padding', '--safe-r'],
  [ios('.m-shell'), 'bottom', 'padding', '--safe-b'],
  [ios('.m-pending-slot'), 'left', 'padding', '--safe-l'],
  [ios('.m-pending-slot'), 'right', 'padding', '--safe-r'],
  [ios('.m-nav'), 'left', 'padding', '--safe-l'],
  [ios('.m-nav'), 'right', 'padding', '--safe-r'],
  [iosBottomNav, 'bottom', 'padding', '--safe-b'],
  [iosBottomNav, 'bottom', 'margin', '--safe-b'],
  [iosWidePhoneBottomNav, 'bottom', 'padding', '--safe-b'],
  [iosWidePhoneBottomNav, 'bottom', 'margin', '--safe-b'],
  [iosWidePhoneBottomNav, 'left', 'margin', '--safe-l'],
  [iosWidePhoneBottomNav, 'right', 'margin', '--safe-r'],
  [iosBar, 'right', 'padding', '--safe-r'],
  [ios('.m-nav', '[data-mobile-navigation-rail="left"]'), 'left', 'padding', '--safe-l'],
];

const key = (s: string, e: Edge, f: Family) => `${s}|${f}-${e}`;

// A narrowly scoped rule may transfer an inset to a specific containing block or
// to the rail's physical outer edge. Pin both the exact replacement value and
// the receiving owner. Unlisted overrides (including Android) still fail.
type Transfer = readonly [selector: string, prop: string, value: string, owner: string, ownerProp: string, variable: string];
const TRANSFERS: Transfer[] = [];
const transfer = (sel: string, prop: string, value: string, owner: string, ownerProp: string, variable: string) =>
  TRANSFERS.push([sel, prop, value, owner, ownerProp, variable]);
const leftRail = ios('.m-nav', '[data-mobile-navigation-rail="left"]');
transfer(iosBar, 'padding-left', '0', iosBar, 'padding-right', '--safe-r');
transfer(leftRail, 'padding-right', '0', leftRail, 'padding-left', '--safe-l');
for (const [edge, variable] of [['left', '--safe-l'], ['right', '--safe-r']] as const) {
  transfer(iosWidePhoneBottomNav, `padding-${edge}`, '0', iosWidePhoneBottomNav, `margin-${edge}`, variable);
}
// The UIKit guide consumes the physical edge inset through its computed track margins.
const guidedRail = ios('.m-nav', '[data-ios-native-bar][data-mobile-navigation-rail]');
for (const edge of ['left', 'right']) {
  transfer(guidedRail, `padding-${edge}`, '0', guidedRail, `margin-${edge}`, `--ios-nav-${edge}`);
}
transfer(iosBottomNavShell, 'padding-bottom', '0', iosBottomNav, 'padding-bottom', '--safe-b');
// Under UIKit's bars the page scrolls to the bottom edge and pads its last row instead.
transfer(ios('.m-shell[data-navigation="native"]:has(> .m-dock > .m-pending-slot:empty)'), 'padding-bottom', '0',
  '.m-page', '--m-page-end-gap', '--m-scroll-safe-b');
// Beside a side bar it scrolls to the top edge and pads its first row for the screen corner.
transfer(ios('.m-shell[data-navigation="native"]', ':is([data-ios-vertical-bar-side="left"], [data-ios-vertical-bar-side="right"])'), 'padding-top', '0',
  '.m-page', '--m-page-start-gap', '--m-scroll-safe-t');
// A phone's own capsule does the same on the side and at the bottom.
transfer(ios('.m-shell[data-navigation="visible"]:has(> .m-dock > .m-pending-slot:empty)', '[data-ios-native-bar]'), 'padding-bottom', '0',
  '.m-page', '--m-page-end-gap', '--m-scroll-safe-b');
transfer(ios('.m-shell[data-navigation="visible"]', '[data-ios-bottom-nav-edge]:not([data-fold-posture])'), 'padding-top', '0',
  '.m-page', '--m-page-start-gap', '--m-scroll-safe-t');
// Android's page does the same beside its rail and under its floating capsule.
transfer(selectorKey(':root[data-mobile-os="android"][data-mobile-navigation-rail]:not([data-fold-posture]) .m-shell[data-navigation="visible"]:has(> .m-dock > .m-pending-slot:empty)'),
  'padding-top', '0', '.m-page', '--m-page-start-gap', '--m-scroll-safe-t');
transfer(selectorKey(':root[data-mobile-os="android"]:not([data-mobile-navigation-rail], [data-fold-posture]) .m-shell[data-navigation="visible"]:has(> .m-dock[data-action-compact-bottom] > .m-pending-slot:empty)'),
  'padding-top', '0', '.m-page', '--m-page-start-gap', '--m-scroll-safe-t');
// Blocking screen sheets paint through the former dock and now reserve the system strip themselves.
transfer(iosScreenModalShell, 'padding-bottom', '0', iosScreenModal('.mn-sheet'), 'padding-bottom', '--safe-b');
// For a flat form the card itself extends to the edge and clears the controls inside it.
transfer(iosFlatForm('.m-form-layer'), 'padding-bottom', '0', iosFlatForm('.m-form-layer > .m-form-panel'),
  'padding-bottom', '--ios-form-safe-bottom');
transfer(ios('.mn-sheet'), 'padding-bottom', 'var(--card-padding)', ios('.m-shell'), 'padding-bottom', '--safe-b');
transfer(ios('.m-form-layer'), 'padding-top', 'var(--ios-form-safe-top)', ios('.m-form-layer'), '--ios-form-safe-top', '--safe-t');
for (const [edge, variable] of [['left', '--safe-l'], ['right', '--safe-r']] as const) {
  transfer(ios('.m-form-layer'), `padding-${edge}`, '0', ios('.m-form-panel'), `padding-${edge}`, variable);
}
transfer(ios('.m-form-foot'), 'padding-bottom', 'var(--sp-2)', ios('.m-form-layer'), '--ios-form-safe-bottom', '--safe-b');
transfer(ios('.m-form-foot'), 'padding-bottom', '0', ios('.m-form-layer'), '--ios-form-safe-bottom', '--safe-b');
transfer(ios('.m-form-panel[data-ios-reserved-short] .m-form-foot'), 'padding-bottom', '0', ios('.m-form-layer'), '--ios-form-safe-bottom', '--safe-b');
// In a UIKit card the last scrolling part clears the strip UIKit reports for the card itself.
const cardSheet = ':root[data-ios-card] :is(.m-select-panel, .mn-sheet, .mr-sheet, .mc-sheet, .h-sheet, .m-form-panel)';
transfer(selectorKey(cardSheet), 'padding-bottom', '0',
  selectorKey(`${cardSheet} > :is(:last-child, :has(+ .m-form-foot:last-child)):not(.m-form-foot)`), 'padding-bottom', '--ios-card-bottom');

// The inset Rules shelf is a card within .m-page, not an edge-to-edge strip.
const insetRulesShelf = '.mr-screen .mr-top';
for (const [edge, variable] of [['left', '--safe-l'], ['right', '--safe-r']] as const) {
  transfer(insetRulesShelf, `margin-${edge}`, '0', '.m-page', `padding-${edge}`, variable);
  transfer(insetRulesShelf, `padding-${edge}`, 'var(--sp-2)', '.m-page', `padding-${edge}`, variable);
}

const assertNarrowConsumption = (decl: Decl, value: string, family: Family, edge: Edge, variable: string) => {
  const prop = `${family}-${edge}`;
  for (const sel of decl.sels) {
    const known = TRANSFERS.find(([s, p, v]) => s === sel && p === prop && v === value);
    if (readsVar(value, variable)) {
      expect(sel.includes('[data-mobile-os="ios"]') || REGISTRY.some(([s, e, f, v]) =>
        s === sel && e === edge && f === family && v === variable),
      `未登记的较窄消费点：${sel} ${prop}`).toBe(true);
      continue;
    }
    expect(known, `未裁定的较窄覆盖：${sel} ${prop}: ${value}`).toBeDefined();
    if (!known) throw new Error('Missing safe-area ownership transfer');
    if (sel === ios('.m-form-foot') && value === '0') {
      expect(decl.conds, 'footer 的零 inset 只属于 ios-form 短高容器，不能扩成常规档').toEqual(['@container ios-form (max-height: 15em)']);
    }
    const [, , , owner, ownerProp, ownerVariable] = known;
    const r = resolve({ sel: owner, prop: ownerProp, ctx: 'mobile', where: ALL,
      env: { dir: owner.includes('[dir="rtl"]') ? 'rtl' : 'ltr' } });
    expect(r.winner && readsVar(r.winner.value, ownerVariable),
      `${sel} 把 ${prop} 转给 ${owner}，但接收方没有消费 ${ownerVariable}:\n${explain(r)}`).toBe(true);
    for (const c of r.narrower) {
      for (const receivingSel of c.decl.sels) {
        const provedTransfer = TRANSFERS.some(([s, p, v]) => s === receivingSel && p === ownerProp && v === c.value);
        expect(readsVar(c.value, ownerVariable) || provedTransfer,
          `接收安全区的 owner 又被未裁定覆盖：${receivingSel} ${ownerProp}: ${c.value}`).toBe(true);
      }
    }
  }
};

// ════════════════════════════════════════════════════════════════════════════

describe('⓪ 进包顺序与同族属性解析', () => {
  it('进包顺序解出来了，且外壳 CSS 排在各屏 CSS **之后**（缺陷②的成因，钉住它）', () => {
    expect(CSS_ORDER).toContain('src/mobile/mobile.css');
    expect(CSS_ORDER).toContain('src/mobile/nodes/nodes.css');
    const shell = CSS_ORDER.indexOf('src/mobile/mobile.css');
    for (const screen of [
      'src/mobile/nodes/nodes.css',
      'src/mobile/home/home.css',
      'src/mobile/connections/connections.css',
      'src/mobile/screens/rules/rules-screen.css',
    ]) {
      expect(
        CSS_ORDER.indexOf(screen),
        `${screen} 排到了 mobile.css 之后 —— 进包顺序变了，本文件"外壳先于屏"的胜负判断要重推`,
      ).toBeLessThan(shell);
    }
  });

  it('同族属性认得出来（简写与逻辑属性都折到同一条边）', () => {
    // 旧的 `edgeValueOf` 只认 `padding` / `padding-<edge>` 两形态：补一句 `padding-inline-start`
    // 就能把左边距改掉而本门全绿。搬到共享解析器之后这一族整个进模型。
    // `shorthandComponent` 自己那组 1/2/3/4 值 + calc + 双向错位单测搬去了 `css-cascade.test.ts` ⑧。
    const probe = (prop: string, value: string) =>
      expandDecl({
        file: '<probe>',
        line: 0,
        order: 0,
        sels: ['.x'],
        rawSels: ['.x'],
        prop,
        value,
        important: false,
        conds: [],
        registered: false,
      });
    expect(probe('padding', '1px 2px 3px 4px').get('padding-left')).toBe('4px');
    expect(probe('padding-inline-start', '9px').get('padding-left')).toBe('9px');
    expect(probe('margin-inline', '5px 6px').get('margin-right')).toBe('6px');
    expect(shorthandComponent('1px 2px 3px 4px', 'left')).toBe('4px');
  });
});

describe('① 正向：登记的每个贴边容器，胜出声明里确实读到了那个变量', () => {
  it.each(REGISTRY.flatMap((e) => (['ltr', 'rtl'] as const).map((dir) => [`${e[0]} ${e[2]}-${e[1]} ← ${e[3]} (${dir})`, e, dir] as const)))(
    '%s',
    (_name, [selector, edge, family, variable], dir) => {
      const r = edgeResolution(selector, family, edge, dir);
      // 正面断言之一：这条边**有**声明。全没有 ⇒ 被整条删掉了。
      expect(
        r.chain.length,
        `${selector} 的 ${family}-${edge} 一条声明都没有 —— 该贴边容器不再消费 ${variable}，` +
          `真机上这条边会压在系统栏/手势条底下（2026-09-05 缺陷①的原样复发）\n${explain(r)}`,
      ).toBeGreaterThan(0);
      // 正面断言之二：**胜出的那一条**读到了变量（不是"文件里出现过"）。
      const win = r.winner;
      expect(
        win !== null && readsVar(win.value, variable),
        `${selector} 的 ${family}-${edge} 胜出声明里读不到 ${variable}：\n${explain(r)}`,
      ).toBe(true);
      // 条件块里的覆写也不许把变量丢掉（某个断点下悄悄失效）。
      for (const c of r.chain.filter((x) => x.decl.conds.length > 0)) {
        expect(
          readsVar(c.value, variable),
          `${selector} 在条件块（${c.decl.file}:${c.decl.line}）里把 ${family}-${edge} 覆写成 ` +
            `\`${c.value}\`，丢掉了 ${variable} —— 某些断点/媒体条件下安全区会静默失效\n${explain(r)}`,
        ).toBe(true);
      }
      // Every Android refinement needs a registered consumer, or the exact
      // explicit ownership transfer above. An unknown override still fails.
      for (const c of r.narrower) assertNarrowConsumption(c.decl, c.value, family, edge, variable);
    },
  );

  it('keeps the Android modal fallback out of a measured sheet and only spends the rail-side inset', () => {
    const fallback = DECLS.find(d => d.sels.includes(androidUnmeasuredScreenModal) && d.prop === 'padding-inline');
    expect(fallback?.value).toBe('0');
    for (const side of ['left', 'right'] as const) {
      const owner = DECLS.filter(d => d.sels.includes(measuredScreenViewport(side)) && /^--safe-[lr]$/.test(d.prop));
      expect(owner.map(({ prop, value }) => [prop, value])).toEqual([[
        side === 'left' ? '--safe-l' : '--safe-r', '0px',
      ]]);
    }
  });

  it('pins exact Android rail consumers and the Rules shelf transfer', () => {
    const rail = DECLS.find(d => d.sels.includes(androidActionRail) && d.prop === 'padding-bottom');
    const shelf = DECLS.find(d => d.sels.includes(insetRulesShelf) && d.prop === 'padding' &&
      edgeValueOf(d, 'padding', 'left') === 'var(--sp-2)');
    if (!rail || !shelf) throw new Error('Missing production safe-area rule');
    expect(() => assertNarrowConsumption(rail, rail.value, 'padding', 'bottom', '--safe-b')).not.toThrow();
    expect(() => assertNarrowConsumption(rail, rail.value.replace('--safe-b', '--safe-t'), 'padding', 'bottom', '--safe-b')).toThrow();
    expect(() => assertNarrowConsumption({ ...rail, sels: ['.m-dock > .m-nav'] }, rail.value, 'padding', 'bottom', '--safe-b')).toThrow();
    expect(() => assertNarrowConsumption(shelf, 'var(--sp-2)', 'padding', 'left', '--safe-l')).not.toThrow();
    expect(() => assertNarrowConsumption({ ...shelf, sels: ['.mr-top'] }, 'var(--sp-2)', 'padding', 'left', '--safe-l')).toThrow();
    expect(resolve({ sel: insetRulesShelf, prop: 'position', ctx: 'mobile', where: ALL }).winner?.value).toBe('relative');
  });

  it('follows the winning page aliases without accepting a missing or opposite inset', () => {
    for (const [side, inset, opposite] of [
      ['left', '--safe-l', '--safe-r'],
      ['right', '--safe-r', '--safe-l'],
    ]) {
      const alias = `--m-page-${side}`;
      const resolution = resolve({ sel: '.m-page', prop: alias, ctx: 'mobile', where: ALL });
      const value = `calc(-1 * var(${alias}))`;
      expect(variablesRead(value).has(inset)).toBe(true);
      expect(variablesRead(value).has(opposite)).toBe(false);
      for (const entry of [...resolution.chain, ...resolution.narrower]) {
        const refs = variableReferences(entry.value);
        expect(refs).toContain(inset);
        expect(refs).not.toContain(opposite);
      }
      expect(variablesRead(value, new Map([[alias, '12px']])).has(inset)).toBe(false);
      expect(variablesRead(value, new Map([[alias, `var(${opposite})`]])).has(inset)).toBe(false);
    }
  });

  it('较窄覆盖不能扩成 Android、未知 iOS 分支或把短高 footer 的零 inset 扩成常规档', () => {
    const original = DECLS.find((d) => d.sels.includes(ios('.m-form-foot')) && d.conds.length > 0 && d.prop === 'padding-bottom');
    expect(original).toBeDefined();
    if (!original) throw new Error('Missing real short-height footer override');
    for (const sels of [['.m-form-foot'], [ios('.m-form-foot[data-unreviewed]')]]) {
      expect(() => assertNarrowConsumption({ ...original, sels }, '0', 'padding', 'bottom', '--safe-b')).toThrow();
    }
    expect(() => assertNarrowConsumption({ ...original, conds: [] }, '0', 'padding', 'bottom', '--safe-b')).toThrow();
  });
});

describe('② 反向僵尸自检：树上每一处安全区消费点都必须在登记表里', () => {
  /** 全树消费点 =（选择器, 族, 边, 变量名），从**分量**读出来，不是从整条声明。 */
  const CONSUMERS = (() => {
    const out = new Map<string, { sel: string; family: Family; edge: Edge; variable: string; file: string }>();
    for (const d of DECLS) {
      if (!d.value.includes('var(')) continue;
      for (const family of ['padding', 'margin'] as const) {
        for (const edge of EDGES) {
          const v = edgeValueOf(d, family, edge);
          if (v === null) continue;
          for (const variable of variablesRead(v)) {
            if (!/^--safe-[trbl]$/.test(variable)) continue;
            for (const sel of d.sels) {
              out.set(`${key(sel, edge, family)}|${variable}`, {
                sel,
                family,
                edge,
                variable,
                file: d.file,
              });
            }
          }
        }
      }
    }
    return [...out.values()];
  })();

  it('每个消费点都登记在案（新增贴边容器忘了登记 ⇒ 表在腐烂 ⇒ 当场红）', () => {
    const registered = new Set(REGISTRY.map(([s, e, f, v]) => `${key(s, e, f)}|${v}`));
    const orphans = CONSUMERS.filter((c) => !registered.has(`${key(c.sel, c.edge, c.family)}|${c.variable}`)).map(
      (c) => `${c.sel} ${c.family}-${c.edge} ← ${c.variable} (${c.file})`,
    );
    expect(
      orphans,
      `这些安全区消费点不在登记表里：\n${orphans.join('\n')}\n` +
        '要么补进 REGISTRY（新的贴边容器），要么它读错了变量（左右对调之类）',
    ).toEqual([]);
  });
});
