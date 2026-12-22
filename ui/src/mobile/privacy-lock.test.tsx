/**
 * 移动端**隐私锁**的门（W-16）—— 本批唯一带安全语义的一批，故判据也最密。
 *
 * # 被守的三件事，以及每件事**不守**会怎样
 *
 *  A. **闲置计时真的在跑**。不守：把 `armIdlePrivacyLock` 的 `setTimeout` 那一句删掉、或让
 *     `useMobileAppWiring` 不再调它 —— 开关照常拨得动、配置照常写进去，而**什么都不会锁**。
 *     那正是本批之前的状态（当时页面上还诚实写着一句缺席说明；接线之后再退回去就是无声的谎）。
 *  B. **解锁只走后端的两个出口**（设计 §3.3）：系统认证 `privacy_authenticate`，Polaris 密码
 *     `privacy_unlock`。不守：换成一句 `setPrivacyMode(false)` —— 遮罩照常消失，而**认证从此不再发生**。
 *     2026-12（C3）起前端一处 `setPrivacyMode(false)` 都没有，解锁后由后端广播收敛进 store。
 *  C. **遮罩绕不过去**。不守：把它登记进 `back-stack`（一按返回就 dismiss = 返回键成了解锁键），
 *     或让它不再盖住底下的内容。C2 测三种形态（`system` / `password` / `none`）与 `inert`。
 *  D. 设置页不碰隐私态；立即锁定只进不出。E. 冷启动由后端判定，回前台握手只在后端确认已锁后写 store。
 *
 * # 判据面与它的**边界**（如实标注，不许把这道门说得比实际宽）
 *
 * 本仓 vitest 跑 `environment:'node'`、刻意不装 jsdom ⇒ `renderToStaticMarkup` **不跑 effect、
 * 也点不动按钮**。故：
 *  · 「函数体对不对」→ 喂假 IPC / 假计时器 / 假事件靶子**直接驱动**（最强的一档）；
 *  · 「生产真的在用它」→ AST：那个组件/hook 的体内真的有那次调用（`app-wiring.test.tsx` ⑪ 的同款
 *    手法）。两条**必须成对**：只测前者会被「函数是好的，只是没人调」骗过 —— 那正是本批之前
 *    隐私锁的实际状态（`useIdlePrivacyLock` 一直是好的，只是移动入口没人调）。
 *  · **抓不到**：真机上的手势/触点是不是真的重置了计时、遮罩在真机上是不是真的挡住了点击
 *    （静态 markup 判不了指针事件）、以及 Android 上系统截图/最近任务里的预览。
 *    那三格归真机验收，本门不假装覆盖。
 *
 * # 判据不能被自己污染
 *
 * 下面逐字写着 `setPrivacyMode` / `useDismissableLayer` 这些要断言其**不存在**的字面量。
 * 源码取材面显式排除测试文件。
 */

import { beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createElement, type ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { Browser } from '@playwright/test';
import i18next, { type i18n as I18n } from 'i18next';
import { I18nextProvider, initReactI18next } from 'react-i18next';

import * as ts from '@/test/ts-compiler';
import { setupViteBrowser } from '@/test/vite-browser.test-support';
import zhCN from '@/i18n/locales/zh-CN.json';
import enUS from '@/i18n/locales/en-US.json';

/* ── 假后端 ──────────────────────────────────────────────────────────────────
 *
 * 🔴 只对**后端边界**打桩，被测的组件 / hook / 纯函数全部是真身。上两批复审抓到的三条 major
 * 都是「把要验的东西 mock 成桩」，这里不重犯：`submitPrivacyUnlock` 与 `MobileLockOverlay`
 * 都是真的那一个。
 */
const unlockMock = vi.fn(async (_password: string) => ({ ok: true }));
const authenticateMock = vi.fn(async (_reason: string) => ({ ok: true }));
const authMethodMock = vi.fn(async () => ({ method: 'system' as const, biometry: null }));
const setPrivacyModeMock = vi.fn(async (_value: boolean) => undefined);
const getPrivacyModeMock = vi.fn(async () => false);
const openLockSettingsMock = vi.fn(async () => undefined);

vi.mock('@/ipc', () => ({
  api: {
    privacy: {
      unlock: (password: string) => unlockMock(password),
      authenticate: (reason: string) => authenticateMock(reason),
      authMethod: () => authMethodMock(),
      openLockSettings: () => openLockSettingsMock(),
    },
    config: {
      setPrivacyMode: (value: boolean) => setPrivacyModeMock(value),
      getPrivacyMode: () => getPrivacyModeMock(),
    },
  },
}));

import {
  armIdlePrivacyLock,
  lockPrivacyNow,
  MOBILE_IDLE_ACTIVITY_EVENTS,
  openLockSettings,
  PRIVACY_TOUCH_INTERVAL_MS,
  privacySettingsRows,
  confirmPrivacyLocked,
  readPrivacyAuth,
  observePrivacyResume,
  resumePrivacyLock,
  submitPrivacyUnlock,
  submitSystemUnlock,
  systemUnlockLabelKey,
  unlockOutcomeMessageKey,
  type IdleActivityTarget,
  type IdlePrivacyLockPort,
  type IdleTimers,
  type PrivacyAuth,
  type UnlockOutcome,
} from './privacy-lock';
import {
  applySecureScreen,
  hasSecureScreenBridge,
  SECURE_SCREEN_BRIDGE,
  SECURE_SCREEN_OFF,
  SECURE_SCREEN_ON,
} from './secure-screen-bridge';
import { maskRustComments } from '@/contracts/rust-source.test-support';
import { LockForm, MobileLockOverlay, type LockFormProps } from './MobileLockOverlay';
import { dismissTop, pushDismissable, useDismissableDepth, useDismissableLayer } from './back-stack';
import { useAppStore } from '@/store/app-store';
import { IDLE_PRIVACY_LOCK_MS } from '@/domain/privacy';

const HERE = dirname(fileURLToPath(import.meta.url));
const UI_SRC = join(HERE, '..');

// Run the real mobile entry, with the platform snapshots and Tauri transport supplied by the fixture.
const startupEntry = `
import { emit } from '@tauri-apps/api/event';
import { mockIPC } from '@tauri-apps/api/mocks';
import { IPC_CHANNELS } from '/src/domain/ipc-channels';
import { DEMO_CONFIG } from '/harness-fixture';
const platform = new URLSearchParams(location.search).get('os');
const test = window.__privacyStartup = {
  snapshots: [], tabs: [], exits: [], authReads: 0, authFailures: 0,
  enter: () => emit(IPC_CHANNELS.EVENT_ENTER_PRIVACY_MODE),
};
window.isTauri = true;
window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform };
if (platform === 'ios') {
  window.__polarisIosViewport = { documentId: 'privacy-startup', sequence: 1, value: {
    width: innerWidth, height: innerHeight, isPad: false, reservedRegions: [],
  } };
} else window.polarisBackNav = { postMessage: message => test.exits.push(message) };
mockIPC(async (command, payload) => {
  const ok = data => ({ success: true, data });
  switch (command) {
    case IPC_CHANNELS.CONFIG_GET_PRIVACY_MODE:
      return new Promise(resolve => test.snapshots.push((state) =>
        resolve(state === null ? { success: false, error: 'Fixture read failed' } : ok(state))));
    case IPC_CHANNELS.PRIVACY_AUTH_METHOD:
      test.authReads++;
      if (test.authFailures) { test.authFailures--; return { success: false, error: 'Fixture auth read failed' }; }
      return ok({ method: 'password', biometry: null });
    case IPC_CHANNELS.PRIVACY_UNLOCK: {
      const authenticated = payload.password === 'open';
      if (authenticated) await emit(IPC_CHANNELS.EVENT_EXIT_PRIVACY_MODE);
      return ok({ ok: authenticated });
    }
    case IPC_CHANNELS.MOBILE_SET_TAB_NAVIGATION:
      test.tabs.push(payload.visible);
      return ok({ managed: true });
    case 'plugin:app|register_listener':
      test.back = () => payload.handler.onmessage(null);
      return;
    case IPC_CHANNELS.CONFIG_GET:
      return ok({ ...DEMO_CONFIG, language: 'en-US', uiTheme: 'system', autoPrivacyMode: false });
    case IPC_CHANNELS.PROXY_GET_STATUS:
      return ok({ running: false, ...(platform === 'android' ? { builtinRuleTags: ['geosite-ads'] } : {}) });
    case IPC_CHANNELS.SUBSCRIPTION_CREATE_LIST:
    case IPC_CHANNELS.TAILDROP_TASKS:
      return ok([]);
    default:
      return ok(null);
  }
}, { shouldMockEvents: true });
await import('/src/mobile/MobileMain');
`;

interface StartupFrame {
  blocked: boolean;
  opaque: boolean;
  covered: boolean;
  name: string | null;
  controls: number;
}

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile privacy startup frames', () => {
  let browser: Browser;
  let origin: string;
  setupViteBrowser('polaris-mobile-privacy-', join(UI_SRC, '..'), {
    name: 'mobile-privacy-startup-fixture',
    resolveId(id) { if (id === '/privacy-startup.ts') return id; },
    load(id) { if (id === '/privacy-startup.ts') return startupEntry; },
    configureServer(vite) { vite.middlewares.use('/__privacy-startup', async (_req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end(await vite.transformIndexHtml('/__privacy-startup', '<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/privacy-startup.ts"></script>'));
    }); },
  }, (readyBrowser, readyOrigin) => { browser = readyBrowser; origin = readyOrigin; });

  it.each([
    ['android', 'unlocked'], ['ios', 'locked'], ['ios', 'read failure'],
  ] as const)('keeps %s neutral until the native result: %s', async (os, result) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 390, height: 844 }, hasTouch: true });
    try {
      await page.addInitScript(() => {
        const frames: StartupFrame[] = [];
        Object.assign(window, { privacyStartupFrames: frames });
        function record() {
          const host = document.querySelector('[data-mobile-layer-host]');
          if (host) {
            const shield = document.querySelector('[data-overlay="privacy-lock"]');
            frames.push({
              blocked: host.hasAttribute('inert'),
              opaque: !!shield && getComputedStyle(shield).backgroundColor.startsWith('rgb('),
              covered: !!shield && [[4, 4], [innerWidth - 4, innerHeight - 4]].every(([x, y]) =>
                shield.contains(document.elementFromPoint(x, y))),
              name: shield?.getAttribute('aria-label') ?? null,
              controls: shield?.querySelectorAll('h2, button, input').length ?? 0,
            });
          }
          requestAnimationFrame(record);
        }
        requestAnimationFrame(record);
      });
      await page.goto(`${origin}/__privacy-startup?os=${os}`);
      await page.waitForFunction('window.__privacyStartup?.snapshots.length === 1 && window.privacyStartupFrames.length >= 3');
      const pending = page.getByRole('status', { name: enUS.common.loading, exact: true });
      const lock = page.getByRole('dialog', { name: enUS.privacy.title });
      const repair = page.locator('[role="dialog"]').filter({ hasText: enUS.resources.repairBuiltinTitle });
      const resolveSnapshot = (locked: boolean | null) => page.evaluate(`window.__privacyStartup.snapshots.at(-1)(${JSON.stringify(locked)})`);
      if (result === 'read failure') {
        await resolveSnapshot(null);
        await page.waitForFunction('window.__privacyStartup.snapshots.length === 2');
      }
      const frames = await page.evaluate<StartupFrame[]>('window.privacyStartupFrames');
      expect(frames.every(({ blocked, opaque, covered, name, controls }) =>
        blocked && opaque && covered && name === enUS.common.loading && controls === 0)).toBe(true);
      expect(await page.evaluate('window.__privacyStartup.authReads')).toBe(0);
      if (os === 'android') {
        await repair.waitFor({ state: 'attached' });
        await page.keyboard.press('Escape');
        await page.waitForFunction('window.__privacyStartup.back');
        await page.evaluate('window.__privacyStartup.back()');
        expect(await page.evaluate('window.__privacyStartup.exits')).toEqual(['exit']);
        expect(await pending.isVisible()).toBe(true);
        expect(await repair.count()).toBe(1);
      } else {
        await page.waitForFunction('window.__privacyStartup.tabs.length > 0');
        expect(await page.evaluate('window.__privacyStartup.tabs.every(visible => !visible)')).toBe(true);
      }

      if (result === 'read failure') {
        // A confirmed event may show the real lock while the retry is still in flight.
        await page.evaluate('window.__privacyStartup.authFailures = 1; window.__privacyStartup.enter()');
        const retry = lock.getByRole('button', { name: enUS.common.retry });
        await retry.waitFor();
        await resolveSnapshot(false);
        await retry.tap();
      } else {
        await resolveSnapshot(result === 'locked');
      }
      await pending.waitFor({ state: 'detached' });
      if (result !== 'unlocked') {
        const password = lock.locator('[data-lock-input="privacy"]');
        await password.fill('open');
        await lock.getByRole('button', { name: enUS.privacy.unlock, exact: true }).tap();
        await lock.waitFor({ state: 'detached' });
      } else {
        expect(await page.evaluate('window.__privacyStartup.authReads')).toBe(0);
        await repair.waitFor({ state: 'visible' });
        await page.keyboard.press('Escape');
        await repair.waitFor({ state: 'detached' });
      }
      expect(await page.locator('[data-mobile-layer-host]').getAttribute('inert')).toBeNull();
      if (os === 'ios') await page.waitForFunction('window.__privacyStartup.tabs.at(-1) === true');
    } finally { await page.close(); }
  }, 15_000);
});

/* ── 取材面 ───────────────────────────────────────────────────────────────── */

/**
 * 剥注释。**这一步是判据的正确性，不是洁癖**：本批每个文件的头注里都在解释「为什么不碰
 * `setPrivacyMode`」「为什么不调 `useDismissableLayer`」—— 不剥就会把这些**反面例子**当成真实调用
 * 抓进来，于是判据对着自己的文档说明报红（`MobileSettings.test.tsx` 头注记过同一件事）。
 * **必须识别字符串**：本仓踩过一次「同时含 `*​/` 与 `/​*` 的字面量把正则版剥法带到文件末尾」。
 */
function stripComments(src: string): string {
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

/** `ui/src/mobile/settings/` 下的产品代码（**排除测试文件**，见头注「判据不能被自己污染」）。 */
function settingsSources(): { file: string; text: string }[] {
  const dir = join(HERE, 'settings');
  return readdirSync(dir)
    .filter((n) => /\.tsx?$/.test(n) && !/\.test\.tsx?$/.test(n))
    .sort()
    .map((n) => ({ file: n, text: stripComments(readFileSync(join(dir, n), 'utf8')) }));
}

const SETTINGS_SOURCES = settingsSources();

const parse = (relative: string): ts.SourceFile => {
  const abs = join(UI_SRC, relative);
  return ts.parseSourceFile(abs, readFileSync(abs, 'utf8'));
};

const synthetic = (name: string, text: string): ts.SourceFile => ts.parseSourceFile(name, text);

/* ── AST 小工具（与 `app-wiring.test.tsx` ⑪ 同一套，理由见那份头注）───────────── */

function collectNodes(root: ts.Node, pred: (n: ts.Node) => boolean): ts.Node[] {
  const out: ts.Node[] = [];
  const walk = (n: ts.Node): void => {
    if (pred(n)) out.push(n);
    ts.forEachChild(n, walk);
  };
  walk(root);
  return out;
}

function calleeNameOf(call: ts.CallExpression): string | null {
  const e = call.expression;
  if (ts.isIdentifier(e)) return e.text;
  if (ts.isPropertyAccessExpression(e) && ts.isIdentifier(e.name)) return e.name.text;
  return null;
}

const callsTo = (root: ts.Node, name: string): ts.CallExpression[] =>
  (collectNodes(root, ts.isCallExpression) as ts.CallExpression[]).filter(
    (c) => calleeNameOf(c) === name,
  );

/** 顶层函数体（`function f(){}` 与 `const f = (…) => …` 两形态）。 */
function bodyOf(sf: ts.SourceFile, name: string): ts.Node | null {
  for (const n of collectNodes(sf, ts.isFunctionDeclaration) as ts.FunctionDeclaration[]) {
    if (n.name?.text === name) return n;
  }
  for (const d of collectNodes(sf, ts.isVariableDeclaration) as ts.VariableDeclaration[]) {
    if (!ts.isIdentifier(d.name) || d.name.text !== name || !d.initializer) continue;
    if ((collectNodes(d.initializer, ts.isArrowFunction) as ts.Node[]).length > 0) return d.initializer;
  }
  return null;
}

/** `fn` 体内某个 `useEffect(…)` 的回调里调了 `callee`，且那个回调把拆卸闭包交回去了。 */
function effectInstalls(sf: ts.SourceFile, fn: string, callee: string): boolean {
  const body = bodyOf(sf, fn);
  if (body === null) return false;
  return callsTo(body, 'useEffect').some((effect) => {
    const callback = effect.arguments[0];
    if (callback === undefined) return false;
    if (callsTo(callback, callee).length === 0) return false;
    if (ts.isArrowFunction(callback) && !ts.isBlock(callback.body)) return true;
    return collectNodes(callback, ts.isReturnStatement).some(
      (r) => (r as ts.ReturnStatement).expression !== undefined,
    );
  });
}

/**
 * 取 JSX 元素（按某个 `data-*` 标记定位）上某个属性的**表达式文本**。
 *
 * 「组件体里调过那个函数」挡不住「按钮的 `onClick` 被换成 `() => undefined`」——
 * 那个函数还在文件里、还被定义着，只是**没人点得到它**（协调者实测：换掉 `onClick` 后本文件
 * 26/26 全绿）。故这里判的是那一跳属性本身。
 */
function jsxAttrText(sf: ts.SourceFile, marker: string, attribute: string): string | null {
  const elements = [
    ...(collectNodes(sf, ts.isJsxSelfClosingElement) as ts.Node[]),
    ...(collectNodes(sf, ts.isJsxOpeningElement) as ts.Node[]),
  ] as (ts.JsxSelfClosingElement | ts.JsxOpeningElement)[];
  for (const el of elements) {
    const props = el.attributes.properties.filter(ts.isJsxAttribute);
    if (!props.some((a) => a.name.getText(sf) === marker)) continue;
    const hit = props.find((a) => a.name.getText(sf) === attribute);
    if (hit === undefined) return null;
    const init = hit.initializer;
    if (init === undefined) return '';
    return ts.isJsxExpression(init) ? (init.expression?.getText(sf) ?? '') : init.getText(sf);
  }
  return null;
}

/** `fn` 体内（不限 effect）调了 `callee`。 */
function bodyCalls(sf: ts.SourceFile, fn: string, callee: string): boolean {
  const body = bodyOf(sf, fn);
  return body !== null && callsTo(body, callee).length > 0;
}

/** `fn` 体内某个 `useEffect(…)` 的回调里调了 `callee`（不要求交回拆卸闭包）。 */
function effectCallsIn(sf: ts.SourceFile, fn: string, callee: string): boolean {
  const body = bodyOf(sf, fn);
  if (body === null) return false;
  return callsTo(body, 'useEffect').some((effect) => {
    const callback = effect.arguments[0];
    return callback !== undefined && callsTo(callback, callee).length > 0;
  });
}

/**
 * `fn` 体内那条调了 `callee` 的 `useEffect` 的**依赖数组文本**（`null` = 没有那条 effect，
 * `''` = 那条 effect 压根没写依赖数组 —— 那是「每次渲染都重跑」，与写空数组是两码事）。
 *
 * 🔴 **为什么单独有这把尺子**（2026-09-06 复审 major）：上一版的判据只看 effect 的**回调体**
 * （正则与 `effectInstalls` 都是），依赖数组那一格没有任何门读它。实测把
 * `}, [autoPrivacyMode, privacyMode]);` 改成 `}, []);` ⇒ 全量 4300 条全绿、`tsc` 也绿，
 * 而生产上 `useEffectiveConfig` 在挂载那一帧恒返 false ⇒ effect 早退且永不重跑 ⇒
 * 用户拨开开关之后**闲置计时一次都不武装**，正是 W-16 要修的缺口原样回来。
 */
function effectDepsOf(sf: ts.SourceFile, fn: string, callee: string): string | null {
  const body = bodyOf(sf, fn);
  if (body === null) return null;
  for (const effect of callsTo(body, 'useEffect')) {
    const callback = effect.arguments[0];
    if (callback === undefined || callsTo(callback, callee).length === 0) continue;
    const deps = effect.arguments[1];
    return deps === undefined ? '' : deps.getText(sf).replace(/\s+/g, ' ');
  }
  return null;
}

/**
 * 从 `sf` 里找到标签名为 `tag` 的 JSX 节点，返回它**祖先链**上的全部 JSX 标签名。
 *
 * 🔴 用它替掉上一版那条「自闭合表里只有遮罩 ⇒ 它不在外壳里」的推论（2026-09-06 复审 major）：
 * 那条推论不成立 —— `MobileShell` 是带 children 的开标签，无论遮罩在它内还是外都不会出现在
 * 自闭合表里，故那条断言对「把遮罩塞进外壳」这件事**零分辨率**（实测：塞进去之后全量全绿）。
 * 而那个改动在真机上是真缺陷：外壳的滚动区 `.m-scroll` 带 `container-type: inline-size`
 * （`mobile.css`），按 CSS Containment 规范该元素成为 fixed 后代的**包含块** ⇒ 遮罩的
 * `position:fixed; inset:0` 从此只铺满滚动区，停靠区（待应用条 + 底部导航）露在遮罩之外且可点。
 */
function jsxAncestorTags(sf: ts.SourceFile, tag: string): string[] | null {
  /* `JsxElement`（带 children 的那种）的标签名在它的 `openingElement` 上，而 children 是
     `JsxElement` 的兄弟节点、不是 `openingElement` 的 —— 故标签名必须记在 `JsxElement` 这一层，
     否则「谁是谁的祖先」整个算错。 */
  const nameOf = (n: ts.Node): string | null => {
    if (ts.isJsxElement(n)) return (n as ts.JsxElement).openingElement.tagName.getText(sf);
    if (ts.isJsxSelfClosingElement(n)) return (n as ts.JsxSelfClosingElement).tagName.getText(sf);
    return null;
  };
  // 显式栈（不用闭包累加）：`let found` 被闭包改写时 TS 的窄化会把它认成恒 `null`。
  const stack: { node: ts.Node; trail: string[] }[] = [{ node: sf, trail: [] }];
  while (stack.length > 0) {
    const { node, trail } = stack.pop() as { node: ts.Node; trail: string[] };
    const name = nameOf(node);
    if (name === tag) return trail;
    const next = name === null ? trail : [...trail, name];
    ts.forEachChild(node, (child) => {
      stack.push({ node: child, trail: next });
    });
  }
  return null;
}

/* ── 假事件靶子 / 假计时器 ───────────────────────────────────────────────────── */

interface FakeTarget extends IdleActivityTarget {
  fire: (type: string) => void;
  listening: () => string[];
  /** 注册时带了 `capture:true` 的事件名（`scroll` 那一条的成败全在这里）。 */
  captured: () => string[];
  /** 拆卸时**没有**按 capture 对上号的事件名（DOM 按 `(type, cb, capture)` 三元组匹配）。 */
  leaked: () => string[];
}

function fakeTarget(): FakeTarget {
  const listeners = new Map<string, Set<() => void>>();
  const captureOf = new Map<string, boolean>();
  const leaked = new Set<string>();
  return {
    addEventListener(type, listener, options) {
      const set = listeners.get(type) ?? new Set();
      listeners.set(type, set);
      set.add(listener);
      captureOf.set(type, options?.capture === true);
    },
    removeEventListener(type, listener, options) {
      /* 逐字模拟 DOM 的匹配规则：capture 不同 = 另一条监听，删不掉。
         少了这一步，「注册带 capture、拆卸不带」这个真实缺陷在假靶子上会被当成删成功。 */
      if ((options?.capture === true) !== (captureOf.get(type) === true)) {
        leaked.add(type);
        return;
      }
      listeners.get(type)?.delete(listener);
    },
    fire(type) {
      for (const l of [...(listeners.get(type) ?? [])]) l();
    },
    listening: () => [...listeners].filter(([, s]) => s.size > 0).map(([t]) => t).sort(),
    captured: () => [...captureOf].filter(([, on]) => on).map(([t]) => t).sort(),
    leaked: () => [...leaked].sort(),
  };
}

interface FakeTimers extends IdleTimers {
  /** 让最后一次武装的计时立刻到点。没有在途计时返 `false`。 */
  fire: () => boolean;
  /** 每次武装记一条（用于断言「重新武装了」而不只是「还有计时”）。 */
  arms: number[];
}

function fakeTimers(): FakeTimers {
  let pending: (() => void) | null = null;
  const arms: number[] = [];
  return {
    arms,
    setTimeout(handler, ms) {
      pending = handler;
      arms.push(ms);
      return arms.length;
    },
    clearTimeout() {
      pending = null;
    },
    fire() {
      const run = pending;
      pending = null;
      if (run === null) return false;
      run();
      return true;
    },
  };
}

/* ── 渲染 ────────────────────────────────────────────────────────────────── */

let i18n: I18n;

beforeEach(async () => {
  for (const mock of [unlockMock, authenticateMock, authMethodMock, setPrivacyModeMock, getPrivacyModeMock]) {
    mock.mockReset();
  }
  unlockMock.mockImplementation(async () => ({ ok: true }));
  authenticateMock.mockImplementation(async () => ({ ok: true }));
  authMethodMock.mockImplementation(async () => ({ method: 'system' as const, biometry: null }));
  setPrivacyModeMock.mockImplementation(async () => undefined);
  getPrivacyModeMock.mockImplementation(async () => false);
  useAppStore.getState().setPrivacyMode(false);
  // 排空可关闭层登记表：同一个 `it` 里前面那趟渲染留下的层会一起算进深度（同 `back-navigation` 的 `drain`）。
  let guard = 0;
  while (dismissTop()) {
    guard += 1;
    if (guard > 64) throw new Error('`dismissTop` 排不空登记表 —— 它没有在出栈');
  }
  if (i18n === undefined) {
    i18n = i18next.createInstance();
    await i18n.use(initReactI18next).init({
      lng: 'zh-CN',
      fallbackLng: 'zh-CN',
      resources: { 'zh-CN': { translation: zhCN } },
      interpolation: { escapeValue: false },
    });
  }
});

function render(node: ReactElement): string {
  return renderToStaticMarkup(createElement(I18nextProvider, { i18n }, node));
}

/** 渲染期读栈深 —— 它自己就是「登记发生在渲染期」的证明（同 `back-navigation.test.tsx`）。 */
function DepthProbe(): ReactElement {
  return createElement('i', { 'data-depth': useDismissableDepth() });
}

/** 一层**会**登记的假层，用作正向对照：证明探针分得清「登记了」与「没登记」。 */
function RegisteringLayer(): ReactElement {
  useDismissableLayer(true, () => undefined);
  return createElement('i', { 'data-fake-layer': 'yes' });
}

function depthAfter(node: ReactElement): number {
  const html = renderToStaticMarkup(
    createElement(
      I18nextProvider,
      { i18n },
      createElement('div', null, node, createElement(DepthProbe, null)),
    ),
  );
  const m = /data-depth="(\d+)"/.exec(html);
  if (m === null) throw new Error('深度探针没渲染出来 —— 判据面塌了');
  return Number(m[1]);
}

// ═══════════════════════════════════════════════════════════════════════════
describe('⓪ 自检：三块判据面都是活的（否则下面每条都恒绿）', () => {
  it('AST 谓词正反都判得对（否则下面那些「真的调了」是空话）', () => {
    const wired = 'function useX() {\n  useEffect(() => armIdlePrivacyLock(window, lock), []);\n}\n';
    const gutted = 'function useX() {\n  useEffect(() => {\n    void 0;\n  }, []);\n}\n';
    expect(effectInstalls(synthetic('syn-wired.ts', wired), 'useX', 'armIdlePrivacyLock')).toBe(true);
    expect(effectInstalls(synthetic('syn-gutted.ts', gutted), 'useX', 'armIdlePrivacyLock')).toBe(false);
    // 函数整个改名/删掉 ⇒ 判否，不是「找不到就跳过」。
    expect(effectInstalls(synthetic('syn-wired2.ts', wired), 'useGone', 'armIdlePrivacyLock')).toBe(false);
    expect(bodyCalls(synthetic('syn-body.ts', 'function f() { g(1); }\n'), 'f', 'g')).toBe(true);
    expect(bodyCalls(synthetic('syn-body2.ts', 'function f() { h(1); }\n'), 'f', 'g')).toBe(false);
  });

  it('祖先链尺子分得清「兄弟」与「塞进外壳里」（C 组那条包含关系断言的正反对照）', () => {
    const sibling =
      'const A = () => (\n  <>\n    <MobileShell><Screen /></MobileShell>\n    <MobileLockOverlay locked={l} />\n  </>\n);\n';
    const nested =
      'const B = () => (\n  <>\n    <MobileShell><Screen /><MobileLockOverlay locked={l} /></MobileShell>\n  </>\n);\n';
    expect(jsxAncestorTags(synthetic('syn-sib.tsx', sibling), 'MobileLockOverlay')).not.toContain(
      'MobileShell',
    );
    expect(
      jsxAncestorTags(synthetic('syn-nest.tsx', nested), 'MobileLockOverlay'),
      '遮罩被塞进外壳 children 里却没被认出来 —— C 组那条包含关系断言恒绿',
    ).toContain('MobileShell');
    expect(jsxAncestorTags(synthetic('syn-none.tsx', sibling), 'NotThere')).toBeNull();
  });

  it('剥注释器把注释里的反面例子挡在外面，且不吃掉字符串', () => {
    expect(stripComments('/* 不碰 setPrivacyMode */\nconst a = 1;\n')).not.toContain('setPrivacyMode');
    expect(stripComments('// 不调 useDismissableLayer\nconst b = 2;\n')).not.toContain(
      'useDismissableLayer',
    );
    // 反向对照：真的写在代码里就必须留下来（否则这个剥法会让下面的否定断言恒绿）。
    expect(stripComments("const c = 'setPrivacyMode';\n")).toContain('setPrivacyMode');
  });

  it('深度探针分得清「登记了」与「没登记」（C 组那条否定断言的正向对照）', () => {
    expect(depthAfter(createElement('i', null)), '一个什么都不登记的节点却读出了层').toBe(0);
    expect(
      depthAfter(createElement(RegisteringLayer, null)),
      '一层**真的**登记了的层却读出 0 —— 探针是瞎的，C 组那条否定断言恒绿',
    ).toBe(1);
  });
});

// ═══════════════════════════════════════════════════════════════════════════
describe('A 闲置计时：上报活动、到点与回前台让后端判定，且移动入口真的挂了它', () => {
  /** 记录三条腿的假端口；`hidden` 由用例切换。 */
  function fakePort(): IdlePrivacyLockPort & { touches: number[]; checks: number; setHidden: (v: boolean) => void } {
    let hidden = false;
    const port = {
      touches: [] as number[],
      checks: 0,
      touch: (at: number) => void port.touches.push(at),
      check: () => { port.checks += 1; },
      hidden: () => hidden,
      setHidden: (v: boolean) => { hidden = v; },
    };
    return port;
  }

  it('挂载即上报一次并武装；到点让后端判定（阈值取共享常量）', () => {
    const target = fakeTarget();
    const timers = fakeTimers();
    const port = fakePort();
    armIdlePrivacyLock(target, port, IDLE_PRIVACY_LOCK_MS, timers, () => 1000);
    expect(port.touches, '挂载没有上报：后端会按更早的时间判定闲置').toEqual([1000]);
    expect(timers.arms).toEqual([IDLE_PRIVACY_LOCK_MS]);
    expect(timers.fire()).toBe(true);
    expect(port.checks, '计时到点却没有让后端判定').toBe(1);
  });

  it('每一种用户活动都重置计时；上报按 60 秒节流', () => {
    for (const event of MOBILE_IDLE_ACTIVITY_EVENTS) {
      const target = fakeTarget();
      const timers = fakeTimers();
      armIdlePrivacyLock(target, fakePort(), 1000, timers);
      target.fire(event);
      expect(timers.arms.length, `\`${event}\` 没有重置闲置计时`).toBe(2);
    }
    let now = 0;
    const target = fakeTarget();
    const port = fakePort();
    armIdlePrivacyLock(target, port, 1000, fakeTimers(), () => now);
    now = PRIVACY_TOUCH_INTERVAL_MS - 1;
    target.fire('touchstart');
    expect(port.touches, '不到 60 秒就又上报了一次').toEqual([0]);
    now = PRIVACY_TOUCH_INTERVAL_MS;
    target.fire('touchstart');
    expect(port.touches).toEqual([0, PRIVACY_TOUCH_INTERVAL_MS]);
  });

  it('🔴 进后台立即上报最后一次活动；回前台让后端判定并按剩余时间重排', () => {
    let now = 0;
    const target = fakeTarget();
    const timers = fakeTimers();
    const port = fakePort();
    armIdlePrivacyLock(target, port, 1000, timers, () => now);
    now = 30;
    target.fire('touchstart');
    port.setHidden(true);
    target.fire('visibilitychange');
    expect(port.touches, '进后台没有上报最后一次活动 —— 后台时间会从更早算起').toEqual([0, 30]);
    expect(timers.arms.length, '进后台不该算作活动').toBe(2);
    port.setHidden(false);
    now = 500;
    target.fire('visibilitychange');
    expect(port.checks, '回前台没有让后端判定 —— 后台超过 10 分钟回来不会锁').toBe(1);
    expect(timers.arms[timers.arms.length - 1], '回前台没有按剩余时间重排计时').toBe(530);
  });

  it('🔴 监听全部注册在**捕获相**（`scroll` 在元素上不冒泡，冒泡相恒收不到）', () => {
    const target = fakeTarget();
    armIdlePrivacyLock(target, fakePort(), 1000, fakeTimers());
    expect(target.captured()).toEqual([...MOBILE_IDLE_ACTIVITY_EVENTS, 'visibilitychange'].sort());
  });

  it('🔴 桌面档：窗口失焦立即上报，获得焦点让后端判定；`blur`/`focus` 挂冒泡相且拆卸干净', () => {
    let now = 0;
    const target = fakeTarget();
    const timers = fakeTimers();
    const port = fakePort();
    const off = armIdlePrivacyLock(target, port, 1000, timers, () => now,
      { events: ['mousemove', 'scroll'], windowFocus: true });
    now = 40;
    target.fire('mousemove');
    expect(timers.arms.length, '桌面活动事件没有重置计时').toBe(2);
    target.fire('blur');
    expect(port.touches, '窗口失焦没有上报最后一次活动 —— 失焦后的闲置会从更早算起').toEqual([0, 40]);
    now = 600;
    target.fire('focus');
    expect(port.checks, '窗口重新获得焦点没有让后端判定').toBe(1);
    expect(timers.arms[timers.arms.length - 1]).toBe(440);
    expect(target.captured()).toEqual(['mousemove', 'scroll', 'visibilitychange']);
    off();
    expect(target.leaked()).toEqual([]);
    expect(target.listening()).toEqual([]);
  });

  it('拆卸后：不再计时、也不再监听', () => {
    const target = fakeTarget();
    const timers = fakeTimers();
    const port = fakePort();
    const off = armIdlePrivacyLock(target, port, 1000, timers);
    off();
    expect(target.leaked(), '拆卸时的 capture 与注册不一致').toEqual([]);
    expect(target.listening(), '拆卸之后监听还在').toEqual([]);
    expect(timers.fire(), '拆卸之后在途计时还在').toBe(false);
    expect(port.checks).toBe(0);
  });

  it('🔴 `useMobileAppWiring` 挂了它：靶子是 `window`，武装条件取反，依赖跟着开关与锁定态', () => {
    const sf = parse('mobile/app-wiring.ts');
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/app-wiring.ts'), 'utf8'));
    expect(effectInstalls(sf, 'useMobileAppWiring', 'armIdlePrivacyLock')).toBe(true);
    expect(/if\s*\(\s*!shouldArmIdleLock\(\s*autoPrivacyMode\s*,\s*privacyMode\s*\)\s*\)\s*return undefined;/.test(src)).toBe(true);
    expect(/return armIdlePrivacyLock\(\s*window\s*,/.test(src)).toBe(true);
    expect(effectDepsOf(sf, 'useMobileAppWiring', 'armIdlePrivacyLock')).toBe('[autoPrivacyMode, privacyMode]');
    expect(src, '活动没有上报给后端').toContain('api.privacy.touch(');
    expect(
      /reportIfFails\(\s*async\s*\(\)\s*=>\s*\{\s*if\s*\(await api\.config\.getPrivacyMode\(\)\)/.test(src),
      '到点不再让后端判定，或判定失败静默了',
    ).toBe(true);
    expect(src).toContain('mobileSettings.general.privacyLockFailed');
  });

  it('🔴 闲置到点不再由前端直接上锁（`method = none` 时会每 10 分钟报一次「没锁上」）', () => {
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/app-wiring.ts'), 'utf8'));
    expect(src, '前端又直接上锁了').not.toContain('api.config.setPrivacyMode');
    expect(src, '冷启动补锁应由后端判定（最后交互时间为 0 即锁）').not.toContain('shouldLockAfterColdStart');
  });
});

// ═══════════════════════════════════════════════════════════════════════════
/**
 * B 组 —— 解锁只有两个出口，都在后端（设计 §3.3）：系统认证走 `privacy_authenticate`，
 * Polaris 密码走 `privacy_unlock`。前端不调 `setPrivacyMode(false)`，也不手改 store。
 */
describe('B 解锁链：系统认证优先，Polaris 密码回退，前端不翻隐私态', () => {
  const outcomes: UnlockOutcome[] = [];
  const record = (o: UnlockOutcome): void => {
    outcomes.push(o);
  };
  const ipcError = (code: string): Error => Object.assign(new Error(code), { code });

  beforeEach(() => {
    outcomes.length = 0;
  });

  it('🔴 系统解锁：走 `privacy_authenticate(reason)`，成功即 `unlocked`，前端不碰隐私态', async () => {
    await submitSystemUnlock('验证身份以解锁 Polaris', record);
    expect(authenticateMock).toHaveBeenCalledWith('验证身份以解锁 Polaris');
    expect(setPrivacyModeMock, '前端翻了隐私态 —— 退出只能由后端在认证成功后完成').not.toHaveBeenCalled();
    expect(outcomes).toEqual(['unlocked']);
  });

  it('系统认证：取消不提示、确定性不可用改读方式、其余算失败', async () => {
    for (const [code, outcome] of [
      ['PRIVACY_AUTH_CANCELED', 'canceled'],
      ['PRIVACY_SYSTEM_AUTH_UNAVAILABLE', 'method-changed'],
      ['PRIVACY_AUTH_FAILED', 'failed'],
    ] as const) {
      authenticateMock.mockImplementationOnce(async () => { throw ipcError(code); });
      outcomes.length = 0;
      await submitSystemUnlock('r', record);
      expect(outcomes, code).toEqual([outcome]);
      expect(unlockOutcomeMessageKey(outcome) === null, code).toBe(outcome !== 'failed');
    }
  });

  it('🔴 密码回退：走 `privacy_unlock(密码)`，校验通过即 `unlocked`，前端不碰隐私态', async () => {
    await submitPrivacyUnlock('hunter2', record);
    expect(unlockMock).toHaveBeenCalledWith('hunter2');
    expect(setPrivacyModeMock).not.toHaveBeenCalled();
    expect(outcomes).toEqual(['unlocked']);
  });

  it('密码错 ⇒ `rejected`；空输入本地早退不打后端（没有「空密码放行」）', async () => {
    unlockMock.mockImplementation(async () => ({ ok: false }));
    await submitPrivacyUnlock('wrong', record);
    await submitPrivacyUnlock('', record);
    expect(outcomes).toEqual(['rejected', 'require-input']);
    expect(unlockMock).toHaveBeenCalledTimes(1);
  });

  it('系统可用时后端拒绝密码解锁 ⇒ 改读方式；调用本身失败 ⇒ `failed`（不折成「密码错」）', async () => {
    unlockMock.mockImplementationOnce(async () => { throw ipcError('PRIVACY_SYSTEM_AUTH_REQUIRED'); });
    unlockMock.mockImplementationOnce(async () => { throw new Error('ipc down'); });
    await submitPrivacyUnlock('x', record);
    await submitPrivacyUnlock('x', record);
    expect(outcomes).toEqual(['method-changed', 'failed']);
    expect(unlockOutcomeMessageKey('failed')).toBe('privacy.unlockFailed');
    expect(unlockOutcomeMessageKey('rejected')).toBe('privacy.wrongPassword');
  });

  it('按钮写明认证方式；拿不准时写「解锁」（设计 §8 第 1 条）', () => {
    expect(systemUnlockLabelKey('faceId')).toBe('privacy.unlockWithFaceId');
    expect(systemUnlockLabelKey('touchId')).toBe('privacy.unlockWithTouchId');
    expect(systemUnlockLabelKey('windowsHello')).toBe('privacy.unlockWithHello');
    expect(systemUnlockLabelKey(null)).toBe('privacy.unlock');
  });

  it('读方式失败 ⇒ 不猜一个方式；环境性不可用且没有密码时给出与桌面一致的提示键（K2）', async () => {
    authMethodMock.mockImplementationOnce(async () => { throw new Error('down'); });
    expect(await readPrivacyAuth()).toEqual({ auth: null, errorKey: 'privacy.unlockFailed' });
    authMethodMock.mockImplementationOnce(async () => { throw ipcError('PRIVACY_SYSTEM_AUTH_ENVIRONMENT'); });
    expect(await readPrivacyAuth()).toEqual({ auth: null, errorKey: 'privacy.systemAuthEnvironment' });
    expect(await readPrivacyAuth()).toEqual({ auth: { method: 'system', biometry: null }, errorKey: null });
  });

  it('自动弹系统认证前确认后端已锁：未锁或读失败都不弹', async () => {
    getPrivacyModeMock.mockImplementationOnce(async () => false);
    expect(await confirmPrivacyLocked()).toBe(false);
    getPrivacyModeMock.mockImplementationOnce(async () => { throw new Error('down'); });
    expect(await confirmPrivacyLocked()).toBe(false);
    getPrivacyModeMock.mockImplementationOnce(async () => true);
    expect(await confirmPrivacyLocked()).toBe(true);
  });

  it('🔴 生产那一跳：遮罩把两个入口接在两条认证链上，回车提交，且不自己碰隐私态', () => {
    const sf = parse('mobile/MobileLockOverlay.tsx');
    expect(bodyCalls(sf, 'MobileLockOverlay', 'submitPrivacyUnlock')).toBe(true);
    expect(bodyCalls(sf, 'MobileLockOverlay', 'submitSystemUnlock')).toBe(true);
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/MobileLockOverlay.tsx'), 'utf8'));
    expect(src).toContain('onSubmitPassword={submitPassword}');
    expect(src).toContain('onSystemUnlock={systemUnlock}');
    expect(/data-lock-method="system"[\s\S]*?onClick=\{onSystemUnlock\}/.test(src)).toBe(true);
    expect(/data-lock-method="password"[\s\S]*?onClick=\{onSubmitPassword\}/.test(src)).toBe(true);
    const onKeyDown = jsxAttrText(sf, 'data-lock-input', 'onKeyDown') ?? '';
    expect(onKeyDown).toContain('onSubmitPassword(');
    expect(onKeyDown).toContain("'Enter'");
    expect(/setPrivacyMode/.test(src), '遮罩自己翻了隐私态').toBe(false);
  });

  it('🔴 `system` 形态每次进入前台最多自动弹一次，认证在途时不复位（防循环）', () => {
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/MobileLockOverlay.tsx'), 'utf8'));
    expect(src).toMatch(/if \(promptedRef\.current \|\| document\.visibilityState !== 'visible'\) return;/);
    // 冷启动 store 初值为锁定：开关关着时不能弹，弹之前先问后端（同桌面 C5）。
    expect(src).toMatch(/confirmPrivacyLocked\(\)\.then\(\(confirmed\) => \{\s*if \(confirmed && !cancelled\) systemUnlock\(\);/);
    expect(src).toMatch(/if \(!busyRef\.current\) promptedRef\.current = false;/);
  });
});
// ═══════════════════════════════════════════════════════════════════════════
describe('C 遮罩：绕不过去，也盖得住', () => {
  const lockedMarkup = (): string => render(createElement(MobileLockOverlay, { locked: true }));

  it('自检：锁定时它真的渲染出了东西，未锁时它什么都不渲染', () => {
    expect(lockedMarkup(), '锁定态下遮罩没渲染 —— 下面每条都在对空气断言').toContain(
      'data-overlay="privacy-lock"',
    );
    expect(
      render(createElement(MobileLockOverlay, { locked: false })),
      '没锁也画遮罩 —— DOM 里留一个能拿焦点的密码框是另一回事',
    ).toBe('');
  });

  it('解锁方式读回之前只有实底，不先画缺控件的半成品（读回后内容会整体上跳）', () => {
    const html = lockedMarkup();
    expect(html).toContain('data-overlay="privacy-lock"');
    expect(html).not.toContain('<h2');
    expect(html).not.toContain(zhCN.privacy.subtitleSystem);
  });

  it('🔴 **不登记**进 `back-stack`（登记了按一下返回就解锁 —— 返回键成了解锁键）', () => {
    expect(
      depthAfter(createElement(MobileLockOverlay, { locked: true })),
      '遮罩把自己登记成了可关闭层 —— 系统返回键会直接把它 dismiss 掉，密码形同虚设',
    ).toBe(0);
    // 正向对照在 ⓪ 组（一层真的登记了的层读出 1）：证明这条 0 不是探针瞎了。
    expect(
      stripComments(readFileSync(join(UI_SRC, 'mobile/MobileLockOverlay.tsx'), 'utf8')),
    ).not.toContain('useDismissableLayer');
  });

  it('🔴 底下那层弹层不受影响：遮罩渲染前后，栈深与栈顶闭包都不动', () => {
    const hit: string[] = [];
    pushDismissable('sheet', () => void hit.push('closed'));
    render(createElement(MobileLockOverlay, { locked: true }));
    expect(dismissTop(), '遮罩把底下那层弹掉了').toBe(true);
    expect(hit, '弹出来的不是底下那层自己的关闭闭包').toEqual(['closed']);
  });

  it('🔴 盖在所有内容之上：fixed + 四边贴边 + 不透明实底 + 有层号', () => {
    const html = lockedMarkup();
    const style = /data-overlay="privacy-lock"[^>]*style="([^"]*)"/.exec(html);
    expect(style, '遮罩没有内联样式 —— 它铺不满任何东西').not.toBeNull();
    const css = style?.[1] ?? '';
    expect(css, 'position 不是 fixed：会跟着内容一起滚走').toContain('position:fixed');
    for (const side of ['top:0', 'right:0', 'bottom:0', 'left:0']) {
      expect(css, `没有贴住 ${side} —— 那一边会露出底下的内容`).toContain(side);
    }
    expect(css, '没有层号：与停靠区同层时谁在上取决于文档顺序').toMatch(/z-index:\d+/);
    expect(
      css,
      '底色不是实底 —— 半透明/blur 在这里是安全问题不是观感问题：底下那一屏正是要挡住的东西',
    ).toContain('background:hsl(var(--bg))');
    expect(css, '背景写成了 transparent/none').not.toMatch(/background:(transparent|none)/);
  });

  it('🔴 遮罩是**外壳的兄弟**而不是子节点（按祖先链判包含关系，不按标签表推）', () => {
    const sf = parse('mobile/MobileApp.tsx');
    const ancestors = jsxAncestorTags(sf, 'MobileLockOverlay');
    expect(ancestors, '`MobileApp` 里没有挂遮罩 —— 锁上之后手机上什么都不会发生').not.toBeNull();
    /*
     * 🔴 判的是**祖先链**（2026-09-06 复审 major：上一版判的是「自闭合标签表恰等于
     * `['MobileLockOverlay']`」，而 `MobileShell` 是带 children 的开标签、无论遮罩在它内还是外
     * 都不在那张表里 ⇒ 那条断言对「塞进外壳」零分辨率，实测塞进去之后全量全绿）。
     * 塞进去在真机上是真缺陷：外壳滚动区 `.m-scroll` 的 `container-type: inline-size`
     * （`mobile.css`）施加 layout containment ⇒ 该元素成为 fixed 后代的**包含块**，
     * 遮罩的 `inset:0` 从此只铺满滚动区，停靠区（待应用条 + 底部导航）露在外面且可点：
     * 锁屏期间用户仍能在五个目的地之间切换。
     */
    expect(
      ancestors as string[],
      '遮罩被塞进了外壳内部 —— `.m-scroll` 的 containment 会把它的 fixed 定位关进滚动区，' +
        '停靠区露在遮罩之外且可点',
    ).not.toContain('MobileShell');
  });

  /*
   * 🔴 **把参数喂进去的那一跳**（上两批复审点名的同族形态）。
   *
   * C 组前几条都是拿 `locked: true` 直接驱动组件的行为断言 —— 它们证明「遮罩这个组件是好的」，
   * 一条都拦不住「容器恒传 `false`」：那样锁上之后手机上什么都不会发生，而本文件其余判据全绿。
   * 故这里判的是那个 JSX 属性的**表达式本身**：必须是从 store 读来的那个标识符，
   * 不是 `false` / `true` / 任何字面量。
   */
  it('🔴 `MobileApp` 把**真的**锁定态喂了进去（不是恒传一个字面量）', () => {
    const sf = parse('mobile/MobileApp.tsx');
    const el = (
      collectNodes(sf, (n) => ts.isJsxSelfClosingElement(n)) as ts.JsxSelfClosingElement[]
    ).find((n) => n.tagName.getText(sf) === 'MobileLockOverlay');
    expect(el, '`MobileApp` 里找不到那个遮罩节点 —— 判据面塌了').toBeDefined();
    const attr = el?.attributes.properties.find(
      (a) => ts.isJsxAttribute(a) && a.name.getText(sf) === 'locked',
    ) as ts.JsxAttribute | undefined;
    expect(attr, '遮罩没有拿到 `locked` —— 它永远画不出来（TS 会拦，但拦不住下面那两种）').toBeDefined();
    const expr = attr?.initializer;
    expect(expr && ts.isJsxExpression(expr), '`locked` 被写成了字符串属性').toBe(true);
    const inner = (expr as ts.JsxExpression).expression;
    expect(
      inner !== undefined && ts.isIdentifier(inner) && inner.text === 'locked',
      '喂进去的不是那个从 store 读来的标识符 —— 恒传字面量时锁上之后什么都不会发生，' +
        '而 C 组其余每一条照样全绿',
    ).toBe(true);
    // 正面：那个标识符确实是从 store 读来的（否则它可能只是一个恒 false 的局部常量）。
    expect(
      /const\s+locked\s*=\s*useAppStore\(/.test(stripComments(readFileSync(join(UI_SRC, 'mobile/MobileApp.tsx'), 'utf8'))),
      '`locked` 不是从 app-store 的 `privacyMode` 读来的',
    ).toBe(true);
  });
});

// ═══════════════════════════════════════════════════════════════════════════
describe('C2 遮罩三种形态与焦点（设计 §6.2、§8 第 12 条）', () => {
  const ref = { current: null };
  const form = (auth: PrivacyAuth | null, extra: Partial<LockFormProps> = {}): string =>
    render(createElement(LockForm, {
      auth,
      authError: null,
      password: '',
      busy: false,
      outcome: null,
      primaryRef: ref,
      onPassword: () => undefined,
      onSubmitPassword: () => undefined,
      onSystemUnlock: () => undefined,
      onRetryAuth: () => undefined,
      onOpenLockSettings: null,
      settingsFailed: false,
      ...extra,
    }));

  it('`system`：一个写明方式的主按钮，没有密码框', () => {
    const html = form({ method: 'system', biometry: 'faceId' });
    expect(html).toContain('data-lock-method="system"');
    expect(html).toContain(zhCN.privacy.unlockWithFaceId);
    expect(html).toContain(zhCN.privacy.subtitleSystem);
    expect(html, '系统可用时还给了密码框（R8：后端会拒）').not.toContain('data-lock-input');
  });

  it('`password`：Polaris 密码框 + 解锁按钮', () => {
    const html = form({ method: 'password', biometry: null });
    expect(html).toContain('data-lock-input="privacy"');
    expect(html).toContain('data-lock-method="password"');
    expect(html).toContain(zhCN.privacy.subtitle);
  });

  it('`none`：只有说明，没有任何解锁入口（不提供「现场设一个密码」）', () => {
    const html = form({ method: 'none', biometry: null });
    expect(html).toContain(zhCN.privacy.credentialRemoved);
    expect(html).not.toContain('data-lock-submit');
    expect(html).not.toContain('data-lock-input');
    expect(html, '没有入口的平台（iOS）也给了「设置系统锁屏」').not.toContain('data-lock-settings');
  });

  it('`none` 在 Android 上多一个「设置系统锁屏」按钮，跳不过去落在提示行；其它形态不给', () => {
    const open = (): void => undefined;
    const html = form({ method: 'none', biometry: null }, { onOpenLockSettings: open });
    expect(html).toContain('data-lock-settings="privacy"');
    expect(html).toContain(zhCN.settings.general.openLockSettings);
    expect(form({ method: 'none', biometry: null }, { onOpenLockSettings: open, settingsFailed: true }))
      .toContain(zhCN.rules.networkProfile.wifiSettingsOpenFailed);
    expect(form({ method: 'password', biometry: null }, { onOpenLockSettings: open })).not.toContain('data-lock-settings');
  });

  it('读方式失败：显示「没问成」与重试，不猜一个形态', () => {
    const html = form(null, { authError: 'privacy.unlockFailed' });
    expect(html).toContain('data-lock-retry="privacy"');
    expect(html).toContain(zhCN.privacy.unlockFailed);
    expect(html).not.toContain('data-lock-submit');
    expect(form(null, { authError: 'privacy.systemAuthEnvironment' })).toContain(zhCN.privacy.systemAuthEnvironment);
  });

  it('取消不提示，失败提示「没能完成」', () => {
    expect(form({ method: 'system', biometry: null }, { outcome: 'canceled' })).not.toContain(zhCN.privacy.unlockFailed);
    expect(form({ method: 'system', biometry: null }, { outcome: 'failed' })).toContain(zhCN.privacy.unlockFailed);
  });

  it('🔴 锁定期间遮罩后面的内容 `inert`；形态确定后焦点移到主控件', () => {
    const app = stripComments(readFileSync(join(UI_SRC, 'mobile/MobileApp.tsx'), 'utf8'));
    expect(app).toMatch(/<div inert=\{locked\}[^>]*>\s*<MobileShell/);
    expect(app, '表单层不在 inert 包裹里，或遮罩被包了进去').toMatch(/<MobileFormHost \/>\s*<\/div>\s*(\{\s*\}\s*)*<MobileLockOverlay/);
    const overlay = stripComments(readFileSync(join(UI_SRC, 'mobile/MobileLockOverlay.tsx'), 'utf8'));
    expect(overlay).toContain('primaryRef.current?.focus()');
  });
});

// ═══════════════════════════════════════════════════════════════════════════
describe('D 设置页：认证与立即锁定都经 `privacy-lock.ts`，本屏不碰隐私态', () => {
  const text = SETTINGS_SOURCES.map((s) => s.text).join('\n');

  it('🔴 设置目录里一处 `setPrivacyMode` 都没有', () => {
    expect(text.includes('setPrivacyMode')).toBe(false);
    expect(text).toContain('privacyApi.setPassword');
    expect(text).toContain('lockPrivacyNow(');
  });

  it('🔴 立即锁定只进不出：只调 `setPrivacyMode(true)`，失败交给调用方', async () => {
    const seen: unknown[] = [];
    await lockPrivacyNow((failure) => void seen.push(failure));
    expect(setPrivacyModeMock.mock.calls).toEqual([[true]]);
    expect(seen).toEqual([null]);
    const refused = Object.assign(new Error('x'), { code: 'PRIVACY_NEEDS_CREDENTIAL' });
    setPrivacyModeMock.mockImplementationOnce(async () => { throw refused; });
    await lockPrivacyNow((failure) => void seen.push(failure));
    expect(seen[seen.length - 1], '失败没有交给设置页那一行').toBe(refused);
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/privacy-lock.ts'), 'utf8'));
    expect(src.match(/setPrivacyMode\(/g), '移动树里出现了第二处翻隐私态').toHaveLength(1);
    expect(src).toContain('api.config.setPrivacyMode(true)');
  });

  it('打开系统安全设置：失败交给调用方；成功后回到前台才重读一次方式', async () => {
    const seen: unknown[] = [];
    let returned = 0;
    const refused = new Error('x');
    openLockSettingsMock.mockImplementationOnce(async () => { throw refused; });
    await openLockSettings(() => void (returned += 1), (failure) => void seen.push(failure));
    expect(seen).toEqual([refused]);
    const listeners = new Set<() => void>();
    const doc = {
      visibilityState: 'visible',
      addEventListener: (_: string, fn: () => void) => listeners.add(fn),
      removeEventListener: (_: string, fn: () => void) => listeners.delete(fn),
    };
    vi.stubGlobal('document', doc);
    try {
      await openLockSettings(() => void (returned += 1), (failure) => void seen.push(failure));
      expect(seen[seen.length - 1]).toBeNull();
      doc.visibilityState = 'hidden';
      listeners.forEach((fn) => fn());
      expect(returned, '离开时就重读了').toBe(0);
      doc.visibilityState = 'visible';
      listeners.forEach((fn) => fn());
      expect(returned).toBe(1);
      expect(listeners.size, '回来一次之后监听还挂着').toBe(0);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('设置页各行按「有没有 Polaris 密码」显示（§1.3 K1：开启即须有密码）', () => {
    expect(privacySettingsRows(true, true, false)).toEqual({ password: true, lockNow: true, needsCredential: false, clearPassword: false });
    expect(privacySettingsRows(true, false, false), '旧版升级、开着没密码：未生效提示').toEqual({ password: true, lockNow: false, needsCredential: true, clearPassword: false });
    expect(privacySettingsRows(true, null, false)).toEqual({ password: true, lockNow: true, needsCredential: false, clearPassword: false });
    expect(privacySettingsRows(false, false, true), '打开前先设密码').toEqual({ password: true, lockNow: false, needsCredential: false, clearPassword: false });
    expect(privacySettingsRows(false, true, false), '关着且有密码：只给清除').toEqual({ password: false, lockNow: false, needsCredential: false, clearPassword: true });
    expect(privacySettingsRows(false, false, false).clearPassword, '关着没密码').toBe(false);
    expect(privacySettingsRows(false, null, false).clearPassword, '还没读到').toBe(false);
  });

  it('🔴 改开关先认证：系统可用走系统认证，否则校验 Polaris 密码；改密码先填当前密码；只有锁关着才给清除（传空串）', () => {
    const sf = parse('mobile/settings/GeneralPage.tsx');
    expect(bodyCalls(sf, 'PrivacyLockRows', 'submitSystemUnlock')).toBe(true);
    expect(bodyCalls(sf, 'PrivacyLockRows', 'submitPrivacyUnlock')).toBe(true);
    expect(bodyCalls(sf, 'PrivacyPasswordRow', 'setPassword')).toBe(true);
    expect(bodyCalls(sf, 'PrivacyPasswordRow', 'commit')).toBe(true);
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/settings/GeneralPage.tsx'), 'utf8'));
    expect(src).toContain("privacyApi.setPassword(clearOnly ? '' : draft, hasPassword ? current : undefined)");
    expect(src, '新密码为空也提交了 —— 开启期间不能清除密码').toMatch(/draft\.length === 0 \? 'privacy\.enterPassword'/);
    expect(src).toContain("'settings.general.privacyPasswordMismatch'");
    expect(src).not.toContain('privacyPasswordPlaceholder');
  });
});

// ═══════════════════════════════════════════════════════════════════════════
describe('E 冷启动与回前台：后端判定，前端只在后端确认已锁后写 store', () => {
  it('🔴 回前台握手：先问后端，确认已锁才写 store，再等两帧', async () => {
    const order: string[] = [];
    getPrivacyModeMock.mockImplementation(async () => { order.push('get'); return true; });
    const frames: (() => void)[] = [];
    const done = resumePrivacyLock(() => order.push('apply'), (cb) => frames.push(cb), fakeTimers());
    await Promise.resolve();
    await Promise.resolve();
    expect(order).toEqual(['get', 'apply']);
    frames.shift()?.();
    expect(frames.length, '只等了一帧').toBe(1);
    frames.shift()?.();
    await done;
  });

  it('后端说没锁、或读失败 ⇒ 不写 store（方向安全，由事件与重试兜底）', async () => {
    let applied = 0;
    const now = (cb: () => void) => cb();
    getPrivacyModeMock.mockImplementationOnce(async () => false);
    await resumePrivacyLock(() => { applied += 1; }, now, fakeTimers());
    getPrivacyModeMock.mockImplementationOnce(async () => { throw new Error('down'); });
    await resumePrivacyLock(() => { applied += 1; }, now, fakeTimers());
    expect(applied).toBe(0);
  });

  it('distinguishes authoritative lock state from a failed read and animation callbacks from their deadline', async () => {
    const now = (cb: () => void) => cb();
    const applyLocked = vi.fn();
    getPrivacyModeMock.mockResolvedValueOnce(true);
    await expect(observePrivacyResume(applyLocked, now, fakeTimers()))
      .resolves.toEqual({ lock: 'locked', frameWait: 'two-animation-frames' });
    getPrivacyModeMock.mockResolvedValueOnce(false);
    await expect(observePrivacyResume(applyLocked, now, fakeTimers()))
      .resolves.toEqual({ lock: 'unlocked', frameWait: 'two-animation-frames' });
    getPrivacyModeMock.mockRejectedValueOnce(new Error('down'));
    await expect(observePrivacyResume(applyLocked, now, fakeTimers()))
      .resolves.toEqual({ lock: 'unknown', frameWait: 'two-animation-frames' });

    const timers = fakeTimers();
    const delayed: Array<() => void> = [];
    getPrivacyModeMock.mockResolvedValueOnce(true);
    const observed = observePrivacyResume(applyLocked, (cb) => delayed.push(cb), timers);
    await Promise.resolve();
    await Promise.resolve();
    expect(timers.fire()).toBe(true);
    await expect(observed).resolves.toEqual({ lock: 'locked', frameWait: 'deadline' });
    delayed.shift()?.();
    delayed.shift()?.();
    expect(applyLocked).toHaveBeenCalledTimes(2);
  });

  it('returns a receipt only for observed lock state and real animation callbacks under the same enabled publication', async () => {
    const now = (cb: () => void) => cb();
    const applyLocked = vi.fn();
    const policy = { configSerial: 9, enabled: true };
    getPrivacyModeMock.mockResolvedValueOnce(true);
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), () => policy))
      .resolves.toEqual({ configSerial: 9, lock: 'locked', frameWait: 'two-animation-frames' });

    getPrivacyModeMock.mockResolvedValueOnce(false);
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), () => policy))
      .resolves.toEqual({ configSerial: 9, lock: 'unlocked', frameWait: 'two-animation-frames' });

    getPrivacyModeMock.mockRejectedValueOnce(new Error('down'));
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), () => policy)).resolves.toBeNull();

    const changed = vi.fn().mockReturnValueOnce(policy).mockReturnValueOnce({ ...policy, configSerial: 10 });
    getPrivacyModeMock.mockResolvedValueOnce(true);
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), changed)).resolves.toBeNull();

    const revoked = vi.fn().mockReturnValueOnce(policy).mockReturnValueOnce(null);
    getPrivacyModeMock.mockResolvedValueOnce(true);
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), revoked)).resolves.toBeNull();

    const timers = fakeTimers();
    getPrivacyModeMock.mockResolvedValueOnce(true);
    const timedOut = resumePrivacyLock(applyLocked, () => undefined, timers, () => policy);
    await Promise.resolve();
    await Promise.resolve();
    expect(timers.fire()).toBe(true);
    await expect(timedOut).resolves.toBeNull();

    getPrivacyModeMock.mockResolvedValueOnce(true);
    await expect(resumePrivacyLock(applyLocked, now, fakeTimers(), () => {
      throw new Error('readiness disappeared');
    })).resolves.toBeNull();
    expect(applyLocked).toHaveBeenCalledTimes(5);
  });

  it('两帧不来也放行（原生遮挡层不能一直挂着）', async () => {
    const timers = fakeTimers();
    const done = resumePrivacyLock(() => undefined, () => undefined, timers);
    await Promise.resolve();
    await Promise.resolve();
    expect(timers.fire()).toBe(true);
    await done;
  });

  it('🔴 `__polarisPrivacyResume` 随开关注册、关掉时撤销', () => {
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/app-wiring.ts'), 'utf8'));
    expect(src).toMatch(/if \(!autoPrivacyMode\) return undefined;\s*window\.__polarisPrivacyResume = \(\) =>\s*resumePrivacyLock\(/);
    expect(src).toContain('delete window.__polarisPrivacyResume;');
  });
});

// ═══════════════════════════════════════════════════════════════════════════
/**
 * F 组 —— **`FLAG_SECURE`**（复审 major：遮罩结构上挡不住的那一格）。
 *
 * 闲置锁的典型发生时刻是应用**已经在后台**，而 Android 的任务快照在 Activity 停止那一刻就拍完了、
 * 之后不再刷新 ⇒ 锁上之后最近任务里那张缩略图仍是锁定前的一屏（节点名/订阅名/流量数字可读），
 * 全程不需要密码。遮罩在这一格帮不了忙：快照根本早于遮罩存在。
 */
describe('F FLAG_SECURE：跟着开关走，两个方向都要有', () => {
  const withBridge = <T,>(run: (posted: string[]) => T): T => {
    const g = globalThis as unknown as Record<string, unknown>;
    const before = g[SECURE_SCREEN_BRIDGE];
    const posted: string[] = [];
    g[SECURE_SCREEN_BRIDGE] = { postMessage: (m: string) => posted.push(m) };
    try {
      return run(posted);
    } finally {
      if (before === undefined) delete g[SECURE_SCREEN_BRIDGE];
      else g[SECURE_SCREEN_BRIDGE] = before;
    }
  };

  it('🔴 开 ⇒ 投 `on`；关 ⇒ 投 `off`（少了 `off` 那一半 = 关掉隐私锁后截图永久不能用）', () => {
    withBridge((posted) => {
      expect(applySecureScreen(true)).toBe(true);
      expect(applySecureScreen(false)).toBe(true);
      expect(posted, '两个方向没有各投一条').toEqual([SECURE_SCREEN_ON, SECURE_SCREEN_OFF]);
    });
  });

  it('桥不在 ⇒ 如实返 false（「桥不在也算办到了」会让这条安全腿失效时无声无息）', () => {
    const g = globalThis as unknown as Record<string, unknown>;
    expect(g[SECURE_SCREEN_BRIDGE], '前一条用例没把假桥收干净').toBeUndefined();
    expect(hasSecureScreenBridge()).toBe(false);
    expect(applySecureScreen(true)).toBe(false);
    // 正向对照：桥在时它认得出来（证明上面那两个 false 不是恒 false）。
    withBridge(() => {
      expect(hasSecureScreenBridge()).toBe(true);
    });
  });

  it('🔴 生产那一跳：`useMobileAppWiring` 真的挂了它，且依赖跟着**开关**走（不是锁定态）', () => {
    const sf = parse('mobile/app-wiring.ts');
    expect(
      effectCallsIn(sf, 'useMobileAppWiring', 'applySecureScreen'),
      '移动入口没有挂 FLAG_SECURE —— 最近任务里那张缩略图仍是锁定前的一屏',
    ).toBe(true);
    expect(
      effectDepsOf(sf, 'useMobileAppWiring', 'applySecureScreen'),
      '依赖不是 `[autoPrivacyMode]` —— 跟着锁定态走等于「锁上那一刻才置 flag」，' +
        '而那一刻快照早已拍完，置了也不会重拍',
    ).toBe('[autoPrivacyMode]');
    const src = stripComments(readFileSync(join(UI_SRC, 'mobile/app-wiring.ts'), 'utf8'));
    expect(
      /applySecureScreen\(autoPrivacyMode\)/.test(src),
      '喂进去的不是那个开关 —— 恒传字面量时这条腿要么永不生效、要么永远禁着用户的截图',
    ).toBe(true);
  });

  it('🔴 跨语言：Kotlin 侧桥名与两条载荷逐字相同，且 `addFlags`/`clearFlags` 两条腿都在', () => {
    const kt = maskRustComments(
      readFileSync(
        join(UI_SRC, '../../src-tauri/gen/android/app/src/main/java/com/polaris2/app/MainActivity.kt'),
        'utf8',
      ),
    );
    expect(kt.length, 'MainActivity.kt 读到的是空文件 —— 判据面塌了').toBeGreaterThan(400);
    const pick = (name: string): string | undefined =>
      new RegExp(`private const val ${name}\\s*=\\s*"([^"]+)"`).exec(kt)?.[1];
    expect(
      pick('SECURE_SCREEN_BRIDGE'),
      '两侧桥名漂了 —— `postMessage` 打在 undefined 上，隐私锁开着而快照照样可读、运行期零报错',
    ).toBe(SECURE_SCREEN_BRIDGE);
    expect(pick('SECURE_SCREEN_ON')).toBe(SECURE_SCREEN_ON);
    expect(pick('SECURE_SCREEN_OFF')).toBe(SECURE_SCREEN_OFF);
    // 收信口装在 WebView 建好那一刻（不是「整份文件里出现过」）。
    const created = /fun onWebViewCreate\([\s\S]*?\n  \}/.exec(kt)?.[0] ?? '';
    expect(created, '收信口没装 —— `window.polarisSecureScreen` 永远不存在').toContain(
      'installSecureScreenBridge(webView)',
    );
    const fn = /fun installSecureScreenBridge\([\s\S]*?\n  \}/.exec(kt)?.[0] ?? '';
    expect(fn.length, '`installSecureScreenBridge` 的函数体切不出来').toBeGreaterThan(80);
    /*
     * 🔴 两条腿逐个断言。只留 `addFlags` 的表现是「关掉隐私锁之后截图永久不能用，重装才恢复」——
     * 那不是一句更严格的安全策略，是一个用户改不回来的副作用。
     */
    expect(fn, '缺 `addFlags` —— FLAG_SECURE 根本没置上，最近任务里那一屏照样可读').toContain(
      'window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)',
    );
    expect(fn, '缺 `clearFlags` —— 关掉隐私锁之后用户的截图能力再也回不来').toContain(
      'window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)',
    );
  });

  /*
   * 回前台遮挡（Android）。WebView 回前台先画离开前那一帧，页面判锁要一次 IPC：
   * 不盖的表现是锁屏挂上之前原页面露出约一秒（2026-12-18 模拟器录屏 17 帧）。
   */
  const mainActivity = (): string =>
    readFileSync(
      join(UI_SRC, '../../src-tauri/gen/android/app/src/main/java/com/polaris2/app/MainActivity.kt'),
      'utf8',
    );
  const resumeScript = (seq: number): string => {
    const js = /private const val PRIVACY_RESUME_JS = """([\s\S]*?)"""/.exec(mainActivity())?.[1];
    expect(js, '`PRIVACY_RESUME_JS` 切不出来').toBeTruthy();
    return (js ?? '').replace('__SEQ__', String(seq));
  };
  const runResume = (seq: number, hook: (() => Promise<void>) | undefined) => {
    const posted: string[] = [];
    const frames: Array<() => void> = [];
    const win = { __polarisPrivacyResume: hook, polarisSecureScreen: { postMessage: (m: string) => posted.push(m) } };
    const raf = (cb: () => void) => frames.push(cb);
    // 跑的是原生注入页面的那段脚本本身。
    const result = new Function('window', 'requestAnimationFrame', `return ${resumeScript(seq)};`)(win, raf) as boolean;
    return { result, posted, frames };
  };
  const flush = async () => {
    for (let i = 0; i < 5; i++) await Promise.resolve();
  };

  it('🔴 回前台握手：钩子不在 ⇒ 返 false 让原生立即撤；在 ⇒ 判完锁再等两帧才回执本次序号', async () => {
    const missing = runResume(3, undefined);
    expect(missing.result, '钩子不在时没有告诉原生 —— 遮挡会一直挂着').toBe(false);
    expect(missing.posted).toEqual([]);

    let finish = (): void => undefined;
    const hook = () => new Promise<void>((resolve) => { finish = resolve; });
    const run = runResume(7, hook);
    expect(run.result).toBe(true);
    await flush();
    expect(run.posted, '判锁还没完就回执 —— 撤遮挡时原页面露出').toEqual([]);
    finish();
    await flush();
    expect(run.frames.length).toBe(1);
    run.frames.shift()?.();
    expect(run.frames.length).toBe(1);
    expect(run.posted, '只等了一帧 —— 锁屏可能还没画出来').toEqual([]);
    run.frames.shift()?.();
    await flush();
    expect(run.posted).toEqual(['reveal:7']);

    const failing = runResume(8, () => Promise.reject(new Error('down')));
    await flush();
    failing.frames.shift()?.();
    failing.frames.shift()?.();
    await flush();
    expect(failing.posted, '钩子抛错时遮挡永远撤不掉').toEqual(['reveal:8']);
  });

  it('🔴 跨语言：遮挡只在 FLAG_SECURE 时于 onStop 盖上，onResume 握手，只认本次序号的回执', () => {
    const kt = maskRustComments(mainActivity());
    const body = (name: string): string =>
      new RegExp(`fun ${name}\\([\\s\\S]*?\\n  \\}`).exec(kt)?.[0] ?? '';
    expect(/private const val SECURE_SCREEN_REVEAL\s*=\s*"reveal:"/.test(kt)).toBe(true);
    expect(body('coverForPrivacy'), '遮挡不跟着隐私锁开关走').toMatch(
      /if \(window\.attributes\.flags and WindowManager\.LayoutParams\.FLAG_SECURE == 0\) return/,
    );
    expect(body('onStop'), '进后台没有作废旧握手、盖上遮挡').toMatch(/privacyCoverResume\.invalidate\(\)\s*coverForPrivacy\(\)/);
    expect(body('onResume'), '回前台没有握手 —— 遮挡永远撤不掉').toContain('revealAfterPrivacyCheck()');
    expect(body('revealAfterPrivacyCheck')).toMatch(
      /if \(result != "true" && privacyCoverResume\.admits\(ticket\)\) removePrivacyCover\(\)/,
    );
    expect(body('installSecureScreenBridge'), '回执不核序号 —— 旧握手能撤掉新遮挡').toContain(
      '"$SECURE_SCREEN_REVEAL${privacyCoverResume.legacySequence}" -> removePrivacyCover()',
    );
  });
});
