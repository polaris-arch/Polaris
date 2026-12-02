/**
 * UserConfig **读**点接线守卫 —— 钉死「每一个从 app-store 读 `config` 的点都被显式分过类」。
 *
 * # 为什么读侧也要一盏红灯
 *
 * `config-write-wiring.test.ts` 管的是「写下去的字节落哪」。读侧现在有一条完全对称的静默风险：
 * `store/app-store.ts` 的 `config` 是**磁盘真值**，暂存层一开，用户改完节点、对话框关掉，
 * 任何还读裸 `config` 的展示点都会继续显示旧值 —— 那不是「延迟生效」，是 UI 撒谎
 * （与 spec §2.5 Q3 否决「切节点进暂存」的理由完全同型：列表高亮 A、状态栏显示 A，流量走 B）。
 *
 * 而这条风险**没有任何门会抓**：新增一个 `useAppStore((s) => s.config?.xxx)` 的展示点、
 * 忘了改成 `useEffectiveConfig`，类型对、测试绿、构建过。本文件就是那盏红灯。
 *
 * # 判据面与登记粒度
 *
 * 判据面 = 前端能读到 app-store 那份 `config` 的**全部**形态（下方 `hitsIn`）：
 * `useAppStore(<selector 读 s.config>)`、`useAppStore.getState().config`、
 * 以及 store 内部的 `const { config } = get()`。每一个扫到的 `(文件, 形态)` 必须在 `SITES` 里有一行
 * 并带一个说得出因由的去向；表里有、树上没有 ⇒ 也红（陈旧登记会让人以为某个读点还在被管辖）。
 *
 * **保留裸 `config` 的唯一理由是「这个读点要回答的是关于磁盘的问题」**：暂存层自身的基准、
 * 落盘/起核路径的入参、与后端对账。其余展示可编辑实体的读点一律经 `useEffectiveConfig`。
 *
 * # 守的是形态不是措辞
 *
 * 断言落在「哪个文件用哪种形态读了 `config`」这类结构事实上；改注释、改文案不会误伤，
 * 新增/挪走一个读点则必然转红。
 */
import { describe, it, expect } from 'vitest';
import { parse } from '@babel/parser';
import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { isBypassedConfigKey } from './staged-config';

const SRC = fileURLToPath(new URL('..', import.meta.url));

// ─────────────────────────────── 扫描器 ───────────────────────────────

/**
 * 去掉注释、**但保留行号**（把注释体换成等量空白）。与写侧守卫同一份实现理由：本仓注释习惯逐字
 * 引用被禁的旧形态（本文件头就写着 `useAppStore((s) => s.config?.xxx)`），扫原文会被说明文字误伤；
 * 反过来只在注释里提一句 `useEffectiveConfig` 就能让正向断言变绿，那是假绿。
 */
function code(src: string): string {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, ' '))
    .replace(/(^|[^:])\/\/.*$/gm, (m, p1: string) => p1 + ' '.repeat(m.length - p1.length));
}

function sourceFiles(dir: string, out: string[] = []): string[] {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) sourceFiles(p, out);
    // 共享谓词（`contracts/test-only-modules.ts` 头注：三道门需要同一个概念，不许各留一份拷贝）。
    // `.test-support.` 同样不进产物，且产品代码不许 import 它们（`i18n-coverage` G0-b 锁着）——
    // 把它们留在产品面上，判据会被别的判据的**锚文本**喂饱（2026-09-06 在 app-wiring ⑩/⑫ 实测过一次假绿）。
    else if (/\.tsx?$/.test(e.name) && !IS_TEST_ONLY_MODULE.test(e.name)) out.push(p);
  }
  return out;
}

/**
 * 从 `useAppStore` 这个 token 起，取出**整个调用表达式**（括号配平）+ 其后的成员链。
 *
 * 为什么不用正则：`useAppStore((s) => s.config?.uiTheme)` 这类实参里嵌套括号，`[^)]*` 会在
 * 第一个 `)` 截断 —— 截断处恰好可能把 `.config` 切掉，得到一条**永远扫不到东西的判据面**
 * （空集合 + 恒真断言，正是本守卫要防的那种假绿）。配平扫描没有这个失效模式。
 *
 * 返回 `null` = 这不是一次调用（`import { useAppStore }` / `typeof useAppStore`）：
 * token 与第一个 `(` 之间只允许成员访问，否则会一路吃到文件下方某个无关的括号。
 */
function callExprAt(src: string, start: number): string | null {
  let i = start;
  while (i < src.length && /[\s.\w$]/.test(src[i])) {
    if (src[i] === '(') break;
    i += 1;
  }
  if (src[i] !== '(') return null;
  let depth = 0;
  let j = i;
  for (; j < src.length; j += 1) {
    if (src[j] === '(') depth += 1;
    else if (src[j] === ')') {
      depth -= 1;
      if (depth === 0) {
        j += 1;
        break;
      }
    }
  }
  if (depth !== 0) return null;
  // 尾随成员链（`useAppStore.getState()` 后面的 `.config`）
  const tail = /^(?:\s*\??\.\s*\w+)*/.exec(src.slice(j));
  return src.slice(start, j + (tail?.[0].length ?? 0));
}

interface Hit {
  readonly file: string;
  /** 形态标识（去空白后截断），`(文件, 形态)` 是本守卫的登记粒度。 */
  readonly shape: string;
  readonly line: number;
}

const TOKEN = /\b(?:useAppStore|useEffectiveServers|useEffectiveRules)\b/g;
/** store 内部读法：`const { config } = get()` / `= useAppStore.getState()`。 */
const DESTRUCTURE = /\{[^{}]*\bconfig\b[^{}]*\}\s*=\s*(?:\w+\s*\.\s*)*get(?:State)?\s*\(\s*\)/g;
/** 判据：表达式里出现 `.config` 本身（`\b` 天然排除 `.configLoading`）。 */
const READS_CONFIG = /\.\s*config\b/;
/**
 * 判据：表达式里出现 `.servers` / `.rules` —— app-store 的两个**扁平磁盘镜像**字段
 * （`loadConfig`/`saveConfig` 从 `config.servers` / `config.customRules` 抄出来的那两份）。
 *
 * 它们必须与 `.config` 分成两张表：节点页 / 规则页 / 首页出口选单渲染的是镜像，不是 `config`，
 * 故只把 `.config` 读点接上 `effectiveConfig` 并不会让列表回显 staged 编辑。
 */
const READS_MIRROR = /\.\s*(?:servers|rules)\b/;
/** 派生 hook 的**定义**行不是读点（`export function useEffectiveServers()`），别把它算进判据面。 */
const IS_DECLARATION = /\bfunction\s+$/;

/** 形态归一：去空白 + 截断到可读长度。行号漂移不进 key（否则守卫变成每次改动都要重刷的噪音表）。 */
function shapeOf(expr: string): string {
  const flat = expr.replace(/\s+/g, '');
  return flat.length > 60 ? `${flat.slice(0, 60)}…` : flat;
}

function lineOf(src: string, idx: number): number {
  return src.slice(0, idx).split('\n').length;
}

interface Scan {
  readonly hits: Hit[];
  /** 镜像字段（`servers` / `rules`）的读点，含派生 hook `useEffectiveServers/Rules()` 的调用点。 */
  readonly mirrorHits: Hit[];
  /** 全部 `useAppStore(...)` 调用表达式数（含不读 config 的）—— 扫描器自检的分母。 */
  readonly exprs: number;
  /** 整份 state 别名（`const s = useAppStore.getState();`）：`.config` 能从这里隐形溜走。 */
  readonly aliases: { file: string; name: string; line: number }[];
}

function scan(files: string[]): Scan {
  const hits: Hit[] = [];
  const mirrorHits: Hit[] = [];
  const aliases: Scan['aliases'] = [];
  let exprs = 0;
  for (const p of files) {
    const rel = p.slice(SRC.length).split(/[\\/]/).join('/');
    const src = code(readFileSync(p, 'utf8'));
    for (const m of src.matchAll(TOKEN)) {
      const expr = callExprAt(src, m.index!);
      if (expr === null) continue;
      if (IS_DECLARATION.test(src.slice(0, m.index!))) continue;
      exprs += 1;
      const hit = { file: rel, shape: shapeOf(expr), line: lineOf(src, m.index!) };
      if (/^useEffective/.test(expr)) {
        mirrorHits.push(hit);
        continue;
      }
      if (READS_MIRROR.test(expr)) mirrorHits.push(hit);
      if (READS_CONFIG.test(expr)) {
        hits.push(hit);
      }
    }
    for (const m of src.matchAll(DESTRUCTURE)) {
      hits.push({ file: rel, shape: shapeOf(m[0]), line: lineOf(src, m.index!) });
    }
    for (const m of src.matchAll(/\b(?:const|let)\s+(\w+)\s*=\s*useAppStore\s*\.\s*getState\s*\(\s*\)\s*;/g)) {
      aliases.push({ file: rel, name: m[1], line: lineOf(src, m.index!) });
    }
  }
  return { hits, mirrorHits, exprs, aliases };
}

const FILES = sourceFiles(SRC);
const { hits: HITS, mirrorHits: MIRROR_HITS, exprs: EXPRS, aliases: ALIASES } = scan(FILES);
const SOURCE = new Map(
  FILES.map((p) => [p.slice(SRC.length).split(/[\\/]/).join('/'), code(readFileSync(p, 'utf8'))])
);

/**
 * **自曝纪律**（模块加载期就抛，不留给断言）：扫空了 / 配平扫描被改坏 ⇒ 下面每一条断言都会
 * 空跑恒绿，而那正是本守卫要防的那种「没有任何门会转红」。抛出来比绿着更诚实。
 */
if (FILES.length < 100) throw new Error(`读侧守卫扫不到源码（只收到 ${FILES.length} 个文件）`);
if (EXPRS < 100) throw new Error(`读侧守卫只扫到 ${EXPRS} 个 useAppStore 调用，判据面已失配`);
if (HITS.length < 8) throw new Error(`读侧守卫只扫到 ${HITS.length} 个 config 读点，判据面已失配`);
if (MIRROR_HITS.length < 15)
  throw new Error(`读侧守卫只扫到 ${MIRROR_HITS.length} 个镜像读点，判据面已失配`);

// ─────────────────────────────── 去向登记表 ───────────────────────────────

/**
 * - `disk` —— **必须看磁盘**。唯一合法理由：这个读点回答的是关于磁盘的问题（暂存基准 /
 *   落盘·起核入参 / 与后端对账）。理由必须点名是哪一类。
 * - `derive` —— `effectiveConfig` 派生层自身的读点（它就是那层，不能读自己）。
 *
 * 上一轮的 `pending-handoff`（欠账）已**清零**：那 9 处读点所在的三个文件不再被别的改动独占，
 * 本轮逐条判完归位。连同钉住「把欠账伪装成 disk 即红」的 `HANDOFF_OWNED` 与 `T4` 一并删除
 * （两者都自陈「清零后删掉本段」）。欠账这条腿若日后重现，照原样加回来即可。
 */
type Route = 'disk' | 'derive';

interface Site {
  // Explicit saved-candidate operation ownership; not editable display.
  readonly surface?: 'operation';
  readonly operation?: 'impact-version-fence' | 'host-retry-fence';
  readonly file: string;
  readonly shape: string;
  readonly route: Route;
  /** 为什么是这个去向。`disk` 必须点名「基准 / 入参 / 对账」之一。 */
  readonly why: string;
}

const SITES: readonly Site[] = [
  {
    file: 'components/screens/rules/network-profile-probes.ts',
    shape: 'useAppStore((s)=>s.config?.networkProfiles)',
    route: 'disk',
    why: '对账类：与保存的场景判据对照，只给相同 Wi-Fi 条件挂后端回执；可编辑列表仍来自 effective 配置。',
  },
  {
    file: 'components/dialogs/use-impact-confirmation.ts',
    shape: 'useAppStore((state)=>state.config)',
    route: 'disk', surface: 'operation', operation: 'impact-version-fence',
    why: '对账类：保存 config 发布只触发 impact prompt 版本/草稿/运行代次 fence，失配 cancelRuntimeImpact 撤销旧 token；不展示可编辑实体或触发 Apply。',
  },
  {
    file: 'components/dialogs/use-impact-confirmation.ts',
    shape: 'useAppStore.getState().config',
    route: 'disk', surface: 'operation', operation: 'impact-version-fence',
    why: '基准类：currentVersion 经 configBaseVersion 绑定已保存候选，offer 与 effect 复核同版本；实际 API 仅 cancelRuntimeImpact，不借暂存展示代替磁盘身份。',
  },
  {
    file: 'components/layout/PendingChangesBar.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk', surface: 'operation', operation: 'host-retry-fence',
    why: '入参类：hostRetry 捕获保存候选并在等待后与 impact 确认前复核同一 config/draft 对象；仅固定候选调用 applyPendingChanges，不将暂存展示当持久候选。',
  },
  {
    file: 'mobile/MobilePendingBar.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk', surface: 'operation', operation: 'host-retry-fence',
    why: '入参类：移动 hostRetry 与桌面同样以保存 config/draft 对象 fence 保护 applyPendingChanges；读点不是展示，也不新增 config.get/save 旁路。',
  },
  {
    file: 'hooks/use-subscription-user-agent.ts',
    shape: 'useAppStore(state=>state.config?.subscriptionUserAgent)',
    route: 'disk',
    why: '后端对账：已保存全局 UA 变更仅撤回旧读回并重新查询；实际版本/有效 UA 全由后端 resolve_subscription_ua 返回，不将未落盘暂存冒成实际请求身份。',
  },
  {
    file: 'components/screens/home/TsExitWarning.tsx',
    shape: 'useAppStore((s)=>configuredExitId(s.proxyStatus,s.config))',
    route: 'disk',
    why: '对账类：运行状态中的实际出口优先；停核时仅以已保存选择作基准，不把未应用暂存当成运行出口。',
  },
  {
    file: 'components/screens/home/MeshTunnelHealth.tsx',
    shape: 'useAppStore((s)=>configuredExitId(s.proxyStatus,s.config))',
    route: 'disk',
    why: '对账类：运行状态中的实际出口优先；停核时仅以已保存选择作基准，不把未应用暂存当成运行出口。',
  },
  {
    file: 'components/screens/nodes/NodesGrid.tsx',
    shape: 'useAppStore(state=>state.config?.selectionIntent!==undefined…',
    route: 'disk',
    why: '对账类：同节点手动点击是否需要清除已保存 Auto 意图；暂存展示不能冒充后端当前选择意图。',
  },
  {
    file: 'components/screens/nodes/NodesScreen.tsx',
    shape: 'useAppStore.getState().config?.selectionIntent',
    route: 'disk',
    why: '入参类：执行手动选择前即时复核保存的 Auto 意图，避免同节点 no-op 吞掉退出 Auto 操作。',
  },
  {
    file: 'components/screens/settings/use-config.ts',
    shape: 'useAppStore.subscribe((state)=>{constpublication=state.confi…',
    route: 'disk',
    why: '基准类：共享权威发布仅更新实例 raw baseline，未结算 direct 意图重放之后再经既有 effectiveConfigOf 投影暂存。',
  },
  {
    file: 'tray/TrayMenu.tsx',
    shape: 'useAppStore((state)=>state.config)',
    route: 'disk',
    why: '后端入参：独立托盘只显示已保存执行列表，主窗 staged-only 实体不能进入切节点/测速执行集合。',
  },
  {
    file: 'tray/TrayMenu.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '对账类：status/config 并行刷新后按本窗最新权威配置判断 system-proxy-live applicability。',
  },
  {
    file: 'tray/TrayMenu.tsx',
    shape: 'useAppStore.subscribe((state,previous)=>{if(state.config&&st…',
    route: 'disk',
    why: '对账类：共享磁盘发布驱动托盘语言、主题、通知开关与 ancillary 状态刷新，不恢复主窗暂存。',
  },

  {
    file: "mobile/MeasurementLabel.tsx",
    shape: "useAppStore(state=>state.config?.servers.find(server=>server…",
    route: 'disk',
    why: "对账类：显示实体仍读 effective；磁盘节点仅用于与测量身份对账，暂存编辑不得获得旧数值，订阅暂停只认已保存订阅。",
  },
  {
    file: "mobile/use-qualified-latencies.ts",
    shape: "useAppStore(state=>state.config?.servers)",
    route: 'disk',
    why: "对账类：排序资格与已保存节点逐字节对账，暂存同 id 修改不能继承历史 RTT；展示集合由 effective 入参提供。",
  },
  {
    file: "store/use-latency-store.ts",
    shape: "useAppStore.getState().config",
    route: 'disk',
    why: "对账类：权威测量快照必须绑定保存配置版本/摘要；读前与异步回包后复核同一 epoch，不改变 effective 编辑展示。",
  },
  {
    file: "store/use-latency-store.ts",
    shape: "useAppStore.subscribe((next,previous)=>{if(next.config!==pre…",
    route: 'disk',
    why: "对账类：保存配置或运行上下文变更撤回旧测量资格，触发权威读回；暂存变化不冒充保存事件。",
  },

  {
    file: 'store/app-store.ts',
    shape: 'useAppStore.subscribe((state,previous)=>{if(state.config===p…',
    route: 'disk',
    why: '对账类：所有完整磁盘配置发布使较早读取代次失效；引用比较只驱动排序，不显示或修改暂存配置',
  },
  {
    file: 'mobile/SavedAutoSelectControls.tsx',
    shape: 'useAppStore(state=>state.config)',
    route: 'disk',
    why: '落盘入参 / 后端对账：Auto 命令只针对已保存订阅与实际出口，不使用 staged-only 节点或草稿意图。',
  },
  {
    file: 'mobile/SavedAutoSelectControls.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '落盘入参 / 后端对账：执行队列与迟到回包同步读取已保存选择，不依赖 React 重渲后才更新的快照。',
  },
  // ── 派生层自身 ──
  {
    file: 'store/app-store.ts',
    shape: 'useAppStore((s)=>select(effectiveConfigOf(s.config,entries))\u2026',
    route: 'derive',
    why: 'useEffectiveConfig 本体：它就是把磁盘 config 与 staged 条目合成的那一层',
  },
  {
    file: 'store/app-store.ts',
    shape: 'useAppStore.getState().config',
    route: 'derive',
    why: 'getEffectiveConfig 本体（命令式读点），与 hook 共用同一记忆化槽',
  },

  // ── 与后端对账 / 重放基准 ──
  {
    file: 'mobile/home/MobileHomeScreen.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '入参类：点击节点或sentinel出口时，只有磁盘已处于同一手动选择才可跳过switch/readback；暂存selectionIntent不能证明后端已离开Auto',
  },
  {
    file: 'mobile/nodes/MobileNodesScreen.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '入参类：节点使用按钮点击时按磁盘selectionIntent与selectedServerId判断手动同出口no-op；暂存编辑不能替代后端切换及权威读回',
  },
  {
    file: 'App.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：节点与订阅派生缓存的所有权必须跟随后端已落盘的权威配置；暂存编辑尚未应用，不能提前驱逐其对应缓存',
  },
  {
    file: 'mobile/app-wiring.ts',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：与 App.tsx 那条同一件事的移动端一侧（reconcileEntityCaches）。上一版读的是 useEffectiveConfig，暂存里一条尚未保存的节点删除就会清掉它那份持久 Tailscale 登录缓存 —— 用户点「重置」后节点回来了、角标却显示未登录',
  },
  {
    file: 'mobile/app-wiring.ts',
    shape: 'useAppStore.subscribe((current,previous)=>{constconfigChange…',
    route: 'disk',
    why: '以同代系统隧道的已保存配置摘要撤回或读取 iOS 只读状态；暂存值不属于当前 Provider。',
  },
  {
    file: 'store/app-store.ts',
    shape: 'useAppStore.setState((state)=>{constobserved=state.iosObserv…',
    route: 'disk',
    why: '发布 GET 的保存值时，只在观察快照绑定的旧保存内容仍相等时重绑其引用，否则清除快照。',
  },
  {
    file: 'components/screens/logs/LogsScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '入参类：saveConfig（改日志级别）的基准必须是盘，拿暂存合成值当基准会把未应用的暂存值一并落盘',
  },
  {
    file: 'mobile/connections/MobileConnectionsScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '与桌面日志屏逐条同形：日志级别的落盘基准必须是盘；另一路给 runtimeLevelView 当第三参，用来区分「暂存未应用」与「核没重启」——拿暂存合成值会让这两个成因分不开',
  },
  {
    file: 'components/screens/home/HomeScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '入参类：onPickDirectExit / applyIntercept 两条 W-1·W-2 直落盘腿的基准（展示口径已改读 useEffectiveConfig）',
  },
  {
    file: 'components/screens/settings/SettingsDisplay.tsx',
    shape: 'useAppStore.setState((s)=>(s.config?{config:{...s.config,uiT\u2026',
    route: 'disk',
    why: '基准类：把 uiTheme 同步进 app-store 那份**磁盘镜像**，读的必须是被改的那个对象本身',
  },
  {
    file: 'components/screens/settings/SettingsTun.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：网段结算命令读已保存配置；刷新键与节点名必须使用同一磁盘快照，不能混入设置页的暂存回显',
  },
  {
    file: 'components/screens/nodes/NodesScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：以已保存配置刷新运行期组网报告及自动选择状态；实际出口与意图订阅名称也与该磁盘快照对账，节点列表仍用 useEffectiveServers 展示暂存编辑',
  },
  {
    file: 'mobile/nodes/MobileNodesScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：自动选择状态来自后端保存的选择意图；刷新身份、实际出口与意图订阅名称必须取同一磁盘快照，不能由暂存意图或节点改名冒充运行事实',
  },
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore((s)=>s.config)',
    route: 'disk',
    why: '对账类：以已保存配置变化刷新运行期组网报告；规则及节点展示仍读 effective，角标另与磁盘规则 CIDR 对账',
  },

  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '基准类：handleRegionChange 的地区/反向变化提示要与已持久化值比较；提交本身只发 regionRouting 顶层 patch',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '基准类：与桌面 RulesScreen 同一条腿 —— handleRegionChange 的地区/反向变化提示要与已持久化值比较，且它同时是 saveConfig 的入参基准，两处必须同源',
  },
  {
    file: 'components/screens/settings/use-config.ts',
    shape: 'useAppStore.getState().config',
    route: 'disk',
    why: '基准类：设置页首帧种子。本 hook 自持的那份 state 就是**磁盘副本**（对外才经 effectiveConfigOf 派生），种子改喂合成值 = 把暂存值烧进磁盘副本，它会随下一次整份事务写进 config.json，也会被 onChanged 的整份重拉抹掉',
  },
  {
    file: 'components/dialogs/use-subscription-create-dialog-operation.ts',
    shape: 'useAppStore.getState().config?.subscriptions?.some',
    route: 'disk',
    why: '对账类：create operation succeeded 后必须确认 force load 已把原子 commit 发布到盘镜像，才可选 tab、关窗并发 success toast',
  },
  {
    file: 'components/dialogs/SubscriptionCreateTaskDialog.tsx',
    shape: 'useAppStore.getState().config?.subscriptions?.some',
    route: 'disk',
    why: '对账类：renderer 重附任务同样只在 force load 已发布后才消费 terminal success，不能把旧镜像当完成',
  },
  {
    file: 'mobile/forms/SubFormPanel.tsx',
    shape: 'useAppStore.getState().config?.subscriptions?.some',
    route: 'disk',
    why: '对账类：与桌面 `use-subscription-create-dialog-operation.ts` **同一条**判据（移动端订阅表单自持终态处置，见那份文件头注的射程自曝）。create operation succeeded 后必须确认 force load 已把原子 commit 发布到盘镜像，才可以关表、回调切 tab、清 terminal；读合成值会把一条只存在于暂存层的订阅当成已发布',
  },
];

// ─────────────── 镜像字段（servers / rules）的展示面·操作面登记表 ───────────────

/**
 * # 为什么镜像要单独一张表，而不是并进 `SITES`
 *
 * `SITES` 管的是「这个读点该看磁盘还是看合成值」，答案由**读点自己**决定。镜像上是**同一个集合的
 * 两个不同问题**，答案由**这个集合被拿去干什么**决定：
 *
 * | 读点在问什么 | 读谁 | 反过来会怎样 |
 * |---|---|---|
 * | `display`：用户**现在编辑出来**的实体集合长什么样（列表、编辑基准、下拉枚举） | `useEffectiveServers/Rules()` | 用户看不见自己刚做的编辑 ⇒ UI 撒谎 |
 * | `operation`：**后端此刻能按 id 找到 / 正在使用**的实体集合长什么样 | 裸镜像 `s.servers` / `s.rules` | staged-only 实体不在盘上，后端按 id 查不到 ⇒ 当场被拒 |
 *
 * ⇒ staged-only 实体**在列表里可见且带「待保存」标记**（判据 `stagedOnlyIds` = effective − disk），
 * **不进出口选单**。这与 pending-bar 的「N 项待保存」是同一语义面，不是新概念。
 *
 * # 为什么带 `count`
 *
 * `SITES` 的粒度是 `(文件, 形态)`：同形态两处读点会归成一行。对 `.config` 那张表无所谓（同形态同去向），
 * 对镜像**不成立** —— 同一个文件里「渲染列表」与「喂给后端的 id 集」可以写成一模一样的形态却分属两面
 * （`WgDialog` 就有两处同形态读点）。计数让「悄悄多加一处同形态读点」也转红。
 */
type Surface = 'display' | 'operation' | 'derive';

interface MirrorSite {
  readonly file: string;
  readonly shape: string;
  /** 该 (文件, 形态) 在树上的读点条数。 */
  readonly count: number;
  readonly surface: Surface;
  /**
   * 为什么归这一面。
   * `operation` 必须点名它喂的那条立即腿（按 id / 切节点 / 起核 / 对账 / 镜像自身）；
   * `display` 必须说清它渲染或编辑的是什么。
   */
  readonly why: string;
}

const MIRROR_SITES: readonly MirrorSite[] = [
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: "useAppStore.setState((state)=>{constcurrent=plane==='dns'?st…",
    count: 1,
    surface: 'operation',
    why: '镜像自身：失败回滚读取最新磁盘 route/dns 规则镜像，按引用身份仅恢复本次乐观 next，保留后来更新；不得以 effective 暂存值回写磁盘镜像。',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: "useAppStore.setState((state)=>{constcurrent=plane==='dns'?st…",
    count: 1,
    surface: 'operation',
    why: '镜像自身：移动失败回滚读取最新磁盘 route/dns 规则镜像，按引用身份仅恢复本次乐观 next，保留后来更新；不得整表恢复旧 prev 或烧入 effective 暂存值。',
  },
  {
    file: "mobile/MeasurementLabel.tsx",
    shape: "useAppStore(state=>state.config?.servers.find(server=>server…",
    count: 1,
    surface: 'operation',
    why: "对账类：显示实体仍读 effective；磁盘节点仅用于与测量身份对账，暂存编辑不得获得旧数值，订阅暂停只认已保存订阅。",
  },
  {
    file: "mobile/use-qualified-latencies.ts",
    shape: "useAppStore(state=>state.config?.servers)",
    count: 1,
    surface: 'operation',
    why: "对账类：排序资格与已保存节点逐字节对账，暂存同 id 修改不能继承历史 RTT；展示集合由 effective 入参提供。",
  },
  {
    file: "components/screens/nodes/NodesBatchBar.tsx",
    shape: "useAppStore(state=>state.servers)",
    count: 1,
    surface: 'operation',
    why: "按 id 删除对账：批量删除只允许后端保存节点，保护订阅节点，不能把暂存集合当可删除事实。",
  },
  {
    file: "components/screens/nodes/use-node-deletion.ts",
    shape: "useAppStore.getState().servers",
    count: 1,
    surface: 'operation',
    why: "按 id 删除对账：提交前核已保存节点所有权，订阅节点不可由暂存编辑绕过保护。",
  },
  {
    file: "mobile/nodes/node-deletion.ts",
    shape: "useAppStore.getState().servers",
    count: 1,
    surface: 'operation',
    why: "按 id 删除对账：移动删除同样以磁盘订阅所有权作准入，不依据 effective 暂存变化。",
  },

  {
    file: 'mobile/use-mobile-speed-test.ts',
    shape: 'useAppStore.getState().servers',
    count: 1,
    surface: 'operation',
    why: '测量回执写延迟前复核请求目标仍在后端按 id 寻址的磁盘节点集合中；effective 暂存可见对象不能证明该测量目标仍实际存在。',
  },
  {
    file: 'mobile/forms/WarpPanel.tsx',
    shape: 'useAppStore.getState().servers',
    count: 1,
    surface: 'operation',
    why: '与后端对账：WARP 新增写入确认后的读回凭据与稳定 id，只认 loadConfig 更新的磁盘镜像；暂存节点不能作为保存成功收据',
  },
  // ── 派生层自身 ──
  {
    file: 'store/app-store.ts',
    shape: "useAppStore((s)=>effectiveCollection('servers',s.servers,ent…",
    count: 1,
    surface: 'derive',
    why: 'useEffectiveServers 本体：它就是把磁盘镜像与 staged 条目合成的那一层',
  },
  {
    file: 'store/app-store.ts',
    shape: "useAppStore((s)=>plane==='dns'?effectiveCollection('dnsRules…",
    count: 1,
    surface: 'derive',
    why: 'useEffectiveRules 本体：按 plane 在 trafficRules / dnsRules 两个独立集合上合成 staged 条目',
  },

  // ── 操作面：后端按 id 查盘 / 运行核当前在用 ──
  {
    file: 'App.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '按 id 下发：喂 api.server.tailscaleStateExists(ids)，后端按 id 去磁盘 state 目录查「登录过没」，盘上没有的 id 无从查起',
  },
  {
    file: 'mobile/app-wiring.ts',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '按 id 下发（与 App.tsx 那条同一件事的移动端一侧）：喂 api.server.tailscaleStateExists(ids)，后端按 id 去磁盘 state 目录查「登录过没」，盘上没有的 id 无从查起',
  },
  {
    file: 'components/dialogs/TsLoginDialog.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '按 id 下发：planTsLoginSubmit 判完就直接 api.server.add/update 落盘并起登录核（该腿恒绕过暂存），基准必须是盘上那份',
  },
  {
    file: 'components/dialogs/TsLoginDialog.tsx',
    shape: 'useAppStore.getState().servers.find',
    count: 1,
    surface: 'operation',
    why: '与后端对账：保存后按 id 从磁盘镜像读回名称，确认它确实落盘；不能用 effective 暂存值冒充保存成功',
  },
  {
    file: 'components/dialogs/TsLoginDialog.tsx',
    shape: 'useAppStore.getState().servers.some',
    count: 1,
    surface: 'operation',
    why: '主连接持有该节点时用户确认断开后、停核前复核该节点仍在磁盘镜像中；确认等待期间节点可能被删除，随后的换号按 id 寻址后端，effective 暂存集合不能证明后端仍有对象（同 TsSettingsPanel 那条）。',
  },
  {
    file: 'components/dialogs/ts-logout-confirm.ts',
    shape: 'useAppStore.getState().servers.some',
    count: 1,
    surface: 'operation',
    why: '桌面主连接持有该节点时用户确认断开后的第二次按 id 登出前复核该节点仍在磁盘镜像中；确认等待期间节点可能被删除，effective 暂存集合不能证明后端仍有对象（与 TsSettingsPanel 那条逐字同一件事）。',
  },
  {
    file: 'shared/vpn/VpnAuthForm.tsx',
    shape: 'useAppStore((state)=>state.servers.find((server)=>server.id=…',
    count: 1,
    surface: 'operation',
    why: '运行核当前在用：认证 challenge 与 submit/cancel 都由后端按 serverId 关联当前运行快照；标题必须从同一磁盘镜像解析名称，不能显示尚未应用的暂存改名',
  },
  {
    file: 'components/layout/PendingChangesBar.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：pendingDiff 的节点 id 来自后端（startup_snapshot ↔ 磁盘），名字必须在同一侧解析，否则条上会出现盘上不存在的名字',
  },
  {
    file: 'mobile/MobilePendingBar.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与桌面待应用条共用 pendingNodeGroups：节点 id 来自后端 pendingDiff，名字在同一磁盘镜像解析',
  },
  {
    file: 'components/layout/StatusBar.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '运行核当前在用：解析 selectedServerId 指向的出口节点，与同屏的出口 IP / 延迟 / 状态点同一语义面（选节点恒走 W-1 直落盘）',
  },
  {
    file: 'components/screens/home/HomeScreen.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '切节点（W-1 立即腿）：出口选单点下去就是 api.server.switch(id)，后端按 id 在磁盘 servers 里查不到即拒；同一集合还喂全量测速的候选 id',
  },
  {
    file: 'components/screens/shared/use-switch-node.ts',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '切节点（W-1 立即腿）本体：首页出口选单与节点页卡片共用这一条，`api.server.switch(id)` 的后端按 id 在磁盘 servers 里查不到即拒 —— 拿合成值取名会让 toast 报出一个后端根本不认的节点',
  },
  {
    file: 'components/screens/home/TsExitWarning.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '运行核当前在用：判的是当前出口那个 TS 节点有没有配出口设备，并与活态 peers 对照（W-2），喂合成值会让警示与活态永久打架',
  },
  {
    file: 'components/screens/home/MeshTunnelHealth.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '运行核当前在用：判的是当前出口那个组网节点的隧道通不通，三个信号面（TS 末帧 / OVPN / OC 事件）全部由后端按 serverId 关联**运行核**的快照 —— 拿合成值取节点会让「尚未应用的暂存节点」去对一份运行核的帧，两边永久错位（同 TsExitWarning 的 W-2 理由）',
  },
  {
    file: 'components/screens/nodes/NodesScreen.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：**只**用来算 staged-only 差集的磁盘侧（stagedOnlyIds 的第二个入参），不参与渲染集合本身',
  },
  {
    file: 'mobile/nodes/MobileNodesScreen.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：**只**用来算 staged-only 差集的磁盘侧（stagedOnlyIds 的第二个入参），与桌面节点屏同一条腿',
  },
  {
    file: 'mobile/home/MobileHomeScreen.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：**只**用来算 staged-only 差集的磁盘侧（stagedOnlyIds 的第二个入参），与移动端节点屏逐字同一条腿',
  },
  {
    file: 'mobile/nodes/node-deletion.ts',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '删除腿的**磁盘侧**：喂 partitionNodeDeleteRoutes（后端按 id 查盘）与 fallbackExitAfterDelete（兜底出口必须存在于盘上），与桌面 use-node-deletion 的 diskServers 逐字同一条',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore((s)=>s.rules)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：流量平面的磁盘镜像，算 staged-only 差集（stagedOnlyIds 的第二个入参）。DNS 平面另有一处同职读点（s.dnsRules），不在本扫描器的形态集内',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore.getState().rules',
    count: 1,
    surface: 'operation',
    why: '镜像自身：平面开关乐观更新的回滚基准（与桌面同形）',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: "useEffectiveRules('route')",
    count: 1,
    surface: 'display',
    why: '流量分段的规则列表本体',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: "useEffectiveRules('dns')",
    count: 1,
    surface: 'display',
    why: 'DNS 分段的规则列表本体',
  },
  {
    file: 'mobile/screens/rules/RulesScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '规则目标节点名与应用策略节点名的映射（纯渲染，不喂任何按 id 查盘的调用）',
  },
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: "useAppStore((s)=>(plane==='dns'?s.dnsRules:s.rules))",
    count: 1,
    surface: 'operation',
    why: '与后端对账：当前 plane 的 staged-only 差集磁盘入参；两个规则集合均按自身 id 对账',
  },
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: 'useAppStore.getState().rules',
    count: 1,
    surface: 'operation',
    why: '镜像自身：平面开关乐观更新的回滚基准；排序已改为 routeRuleOrder / dnsRuleOrder 独立本地顺序，不再搬动共享规则镜像',
  },
  {
    file: 'App.tsx',
    shape: 'useAppStore.getState().servers.map',
    count: 1,
    surface: 'operation',
    why: '按 id 下发（测速中断后「继续」的续测集过滤）：喂 api.server.speedTest(ids)，后端按 id 在磁盘 servers 里查不到即判「请求了但配置里查无此节点」；且测速本就只能测**运行核/磁盘上**的节点，暂存未落盘的节点连入池都谈不上，用合成值过滤等于放一批必然缺席的 id 下去',
  },

  // ── 展示面：用户现在编辑出来的那份 ──
  {
    file: 'components/dialogs/TsLoginDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '组网 TAB 默认名称候选判据：包含可见的 staged 节点，仅取 name 判断占用，不提供后端操作 id',
  },
  {
    file: 'components/dialogs/ImportDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '导入的单例槽判据（admitMeshSingletons）：漏掉暂存节点就能再导一个 WARP/TS，重放后配置非法',
  },
  {
    file: 'components/dialogs/NodeDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '编辑基准 + 单例槽判据：读盘的话暂存过的节点再打开显示的是改前旧值',
  },
  {
    file: 'components/dialogs/RuleDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '规则目标下拉的节点枚举：选中只写进本条规则，不触发任何按 id 查盘的后端调用',
  },
  {
    file: 'components/dialogs/RuleDialog.tsx',
    shape: 'useEffectiveRules(plane)',
    count: 1,
    surface: 'display',
    why: '外层取编辑基准（暂存过的规则再打开必须显示暂存后的值）；差集那处已随删除腿抽进 lib/use-rule-delete.ts',
  },
  // 2026-09-13（批 10）：移动端规则表单。与上面那条桌面弹窗**同一件事的另一端** ——
  // 同一个编辑基准、同一条理由，只是呈现层重写。两条各自登记是因为登记粒度是「文件 + 形态」。
  {
    file: 'mobile/forms/RuleFormPanel.tsx',
    shape: 'useEffectiveRules(plane)',
    count: 1,
    surface: 'display',
    why: '取编辑基准：暂存过的规则再打开必须显示暂存后的值（同桌面 RuleDialog），读盘会把用户刚改的那一版显示成旧的',
  },
  {
    file: 'mobile/forms/RuleFormPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '「目标出站」候选与 DNS 出口候选的节点集合：这是一份给用户**挑**的列表，必须含暂存里新增的节点，否则刚加的节点在规则表单里选不到',
  },
  // 2026-07-30：删除腿抽成 `useRuleDelete`（列表行内垃圾桶 + 规则弹窗 footer 共用），
  // staged-only 差集的两个入参跟着搬过来 —— 它们是那条腿自己的判据，不是调用方的关切。
  {
    file: 'lib/use-rule-delete.ts',
    shape: 'useEffectiveRules(plane)',
    count: 1,
    surface: 'display',
    why: '删除腿 staged-only 差集的 effective 侧判据：问的是「用户现在这套规则里，哪几条盘上还没有」',
  },
  {
    file: 'components/dialogs/RulePickDialog.tsx',
    shape: 'useEffectiveRules()',
    count: 1,
    surface: 'display',
    why: '「加入已有规则」的候选枚举：列的是用户现在这套规则（暂存中新建的也必须能当追加目标），选中后写的仍是整条规则、不按 id 查盘',
  },
  {
    file: 'components/RuleSubjectMenuItems.tsx',
    shape: 'useEffectiveRules()',
    count: 1,
    surface: 'display',
    why: '菜单排序判据（谁会先命中该域名）+ 追加腿的编辑基准；基准不同源会让追加从盘上旧值起算，把暂存中的编辑吞掉',
  },
  {
    // 移动端连接屏（批 13）：上面那两条（`RulePickDialog` 的候选枚举 + `RuleSubjectMenuItems` 的
    // 排序判据与编辑基准）在触屏上是同一个屏里的两张面板，故只有一处读点。
    file: 'mobile/connections/MobileConnectionsScreen.tsx',
    shape: 'useEffectiveRules()',
    count: 1,
    surface: 'display',
    why: '「加入规则」那条链的候选枚举 + 菜单排序判据 + 追加腿的编辑基准；基准不同源会让追加从盘上旧值起算，把暂存中的编辑吞掉',
  },
  {
    file: 'mobile/home/MobileHomeScreen.tsx',
    shape: 'useEffectiveRules()',
    count: 1,
    surface: 'display',
    why: '首页「给这个主机加一条规则」面板：与桌面 RuleSubjectMenuItems 同一条依据 —— 覆盖提示与追加候选都要列用户现在这套规则（暂存中新建的也必须能当追加目标），追加腿的编辑基准同源，否则会从盘上旧值起算、把暂存中的编辑吞掉',
  },
  {
    file: 'lib/use-rule-delete.ts',
    shape: "useAppStore((s)=>(plane==='dns'?s.dnsRules:s.rules))",
    count: 1,
    surface: 'operation',
    why: '与后端对账：删除腿的 staged-only 差集磁盘入参（盘上没有这条 ⇒ 删除改走撤销条目）',
  },
  {
    file: 'components/dialogs/TsSettingsDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 2,
    surface: 'display',
    why: '两处：外层取编辑基准（提交腿走暂存，基准不同源会让第二次编辑从盘上旧值起算）+ 表单里算 staged-only 差集的 effective 侧',
  },
  {
    file: 'components/dialogs/TsSettingsDialog.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：登出腿（block 策略）的 staged-only 差集磁盘入参',
  },
  {
    file: 'components/dialogs/WarpDialog.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: '与后端对账：applyWarpLicense / update 两条 block 腿的 staged-only 差集磁盘入参',
  },
  {
    file: 'components/dialogs/WarpDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '编辑基准 + WARP 单例槽判据：含暂存节点更保守（暂存里已有 WARP 就不再发远端注册，W-3 不可逆）',
  },
  {
    file: 'components/dialogs/WgDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 2,
    surface: 'display',
    why: '两处：表单里的组网单例槽判据 + 外层的编辑基准，同为「用户现在看到的节点集」',
  },
  {
    file: 'components/dialogs/MeshJoinDialog.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '组网接入选择器的 Tailscale/WARP 状态映射与对应管理动作，必须包含尚未应用的暂存编辑',
  },
  {
    file: 'components/screens/app-policy/AppPolicyScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '应用策略 pill 上的目标节点名映射（纯渲染，不喂任何按 id 查盘的调用）',
  },
  {
    file: 'components/screens/nodes/NodesScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '节点列表本体 —— 「列表不回显 staged 编辑」这条缺口在本屏的落点',
  },
  {
    file: 'mobile/nodes/MobileNodesScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '移动端节点列表本体：与桌面同一条口径 —— staged-only 节点在列表里可见并带「待保存」角标，但不进出口',
  },
  {
    file: 'mobile/home/MobileHomeScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '移动端首页的节点身份与节点选择器：与移动端节点屏同一条口径（staged-only 可见且带「待保存」角标），两屏读同一个基准才不会对「有哪些节点」给出两种答案',
  },
  // ── 移动端表单宿主（2026-09-06 批 2）。四处都取 effective，理由逐条与桌面同形腿一致 ──
  {
    file: 'mobile/forms/NodeFormPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '编辑基准 + 前置代理候选 + 组网单例闸门的判据面：单例槽必须含暂存节点（否则暂存了一个 WARP 还能再建第二个，重放后配置非法），与 NodeDialog 的 useEffectiveServers 同一条',
  },
  {
    file: 'mobile/forms/ImportFormPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '单例槽判据必须含暂存节点（admitMeshSingletons 的第二个入参），与 ImportDialog 逐字同一条',
  },
  {
    file: 'mobile/forms/TaildropPanel.tsx',
    shape: 'useEffectiveServers().find',
    count: 1,
    surface: 'display',
    why: '按 id 选取界面当前节点，含暂存编辑。',
  },
  {
    file: 'mobile/forms/TaildropPanel.tsx',
    shape: 'useAppStore((s)=>observedTailscaleForNode(iosObservedTailsca…',
    count: 1,
    surface: 'operation',
    why: '与已保存节点核对系统隧道的只读文件计数和能力，防止暂存改动继承旧节点的状态。',
  },
  {
    file: 'mobile/forms/TsExitPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '按 id 取那个 tailscale 节点作编辑基准：staged 里改过的 tailscaleSettings 必须回显，否则一次「选出口」会把上一次未保存的编辑覆盖掉（与 TsSettingsDialog 的 effectiveServers 同一条）',
  },
  {
    file: 'mobile/forms/TsExitPanel.tsx',
    shape: 'useAppStore((s)=>observedTailscaleForNode(iosObservedTailsca…',
    count: 1,
    surface: 'operation',
    why: '与已保存节点核对系统隧道的出口候选；暂存修改的节点不能继承旧身份的 peer。',
  },
  /* ── 移动端组网三张表（2026-09-06 批 3）。读点的选择逐条与桌面同形腿一致 ── */
  {
    file: 'mobile/forms/MeshJoinPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '入口分流的**判据**面：两个托管服务按「槽位占没占」映射到编辑/设置或注册/登录。必须含暂存节点：暂存了一个 WARP 却仍显示「新建」，用户点进去会撞上提交侧的单例闸，而入口刚刚告诉他这里是空的（与桌面 MeshJoinDialog 的 useEffectiveServers 逐字同一条）',
  },
  {
    file: 'mobile/forms/WgPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '编辑基准 + 前置代理候选 + 组网单例闸门的判据面（粘贴 Cloudflare .conf 是那道闸最真实的旁路腿）；与桌面 WgDialog 的 useEffectiveServers 逐字同一条',
  },
  {
    file: 'mobile/forms/WarpPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '编辑基准（findWarpNode）+ 前置代理候选 + registerWarpIfSlotFree 的判据面：单例槽必须含暂存节点，否则暂存了一个 WARP 还会去 Cloudflare 再注册一台（远端副作用，本地拦不回来）',
  },
  {
    file: 'mobile/forms/WarpPanel.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: 'staged-only 差集的**磁盘镜像**一侧（stagedOnlyIds 的第二个入参）：applyWarpLicense 与 update 都是后端**按 id** 去改一台已注册设备/远端账户等级，盘上没有这个 id 就没有作用对象（与桌面 WarpDialog 的 diskServers 逐字同一条）',
  },
  {
    file: 'mobile/forms/TsSettingsPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '按协议取那个 tailscale 节点作编辑基准：staged 里改过的 tailscaleSettings 必须回显，否则一次保存会把上一次未保存的编辑覆盖掉（与 TsSettingsDialog 的 effectiveServers 同一条）',
  },
  {
    file: 'mobile/forms/TsSettingsPanel.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: 'staged-only 差集的磁盘镜像一侧：tailscaleLogout 是后端**按 id** 去清磁盘上的 TS state 目录，盘上没有这个 id 就没有对象（与 TsSettingsDialog 的 diskServers 逐字同一条）',
  },
  {
    file: 'mobile/forms/TsSettingsPanel.tsx',
    shape: 'useAppStore((s)=>{if(draft.controlUrl!==(node?.tailscaleSett…',
    count: 1,
    surface: 'operation',
    why: 'iOS 只读 peer 和文件状态须与已保存节点相符，还需排除表单内尚未提交的控制地址或凭据意图变更。',
  },
  {
    file: 'mobile/forms/TsSettingsPanel.tsx',
    shape: 'useAppStore.getState().servers.some',
    count: 1,
    surface: 'operation',
    why: '断开主核后的第二次按 id 登出前复核该节点仍在磁盘镜像中；确认等待期间节点可能被删除，effective 暂存集合不能证明后端仍有对象。',
  },
  {
    file: 'mobile/forms/TsLoginPanel.tsx',
    shape: 'useAppStore((s)=>s.servers)',
    count: 1,
    surface: 'operation',
    why: 'planTsLoginSubmit 的入参问的是「后端此刻按 id 找不找得到这个节点」——那是磁盘镜像的问题，不是展示面的问题。读 effective 会让一个只在暂存里的 TS 节点被判成「已落盘」，于是 persist 取 none，登录产物落在一个后端不认识的 id 下（与桌面 TsLoginDialog 的 useAppStore(s=>s.servers) 逐字同一条）',
  },
  {
    file: 'mobile/forms/TsLoginPanel.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '新建 TS 节点的名称候选枚举读取包含暂存编辑的可见组网集合；既有节点身份仍从磁盘镜像读取。',
  },
  {
    file: 'mobile/forms/TsLoginPanel.tsx',
    shape: 'useAppStore.getState().servers.find',
    count: 1,
    surface: 'operation',
    why: '登录前刷新对账：loadConfig 吸收读取失败，按 id 核对磁盘镜像里的认证设置后才调用 tailscaleLogin；staged 展示集合不能证明后端配置已成功回读。失败仍保留本面板已保存 id 供重试，不回滚节点。',
  },
  {
    file: 'mobile/nodes/node-deletion.ts',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '删除腿的**展示侧基准**：算 staged-only 差集的 effective 一侧，并作 fallbackExitAfterDelete 的候选池（与桌面同一条口径）',
  },
  {
    file: 'components/screens/resources/ResourcesScreen.tsx',
    shape: 'useEffectiveRules()',
    count: 1,
    surface: 'display',
    why: '资源引用徽章：哪些规则引用了该资源，问的是用户现在这套规则',
  },
  {
    file: 'components/screens/rules/NetworkProfilePanel.tsx',
    shape: "useEffectiveRules('route')",
    count: 1,
    surface: 'display',
    why: '网络场景列表的引用计数：被多少条流量规则引用，问的是用户现在这套规则（含暂存）',
  },
  {
    file: 'components/screens/rules/NetworkProfilePanel.tsx',
    shape: "useEffectiveRules('dns')",
    count: 1,
    surface: 'display',
    why: '网络场景列表的引用计数：被多少条 DNS 规则引用，问的是用户现在这套规则（含暂存）',
  },
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: 'useEffectiveRules(plane)',
    count: 1,
    surface: 'display',
    why: '规则列表本体 —— 「列表不回显 staged 编辑」这条缺口在本屏的落点',
  },
  {
    file: 'components/screens/rules/RulesScreen.tsx',
    shape: 'useEffectiveServers()',
    count: 1,
    surface: 'display',
    why: '规则目标节点名映射（纯渲染，不喂任何按 id 查盘的调用）',
  },
];

// ─────────────────────────────── 断言 ───────────────────────────────

const key = (s: { file: string; shape: string }) => `${s.file} | ${s.shape}`;

describe('守卫自检：扫到的确实是源码（防扫空 / 配平扫描被改坏 → 断言恒真）', () => {
  it('测试文件被排除在扫描面外', () => {
    expect(FILES.some((p) => /\.(test|spec)\.tsx?$/.test(p))).toBe(false);
  });

  it('配平扫描没被括号截断：已知含嵌套括号的读点必须被完整取到', () => {
    // `useAppStore((s) => s.config?.…)` 里 `.config` 在第一个 `)` **之后**；用 `[^)]*` 正则
    // 会把它切掉 ⇒ 命中数骤降而断言仍绿。这条锚点专抓那种失配。
    const found = new Set(HITS.map(key));
    expect(found.has('App.tsx | useAppStore((s)=>s.config)')).toBe(
      true
    );
    expect(found.has('store/app-store.ts | useAppStore.getState().config')).toBe(true);
  });

  it('没有人把 useAppStore 改名导入（改名即绕过整条判据面）', () => {
    for (const [f, src] of SOURCE) {
      expect(src, `${f} 给 useAppStore 起了别名`).not.toMatch(
        /import\s*\{[^}]*\buseAppStore\s+as\s+/
      );
    }
  });
});

describe('T1：读点全登记（新增读 config 的路径 ⇒ 必须显式选一个去向）', () => {
  it('树上扫到的每一个 (文件, 形态) 都在登记表里', () => {
    const registered = new Set(SITES.map(key));
    const unregistered = [...new Set(HITS.map(key))].filter((k) => !registered.has(k)).sort();
    expect(
      unregistered,
      `以下读点未登记 —— 展示可编辑实体的一律改读 useEffectiveConfig，确需看磁盘的补进 SITES：\n${unregistered.join('\n')}`
    ).toEqual([]);
  });

  it('登记表里没有陈旧行（登记了却在树上找不到）', () => {
    const found = new Set(HITS.map(key));
    const stale = SITES.map(key).filter((k) => !found.has(k)).sort();
    expect(stale, `以下登记已陈旧（读点被删/已改读 effectiveConfig），删掉：\n${stale.join('\n')}`).toEqual(
      []
    );
  });
});

describe('T3：转换面真的在源码里（防登记表被整体降级成 disk 后本守卫空跑）', () => {
  const consumers = [...SOURCE].filter(([, src]) => /\buseEffectiveConfig\s*\(/.test(src));

  it('有一批展示点真的改读了 effectiveConfig', () => {
    expect(
      consumers.length,
      'useEffectiveConfig 的消费者掉到 10 个以下 —— 要么被批量退回读裸 config，要么派生层被绕过'
    ).toBeGreaterThan(10);
  });

  it('每个消费者都从 @/store/app-store 取它（不得各自复刻一份 replay）', () => {
    for (const [f, src] of consumers) {
      expect(src, `${f} 没从 app-store import useEffectiveConfig`).toMatch(
        /import\s*\{[^}]*\buseEffectiveConfig\b[^}]*\}\s*from\s*'(?:@\/store|\.\/|\.\.\/store)[^']*app-store'/
      );
    }
  });

  it('派生层单点：全仓只有 app-store 定义 effectiveConfigOf', () => {
    const definers = [...SOURCE].filter(([, src]) => /function\s+effectiveConfigOf\b/.test(src));
    expect(definers.map(([f]) => f)).toEqual(['store/app-store.ts']);
  });
});

describe('M1：镜像读点全登记（含条数 —— 同形态多加一处也要说话）', () => {
  const actual = new Map<string, number>();
  for (const h of MIRROR_HITS) actual.set(key(h), (actual.get(key(h)) ?? 0) + 1);

  it('树上扫到的每一个 (文件, 形态) 都在登记表里', () => {
    const registered = new Set(MIRROR_SITES.map(key));
    const unregistered = [...actual.keys()].filter((k) => !registered.has(k)).sort();
    expect(
      unregistered,
      `以下镜像读点未登记 —— 渲染/编辑基准改读 useEffectiveServers()/useEffectiveRules()，\n` +
        `喂给「后端按 id 查盘」的集合保留裸镜像并补进 MIRROR_SITES：\n${unregistered.join('\n')}`
    ).toEqual([]);
  });

  it('登记表里没有陈旧行', () => {
    const stale = MIRROR_SITES.map(key)
      .filter((k) => !actual.has(k))
      .sort();
    expect(stale, `以下登记已陈旧（读点被删/改形态），删掉：\n${stale.join('\n')}`).toEqual([]);
  });

  it('登记的条数与树上一致', () => {
    const drift = MIRROR_SITES.filter((s) => actual.get(key(s)) !== s.count).map(
      (s) => `${key(s)}：登记 ${s.count}，实际 ${actual.get(key(s)) ?? 0}`
    );
    expect(
      drift,
      '同形态的读点数变了 —— 新增的那处属于哪一面必须显式判一次，不能搭旧行的便车'
    ).toEqual([]);
  });
});

describe('M2：两面各自说得出因由，且形态与面结构一致', () => {
  it('形态即面：useEffective* 不得记成 operation，裸镜像不得记成 display', () => {
    const wrong = MIRROR_SITES.filter((s) =>
      /^useEffective/.test(s.shape) ? s.surface === 'operation' : s.surface === 'display'
    ).map(key);
    expect(
      wrong,
      '读的是哪一份是结构事实，不能靠登记表的一句话改写：展示面必须真的调 useEffectiveServers/Rules()'
    ).toEqual([]);
  });
});

describe('M3：两个锚点（改错了这两处，上面的表格式断言仍会绿）', () => {
  it('出口选单所在的 HomeScreen 读的是磁盘镜像', () => {
    const row = MIRROR_SITES.find((s) => s.file === 'components/screens/home/HomeScreen.tsx');
    expect(row?.surface, '出口选单一旦读 effective，staged-only 节点就会进选单 → 切过去被后端拒').toBe(
      'operation'
    );
  });

  it('节点列表所在的 NodesScreen 有一处展示面读点', () => {
    const rows = MIRROR_SITES.filter(
      (s) => s.file === 'components/screens/nodes/NodesScreen.tsx' && s.surface === 'display'
    );
    expect(rows.length, '节点列表退回读磁盘镜像 = 用户看不见自己刚做的编辑').toBe(1);
  });

  it('`selectedServerId` 不在本判据面内，是因为它恒不入暂存（这条事实本身要有门）', () => {
    // 镜像有三个字段，本守卫只扫 servers / rules。第三个 `selectedServerId` 走 W-1 绕过腿
    // （BYPASS_TABLE 的 switchServer），永远不会有 staged 条目改它 ⇒ 镜像 ≡ 磁盘 ≡ effective，
    // 三者恒等就没有「该读哪一份」可判。这条前提一旦被摘掉，本守卫会漏掉一整个字段。
    expect(
      isBypassedConfigKey('selectedServerId'),
      'selectedServerId 不再绕过暂存 ⇒ 它的读点也要按展示面/操作面分类，本守卫的判据面必须扩到它'
    ).toBe(true);
  });
});

describe('T5：整份 state 别名不得成为隐形读点', () => {
  it('别名扫描器仍有命中（锚点：TsLoginDialog 的收尾 effect）', () => {
    expect(ALIASES.length, '别名扫描器归零 = 正则失配或该形态已消失，两者都要人看一眼').toBeGreaterThan(0);
  });

  it('拿到整份 state 的别名都没有从它读 config（读了就绕过了本守卫）', () => {
    for (const a of ALIASES) {
      const src = SOURCE.get(a.file)!;
      expect(
        src,
        `${a.file}:${a.line} 的 \`${a.name}\` 是整份 state 别名，从它读 config 会绕过判据面；改用 getEffectiveConfig() 或直接 useAppStore.getState().config`
      ).not.toMatch(new RegExp(`\\b${a.name}\\s*\\??\\.\\s*config\\b`));
    }
  });
});

// The publisher now prepares raw mirrors before it can advance publication state.
// Its spread no longer reads .servers/.rules inside a scanner call; guard that
// producer's real AST/dataflow here instead of retaining a fictional MIRROR_SITES row.
type PublicationNode = Record<string, unknown>;
function publicationNodes(value: unknown): PublicationNode[] {
  if (!value || typeof value !== 'object') return [];
  if (Array.isArray(value)) return value.flatMap(publicationNodes);
  const node = value as PublicationNode;
  return [node, ...Object.entries(node)
    .filter(([key]) => !['loc', 'extra', 'leadingComments', 'trailingComments', 'innerComments'].includes(key))
    .flatMap(([, child]) => publicationNodes(child))];
}
function publicationShape(value: unknown): string {
  function clean(input: unknown): unknown {
    if (Array.isArray(input)) return input.map(clean);
    if (!input || typeof input !== 'object') return input;
    return Object.fromEntries(Object.entries(input as PublicationNode)
      .filter(([key]) => !['start', 'end', 'loc', 'extra', 'leadingComments', 'trailingComments', 'innerComments'].includes(key))
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([key, child]) => [key, clean(child)]));
  }
  return JSON.stringify(clean(value));
}

const rawPublicationUpdate = `useAppStore.setState((state) => {
    const observed = state.iosObservedTailscaleStatuses;
    return {
      ...projection,
      configPublication: { epoch, reason, serial: publication.serial },
      iosObservedTailscaleStatuses: observed && configCanonicalText(observed.config) === configCanonicalText(config)
        ? { ...observed, config } : null,
    };
  })`;

function rawPublicationIsConnected(source: string): boolean {
  const body = parse(source, { sourceType: 'module', plugins: ['typescript'] }).program.body;
  const nodes = publicationNodes(body);
  const named = (node: unknown, name: string) => {
    const value = node as PublicationNode | null;
    return value?.type === 'Identifier' && value.name === name;
  };
  const functions = (name: string) => body.filter((node) => node.type === 'FunctionDeclaration' && node.id?.name === name);
  for (const name of ['prepareConfigPublication', 'publishConfig', 'pumpConfigRefresh']) {
    if (nodes.filter((node) => node.type === 'FunctionDeclaration' && named(node.id, name)).length !== 1
      || nodes.some((node) => node.type === 'VariableDeclarator' && named(node.id, name))) return false;
    if (nodes.some((node) => ['FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression'].includes(String(node.type))
      && (node.params as unknown[]).some((parameter) => named(parameter, name)))) return false;
  }
  const prepare = functions('prepareConfigPublication');
  const publish = functions('publishConfig');
  const pump = functions('pumpConfigRefresh');
  if (prepare.length !== 1 || publish.length !== 1 || pump.length !== 1) return false;
  const expression = (text: string) => {
    const statement = parse(`const expected = ${text};`, { sourceType: 'module', plugins: ['typescript'] }).program.body[0];
    return statement.type === 'VariableDeclaration' ? statement.declarations[0].init : null;
  };
  const same = (node: unknown, text: string) => publicationShape(node) === publicationShape(expression(text));
  // Intentionally a bounded contract for the current implementation, not a JS
  // interpreter: only these directly executed statement lists are supported.
  // Descendant-call presence cannot prove execution or exclude mutating calls.
  const sameStatements = (actual: unknown, text: string) => {
    const expected = parse(`async function expected() { ${text} }`, { sourceType: 'module', plugins: ['typescript'] }).program.body[0];
    return expected.type === 'FunctionDeclaration'
      && publicationShape(actual) === publicationShape(expected.body.body);
  };
  if (prepare[0].type !== 'FunctionDeclaration' || !sameStatements(prepare[0].body.body, `
    if (!config || typeof config !== 'object' || Array.isArray(config)) {
      throw configRefreshError('CONFIG_REFRESH_INVALID_RESPONSE');
    }
    const projection = {
      config,
      servers: config.servers ?? [], selectedServerId: config.selectedServerId,
      rules: config.trafficRules ?? config.policyRules ?? config.customRules ?? [],
      dnsRules: config.dnsRules ?? [],
    };
    if (!Array.isArray(projection.servers) || !Array.isArray(projection.rules) || !Array.isArray(projection.dnsRules)
      || (projection.selectedServerId != null && typeof projection.selectedServerId !== 'string')) {
      throw configRefreshError('CONFIG_REFRESH_INVALID_RESPONSE');
    }
    return projection;
  `)) return false;
  if (publish[0].type !== 'FunctionDeclaration' || !sameStatements(publish[0].body.body, `
    const publication = { config, epoch, reason, serial: ++publicationSerial };
    configReadGeneration.published();
    ${rawPublicationUpdate};
    return publication;
  `)) return false;

  const prepareNodes = publicationNodes(prepare[0]);
  const projections = prepareNodes.filter((node) => node.type === 'VariableDeclarator' && named(node.id, 'projection'));
  if (projections.length !== 1 || !same(projections[0].init, `({
    config,
    servers: config.servers ?? [], selectedServerId: config.selectedServerId,
    rules: config.trafficRules ?? config.policyRules ?? config.customRules ?? [],
    dnsRules: config.dnsRules ?? [],
  })`)) return false;
  if (prepare[0].type !== 'FunctionDeclaration' || prepare[0].params.length !== 1 || !named(prepare[0].params[0], 'config')) return false;
  const returns = prepareNodes.filter((node) => node.type === 'ReturnStatement');
  if (returns.length !== 1 || !named(returns[0].argument, 'projection')) return false;
  if (publish[0].type !== 'FunctionDeclaration') return false;
  const parameters = publish[0].params;
  if (parameters.length !== 4 || !named(parameters[0], 'config') || !named(parameters[1], 'epoch')
    || !named(parameters[2], 'reason') || parameters[3].type !== 'AssignmentPattern'
    || !named(parameters[3].left, 'projection') || !same(parameters[3].right, 'prepareConfigPublication(config)')) return false;
  const publishNodes = publicationNodes(publish[0]);
  const setters = publishNodes.filter((node) => node.type === 'CallExpression' && same(node.callee, 'useAppStore.setState'));
  if (setters.length !== 1 || !same(setters[0], rawPublicationUpdate)) return false;
  const pumpNodes = publicationNodes(pump[0]);
  if (pump[0].type !== 'FunctionDeclaration') return false;
  const launches = pump[0].body.body.filter((statement) => statement.type === 'ExpressionStatement'
    && statement.expression.type === 'UnaryExpression' && statement.expression.operator === 'void'
    && statement.expression.argument.type === 'CallExpression'
    && statement.expression.argument.callee.type === 'ArrowFunctionExpression'
    && statement.expression.argument.callee.async);
  if (launches.length !== 1) return false;
  const launch = launches[0];
  if (launch.type !== 'ExpressionStatement' || launch.expression.type !== 'UnaryExpression'
    || launch.expression.argument.type !== 'CallExpression'
    || launch.expression.argument.callee.type !== 'ArrowFunctionExpression'
    || launch.expression.argument.callee.body.type !== 'BlockStatement') return false;
  const executedTries = launch.expression.argument.callee.body.body.filter((statement) => statement.type === 'TryStatement');
  const tries = pumpNodes.filter((node) => node.type === 'TryStatement');
  if (tries.length !== 1 || executedTries.length !== 1 || !Object.is(tries[0], executedTries[0])) return false;
  const statements = ((tries[0].block as PublicationNode).body as PublicationNode[]);
  const publicationStatement = statements.findIndex((statement) => statement.type === 'VariableDeclaration'
    && (statement.declarations as PublicationNode[]).some((declaration) => named(declaration.id, 'publication')));
  // No extra call (Object.assign, alias mutator, helper, etc.) can be inserted
  // between acquiring raw config, preparing its mirrors and publishing them.
  if (publicationStatement < 0 || !sameStatements(statements.slice(0, publicationStatement + 1), `
    const config = await api.config.get();
    if (!current()) return;
    const projection = prepareConfigPublication(config);
    if (!current()) return;
    if (session.scope === 'main') await hydrateStagedConfig(config, current);
    if (!current()) return;
    refreshNeeded = false;
    publicationStarted = true;
    const publication = publishConfig(config, flight.epoch, reason, projection);
  `)) return false;
  const declarations = statements.filter((node) => node.type === 'VariableDeclaration')
    .flatMap((node) => node.declarations as PublicationNode[]);
  const binding = (name: string, text: string) => {
    const found = declarations.filter((node) => named(node.id, name));
    return found.length === 1 && same(found[0].init, text);
  };
  if (!binding('config', 'await api.config.get()')
    || !binding('projection', 'prepareConfigPublication(config)')
    || !binding('publication', 'publishConfig(config, flight.epoch, reason, projection)')) return false;
  // These must be the bindings on the executed GET branch, in that order, not an
  // unused helper or a second shadowed projection with a reassuring name.
  const names = declarations.map((node) => (node.id as PublicationNode).name);
  if (!(names.indexOf('config') < names.indexOf('projection') && names.indexOf('projection') < names.indexOf('publication'))) return false;
  for (const name of ['config', 'projection', 'publication']) {
    if (pumpNodes.filter((node) => node.type === 'VariableDeclarator' && named(node.id, name)).length !== 1) return false;
  }
  const calls = pumpNodes.filter((node) => node.type === 'CallExpression');
  for (const callee of ['prepareConfigPublication', 'publishConfig', 'api.config.get']) {
    if (calls.filter((node) => same(node.callee, callee)).length !== 1) return false;
  }
  // Do not allow an intervening reassignment or property mutation to change raw
  // config/projection provenance after the structurally checked declarations.
  const protectedNodes = [...prepareNodes, ...publishNodes, ...pumpNodes];
  for (const node of protectedNodes) {
    const target = node.type === 'AssignmentExpression' ? node.left
      : node.type === 'UpdateExpression' || (node.type === 'UnaryExpression' && node.operator === 'delete') ? node.argument : null;
    if (publicationNodes(target).some((part) => named(part, 'config') || named(part, 'projection'))) return false;
  }
  // No extra top-level duplicate helper can satisfy the named checks above.
  return nodes.length > 0;
}

describe('M4：权威 raw config 投影与实际 publication 的 AST 接线', () => {
  const source = readFileSync(join(SRC, 'store/app-store.ts'), 'utf8');
  it('GET 的同一 raw config 经预校验投影到实际发布，保留 legacy rules 回退', () => {
    expect(rawPublicationIsConnected(source)).toBe(true);
  });
  it('拒绝 effective 来源、缺失镜像、断线 helper、覆盖和旁路发布', () => {
    const mutations = [
      source.replace('servers: config.servers ?? []', 'servers: getEffectiveConfig().servers ?? []'),
      source.replace('rules: config.trafficRules ?? config.policyRules ?? config.customRules ?? []', 'rules: config.trafficRules ?? []'),
      source.replace('dnsRules: config.dnsRules ?? [],', ''),
      source.replace('return projection;', 'return { ...projection, config: getEffectiveConfig() };'),
      source.replace('projection = prepareConfigPublication(config)', 'projection = getEffectiveConfig()'),
      source.replace('...projection,\n      configPublication:', '...getEffectiveConfig(),\n      configPublication:'),
      source.replace('...projection,\n      configPublication:', '...projection,\n      config: getEffectiveConfig(),\n      configPublication:'),
      source.replace('const config = await api.config.get();', 'const config = getEffectiveConfig();'),
      source.replace('const projection = prepareConfigPublication(config);', 'const projection = prepareConfigPublication(getEffectiveConfig());'),
      source.replace('publishConfig(config, flight.epoch, reason, projection)', 'publishConfig(config, flight.epoch, reason, getEffectiveConfig())'),
      source.replace('const projection = prepareConfigPublication(config);', 'const projection = prepareConfigPublication(config); projection.servers = getEffectiveConfig().servers;'),
      source.replace('function prepareConfigPublication(', 'function unusedPrepareConfigPublication('),
      source.replace(rawPublicationUpdate, rawPublicationUpdate.replace('useAppStore.setState(', 'unusedSetState(')),
      source.replace('void (async () => {', 'const unusedRead = (async () => {').replace('  })();\n}\n\n/** One listener', '  });\n}\n\n/** One listener'),
      source.replace('const config = await api.config.get();', 'const prepareConfigPublication = getEffectiveConfig; const config = await api.config.get();'),
      source.replace(rawPublicationUpdate, `const unusedPublish = () => { ${rawPublicationUpdate}; }`),
      source.replace(
        'const projection = prepareConfigPublication(config);',
        'const projection = prepareConfigPublication(config); Object.assign(projection, { servers: getEffectiveConfig().servers });',
      ),

    ];
    for (const mutation of mutations) {
      expect(mutation).not.toBe(source);
      expect(rawPublicationIsConnected(mutation)).toBe(false);
    }
  });
});


// Finite source evidence for the four saved-candidate operation reads.
function diskOperationReadsOwned(source: string, operation: 'impact-version-fence' | 'host-retry-fence'): boolean {
  const nodes = publicationNodes(parse(source, { sourceType: 'module', plugins: ['typescript', 'jsx'] }));
  const named = (node: unknown, name: string) => {
    const value = node as PublicationNode | null;
    return value?.type === 'Identifier' && value.name === name;
  };
  const statements = (text: string) => {
    const fn = parse(`async function contract() { ${text} }`, { sourceType: 'module', plugins: ['typescript', 'jsx'] }).program.body[0];
    return fn.type === 'FunctionDeclaration' ? fn.body.body : [];
  };
  const same = (value: unknown, text: string) => publicationShape(value) === publicationShape(statements(text));
  const expression = (value: unknown, text: string) => {
    const statement = statements(`const expected = ${text};`)[0];
    return statement?.type === 'VariableDeclaration'
      && publicationShape(value) === publicationShape(statement.declarations[0].init);
  };
  const calleePath = (value: unknown): string | null => {
    const node = value as PublicationNode | null;
    if (node?.type === 'Identifier') return String(node.name);
    if (node?.type !== 'MemberExpression' || node.computed || (node.property as PublicationNode)?.type !== 'Identifier') return null;
    const owner = calleePath(node.object);
    return owner ? `${owner}.${String((node.property as PublicationNode).name)}` : null;
  };
  const handlers = nodes.filter(node => node.type === 'VariableDeclarator' && named(node.id, 'onApply'));
  if (operation === 'host-retry-fence' && handlers.length !== 1) return false;
  const scoped = operation === 'host-retry-fence' ? publicationNodes(handlers[0].init) : nodes;
  const calls = scoped.filter(node => node.type === 'CallExpression').map(node => calleePath(node.callee))
    .filter((path): path is string => path !== null && path.startsWith('api.'));
  const allowed = operation === 'impact-version-fence' ? ['api.proxy.cancelRuntimeImpact']
    : ['api.proxy.applyPendingChanges', 'api.proxy.retryRuntimePersistence', 'api.proxy.cancelRuntimeImpact'];
  if (calls.length === 0 || calls.some(path => !allowed.includes(path))
    || scoped.some(node => node.type === 'VariableDeclarator' && calleePath(node.init)?.startsWith('api.'))) return false;
  if (operation === 'impact-version-fence') {
    const current = nodes.filter(node => node.type === 'FunctionDeclaration' && named(node.id, 'currentVersion'));
    const hook = nodes.filter(node => node.type === 'FunctionDeclaration' && named(node.id, 'useImpactConfirmation'));
    if (current.length !== 1 || hook.length !== 1 || !same((current[0].body as PublicationNode).body, `
      const config = useAppStore.getState().config;
      return config === null ? null : configBaseVersion(config);
    `)) return false;
    const body = (hook[0].body as PublicationNode).body as PublicationNode[];
    const declarations = body.filter(node => node.type === 'VariableDeclaration').flatMap(node => node.declarations as PublicationNode[]);
    if (declarations.filter(node => named(node.id, 'config') && expression(node.init, 'useAppStore((state) => state.config)')).length !== 1) return false;
    const effects = body.filter(node => node.type === 'ExpressionStatement' && named((node.expression as PublicationNode)?.callee, 'useEffect'));
    if (effects.length !== 1 || !same(effects, `
      useEffect(() => {
        if (prompt && (entries !== prompt.draft || currentVersion() !== prompt.version
          || !status?.running || status.mainGeneration !== prompt.generation)) {
          setPrompt(null);
          void api.proxy.cancelRuntimeImpact(prompt.token).catch(() => null);
        }
      }, [prompt, entries, config, status]);
    `)) return false;
    const offer = declarations.filter(node => named(node.id, 'offer'));
    if (offer.length !== 1) return false;
    const writes = publicationNodes(offer[0].init).filter(node => node.type === 'CallExpression' && named(node.callee, 'setPrompt'));
    return writes.length === 1 && expression(writes[0], `setPrompt({
      token: receipt.impactConfirmation, coreImpacts: receipt.coreImpacts ?? [],
      hostEffects: receipt.hostEffectPreviews ?? [], generation: generation as number,
      draft: useStagedConfigStore.getState().entries, version: currentVersion()
    })`);
  }
  const handler = handlers[0].init as PublicationNode;
  const body = (handler.body as PublicationNode).body as PublicationNode[];
  const declarations = body.filter(node => node.type === 'VariableDeclaration').flatMap(node => node.declarations as PublicationNode[]);
  const candidate = declarations.filter(node => named(node.id, 'hostCandidate'));
  const sameCandidate = declarations.filter(node => named(node.id, 'sameHostCandidate'));
  if (candidate.length !== 1 || sameCandidate.length !== 1
    || !expression(candidate[0].init, `hostRetry ? { draft: useStagedConfigStore.getState().entries, config: useAppStore.getState().config } : null`)
    || !expression(sameCandidate[0].init, `() => hostCandidate !== null
      && useStagedConfigStore.getState().entries === hostCandidate.draft
      && useAppStore.getState().config === hostCandidate.config`)) return false;
  const tries = body.filter(node => node.type === 'TryStatement');
  if (tries.length !== 1) return false;
  const executed = (tries[0].block as PublicationNode).body as PublicationNode[];
  const guardAt = executed.findIndex(node => node.type === 'IfStatement' && expression(node.test, 'hostRetry && !sameHostCandidate()'));
  const resultAt = executed.findIndex(node => node.type === 'VariableDeclaration'
    && (node.declarations as PublicationNode[]).some(declaration => named(declaration.id, 'result')));
  if (guardAt < 0 || resultAt <= guardAt || !same([executed[guardAt]], `
    if (hostRetry && !sameHostCandidate()) {
      request.awaitingReply = false;
      setApply({ ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
        reason: null, reconciling: !!initial.coreRecovery });
      return;
    }
  `)) return false;
  const impact = executed.filter(node => node.type === 'IfStatement' && expression(node.test, "result.status === 'impactConfirmationRequired'"));
  if (impact.length !== 1) return false;
  const impactBody = (impact[0].consequent as PublicationNode).body as PublicationNode[];
  const fence = impactBody.filter(node => node.type === 'IfStatement' && expression(node.test, 'hostRetry && !sameHostCandidate()'));
  if (fence.length !== 1 || !same(fence, `
    if (hostRetry && !sameHostCandidate()) {
      if (result.impactConfirmation) void api.proxy.cancelRuntimeImpact(result.impactConfirmation).catch(() => null);
      setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotConflict'), reconciling: !!initial.coreRecovery });
      return;
    }
  `)) return false;
  return scoped.filter(node => expression(node, 'useAppStore.getState().config')).length === 2;
}

describe('T6：保存候选磁盘读点只服务原 operation fence', () => {
  it('四登记均为 operation，并追到实际版本/同对象 fence 与有限 API', () => {
    const rows = SITES.filter(site => site.operation !== undefined);
    for (const row of rows) {
      expect(diskOperationReadsOwned(readFileSync(join(SRC, row.file), 'utf8'), row.operation!)).toBe(true);
    }
  });
  it('impact 版本 fence 不能改展示源、漏订阅、丢版本或新增 API', () => {
    const source = readFileSync(join(SRC, 'components/dialogs/use-impact-confirmation.ts'), 'utf8');
    for (const [before, after] of [
      ['const config = useAppStore.getState().config;', 'const config = getEffectiveConfig();'],
      ['configBaseVersion(config)', 'configBaseVersion(other)'],
      ['[prompt, entries, config, status]', '[prompt, entries, status]'],
      ['version: currentVersion()', 'version: null'],
      ['const config = useAppStore.getState().config;', 'api.config.get(); const config = useAppStore.getState().config;'],
    ]) {
      expect(source.split(before)).toHaveLength(2);
      expect(diskOperationReadsOwned(source.replace(before, after), 'impact-version-fence')).toBe(false);
    }
  });
  it('两宿主不能错接 effective、异对象、错 draft 或隐藏 config API', () => {
    for (const path of ['components/layout/PendingChangesBar.tsx', 'mobile/MobilePendingBar.tsx']) {
      const source = readFileSync(join(SRC, path), 'utf8');
      const handlers = publicationNodes(parse(source, { sourceType: 'module', plugins: ['typescript', 'jsx'] }))
        .filter(node => node.type === 'VariableDeclarator' && (node.id as PublicationNode)?.name === 'onApply');
      expect(handlers).toHaveLength(1);
      const handler = handlers[0].init as PublicationNode;
      const start = handler.start as number, end = handler.end as number;
      const body = source.slice(start, end);
      for (const [before, after] of [
        ['config: useAppStore.getState().config } : null', 'config: getEffectiveConfig() } : null'],
        ['useAppStore.getState().config === hostCandidate.config', 'useAppStore.getState().config === other.config'],
        ['useStagedConfigStore.getState().entries === hostCandidate.draft', 'useStagedConfigStore.getState().entries !== hostCandidate.draft'],
        ['const hostCandidate =', 'api.config.get(); const hostCandidate ='],
      ]) {
        expect(body.split(before)).toHaveLength(2);
        const mutation = source.slice(0, start) + body.replace(before, after) + source.slice(end);
        expect(diskOperationReadsOwned(mutation, 'host-retry-fence')).toBe(false);
      }
    }
  });
});
