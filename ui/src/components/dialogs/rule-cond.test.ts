/**
 * 条件草稿的门 —— 类型切换清空、勾选/文本单一真值、进程池投影、测试匹配组合。
 *
 * 最要紧的是**第一组**：切类型必须清空。它不是「顺手清一下更干净」，是 `(类型, 值)` 的原子性
 * （每个类型自带解析 + 变换 + 分区，见 `setCondTypeAt` 头注）。这条一旦被谁改成「同族保留」，
 * 症状是**静默的**：规则照存不误，只是从此匹配面变了（`域名 → 域名后缀` 多命中全部子域名、
 * `→ 域名正则` 里的 `.` 变通配）。没有门就没有任何东西会说话。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import {
  computeTestMatch,
  matchConditionValues,
  parseConditionValues,
  formatConditionValues,
  invalidCondValues,
  matchRuleValueOptions,
  offPoolSelectedOptions,
  processPoolOptions,
  selectedValueSet,
  setCondTypeAt,
  sortRuleValueOptions,
  toggleCondValueAt,
  type Cond,
  type RuleValueOption,
} from './rule-cond';
import { RULE_TYPE_IDS } from '@/domain/rules';

/**
 * RuleDialog 源码（去注释）—— 接线门共用。注释里逐字引用了这些标识符，不去掉就是拿注释当证据。
 *
 * 提交校验（validateRule/invalidCondValues）、池排序快照（sortRuleValueOptions 等）、勾选区/手填折叠
 * （off-pool chip / `<Fold>`）已随 5C 拆分分别外提到 rule-submit.ts / use-rule-pools.ts /
 * RuleCondRow.tsx——取材面须跟着落点走（同本仓既有先例：nodes-render-budget.test.tsx 的 WINDOW）。
 */
const dialogSrc = [
  './RuleDialog.tsx',
  './rule-submit.ts',
  './use-rule-pools.ts',
  './RuleCondRow.tsx',
]
  .map((rel) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8'))
  .join('\n')
  .replace(/\/\*[\s\S]*?\*\//g, ' ')
  .replace(/(^|[^:])\/\/.*$/gm, '$1');

describe('类型切换：一律清空（脏数据在结构上消掉，不是靠加清空逻辑打补丁）', () => {
  it('自由输入类型：文本清空', () => {
    // 变异靶：`{ t: tp, v: '' }` 改回 `{ ...c, t: tp }` → 本条转红。
    const before: Cond[] = [{ t: 'domain', v: 'example.com, a.b' }];
    expect(setCondTypeAt(before, 0, 'domainSuffix')).toEqual([{ t: 'domainSuffix', v: '' }]);
  });

  it('可枚举类型：勾选态随之归零（勾选态就是值本身派生的）', () => {
    const before: Cond[] = [{ t: 'ruleSet', v: 'res:builtin:geosite-cn, res:geosite-youtube' }];
    const after = setCondTypeAt(before, 0, 'geosite');
    expect(after[0].v).toBe('');
    expect(selectedValueSet(after[0]).size).toBe(0);
  });

  it('`domainRegex` 永不接受任何「带过来的」值（`.` 从字面点变通配的转义陷阱）', () => {
    for (const from of RULE_TYPE_IDS) {
      if (from === 'domainRegex') continue;
      const after = setCondTypeAt([{ t: from, v: 'example.com' }], 0, 'domainRegex');
      expect(after[0].v, `${from} → domainRegex 把值带过来了`).toBe('');
    }
  });

  it('15×15 全组合：只要类型真的变了，值必空', () => {
    // 「同族可携」这类想法只要有人加,必然是按某个子集豁免 —— 全组合断言把每个子集都堵住。
    for (const from of RULE_TYPE_IDS) {
      for (const to of RULE_TYPE_IDS) {
        if (from === to) continue;
        expect(setCondTypeAt([{ t: from, v: 'x' }], 0, to)[0].v, `${from} → ${to} 未清空`).toBe('');
      }
    }
  });

  it('切到**同一个**类型是 no-op（Csel 重选当前项也会触发 onChange，不挡就把已填内容清光）', () => {
    const before: Cond[] = [{ t: 'domain', v: 'example.com' }];
    expect(setCondTypeAt(before, 0, 'domain')).toEqual(before);
  });

  it('只动被切的那一条，兄弟条件不受影响', () => {
    const before: Cond[] = [
      { t: 'domain', v: 'a.com' },
      { t: 'port', v: '443' },
    ];
    expect(setCondTypeAt(before, 1, 'sourcePort')).toEqual([
      { t: 'domain', v: 'a.com' },
      { t: 'sourcePort', v: '' },
    ]);
  });
});

describe('勾选与手填共用同一份值（结构上不可能失同步）', () => {
  it('勾上 = 追加；再点 = 移除', () => {
    let conds: Cond[] = [{ t: 'geosite', v: '' }];
    conds = toggleCondValueAt(conds, 0, 'youtube');
    expect(conds[0].v).toBe('youtube');
    conds = toggleCondValueAt(conds, 0, 'netflix');
    expect(conds[0].v).toBe('youtube, netflix');
    conds = toggleCondValueAt(conds, 0, 'youtube');
    expect(conds[0].v).toBe('netflix');
  });

  it('取消与勾选态同口径（都按小写比）—— 否则会出现「显示为勾上、点一下取消不掉」', () => {
    // Geo 标签沿用不区分大小写的比较。
    const conds = toggleCondValueAt([{ t: 'geosite', v: 'YouTube' }], 0, 'youtube');
    expect(conds[0].v).toBe('');
    expect(selectedValueSet({ t: 'geosite', v: 'YouTube' }).has('youtube')).toBe(true);
  });

  it('手填进去的值同样算勾上（两个入口一份真值）', () => {
    expect(selectedValueSet({ t: 'ruleSet', v: ' res:geosite-x ,\n res:geosite-y ' })).toEqual(
      new Set(['res:geosite-x', 'res:geosite-y'])
    );
  });
});

describe('processPoolOptions —— proc-path 必须剔掉无 path 的进程', () => {
  const PROCS = [
    { name: 'Telegram', path: '/Applications/Telegram.app/Contents/MacOS/Telegram', count: 1 },
    { name: 'kworker/0:1', count: 3 }, // Linux 内核线程：无 exe（本机实测 356 里 272 条如此）
    { name: 'chrome.exe', count: 12 }, // Windows tasklist：恒无路径
  ];

  it('proc-name：值取进程名；存不下去的（名字含路径分隔符的内核线程）不上架', () => {
    expect(processPoolOptions('processName', PROCS).map((o) => o.value)).toEqual([
      'Telegram',
      'chrome.exe',
    ]);
  });

  it('proc-path：无 path 的整条剔掉（回落成进程名会产出过不了校验的值）', () => {
    // 变异靶：把 `p.path` 换成 `p.path ?? p.name` → 本条转红。那正是改前的行为：
    // Windows 上勾一个进程会往 processPath 里填一个纯文件名，保存时才被 Rust 拒。
    expect(processPoolOptions('processPath', PROCS).map((o) => o.value)).toEqual([
      '/Applications/Telegram.app/Contents/MacOS/Telegram',
    ]);
  });

  it('检索语料含 name 与 path 两者（描述符 searchFields）', () => {
    const opts = processPoolOptions('processName', PROCS);
    expect(matchRuleValueOptions(opts, 'Applications').map((o) => o.value)).toEqual(['Telegram']);
    expect(matchRuleValueOptions(opts, 'CHROME').map((o) => o.value)).toEqual(['chrome.exe']);
  });

  it('同名的不同大小写可分别搜索、选中、取消，并保留到条件值', () => {
    const options = processPoolOptions('processName', [
      { name: 'a', count: 1 }, { name: 'A', count: 1 }, { name: 'a', count: 2 },
    ]);
    expect(matchRuleValueOptions(options, 'A').map((o) => o.value)).toEqual(['a', 'A']);
    const draft: Cond = { t: 'processName', v: ' a ' };
    const selected = selectedValueSet(draft);
    expect(selected).toEqual(new Set(['a']));
    expect(sortRuleValueOptions('processName', options, new Set(['A']))[0].value).toBe('A');
    expect(offPoolSelectedOptions(draft, options.slice(1), 'h').map((o) => o.value)).toEqual(['a']);

    const both = toggleCondValueAt([draft], 0, 'A');
    expect(parseConditionValues('processName', both[0].v)).toEqual(['a', 'A']);
    expect(toggleCondValueAt(both, 0, 'a')[0].v).toBe('A');
    expect(toggleCondValueAt(both, 0, 'A')[0].v).toBe('a');
  });
});

describe('提交前逐值校验（此前渲染端零校验，全靠后端 RULE_INVALID 往返）', () => {
  it('合法值一个都不报', () => {
    expect(
      invalidCondValues([
        { t: 'domain', v: 'www.google.com' },
        { t: 'ipCidr', v: '8.8.8.8/32,\n10.0.0.0/8' },
        { t: 'ruleSet', v: 'res:builtin:geosite-cn' },
      ])
    ).toEqual([]);
  });

  it('逐值报，按条件类型带出来（用户要照着改，只说「不合法」没用）', () => {
    // 变异靶：把 invalidCondValues 改成「一条条件里有一个合法值就放行」→ 本条转红。
    // `10.0.0.0/40` 是真实会让 sing-box 启动 FATAL 的形态（掩码 >32）。
    expect(invalidCondValues([{ t: 'ipCidr', v: '8.8.8.8, 10.0.0.0/40, 300.1.1.1' }])).toEqual([
      { type: 'ipCidr', value: '10.0.0.0/40' },
      { type: 'ipCidr', value: '300.1.1.1' },
    ]);
  });

  it('规则集的裸 tag 会被拦下（生成端只认 res: 前缀，其余静默剪枝）', () => {
    // 这是 2026-07-30 真机反馈那条：照旧 placeholder 填的裸 tag 保存「成功」，运行时静默不生效。
    expect(invalidCondValues([{ t: 'ruleSet', v: 'category-ads-all' }])).toEqual([
      { type: 'ruleSet', value: 'category-ads-all' },
    ]);
  });

  it('候选面已被同一个判据过滤过 ⇒ 勾得出来的必然存得下去', () => {
    // 变异靶：把两个 poolOptions 里的 `!validateRuleValue(...)` 去掉 → 本条转红
    //（`kworker/0:1` 含 `/`，过不了 processName 的判据）。
    const opts = processPoolOptions('processName', [
      { name: 'kworker/0:1', count: 3 },
      { name: 'Telegram', count: 1 },
    ]);
    expect(opts.map((o) => o.value)).toEqual(['Telegram']);
    expect(invalidCondValues([{ t: 'processName', v: opts.map((o) => o.value).join(', ') }])).toEqual([]);
  });
});

describe('computeTestMatch —— 轴不匹配算「不适用」，不算未命中', () => {
  it('域名条件 + IP 输入 ⇒ untestable（不是 miss）', () => {
    expect(computeTestMatch([{ t: 'domain', v: 'a.com' }], 'or', '1.2.3.4')).toBe('untestable');
  });

  it('AND with unavailable context remains unknown', () => {
    // No port context: neither a proven hit nor a proven miss.
    const conds: Cond[] = [
      { t: 'domainSuffix', v: 'google.com' },
      { t: 'port', v: '443' },
    ];
    expect(computeTestMatch(conds, 'and', 'www.google.com')).toBe('untestable');
  });

  it('空输入 = empty；无值的条件不参与', () => {
    expect(computeTestMatch([{ t: 'domain', v: 'a.com' }], 'or', '  ')).toBe('empty');
    expect(computeTestMatch([{ t: 'domain', v: '' }], 'or', 'a.com')).toBe('untestable');
  });

  it('逐类型语义来自描述符：suffix 命中子域、keyword 命中子串、regex 用原串', () => {
    expect(computeTestMatch([{ t: 'domainSuffix', v: 'google.com' }], 'or', 'a.b.google.com')).toBe('hit');
    expect(computeTestMatch([{ t: 'domain', v: 'google.com' }], 'or', 'a.google.com')).toBe('miss');
    expect(computeTestMatch([{ t: 'domainKeyword', v: 'goog' }], 'or', 'x.google.com')).toBe('hit');
    expect(computeTestMatch([{ t: 'domainRegex', v: '^stun\\..+' }], 'or', 'stun.l.google.com')).toBe('untestable');
  });

  it('IP masks are numeric; unavailable GeoIP content is unknown', () => {
    expect(computeTestMatch([{ t: 'ipCidr', v: '8.8.0.0/16' }], 'or', '8.8.4.4')).toBe('hit');
    expect(computeTestMatch([{ t: 'ipCidr', v: '10.0.0.0/8' }], 'or', '8.8.4.4')).toBe('miss');
    expect(computeTestMatch([{ t: 'geoip', v: 'cn' }], 'or', '1.2.3.4')).toBe('untestable');
  });
});

// ─────────────────────────────────────────────────────────────────────────────
// 候选区：排序（已选优先，且用快照）+ 池外已选可见 —— 陈先生 2026-07-30 那批
// ─────────────────────────────────────────────────────────────────────────────

/** geo 池形态的候选（有 `group`）。 */
const opt = (value: string, group?: 'builtin' | 'external'): RuleValueOption => ({
  value,
  label: value,
  group,
  search: [value.toLowerCase()],
});

describe('候选排序：已选(快照) > 内置 > 名称，且排序键**是快照不是实时勾选态**', () => {
  const GEO = [
    opt('zeta', 'external'),
    opt('alpha', 'external'),
    opt('mike', 'builtin'),
    opt('beta', 'builtin'),
  ];

  it('三级键逐级生效（已选跨组顶到最前；同为已选/未选时内置在前；再同则名称）', () => {
    // 变异靶：删掉 `selRank` 那一级 → 本条转红（zeta 会掉到最后）。
    expect(sortRuleValueOptions('ruleSet', GEO, new Set(['zeta'])).map((o) => o.value)).toEqual([
      'zeta', // 已选（虽是 external、名称最末）
      'beta',
      'mike', // 内置组内按名称
      'alpha', // 外置组内按名称
    ]);
  });

  it('「内置优先」那一级不得被名称吞掉（变异「只按名称排」即红）', () => {
    expect(sortRuleValueOptions('ruleSet', GEO, new Set()).map((o) => o.value)).toEqual([
      'beta',
      'mike',
      'alpha',
      'zeta',
    ]);
  });

  it('进程池（无 group）自动退化成「已选 > 名称」，不需要按池分叉', () => {
    const procs = [opt('zsh'), opt('Chrome'), opt('ssh')];
    expect(sortRuleValueOptions('processName', procs, new Set(['zsh'])).map((o) => o.value)).toEqual([
      'zsh',
      'Chrome',
      'ssh',
    ]);
  });

  it('比对按小写（候选写作 GeoSite-CN、快照里是小写 ⇒ 仍算已选）', () => {
    const list = [opt('aaa'), opt('GeoSite-CN')];
    expect(sortRuleValueOptions('geosite', list, new Set(['geosite-cn']))[0].value).toBe('GeoSite-CN');
  });

  it('**核心**：排序只认传进来的那个集合 —— 「实时勾选态」与快照不同时，顺序跟快照走', () => {
    // 这是本设计最容易退化的一条。退化后的症状是「勾一个跳一个」（列表在手底下乱动）。
    // 纯函数层面把它钉死：函数只有一个集合参数、自己不读任何实时来源 ⇒ 想退化只能改调用点，
    // 调用点由下面那组接线门守。
    const snapshot = new Set(['alpha']);
    const liveAfterUserClicked = new Set(['alpha', 'zeta']); // 用户又勾了 zeta
    expect(sortRuleValueOptions('ruleSet', GEO, snapshot).map((o) => o.value)).toEqual([
      'alpha',
      'beta',
      'mike',
      'zeta',
    ]);
    // 同一份输入，若拿实时态去排，zeta 会立刻跳到第二位 —— 两个结果必须不同，
    // 否则本用例是在一个「怎么排都一样」的样本上恒绿。
    expect(sortRuleValueOptions('ruleSet', GEO, liveAfterUserClicked).map((o) => o.value)).not.toEqual(
      sortRuleValueOptions('ruleSet', GEO, snapshot).map((o) => o.value)
    );
  });

  it('不原地改输入数组（候选池投影是 useMemo 的缓存值，就地 sort 会污染缓存）', () => {
    const input = [opt('zeta'), opt('alpha')];
    sortRuleValueOptions('ruleSet', input, new Set());
    expect(input.map((o) => o.value)).toEqual(['zeta', 'alpha']);
  });
});

describe('池外已选：「已选但候选池里没有」的值必须在勾选区露面', () => {
  const POOL = [opt('geosite-cn', 'builtin'), opt('GeoSite-YouTube', 'external')];

  it('池内的值不重复列出，池外的值原样保留大小写并打 offPool 标', () => {
    // 变异靶：把 `inPool.has(lv)` 那道过滤去掉 → 池内的值会重复出一份，本条转红。
    const out = offPoolSelectedOptions({ t: 'ruleSet', v: 'geosite-cn, MyOwnTag, res:x' }, POOL, 'hint');
    expect(out.map((o) => o.value)).toEqual(['MyOwnTag', 'res:x']);
    expect(out.every((o) => o.offPool === true)).toBe(true);
    expect(out[0].hint).toBe('hint');
  });

  it('比对按小写（与 selectedValueSet / toggle 同口径，否则会「显示为池外、点一下取消不掉」）', () => {
    expect(offPoolSelectedOptions({ t: 'ruleSet', v: 'geosite-youtube' }, POOL, 'h')).toEqual([]);
  });

  it('同一个值写两遍只出一个 chip（key 冲突 + 视觉重复）', () => {
    expect(offPoolSelectedOptions({ t: 'ruleSet', v: 'tagx, TAGX' }, POOL, 'h').map((o) => o.value)).toEqual(['tagx']);
  });

  it('检索语料带上自己（勾选区的搜索框对它同样生效）', () => {
    const out = offPoolSelectedOptions({ t: 'ruleSet', v: 'MyOwnTag' }, POOL, 'h');
    expect(matchRuleValueOptions(out, 'ownt').map((o) => o.value)).toEqual(['MyOwnTag']);
  });

  it('空值 / 池为空的边界（池空时全部已选值都是池外的 —— 清单加载失败那一态）', () => {
    expect(offPoolSelectedOptions({ t: 'ruleSet', v: '' }, POOL, 'h')).toEqual([]);
    expect(offPoolSelectedOptions({ t: 'ruleSet', v: 'a, b' }, [], 'h').map((o) => o.value)).toEqual(['a', 'b']);
  });
});

/**
 * `useLazyPool` 的「只拉一次」—— 为什么是**源码形态门**而不是逻辑单测：被守的东西是 hook 的
 * effect 接线（去重 guard 读哪面旗、取消腿挂在哪个 effect 上），而本仓 vitest 是
 * `environment:'node'`、无 jsdom / 无 testing-library（`vite.config.ts` 有意为之）⇒ hook 渲染不了。
 * 同 `nodes-speedtest-wiring.test.ts` 的既有先例：判据是「代码真的这么写」，不是文档里这么说
 * （故一律扫去注释后的 `dialogSrc` —— 头注里逐字引用了 `items !== null` 这个旧形态）。
 */
describe('接线：useLazyPool 的「只拉一次」由 in-flight 标记守，不是靠 `items !== null`', () => {
  const body = dialogSrc.match(/function useLazyPool<T>\([\s\S]*?\n\}/)?.[0] ?? '';

  it('① 去重 guard 读 in-flight 标记（变异靶：删掉 `|| inflight.current` → 本条转红）', () => {
    // 被守的缺陷：`items` 只在 settle 时才写 ⇒ 首个响应落地前 `items` 恒 null，
    // 反复切条件类型可并发发起 N 次 listProcesses() / ruleResources.list()。
    const guard = body.match(/if \(!enabled[^)]*\) return;/)?.[0] ?? '';
    expect(guard.length, '没扫到早退 guard —— 门在空集上恒绿').toBeGreaterThan(20);
    expect(guard, '去重只读 items ⇒ in-flight 窗口内可重复拉').toMatch(/inflight\.current/);
  });

});


describe('typed regex draft round trip', () => {
  it.each(['^\\D+$', '^\\W+$', '^\\S+$'])('preserves uppercase escape %s in entity and draft paths', (expression) => {
    const input = expression.includes('W') ? '...' : 'a.com';
    expect(matchConditionValues([{ type: 'domainRegex', values: [expression] }], 'and', input)).toBe('untestable');
    expect(computeTestMatch([{ t: 'domainRegex', v: expression }], 'and', input)).toBe('untestable');
  });
  it('preserves comma syntax in every regex while retaining ordinary CSV', () => {
    const expressions = ['^[a,b]\\.example$', '^a{1,3}\\.example$', '^a\\,b$'];
    const draft = formatConditionValues('domainRegex', expressions);
    expect(parseConditionValues('domainRegex', draft)).toEqual(expressions);
    expect(invalidCondValues([{ t: 'domainRegex', v: draft }])).toEqual([]);
    const refs = ['https://fixture.example/a,res:missing', 'res:available'];
    expect(parseConditionValues('ruleSet', formatConditionValues('ruleSet', refs))).toEqual(refs);
    expect(parseConditionValues('ruleSet', 'res:a, res:b')).toEqual(['res:a', 'res:b']);
    expect(parseConditionValues('domain', 'a.example, B.example\nc.example')).toEqual(['a.example', 'B.example', 'c.example']);
    expect(computeTestMatch([{ t: 'domain', v: 'EXAMPLE.COM' }], 'and', 'example.com')).toBe('hit');
  });
});
