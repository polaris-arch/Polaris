/**
 * 「本机其它隧道」报告块的**四态分支门**。
 *
 * # 守什么（本批最重要的一条）
 *
 * 后端刻意只在 `probed` 那一支带 `conflicts` 键，其余三支缺键 —— 因为带一个空数组的话，渲染端
 * 最自然的 `(conflicts ?? []).length === 0` 会把「没探成」读成一句自信的「无冲突」。而
 * **macOS / Windows 根本没有探测实现**（只有 Linux 有），2026-09-08 报障那台正是 macOS：
 * 用户会看着一句「无冲突」把真病因排除掉。
 *
 * 于是本门逐态断言，两个方向都说话：
 *  - **否定**：`notProbed` / `unsupported` / `probeFailed` / `probed+有冲突` 四态里，界面文本
 *    **不含任何等价于「无冲突」的说法**（针眼见 `NO_CONFLICT_NEEDLES`）；
 *  - **正面**：同样四态里，各自那句「为什么没看成 / 看到了什么」必须真的出现 —— 只写否定断言的门
 *    会被「整个块根本没渲染」骗成绿的，也会被「四态塌成一句空话」骗成绿的；
 *  - **正向对照**：`probed` 且 `conflicts` 为空时，针眼**必须**出现。它证明针眼是活的：
 *    哪天文案改得不再含这几个词，这一条会先红，而不是让上面那批否定断言静默失去牙齿。
 *
 * # 为什么读真 locale 而不是桩 `t`
 *
 * 判据是「**界面文本**里没有等价于无冲突的说法」，不是「没用到某个 key」。桩 `t` 只能证明后者：
 * 把 `tunnelConflictUnsupported` 的译文改成「本平台无冲突」，桩 `t` 那版照样全绿。
 * 故 `t` 直接查 `locales/*.json`，中英两份都查（针眼分别是中文与英文）。
 *
 * # 变异对照（判据 6）
 *
 * 把组件里的 `status` 分支换成 `(report.conflicts ?? []).length === 0 ? 无冲突 : 列表`：
 * `unsupported` / `notProbed` 会落进「无冲突」⇒ 否定断言转红；
 * 换成 `report.conflicts?.length === 0 ? … : 列表`（不带 `??`）：三态落进「列表」分支 ⇒
 * 各自那句解释消失 ⇒ 正面断言转红。两种写法都红，正是这门要的。
 */
// Register the oracle's actual-close/join hook while Vitest collects this file.
import { cssChain, measure } from '@/styles/css-oracle.test-support';
import { describe, it, expect, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { renderToStaticMarkup } from 'react-dom/server';

import type { TunnelConflictReport } from '@/contracts/tunnel-conflict-report';

type Dict = Record<string, unknown>;

const locale = (name: string): Dict =>
  JSON.parse(
    readFileSync(fileURLToPath(new URL(`../../../i18n/locales/${name}.json`, import.meta.url)), 'utf8'),
  ) as Dict;

// 五份 locale 全上。此前只跑中英两份 —— 而「不预言谁赢」那条取舍的守卫（下面的禁词表）
// 只覆盖 40% 的译文时，它守住的是一个比它声称的小得多的面。
const LANGS = ['zh-CN', 'zh-TW', 'en-US', 'ru', 'fa'] as const;

// 从 `LANGS` 派生，不另写一份名单：两处分家时，少的那一份会让 `translate` 抛「缺键」，
// 而那条错误信息说的是 locale 缺键 —— 与真正的 i18n 缺口长得一模一样，排查会走错方向
// （2026-09-13 踩过：扩 LANGS 后 36 条红在「zh-TW 缺键」上，五份 locale 其实一个键都不缺）。
const DICTS: Record<string, Dict> = Object.fromEntries(LANGS.map((l) => [l, locale(l)]));

/** 当前语种（`vi.mock` 工厂被提升，只能经 `vi.hoisted` 共享）。 */
const h = vi.hoisted(() => ({ lang: 'zh-CN' }));

vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) => translate(h.lang, key, vars),
    i18n: { language: h.lang },
  }),
}));

/** 点分寻址 + `{{x}}` 插值。取不到就抛 —— 缺键静默回落成 key 会让下面的否定断言全部空转变绿。 */
function translate(lang: string, key: string, vars?: Record<string, unknown>): string {
  let node: unknown = DICTS[lang];
  for (const seg of key.split('.')) {
    node = (node as Dict | undefined)?.[seg];
  }
  if (typeof node !== 'string') throw new Error(`[tunnel-conflict] ${lang} 缺键 ${key}`);
  return node.replace(/\{\{(\w+)\}\}/g, (_, name: string) => String(vars?.[name] ?? ''));
}

const { TunnelConflictBlock } = await import('./TunnelConflictBlock');

/**
 * 「无冲突」的针眼 —— 中英各一。它们**逐字出现在** `tunnelConflictNone` 那句译文里，
 * 由本文件末尾的正向对照钉住；其余任何一态出现它们即是本门要抓的那种谎。
 */
const NO_CONFLICT_NEEDLES: Record<(typeof LANGS)[number], string> = {
  'zh-CN': '无冲突',
  'zh-TW': '無衝突',
  'en-US': 'no conflict',
  ru: 'пересечений',
  fa: 'هم‌پوشانی ندارد',
};

/// 「不预言谁赢」那条取舍的禁词表，**按语言给**。
///
/// 波斯语没有词表：我写不出可靠的禁词，而照记忆编几个词会让这道门看起来覆盖了五份、
/// 实际在那一份上恒真 —— 假绿比没有门更坏。故 `fa` 显式留空，并由下面一条断言
/// **把这个缺席本身钉出来**（跳过名单恰好是 `['fa']`），缺席不许静默。
///
/// 俄语那几个词未经母语者复核，如实登记；它们的作用是"改文案时先绊一下"，
/// 不是"证明译文没预言结果"。
const WINNER_WORDS: Record<(typeof LANGS)[number], readonly string[]> = {
  'zh-CN': ['会赢', '会输', '胜出', '优先', '更具体'],
  'zh-TW': ['會贏', '會輸', '勝出', '優先', '更具體'],
  'en-US': ['wins', 'will win', 'takes precedence', 'overrides', 'more specific'],
  ru: ['победит', 'выигрывает', 'приоритет', 'более специфич'],
  fa: [],
};

const render = (report: TunnelConflictReport | null, lang: string): string => {
  h.lang = lang;
  return renderToStaticMarkup(<TunnelConflictBlock report={report} />);
};


const NOT_PROBED: TunnelConflictReport = { status: 'notProbed' };
const UNSUPPORTED: TunnelConflictReport = { status: 'unsupported', platform: 'darwin' };
const PROBE_FAILED: TunnelConflictReport = { status: 'probeFailed', error: 'ip: command not found\ncheck installation' };
const PROBED_CLEAN: TunnelConflictReport = {
  status: 'probed',
  foreignTunnels: [{ interface: 'utun4', prefix: '198.18.0.0/16' }],
  suppressedRoutes: 0,
  foreignDefaultRoutes: [],
  conflicts: [],
  criteria: { fakeipRanges: [], meshCidrs: [], tunAddresses: [] },
};
/**
 * **任何一台有 utun 的 mac 的常态**（2026-09-12 p101 实测形态）：外来隧道宣告的 36 条全是
 * link-local 与组播，后端把它们收在展示面之外 ⇒ `foreignTunnels` 为空、`suppressedRoutes` = 36。
 * 这一支的界面文本必须仍然有信息量，不能退成一句「另有 0 条」。
 */
const PROBED_QUIET: TunnelConflictReport = {
  status: 'probed',
  foreignTunnels: [],
  suppressedRoutes: 36,
  foreignDefaultRoutes: [],
  conflicts: [],
  criteria: { fakeipRanges: ['198.18.0.0/15'], meshCidrs: [], tunAddresses: ['172.19.0.1/30'] },
};
const PROBED_CONFLICT: TunnelConflictReport = {
  status: 'probed',
  foreignTunnels: [{ interface: 'utun4', prefix: '32.0.0.0/24' }],
  suppressedRoutes: 36,
  foreignDefaultRoutes: [],
  conflicts: [{ interface: 'utun4', prefix: '32.0.0.0/24', kind: 'meshOverlap' }],
  criteria: { fakeipRanges: [], meshCidrs: ['32.0.0.0/24'], tunAddresses: [] },
};

describe('判据 3 —— 未探测 ≠ 无冲突（逐态断言，中英双语）', () => {
  for (const lang of LANGS) {
    const needle = NO_CONFLICT_NEEDLES[lang];

    it(`[${lang}] 正向对照：探过了且真的没冲突时，针眼「${needle}」确实出现（否定断言有牙）`, () => {
      expect(render(PROBED_CLEAN, lang)).toContain(needle);
    });

    it(`[${lang}] notProbed：说清「本次没探」，且不含「${needle}」`, () => {
      const markup = render(NOT_PROBED, lang);
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictNotProbed'));
      expect(markup).not.toContain(needle);
    });

    it(`[${lang}] unsupported：点名平台 + 判定未进行，且不含「${needle}」`, () => {
      const markup = render(UNSUPPORTED, lang);
      // 平台名换成用户认得的产品名（darwin → macOS），不把 Node 约定名直接摆给用户。
      expect(markup).toContain(
        translate(lang, 'settings.tun.tunnelConflictUnsupported', { platform: 'macOS' }),
      );
      expect(markup).toContain('macOS');
      expect(markup).not.toContain(needle);
    });

    it(`[${lang}] probeFailed：说清失败 + 带后端诊断串，且不含「${needle}」`, () => {
      const markup = render(PROBE_FAILED, lang);
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictFailed'));
      expect(markup).toContain('<pre class="diagnostic-detail" dir="auto">ip: command not found\ncheck installation</pre>');
      expect(markup).not.toContain(needle);
    });

    it(`[${lang}] probed 且有冲突：逐条列出，且不含「${needle}」`, () => {
      const markup = render(PROBED_CONFLICT, lang);
      expect(markup).toContain('utun4');
      expect(markup).toContain('32.0.0.0/24');
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictKindMesh'));
      expect(markup).not.toContain(needle);
    });

    it(`[${lang}] 报告还没拿到（null）：显示读不到，且不含「${needle}」`, () => {
      const markup = render(null, lang);
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictUnavailable'));
      expect(markup).not.toContain(needle);
    });
  }
});

describe('守卫自检：四态真的走的是四条不同的分支', () => {
  it('macOS keeps unavailable, unprobed, unsupported, failed and conflicting results visible without opening help', async () => {
    const css = (await cssChain('desktop')).map(item => item.css);
    const reports = [null, NOT_PROBED, UNSUPPORTED, PROBE_FAILED, PROBED_CONFLICT];
    const status = '[data-tun-status] .set-block > :is(.card-sub, .plat-warn, .cidr-eff-list)';
    const help = '[data-tun-status] .info-i[role="img"][tabindex="0"][aria-label][data-tip]';
    const actual = await measure({ css,
      html: reports.map((report, i) => `<section data-tun-status="${i}">${render(report, 'zh-CN')}</section>`).join(''),
      rootAttrs: { 'data-os': 'mac' },
    }, [
      { select: status, props: ['display', 'visibility'], many: 'all' },
      { select: help, props: ['display', 'visibility'], many: 'all' },
    ]);
    // Four distinct unavailable/error states plus the conflict warning and its concrete range list.
    expect(actual.count(status)).toBe(6);
    expect(actual.getAll(status, 'display').every(display => display !== 'none')).toBe(true);
    expect(actual.getAll(status, 'visibility')).toEqual(Array(6).fill('visible'));
    expect(actual.rectAll(status).every(rect => rect.height > 0)).toBe(true);
    expect(actual.count(help)).toBe(reports.length);
    expect(actual.rectAll(help).every(rect => rect.height > 0)).toBe(true);
  }, 30_000);

  it('四态两两渲染结果互不相同（塌成一句空话时本条转红）', () => {
    const bodies = [
      NOT_PROBED,
      UNSUPPORTED,
      PROBE_FAILED,
      PROBED_CLEAN,
      PROBED_QUIET,
      PROBED_CONFLICT,
    ].map((r) => render(r, 'zh-CN'));
    expect(new Set(bodies).size).toBe(bodies.length);
  });

  it('针眼确实住在 `tunnelConflictNone` 那句译文里（针眼失效先红在这里）', () => {
    for (const lang of LANGS) {
      expect(translate(lang, 'settings.tun.tunnelConflictNone', { count: 1 })).toContain(
        NO_CONFLICT_NEEDLES[lang],
      );
    }
  });

  it('其余四句译文里一个针眼都没有（文案层面的同一条不变量，与渲染无关）', () => {
    for (const lang of LANGS) {
      for (const key of [
        'settings.tun.tunnelConflictHint',
        'settings.tun.tunnelConflictNotProbed',
        'settings.tun.tunnelConflictUnsupported',
        'settings.tun.tunnelConflictFailed',
        'settings.tun.tunnelConflictFound',
      ]) {
        expect(translate(lang, key, { platform: 'macOS', count: 1 })).not.toContain(
          NO_CONFLICT_NEEDLES[lang],
        );
      }
    }
  });
});

/**
 * 展示面：link-local / 组播由**后端**收掉（`runtime::proxy::tunnel_conflict` 的 `announced_routes`），
 * 渲染端一条过滤都不写 —— 它只负责把「收掉了多少」如实说出来。
 *
 * 这三条对应任务判据 1/2/3 的渲染侧一半（后端侧一半在 Rust 的
 * `field_capture_of_pure_noise_shows_nothing_yet_still_proves_it_probed` 等三条上）。
 */
describe('判据 1/2 —— 噪声收掉之后，这一支仍然有信息量', () => {
  for (const lang of LANGS) {
    it(`[${lang}] 判据 1：36 条全是噪声 ⇒ 一条都不列，但说的是「探过了、没有业务网段宣告」`, () => {
      const markup = render(PROBED_QUIET, lang);
      expect(markup).toContain(
        translate(lang, 'settings.tun.tunnelConflictNoBusinessRanges', { count: 36 }),
      );
      // 「探测真的跑过」必须仍然看得见：被收掉的条数是唯一还在变的那个数。
      expect(markup).toContain('36');
      // 仍然是一句断言，不是空白。
      expect(markup).toContain(NO_CONFLICT_NEEDLES[lang]);
      // 而且不许退回成「另有 0 条隧道路由」那句 —— 那句话与「压根没探」在界面上同形。
      expect(markup).not.toContain(
        translate(lang, 'settings.tun.tunnelConflictNone', { count: 0 }),
      );
    });

    it(`[${lang}] 判据 2 正向对照：同一支里有一条业务网段时，条数照旧说出来`, () => {
      const markup = render(PROBED_CLEAN, lang);
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictNone', { count: 1 }));
      expect(markup).not.toContain(
        translate(lang, 'settings.tun.tunnelConflictNoBusinessRanges', { count: 0 }),
      );
    });
  }

  it('判据 3：渲染端自己不过滤 —— 后端留下的 tailnet ULA 不会在这一层消失', () => {
    const ula: TunnelConflictReport = {
      status: 'probed',
      foreignTunnels: [{ interface: 'utun4', prefix: 'fd7a:115c:a1e0::/48' }],
      suppressedRoutes: 36,
      foreignDefaultRoutes: [],
      conflicts: [],
      criteria: { fakeipRanges: [], meshCidrs: [], tunAddresses: [] },
    };
    expect(render(ula, 'zh-CN')).toContain(
      translate('zh-CN', 'settings.tun.tunnelConflictNone', { count: 1 }),
    );
  });
});

/**
 * 🔴 **第四类：外来隧道抢默认路由** —— 形态取自 2026-09-13 w207 真机抓取
 * （Windows 内置 L2TP 连上之后，承载接口 `PolarisProbeL2TP` 宣告 `0.0.0.0/0` metric 1）。
 *
 * 这一类是本轮加的，而它要修的正是「界面上几乎看不见」：过完噪声过滤，同一接口在
 * `foreignTunnels` 里只剩一条 `10.55.0.10/32`，用户读到的是「某个隧道宣告了一个 /32」。
 */
const PROBED_DEFAULT_ROUTE: TunnelConflictReport = {
  status: 'probed',
  foreignTunnels: [{ interface: 'PolarisProbeL2TP', prefix: '10.55.0.10/32' }],
  suppressedRoutes: 4,
  foreignDefaultRoutes: [{ interface: 'PolarisProbeL2TP', prefix: '0.0.0.0/0' }],
  conflicts: [
    { interface: 'PolarisProbeL2TP', prefix: '0.0.0.0/0', kind: 'defaultRouteContended' },
  ],
  criteria: { fakeipRanges: [], meshCidrs: [], tunAddresses: ['172.19.0.1/30'] },
};

describe('判据 4 —— 抢默认路由的全隧道在界面上说得出「它要了全部流量」', () => {
  for (const lang of LANGS) {
    it(`[${lang}] 逐条点名接口 + 默认路由前缀 + 这一类的措辞`, () => {
      const markup = render(PROBED_DEFAULT_ROUTE, lang);
      expect(markup).toContain('PolarisProbeL2TP');
      expect(markup).toContain('0.0.0.0/0');
      expect(markup).toContain(translate(lang, 'settings.tun.tunnelConflictKindDefaultRoute'));
      // 它是**冲突**那一支，不许落进「无冲突」的措辞里。
      expect(markup).not.toContain(NO_CONFLICT_NEEDLES[lang]);
    });

    it(`[${lang}] 措辞只陈述「两个声索人同时在场」，不预言谁赢`, () => {
      // 谁赢取决于平台的路由实现（Linux 上 sing-box 走 policy routing，根本不在 main 表上
      // 竞争；Windows / macOS 才是前缀竞争），而且随内核版本漂。写死一个会漂的结论比不给
      // 结论更坏 —— 用户会据此排除掉真正的病因。本条是那条取舍的绊线。
      const copy = translate(lang, 'settings.tun.tunnelConflictKindDefaultRoute');
      for (const forbidden of WINNER_WORDS[lang]) {
        expect(copy.toLowerCase()).not.toContain(forbidden.toLowerCase());
      }
    });

    it(`[${lang}] 第四类与前三类的措辞互不相同（没塌成同一句）`, () => {
      const labels = [
        'settings.tun.tunnelConflictKindFakeIp',
        'settings.tun.tunnelConflictKindMesh',
        'settings.tun.tunnelConflictKindTun',
        'settings.tun.tunnelConflictKindDefaultRoute',
      ].map((key) => translate(lang, key));
      expect(new Set(labels).size).toBe(labels.length);
      // 正向对照：四条译文都真的存在（缺键时 i18next 回退成 key 本身，上面那条仍会过）。
      for (const label of labels) {
        expect(label.startsWith('settings.tun.')).toBe(false);
      }
    });
  }
});

  it('禁词表的缺席面本身是被钉住的（缺席不许静默）', () => {
    const uncovered = LANGS.filter((l) => WINNER_WORDS[l].length === 0);
    expect(uncovered).toEqual(['fa']);
    // 正向对照：有词表的那几份，词表真的非空且真的被用上了（否则上面那批断言恒真）。
    for (const lang of LANGS.filter((l) => WINNER_WORDS[l].length > 0)) {
      expect(WINNER_WORDS[lang].length).toBeGreaterThan(0);
      const copy = translate(lang, 'settings.tun.tunnelConflictKindDefaultRoute');
      expect(copy.length).toBeGreaterThan(0);
    }
  });
