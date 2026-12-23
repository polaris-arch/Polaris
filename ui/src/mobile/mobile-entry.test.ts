/**
 * `mobile-entry` —— 守住移动端入口的那道门。
 *
 * 落地设计：`~/docs/polaris/design/polaris-mobile-shell-2026-09-04.md`。
 * 相邻的门：`../styles/mobile-token-parity.test.ts` 验的是**入口文件的内容**对不对
 * （token 取值与桌面终值同一份）；本门验的是**入口这条链路**对不对 ——
 * 文档在不在、有没有人装载它、它的 CSS 有没有偷偷绕回桌面层叠链、五个目的地是不是一个不少。
 * 两道门的射程不重叠。
 *
 * ── 判据都带正面断言 ────────────────────────────────────────────────────────
 * 「不许出现 X」这种写法会被「什么都没发生」骗过：入口文件被删、模块图解析器坏掉、正则一个字母敲错，
 * 都会让纯否定式判据一路绿灯。故判据用**正面等式**（集合恰等于，不是"包含"）。
 *
 * ── 为什么目的地表是 checked-in 快照而不是去读设计包 ────────────────────────
 * 真值源是设计交接包 `~/docs/polaris/design/mobile-kit/ui-manifest.json` 的
 * `productScope.primaryDestinations`。那份包**不在仓里**（设计资产留本地，CI 上不存在），
 * 门若去读它，本机绿、CI 上直接读不到文件 —— 一道只在某台机器上成立的门比没有更坏。
 * 故这里放一份快照 `REGISTERED`，与 `mobile-token-parity` 的 `BASELINE` 同一套做法：
 * **设计包改了目的地，就要同时改这里和 `destinations.ts`，两处对不上时本门红。**
 */

import { describe, it, expect } from 'vitest';
import { parseSync, Visitor } from 'vite';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, relative, resolve as resolvePath } from 'node:path';

/** …/ui/ */
const UI_ROOT = fileURLToPath(new URL('../../', import.meta.url));
/** 仓根（`src-tauri` 与 `ui` 的共同父目录）。 */
const REPO_ROOT = resolvePath(UI_ROOT, '..');

const abs = (relToUi: string) => resolvePath(UI_ROOT, relToUi);
const read = (relToUi: string) => readFileSync(abs(relToUi), 'utf8');
/** 相对 ui/ 的 POSIX 风格路径，用于集合比较与人话报错。 */
const rel = (absPath: string) => relative(UI_ROOT, absPath).split('\\').join('/');

/**
 * 剥注释。**这一步不是洁癖**：本目录几乎每个文件的头注里都写着
 * `import './styles/index.css'`、`@import './tokens.css'` 这类反面例子 ——
 * 不剥就会把注释里的反例当成真实 import 抓进模块图，门于是对着自己的文档说明报红。
 *
 * ⚠️ **必须识别字符串**，不能用 `/\/\*[\s\S]*?\*\//g` 那种正则。实测踩过：`vite.config.ts` 里的
 * `ignored: ['**\/src-tauri/**']` 这个 glob 同时含 `*​/` 与 `/​*`，正则版会把它当成块注释起点，
 * 一路吃到文件末尾 —— 本门于是"找不到 `input` 块"，而真正的原因是判据把自己的取材面吃掉了。
 */
function strip(src: string): string {
  let out = '';
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    const next = src[i + 1];
    if (c === '/' && next === '*') {
      const end = src.indexOf('*/', i + 2);
      i = end === -1 ? src.length : end + 2;
    } else if (c === '/' && next === '/') {
      const end = src.indexOf('\n', i);
      i = end === -1 ? src.length : end;
    } else if (c === "'" || c === '"' || c === '`') {
      // 字符串整体原样保留：里面的 `/*` `//` 不是注释。
      let j = i + 1;
      while (j < src.length && src[j] !== c) j += src[j] === '\\' ? 2 : 1;
      out += src.slice(i, Math.min(j + 1, src.length));
      i = j + 1;
    } else {
      out += c;
      i += 1;
    }
  }
  return out;
}

// ── 被守的对象 ───────────────────────────────────────────────────────────────

/** 移动端文档（Vite 独立入口）。 */
const ENTRY_HTML = 'mobile.html';
/** 文档唯一加载的模块。 */
const ENTRY_MODULE = 'src/mobile/MobileMain.tsx';
/**
 * 契约 A1 允许出现在入口链路上的**全部** CSS，一个不多一个不少。
 *
 * 屏级样式各自成文件、各归各屏，并逐个登记在这里。两条理由：
 * 屏是**并行落地**的，让多条线往同一份 CSS 里写会把「谁的样式」变成一次持续的合并冲突；
 * 而外壳的 `mobile.css` 已定稿，屏不许往里塞。
 *
 * 判据形态**不放宽**：仍是集合**恰等**，加一份就要在这里显式记一笔 —— 不许改成
 * 「`src/mobile/` 下的都算」，那会让一份误加的 CSS 自动过关；也正因为是恰等，
 * 某一屏 import 回桌面层叠链时本门才能指出**是哪一份**多出来的，而不只是说「多了一份」。
 */
const ALLOWED_CSS = [
  // Desktop settings and mobile BackupPage render the same credential warning.
  'src/shared/backup-sensitive-warning.css',
  'src/shared/peer-badges.css',
  'src/mobile/connections/connections.css',
  'src/mobile/connections/connections-redesign.css',
  'src/mobile/connections/log-actions.css',
  /* 表单宿主（`mobile/forms/**`）是**应用级**的一层，不属于任何一屏 —— 它由 `MobileApp` 挂在
     外壳之外，节点屏与首页都开得动它。样式另成一份而不是并进 `mobile.css`：外壳那份已定稿，
     且屏不许往里塞（同上一条理由）。2026-09-06 批 2 登记。 */
  'src/mobile/forms/forms.css',
  'src/mobile/mobile.css',
  'src/mobile/redesign.css',
  // Explicit mobile dark redesign, isolated from the shared desktop token baseline.
  'src/mobile/theme.css',
  'src/mobile/home/home.css',
  'src/mobile/nodes/nodes.css',
  'src/mobile/screens/rules/rules-screen.css',
  'src/mobile/screens/rules/rules-redesign.css',
  'src/mobile/settings/settings.css',
  'src/styles/fonts.css',
  'src/styles/app-policy-trigger.css',
  // Paint-only material tokens shared with desktop so the two ends cannot drift (like fonts.css).
  'src/styles/materials.css',
  'src/styles/tokens.resolved.css',
];

/**
 * 五个主目的地的快照。真值源见文件头注。**顺序即导航从左到右的顺序**。
 */
const REGISTERED: ReadonlyArray<readonly [string, string]> = [
  ['home', '首页'],
  ['nodes', '节点'],
  ['rules', '分流'],
  ['connections', '连接'],
  ['settings', '设置'],
];

// ── 模块图走查 ───────────────────────────────────────────────────────────────

/** CSS 的 `@import`。 */
const CSS_SPEC = /@import\s+['"]([^'"]+)['"]/g;

const specifiersOf = (src: string, file: string): string[] => {
  if (file.endsWith('.css')) return [...strip(src).matchAll(CSS_SPEC)].map(m => m[1]);
  const { program, errors } = parseSync(file, src);
  if (errors.length) throw new Error(`移动入口解析失败（${file}）：${JSON.stringify(errors)}`);
  const out: string[] = [];
  new Visitor({
    // Use the production parser's distinction between erased modules and runtime edges.
    // Keep every ordinary declaration, even one with inline type specifiers: its
    // import may still induce side effects (e.g. under verbatimModuleSyntax).
    ImportDeclaration(node) {
      if (node.importKind !== 'type' && typeof node.source.value === 'string') out.push(node.source.value);
    },
    ExportNamedDeclaration(node) {
      if (node.exportKind !== 'type' && typeof node.source?.value === 'string') out.push(node.source.value);
    },
    ExportAllDeclaration(node) {
      if (node.exportKind !== 'type' && typeof node.source.value === 'string') out.push(node.source.value);
    },
    ImportExpression(node) {
      if (node.source.type === 'Literal' && typeof node.source.value === 'string') out.push(node.source.value);
    },
  }).visit(program);
  return out;
};

/** `@/x` → `ui/src/x`；`./x` `../x` → 相对 importer；其余（react 等裸包）返回 null = 不入图。 */
const BRAND_LOGO = resolvePath(REPO_ROOT, 'assets/branding/polaris-logo.svg');
const EXTERNAL_ASSET_URL = '?url&no-inline';

const resolveSpec = (spec: string, importerAbs: string): string | null => {
  const modifier = spec.search(/[?#]/);
  const pathname = modifier === -1 ? spec : spec.slice(0, modifier);
  const base = pathname.startsWith('@/')
    ? resolvePath(UI_ROOT, 'src', pathname.slice(2))
    : pathname.startsWith('.')
      ? resolvePath(dirname(importerAbs), pathname)
      : null;
  if (base === null) return null;

  // Vite emits the canonical branding SVG as a URL, not executable source.
  // Unknown transforms must fail instead of being stripped from a module edge.
  if (modifier !== -1) {
    if (spec.slice(modifier) !== EXTERNAL_ASSET_URL || base !== BRAND_LOGO
      || !existsSync(base) || !statSync(base).isFile()) {
      throw new Error(`不支持的静态资产导入 \`${spec}\`（由 ${rel(importerAbs)} 引入）`);
    }
    return base;
  }
  for (const cand of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    `${base}.css`,
    `${base}.json`,
    `${base}/index.ts`,
    `${base}/index.tsx`,
  ]) {
    if (existsSync(cand) && statSync(cand).isFile()) return cand;
  }
  throw new Error(`模块图走查解析不到 \`${spec}\`（由 ${rel(importerAbs)} 引入）—— 解析器与真实构建脱节了`);
};

/** 从入口模块 BFS 出整张图（只含仓内文件；裸包不入图）。 */
function moduleGraph(): string[] {
  const seen = new Set<string>();
  const queue = [abs(ENTRY_MODULE)];
  while (queue.length > 0) {
    const cur = queue.shift() as string;
    if (seen.has(cur)) continue;
    seen.add(cur);
    // 只有源码与 CSS 会再引出边；语言包和已解析的 SVG 资产是叶子。
    if (!/\.(?:tsx?|css)$/.test(cur)) continue;
    for (const spec of specifiersOf(readFileSync(cur, 'utf8'), cur)) {
      const next = resolveSpec(spec, cur);
      if (next !== null && !seen.has(next)) queue.push(next);
    }
  }
  return [...seen].map(rel).sort();
}

const GRAPH = moduleGraph();
const GRAPH_CSS = GRAPH.filter((p) => p.endsWith('.css'));

// ─────────────────────────────────────────────────────────────────────────────

describe('① 入口文档的 viewport', () => {
  it('移动 WebView 固定页面倍率，同时保留设备宽度和安全区', () => {
    const tags = [...read(ENTRY_HTML).matchAll(/<meta\s+name=['"]viewport['"][^>]*content=['"]([^'"]*)['"]/g)];
    expect(tags, '页面必须只有一个 viewport meta，否则 WebView 的实际倍率取决于解析顺序').toHaveLength(1);
    const directives = Object.fromEntries(tags[0][1].split(',').map((part) => {
      const [key, value] = part.trim().split('=');
      return [key, value];
    }));
    expect(directives).toMatchObject({
      width: 'device-width',
      'initial-scale': '1.0',
      'maximum-scale': '1.0',
      'user-scalable': 'no',
      'viewport-fit': 'cover',
    });
  });
});

describe('② 装载面：Android / iOS 上真的有人打开这份文档', () => {
  /**
   * 「入口在」与「入口被加载」是两件事。`WindowConfig::url` 缺省是 `index.html`（桌面入口），
   * 移动端要换成本文档，只有 `create_main_window` 里那一行 `#[cfg(mobile)]` 覆写做得到
   * （平台 conf 那条路被 `verify-packaging.mjs confs` 的顶层键集合判据封死，见 lib.rs 注释）。
   * 少了那行，前端这边一切"看起来对"，真机上打开的却是桌面文档 —— 门在但没牙的典型形态。
   *
   * # 本判据的射程为什么**已经**覆盖 iOS（2026-09-06 复核，带收据）
   *
   * 它绑的是 `#[cfg(mobile)]` 这个字面写法，而 `mobile` 是 Tauri 的 cfg 别名，定义在
   * `tauri-build` 的构建脚本里：`let mobile = target_os == "ios" || target_os == "android";`
   * （`tauri-build-2.6.3/src/lib.rs:475-477`，版本由本仓 `Cargo.lock` 钉死）。
   * ⇒ iOS 上同样走 `mobile.html`，**零改动**。
   *
   * 这也是本仓「前端平台探测的单一真值」的所在：`ui/src/mobile/` 里没有任何一处读平台，
   * 平台判断整个发生在编译期的 Rust 侧、就是上面那一行。iOS 的接入点因此不是「加一条
   * `'ios'` 分支」，而是「决定移动包里那些硬编码的 Android 事实哪些对 iOS 也成立」——
   * 那批判断不在本门射程内，见本批报告。
   *
   * ⚠️ **未验证**：上面是源码级事实，不是产物级收据 —— 本仓在 Linux 上构不出 iOS 产物，
   * 「iOS 真机上打开的确实是 mobile.html」没有实测过。
   */
  it('`create_main_window` 里存在 cfg(mobile) 的 url 覆写，且指向同一份文档', () => {
    const libRs = readFileSync(resolvePath(REPO_ROOT, 'src-tauri/src/lib.rs'), 'utf8');
    const fnStart = libRs.indexOf('fn create_main_window(');
    expect(fnStart, '`create_main_window` 不见了 —— 判据面塌了（改名了？）').toBeGreaterThan(-1);
    const body = libRs.slice(fnStart);
    const override = /#\[cfg\(mobile\)\][\s\S]{0,400}?WebviewUrl::App\(\s*"([^"]+)"/.exec(body);
    expect(
      override,
      '`create_main_window` 里找不到 `#[cfg(mobile)]` 的 `WebviewUrl::App(...)` 覆写 —— ' +
        '移动端会去加载缺省的 index.html（桌面入口，带整条桌面 CSS 层叠链）',
    ).not.toBeNull();
    expect(override?.[1], '移动端装载的文档名与前端入口对不上').toBe(ENTRY_HTML);
  });
});

describe('③ 契约 A1：入口链路上只许有移动端那一份 CSS', () => {
  it('只忽略擦除的类型边，仍发现真实 CSS、副作用、动态导入和转出', () => {
    const src = `
      import type { Label } from './erased.ts';
      export type { Label } from './also-erased.ts';
      type Model = import('./type-query.ts').Model;
      import './render.css';
      import { type Name } from './potential-side-effect.ts';
      export * from './value-export.ts';
      void import('./lazy.tsx');
      const text = "import './fake.css'";
    `;
    expect(specifiersOf(src, 'fixture.tsx')).toEqual([
      './render.css', './potential-side-effect.ts', './value-export.ts', './lazy.tsx',
    ]);
  });


  it('真实品牌 SVG 仅按已知 Vite URL 转换成为图的叶子', () => {
    const importer = abs('src/mobile/settings/AboutPage.tsx');
    const logo = '../../../../assets/branding/polaris-logo.svg';
    const actual = logo + EXTERNAL_ASSET_URL;
    expect(specifiersOf(`import logo from '${actual}'; const fake = "import './not-a-module.css'";`, 'fixture.tsx'))
      .toEqual([actual]);
    expect(resolveSpec(actual, importer)).toBe(BRAND_LOGO);
    expect(GRAPH).toContain(rel(BRAND_LOGO));
    for (const invalid of [logo + '?raw', logo + '?url', logo + '?url&no-inline&raw',
      '../MobileApp.tsx' + EXTERNAL_ASSET_URL, './missing.svg' + EXTERNAL_ASSET_URL]) {
      expect(() => resolveSpec(invalid, importer)).toThrow(/不支持的静态资产导入/);
    }
  });

  it('模块图里的 CSS 集合恰等于允许集（多一份少一份都红）', () => {
    expect(GRAPH_CSS.sort()).toEqual([...ALLOWED_CSS].sort());
  });
});

describe('④ 五个目的地一个不少，且与设计包的登记表逐值相等', () => {
  it('五语种都有 `mobileNav`，且键集合一致（只加中文 = 另外四语种回落成 key）', () => {
    const keys = REGISTERED.map(([id]) => id).sort();
    for (const lang of ['zh-CN', 'zh-TW', 'en-US', 'ru', 'fa']) {
      const ns = (JSON.parse(read(`src/i18n/locales/${lang}.json`)) as Record<string, unknown>)['mobileNav'];
      expect(ns, `${lang}.json 缺 mobileNav 命名空间`).toBeDefined();
      expect(Object.keys(ns as object).sort(), `${lang}.json 的 mobileNav 键集合与目的地对不上`).toEqual(keys);
    }
  });
});

/**
 * ⑥ 外壳 CSS 不许留下"没有消费者却仍在生效"的类。
 *
 * 这条不是洁癖，它有一次真实事故：五个屏落地后占位屏被删，`mobile.css` 里的 `.m-section`
 * 留了下来，而节点屏根元素还挂着 `className="m-section mn"`。两者同为单类选择器 ⇒ 同特异度 ⇒
 * **谁靠后谁赢**，而 `MobileMain.tsx` 里 `./MobileApp`（连带各屏 CSS）先于 `./mobile.css` 求值，
 * 于是 `nodes.css` 那条"取消卡片外观"的 `.mn` 输掉，整个节点屏被套进一张卡：内容顶到状态栏根下、
 * 满幅吸顶块抵不掉卡内边距。2026-09-05 首轮真机验收才看见，而此前 8/8 静态门全绿。
 *
 * 判据形态选「死类」而不是「级联顺序」是刻意的：顺序正确与否要看打包产物，而**一条外壳规则只要
 * 还有人挂着，它就不是死的**；真正能自动判定的不变式是"外壳 CSS 的每个类都得有 .tsx 消费它"。
 * 消费面取模块图（本文件已有的 `GRAPH`），不是目录树 —— 图外的文件本来就进不了包。
 */
describe('⑥ 外壳 CSS 没有无人消费的类（死规则不会变成噪声，它会安静地赢下级联）', () => {
  const SHELL_CSS = 'src/mobile/mobile.css';

  /** 只扫「`{` 之前」那段选择器：声明体里的 `.5rem` 之类不是类名。 */
  const classSelectorsOf = (css: string): string[] => {
    const out = new Set<string>();
    for (const rule of strip(css).matchAll(/(?:^|[{};])\s*([^{};@][^{}]*)\{/g)) {
      for (const cls of rule[1].matchAll(/\.(-?[_a-zA-Z][\w-]*)/g)) out.add(cls[1]);
    }
    return [...out].sort();
  };

  const SHELL_CLASSES = classSelectorsOf(read(SHELL_CSS));
  /** 消费面 = 模块图里的 TS/TSX，剥注释（头注里写满了类名，不剥会把注释当消费）。 */
  const CONSUMERS = GRAPH.filter((p) => /\.tsx?$/.test(p))
    .map((p) => `${p}\n${strip(read(p))}`)
    .join('\n');
  /** `m-nav` 是 `m-nav-item` 的前缀，`\b` 会误判 —— 边界必须排除 `-`。 */
  const usedIn = (cls: string, hay: string) => new RegExp(`(?<![\\w-])${cls}(?![\\w-])`).test(hay);

  it('每个外壳类都有 .tsx 挂它', () => {
    const orphans = SHELL_CLASSES.filter((c) => !usedIn(c, CONSUMERS));
    expect(
      orphans,
      `${SHELL_CSS} 里这些类没有任何 .tsx 消费：${orphans.join(', ')} —— ` +
        '外壳规则与屏规则同特异度，无人消费的外壳类不是死代码，而是一条会按进包顺序' +
        '压过屏样式的活规则（2026-09-05 `.m-section` 把整个节点屏套进了卡片）',
    ).toEqual([]);
  });
});

/**
 * ⑦ 安全区的**生产端**在原生侧，且四个方向一起接管。
 *
 * `tokens.resolved.css` 那四条 `env(safe-area-inset-*)` 在 Android 上**不是真值源**：
 * WebView 只把 display cutout 映射成 `env()`，系统栏一律不映射。2026-09-05 Pixel 6 实测——
 * 手势条 `navigationBars` = 63 设备像素，而 `env(safe-area-inset-bottom)` 恒 `0px`，
 * 底部导航因此被压在手势条底下（五个屏全中）。顶部之所以"看起来是对的"纯属巧合：
 * 那台机器的挖孔高度恰好等于状态栏高度；换一台没有 cutout 的机器，`--safe-t` 同样是 0。
 *
 * 故判据要的不是"底部有人补了一下"，而是**四个方向都由 `WindowInsetsCompat` 供值**。
 */
describe('⑦ Android 把系统栏 inset 送进了 web 层（`env()` 在这里只是回落）', () => {
  const MAIN_ACTIVITY = 'src-tauri/gen/android/app/src/main/java/com/polaris2/app/MainActivity.kt';
  const KT_RAW = readFileSync(resolvePath(REPO_ROOT, MAIN_ACTIVITY), 'utf8');
  /**
   * **必须剥注释**，否则判据被文件自己的文档喂饱：那份头注逐条讲了这里断言的每一个 API 名。
   * 实测（写完本节后的第一次变异）：把 `addDocumentStartJavaScript(...)` 那一行整个换掉，
   * 门**照样绿** —— 它读到的是头注里那句解释。`strip()` 与本文件其余判据同一份（它按字符串
   * 状态机剥，Kotlin 的行注释与块注释与 JS 同形）。
   */
  const KT = strip(KT_RAW);
  const INSETS_READER = strip(readFileSync(resolvePath(
    REPO_ROOT, 'platform/android-fold-geometry/src/main/java/io/polarisarch/platform/geometry/ContentSafeInsets.java',
  ), 'utf8'));

  it('值来自 `WindowInsetsCompat` 的系统栏（只吃 cutout 等于没修）', () => {
    expect(KT, '没有装 inset 监听 —— 原生侧根本没有值可送').toContain('setOnApplyWindowInsetsListener');
    expect(KT, '实际的原生安全区发布没有使用共享读口').toMatch(
      /val bars = ContentSafeInsets\.read\(insets\)\s*publishSafeArea\(webView, bars, view\.resources\.displayMetrics\.density\)/,
    );
    expect(INSETS_READER, '必须合并系统栏和 cutout，IME 由宿主单独处理').toMatch(
      /getInsets\(\s*WindowInsetsCompat\.Type\.systemBars\(\)\s*\|\s*WindowInsetsCompat\.Type\.displayCutout\(\)\)/,
    );
  });

  it('四个方向一个不少地写进根元素（只补 bottom = 无 cutout 的机器上顶部照样被压）', () => {
    for (const token of ['--safe-t', '--safe-r', '--safe-b', '--safe-l']) {
      expect(KT, `${MAIN_ACTIVITY} 没有写 \`${token}\` —— 该方向仍然只剩 env() 那条回落`).toContain(
        `'${token}'`,
      );
    }
  });

  it('CSS 侧仍保留 `env()` 回落（iOS / 浏览器直开没有原生生产端）', () => {
    const tokens = read('src/styles/tokens.resolved.css');
    for (const [name, inset] of [
      ['--safe-t', 'top'],
      ['--safe-r', 'right'],
      ['--safe-b', 'bottom'],
      ['--safe-l', 'left'],
    ] as const) {
      expect(tokens, `${name} 的 env() 回落被删了 —— 非 Android 端会恒 0`).toMatch(
        new RegExp(`${name}:\\s*env\\(safe-area-inset-${inset}`),
      );
    }
  });
});

/**
 * ⑧ Dynamic Type 的**生产端**在原生侧，且三种时机一个不少。
 *
 * # 这一节补的是一个"接缝在、生产端整段不存在"的洞
 *
 * `mobile.css` 从第一版起就有 `:root{--font-scale:1}` 与
 * `html{font-size:calc(16px * var(--font-scale))}` —— 接缝、缺省、消费端全都在，文档里也写着
 * "支持 Dynamic Type"。缺的只有一样：**没有任何 Android 代码写这个变量**。
 * 用户在系统设置里把字号调到 1.3x / 2.0x，本应用一动不动，而当时全部静态门绿。
 * 那正是「登记表里没有 = 门看不见」的又一次：没有人问过"这个变量有没有生产端"。
 *
 * # 判据为什么要**按函数体切段**，不能对整份文件 `toContain`
 *
 * 同样的 API 名还被**安全区**那条路径用着。若本节只对整份文件 `toContain`，那么字号那条路径
 * 整段删掉，本节可能照样绿。故这里按 Kotlin 成员切段，逐段判。
 *
 * # 时机（缺一条就是"今天看着好、明天悄悄失效"）
 *
 *  · **冷启动** —— `onWebViewCreate`。此刻 `evaluateJavascript` 多半打空（URL 还没开始加载，
 *    见 `MainActivity.kt` 头注），真正兑现的是同一次调用里注册的文档起始脚本。
 *  · **运行期变化** —— 用户切到系统设置改字号再切回来。2026-09-05 模拟器实测：本 Activity 的
 *    `configChanges` 不含 `fontScale` ⇒ 系统**重建** Activity（logcat 的
 *    `finishDrawing of relaunch`），走的是冷启动那条；`onResume` 与 `onConfigurationChanged`
 *    是"重建没发生"时的两条兜底。三条都要在：它们各自对应一种真实的到达方式。
 */
describe('⑧ Android 把系统字号缩放送进了 web 层（`--font-scale` 的生产端）', () => {
  const MAIN_ACTIVITY = 'src-tauri/gen/android/app/src/main/java/com/polaris2/app/MainActivity.kt';
  const KT_RAW = readFileSync(resolvePath(REPO_ROOT, MAIN_ACTIVITY), 'utf8');
  /** 与 ⑦ 同一份剥法：那份头注逐条讲了这里断言的每一个 API 名，不剥就是判据被文档喂饱。 */
  const KT = strip(KT_RAW);

  /**
   * 取一个 Kotlin 成员的**源码段**：从 `fun <name>(` 起，到下一个 `fun` 声明为止。
   * 找不到返回空串 —— 下面每条都会因为空串而红，而不是因为"整份文件里有这个字样"而绿。
   */
  const member = (name: string): string => {
    const at = KT.search(new RegExp(`\\bfun\\s+${name}\\s*\\(`));
    if (at < 0) return '';
    const rest = KT.slice(at + 1);
    const next = rest.search(/\n\s*(?:private\s+|override\s+|internal\s+|public\s+)*fun\s/);
    return next < 0 ? rest : rest.slice(0, next);
  };

  const PUBLISH = member('publishFontScale');
  const SCRIPT = member('fontScaleScript');

  it('取值面从 Activity 的真实 Configuration 经共享读取进入同一次脚本生成', () => {
    const environment = strip(readFileSync(
      resolvePath(REPO_ROOT, 'src-tauri/gen/android/app/src/main/java/com/polaris2/app/AndroidUiEnvironment.kt'),
      'utf8',
    ));
    expect(PUBLISH, '字号脚本必须由当前 Activity 的 Configuration 驱动').toMatch(
      /^\s*val js = fontScaleScript\(AndroidUiEnvironment\.fontScale\(resources\.configuration\)\)\s*$/m,
    );
    expect(environment, '共享读取必须返回同一个 Configuration 的系统字号').toMatch(
      /^\s*fun fontScale\(config: Configuration\): Float = config\.fontScale\s*$/m,
    );
  });

  /**
   * 引擎那份必须同时关掉，否则两套缩放**相乘**。
   *
   * 2026-09-05 实测（Android 16 / WebView Chrome 133）：`WebSettings.textZoom` 缺省不是 100，
   * 而是由 WebView 从 `Configuration.fontScale` 初始化 —— 不碰它时 `html{font-size:16px}` 在
   * 1.3x 下就已经算出 20.8px。于是本类再报一次 `--font-scale:1.300` 后根字号变成
   * **27.04px = 16 × 1.3 × 1.3**，那不是修复是回归（这一条判据就是为那次实测写的）。
   *
   * 判据要的是**恰好 100**：`textZoom = round(100 / scale)` 那种"倒数抵消"写法会留下舍入残差
   * （1.3x 下实测 16.016px 而不是 16px），而 100 是精确的。
   */
  it('同一次调用里把引擎自带的那套关掉（少了它 1.3x 下是 16×1.3×1.3，不是 16×1.3）', () => {
    expect(
      PUBLISH,
      '`publishFontScale` 里没有 `textZoom` —— WebView 缺省已经按系统字号缩过一次，' +
        '再报 `--font-scale` 等于相乘：1.3x 下根字号 27.04px，2.0x 下 64px',
    ).toContain('textZoom');
    expect(
      PUBLISH.replace(/\s+/g, ' '),
      '`textZoom` 不是钉成 100 —— 倒数抵消（`100 / scale`）会留舍入残差，' +
        '实测 1.3x 下算出 16.016px；100 是精确的 1.0 倍',
    ).toMatch(/textZoom\s*=\s*100\b/);
  });

  it('写的是 `--font-scale`，且载荷是**无单位数**（写成 `1.300px` 会让整条 calc() 静默失效）', () => {
    expect(SCRIPT, '脚本里没写 `--font-scale`').toContain("'--font-scale'");
    expect(SCRIPT, '不是写在根元素上 —— 写到别的元素上 `html{font-size}` 读不到').toContain(
      'document.documentElement.style',
    );
    // `html{font-size:calc(16px * var(--font-scale))}` 要的是纯数。
    expect(SCRIPT, '格式串里带了单位').not.toMatch(/%\.\d+f\s*px/);
    expect(SCRIPT).toMatch(/"%\.\d+f"/);
  });

  it('三种时机一个不少：冷启动 / 回前台 / configuration 回调都报一次', () => {
    for (const [hook, why] of [
      ['onWebViewCreate', '冷启动：WebView 刚建好那一次'],
      ['onResume', '用户去系统设置改完字号切回来（Activity 未被重建的那些路径）'],
      [
        'onConfigurationChanged',
        '`configChanges` 清单一旦加上 `fontScale`，重建路径消失，' +
          '这条是那时唯一还会触发的；今天它对转屏/深浅色就在跑，不是死代码',
      ],
    ] as const) {
      const body = member(hook);
      expect(body.length, `${hook} 不见了 —— ${why}`).toBeGreaterThan(20);
      expect(body, `${hook} 里没有调用 \`publishFontScale\` —— 缺的时机是「${why}」`).toContain(
        'publishFontScale(',
      );
    }
  });

  it('CSS 侧的缺省仍在（iOS / 浏览器直开没有原生生产端，缺了它那边根字号会算不出来）', () => {
    expect(read('src/mobile/mobile.css')).toMatch(/--font-scale:\s*1\s*;/);
    expect(read('src/mobile/mobile.css')).toMatch(/font-size:\s*calc\(\s*16px\s*\*\s*var\(--font-scale\)\s*\)/);
  });
});
