/**
 * 托盘浮层「活性」接线守卫 —— A1 / A3 / A5 / A6 的**接线形态**锁。
 *
 * 为什么必须是源码结构守卫：这一批修的缺陷全都不在算法里，而在**调用点**。
 *  - A3：`labels.ts` 曾是模块级 `const LANG = resolveLang()`，解析逻辑一直是对的，
 *    但浮层 warm WebView 隐藏后仍可保留 120s ⇒ 改语言不能靠等待回收重建才生效。
 *    逻辑单测无论怎么写都全绿，缺陷照旧。
 *  - A5：`speedTestableIds` 一直存在且有单测，浮层就是不调它，自己只测 `selectedId` 一个节点。
 *  - A6：`notifyDesktop` 存在、`desktopNotifications` 开关存在，浮层就是不同步、不发。
 *  - A1：两个入口整个不存在。
 * 都是「谓词/出口在，调用点没用」——沿用本仓既有守卫模式（`nodes-speedtest-wiring.test.ts`、
 * `store/latency-wiring-invariants.test.ts`、`i18n/locale-parity.test.ts`）。
 *
 * 守的是**形态**不是措辞：断言的都是「哪条腿调了哪个函数 / 传了什么参数」这类结构事实。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const read = (rel: string): string =>
  readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

/**
 * 去注释后的源码 —— 所有断言都跑在它上面。两个方向都必要：本仓注释习惯逐字引用「被替换掉的旧形态」
 * （这里就有 `const LANG = resolveLang()`、`running ? 'ok' : 'idle'`），扫原文会被自己的说明文字误伤；
 * 反过来，只在注释里提一句 `speedTestableIds` 就能让 `toContain` 变绿 —— 那是假绿。
 * `[^:]` 前瞻避免把 `https://` 当行注释切掉。
 */
function code(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');
}

/** 语言的**活性状态**自 2026-07-31 起住在共享的 aux i18n 里（浮层与更新弹窗同一份），故一并扫。 */
const AUX = code(read('../i18n/auxiliary.ts'));
const MENU = code(read('./TrayMenu.tsx'));
const LABELS = code(read('./labels.ts'));

describe('A1：托盘缺的两项入口真实存在且真实接线', () => {
  // 通道名自 2026-07-29 起一律取自 `IPC_CHANNELS`（G11 收编托盘那 7 条命令），故下面按常量名断言。
  // 值与 Rust 函数名是否仍相等由 G11 的跨语言腿守，本文件只管「这条腿接了没」。
  it('「打开设置」走 tray_show_main 并带白名单目标屏参数', () => {
    // 光有按钮不算：没有 screen 参数它就只是第二个「打开主窗口」。
    expect(MENU).toMatch(
      /invoke\(\s*IPC_CHANNELS\.TRAY_SHOW_MAIN\s*,\s*\{\s*screen:\s*'settings'\s*\}/,
    );
  });

  it('「检查更新」走后端共享命令，而不是前端另拼一条链', () => {
    expect(MENU).toContain('invoke<boolean>(IPC_CHANNELS.TRAY_CHECK_UPDATE)');
    // 前端自己拼 update_popup_show 就得自备 currentVersion，会与启动期自动检查读出不同值。
    expect(MENU, '不得在浮层里另起一条弹窗链').not.toContain('update_popup_show');
  });

  it('检查更新有互斥闸（连点会并发发多次出站请求）', () => {
    expect(MENU).toMatch(/if\s*\(checking\)\s*return;/);
    expect(MENU).toContain('disabled={checking}');
  });

  it('检查失败不得显示成「已是最新」（B5 反伪造）', () => {
    // 结构判据：catch 分支必须写失败态，不能写 latest；渲染层再把两个稳定状态分别映射到 i18n 键。
    const start = MENU.indexOf('const checkUpdate');
    expect(start).toBeGreaterThan(-1);
    const body = MENU.slice(start, MENU.indexOf('\n  };', start));
    const catchIdx = body.indexOf('} catch {');
    expect(catchIdx).toBeGreaterThan(-1);
    const catchBody = body.slice(catchIdx);
    expect(catchBody).toContain("setUpdateResult('failed')");
    expect(catchBody, 'catch 腿里不得写成 latest').not.toContain("setUpdateResult('latest')");
    expect(MENU).toMatch(/updateResult === 'latest'[\s\S]{0,120}t\('tray\.upToDate'\)/);
    expect(MENU).toMatch(/:\s*t\('tray\.updateCheckFailed'\)/);
  });

  it('检查结果留在按钮右侧，不得再用提示条撑高菜单', () => {
    const start = MENU.indexOf('const checkUpdate');
    const body = MENU.slice(start, MENU.indexOf('\n  };', start));
    expect(body).not.toContain("setNotice(t('tray.checkingUpdate'))");
    expect(body).not.toContain("setNotice(t('tray.upToDate'))");
    expect(body).not.toContain("setNotice(t('tray.updateCheckFailed'))");
    expect(MENU).toContain('className={`tray-update-result');
    expect(MENU).toContain("aria-label={checking ? t('tray.checkingUpdate') : undefined}");
  });
});

describe('A3：浮层语言必须 live（warm WebView 存活期间不重载）', () => {
  it('labels 导出刷新出口，且语言是可刷新的模块状态、不是模块级 const', () => {
    expect(LABELS).toMatch(/export\s+(?:const|function)\s+refreshTrayLang\b/);
    // 被修掉的原形态：一次求值、终生不变。
    expect(LABELS, '语言不得退回模块级 const（改语言要重启才生效）').not.toMatch(
      /const\s+LANG\s*=\s*resolveLang\(\)/
    );
    // 活性状态住在 aux i18n 里：`let lang` + `refresh()` 重新赋值。两条都要，缺一即回归成快照。
    expect(AUX).toMatch(/let\s+lang\s*=\s*resolveAuxLanguage\(\)/);
    expect(AUX).toMatch(/refresh\(\)\s*\{[\s\S]{0,200}lang\s*=\s*resolveAuxLanguage\(\)/);
  });

  it('t() 读的是当前语言变量（而不是被闭包捕获的快照）', () => {
    // `bundles[lang][...]` —— 每次调用现读 `lang`。若有人改成在 createAuxI18n 里先
    // `const b = bundles[lang]` 再闭包捕获，语言切换就再也传不进来，本条转红。
    expect(AUX).toMatch(/bundles\[lang\]\[/);
    expect(AUX, 'bundle 不得在建实例时被闭包捕获成快照').not.toMatch(
      /const\s+\w+\s*=\s*bundles\[lang\]\s*;/
    );
  });

  it('浮层语言解析每次重读 localStorage（不缓存 choice）', () => {
    // 主窗改语言只写 localStorage + 后端 config；浮层若缓存了 choice，refresh() 就成了空转。
    expect(AUX).toMatch(/function\s+resolveAuxLanguage\(\)[\s\S]{0,400}localStorage\.getItem\(/);
  });

  it('浮层在配置变更与获焦两处都重解析语言', () => {
    // 只挂一处不够：configChanged 可能在浮层隐藏期间投递，获焦腿是兜底。
    const hits = MENU.match(/refreshTrayLang\(\)/g) ?? [];
    expect(hits.length, '至少 hydrate + onFocus 两处').toBeGreaterThanOrEqual(2);
    expect(MENU).toContain('setLang(refreshTrayLang())');
  });
});

describe('A5：托盘测速 = 全量，且与首页/节点页同一条过滤线', () => {
  it('把 Core 回执和已保存的接管方式交给共享测速判定', () => {
    // 平台和接管方式的行为用例在 domain/speed-testable-ids.test.ts。
    expect(MENU).toMatch(
      /speedTestableIds\(servers,\s*desktopSpeedTestCaps\(proxyStatus,\s*config\?\.proxyModeType\)\)/,
    );
  });

  it('不得退回「只测当前选中节点」', () => {
    // 这正是被修的原形态：`const target = servers.find(s => s.id === selectedId)` → speedTest([target.id])。
    expect(MENU).not.toMatch(/speedTest\(\s*target\s*\?/);
    expect(MENU).not.toMatch(/api\.server\.speedTest\(\s*\)/);
  });

  it('空集不发请求，且给出提示（不空跑）', () => {
    const start = MENU.indexOf('const onSpeedTest');
    const body = MENU.slice(start, MENU.indexOf('\n  };', start));
    expect(body).toMatch(/ids\.length\s*===\s*0/);
    // 空集腿必须在 return 之前落一条 notice —— 静默 return 会让用户读作「按钮坏了」。
    const guard = body.slice(body.indexOf('ids.length === 0'));
    expect(guard.slice(0, guard.indexOf('}'))).toContain('setNotice');
  });
});

describe('A6：托盘桌面通知（开关同步 + FakeIP 纠正告知）', () => {
  it('hydrate 把 desktopNotifications 开关同步进本窗 JS 堆', () => {
    // 托盘窗与主窗不共享模块实例：App.tsx 那次同步只作用于主窗，缺这行则浮层通知无视用户的关闭设置。
    expect(MENU).toContain('setDesktopNotificationsEnabled(cfg.desktopNotifications)');
  });
});
