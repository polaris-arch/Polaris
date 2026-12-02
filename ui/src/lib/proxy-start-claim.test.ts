/**
 * 起核认领闸门单测 —— 锁死「提权门两码只报一遍，且无人 await 的入口不得因此变静默」。
 *
 * 两个方向的失效都要钉住（缺一即半个门）：
 *  - 抑制不足 ⇒ 退回双报（事件腿 + await 腿各弹一次，NOT_INSTALLED 更是三重）；
 *  - 抑制过度 ⇒ 托盘 / 启动自动连接 / switchMode 去抖重启这些**没人 await** 的入口失败后完全静默
 *    （真机反馈「点了没反应」，正是第二批要修的病）。
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { proxyErrorReason } from '@/domain/proxy-error-text';

// 认领态（`inFlight` / `claimedUntil`）是模块级单例。每个用例通过
// `vi.resetModules()` + 动态 import 取独立实例，避免跨用例共享状态。
let withProxyStartClaim: typeof import('./proxy-start-claim')['withProxyStartClaim'];
let isProxyStartClaimed: typeof import('./proxy-start-claim')['isProxyStartClaimed'];

describe('withProxyStartClaim / isProxyStartClaimed（起核认领闸门）', () => {
  beforeEach(async () => {
    vi.resetModules();
    ({ withProxyStartClaim, isProxyStartClaimed } = await import('./proxy-start-claim'));
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('无人认领时不认领 —— 托盘/自动连接入口必须落在这一态（否则事件腿静默）', () => {
    expect(isProxyStartClaimed()).toBe(false);
  });

  it('调用在飞期间即认领（覆盖「事件早于 promise 落定到达」的顺序）', async () => {
    let seen: boolean | undefined;
    await withProxyStartClaim(async () => {
      seen = isProxyStartClaimed();
    });
    expect(seen).toBe(true);
  });

  it('落定后宽限期内仍认领（覆盖「事件晚于 promise reject 到达」的顺序）', async () => {
    await expect(
      withProxyStartClaim(() => Promise.reject(new Error('HELPER_GATE_ABORTED')))
    ).rejects.toThrow('HELPER_GATE_ABORTED');
    // reject 落定的一瞬间 depth 已归零，此刻仍认领 = 宽限尾巴生效；没有它这里就漏 ⇒ 双报。
    expect(isProxyStartClaimed()).toBe(true);
    vi.advanceTimersByTime(1999);
    expect(isProxyStartClaimed()).toBe(true);
  });

  it('resolve 路径同样留宽限尾巴', async () => {
    await withProxyStartClaim(async () => 'ok');
    expect(isProxyStartClaimed()).toBe(true);
  });

  it('宽限期过后解除认领 —— 认领不得长期挂住（否则后续托盘失败被永久吞掉）', async () => {
    await withProxyStartClaim(async () => {});
    vi.advanceTimersByTime(2001);
    expect(isProxyStartClaimed()).toBe(false);
  });

  it('透传 resolve 值与 reject —— 发起方仍靠 await 腿自己 catch 并提示', async () => {
    await expect(withProxyStartClaim(async () => 42)).resolves.toBe(42);
    const boom = new Error('boom');
    await expect(withProxyStartClaim(() => Promise.reject(boom))).rejects.toBe(boom);
  });
});

/* ────────────────────────────────────────────────────────────────────────────
 * 消费面守卫
 *
 * 上面那组只能证明闸门本身对，证明不了**发起方真的在认领**。本仓 vitest 是 node 环境（无 jsdom/
 * testing-library），组件渲染不了；若哪天有人把 `withProxyStartClaim` 那层包裹删掉，上面 6 条
 * 会全绿而双报缺陷复活（射程 ≠ 批次范围）。故补一条扫源码的守卫，把「任何 `startProxy()` 调用
 * 必须被认领包裹」这条结构约束钉死。
 *
 * **扫描面是整个 `ui/src`，不是单个 HomeScreen.tsx**：早先只扫 HomeScreen 一个文件，对**那一个**
 * 文件有牙 —— 但新增组件（快连卡片 / 命令面板 / 托盘浮层）里再写一处 `startProxy()`，守卫压根看不见
 * ⇒ 那条腿未认领 ⇒ 双报复活。守卫的射程必须等于约束的射程，而不是等于「当初写它时恰好有的那个文件」。
 * ──────────────────────────────────────────────────────────────────────────── */

/**
 * 去注释后再扫 —— 守卫针对的是**代码**，注释里讲解这条约束（HomeScreen / proxy-start-claim.ts 里
 * 就在讲）不该算违规。
 *
 * **为什么是字符扫描而不是两条正则**：`/\/\*[\s\S]*?\*\//g` 不认字符串边界，会把**字符串字面量里的**
 * `/*` 当成注释起点，非贪婪吃到下一个 `*​/` —— 中间夹着的真代码被一并删掉 ⇒ 违规从此看不见（假阴性，
 * 守卫恒绿）。本扫描器带一个「是否在字符串里」的状态位，只摘代码位置上的注释。
 * 失败方向刻意选「响」而非「哑」，理由同 `settings-logic.test.ts` 的同名函数。
 */
function stripComments(src: string): string {
  let out = '';
  let quote: string | null = null; // 当前所处字符串的引号（' " `）；null = 在代码里
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    const next = src[i + 1];
    if (quote !== null) {
      if (c === '\\') {
        out += c + (next ?? ''); // 转义对整体保留，避免 \" 被误判为字符串结束
        i += 2;
        continue;
      }
      if (c === quote) quote = null;
      out += c;
      i++;
      continue;
    }
    if (c === '"' || c === "'" || c === '`') {
      quote = c;
      out += c;
      i++;
      continue;
    }
    if (c === '/' && next === '*') {
      const end = src.indexOf('*/', i + 2);
      i = end === -1 ? src.length : end + 2;
      out += ' '; // 留一个空白，避免把注释两侧的 token 粘成一个
      continue;
    }
    if (c === '/' && next === '/') {
      const end = src.indexOf('\n', i + 2);
      i = end === -1 ? src.length : end;
      out += ' ';
      continue;
    }
    out += c;
    i++;
  }
  return out;
}

/** 认领包裹的容错形（允许空白/换行差异，但要求确实是「包住 startProxy() 调用」）。 */
const WRAPPED = /withProxyStartClaim\(\s*\(\s*\)\s*=>\s*startProxy\(\s*\)\s*\)/g;

/** 裸起核调用。`store` 里的**声明**（`startProxy: () => Promise<void>` / `startProxy: async () =>`）
 *  形态是 `startProxy:`，不匹配本式 —— 守的是**调用点**，不是定义点。 */
const CALL = /startProxy\(\s*\)/;

describe('消费面守卫 —— 发起方必须认领', () => {
  it('ui/src 内任何 startProxy() 调用一律经 withProxyStartClaim 包裹', async () => {
    const fs = await import('node:fs');
    const path = await import('node:path');
    const { fileURLToPath } = await import('node:url');

    // `ui/src` 根（本文件在 `ui/src/lib/`）。
    const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
    // 扫描根漂走时必须**红**，而不是静静扫了个空 —— 扫不到源码的守卫形同虚设。
    expect(fs.existsSync(root)).toBe(true);

    /**
     * 递归收集 `ui/src` 下的生产 `.ts(x)`（相对 root 的路径）。
     * 排除 `*.test.ts(x)` / `*.spec.ts(x)`：测试里的违规样本是**字符串字面量 / 正则**
     * （stripComments 摘不掉），扫它等于自己判自己违规。
     */
    const collect = (dir: string): string[] =>
      fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
        const full = path.join(dir, e.name);
        if (e.isDirectory()) return collect(full);
        if (!/\.tsx?$/.test(e.name) || /\.(test|spec)\.tsx?$/.test(e.name)) return [];
        return [path.relative(root, full)];
      });

    const scanned = collect(root);

    // ── 扫描面自检（非空 + 不缩水）──
    // 光 `> 0` 挡得住「全塌」，挡不住「递归被改坏只剩顶层」：故同时钉住**必扫锚点**。
    expect(scanned.length).toBeGreaterThanOrEqual(30);
    // 锚点 = 当前唯一的起核发起方所在文件（在子目录里，递归一断它就消失）+ 闸门自身所在文件。
    expect(scanned).toEqual(
      expect.arrayContaining([
        path.join('components', 'screens', 'home', 'HomeScreen.tsx'),
        path.join('lib', 'proxy-start-claim.ts'),
      ]),
    );

    const files = scanned.map((rel) => ({
      rel,
      code: stripComments(fs.readFileSync(path.join(root, rel), 'utf8')),
    }));

    // 前提自检：本守卫的整个意义建立在「仓里确实存在起核调用」之上。全仓一处调用都扫不到 =
    // 要么调用被挪去了扫描面外，要么 CALL 式失配 —— 两种都必须响，不能静静判「无违规」。
    expect(files.filter((f) => CALL.test(f.code)).length).toBeGreaterThan(0);

    // 把合规写法整段摘掉后，全仓不得再有裸的 startProxy() —— 既拦「包裹被删」，
    // 也拦「在任何新文件里新增了一处没包的调用」。
    const offenders = files
      .filter((f) => CALL.test(f.code.replace(WRAPPED, '')))
      .map((f) => f.rel);
    expect(offenders).toEqual([]);
  });

  it('守卫本身有牙：裸调用判违规、包裹后放行', () => {
    // 反向自检 —— 防止 stripComments 写过头（把源码吃空）或 WRAPPED 写太宽（把裸调用也摘掉）导致恒绿。
    expect(CALL.test(stripComments('await startProxy();').replace(WRAPPED, ''))).toBe(true);
    expect(
      CALL.test(stripComments('await withProxyStartClaim(() => startProxy());').replace(WRAPPED, '')),
    ).toBe(false);
    // 注释里的调用不算违规；**字符串里的 `/*` 不得吃掉后面的真代码**（旧正则版正是栽在这里）。
    expect(CALL.test(stripComments('// await startProxy();'))).toBe(false);
    expect(CALL.test(stripComments('const s = "/*"; await startProxy(); const e = "*/";'))).toBe(true);
  });
});

/* ────────────────────────────────────────────────────────────────────────────
 * 两条出口成对守卫
 *
 * 事件腿对一个码写了 `if (isProxyStartClaimed()) return;`，等于承诺「认领期内由发起方的 await 腿报」。
 * 那个承诺只有在 await 腿真的为同一个码写了分支时才成立：否则认领期内两条腿都不出专属文案，
 * 用户看到的是通用的「启动失败，请检查服务器配置」。反过来，await 腿报了而事件腿不让位 ⇒ 一次
 * 失败两条提示。故两张表按码对拍，新增一个让位的码时缺任一半都红。
 * ──────────────────────────────────────────────────────────────────────────── */

/** 事件腿里「认领期内让位」的码：顶层 `if (data.errorCode === …) {` 段内出现 `isProxyStartClaimed()`。 */
function claimGatedCodes(routingSource: string): string[] {
  const code = stripComments(routingSource);
  return code
    .split('\n  if (data.errorCode ===')
    .slice(1)
    .filter((segment) => segment.includes('isProxyStartClaimed()'))
    .flatMap((segment) => {
      const condition = segment.slice(0, segment.indexOf('{'));
      return [...condition.matchAll(/'([A-Z][A-Z0-9_]*)'/g)].map((m) => m[1]!);
    });
}

/** Home 连接按钮 await 腿（起核认领点之后的 catch，到通用兜底为止）里专门处理的码。 */
function homeAwaitLeg(homeSource: string): string | null {
  const code = stripComments(homeSource);
  const from = code.indexOf('withProxyStartClaim(() => startProxy())');
  const to = code.indexOf("t('errors.startupFailed')", from);
  return from < 0 || to < 0 ? null : code.slice(from, to);
}

describe('两条出口成对守卫 —— 事件腿让位的码，await 腿必须自己报', () => {
  /** 事件腿让位、而桌面 Home 的 await 腿结构上收不到的码（逐条写清为什么）。 */
  const NOT_ON_DESKTOP_HOME: Record<string, string> = {
    // 只由 Android 原生账本发出；移动端发起方走 `runWrite` 自己的失败回显。
    ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED: 'Android 专有',
  };

  async function sources(): Promise<{ routing: string; home: string }> {
    const fs = await import('node:fs');
    const path = await import('node:path');
    const { fileURLToPath } = await import('node:url');
    const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
    return {
      routing: fs.readFileSync(path.join(root, 'domain', 'proxy-error-routing.ts'), 'utf8'),
      home: fs.readFileSync(
        path.join(root, 'components', 'screens', 'home', 'HomeScreen.tsx'),
        'utf8',
      ),
    };
  }

  it('取材自检：两个切片都非空，且合成样本上分得清让位与不让位', async () => {
    const { routing, home } = await sources();
    expect(claimGatedCodes(routing).length).toBeGreaterThanOrEqual(4);
    expect(homeAwaitLeg(home)?.length ?? 0).toBeGreaterThan(200);
    const sample = [
      'function f() {',
      "  if (data.errorCode === 'A_CODE' || data.errorCode === 'B_CODE') {",
      '    if (isProxyStartClaimed()) return;',
      '  }',
      "  if (data.errorCode === 'C_CODE') {",
      '    toast.error(x);',
      '  }',
      "  // if (data.errorCode === 'D_CODE') { if (isProxyStartClaimed()) return; }",
      '}',
    ].join('\n');
    expect(claimGatedCodes(sample)).toEqual(['A_CODE', 'B_CODE']);
    expect(homeAwaitLeg('const x = 1;')).toBeNull();
  });

  it('事件腿让位的每个码，Home 的 await 腿都有专属分支', async () => {
    const { routing, home } = await sources();
    const leg = homeAwaitLeg(home)!;
    const gated = claimGatedCodes(routing);
    expect(gated).toContain('CORE_NOT_EXECUTABLE');
    expect(gated).toContain('HELPER_CORE_MISMATCH');
    const reportsMappedReason = leg.replace(/\s+/g, ' ').trimEnd().endsWith(
      "reportConnectionFailure( action === 'stop' ? t('home.stopProxyFailed') "
      + ': proxyErrorReason({ errorCode: code as string | undefined }, key => t(key)) ??',
    );
    const unhandled = gated.filter((code) => {
      if (code in NOT_ON_DESKTOP_HOME || leg.includes(`code === ProxyErrorCode.${code}`)) return false;
      return !(code.startsWith('CORE_ADMISSION_') && reportsMappedReason
        && proxyErrorReason({ errorCode: code }, key => key)?.startsWith('helper.coreAdmission.'));
    });
    expect(
      unhandled,
      '事件腿在认领期内对这些码让位，Home 的 await 腿却没有分支 —— 认领期内用户只会看到通用的启动失败',
    ).toEqual([]);
    // 豁免表不得陈旧：点名的码必须确实仍在让位集合里。
    expect(Object.keys(NOT_ON_DESKTOP_HOME).filter((c) => !gated.includes(c))).toEqual([]);
  });

  it.each([
    'VISION_TRANSPORT_UNSUPPORTED', 'LAN_GATEWAY_FORWARDING_REQUIRED', 'LAN_GATEWAY_FORWARDING_UNCONFIRMED',
    'HELPER_CORE_REGISTRATION_UNAVAILABLE', 'HELPER_UPGRADE_REQUIRED',
  ])(
    '%s：Home 认领的 await 腿使用专属本地化映射并立即返回，事件腿不再重复报错', async (code) => {
      const { routing, home } = await sources();
      expect(claimGatedCodes(routing)).toContain(code);
      const leg = homeAwaitLeg(home)!;
      const at = leg.indexOf(`code === ProxyErrorCode.${code}`);
      expect(at).toBeGreaterThanOrEqual(0);
      const branch = leg.slice(at, leg.indexOf('return;', at) + 'return;'.length);
      expect(branch).toContain('reportConnectionFailure(proxyErrorText({ errorCode: code }, key => t(key)))');
      expect(branch.match(/reportConnectionFailure\(/g)?.length).toBe(1);
    expect(branch).not.toContain('toast.');
    expect(home).toContain("const reportConnectionFailure = (detail: string) => toast.error(");
    expect(home).toContain("t(action === 'stop' ? 'feedback.stopFailed' : 'feedback.connectionFailed'), detail");
      expect(branch).not.toContain('notifyDesktop');
      expect(branch).not.toContain('String(err)');
      expect(branch.trimEnd().endsWith('return;')).toBe(true);
    },
  );

  it('HELPER_CORE_MISMATCH：await 腿报的是本码专属文案并就此返回，不落到通用兜底', async () => {
    const { home } = await sources();
    const leg = homeAwaitLeg(home)!;
    const at = leg.indexOf('code === ProxyErrorCode.HELPER_CORE_MISMATCH');
    expect(at).toBeGreaterThanOrEqual(0);
    const branch = leg.slice(at, leg.indexOf('return;', at) + 'return;'.length);
    expect(branch).toContain("reportConnectionFailure(t('errors.helperCoreMismatch'))");
    expect(branch.match(/reportConnectionFailure\(/g)?.length).toBe(1);
    expect(branch).not.toContain('toast.');
  });

  it('CORE_NOT_EXECUTABLE：await 腿报的是本码专属文案并就此返回，不落到通用兜底', async () => {
    const { home } = await sources();
    const leg = homeAwaitLeg(home)!;
    const at = leg.indexOf('code === ProxyErrorCode.CORE_NOT_EXECUTABLE');
    expect(at).toBeGreaterThanOrEqual(0);
    const branch = leg.slice(at, leg.indexOf('return;', at) + 'return;'.length);
    expect(branch).toContain("reportConnectionFailure(t('errors.coreNotExecutable'))");
    expect(branch.match(/reportConnectionFailure\(/g)?.length).toBe(1);
    expect(branch).not.toContain('toast.');
  });
});

