/**
 * 破坏性操作的**确认形态**对拍守卫 —— 钉死「原地二次点击，不弹窗」这条接线事实。
 *
 * 为什么必须是源码结构守卫而不是又一组逻辑单测：`confirm-twice.test.ts` 只能证明那台状态机自己对，
 * 它证明不了**各屏真的在用它**。本仓 vitest 是 `environment:'node'`（无 jsdom / testing-library，
 * 有意为之）⇒ 组件渲染不了，谁哪天在某个屏里写回 `openDialog({ kind: 'confirm' })`，
 * 状态机的单测会全绿而对拍偏差复活。这正是 2026-07-29 真机手验抓到的形态：
 * 同一交互类在本仓有三套实现（timeout / onBlur / 自绘弹窗），用户在不同屏得到不同的肌肉记忆。
 *
 * 判据取自原型 `~/docs/polaris/design/prototype/polaris-prototype.html`：
 *  - `confirmTwice` 定义 L3211-3218（2600ms、复原文案、二次点击前清 timeout）；
 *  - 调用点 :4070 / :4075 / :4095 / :4097 / :4113 / :4114 / :4130 / :4137 / :4140 / :4173 / :4198 /
 *    :4217 / :4234 / :5185 共 14 处破坏性操作。
 *
 * 守的是**形态**不是措辞：断言的都是「哪个文件 import 了哪个模块 / 哪段回调里有没有开弹窗」这类
 * 结构事实，改注释与文案不会误伤，把某处换回弹窗则必然转红。
 */
import { describe, it, expect } from 'vitest';
import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const SRC = fileURLToPath(new URL('..', import.meta.url));

/** 递归收集前端生产源码（排测试文件——测试里的违规样本是字符串字面量，扫它等于自己判自己违规）。 */
function collectSources(dir: string, acc: string[] = []): string[] {
  for (const e of readdirSync(dir)) {
    if (e === 'node_modules' || e === 'dist') continue;
    const full = join(dir, e);
    if (statSync(full).isDirectory()) collectSources(full, acc);
    // 共享谓词（`contracts/test-only-modules.ts` 头注：三道门需要同一个概念，不许各留一份拷贝）。
    // `.test-support.` 同样不进产物，且产品代码不许 import 它们（`i18n-coverage` G0-b 锁着）——
    // 把它们留在产品面上，判据会被别的判据的**锚文本**喂饱（2026-09-06 在 app-wiring ⑩/⑫ 实测过一次假绿）。
    else if (/\.tsx?$/.test(e) && !IS_TEST_ONLY_MODULE.test(e)) acc.push(full);
  }
  return acc;
}

const FILES = collectSources(SRC).map((f) => ({
  rel: relative(SRC, f).split(sep).join('/'),
  src: readFileSync(f, 'utf8'),
}));

function get(rel: string): string {
  const hit = FILES.find((f) => f.rel === rel);
  if (!hit) throw new Error(`取材失败：${rel}`);
  return hit.src;
}

/** 去注释（本仓注释习惯逐字引用被替换掉的旧形态，直接扫原文会被自己的说明文字误伤）。 */
function code(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, ' ').replace(/(^|[^:])\/\/.*$/gm, '$1');
}

describe('T1：全仓只有一份原地二次确认实现（三套写法收敛）', () => {
  const OWNER = 'lib/confirm-twice.ts';

  it('2600ms 这个字面量只许出现在 confirm-twice.ts', () => {
    // 变异对照：把 CLEAR_CONFIRM_MS = 2600 写回 LogsScreen（原状形态）→ 本条转红。
    const offenders = FILES.filter((f) => f.rel !== OWNER && /\b2600\b/.test(code(f.src))).map(
      (f) => f.rel,
    );
    expect(offenders, '又出现了自己写的 2.6s 超时 —— 请消费 CONFIRM_TWICE_MS').toEqual([]);
  });

  it('确认态的 setTimeout 只许由 confirm-twice.ts 起（别处不得自管定时器）', () => {
    // 命中形态：同一表达式里既有 setTimeout 又在改 confirm/confirming 状态。
    const re = /setTimeout\([^)]*[Cc]onfirm/;
    const offenders = FILES.filter((f) => f.rel !== OWNER && re.test(code(f.src))).map((f) => f.rel);
    expect(offenders, '确认复位定时器散落在别处（第三套写法的原状形态）').toEqual([]);
  });

  it('`.confirming` 类的消费点全部来自 useConfirmTwice 的 armed（不得再有本地 useState 确认位）', () => {
    // 原状形态：`const [confirmingAll, setConfirmingAll] = useState(false)`（ConnectionsScreen）、
    // `const [confirmClear, setConfirmClear] = useState(false)`（LogsScreen）。
    // 大小写都收（`confirmX` / `confirmingAll`），`set` 那半单独锚 —— 只锚前半会把
    // `const [confirmed, setSomethingElse]` 这种无关解构也算进来。
    const re = /const\s*\[\s*confirm\w*\s*,\s*set[Cc]onfirm\w*\s*\]\s*=\s*useState/i;
    const offenders = FILES.filter((f) => re.test(code(f.src))).map((f) => f.rel);
    expect(offenders, '又出现了组件私有的确认位 state —— 会再长出一套复位语义').toEqual([]);
  });

});

describe('T2：原型走 confirmTwice 的破坏性操作，本仓一律原地二次点击、不弹窗', () => {
  /** 屏 → 该屏必须消费共用实现，且**整份文件**不得再开 confirm 弹窗。 */
  const WHOLE_FILE_CLEAN = [
    ['components/screens/logs/LogsScreen.tsx', '清空日志（原型 :4130 log-clear）'],
    [
      'components/screens/connections/ConnectionsScreen.tsx',
      '关闭全部 / 关闭筛选命中（原型 :4113 / :4114）',
    ],
    ['components/screens/settings/SettingsAbout.tsx', '完全卸载（原型 :5185 uninstallApp）'],
    ['components/layout/PendingChangesBar.tsx', '重置全部待应用改动（原型 :4070 reset-pending）'],
    [
      'components/screens/resources/ResourcesScreen.tsx',
      '删除资源 / 重置内置资源（原型 :4217 res-del / :4198 geo-reset）',
    ],
    ['components/screens/app-policy/AppPolicyScreen.tsx', '移除自定义应用（原型 :4173 app-remove）'],
    ['components/screens/rules/RulesScreen.tsx', '规则列表行内删除（原型 :4097 rule-del）'],
  ] as const;

  for (const [rel, what] of WHOLE_FILE_CLEAN) {
    it(`${rel} 消费 useConfirmTwice 且零 confirm 弹窗 —— ${what}`, () => {
      const c = code(get(rel));
      expect(c, '没有消费共用实现').toContain("from '@/lib/confirm-twice'");
      expect(c).toMatch(/useConfirmTwice\(\)/);
      // 变异对照：把任一处改回 openDialog({ kind: 'confirm', ... }) → 本条转红。
      expect(c, '破坏性操作又走回弹窗了').not.toContain("kind: 'confirm'");
    });
  }
});
