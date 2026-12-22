import { chromium, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import path from 'node:path';
import { beforeAll, afterAll, afterEach, describe, expect, it, vi, type TestContext } from 'vitest';
import { mkdirSync, writeFileSync } from 'node:fs';
import type { Rule, ServerConfig } from '@/contracts/types';
import { RUNTIME_APPLY_POLL_INTERVAL_MS } from '@/components/layout/runtime-apply-polling';
import enUS from '@/i18n/locales/en-US.json';
import zhCN from '@/i18n/locales/zh-CN.json';
import fa from '@/i18n/locales/fa.json';

type FixtureLanguage = 'en-US' | 'zh-CN' | 'fa';
const fixtureCopy = { 'en-US': enUS, 'zh-CN': zhCN, fa };

const CASE_BUDGET_MS = 5_000;
const CLEANUP_BUDGET_MS = 4_000;
const EVIDENCE_BUDGET_MS = 250;
const fixtureCases = new Map<string, FixtureCase>();
const browserCases = new WeakMap<Browser, Set<FixtureCase>>();
const pageCases = new WeakMap<Page, FixtureCase>();
const ownedBrowsers = new WeakMap<Browser, FixtureCase>();

// A race here only bounds observation. Cancellation always closes the real
// context; an unobserved completion remains owned and blocks later admission.
async function observeUntil<T>(work: Promise<T>, deadline: number) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const result = work.then(value => ({ settled: true as const, value }), () => ({ settled: true as const, failed: true as const }));
  try {
    return await Promise.race([result, new Promise<{ settled: false }>(resolve => {
      timer = setTimeout(() => resolve({ settled: false }), Math.max(0, deadline - performance.now()));
    })]);
  } finally { clearTimeout(timer); }
}

class FixtureCase {
  readonly started = performance.now();
  readonly deadline = this.started + CASE_BUDGET_MS;
  readonly contexts = new Map<BrowserContext, { closed: boolean; closeSettled: boolean; close?: Promise<void> }>();
  readonly pending = new Set<Promise<unknown>>();
  readonly errors: string[] = [];
  readonly phases: Record<string, unknown>[] = [];
  readonly browser: Browser;
  bodySettled = false;
  cancelled = false;
  finishing = false;
  mode: string | null = null;
  enabled: boolean | null = null;
  previewCalls: number | null = null;
  hasPayload: boolean | null = null;
  evidence: 'not-requested' | 'complete' | 'missing' | 'expired' = 'not-requested';
  private body: Promise<unknown> = Promise.resolve();
  private timer: ReturnType<typeof setTimeout>;
  private readonly proxies = new WeakMap<object, object>();
  private readonly onAbort = () => this.cancel();

  constructor(readonly id: string, readonly name: string, readonly signal: AbortSignal, readonly real: Browser) {
    const siblings = browserCases.get(real) ?? new Set<FixtureCase>();
    browserCases.set(real, siblings);
    this.browser = new Proxy(real, { get: (target, key) => {
      if (key === 'newPage') return (options?: Parameters<Browser['newPage']>[0]) => this.newPage(options);
      if (key === 'newContext') return (options?: Parameters<Browser['newContext']>[0]) => this.ownedContext(options);
      if (key === 'contexts') return () => { this.fence(); return [...this.contexts].filter(([, value]) => !value.closed).map(([context]) => this.contextView(context)); };
      if (key === 'close') return () => { throw new Error('fixture-suite-browser-not-case-owned'); };
      const value = Reflect.get(target, key, target);
      return typeof value === 'function' ? value.bind(target) : value;
    } });
    ownedBrowsers.set(this.browser, this);
    this.timer = setTimeout(() => this.cancel(), Math.max(0, this.remaining()));
    signal.addEventListener('abort', this.onAbort, { once: true });
    this.record('case', 'start');
    // A previous timed-out body cannot obtain a page under this case's identity.
    if ([...siblings].some(scope => !scope.drained())) this.errors.push('fixture-previous-case-unsettled');
    siblings.add(this);
    if (signal.aborted) this.cancel();
  }

  remaining() { return Math.max(0, this.deadline - performance.now()); }
  record(phase: string, event: string, at = performance.now()) {
    if (this.phases.length === 48) this.phases.shift();
    this.phases.push({ phase, event, atMs: at - this.started, remainingMs: Math.max(0, this.deadline - at), mode: this.mode, enabled: this.enabled });
  }
  snapshot() {
    return { caseId: this.id, caseName: this.name, budgetMs: CASE_BUDGET_MS, mode: this.mode, enabled: this.enabled,
      previewCalls: this.previewCalls, hasPayload: this.hasPayload, aborted: this.cancelled, bodySettled: this.bodySettled,
      pendingAdmissionsAndOperations: this.pending.size, ownedContexts: this.contexts.size,
      closedContexts: [...this.contexts.values()].filter(value => value.closed).length,
      closeAcknowledgedContexts: [...this.contexts.values()].filter(value => value.closeSettled).length, evidence: this.evidence, phases: this.phases };
  }
  fence() {
    if (this.signal.aborted || this.remaining() === 0) this.cancel();
    if (this.cancelled || this.finishing || this.bodySettled) throw this.signal.reason ?? new Error('fixture-case-cancelled');
    if (this.errors.includes('fixture-previous-case-unsettled')) throw new Error('fixture-previous-case-unsettled');
  }
  round(mode: string | null, enabled: boolean | null = null) {
    this.mode = mode && /^[a-z0-9-]{1,48}$/.test(mode) ? mode : null;
    this.enabled = enabled;
    this.record('round', 'attempt');
    this.fence();
    this.record('round', 'start');
  }
  cancel() {
    if (!this.cancelled) { this.cancelled = true; this.record('case', 'abort'); }
    for (const context of this.contexts.keys()) void this.closeContext(context);
  }
  closeContext(context: BrowserContext) {
    const owned = this.contexts.get(context);
    if (!owned) throw new Error('fixture-context-not-owned');
    if (!owned.close) owned.close = (async () => {
      this.record('context-close', 'start');
      try { await context.close(); owned.closed = true; this.record('context-close', 'end'); }
      catch { this.errors.push('fixture-context-close-failed'); }
      owned.closeSettled = true;
      this.releaseIfDrained();
    })();
    return owned.close;
  }
  private track<T>(work: Promise<T>) {
    this.pending.add(work);
    void work.then(() => { this.pending.delete(work); this.releaseIfDrained(); }, () => { this.pending.delete(work); this.releaseIfDrained(); });
    return work;
  }
  async step<T>(phase: string, action: () => Promise<T>) {
    this.fence(); this.record(phase, 'start');
    try { const value = await this.track(action()); this.fence(); this.record(phase, 'end'); return value; }
    catch (error) { this.record(phase, 'rejected'); throw error; }
  }
  async newContext(options?: Parameters<Browser['newContext']>[0]) {
    this.fence(); this.record('new-context', 'start');
    const work = (async () => {
      const context = await this.real.newContext(options);
      const owned = { closed: false, closeSettled: false };
      this.contexts.set(context, owned);
      context.on?.('close', () => { owned.closed = true; this.releaseIfDrained(); });
      if (this.cancelled || this.finishing || this.bodySettled || this.signal.aborted || this.remaining() === 0) {
        this.record('new-context', 'late-close'); await this.closeContext(context); this.fence();
      }
      this.fence(); this.record('new-context', 'end');
      return context;
    })();
    return this.track(work);
  }
  async newPage(options?: Parameters<Browser['newPage']>[0]) {
    const context = await this.newContext(options);
    if (this.cancelled || this.finishing || this.bodySettled || this.signal.aborted || this.remaining() === 0) await this.closeContext(context);
    this.fence();
    return this.pageInContext(context);
  }
  private ownedContext(options?: Parameters<Browser['newContext']>[0]) {
    return this.track((async () => {
      const context = await this.newContext(options);
      if (this.cancelled || this.finishing || this.bodySettled || this.signal.aborted || this.remaining() === 0) {
        this.record('new-context-publication', 'late-close'); await this.closeContext(context); this.fence();
      }
      this.fence(); return this.contextView(context);
    })());
  }
  private contextView(context: BrowserContext): BrowserContext {
    const previous = this.proxies.get(context); if (previous) return previous as BrowserContext;
    const proxy = new Proxy(context, { get: (target, key) => {
      if (key === 'newPage') return () => this.pageInContext(context);
      if (key === 'close') return () => this.step('context.close', () => this.closeContext(context));
      const value = Reflect.get(target, key, target);
      if (typeof value !== 'function') return value;
      return (...args: unknown[]) => {
        this.fence();
        context.setDefaultTimeout(Math.max(1, this.remaining()));
        context.setDefaultNavigationTimeout(Math.max(1, this.remaining()));
        const answer = Reflect.apply(value, target, args);
        if (answer && typeof (answer as { then?: unknown }).then === 'function') return this.step('context.' + String(key), () => Promise.resolve(answer));
        this.fence(); return answer;
      };
    } });
    this.proxies.set(context, proxy); return proxy;
  }
  private async pageInContext(context: BrowserContext) {
    if (this.cancelled || this.finishing || this.bodySettled || this.signal.aborted || this.remaining() === 0) await this.closeContext(context);
    this.fence(); this.record('new-page', 'start');
    const work = (async () => {
      const page = await context.newPage();
      if (this.cancelled || this.finishing || this.bodySettled || this.signal.aborted || this.remaining() === 0) {
        this.record('new-page', 'late-close');
        try { await page.close(); } catch { /* The owned context close remains authoritative. */ }
        await this.closeContext(context); this.fence();
      }
      this.fence(); this.record('new-page', 'end');
      const scoped = this.wrap(page, page, context);
      pageCases.set(scoped, this); pageCases.set(page, this);
      return scoped;
    })();
    return this.track(work);
  }
  private wrap<T extends object>(value: T, page: Page, context: BrowserContext): T {
    const old = this.proxies.get(value); if (old) return old as T;
    const factories = new Set(['locator', 'getByRole', 'getByText', 'getByLabel', 'getByPlaceholder', 'getByTestId', 'getByTitle', 'getByAltText', 'frameLocator', 'first', 'last', 'nth', 'filter', 'and', 'or', 'context']);
    const proxy = new Proxy(value, { get: (target, key) => {
      const member = Reflect.get(target, key, target);
      if ((key === 'keyboard' || key === 'mouse') && member) return this.wrap(member, page, context);
      if (typeof member !== 'function') return member;
      return (...args: unknown[]) => {
        this.fence();
        page.setDefaultTimeout(Math.max(1, this.remaining()));
        page.setDefaultNavigationTimeout(Math.max(1, this.remaining()));
        if (value === context && key === 'newPage') return this.pageInContext(context);
        if (value === context && key === 'close') return this.step('context.close', () => this.closeContext(context));
        if (value === page && key === 'close') return this.step('page.close', async () => { await page.close(...args as Parameters<Page['close']>); await this.closeContext(context); });
        const started = performance.now();
        const result = Reflect.apply(member, target, args);
        if (result && typeof result.then === 'function') {
          this.record('page.' + String(key), 'start', started);
          return this.track(Promise.resolve(result).then(answer => {
            this.fence(); this.record('page.' + String(key), 'end');
            return key === 'newCDPSession' && answer && typeof answer === 'object' ? this.wrap(answer, page, context) : answer;
          }, error => { this.record('page.' + String(key), 'rejected'); throw error; }));
        }
        this.fence();
        if (factories.has(String(key))) return this.wrap(result, page, context);
        return result;
      };
    } });
    this.proxies.set(value, proxy); return proxy;
  }
  run<T>(body: (browser: Browser) => Promise<T>) {
    this.body = Promise.resolve().then(() => { this.fence(); return body(this.browser); });
    return this.body.finally(() => { this.bodySettled = true; clearTimeout(this.timer); this.record('body', 'settled'); this.releaseIfDrained(); }) as Promise<T>;
  }
  drained() { return this.bodySettled && this.pending.size === 0 && [...this.contexts.values()].every(value => value.closed && value.closeSettled); }
  releaseIfDrained() { if (this.finishing && this.drained()) { this.signal.removeEventListener('abort', this.onAbort); browserCases.get(this.real)?.delete(this); } }
  async finish(deadline: number) {
    this.finishing = true;
    for (const context of this.contexts.keys()) void this.closeContext(context);
    const settled = await observeUntil(Promise.allSettled([this.body, ...this.pending, ...[...this.contexts.values()].map(value => value.close)]), deadline);
    if (!settled.settled || !this.drained()) this.errors.push('fixture-case-unsettled');
    clearTimeout(this.timer); this.releaseIfDrained();
  }
}

function runFixtureCase<T>(context: TestContext, browser: Browser, body: (browser: Browser) => Promise<T>) {
  const scope = new FixtureCase(context.task.id, context.task.name, context.signal, browser);
  fixtureCases.set(context.task.id, scope);
  return scope.run(body);
}

async function fixturePhase<T>(page: Page, phase: string, action: () => Promise<T>) {
  const scope = pageCases.get(page);
  return scope ? scope.step(phase, action) : action();
}

async function fixtureFacts(page: Page) {
  const scope = pageCases.get(page); if (!scope) return;
  const facts = await scope.step('fixture-facts', () => page.evaluate(() => {
    const state = (window as any).__transactions;
    return { previewCalls: typeof state?.previewCalls === 'number' ? state.previewCalls : null,
      hasPayload: typeof state?.payload === 'function' ? state.payload() != null : null };
  }));
  scope.previewCalls = facts.previewCalls; scope.hasPayload = facts.hasPayload;
}
function assertFixtureLocale(snapshot: unknown, language: FixtureLanguage) {
  expect(snapshot).toEqual({ language, resolvedLanguage: language, direction: language === 'fa' ? 'rtl' : 'ltr', resourceLoaded: true,
    sample: fixtureCopy[language].feedback.subscriptionSaved });
}

async function openFixture(page: Page, url: string, transactionLanguage: FixtureLanguage = 'en-US') {
  const target = new URL(url);
  pageCases.get(page)?.round(target.searchParams.get('mode'), target.searchParams.has('enabled') ? target.searchParams.get('enabled') === 'true' : null);
  const feedback = target.pathname === '/__feedback';
  const language = (feedback ? target.searchParams.get('lang') || 'zh-CN' : transactionLanguage) as FixtureLanguage;
  const key = feedback ? '__feedback' : '__transactions';
  await fixturePhase(page, 'bootstrap-navigation', () => page.goto(url));
  // goto does not await async ES-module evaluation (including lazy locale chunks).
  // This is within the existing test timeout; it never repeats an application action.
  await fixturePhase(page, 'bootstrap-ready', () => page.waitForFunction(name => (window as unknown as Record<string, { ready?: boolean }>)[name]?.ready === true, key));
  const bootstrap = await fixturePhase(page, 'bootstrap-locale', () => page.evaluate(name => (window as unknown as Record<string, { bootstrap: unknown }>)[name].bootstrap, key));
  assertFixtureLocale(bootstrap, language);
  if (!feedback) await fixtureFacts(page);
  if (feedback && target.searchParams.has('helper-bridge')) {
    if (target.searchParams.has('recovery')) {
      await page.waitForFunction(() => (window as any).__feedback.privacyApplied && (window as any).__feedback.trayReads >= 1);
      expect(await page.evaluate('window.__feedback.unexpected')).toEqual([]);
      return;
    }
    await page.waitForFunction(() => {
      const state = (window as any).__feedback;
      return state.privacyApplied && state.configReads > 0 && state.cleanExitReads === 1 && state.pendingAcks > 0 && state.trayReads === 1;
    });
    expect(await page.evaluate('window.__feedback.unexpected')).toEqual([]);
  }
}

async function closeFixturePages(browser: Browser | undefined, failed: boolean, name: string, owner?: FixtureCase, evidenceBudget = EVIDENCE_BUDGET_MS) {
  const cleanupErrors: string[] = [];
  if (!browser) return cleanupErrors;
  const cleanupDeadline = performance.now() + CLEANUP_BUDGET_MS;
  const evidenceDeadline = Math.min(cleanupDeadline, performance.now() + evidenceBudget);
  const contexts = owner ? [...owner.contexts.keys()] : browser.contexts();
  if (owner) { owner.finishing = true; if (failed) owner.evidence = owner.cancelled ? 'expired' : 'missing'; }
  for (const context of contexts) {
    try {
      if (failed) for (const [index, page] of context.pages().entries()) {
        if (page.isClosed()) continue;
        try {
          if (performance.now() >= evidenceDeadline) { if (owner) owner.evidence = 'expired'; continue; }
          const output = path.join(fixtureOutputRoot, 'feedback');
          mkdirSync(output, { recursive: true });
          const stem = 'failed-' + name.replace(/[^a-zA-Z0-9-]/g, '-').slice(0, 100)
            + (owner ? '-' + owner.id.replace(/[^a-zA-Z0-9-]/g, '-').slice(0, 64) : '') + '-' + index;
          const capture = async () => {
          const state = await page.evaluate(() => {
            const globals = window as unknown as Record<string, Record<string, unknown> | undefined>;
            const transactions = globals.__transactions;
            const feedback = globals.__feedback;
            const count = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
            return { locale: document.documentElement.lang, documentReadyState: document.readyState,
              transactionsReady: transactions?.ready === true, feedbackReady: globals.__feedback?.ready === true,
              // Only bounded synthetic fixture counts, never arbitrary DOM/IPC values.
              feedbackCounts: { installs: count(feedback?.installs), checks: count(feedback?.checks),
                privacyReads: count(feedback?.privacyReads), privacyApplied: feedback?.privacyApplied === true,
                cleanExitReads: count(feedback?.cleanExitReads), pendingAcks: count(feedback?.pendingAcks), trayReads: count(feedback?.trayReads) },
              dialogs: { attached: document.querySelectorAll('dialog').length, open: document.querySelectorAll('dialog[open]').length,
                hidden: document.querySelectorAll('dialog[aria-hidden="true"]').length },
              transactionCounts: { runtimeStatusReads: count(transactions?.runtimeStatusReads),
                applyCalls: count(transactions?.applyCalls), writes: count(transactions?.writes),
                persistenceRetries: Array.isArray(transactions?.persistenceTransactions) ? transactions.persistenceTransactions.length : null } };
          });
          if (performance.now() >= evidenceDeadline) throw new Error('fixture-evidence-expired');
          writeFileSync(path.join(output, stem + '.json'), JSON.stringify({ fixtureOnly: true, state, phases: owner?.snapshot() }, null, 2));
          const png = await page.screenshot({ fullPage: true, timeout: Math.max(1, evidenceDeadline - performance.now()) });
          if (performance.now() >= evidenceDeadline) throw new Error('fixture-evidence-expired');
          writeFileSync(path.join(output, stem + '.png'), png);
          };
          const result = await observeUntil(capture(), evidenceDeadline);
          if (owner && owner.evidence !== 'expired') owner.evidence = result.settled ? ('failed' in result ? 'missing' : 'complete') : 'expired';
          if (!result.settled) console.warn('[fixture] failure evidence expired');
        } catch { console.warn('[fixture] failure evidence unavailable'); }
      }
    } catch {
      // Evidence enumeration is also best-effort; it must not skip later contexts.
      console.warn('[fixture] failure evidence unavailable');
    } finally {
      // Real close starts even if evaluation/screenshot never settled.
      const close = owner ? owner.closeContext(context) : context.close();
      const result = await observeUntil(close, cleanupDeadline);
      if (!result.settled) cleanupErrors.push('fixture-context-close-unsettled');
      else if ('failed' in result) cleanupErrors.push('fixture-context-close-failed');
    }
  }
  if (owner) {
    await owner.finish(cleanupDeadline);
    cleanupErrors.push(...owner.errors);
    if (failed || cleanupErrors.length) {
      const output = path.join(fixtureOutputRoot, 'feedback');
      mkdirSync(output, { recursive: true });
      const stem = 'failed-' + name.replace(/[^a-zA-Z0-9-]/g, '-').slice(0, 100) + '-' + owner.id.replace(/[^a-zA-Z0-9-]/g, '-').slice(0, 64);
      writeFileSync(path.join(output, stem + '-phases.json'), JSON.stringify({ fixtureOnly: true, lifecycle: owner.snapshot(), cleanupErrors }, null, 2));
    }
    if (owner.drained()) fixtureCases.delete(owner.id);
  }
  return cleanupErrors;
}

function enforceFixtureCleanup(errors: string[], alreadyFailed: boolean, metadata: object) {
  if (errors.length === 0) return;
  const receipt = { fixtureCleanupErrors: errors };
  Object.assign(metadata, receipt);
  if (!alreadyFailed) throw new Error('fixture-context-cleanup-failed');
  // Keep the original test error as primary, while attaching fixed secondary evidence.
  console.error('[fixture] additional context cleanup failure');
  return receipt;
}

describe('browser fixture locale contract (independent expected copy)', () => {
  it.each(['en-US', 'zh-CN', 'fa'] as const)('requires actual %s resources, not just a language label', language => {
    const snapshot = { language, resolvedLanguage: language, direction: language === 'fa' ? 'rtl' : 'ltr', resourceLoaded: true, sample: fixtureCopy[language].feedback.subscriptionSaved };
    assertFixtureLocale(snapshot, language);
    expect(() => assertFixtureLocale({ ...snapshot, resourceLoaded: false }, language)).toThrow();
    expect(() => assertFixtureLocale({ ...snapshot, direction: language === 'fa' ? 'ltr' : 'rtl' }, language)).toThrow();
    expect(() => assertFixtureLocale({ ...snapshot, resolvedLanguage: 'fallback' }, language)).toThrow();
    expect(() => assertFixtureLocale({ ...snapshot, sample: 'missing-key' }, language)).toThrow();
    if (language !== 'en-US') expect(() => assertFixtureLocale({ ...snapshot, sample: enUS.feedback.subscriptionSaved }, language)).toThrow();
  });
});

describe('browser fixture cleanup failure contract', () => {
  it('closes late context/page admissions under the cancelled original case before rejecting publication', async () => {
    for (const late of ['context', 'page'] as const) {
      let releaseContext!: (value: BrowserContext) => void;
      let releasePage!: (value: Page) => void;
      let releaseClose!: () => void;
      let reached!: () => void;
      const contextResult = new Promise<BrowserContext>(resolve => { releaseContext = resolve; });
      const pageResult = new Promise<Page>(resolve => { releasePage = resolve; });
      const closeResult = new Promise<void>(resolve => { releaseClose = resolve; });
      const creationReached = new Promise<void>(resolve => { reached = resolve; });
      let contextsCreated = 0;
      let pagesCreated = 0;
      let contextsClosed = 0;
      let latePagesClosed = 0;
      let published = 0;
      const page = { close: async () => { latePagesClosed++; } } as unknown as Page;
      const context = { on: () => {},
        newPage: () => { pagesCreated++; reached(); return pageResult; },
        close: async () => { contextsClosed++; await closeResult; },
      } as unknown as BrowserContext;
      const browser = { newContext: () => { contextsCreated++; if (late === 'context') reached(); return contextResult; } } as unknown as Browser;
      const controller = new AbortController();
      const scope = new FixtureCase('late-' + late, 'synthetic late admission', controller.signal, browser);
      const body = scope.run(async owned => { await owned.newPage(); published++; });
      const result = body.then(() => 'published', () => 'rejected');
      if (late === 'page') releaseContext(context);
      await creationReached;
      controller.abort(new Error('synthetic cancellation'));
      if (late === 'context') releaseContext(context); else releasePage(page);
      // Close has started, but a pending close acknowledgement must not be
      // mistaken for a settled body or permission to admit the next case.
      await Promise.resolve(); await Promise.resolve();
      expect(published).toBe(0);
      expect(scope.bodySettled).toBe(false);
      const next = new FixtureCase('next-' + late, 'synthetic next case', new AbortController().signal, browser);
      await expect(next.run(async owned => { await owned.newPage(); })).rejects.toThrow('fixture-previous-case-unsettled');
      await next.finish(performance.now() + 100);
      expect(contextsCreated).toBe(1);
      releaseClose();
      expect(await result).toBe('rejected');
      await scope.finish(performance.now() + 100);
      expect(contextsClosed).toBe(1);
      expect(pagesCreated).toBe(late === 'page' ? 1 : 0);
      expect(latePagesClosed).toBe(late === 'page' ? 1 : 0);
      expect(scope.bodySettled).toBe(true);
      expect(scope.drained()).toBe(true);
      expect(scope.phases.some(value => value.event === 'late-close')).toBe(true);
    }
  });
  it('expires suspended failure evidence and still awaits actual owned context close', async () => {
    let closed = 0;
    let releaseEvidence!: (value: unknown) => void;
    const suspended = new Promise<unknown>(resolve => { releaseEvidence = resolve; });
    const page = { isClosed: () => closed > 0, evaluate: () => suspended, close: async () => {},
      setDefaultTimeout: () => {}, setDefaultNavigationTimeout: () => {},
    } as unknown as Page;
    const context = { on: () => {}, newPage: async () => page, pages: () => [page], close: async () => { closed++; } } as unknown as BrowserContext;
    const browser = { newContext: async () => context } as unknown as Browser;
    const scope = new FixtureCase('evidence-budget', 'synthetic bounded evidence', new AbortController().signal, browser);
    await scope.run(async owned => { await owned.newPage(); });
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      expect(await closeFixturePages(browser, true, 'synthetic bounded evidence', scope, 5)).toEqual([]);
      expect(closed).toBe(1);
      expect(scope.evidence).toBe('expired');
      expect(scope.bodySettled).toBe(true);
      expect(scope.drained()).toBe(true);
      releaseEvidence({ synthetic: true });
      await Promise.resolve(); await Promise.resolve();
      expect(scope.evidence).toBe('expired');
    } finally { releaseEvidence({ synthetic: true }); warn.mockRestore(); }
  });
  it('attempts every context after multiple close failures and only returns fixed codes', async () => {
    const attempts: number[] = [];
    const browser = { contexts: () => [0, 1, 2].map(index => ({
      pages: () => [], close: async () => { attempts.push(index); if (index !== 1) throw new Error('private-detail'); },
    })) } as unknown as Browser;
    const errors = await closeFixturePages(browser, false, 'synthetic');
    expect(attempts).toEqual([0, 1, 2]);
    expect(errors).toEqual(['fixture-context-close-failed', 'fixture-context-close-failed']);
    expect(JSON.stringify(errors)).not.toContain('private-detail');
  });
  it('fails a previously successful test when cleanup is incomplete', () => {
    const metadata = {};
    expect(() => enforceFixtureCleanup(['fixture-context-close-failed'], false, metadata)).toThrow('fixture-context-cleanup-failed');
    expect(metadata).toEqual({ fixtureCleanupErrors: ['fixture-context-close-failed'] });
  });
  it('preserves an existing primary failure and attaches the secondary fixed cleanup fact', () => {
    const primary = new Error('original assertion');
    const metadata = { primary };
    const report = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      expect(() => enforceFixtureCleanup(['fixture-context-close-failed'], true, metadata)).not.toThrow();
      expect(metadata.primary).toBe(primary);
      expect(metadata).toEqual({ primary, fixtureCleanupErrors: ['fixture-context-close-failed'] });
      expect(report).toHaveBeenCalledExactlyOnceWith('[fixture] additional context cleanup failure');
    } finally { report.mockRestore(); }
  });
  it('keeps evidence failures best-effort while closing all contexts', async () => {
    const closed: number[] = [];
    const browser = { contexts: () => [0, 1].map(index => ({
      pages: () => { throw new Error('evidence-unavailable'); }, close: async () => { closed.push(index); },
    })) } as unknown as Browser;
    const report = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      expect(await closeFixturePages(browser, true, 'synthetic')).toEqual([]);
      expect(closed).toEqual([0, 1]);
      expect(() => enforceFixtureCleanup([], false, {})).not.toThrow();
    } finally { report.mockRestore(); }
  });
});

// The real UI consumers run against deferred, synthetic API receipts. No native mutation/network.
const root = path.resolve(import.meta.dirname, '../../..');
// CI keeps its existing test-results location; local isolated runs can keep all
// synthetic evidence outside the checkout without touching user browser data.
const fixtureOutputRoot = path.resolve(process.env.POLARIS_FIXTURE_OUTPUT_DIR || path.join(root, 'test-results'));
const entry = `
import React, { useState, useLayoutEffect } from 'react';
import { flushSync } from 'react-dom';
import { useSubscriptionProgressStore } from '/src/store/use-subscription-progress-store';
import { setToastImpl } from '/src/lib/error-handler';
import { createRoot } from 'react-dom/client';
import { DialogHost } from '/src/components/dialogs/DialogHost';
import { FloatingActionDock } from '/src/shared/FloatingActions';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { useDialogStore } from '/src/components/dialogs/dialog-store';
import { useVpnStatusStore } from '/src/store/use-vpn-status-store';
import { useSubscriptionCreateOperationStore } from '/src/store/subscription-create-operation-store';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { configBaseVersion, configContentDigest } from '/src/lib/staged-config';
import type { IdentityConflicts } from '/src/domain/identity-repair/model';
import '/src/mobile/screens/rules/rules-screen.css';
import { useAppPresetsStore } from '/src/store/use-app-presets-store';
import '/src/mobile/nodes/nodes.css';
import '/src/mobile/connections/connections.css';
import { systemApi, autoStartApi, privacyApi } from '/src/ipc/api-client';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { api } from '/src/ipc';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import { resolveConfirmText } from '/src/domain/confirm-text';
import '/src/styles/index.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
import '/src/mobile/screens/rules/rules-screen.css';
import '/src/mobile/screens/rules/rules-redesign.css';
// A fresh context's explicit navigator locale drives the real lazy resource loader.
const mode = new URLSearchParams(location.search).get('mode');
if (mode === 'dns') (await import('/src/lib/tooltip-engine')).initTooltips();
// Keep the original CSS cascade and real component exports, but do not make
// every fresh page load screens that its existing render branches cannot use.
const [
  { NodeMenu }, { SubFormPanel }, { default: PendingChangesBar }, { MobilePendingBar },
  { useNodeActions }, { NodesBatchBar }, { RulesScreen }, { MobileRulesScreen },
  { MobileNodesScreen }, { MobileConnectionsScreen }, { ResCatalogPanel }, { WarpPanel }, { TsSettingsPanel },
  { default: ConnectionsScreen }, { default: AppUpdateBanner }, { default: LogsScreen }, { default: LockOverlay },
] = await Promise.all([
  mode === 'node-menu' ? import('/src/components/screens/home/NodeMenu') : { NodeMenu: undefined },
  mode === 'mobile-subscription-edit' ? import('/src/mobile/forms/SubFormPanel') : { SubFormPanel: undefined },
  mode === 'apply' ? import('/src/components/layout/PendingChangesBar') : { default: undefined },
  mode === 'mobile-apply' ? import('/src/mobile/MobilePendingBar') : { MobilePendingBar: undefined },
  mode === 'selection' ? import('/src/components/screens/nodes/use-node-actions') : { useNodeActions: undefined },
  mode === 'selection' ? import('/src/components/screens/nodes/NodesBatchBar') : { NodesBatchBar: undefined },
  mode === 'route' || mode === 'dns' ? import('/src/components/screens/rules/RulesScreen') : { RulesScreen: undefined },
  mode === 'mobile-route' || mode === 'mobile-dns' ? import('/src/mobile/screens/rules/RulesScreen') : { MobileRulesScreen: undefined },
  mode === 'mobile-nodes' ? import('/src/mobile/nodes/MobileNodesScreen') : { MobileNodesScreen: undefined },
  mode === 'connections' ? import('/src/mobile/connections/MobileConnectionsScreen') : { MobileConnectionsScreen: undefined },
  mode === 'resources' ? import('/src/mobile/forms/ResourceAddPanel') : { ResCatalogPanel: undefined },
  mode === 'mobile-warp' ? import('/src/mobile/forms/WarpPanel') : { WarpPanel: undefined },
  mode === 'mobile-ts' ? import('/src/mobile/forms/TsSettingsPanel') : { TsSettingsPanel: undefined },
  mode === 'desktop-connections' ? import('/src/components/screens/connections/ConnectionsScreen') : { default: undefined },
  mode === 'update-banner' ? import('/src/components/layout/AppUpdateBanner') : { default: undefined },
  mode === 'desktop-logs' ? import('/src/components/screens/logs/LogsScreen') : { default: undefined },
  mode === 'desktop-lock-overlay' ? import('/src/components/layout/LockOverlay') : { default: undefined },
]);
await i18nReady;
const SettingsDns = mode === 'desktop-settings-dns' ? (await import('/src/components/screens/settings/SettingsDns')).default : undefined;
const SettingsGeneral = mode === 'desktop-settings-general' ? (await import('/src/components/screens/settings/SettingsGeneral')).default : undefined;
const VpnNodes = mode === 'desktop-vpn' ? (await import('/src/components/screens/nodes/NodesScreen')).NodesScreen
  : mode === 'mobile-vpn' ? (await import('/src/mobile/nodes/MobileNodesScreen')).MobileNodesScreen : undefined;
const initialGeneration = Number(new URLSearchParams(location.search).get('generation') ?? '10');
const test = window.__transactions = { writes: 0, release: null, events: null };
const config = { servers: [], subscriptions: [], trafficRules: [], dnsRules: [], dnsServers: [], dnsServerGroups: [], proxyMode: 'smart', routeRuleOrder: [], dnsRuleOrder: [],
  defaultFakeIpFilterList: ['captive.apple.com', 'ntp.org'] };
useAppStore.setState({ config, servers: [], rules: [], dnsRules: [], privacyMode: false, proxyStatus: { running: !new URLSearchParams(location.search).has('disconnected'), mainGeneration: initialGeneration }, loadConfig: async () => {} });
useStagedConfigStore.setState({ enabled: true, hydrated: true, baseline: config, entries: [], conflict: null, saveStatus: 'idle' });
if (mode === 'desktop-settings-general') {
  config.autoPrivacyMode = true;
  autoStartApi.getStatus = async () => false;
  privacyApi.hasPassword = async () => true;
  privacyApi.authMethod = async () => ({method:'password',biometry:null});
  privacyApi.setPassword = async () => {
    test.writes++;
    if (new URLSearchParams(location.search).has('defer-pw-fixture')) {
      return new Promise(resolve => {
        const release = (success = true) => { test.releasePassword = undefined; resolve({success}); };
        test.releasePassword = release;
      });
    }
    return {success:true};
  };
}
api.config.setStagedPending = async () => {};
api.config.get = async () => config;
// Same raw-document projection as ConfigManager::identity_conflicts: group only
// exact string IDs, keep source indices/order, and hash the complete JSON seed.
api.server.identityConflicts = async (): Promise<IdentityConflicts> => {
  const raw: Record<string, unknown> = JSON.parse(JSON.stringify(config));
  const nodes: Record<string, unknown>[] = Array.isArray(raw.servers)
    ? raw.servers.map(node => node !== null && typeof node === 'object' && !Array.isArray(node) ? node : {}) : [];
  const byId = new Map<string, number[]>();
  nodes.forEach((node, index) => {
    if (typeof node.id === 'string') { const indices = byId.get(node.id) ?? []; indices.push(index); byId.set(node.id, indices); }
  });
  const groups = [...byId.values()].filter(indices => indices.length > 1).sort((a, b) => a[0]! - b[0]!).map(indices => ({
    indices,
    repairable: indices.every(index => {
      const node = nodes[index]!;
      return typeof node.protocol === 'string' && node.protocol.replace(/[A-Z]/g, letter => letter.toLowerCase()) !== 'tailscale'
        && !Object.hasOwn(node, 'tailscaleSettings') && !Object.hasOwn(node, 'tailscaleCredentialIntent')
        && typeof node.id === 'string' && node.id.replace(/^\\p{White_Space}+|\\p{White_Space}+$/gu, '').length > 0;
    }),
    records: indices.map(index => {
      const node = nodes[index]!;
      return { index, name: typeof node.name === 'string' ? node.name : '', protocol: typeof node.protocol === 'string' ? node.protocol : '',
        address: typeof node.address === 'string' ? node.address : null,
        port: typeof node.port === 'number' && Number.isInteger(node.port) && node.port >= 0 && node.port < 2 ** 64 ? node.port : null };
    }),
  }));
  return { version: await configContentDigest(raw), groups };
};

api.config.onChanged = () => () => {};
if (mode === 'dns' || mode === 'desktop-settings-dns') {
  let displacedResolvers = new URLSearchParams(location.search).getAll('resolver');
  api.config.dnsTakeoverReport = async () => ({ displacedResolvers });
  if (mode === 'desktop-settings-dns') {
    useAppStore.setState({ pendingChanges: { ...useAppStore.getState().pendingChanges,
      configChanges: [{kind:'setting',field:'dnsConfig',before:null,after:null}] } });
    test.finishTakeover = () => {
      displacedResolvers = [];
      useAppStore.setState({ pendingChanges: { ...useAppStore.getState().pendingChanges, configChanges: [] } });
    };
  }
}
api.ruleResources.onProgress = () => () => {};
useAppPresetsStore.setState({ loaded: true, loading: false, presets: [] });
api.ruleResources.list = async () => [];
if (mode === 'desktop-app-add') {
  config.proxyModeType = 'tun';
  useAppStore.setState({ proxyStatus: { running: true, appliedProxyModeType: 'systemProxy', mainGeneration: initialGeneration } });
  useStagedConfigStore.setState({ enabled: false });
  api.ruleResources.getCatalog = async () => ({ items: [
    { category: 'geosite', name: 'fixture-domain' },
    { category: 'geoip', name: 'fixture-ip' },
  ] });
  api.system.listProcesses = async () => [{ name: 'Desk Helper.exe', path: 'C:/Apps/Desk Helper.exe', count: 1 }];
  api.config.mutateEntities = async mutations => {
    test.writes++;
    test.appMutations = mutations;
    config.customAppPresets = mutations.map(({ value }) => value);
    return { ...config };
  };
  useDialogStore.getState().open({ kind: 'app-add' });
}
api.config.meshRouteReport = async () => null;
api.networkProfile.onMatchChanged = () => () => {};
api.networkProfile.resolvedSources = async () => [];
api.rules.update = async () => { test.writes++; };
api.vpn.submitOpenVpn = async () => new Promise(resolve => { test.release = resolve; });
api.vpn.cancelOpenVpn = async () => {};
test.applyCalls = 0;
test.stagePersistenceDraft = () => {
  api.config.save = async candidate => { test.writes++; return { status: 'saved', config: candidate, version: 'synthetic' }; };
  useStagedConfigStore.getState().stage({ id: 'setting:mixedPort', kind: 'setting', label: 'Unrelated draft', entityPath: ['mixedPort'], nextValue: 12345 });
};
test.draftCount = () => useStagedConfigStore.getState().entries.length;
api.proxy.onStarted = listener => { test.unownedStarted = listener; return () => { test.unownedStarted = null; }; };
api.proxy.onError = listener => { test.unownedError = listener; return () => { test.unownedError = null; }; };
api.proxy.onLifecycleReady = async listener => {
  const registration = new URLSearchParams(location.search).get('listener');
  if (registration === 'failed') throw new Error('Synthetic listener registration failure');
  if (registration === 'deferred') await new Promise(resolve => { test.releaseListener = resolve; });
  test.events = listener;
  return () => { test.events = null; };
};
api.proxy.applyPendingChanges = async token => { test.applyTokens = [...(test.applyTokens ?? []), token]; test.applyCalls++; return new Promise(resolve => { test.receipt = resolve; }); };
api.proxy.confirmRuntimeImpact = async token => { test.impactTokens = [...(test.impactTokens ?? []), token]; return new Promise(resolve => { test.receipt = resolve; }); };
api.proxy.cancelRuntimeImpact = async token => { test.cancelledImpactTokens = [...(test.cancelledImpactTokens ?? []), token]; return { ok: true, status: 'cancelled' }; };
api.proxy.retryRuntimePersistence = async transactionId => { test.persistenceTransactions = [...(test.persistenceTransactions ?? []), transactionId]; return new Promise((resolve, reject) => { test.retryReceipt = resolve; test.retryReject = reject; }); };
api.proxy.runtimeApplyStatus = async transactionId => { test.runtimeStatusReads = (test.runtimeStatusReads ?? 0) + 1; test.runtimeTransactions = [...(test.runtimeTransactions ?? []), transactionId]; return new Promise(resolve => { test.statusReceipt = resolve; }); };
api.proxy.getStatus = async () => { test.statusReads = (test.statusReads ?? 0) + 1; return { running: true, mainGeneration: 99, ownedStopContext: { selectedServerId: useAppStore.getState().selectedServerId, selectionIntentGeneration: 0 } }; };
test.stack = () => useDialogStore.getState().stack.map(({ instanceId, kind, serverId }) => ({ instanceId, kind, serverId }));
test.openVpn = (serverId, challengeId = serverId + '-challenge') => {
  useVpnStatusStore.getState().setOpenVpn({ serverId, challenge: { id: challengeId, kind: 'credentials', username: 'synthetic' } });
  return useDialogStore.getState().open({ kind: 'vpn-auth', protocol: 'openvpn', serverId });
};
test.replaceChallenge = (serverId, id) => useVpnStatusStore.getState().setOpenVpn({ serverId, challenge: { id, kind: 'credentials' } });
test.clearChallenge = (serverId) => useVpnStatusStore.getState().setOpenVpn({ serverId });
let recovery;
if (mode === 'vpn') test.a = test.openVpn('a');
if (mode === 'recovery') {
  recovery = { operationId: 'op', revision: 1, phase: 'fetching', terminal: false };
  useSubscriptionCreateOperationStore.getState().accept(recovery);
  useSubscriptionCreateOperationStore.setState({ cancel: async () => recovery });
  useDialogStore.getState().open({ kind: 'sub-create-task', operationId: 'op' });
  test.fail = () => { recovery = { ...recovery, revision: 2, phase: 'failed', terminal: true }; useSubscriptionCreateOperationStore.getState().accept(recovery); };
}
if (mode === 'apply' || mode === 'mobile-apply') {
  const deferred = new URLSearchParams(location.search).has('deferredPending');
  test.publishPending = (value, configChanges) => useAppStore.getState().setPendingChanges({
    added: [], removed: [], modified: [], restartDeferred: value, configChanges,
  });
  test.publishPending(!deferred);
  // Saved intent and the later native pending PUSH are independent publications.
  if (deferred) useAppStore.setState({ config: { ...config, selectionIntent: { mode: 'auto', scope: 'global' } } });
  const schedule = window.setTimeout.bind(window);
  window.setTimeout = (callback, delay, ...args) => delay === 12000 ? (test.fallback = callback, 0) : schedule(callback, delay, ...args);
}
const ruleMode = ['route', 'dns', 'mobile-route', 'mobile-dns'].includes(mode);
const plane = mode?.endsWith('dns') ? 'dns' : 'route';
if (ruleMode) {
  const rule = { id: 'r', type: 'domain', values: ['example.com'], enabled: true, remarks: 'Rule under test', action: 'direct', effects: { [plane]: plane === 'dns' ? { enabled: true, resolver: 'inherit', answerMode: 'real', action: { type: 'reject' } } : { enabled: true, action: 'direct' } } };
  const field = plane === 'dns' ? 'dnsRules' : 'trafficRules';
  config[field] = [rule];
  useAppStore.setState({ config: { ...config }, rules: plane === 'route' ? [rule] : [], dnsRules: plane === 'dns' ? [rule] : [] });
  useStagedConfigStore.getState().hydrate(config);
  test.ruleCandidates = [];
  if (new URLSearchParams(location.search).has('position')) {
    const other = { ...rule, id: 'same-name-other-plane', remarks: 'Other-plane rule' };
    const setOtherPlane = plane === 'dns' ? { rules: [other] } : { dnsRules: [other] };
    useAppStore.setState(setOtherPlane);
    api.rules.add = async (body, actualPlane, position) => {
      test.ruleAdd = { body, plane: actualPlane, position };
      test.writes++;
      return { ...body, id: 'inserted' };
    };
    test.dropAnchor = () => useAppStore.setState(plane === 'dns' ? { dnsRules: [] } : { rules: [] });
  }
  api.config.save = async (candidate, deferRestart, baseVersion, autoApply, hotOnly) => {
    if (baseVersion !== configBaseVersion(config)) return { status: 'conflict' };
    if (!deferRestart || !autoApply || !hotOnly) throw new Error('Fixture requires native hot admission');
    test.ruleCandidates.push(candidate[field][0].effects[plane].enabled);
    // Model a running generation whose rule change requires impact confirmation.
    return { status: 'needsManual' };
  };
  if (mode === 'mobile-dns' && new URLSearchParams(location.search).has('fail-default')) {
    config.dnsDefaults = { directServerId: 'builtin-domestic', proxyServerId: 'builtin-remote',
      unmatchedAction: { type: 'fakeIp' } };
    useAppStore.setState({ config: { ...config } });
    useStagedConfigStore.setState({ enabled: false });
    test.dnsDefaultWrites = [];
    api.config.patch = async patch => {
      test.dnsDefaultWrites.push(structuredClone(patch));
      if (test.dnsDefaultWrites.length === 1) throw new Error('synthetic DNS default write failure');
      Object.assign(config, patch);
      return { ...config };
    };
    test.savedDnsDefault = () => config.dnsDefaults.unmatchedAction.type;
  }
  test.disk = () => (plane === 'dns' ? useAppStore.getState().dnsRules : useAppStore.getState().rules)[0].effects[plane].enabled;
  test.revert = () => useStagedConfigStore.getState().revert('rule:r');
  test.reset = () => useStagedConfigStore.getState().reset();
  test.mirror = () => (plane === 'dns' ? useAppStore.getState().dnsRules : useAppStore.getState().rules);
  test.newerMirror = () => {
    const newer = { ...rule, remarks: 'Newer authoritative value', effects: { ...rule.effects, [plane]: { ...rule.effects[plane], enabled: false } } };
    const other = { ...rule, id: 'other', remarks: 'Concurrent added rule' };
    useAppStore.setState(plane === 'dns' ? { dnsRules: [newer, other] } : { rules: [newer, other] });
  };
  if (new URLSearchParams(location.search).has('direct')) {
    useStagedConfigStore.setState({ enabled: false });
    api.rules.update = async () => { test.writes++; return new Promise((_resolve, reject) => { test.rejectToggle = reject; }); };
  }
  if (new URLSearchParams(location.search).has('process-case')) {
    document.documentElement.dataset.os = 'lin';
    document.documentElement.dataset.mobileOs = 'linux';
    api.system.listProcesses = async () => [{ name: 'A', count: 1 }, { name: 'a', count: 1 }];
    api.rules.add = async (body, actualPlane) => {
      const saved = { ...body, id: 'process-case' };
      const next = [...config.trafficRules, saved];
      useAppStore.setState({ config: { ...config, trafficRules: next }, rules: next });
      test.processAdded = { body, plane: actualPlane };
      return saved;
    };
    api.rules.update = async (body, actualPlane, base) => {
      test.processUpdated = { body, plane: actualPlane, base };
    };
  }
}
if (mode === 'res-url' || mode === 'res-catalog' || mode === 'network-profile') {
  useStagedConfigStore.setState({ enabled: false });
  api.ruleResources.getCatalog = async () => ({ items: [], source: 'builtin', fetchedAt: null });
  api.ruleResources.getCachedCatalog = async () => ({ items: [{ id: 'downloadable', name: 'Downloadable fixture', path: 'fixture.srs', category: 'custom', bundled: false }], source: 'cache', fetchedAt: null });
  api.ruleResources.download = async () => new Promise(resolve => { test.release = () => resolve([{ ok: true, id: 'downloaded' }]); });
  api.config.patch = async patch => new Promise(resolve => { test.profilePatch = patch.networkProfiles; test.release = () => resolve({ ...config, ...patch }); });
  if (mode === 'network-profile') {
    config.networkProfiles = [{ id: 'np', name: '  Original profile  ', enabled: true, probe: 'auto', match: { searchDomains: ['example.invalid'] } }];
    useAppStore.setState({ config: { ...config } });
    test.wifiChoiceReads = 0;
    api.networkProfile.wifiChoices = async () => {
      if (++test.wifiChoiceReads === 1) throw new Error('Wi-Fi names are unavailable');
      return { connected: ['  Office Wi-Fi  ', ' Café '], saved: [' Café ', 'café'] };
    };
    if (new URLSearchParams(location.search).has('mac-wifi')) {
      document.documentElement.dataset.os = 'mac';
      test.wifiPermissionCalls = [];
      let wifiPermission = { granted: null, state: 'notDetermined' };
      api.networkProfile.requestWifiPermission = async (checkOnly) => {
        test.wifiPermissionCalls.push(checkOnly);
        if (!checkOnly) wifiPermission = { granted: false, state: 'denied' };
        return wifiPermission;
      };
    }
  }
  test.a = useDialogStore.getState().open(mode === 'network-profile' ? { kind: mode, profileId: 'np' } : { kind: mode });
  test.captureConfirm = () => { test.confirm = useDialogStore.getState().stack.at(-1).payload.onConfirm; };
}
let resourceInstance, meshInstance;
if (mode === 'desktop-vpn' || mode === 'mobile-vpn') {
  const forms = mode === 'mobile-vpn' ? useMobileFormStore : useDialogStore;
  useStagedConfigStore.setState({ enabled: false });
  systemApi.listNetworkInterfaces = async () => [];
  api.server.tailscaleGetStatus = async () => ({ statuses: [] });
  const publish = () => useAppStore.setState({ config: { ...config }, servers: config.servers });
  api.server.add = async node => {
    test.vpnAdded = { ...node, id: 'synthetic-vpn' };
    config.servers = [...config.servers, test.vpnAdded];
    publish();
    useStagedConfigStore.setState({ enabled: true });
    useStagedConfigStore.getState().hydrate({ ...config });
    return test.vpnAdded;
  };
  test.editVpn = (id) => {
    useStagedConfigStore.setState({ enabled: true });
    useStagedConfigStore.getState().hydrate({ ...config });
    forms.getState().open({ kind: 'node', serverId: id });
  };
  api.config.save = async (candidate, deferRestart, version, autoApply, hotOnly) => {
    if (!deferRestart || !autoApply || !hotOnly || version !== configBaseVersion(config)) {
      throw new Error('Expected a hot-only prospective edit of the saved configuration');
    }
    test.vpnCandidate = candidate.servers[0];
    return { status: 'needsManual' };
  };
  if (new URLSearchParams(location.search).has('masque')) {
    config.servers = [{
      id: 'imported-masque', name: 'Imported tunnel', protocol: 'masque-client', address: 'relay.example.test', port: 443,
      meshRoutes: ['10.77.0.0/24'],
      masqueClientSettings: { address: '192.0.2.23/24', version: 3, http2_connect_mode: 'plain', capsule_include_context_id: false, udp_timeout: '2m' },
    }];
    publish();
    test.editVpn('imported-masque');
  } else if (new URLSearchParams(location.search).has('port-switch')) {
    forms.getState().open({ kind: 'node', initialProto: 'masque-client' });
  }
}
if (mode === 'desktop-warp' || mode === 'mobile-warp' || mode === 'mobile-ts') {
  const onDemand = new URLSearchParams(location.search).get('enabled') === 'true';
  const node = mode === 'mobile-ts' ? { id: 'ts', name: 'Synthetic TS', protocol: 'tailscale', address: '', port: 0, onDemand, tailscaleSettings: { hostname: 'synthetic-ts' } }
    : { id: 'warp', name: 'Synthetic WARP', protocol: 'wireguard', address: 'engage.cloudflareclient.com', port: 2408, onDemand, wireguardSettings: { privateKey: 'synthetic-private', peerPublicKey: 'synthetic-public', localAddress: ['172.16.0.2/32'], warpDevice: { deviceId: 'synthetic-device', token: 'synthetic-token' } } };
  config.servers = [node];
  useAppStore.setState({ config: { ...config }, servers: [node] });
  useStagedConfigStore.setState({ baseline: { ...config } });
  if (new URLSearchParams(location.search).has('enabled')) {
    useStagedConfigStore.getState().hydrate(config);
    test.onDemandPlans = 0;
    api.config.save = async (candidate, deferRestart, version, autoApply, hotOnly) => {
      if (!deferRestart || !autoApply || !hotOnly || version !== configBaseVersion(config) || candidate.servers[0]?.id !== node.id) {
        throw new Error('Expected a prospective edit of the existing endpoint');
      }
      test.onDemandPlans++;
      return { status: 'needsManual' };
    };
  }
  systemApi.listNetworkInterfaces = async () => [];
  api.server.tailscaleGetStatus = async () => ({ connected: false, statuses: [] });
  api.server.tailscaleStateExists = async () => ({ ts: false });
  api.server.update = async server => { test.saved = server; };
  test.payload = () => test.saved ?? useStagedConfigStore.getState().entries[0]?.nextValue;
  if (mode === 'desktop-warp') useDialogStore.getState().open({ kind: 'warp', edit: true });
  else meshInstance = useMobileFormStore.getState().open(mode === 'mobile-ts' ? { kind: 'ts-settings', serverId: 'ts' } : { kind: 'warp', edit: true });
  if (mode === 'mobile-ts' && new URLSearchParams(location.search).has('ownedStop')) {
    const query = new URLSearchParams(location.search);
    const selectedServerId = query.has('nullSelection') ? null : 'other-node';
    const selectionIntentGeneration = Number(query.get('intent') ?? '0');
    const ownedStopContext = { selectedServerId, selectionIntentGeneration };
    const running = { running: true, pid: 123, startTime: 456, mainGeneration: 7, ownedStopContext };
    let currentStatus = running;
    test.logoutCalls = []; test.stopCalls = []; test.unconditionalStops = 0;
    useAppStore.setState({ selectedServerId, proxyStatus: running });
    api.proxy.getStatus = async () => { test.statusReads = (test.statusReads ?? 0) + 1; return currentStatus; };
    api.proxy.stop = async () => { test.unconditionalStops++; throw new Error('Unexpected unconditional Stop'); };
    api.proxy.stopExpected = async expected => {
      test.stopCalls.push(expected);
      if (query.get('ownedStop') === 'changed') return { kind: 'changed' };
      currentStatus = { running: false, mainGeneration: 8, ownedStopContext };
      return { kind: 'stopped', expectedMainGeneration: 7, stopMainGeneration: 8 };
    };
    // The first logout is refused by the native owner gate. Only a successful exact
    // Stop and its matching post-stop status permit the helper's second logout.
    api.server.tailscaleLogout = async id => {
      test.logoutCalls.push(id);
      if (test.logoutCalls.length === 1) throw { code: 'TAILSCALE_LOGOUT_MAIN_CORE' };
    };
    api.server.tailscaleStateExists = async () => ({ ts: true });
    const preflightHold = query.get('preflightHold') ?? 'notHeld';
    // STATUS membership is not custody proof. Bind this preflight to the Ready run;
    // native logout remains the final gate even when that snapshot excludes the target.
    api.server.tailscaleGetStatus = async () => ({
      connected: true, statuses: [{ serverId: 'other-node', peers: [] }],
      mainCoreHold: preflightHold === 'unknown' ? undefined : {
        mainGeneration: running.mainGeneration,
        serverIds: preflightHold === 'held' ? ['ts'] : ['other-node'],
      },
    });
    test.mobileStack = () => useMobileFormStore.getState().stack.map(({ instanceId, kind }) => ({ instanceId, kind }));
    test.mobileSelection = () => useAppStore.getState().selectedServerId;
    test.mobileConfirmation = () => {
      const confirmation = useMobileFormStore.getState().stack.at(-1);
      if (confirmation?.kind !== 'confirm') throw new Error('Expected real mobile confirmation');
      return { instanceId: confirmation.instanceId, title: resolveConfirmText(confirmation.payload.title, i18n.t),
        message: resolveConfirmText(confirmation.payload.message, i18n.t) };
    };
    // Invoke the real consumer-created confirmation payload, not a helper substitute.
    test.confirmMobile = async () => {
      const confirmation = useMobileFormStore.getState().stack.at(-1);
      if (confirmation?.kind !== 'confirm') throw new Error('Expected real mobile confirmation');
      await confirmation.payload.onConfirm();
    };
  }
}

if (mode === 'mobile-nodes') {
  const subs = ['one', 'two'].map(id => ({ id, name: 'Subscription ' + id, url: 'https://example.invalid/' + id, autoUpdate: false, createdAt: '2026-01-01' }));
  const nodes = subs.map(sub => ({ id: 'node-' + sub.id, subscriptionId: sub.id, name: sub.name + ' node', protocol: 'shadowsocks', address: 'example.invalid', port: 443 }));
  const manualName = new URLSearchParams(location.search).get('node-name');
  if (manualName) nodes.push({ id: 'manual', name: manualName, protocol: 'shadowsocks', address: 'example.invalid', port: 443 });
  config.servers = nodes; config.subscriptions = subs;
  useAppStore.setState({ config: { ...config }, servers: nodes });
  useStagedConfigStore.setState({ baseline: { ...config } });
  test.changeLanguage = syncLanguageChoice;
  test.confirmId = () => useMobileFormStore.getState().stack.find(({ kind }) => kind === 'confirm')?.instanceId;
  test.removeSub = id => useStagedConfigStore.getState().stage({ id: 'sub:' + id, kind: 'subscription', label: id, entityPath: ['subscriptions', id], nextValue: null });
  test.undoSub = id => useStagedConfigStore.getState().revert('sub:' + id);
}
if (mode === 'connections' || mode === 'desktop-connections') {
  test.closeCalls = [];
  test.pending = {};
  api.stats.subscribe = async () => {};
  api.stats.unsubscribe = async () => {};
  api.stats.onConnectionsAggregate = () => () => {};
  api.stats.onConnectionsDetail = listener => { test.frame = listener; return () => {}; };
  api.connections.close = id => { test.closeCalls.push(id); return new Promise((resolve, reject) => { test.pending[id] = { resolve, reject }; }); };
  api.connections.closeAll = () => new Promise((resolve, reject) => { test.pending.all = { resolve, reject }; });
  test.sequence = 0;
  const row = id => ({ id, chains: ['node'], rule: 'MATCH', metadata: { host: id + '.example', network: 'tcp', destinationIP: '198.51.100.7' }, upload: 100, download: 200, start: '2026-01-01T00:00:00Z' });
  test.emit = (ids, reset = false) => test.frame({ reset, generation: 1, sequence: ++test.sequence, at: test.sequence * 1000, connections: ids.map(row) });
  if (mode === 'desktop-connections') {
    api.stats.onConnectionsClosed = listener => { test.closedFrame = listener; return () => {}; };
    test.emitClosed = ids => test.closedFrame({reset: true, at: 2000, connections: ids.map(id => ({entry: row(id), closedAt: 1_800_000_000_000_000_000}))});
    const removeCase = new URLSearchParams(location.search).get('remove-case');
    if (removeCase) {
      const first = { type: 'domain', values: ['a.example', 'A.EXAMPLE', 'keep.example'] };
      const keeper = { type: 'port', values: ['443'] };
      const rules = [
        { id: 'domain-exact', ...first, conditions: [first, keeper], combineMode: 'and',
          action: 'direct', enabled: true, remarks: 'Exact Domain' },
        { id: 'destination-exact', type: 'ipCidr', values: ['198.51.100.7', '198.51.100.7/32', '198.51.100.0/24'],
          action: 'direct', enabled: true, remarks: 'Exact Destination' },
        { id: 'last-one', type: 'domain', values: ['a.example'], action: 'direct', enabled: true, remarks: 'Last Value' },
        ...(removeCase === 'multiple' ? [{id:'multiple-exact', ...first,
          conditions:[first, {...first, values:['a.example','second.example']}], combineMode:'or',
          action:'direct', enabled:true, remarks:'Multiple Matches'}] : []),
        { id: 'suffix', type: 'domainSuffix', values: ['a.example', 'keep.example'],
          action: 'direct', enabled: true, remarks: 'Do Not Offer Suffix' },
      ];
      config.trafficRules = rules;
      config.dnsServers = [];
      config.dnsServerGroups = [];
      useAppStore.setState({ rules, config: { ...config } });
      useStagedConfigStore.getState().hydrate(config);
      useStagedConfigStore.setState({ enabled: removeCase === 'staged' || removeCase === 'append-staged' });
      test.removeUpdates = []; test.removeConfig = [];
      test.removalDraft = () => useStagedConfigStore.getState().entries.find(e => e.id === 'rule:domain-exact');
      test.acceptRemovalDraft = () => {
        const draft = test.removalDraft();
        if (!draft) throw new Error('Missing exact removal draft');
        const saved = rules.map(rule => rule.id === 'domain-exact' ? draft.nextValue : rule);
        useAppStore.setState({ rules: saved, config: { ...config, trafficRules: saved } });
        useStagedConfigStore.getState().revert(draft.id);
      };
      test.removeRace = () => useAppStore.setState({rules: [{...rules[0], remarks:'A concurrent owner'}, ...rules.slice(1)]});
      api.rules.update = async (next, plane, expected) => {
        test.removeUpdates.push({next, plane, expected});
        if (removeCase === 'append-rejected' || removeCase === 'stale') throw Error('synthetic rule conflict');
        useAppStore.setState({rules: rules.map(rule => rule.id === next.id ? next : rule)});
      };
      api.config.save = async (candidate, deferRestart, baseVersion, autoApply, hotOnly) => {
        if (baseVersion !== configBaseVersion(config) || !deferRestart || !autoApply || !hotOnly) {
          throw new Error('Expected scoped rule configuration transaction');
        }
        test.removeConfig.push(candidate.trafficRules[0]);
        return {status:'needsManual'};
      };
      test.removeClipboardCalls = 0;
      Object.defineProperty(navigator, 'clipboard', {value: {writeText: async () => {test.removeClipboardCalls++;}}});
    }
  }
}
if (mode === 'desktop-connections' || mode === 'update-banner' || mode === 'desktop-logs') {
  test.toasts = [];
  setToastImpl(Object.fromEntries(['success','info','warning','error'].map(channel => [channel,(message, detail) => test.toasts.push({channel,message,detail})])));
}
if (mode === 'update-banner') {
  api.update.check = async () => ({ hasUpdate: true, updateInfo: { version: '9.9.9' } });
  api.update.skip = version => { test.skipVersion = version; return new Promise((resolve, reject) => { test.skip = { resolve, reject }; }); };
}
if (mode === 'desktop-logs') {
  const failure = new URLSearchParams(location.search).get('failure');
  const emptyTest = new URLSearchParams(location.search).has('log-empty');
  if (emptyTest) {
    test.logPrivacy = privacyMode => useAppStore.setState({privacyMode});
    api.logs.search = () => new Promise(resolve => { test.completeLogSearch = resolve; });
  }
  const row = id => ({_id: id, timestamp: '2026-01-01T00:00:00Z', level: 'info', source: 'app', message: 'Retained record ' + id});
  test.logRegistrations = 0; test.logReads = []; test.logUnsubscribed = []; test.logUnlistened = 0;
  test.emitLogRows = ids => test.logFrame(ids.map(row));
  if (failure === 'paused-get') {
    Object.defineProperty(navigator, 'clipboard', {value: {writeText: async text => { test.copiedLogText = text; }}});
  }
  api.logs.onReceivedBatchReady = async listener => {
    test.logRegistrations++;
    if (failure === 'listener' && test.logRegistrations === 1) throw new Error('synthetic registration failure');
    test.logFrame = listener;
    return () => { test.logUnlistened++; };
  };
  api.logs.get = async token => {
    test.logReads.push(token);
    if (emptyTest) return new Promise(resolve => { test.completeLogRead = resolve; });
    if (failure === 'paused-get') {
      if (test.logReads.length === 1) return new Promise((resolve, reject) => { test.logGet = {resolve, reject}; });
      test.logFrame([row(1), row(2)]);
      return [row(0), row(1), row(2)];
    }
    if (failure === 'get' && test.logReads.length === 1) {
      test.logFrame([row(1)]);
      throw new Error('synthetic owner registration failure');
    }
    return [row(1), row(2)];
  };
  api.logs.unsubscribe = async token => { test.logUnsubscribed.push(token); };
  api.logs.diagnosticState = async () => false;
  api.logs.runtimeLevel = async () => ({running: false, level: null});
  api.logs.legacyInfo = async () => ({exists: false, bytes: 0, path: ''});
  api.proxy.onLifecycle = () => () => {};
  api.config.onChangedReady = async () => () => {};
  useStagedConfigStore.setState({enabled: false});
  useAppStore.setState({saveConfig: async () => { throw new Error('synthetic save failure'); }});
}
if (mode === 'desktop-lock-overlay') {
  test.authReads = []; test.unlockCalls = [];
  api.privacy.authMethod = () => new Promise((resolve, reject) => { test.authReads.push({resolve, reject}); });
  // The backend flips the lock after a verified password and emits exit; the store mirrors that here.
  api.privacy.unlock = async password => { test.unlockCalls.push(password); useAppStore.getState().setPrivacyMode(false); return {ok: true}; };
  api.config.setPrivacyMode = async value => { useAppStore.getState().setPrivacyMode(value); };
  test.locked = value => flushSync(() => useAppStore.getState().setPrivacyMode(value));
  useAppStore.getState().setPrivacyMode(true);
}
if (mode === 'resources') {
  api.ruleResources.getCatalog = async () => ({ items: [{ id: 'builtin', name: 'builtin', path: 'builtin.srs', category: 'custom', bundled: true }] });
  api.ruleResources.getCachedCatalog = async () => ({ items: ['missing', 'present'].map(id => ({ id, name: id, path: id + '.srs', category: 'custom', bundled: false })) });
  api.ruleResources.list = async () => ['missing', 'present'].map(id => ({ id, tag: id, fileExists: id === 'present' }));
  resourceInstance = useMobileFormStore.getState().open({ kind: 'res-catalog' });
  test.resourceOpen = () => useMobileFormStore.getState().hasInstance(resourceInstance);
}
let editInstance;
if (mode === 'subscription-edit' || mode === 'mobile-subscription-edit') {
  config.subscriptions = [{id:'sub',name:'Fixture',url:'https://example.invalid/old',autoUpdate:false}];
  config.servers = [{id:'old-node',name:'Preserved',protocol:'http',address:'example.invalid',port:8080,subscriptionId:'sub'}];
  useAppStore.setState({config,servers:config.servers});
  systemApi.listNetworkInterfaces = async () => [];
  test.toasts = [];
  setToastImpl(Object.fromEntries(['success','info','warning','error'].map(channel => [channel,(message, detail) => test.toasts.push({channel,message,detail})])));
  test.refreshCalls = 0;
  test.pendingEdits = [];
  test.previewCalls = 0;
  api.subscription.preview = async () => { test.previewCalls++; return {ok:false,errorKind:'timeout'}; };
  api.subscription.updateServers = async () => {test.refreshCalls++;throw new Error('no second fetch');};
  const editListeners = new Set();
  api.subscription.onUpdateProgressReady = async listener => {
    if(new URLSearchParams(location.search).has('delayEditListener')) await new Promise(resolve => {test.readyEditListener = resolve;});
    editListeners.add(listener);return () => editListeners.delete(listener);
  };
  api.subscription.update = async (next, editRequestId) => {
    test.writes++;
    test.submitted = structuredClone(next);
    return new Promise((resolve,reject) => {const saved = result => resolve({...result,editRequestId});test.release = saved;test.reject = reject;test.pendingEdits.push({resolve:saved,reject,editRequestId});});
  };
  test.progress = frame => {const value = {subscriptionId:'sub',generation:test.writes,editRequestId:test.pendingEdits.at(-1)?.editRequestId,saved:true,...frame};useSubscriptionProgressStore.getState().applyProgress(value);for(const listener of editListeners) listener(value);};
  editInstance = mode === 'subscription-edit' ? useDialogStore.getState().open({kind:'sub',subId:'sub'}) : useMobileFormStore.getState().open({kind:'sub',subId:'sub'});
}
function MobileSubscriptionEdit() {
  const active = useMobileFormStore(s => s.stack.some(entry => entry.instanceId === editInstance));
  return active ? <SubFormPanel instanceId={editInstance} subId="sub" /> : null;
}
function Selection() {
  const [selectedIds, setSelectedIds] = useState(new Set(['a', 'b']));
  const [visible, setVisible] = useState([{ id: 'c' }, { id: 'd' }]);
  const actions = useNodeActions({ servers: visible, visibleServers: visible, selectedIds, setSelectedIds, t: (key) => key, stagingEnabled: true, submitEdit: async () => 'ignored', openDialog: () => {} });
  test.selected = () => [...selectedIds].sort();
  test.visible = (ids) => setVisible(ids.map(id => ({ id })));
  return <><button id="select-all" onClick={actions.selectAll}>Select all</button><NodesBatchBar t={key => key} selectedIds={selectedIds} visibleServers={visible} selectAll={actions.selectAll} testSelected={() => {}} testing={false} isSubTab copyLinksBatch={() => {}} confirmArmed={null} nodeDeletion={{ deleteBatch: () => {} }} exitBatch={() => {}} /></>;
}
// Real React lifecycle + production NodeMenu/grouping/reveal/store components.
// Only props are synthetic; no DOM injection, hook mock, or native IPC is used.
function NodeMenuLifecycle() {
  const fixtureServers = ['a', 'b'].map(id => ({id: 'node-' + id, name: 'Loop ' + id.toUpperCase(), protocol: 'socks', address: '127.0.0.1', port: 1, subscriptionId: 'fixture'}));
  const fixtureSubscriptions = [{id: 'fixture', name: 'Package loopback', url: 'https://fixture.invalid'}];
  const [props, setProps] = useState({open: true, servers: new URLSearchParams(location.search).has('initialGroups') ? fixtureServers : [], subscriptions: fixtureSubscriptions, selectedServerId: 'node-a', latencies: {}});
  test.menuCommits ??= [];
  test.menuSnapshot = () => [...document.querySelectorAll('.ns-grp')].map(el => ({label: el.querySelector('span:not(.ns-c)')?.textContent, expanded: el.getAttribute('aria-expanded')}));
  test.menuPatch = patch => flushSync(() => setProps(prev => ({...prev, ...patch})));
  test.menuLoad = () => test.menuPatch({servers: fixtureServers, subscriptions: fixtureSubscriptions});
  test.menuEqualConfig = () => flushSync(() => setProps(prev => ({...prev, servers: structuredClone(prev.servers), subscriptions: structuredClone(prev.subscriptions)})));
  test.menuNewGroup = () => flushSync(() => setProps(prev => ({...prev, selectedServerId: 'node-c', servers: [...prev.servers, {...fixtureServers[0], id: 'node-c', name: 'Loop C', subscriptionId: 'later'}], subscriptions: [...prev.subscriptions, {id: 'later', name: 'Later group', url: 'https://fixture.invalid'}]})));
  useLayoutEffect(() => { test.menuCommits.push(test.menuSnapshot()); });
  return <NodeMenu {...props} blockDisabledReason={null} onPick={id => {test.menuPicked = id;}} onPickDirect={() => {}} onPickBlock={() => {}} onTestAll={() => {}} onManage={() => {}} />;
}
function FixtureReady() {
  useLayoutEffect(() => {
    test.bootstrap = { language: i18n.language, resolvedLanguage: i18n.resolvedLanguage, direction: document.documentElement.dir, resourceLoaded: i18n.hasResourceBundle(i18n.language, 'translation'), sample: i18n.t('feedback.subscriptionSaved') };
    test.ready = true;
    return () => { test.ready = false; };
  }, []);
  return null;
}
function DesktopDockFixture({ children }) {
  const [dock, setDock] = useState(null);
  return <main className="main" style={{ height: '100dvh' }}><FloatingActionDock.Provider value={dock}><div className="main-scroll">{children}</div></FloatingActionDock.Provider><div ref={setDock} className="floating-action-dock" /></main>;
}
const withDock = new URLSearchParams(location.search).has('dock');
createRoot(document.getElementById('root')).render(<><DialogHost /><FixtureReady />
  {mode === 'node-menu' && <NodeMenuLifecycle />}
  {mode === 'apply' && <PendingChangesBar />}
  {mode === 'mobile-apply' && <main className="mobile-root"><MobilePendingBar /></main>}
  {mode === 'selection' && <Selection />}
  {mode === 'mobile-subscription-edit' && <MobileSubscriptionEdit />}
  {mode === 'mobile-nodes' && <main className="mobile-root"><MobileNodesScreen /><MobileFormHost /></main>}
  {mode === 'desktop-vpn' && <VpnNodes />}
  {mode === 'mobile-vpn' && <main className="mobile-root"><VpnNodes /><MobileFormHost /></main>}
  {mode === 'connections' && <main className="mobile-root"><MobileConnectionsScreen /></main>}
  {mode === 'desktop-connections' && (withDock ? <DesktopDockFixture><ConnectionsScreen /></DesktopDockFixture> : <ConnectionsScreen />)}
  {mode === 'update-banner' && <AppUpdateBanner />}
  {mode === 'desktop-logs' && (withDock ? <DesktopDockFixture><LogsScreen /></DesktopDockFixture> : <LogsScreen />)}
  {mode === 'desktop-lock-overlay' && <LockOverlay />}
  {mode === 'desktop-settings-dns' && <SettingsDns config={config} section="runtime" update={async () => {}} />}
  {mode === 'desktop-settings-general' && <SettingsGeneral config={config} update={async () => {}} />}
  {mode === 'resources' && <main className="mobile-root"><ResCatalogPanel instanceId={resourceInstance} /></main>}
  {mode === 'mobile-warp' && <main className="mobile-root"><WarpPanel instanceId={meshInstance} edit /></main>}
  {mode === 'mobile-ts' && <main className="mobile-root"><TsSettingsPanel instanceId={meshInstance} serverId="ts" /></main>}
  {(mode === 'route' || mode === 'dns') && <RulesScreen plane={plane} />}
  {(mode === 'mobile-route' || mode === 'mobile-dns') && <main className="mobile-root"><MobileRulesScreen /><MobileFormHost /></main>}
</>);
`;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('App transaction interrupted and repeated flows', () => {
  let server: ViteDevServer;
  let browser: Browser;
  let origin: string;
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'app-transactions-fixture',
      resolveId(id) { if (id === '/app-transactions-fixture.tsx') return id; },
      load(id) { if (id === '/app-transactions-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__transactions', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__transactions', '<html><div id="root"></div><script type="module" src="/app-transactions-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address === 'string') throw new Error('No fixture listener');
    origin = `http://127.0.0.1:${address.port}`;
    // Compile the same virtual module graph inside the existing setup budget.
    // No component is rendered or business readiness awaited outside its case.
    if (!await server.transformRequest('/app-transactions-fixture.tsx')) throw new Error('No transaction fixture transform');
    await server.waitForRequestsIdle();
    browser = await chromium.launch({ chromiumSandbox: true, headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterEach(async ({ task }) => {
    const failed = task.result?.state === 'fail';
    const owner = fixtureCases.get(task.id);
    if (!owner) { enforceFixtureCleanup(['fixture-case-owner-missing'], failed, task.meta); return; }
    const cleanup = await closeFixturePages(browser, failed, task.name, owner);
    enforceFixtureCleanup(cleanup, failed, task.meta);
  });
  afterAll(async () => { await browser?.close(); await server?.close(); });

  for (const mode of ['subscription-edit','mobile-subscription-edit']) {
    const urlInput = mode === 'subscription-edit' ? '#sub-url' : '#msf-url';
    it.for([true, false])(mode + ' announces a plain save only while connected (%s)', async (running, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + (running ? '' : '&disconnected'));
      await page.locator(mode === 'subscription-edit' ? '#sub-name' : '#msf-name').fill('Updated subscription name');
      const save = page.getByRole('button', {name:'Save',exact:true});
      await save.click();
      await page.waitForFunction('window.__transactions.writes === 1');
      await page.evaluate('window.__transactions.release({saved:true,publication:"scheduled",refresh:null})');
      await save.waitFor({ state: 'hidden' });
      expect(await page.evaluate('window.__transactions.toasts.map(x=>x.message)')).toEqual(running ? [enUS.sub.updated] : []);
      expect(await page.evaluate('window.__transactions.writes')).toBe(1);
      await page.close();
    }));
    it(mode + ' shows the classified preview failure with a live title and no save', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      ownedBrowsers.get(browser)!.round(mode);
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await fixturePhase(page, 'preview-click', () => page.getByRole('button', {name: enUS.sub.previewBtn, exact:true}).click());
      await fixtureFacts(page);
      const notice = page.locator(mode === 'subscription-edit' ? '[data-feedback-notice]' : '.m-form-notice-detailed');
      await fixturePhase(page, 'preview-notice', () => notice.waitFor());
      expect(await notice.getAttribute('role')).toBe('status');
      expect(await notice.locator('strong').textContent()).toBe(enUS.sub.previewFail);
      expect(await notice.textContent()).not.toContain('[object Object]');
      expect(await page.evaluate('window.__transactions.previewCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await page.close();
    }));
    it(mode + ' keeps saved and failed follow-up as separate facts without replay', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(urlInput).fill('https://example.invalid/new');
      await page.getByRole('button', {name:'Save',exact:true}).click();
      await page.waitForFunction('window.__transactions.writes === 1');
      await page.evaluate('window.__transactions.release({saved:true,publication:"failed",refresh:null})');
      await page.waitForFunction('window.__transactions.toasts.length === 1');
      expect(await page.evaluate('window.__transactions.toasts[0]')).toEqual({channel:'error',message:enUS.feedback.subscriptionSaved,detail:enUS.feedback.followupIncomplete});
      expect(await page.evaluate('window.__transactions.writes')).toBe(1);
      expect(await page.evaluate('window.__transactions.refreshCalls')).toBe(0);
      await page.close();
    }));
    it(mode + ' registers the saved listener before mutation and remains locked if no ack arrives', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&delayEditListener=1');
      await page.locator(urlInput).fill('https://example.invalid/first');
      await page.getByRole('button', {name:'Save',exact:true}).click();
      await page.waitForFunction('typeof window.__transactions.readyEditListener === "function"');
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await page.locator(urlInput).fill('https://example.invalid/latest');
      expect(await page.getByRole('button', {name:'Save',exact:true}).isDisabled()).toBe(true);
      await page.evaluate('window.__transactions.readyEditListener()');
      await page.waitForFunction('window.__transactions.writes === 1');
      expect(await page.getByRole('button', {name:'Save',exact:true}).isDisabled()).toBe(true);
      await page.evaluate('window.__transactions.reject(new Error("save-failed-no-ack"))');
      await page.waitForFunction('!Array.from(document.querySelectorAll("button")).find(x=>x.textContent.trim()==="Save")?.disabled');
      expect(await page.evaluate('window.__transactions.toasts')).toEqual([]);
      expect(await page.evaluate('window.__transactions.writes')).toBe(1);
      await page.close();
    }));
    it(mode + ' awaits one saved edit and shows refresh failure separately without a second request', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(urlInput).fill('https://example.invalid/new');
      await page.getByRole('button', {name: 'Save', exact: true}).click();
      await page.waitForFunction('window.__transactions.writes === 1');
      await page.evaluate('window.__transactions.progress({phase:"fetching"})');
      await page.getByText('Fetching…', {exact:true}).waitFor();
      await page.evaluate('window.__transactions.release({saved:true,publication:"scheduled",refresh:{success:false,addedServers:0,updatedServers:0,deletedServers:0,errorKind:"timeout",generation:1}})');
      await page.waitForFunction('window.__transactions.toasts.length === 1');
      expect(await page.evaluate('window.__transactions.toasts.map(x=>x.channel)')).toEqual(['error']);
      expect(await page.evaluate('window.__transactions.writes')).toBe(1);
      expect(await page.evaluate('window.__transactions.refreshCalls')).toBe(0);
      await page.close();
    }));
    it(mode + ' serializes save until its correlated ack then permits a newer fetch without old completion clearing busy', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(urlInput).fill('https://example.invalid/first');
      await page.getByRole('button',{name:'Save',exact:true}).click();
      await page.waitForFunction('window.__transactions.writes === 1');
      await page.locator(urlInput).fill('https://example.invalid/latest');
      expect(await page.getByRole('button',{name:'Save',exact:true}).isDisabled()).toBe(true);
      await page.evaluate('window.__transactions.progress({phase:"fetching",editRequestId:"wrong-request"})');
      expect(await page.getByRole('button',{name:'Save',exact:true}).isDisabled()).toBe(true);
      expect(await page.evaluate('window.__transactions.writes')).toBe(1);
      await page.evaluate('window.__transactions.progress({phase:"fetching"})');
      await page.getByRole('button',{name:'Save',exact:true}).click();
      await page.waitForFunction('window.__transactions.writes === 2');
      await page.evaluate('window.__transactions.progress({phase:"fetching",editRequestId:window.__transactions.pendingEdits[0].editRequestId})');
      expect(await page.getByRole('button',{name:'Save',exact:true}).isDisabled()).toBe(true);
      await page.evaluate('window.__transactions.pendingEdits[0].reject(new Error("old-failure"))');
      expect(await page.getByRole('button',{name:'Save',exact:true}).isDisabled()).toBe(true);
      expect(await page.evaluate('window.__transactions.toasts')).toEqual([]);
      expect(await page.locator(urlInput).inputValue()).toBe('https://example.invalid/latest');
      await page.evaluate('window.__transactions.pendingEdits[1].resolve({saved:true,publication:"scheduled",refresh:null})');
      await page.waitForFunction('window.__transactions.toasts.length === 1');
      expect(await page.evaluate('window.__transactions.writes')).toBe(2);
      expect(await page.evaluate('window.__transactions.refreshCalls')).toBe(0);
      await page.close();
    }));
    it(mode + ' ignores a late old save failure after the input revision changes', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(urlInput).fill('https://example.invalid/first');
      await page.getByRole('button', {name:'Save',exact:true}).click();
      await page.waitForFunction('window.__transactions.writes === 1');
      await page.locator(urlInput).fill('https://example.invalid/latest');
      await page.evaluate('window.__transactions.reject(new Error("synthetic-save-failure"))');
      await page.waitForFunction('!Array.from(document.querySelectorAll("button")).find(x=>x.textContent.trim()==="Save")?.disabled');
      expect(await page.locator(urlInput).inputValue()).toBe('https://example.invalid/latest');
      expect(await page.evaluate('window.__transactions.toasts')).toEqual([]);
      await page.getByRole('button', {name:'Save',exact:true}).click();
      await page.waitForFunction('window.__transactions.writes === 2');
      expect(await page.evaluate('window.__transactions.submitted.url')).toBe('https://example.invalid/latest');
      await page.evaluate('window.__transactions.release({saved:true,publication:"scheduled",refresh:null})');
      await page.close();
    }));
  }

  for (const theme of ['light', 'dark'] as const) it(`node menu footer has filled secondary actions in ${theme}`, async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', colorScheme: theme });
    await openFixture(page, origin + '/__transactions?mode=node-menu&initialGroups=1');
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
    // Resolve the existing palette in the real browser; do not hard-code a second
    // theme or replace the production CSS with fixture rules.
    const palette = await page.evaluate(() => {
      const probe = document.createElement('meta');
      document.head.appendChild(probe);
      const tone = (value: string) => { probe.style.color = value; return getComputedStyle(probe).color; };
      const colors = {
        fill: tone('var(--action-neutral-face)'), edge: tone('var(--action-neutral-edge)'),
        hover: tone('var(--action-neutral-hover)'), pressed: tone('var(--action-neutral-pressed)'),
        disabled: tone('hsl(var(--surface-3))'), text: tone('hsl(var(--fg))'), ring: tone('hsl(var(--ring))'),
      };
      probe.remove();
      return colors;
    });
    const buttons = page.locator('.nm-foot button');
    expect(await buttons.count()).toBe(2);
    for (const button of await buttons.all()) {
      expect(await button.evaluate(el => getComputedStyle(el).backgroundColor)).toBe(palette.fill);
      expect(await button.evaluate(el => getComputedStyle(el).color)).toBe(palette.text);
      expect(await button.evaluate(el => getComputedStyle(el).borderTopColor)).toBe(palette.edge);
    }
    await buttons.first().hover();
    await expect.poll(() => buttons.first().evaluate(el => getComputedStyle(el).backgroundColor)).toBe(palette.hover);
    await page.mouse.down();
    await expect.poll(() => buttons.first().evaluate(el => getComputedStyle(el).backgroundColor)).toBe(palette.pressed);
    await page.mouse.move(1, 1);
    await page.mouse.up();
    await buttons.first().focus();
    await page.keyboard.press('Tab');
    expect(await buttons.last().evaluate(el => el.matches(':focus-visible'))).toBe(true);
    // Ring color can reach its endpoint before the transitioned outline width.
    await expect.poll(() => buttons.last().evaluate(el => {
      const style = getComputedStyle(el);
      return { visible: el.matches(':focus-visible'), color: style.outlineColor, width: style.outlineWidth };
    })).toEqual({ visible: true, color: palette.ring, width: '2px' });
    await buttons.first().evaluate(el => { (el as HTMLButtonElement).disabled = true; });
    await expect.poll(() => buttons.first().evaluate(el => getComputedStyle(el).opacity)).toBe('0.5');
    expect(await buttons.first().evaluate(el => getComputedStyle(el).pointerEvents)).toBe('none');
    expect(await buttons.first().evaluate(el => getComputedStyle(el).backgroundColor)).toBe(palette.disabled);
    await page.close();
  }));

  it('node menu first committed render already expands the selected group', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=node-menu&initialGroups=1');
    await page.waitForFunction('window.__transactions.menuCommits?.length > 0');
    expect(await page.evaluate('window.__transactions.menuCommits[0]')).toEqual([{label: 'Package loopback', expanded: 'true'}]);
    await page.close();
  }));

  it('node menu reveals the selected row on opening and leaves other groups collapsed', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=node-menu');
    await page.evaluate(`window.__transactions.menuPatch({
      servers:Array.from({length:30},(_,i)=>({id:'node-'+i,name:'Loop '+i,protocol:'socks',address:'127.0.0.1',port:1,subscriptionId:i===0?'other':'fixture'})),
      subscriptions:[{id:'other',name:'Other group',url:'https://other.invalid'},{id:'fixture',name:'Selected group',url:'https://fixture.invalid'}],
      selectedServerId:'node-29'
    })`);
    const menu = page.locator('#node-menu');
    const selectionVisible = () => menu.evaluate(el => {
      const row = el.querySelector('[aria-selected="true"]')!.getBoundingClientRect();
      const search = el.querySelector('.nm-search')!.getBoundingClientRect();
      const footer = el.querySelector('.nm-foot')!.getBoundingClientRect();
      return el.scrollTop > 0 && row.top >= search.bottom && row.bottom <= footer.top;
    });
    expect(await selectionVisible()).toBe(true);
    await menu.evaluate(el => { el.scrollTop = 0; });
    // Only the rows near the visible part are drawn, so the headers come back with the scroll.
    await expect.poll(() => page.evaluate('window.__transactions.menuSnapshot()')).toEqual([{label: 'Other group', expanded: 'false'}, {label: 'Selected group', expanded: 'true'}]);
    await page.evaluate('window.__transactions.menuEqualConfig()');
    expect(await menu.evaluate(el => el.scrollTop)).toBe(0);
    await page.evaluate('window.__transactions.menuPatch({open:false})');
    await page.evaluate('window.__transactions.menuPatch({open:true})');
    expect(await selectionVisible()).toBe(true);
    await page.close();
  }));

  it('node menu initializes async groups before commit and preserves explicit choices across config/status publications', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=node-menu');
    await page.waitForFunction('!!window.__transactions.menuLoad');
    await page.evaluate('window.__transactions.menuLoad()');
    // Parent layout effect observes the committed child BEFORE passive effects.
    // The old empty-Set + useEffect reset commits a collapsed selected group here.
    expect(await page.evaluate('window.__transactions.menuCommits.at(-1)')).toEqual([{label: 'Package loopback', expanded: 'true'}]);
    const group = page.locator('.ns-grp').filter({hasText: 'Package loopback'});
    await group.click();
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await page.evaluate('window.__transactions.menuEqualConfig()');
    await page.waitForFunction('window.__transactions.menuCommits.length >= 3');
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await page.evaluate('window.__transactions.menuPatch({selectedServerId:null,latencies:{}})');
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await group.click();
    await page.evaluate('window.__transactions.menuEqualConfig()');
    await page.evaluate('window.__transactions.menuPatch({selectedServerId:"node-b"})');
    expect(await group.getAttribute('aria-expanded')).toBe('true');
    await page.getByRole('option', {name: /Loop B/}).click();
    expect(await page.evaluate('window.__transactions.menuPicked')).toBe('node-b');
    await page.close();
  }));

  it('node menu initializes only unseen async groups and resets on close/reopen', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=node-menu');
    await page.waitForFunction('!!window.__transactions.menuLoad');
    await page.evaluate('window.__transactions.menuLoad()');
    const first = page.locator('.ns-grp').filter({hasText: 'Package loopback'});
    await first.click();
    await page.evaluate('window.__transactions.menuNewGroup()');
    await page.waitForFunction('document.querySelectorAll(".ns-grp").length === 2');
    expect(await first.getAttribute('aria-expanded')).toBe('false');
    expect(await page.locator('.ns-grp').filter({hasText: 'Later group'}).getAttribute('aria-expanded')).toBe('true');
    expect(await page.evaluate('window.__transactions.menuCommits.at(-1)')).toEqual([{label: 'Package loopback', expanded: 'false'}, {label: 'Later group', expanded: 'true'}]);
    await page.locator('.ns-grp').filter({hasText: 'Later group'}).click();
    await page.evaluate('window.__transactions.menuPatch({open:false})');
    expect(await page.locator('#node-menu').getAttribute('hidden')).not.toBeNull();
    await page.evaluate('window.__transactions.menuPatch({open:true})');
    expect(await page.evaluate('window.__transactions.menuCommits.at(-1)')).toEqual([{label: 'Package loopback', expanded: 'false'}, {label: 'Later group', expanded: 'true'}]);
    await page.close();
  }));

  it('node menu search temporarily expands without destroying saved collapse intent', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=node-menu');
    await page.waitForFunction('!!window.__transactions.menuLoad');
    await page.evaluate('window.__transactions.menuLoad()');
    // Eight real fixture rows expose the production search input.
    await page.evaluate('window.__transactions.menuPatch({servers:Array.from({length:8},(_,i)=>({id:"node-"+i,name:"Loop "+i,protocol:"socks",address:"127.0.0.1",port:1,subscriptionId:"fixture"})),selectedServerId:null})');
    const group = page.locator('.ns-grp');
    // Existing group preserves its initial true state until explicitly collapsed.
    await group.click();
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await page.locator('#nm-search-inp').fill('Loop 1');
    expect(await group.getAttribute('aria-expanded')).toBe('true');
    expect(await page.getByRole('option').count()).toBe(1);
    await page.locator('#nm-search-inp').fill('');
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await page.locator('#nm-search-inp').fill('Loop');
    await page.evaluate('window.__transactions.menuPatch({open:false})');
    await page.evaluate('window.__transactions.menuPatch({open:true})');
    expect(await page.locator('#nm-search-inp').inputValue()).toBe('');
    expect(await group.getAttribute('aria-expanded')).toBe('false');
    await page.close();
  }));

  it('late VPN success closes its own instance, never a new challenge on top', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=vpn');
    await page.locator('dialog[open] .dlg-foot .flow').click();
    await page.evaluate('window.__transactions.b = window.__transactions.openVpn("b")');
    await page.evaluate('window.__transactions.release()');
    await page.waitForFunction('window.__transactions.stack().length === 1');
    expect(await page.evaluate('window.__transactions.stack()[0].serverId')).toBe('b');
    await page.evaluate('window.__transactions.clearChallenge("a")');
    expect(await page.evaluate('window.__transactions.stack()[0].serverId')).toBe('b');
    await page.close();
  }));
  it('late success cannot dismiss a newer challenge in the same mounted instance', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=vpn');
    await page.locator('dialog[open] .dlg-foot .flow').click();
    await page.evaluate('window.__transactions.replaceChallenge("a", "newer"); window.__transactions.release()');
    await page.waitForFunction('document.querySelector("dialog[open] .flow")?.disabled === false');
    expect(await page.evaluate('window.__transactions.stack().length')).toBe(1);
    await page.close();
  }));
  it('failed terminal received before Cancel confirmation remains dismissible', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=recovery');
    await page.locator('dialog[open] .dlg-x').click();
    await page.evaluate('window.__transactions.fail()');
    await page.locator('dialog[open]').last().locator('.dlg-foot .btn').last().click();
    await page.waitForFunction('document.querySelector("dialog[open] .dlg-x")?.disabled === false');
    await page.locator('dialog[open] .dlg-x').click();
    expect(await page.evaluate('window.__transactions.stack().length')).toBe(0);
    await page.close();
  }));
  describe.each([
    { mode: 'apply', button: '.pending-bar .btn.flow', errorBar: '.pending-bar.err' },
    { mode: 'mobile-apply', button: '.m-pending .m-pending-primary', errorBar: '.m-pending.m-pending-err' },
  ])('attributed Apply consumer: $mode', ({ mode, button, errorBar }) => {
    it('shows saved configuration details when the pending bar is clicked', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.evaluate(`window.__transactions.publishPending(true, [
        { kind: 'exit', before: { kind: 'direct' }, after: { kind: 'node', name: 'Node One' } },
        { kind: 'setting', field: 'mixedPort', before: 7890, after: 7891 },
        { kind: 'scopedExitRoute' },
        { kind: 'rules', field: 'trafficRules', added: 1, modified: 2, modifiedName: 'Work routing', removed: 1, reordered: false },
        { kind: 'rules', field: 'networkProfiles', added: 1, addedName: 'Home network', modified: 0, removed: 0, reordered: false },
        { kind: 'setting', field: 'clashApiSecret', before: null, after: null },
      ])`);
      const mobile = mode === 'mobile-apply';
      const details = page.locator(mobile ? '.m-form-layer[role="dialog"]' : '.pd-pop');
      expect(await details.count()).toBe(0);
      await page.locator(mobile ? 'button.m-pending-text' : 'button.pb-tx').click();
      expect(await details.innerText()).toContain('Exit Node · Direct → Node One');
      expect(await details.innerText()).toContain('Mixed Port (HTTP + SOCKS) · 7890 → 7891');
      expect(await details.innerText()).toContain('Routing · Added 1 · Edited 2 (Work routing) · Deleted 1');
      expect(await details.innerText()).toContain('Network Profiles · Added 1 (Home network)');
      expect(await details.innerText()).toContain('API Secret changed');
      expect(await details.getByText('The system routes for the Tailscale exit node are unconfirmed').count()).toBe(1);
      await page.evaluate(`window.__transactions.publishPending(true, [
        { kind: 'setting', field: 'selectedServerId', before: null, after: null },
      ])`);
      await details.getByText('Exit Node changed', { exact: true }).waitFor();
      expect(await details.getByText('The system routes for the Tailscale exit node are unconfirmed').count()).toBe(0);
      await page.evaluate('window.__transactions.publishPending(true)');
      await details.getByText('Pending details could not be confirmed.', { exact: true }).waitFor();
      expect(await details.getByText('Config change — pending application', { exact: true }).count()).toBe(0);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(0);
      await page.close();
    }));
    it('does not treat saved intent plus an empty first frame as accepted runtime', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&deferredPending=1');
      await page.waitForFunction('typeof window.__transactions.publishPending === "function"');
      expect(await page.locator(button).count()).toBe(0);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(0);
      await page.evaluate('window.__transactions.publishPending(true)');
      await page.locator(button).waitFor({state:'visible'});
      // A newer empty publication must remove the action, not authorize a stale click.
      await page.evaluate('window.__transactions.publishPending(false)');
      await page.locator(button).waitFor({state:'hidden'});
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(0);
      await page.evaluate('window.__transactions.publishPending(true)');
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.evaluate('window.__transactions.publishPending(false); window.__transactions.receipt({ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0})');
      await page.locator(button).waitFor({state:'hidden'});
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.close();
    }));
    it('reconciles persistence through the original status token without replay', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok:true,status:"hotDurabilityPending",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction('typeof window.__transactions.statusReceipt === "function"');
      expect(await page.evaluate('window.__transactions.runtimeTransactions')).toEqual(['original']);
      await page.evaluate('window.__transactions.statusReceipt({ ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction(() => !document.body.textContent?.includes('Applied at runtime; persistence is still pending.'));
      expect(await page.getByText('Applied at runtime; persistence is still pending.', {exact:true}).count()).toBe(0);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.close();
    }));
    it('retries only persistence for the original receipt, without a second Apply', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok:true,status:"hotDurabilityPending",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction('typeof window.__transactions.statusReceipt === "function"');
      await page.getByRole('button', { name: 'Retry Persistence', exact: true }).click();
      await page.waitForFunction('typeof window.__transactions.retryReceipt === "function"');
      expect(await page.evaluate('window.__transactions.persistenceTransactions')).toEqual(['original']);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      // The old poll may finish first; its consumer is replaced, so the exact
      // terminal Retry receipt must still settle this new attempt.
      await page.evaluate('window.__transactions.statusReceipt({ ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.evaluate('window.__transactions.retryReceipt({ ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction(() => Array.from(document.querySelectorAll('button'))
        .some(button => button.textContent?.trim() === 'Apply Now' && !button.disabled));
      expect(await page.locator(errorBar).count()).toBe(0);
      expect(await page.getByRole('button', { name: 'Retry Persistence', exact: true }).count()).toBe(0);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.close();
    }));
    it.for(['unconfirmed', 'ipc', 'wrong-receipt'] as const)('keeps failed persistence retry isolated from drafts: %s', async (failure, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok:true,status:"hotDurabilityPending",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.getByRole('button', { name: 'Retry Persistence', exact: true }).waitFor();
      await page.evaluate('window.__transactions.stagePersistenceDraft()');
      await page.getByRole('button', { name: 'Retry Persistence', exact: true }).click();
      await page.waitForFunction('typeof window.__transactions.retryReceipt === "function"');
      await page.evaluate(value => {
        const test = (window as any).__transactions;
        if (value === 'ipc') test.retryReject(new Error('synthetic IPC error'));
        else test.retryReceipt({ ok:false, status:'unconfirmed', transactionId: value === 'wrong-receipt' ? 'other' : 'original', runtimeGeneration:10, selectionIntentGeneration:0 });
      }, failure);
      await page.locator(errorBar).waitFor();
      await page.getByRole('button', { name: 'Retry Persistence', exact: true }).click();
      await page.waitForFunction('window.__transactions.persistenceTransactions?.length === 2');
      expect(await page.evaluate('window.__transactions.persistenceTransactions')).toEqual(['original', 'original']);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      expect(await page.evaluate('window.__transactions.draftCount()')).toBe(1);
      await page.evaluate('window.__transactions.retryReceipt({ ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction(() => Array.from(document.querySelectorAll('button'))
        .some(button => button.textContent?.trim() === 'Apply Now' && !button.disabled));
      expect(await page.locator(errorBar).count()).toBe(0);
      expect(await page.getByRole('button', { name: 'Retry Persistence', exact: true }).count()).toBe(0);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      expect(await page.evaluate('window.__transactions.draftCount()')).toBe(1);
      await page.close();
    }));
    it.for(['reply', 'poll'] as const)('exits confirmed obsolete recovery from %s before separately applying drafts', async (source, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      // Only this two-poll scenario controls the existing production 2s timers.
      // The outer 5s test deadline stays real; no callback or mutation is replayed.
      await page.clock.install();
      let scenarioCompleted = false;
      try {
        await openFixture(page, origin + '/__transactions?mode=' + mode);
        await page.locator(button).click();
        await page.waitForFunction('typeof window.__transactions.receipt === "function"');
        await page.evaluate('window.__transactions.receipt({ ok:true,status:"hotDurabilityPending",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
        await page.getByRole('button', { name: 'Retry Persistence', exact: true }).waitFor();
        // Let the committed pending view's passive effects schedule its real poll.
        await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
        await page.clock.runFor(RUNTIME_APPLY_POLL_INTERVAL_MS);
        await page.waitForFunction('window.__transactions.runtimeStatusReads === 1');
        expect(await page.evaluate('window.__transactions.runtimeTransactions')).toEqual(['original']);
        await page.evaluate('window.__transactions.obsoleteStatusReceipt = window.__transactions.statusReceipt');
        await page.evaluate('window.__transactions.stagePersistenceDraft()');
        await page.getByRole('button', { name: 'Retry Persistence', exact: true }).click();
        await page.waitForFunction('typeof window.__transactions.retryReceipt === "function"');
        if (source === 'poll') {
          await page.evaluate('window.__transactions.retryReceipt({ ok:false,status:"unconfirmed",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
          await page.getByRole('button', { name: 'Retry Persistence', exact: true }).waitFor();
          // The cancelled attempt cannot settle the new unconfirmed generation.
          await page.evaluate('window.__transactions.obsoleteStatusReceipt({ ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
          await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
          expect(await page.getByRole('button', { name: 'Retry Persistence', exact: true }).count()).toBe(1);
          expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
          await page.clock.runFor(RUNTIME_APPLY_POLL_INTERVAL_MS);
          await page.waitForFunction('window.__transactions.runtimeStatusReads === 2');
          expect(await page.evaluate('window.__transactions.runtimeTransactions')).toEqual(['original', 'original']);
          await page.evaluate('window.__transactions.statusReceipt({ ok:false,status:"conflict",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0,reasons:[{code:"OWNER_STATE_SUPERSEDED",path:"desired"}] });');
        } else {
          await page.evaluate('window.__transactions.retryReceipt({ ok:false,status:"conflict",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0,reasons:[{code:"OWNER_STATE_SUPERSEDED",path:"desired"}] });');
        }
        await page.getByRole('button', { name: 'Exit Recovery', exact: true }).click();
        expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
        expect(await page.evaluate('window.__transactions.writes')).toBe(0);
        expect(await page.evaluate('window.__transactions.draftCount()')).toBe(1);
        await page.getByRole('button', { name: 'Apply Now', exact: true }).click();
        await page.waitForFunction('window.__transactions.applyCalls === 2');
        expect(await page.evaluate('window.__transactions.writes')).toBe(1);
        expect(await page.evaluate('window.__transactions.persistenceTransactions')).toEqual(['original']);
        scenarioCompleted = true;
      } finally {
        // Resume even on assertion failure; the shared afterEach then preserves
        // failure evidence and closes this isolated browser context.
        try { await page.clock.resume(); } catch {
          if (scenarioCompleted) throw new Error('fixture-clock-resume-failed');
          // Keep the original failure primary; afterEach still owns context close.
          console.error('[fixture] additional clock resume failure');
        }
      }
      await page.close();
    }));
    it('ignores a late successful read after an attributed stop'   , async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok:true,status:"hotDurabilityPending",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0 });');
      await page.waitForFunction('typeof window.__transactions.statusReceipt === "function"');
      await page.evaluate('window.__transactions.events({phase:"stopped",kind:"stop",terminal:true,mainGeneration:11}); window.__transactions.statusReceipt({ok:true,status:"hotApplied",transactionId:"original",runtimeGeneration:10,selectionIntentGeneration:0});');
      await page.getByText('Applied at runtime; persistence is still pending.', {exact:true}).waitFor();
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.close();
    }));
    it('retains an explicit impact decision and confirms the same plan without saving or replanning', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok:false,status:"impactConfirmationRequired",impactConfirmation:"exact-impact",runtimeGeneration:10,selectionIntentGeneration:0,coreImpacts:[{path:"secret-path-never-render",updateClass:3,reason:"private-reason-never-render",affectedSessionClasses:["existing TUN TCP flows","existing TUN UDP associations","changed ingress admissions"],reconnectRequired:true}] });');
      await page.getByRole('dialog').waitFor();
      expect(await page.getByRole('dialog').textContent()).not.toContain('secret-path-never-render');
      expect(await page.getByRole('dialog').textContent()).not.toContain('private-reason-never-render');
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await page.getByRole('button', { name: 'Confirm and Apply', exact: true }).click();
      await page.waitForFunction('window.__transactions.impactTokens?.length === 1');
      expect(await page.evaluate('window.__transactions.impactTokens')).toEqual(['exact-impact']);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await page.evaluate('window.__transactions.receipt({ok:false,status:"conflict",pendingApply:true});');
      await page.locator(errorBar).waitFor();
      await page.close();
    }));
    it.for([
      { name: 'TUN', classes: ['existing TUN TCP flows', 'existing TUN UDP associations', 'changed ingress admissions'],
        expected: ['impactApplyTunTcpReset', 'impactApplyTunUdpReset', 'impactApplyTunRollback'], absent: 'impactApplyApiStreams' },
      { name: 'API-dashboard', classes: ['API streams on the replaced ingress', 'api_generation_handoff_v1', 'dashboard updater'],
        expected: ['impactApplyApiStreams', 'impactApplyDashboard'], absent: 'impactApplyTunRollback' },
      { name: 'listener-UDP', classes: ['changed ingress admissions', 'affected UDP associations', 'dependent listener handoff'],
        expected: ['impactApplyListenerAdmissions', 'impactApplyListenerUdp', 'impactApplyListenerHandoff'], absent: 'impactApplyTunRollback' },
    ] as const)('shows the exact $name impact in the existing confirmation before token-only Apply', async (scenario, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      const token = 'private-impact-' + scenario.name;
      await page.evaluate(`window.__transactions.receipt(${JSON.stringify({ ok: false, status: 'impactConfirmationRequired',
        impactConfirmation: token, runtimeGeneration: 10, selectionIntentGeneration: 0, coreImpacts: [{
          path: 'private-impact-path', reason: 'private-impact-reason', updateClass: 2,
          affectedSessionClasses: scenario.classes, reconnectRequired: true,
        }] })});`);
      const dialog = page.getByRole('dialog');
      await dialog.waitFor();
      const text = await dialog.textContent();
      for (const key of scenario.expected) expect(text).toContain(enUS.home[key]);
      expect(text).not.toContain(enUS.home[scenario.absent]);
      expect(text).toContain(enUS.home.impactApplySavedPending);
      for (const raw of [token, 'private-impact-path', 'private-impact-reason', 'api_generation_handoff_v1']) expect(text).not.toContain(raw);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await dialog.getByRole('button', { name: enUS.home.impactApplyConfirm, exact: true }).click();
      await page.waitForFunction('window.__transactions.impactTokens?.length === 1');
      expect(await page.evaluate('window.__transactions.impactTokens')).toEqual([token]);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      await page.evaluate('window.__transactions.receipt({ok:false,status:"conflict",pendingApply:true});');
      await page.locator(errorBar).waitFor();
      await page.close();
    }));
    it.for([
      { name: 'session-class', classes: ['private-unknown-session'], updateClass: 2 },
      { name: 'update-class', classes: ['API streams on the replaced ingress'], updateClass: 99 },
    ])('blocks an unknown $name and cancels its token without changing the running configuration', async (scenario, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(`window.__transactions.receipt(${JSON.stringify({ ok: false, status: 'impactConfirmationRequired',
        impactConfirmation: 'private-unknown-impact', runtimeGeneration: 10, selectionIntentGeneration: 0, coreImpacts: [{
          path: 'private-impact-path', reason: 'private-impact-reason', updateClass: scenario.updateClass,
          affectedSessionClasses: scenario.classes, reconnectRequired: true,
        }] })});`);
      const dialog = page.getByRole('dialog');
      await dialog.waitFor();
      expect(await dialog.getByRole('alert').textContent()).toBe(enUS.home.impactApplyUnknown);
      expect(await dialog.getByRole('button', { name: enUS.home.impactApplyConfirm, exact: true }).isDisabled()).toBe(true);
      const text = await dialog.textContent();
      for (const raw of ['private-unknown-impact', 'private-unknown-session', 'private-impact-path', 'private-impact-reason']) expect(text).not.toContain(raw);
      await dialog.getByRole('button', { name: enUS.common.cancel, exact: true }).click();
      await page.waitForFunction('window.__transactions.cancelledImpactTokens?.includes("private-unknown-impact")');
      expect(await page.getByRole('dialog').count()).toBe(0);
      expect(await page.evaluate('window.__transactions.impactTokens ?? []')).toEqual([]);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      expect(await page.locator(button).isEnabled()).toBe(true);
      await page.close();
    }));
    it('cancels an impact choice when a newer draft is staged without applying either draft', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ok:false,status:"impactConfirmationRequired",impactConfirmation:"stale-impact",runtimeGeneration:10,selectionIntentGeneration:0});');
      await page.getByRole('dialog').waitFor();
      await page.evaluate('window.__transactions.stagePersistenceDraft();');
      await page.waitForFunction('window.__transactions.cancelledImpactTokens?.includes("stale-impact")');
      expect(await page.getByRole('dialog').count()).toBe(0);
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      expect(await page.evaluate('window.__transactions.impactTokens ?? []')).toEqual([]);
      expect(await page.evaluate('window.__transactions.writes')).toBe(0);
      expect(await page.evaluate('window.__transactions.draftCount()')).toBe(1);
      await page.close();
    }));
    it('asks before restart, decline preserves pending, and stale confirmation stays failed', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ ok: false, status: "restartRequired", restartConfirmation: "bound-1", reasons: [{code:"unsupportedCore",path:"secret-never-render"}], pendingApply:true, restartRequired:true });');
      await page.getByRole('dialog').waitFor();
      expect(await page.getByRole('dialog').textContent()).not.toContain('secret-never-render');
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.getByRole('button', { name: 'Keep Current Connection', exact: true }).click();
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.locator(button).click();
      await page.waitForFunction('window.__transactions.applyCalls === 2');
      await page.evaluate('window.__transactions.receipt({ ok: false, status: "restartRequired", restartConfirmation: "bound-2", reasons: [{code:"structuralChange",path:"tun"}] });');
      await page.getByRole('button', { name: 'Restart and Apply', exact: true }).click();
      await page.waitForFunction('window.__transactions.applyCalls === 3');
      expect(await page.evaluate('window.__transactions.applyTokens[2]')).toBe('bound-2');
      await page.evaluate('window.__transactions.receipt({ ok:false, status:"conflict", pendingApply:true });');
      await page.locator(errorBar).waitFor();
      expect(await page.locator(button).isDisabled()).toBe(false);
      await page.close();
    }));
    it.for(['hotApplied', 'hotDurabilityPending', 'unconfirmed'] as const)('renders %s without fabricating restart evidence', async (status, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(value => (window as any).__transactions.receipt({ok:true,status:value}), status);
      if (status === 'hotDurabilityPending') {
        await page.getByText('Applied at runtime; persistence is still pending.', {exact:true}).waitFor();
        expect(await page.locator(button).count()).toBe(0);
      } else if (status === 'unconfirmed') {
        await page.locator(errorBar).waitFor();
      } else {
        await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
        expect(await page.locator(errorBar).count()).toBe(0);
      }
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(1);
      await page.close();
    }));
    it.for(['ready', 'failed'])('binds an early intermediate restart and then owned %s', async (phase, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      const waitingApply = mode === 'mobile-apply'
        ? page.locator('.m-pending-acts').getByRole('button', { name: enUS.home.pendingApplyBtn, exact: true })
        : page.locator(button);
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.events({ phase: "stopped", kind: "restart", terminal: false, applyId: 7, mainGeneration: 11 }); window.__transactions.receipt({ ok: true, status: "applied", applyId: 7 });');
      await expect.poll(() => waitingApply.isDisabled()).toBe(true);
      await page.evaluate(`window.__transactions.events({ phase: "${phase}", kind: "restart", terminal: true, applyId: 6, mainGeneration: 12 });`);
      expect(await waitingApply.isDisabled()).toBe(true);
      await page.evaluate(`window.__transactions.events({ phase: "${phase}", kind: "restart", terminal: true, applyId: 7, mainGeneration: 12 });`);
      await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
      expect(await page.locator(errorBar).count()).toBe(phase === 'failed' ? 1 : 0);
      await page.close();
    }));
    it.for([['ready', true], ['failed', true], ['ready', false], ['failed', false]] as const)('retains the early generation high-water mark after buffer overflow: %s/attributed=%s', async ([phase, attributed], fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      const waitingApply = mode === 'mobile-apply'
        ? page.locator('.m-pending-acts').getByRole('button', { name: enUS.home.pendingApplyBtn, exact: true })
        : page.locator(button);
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&generation=100');
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(`
        window.__transactions.events({ phase: "ready", kind: "restart", terminal: true, applyId: ${attributed ? '8' : 'undefined'}, mainGeneration: 102 });
        for (let mainGeneration = 1; mainGeneration <= 31; mainGeneration++) window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration });
        window.__transactions.events({ phase: "${phase}", kind: "restart", terminal: true, applyId: 7, mainGeneration: 101 });
        window.__transactions.receipt({ ok: true, status: "applied", applyId: 7 });
      `);
      // The maximum observation was the evicted 33rd-oldest payload. Neither old terminal
      // is current evidence, so the actual mounted bar must still wait with its timeout armed.
      await page.waitForFunction('typeof window.__transactions.fallback === "function"');
      expect(await waitingApply.isDisabled()).toBe(true);
      expect(await page.locator(errorBar).count()).toBe(0);
      await page.evaluate(`window.__transactions.events({ phase: "${phase}", kind: "restart", terminal: true, applyId: 7, mainGeneration: 103 });`);
      await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
      expect(await page.locator(errorBar).count()).toBe(phase === 'failed' ? 1 : 0);
      await page.close();
    }));
    it('invalid early generations never raise the retained floor, including across overflow', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&generation=100');
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(`
        for (const mainGeneration of [0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration });
        for (let mainGeneration = 1; mainGeneration <= 31; mainGeneration++) window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration });
        window.__transactions.events({ phase: "ready", kind: "restart", terminal: true, applyId: 7, mainGeneration: 101 });
        window.__transactions.receipt({ ok: true, status: "applied", applyId: 7 });
      `);
      await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
      expect(await page.locator(errorBar).count()).toBe(0);
      await page.close();
    }));
    it('an observed newer explicit stop stays neutral after its early payload is evicted', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&generation=100');
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(`
        window.__transactions.events({ phase: "stopped", kind: "stop", terminal: true, mainGeneration: 102 });
        for (let mainGeneration = 1; mainGeneration <= 31; mainGeneration++) window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration });
        window.__transactions.events({ phase: "failed", kind: "restart", terminal: true, applyId: 7, mainGeneration: 101 });
        window.__transactions.receipt({ ok: true, status: "applied", applyId: 7 });
      `);
      await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
      expect(await page.locator(errorBar).count()).toBe(0);
      await page.evaluate('window.__transactions.events({ phase: "failed", kind: "restart", terminal: true, applyId: 7, mainGeneration: 103 })');
      expect(await page.locator(errorBar).count()).toBe(0);
      await page.close();
    }));
    it('a delayed lower-generation stop cannot cancel after a higher early observation', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      const waitingApply = mode === 'mobile-apply'
        ? page.locator('.m-pending-acts').getByRole('button', { name: enUS.home.pendingApplyBtn, exact: true })
        : page.locator(button);
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&generation=100');
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate(`
        window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration: 103 });
        window.__transactions.events({ phase: "stopped", kind: "stop", terminal: true, mainGeneration: 102 });
        for (let mainGeneration = 1; mainGeneration <= 31; mainGeneration++) window.__transactions.events({ phase: "ready", kind: "start", terminal: true, mainGeneration });
        window.__transactions.events({ phase: "ready", kind: "restart", terminal: true, applyId: 7, mainGeneration: 101 });
        window.__transactions.receipt({ ok: true, status: "applied", applyId: 7 });
      `);
      await page.waitForFunction('typeof window.__transactions.fallback === "function"');
      expect(await waitingApply.isDisabled()).toBe(true);
      await page.evaluate('window.__transactions.events({ phase: "ready", kind: "restart", terminal: true, applyId: 7, mainGeneration: 104 })');
      await page.waitForFunction(selector => (document.querySelector(selector) as HTMLButtonElement | null)?.disabled === false, button);
      await page.close();
    }));
    it('lost completion cannot succeed from an unrelated running core status', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode);
      await page.locator(button).click();
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ok:true,status:"deferred",applyId:7})');
      await page.waitForFunction('typeof window.__transactions.fallback === "function"');
      await page.evaluate('window.__transactions.fallback()');
      await page.locator(errorBar).waitFor();
      expect(await page.evaluate('window.__transactions.statusReads')).toBe(1);
      expect(await page.locator(button).isDisabled()).toBe(false);
      await page.close();
    }));
    it('awaits registration before Apply and ignores unowned broadcasts', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      const waitingApply = mode === 'mobile-apply'
        ? page.locator('.m-pending-acts').getByRole('button', { name: enUS.home.pendingApplyBtn, exact: true })
        : page.locator(button);
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&listener=deferred');
      await page.waitForFunction('typeof window.__transactions.releaseListener === "function"');
      await page.locator(button).click();
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(0);
      await page.evaluate('window.__transactions.releaseListener()');
      await page.waitForFunction('typeof window.__transactions.receipt === "function"');
      await page.evaluate('window.__transactions.receipt({ok:true,status:"applied",applyId:7})');
      await page.waitForFunction('typeof window.__transactions.fallback === "function"');
      await page.evaluate(`
        window.__transactions.unownedStarted?.();
        window.__transactions.unownedError?.({errorCode:'STARTUP_FAILED',message:'private diagnostic'});
      `);
      expect(await waitingApply.isDisabled()).toBe(true);
      expect(await page.locator(errorBar).count()).toBe(0);
      await page.evaluate('window.__transactions.events({phase:"failed",kind:"restart",terminal:true,applyId:7,mainGeneration:11,errorCode:"STARTUP_FAILED",message:"private diagnostic"})');
      await page.locator(errorBar).waitFor();
      expect(await page.locator(errorBar).textContent()).not.toContain('private diagnostic');
      expect(await page.locator(button).isDisabled()).toBe(false);
      await page.close();
    }));
    it('registration failure blocks Apply and remains a visible retryable failure', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&listener=failed');
      await page.locator(button).click();
      await page.locator(errorBar).waitFor();
      expect(await page.evaluate('window.__transactions.applyCalls')).toBe(0);
      expect(await page.locator(button).isDisabled()).toBe(false);
      await page.close();
    }));
  });
  it.for([
    { selectedServerId: 'other-node', intent: 0, outcome: 'stopped' },
    { selectedServerId: null, intent: 6, outcome: 'stopped' },
    { selectedServerId: 'other-node', intent: 0, outcome: 'changed' },
    { selectedServerId: null, intent: 6, outcome: 'changed' },
  ].flatMap(owner => ['notHeld', 'unknown', 'held'].map(preflightHold => ({ ...owner, preflightHold }))))(
    'mobile logout transparently forwards exact selection ownership: %j', async ({ selectedServerId, intent, outcome, preflightHold }, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    const readMobileConfirmation = async () => {
      const confirmation: unknown = await page.evaluate('window.__transactions.mobileConfirmation()');
      if (typeof confirmation !== 'object' || confirmation === null
        || !('instanceId' in confirmation) || typeof confirmation.instanceId !== 'string'
        || !('title' in confirmation) || typeof confirmation.title !== 'string'
        || !('message' in confirmation) || typeof confirmation.message !== 'string') {
        throw new Error('Expected a mobile confirmation with string instanceId, title, and message');
      }
      return { instanceId: confirmation.instanceId, title: confirmation.title, message: confirmation.message };
    };
    await openFixture(page, origin + '/__transactions?mode=mobile-ts&ownedStop=' + outcome + '&intent=' + intent + '&preflightHold=' + preflightHold + (selectedServerId === null ? '&nullSelection' : ''));
    await page.locator('.m-form-btn.danger').click();
    const settings = await page.evaluate('window.__transactions.mobileStack()[0]');
    const initialConfirm = await readMobileConfirmation();
    expect(initialConfirm.title).toBe(enUS.ts.logout);
    let previousConfirm = initialConfirm;
    await page.evaluate('window.__transactions.confirmMobile()');
    if (preflightHold !== 'notHeld') {
      // Held or unproven custody requires a separate notice before any native mutation.
      const notice = await readMobileConfirmation();
      expect(notice.instanceId).not.toBe(initialConfirm.instanceId);
      expect(notice.title).toBe(enUS.ts.logoutStopTitle);
      expect(notice.message).toBe(preflightHold === 'unknown' ? enUS.ts.logoutStopUnsureMessage : enUS.ts.logoutStopMessage);
      expect(await page.evaluate('window.__transactions.mobileStack()')).toEqual([
        settings, { instanceId: notice.instanceId, kind: 'confirm' },
      ]);
      expect(await page.evaluate('window.__transactions.logoutCalls')).toEqual([]);
      expect(await page.evaluate('window.__transactions.stopCalls')).toEqual([]);
      expect(await page.evaluate('window.__transactions.unconditionalStops')).toBe(0);
      previousConfirm = notice;
      await page.evaluate('window.__transactions.confirmMobile()');
    }
    // The native refusal creates its own owned-Stop confirmation after the preflight.
    expect(await page.evaluate('window.__transactions.logoutCalls')).toEqual(['ts']);
    expect(await page.evaluate('window.__transactions.stopCalls')).toEqual([]);
    expect(await page.evaluate('window.__transactions.unconditionalStops')).toBe(0);
    expect(await page.evaluate('window.__transactions.mobileStack().at(-1).kind')).toBe('confirm');
    const ownedConfirm = await readMobileConfirmation();
    expect(ownedConfirm.instanceId).not.toBe(initialConfirm.instanceId);
    expect(ownedConfirm.instanceId).not.toBe(previousConfirm.instanceId);
    expect(ownedConfirm.title).toBe(enUS.ts.logoutStopTitle);
    expect(ownedConfirm.message).toBe(enUS.ts.logoutStopMessage);
    expect(await page.evaluate('window.__transactions.mobileStack()')).toEqual([
      settings, { instanceId: ownedConfirm.instanceId, kind: 'confirm' },
    ]);
    await page.evaluate('window.__transactions.confirmMobile()');
    expect(await page.evaluate('window.__transactions.stopCalls')).toEqual([{
      expectedMainGeneration: 7,
      expectedSelectedServerId: selectedServerId,
      expectedSelectionIntentGeneration: intent,
    }]);
    expect(await page.evaluate('window.__transactions.unconditionalStops')).toBe(0);
    expect(await page.evaluate('window.__transactions.logoutCalls')).toEqual(outcome === 'stopped' ? ['ts', 'ts'] : ['ts']);
    expect(await page.evaluate('window.__transactions.mobileStack().map(entry => entry.kind)')).toEqual(outcome === 'stopped' ? [] : ['ts-settings']);
    expect(await page.evaluate('window.__transactions.mobileStack()')).toEqual(outcome === 'stopped' ? [] : [settings]);
    expect(await page.evaluate('window.__transactions.mobileSelection()')).toBe(selectedServerId);
    await page.close();
  }));
  it('selects a disjoint same-size visible set and preserves hidden choices', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=selection');
    expect(await page.locator('#nodes-batch .mono').textContent()).toBe('0');
    expect(await page.locator('#batch-test').isDisabled()).toBe(true);
    expect(await page.locator('#batch-all').getAttribute('aria-checked')).toBe('false');
    await page.locator('#select-all').click();
    expect(await page.evaluate('window.__transactions.selected()')).toEqual(['a', 'b', 'c', 'd']);
    expect(await page.locator('#nodes-batch .mono').textContent()).toBe('2');
    expect(await page.locator('#batch-all').getAttribute('aria-checked')).toBe('true');
    await page.locator('#select-all').click();
    expect(await page.evaluate('window.__transactions.selected()')).toEqual(['a', 'b']);
    await page.evaluate('window.__transactions.visible([])');
    await page.locator('#select-all').click();
    expect(await page.evaluate('window.__transactions.selected()')).toEqual(['a', 'b']);
    await page.close();
  }));
  it.for(['desktop-vpn', 'mobile-vpn'])('creates IKEv2 through mesh join and reopens the saved node: %s', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const mobile = mode === 'mobile-vpn';
    const page = await browser.newPage({ locale: 'en-US', viewport: mobile ? { width: 390, height: 844 } : { width: 1120, height: 820 } });
    await openFixture(page, origin + '/__transactions?mode=' + mode);
    await page.getByRole('button', { name: mobile ? 'Add' : 'Add Node', exact: true }).click();
    await page.getByText('Add Mesh Access', { exact: true }).click();
    await page.getByText('IKEv2', { exact: true }).click();
    await page.locator(mobile ? '#mnf-name' : '#nd-name').fill('Test IKEv2 tunnel');
    await page.getByRole('textbox', { name: 'Server Address', exact: true }).fill('relay.example.test');
    expect(await page.getByRole('textbox', { name: 'Port', exact: true }).getAttribute('placeholder')).toBe('500');
    const secret = page.getByLabel('Pre-shared key', { exact: true });
    expect(await secret.getAttribute('type')).toBe('password');
    await secret.fill(' synthetic-secret ');
    await page.getByRole(mobile ? 'button' : 'tab', { name: 'Routing', exact: true }).click();
    await page.getByRole('textbox', { name: /Intranet Routes/ }).fill('10.55.0.0/24');
    const submit = page.locator(mobile ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').last();
    await submit.click();
    await page.waitForFunction('!!window.__transactions.vpnAdded');
    expect(await page.evaluate('window.__transactions.vpnAdded')).toMatchObject({
      protocol: 'ikev2-client', port: 500, ikev2ClientSettings: { pre_shared_key: ' synthetic-secret ' },
    });
    const card = page.locator(mobile ? '.mn-row' : '.nd-card').filter({ hasText: 'Test IKEv2 tunnel' });
    expect(await card.getByText('IKEv2', { exact: true }).textContent()).toBe('IKEv2');
    if (mobile) {
      expect(await page.locator('.mn-seg[aria-current=true]').innerText()).toContain('Mesh');
      expect(await card.getByRole('button', { name: /View Details/ }).count()).toBe(1);
      await card.getByRole('button', { name: /More Actions/ }).click();
      await page.getByRole('button', { name: 'Edit', exact: true }).click();
    } else {
      expect(await page.locator('[data-act=sub-tab].on[data-v=mesh]').count()).toBe(1);
      expect(await card.getByRole('button', { name: 'Mesh Info', exact: true }).count()).toBe(1);
      await card.getByRole('button', { name: 'Edit', exact: true }).click();
    }
    const edit = page.getByRole('dialog', { name: 'Edit Node', exact: true });
    const savedSecret = edit.getByLabel('Pre-shared key', { exact: true });
    expect(await savedSecret.inputValue()).toBe(' synthetic-secret ');
    await edit.getByRole('textbox', { name: /Remote IKE identity/ }).fill('server.example.test');
    await submit.click();
    await page.waitForFunction('!!window.__transactions.vpnCandidate');
    expect(await page.evaluate('window.__transactions.vpnCandidate')).toMatchObject({
      id: 'synthetic-vpn', protocol: 'ikev2-client', port: 500,
      meshRoutes: ['10.55.0.0/24'], ikev2ClientSettings: { pre_shared_key: ' synthetic-secret ', remote_id: 'server.example.test' },
    });
    await page.close();
  }));

  it.for(['desktop-vpn', 'mobile-vpn'])('edits imported MASQUE static addresses without changing server or fallback: %s', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const mobile = mode === 'mobile-vpn';
    const page = await browser.newPage({ locale: 'en-US', viewport: mobile ? { width: 390, height: 844 } : { width: 1120, height: 820 } });
    await openFixture(page, origin + '/__transactions?mode=' + mode + '&masque');
    const addresses = page.getByRole('textbox', { name: /Local tunnel addresses/ });
    if (mobile) {
      await addresses.waitFor();
    } else {
      await page.getByRole('tab', { name: 'Routing', exact: true }).click();
    }
    expect(await addresses.inputValue()).toBe('192.0.2.23/24');
    await addresses.fill('192.0.2.24/24\n2001:db8::8/64');
    await page.locator(mobile ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').last().click();
    await page.waitForFunction('!!window.__transactions.vpnCandidate');
    expect(await page.evaluate('window.__transactions.vpnCandidate')).toMatchObject({
      id: 'imported-masque', address: 'relay.example.test', meshRoutes: ['10.77.0.0/24'],
      masqueClientSettings: { version: 3, address: ['192.0.2.24/24', '2001:db8::8/64'],
        http2_connect_mode: 'plain', capsule_include_context_id: false, udp_timeout: '2m' },
    });
    await page.close();
  }));

  it.for(['desktop-vpn', 'mobile-vpn'])('switches tunnel protocols without making a default port explicit: %s', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const mobile = mode === 'mobile-vpn';
    const page = await browser.newPage({ locale: 'en-US', viewport: mobile ? { width: 390, height: 844 } : { width: 1120, height: 820 } });
    await openFixture(page, origin + '/__transactions?mode=' + mode + '&port-switch');
    const port = page.getByRole('textbox', { name: 'Port', exact: true });
    const picker = page.locator(mobile ? '#mnf-proto' : '#nd-proto');
    const changeProtocol = async (name: string) => {
      await picker.click();
      const menu = mobile ? page.locator(`[id="${await picker.getAttribute('aria-controls')}"]`) : page;
      await menu.getByRole('option', { name, exact: true, selected: false }).click();
    };
    expect(await port.inputValue()).toBe('443');
    await changeProtocol('IKEv2');
    expect(await port.inputValue()).toBe('');
    expect(await port.getAttribute('placeholder')).toBe('500');
    await changeProtocol('MASQUE');
    expect(await port.inputValue()).toBe('443');
    await port.fill('');
    await port.fill('443');
    await changeProtocol('IKEv2');
    expect(await port.inputValue()).toBe('443');
    await page.close();
  }));

  it.for(['desktop-warp', 'mobile-warp', 'mobile-ts'])('reads and writes the top-level onDemand flag without losing protocol data: %s', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    for (const enabled of [true, false]) {
      ownedBrowsers.get(browser)!.round(mode, enabled);
      const page = await browser.newPage({ locale: 'en-US' });
      await openFixture(page, origin + '/__transactions?mode=' + mode + '&enabled=' + enabled);
      await fixturePhase(page, 'on-demand-advanced', () => page.locator(mode === 'desktop-warp' ? '.form-field-fold > summary' : '.m-form-group-h').filter({ hasText: 'Advanced' }).click());
      const toggle = page.getByRole('switch', { name: 'Connect on Demand', exact: true });
      expect(await toggle.getAttribute('aria-checked')).toBe(String(enabled));
      await fixturePhase(page, 'on-demand-toggle', () => toggle.click());
      await fixturePhase(page, 'on-demand-save', () => page.locator(mode === 'desktop-warp' ? '.dlg-foot .btn.flow' : '.m-form-foot .primary').last().click());
      await fixtureFacts(page);
      await fixturePhase(page, 'on-demand-payload', () => page.waitForFunction('!!window.__transactions.payload()'));
      const payload = await page.evaluate<ServerConfig>('window.__transactions.payload()');
      expect(payload.onDemand).toBe(enabled ? undefined : true);
      expect(await page.evaluate('window.__transactions.onDemandPlans')).toBe(1);
      expect(await page.evaluate('window.__transactions.saved')).toBeUndefined();
      if (mode === 'mobile-ts') {
        expect(payload.tailscaleSettings?.hostname).toBe('synthetic-ts');
      } else expect(payload.wireguardSettings?.warpDevice?.deviceId).toBe('synthetic-device');
      await page.close();
    }
  }));
  it('falls back after staged deletion of a selected mobile tab and does not jump back on undo', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=mobile-nodes');
    await page.locator('.mn-seg').filter({ hasText: 'Subscription two' }).click();
    await page.evaluate('window.__transactions.removeSub("two")');
    await page.waitForFunction('!document.querySelector(".mn-seg[aria-current=true]")?.textContent.includes("Subscription two")');
    const fallback = await page.locator('.mn-seg[aria-current=true]').textContent();
    expect(fallback).toBeTruthy();
    await page.evaluate('window.__transactions.undoSub("two")');
    await page.locator('.mn-seg').filter({ hasText: 'Subscription two' }).waitFor();
    expect(await page.locator('.mn-seg[aria-current=true]').textContent()).toBe(fallback);
    await page.close();
  }));
  it('retranslates a mobile node confirmation without changing the node name or reopening it', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    const nodeName = '节点 <A & B>.';
    await openFixture(page, origin + '/__transactions?mode=mobile-nodes&node-name=' + encodeURIComponent(nodeName));
    await page.locator('.mn-seg').getByText(enUS.nodes.tab.manual, { exact: true }).click({ timeout: 1000 });
    await page.getByRole('button', { name: `${nodeName} · ${enUS.nodes.mobileRowMore}`, exact: true }).click({ timeout: 1000 });
    await page.getByRole('dialog', { name: nodeName }).getByRole('button', { name: enUS.common.delete, exact: true }).click({ timeout: 1000 });
    const dialog = page.getByRole('dialog', { name: enUS.common.delete, exact: true });
    await dialog.getByText(enUS.nodes.deleteConfirmMobile.replace('{{name}}', nodeName), { exact: true }).waitFor({ timeout: 1000 });
    const instanceId = await page.evaluate('window.__transactions.confirmId()');
    await page.evaluate('window.__transactions.changeLanguage("zh-CN")');
    const translated = page.getByRole('dialog', { name: zhCN.common.delete, exact: true });
    await translated.getByText(zhCN.nodes.deleteConfirmMobile.replace('{{name}}', nodeName), { exact: true }).waitFor({ timeout: 1000 });
    expect(await page.evaluate('window.__transactions.confirmId()')).toBe(instanceId);
    await translated.getByRole('button', { name: zhCN.common.cancel, exact: true }).click();
    expect(await page.evaluate('window.__transactions.writes')).toBe(0);
    await page.close();
  }));
  it('a persisted catalog entry with no file stays downloadable', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=resources');
    await page.getByRole('option').filter({ hasText: 'builtin' }).waitFor();
    expect(await page.getByRole('option').filter({ hasText: 'builtin' }).isDisabled()).toBe(true);
    await page.locator('.m-toolbar-search-row button[aria-pressed=false]').click();
    const missing = page.getByRole('option').filter({ hasText: 'missing' });
    await missing.waitFor();
    expect(await missing.isDisabled()).toBe(false);
    expect(await page.getByRole('option').filter({ hasText: 'present' }).isDisabled()).toBe(true);
    const searchToggle = page.getByRole('button', { name: 'Search resources…' });
    expect(await page.evaluate('window.__transactions.resourceOpen()')).toBe(true);
    await searchToggle.click();
    const search = page.getByRole('searchbox', { name: 'Search resources…' });
    await search.fill('missing');
    expect(await page.getByRole('option').filter({ hasText: 'present' }).count()).toBe(0);
    await search.press('Escape');
    expect(await search.count()).toBe(0);
    expect(await searchToggle.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await page.evaluate('window.__transactions.resourceOpen()')).toBe(true);
    expect(await missing.isDisabled()).toBe(false);
    expect(await page.getByRole('option').filter({ hasText: 'present' }).isDisabled()).toBe(true);
    await searchToggle.press('Escape');
    expect(await page.evaluate('window.__transactions.resourceOpen()')).toBe(false);
    await page.close();
  }));
  it.for([['single', 'reject'], ['single', 'false'], ['all', 'reject'], ['all', 'false'], ['filtered', 'reject']])('restores only failed mobile close intents after an intervening frame: %s/%s', async ([kind, failure], fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=connections');
    await page.getByRole('tab').nth(1).click();
    await page.waitForFunction('typeof window.__transactions.frame === "function"');
    await page.evaluate('window.__transactions.emit(["a", "b"], true)');
    await page.locator('[data-conn-row="a"]').waitFor();
    const overflow = page.getByRole('button', { name: enUS.mobileConnections.more, exact: true });
    const sheet = page.getByRole('dialog', { name: enUS.mobileConnections.more, exact: true });
    const command = (label: string) => sheet.getByRole('button').filter({ has: page.getByText(label, { exact: true }) });
    if (kind === 'single') {
      await page.locator('[data-conn-row="a"] .mc-row-x').click();
    } else {
      if (kind === 'filtered') {
        const searchLabel = enUS.connections.search;
        await page.getByRole('button', { name: searchLabel, exact: true }).click();
        await page.getByRole('searchbox', { name: searchLabel, exact: true }).fill('example');
      }
      await overflow.click();
      await command(kind === 'all' ? enUS.connections.closeAll : enUS.connections.closeFiltered.replace('{{n}}', '2')).click();
      await sheet.locator('button.confirming').click();
      await sheet.waitFor({ state: 'hidden' });
    }
    await page.waitForFunction(kind === 'all' ? '!!window.__transactions.pending.all' : '!!window.__transactions.pending.a');
    await page.evaluate('window.__transactions.emit(["a", "b"])');
    // Freeze the live projection after it has hidden closing rows; rollback cannot await another frame.
    await overflow.click();
    await command(enUS.connections.pause).click();
    await sheet.waitFor({ state: 'hidden' });
    const settle = failure === 'false' ? 'resolve({ok:false})' : 'reject(new Error("synthetic"))';
    await page.evaluate('window.__transactions.pending.' + (kind === 'all' ? 'all' : 'a') + '.' + settle + (kind === 'filtered' ? '; window.__transactions.pending.b.resolve({ok:true})' : ''));
    await page.locator('[data-conn-row="a"]').waitFor();
    expect(await page.locator('[data-conn-row="b"]').count()).toBe(kind === 'filtered' ? 0 : 1);
    expect(await page.locator('[data-write-error]').count()).toBeGreaterThan(0);
    await page.close();
  }));
  it('desktop Ended context menu restores its visible row after wheel dismissal', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 980, height: 760 } });
    await openFixture(page, origin + '/__transactions?mode=desktop-connections&dock=1');
    await page.getByRole('tab').nth(2).click();
    await page.waitForFunction('typeof window.__transactions.closedFrame === "function"');
    await page.evaluate('window.__transactions.emitClosed(["a", ...Array.from({length: 49}, (_, i) => "row"+i)])');
    const scroll = page.locator('#conn-scroll');
    const trigger = scroll.getByRole('button', {name:'a.example', exact:true});
    await trigger.waitFor();
    await trigger.press('Shift+F10');
    const menu = page.locator('.ctx-menu');
    await menu.waitFor();
    // The scroller may report an event without moving the menu's row.
    await scroll.evaluate(async el => {
      el.scrollTop = 1;
      el.scrollTop = 0;
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });
    expect(await menu.isVisible()).toBe(true);
    expect(await menu.evaluate(el => el.contains(document.activeElement))).toBe(true);
    await page.keyboard.press('Escape');
    await menu.waitFor({state:'hidden'});
    expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true);
    await trigger.press('Shift+F10');
    await menu.waitFor();
    const bounds = await scroll.boundingBox();
    if (!bounds) throw new Error('missing scroll bounds');
    await page.mouse.move(bounds.x + bounds.width - 32, bounds.y + bounds.height / 2);
    await page.mouse.wheel(0, 16);
    await menu.waitFor({state:'hidden', timeout:3000});
    const state = await trigger.evaluate(el => {
      const pane = el.closest('#conn-scroll')!;
      const rowRect = el.getBoundingClientRect();
      const paneRect = pane.getBoundingClientRect();
      return {
        focused: el === document.activeElement,
        offset: pane.scrollTop, rowVisible: rowRect.bottom > paneRect.top && rowRect.top < paneRect.bottom
      };
    });
    expect(state.offset).toBeGreaterThan(0);
    expect(state.rowVisible).toBe(true);
    expect(state.focused).toBe(true);
  }));
  it('desktop Ended floating actions keep keyboard focus visible without covering controls', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 980, height: 760 } });
    await openFixture(page, origin + '/__transactions?mode=desktop-connections&dock=1');
    await page.getByRole('tab').nth(2).click();
    const launcher = page.locator('.main > .floating-action-dock .floating-actions-trigger');
    const panel = page.locator('.main > .floating-action-dock .floating-actions-panel[data-expanded=true]');
    await launcher.click();
    await panel.waitFor();
    expect(await launcher.evaluate(el => getComputedStyle(el).zIndex)).toBe('auto');
    const input = panel.getByRole('searchbox');
    await input.fill('a.example');
    await input.press('Escape');
    await panel.waitFor({ state: 'hidden' });
    expect(await launcher.evaluate(el => el === document.activeElement && el.matches(':focus-visible'))).toBe(true);
    await launcher.press('Enter');
    await panel.waitFor();
    await input.click({ trial: true });
    const [box, layer] = await Promise.all([
      launcher.evaluate(el => {
        const style = getComputedStyle(el);
        return { top: el.getBoundingClientRect().top, visible: el.matches(':focus-visible'), outline: parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset), z: Number(style.zIndex) };
      }),
      panel.evaluate(el => {
        const first = el.querySelector('input[type=search]');
        const r = first?.getBoundingClientRect();
        return { bottom: el.getBoundingClientRect().bottom, hit: !!r && first?.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)) };
      }),
    ]);
    expect(box.visible && box.outline > 0 && box.z > 0).toBe(true);
    expect(box.top - layer.bottom).toBeGreaterThanOrEqual(box.outline);
    expect(layer.hit).toBe(true);
    await page.close();
  }));
  it('desktop connection empty state distinguishes loading, no records and no search match without overflow', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport:{width: 800, height: 760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-connections');
    await page.getByRole('tab').nth(1).click();
    await page.waitForFunction('typeof window.__transactions.frame === "function"');
    const empty = page.locator('.conn-empty-row .stub[data-empty-kind]');
    expect(await empty.count()).toBe(0);
    await page.evaluate('window.__transactions.emit([], true)');
    const hint = empty.locator('small');
    await hint.waitFor();
    expect(await hint.textContent()).toBe(enUS.connections.emptyActiveHint);
    const noOverflow = () => page.locator('#conn-scroll').evaluate(el => el.scrollWidth === el.clientWidth);
    expect(await noOverflow()).toBe(true);
    await page.evaluate('window.__transactions.emit(["a"], true)');
    await page.locator('.conn-data-row').filter({ hasText: 'a.example' }).waitFor();
    expect(await empty.count()).toBe(0);
    await page.locator('#conn-search').fill('does-not-match');
    await hint.waitFor();
    expect(await hint.textContent()).toBe(enUS.connections.emptySearchHint);
    expect(await noOverflow()).toBe(true);
    await page.locator('#conn-search').fill('');
    await page.locator('.conn-data-row').filter({ hasText: 'a.example' }).waitFor();
    expect(await empty.count()).toBe(0);
    await page.close();
  }));
  it.for(['active', 'closed'])('desktop connection headers appear only after a %s data frame', async (view, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-connections');
    await page.getByRole('tab').nth(view === 'active' ? 1 : 2).click();
    const table = page.locator('#conn-scroll .conn-table');
    const callback = view === 'active' ? 'frame' : 'closedFrame';
    await page.waitForFunction(`typeof window.__transactions.${callback} === "function"`);
    expect(await table.getAttribute('aria-busy')).toBe('true');
    expect(await table.locator('thead, colgroup, tbody tr').count()).toBe(0);
    await page.evaluate(view === 'active' ? 'window.__transactions.emit(["a"], true)' : 'window.__transactions.emitClosed(["a"])');
    const row = table.locator('.conn-data-row').filter({hasText: 'a.example'});
    await row.waitFor();
    expect(await table.getAttribute('aria-busy')).toBeNull();
    expect(await table.locator('thead, colgroup').count()).toBe(2);
    if (view === 'active') {
      await page.locator('#conn-pause-btn').click();
      await row.waitFor();
      expect(await table.locator('thead, colgroup').count()).toBe(2);
      await page.locator('#conn-pause-btn').click();
      await row.waitFor();
      expect(await table.locator('thead, colgroup').count()).toBe(2);
    }
    await page.getByRole('tab').nth(0).click();
    await page.getByRole('tab').nth(view === 'active' ? 1 : 2).click();
    expect(await table.getAttribute('aria-busy')).toBe('true');
    expect(await table.locator('tbody tr').count()).toBe(0);
    await page.close();
  }));
  it.for(['direct', 'staged', 'rejected'])('desktop rule picker adds directly from the row: %s',
    async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US', viewport: {width: 980, height: 760} });
      await openFixture(page, origin + '/__transactions?mode=desktop-connections&remove-case=append-' + mode);
      await page.getByRole('tab').nth(1).click();
      await page.waitForFunction('typeof window.__transactions.frame === "function"');
      await page.evaluate('window.__transactions.emit(["a"], true)');
      await page.locator('.conn-host').filter({hasText:'a.example'}).click({button:'right'});
      await page.getByRole('button',{name:enUS.rules.addExisting,exact:false}).click();
      const dialog = page.getByRole('dialog',{name:enUS.rules.pickTitle,exact:true});
      await dialog.waitFor();
      const target = dialog.locator('[data-rule-append-target="destination-exact"]');
      const add = target.locator('[data-rule-append-action]');
      await target.locator('.pp-nm').click();
      const writes = () => page.evaluate('window.__transactions.removeUpdates.length + window.__transactions.removeConfig.length');
      expect(await writes()).toBe(0);
      const index = await target.evaluate(el=>[...el.parentElement!.children].indexOf(el));
      await dialog.locator('.pp-tools input').fill('not-a-known-rule');
      expect(await add.count()).toBe(0);
      await dialog.locator('.pp-tools input').fill('');
      expect(await target.locator('button').count()).toBe(1);
      expect(await add.locator('svg').count()).toBe(1);
      await add.press('Enter');
      await page.waitForFunction('window.__transactions.removeUpdates.length + window.__transactions.removeConfig.length === 1');
      expect(await page.getByRole('dialog').count()).toBe(1);
      if (mode === 'rejected') {
        await target.getByRole('alert').waitFor();
        expect(await target.locator('[data-rule-append-status]').count()).toBe(0);
        expect(await add.isEnabled()).toBe(true);
      } else {
        const status = mode==='staged'?'staged':'added';
        const badge = target.locator('[data-rule-append-status='+status+']');
        await badge.waitFor();
        expect(await badge.textContent()).toBe(mode==='staged'?enUS.home.stagedOnlyBadge : enUS.rules.appendedBadge);
        expect(await target.evaluate(el=>[...el.parentElement!.children].indexOf(el))).toBe(index);
        expect(await add.count()).toBe(0);
        expect(await dialog.locator('.pp-tools input').evaluate(el=>el.ownerDocument.activeElement===el)).toBe(true);
        if(mode==='direct'){
          const selected=await page.evaluate(()=>(window as any).__transactions.removeUpdates[0] as {expected:Rule; next:Rule});
          expect(selected.expected.id).toBe('destination-exact');
          expect(selected.expected.conditions).toBeUndefined();
          expect(selected.next.conditions?.[1]).toEqual({type:'domain',values:['a.example']});
        } else {
          expect(await page.evaluate('window.__transactions.removeUpdates.length')).toBe(0);
        }
      }
      expect(await page.evaluate('window.__transactions.toasts.length')).toBe(0);
      await dialog.getByRole('button',{name:enUS.common.close,exact:true}).last().press('Escape');
      await dialog.waitFor({state:'hidden'});
      await page.close();
    }));
  it.for(['direct', 'ip', 'offline-ip', 'staged', 'stale', 'editor', 'multiple', 'escape'])('desktop exact rule removal: %s',
    async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'en-US', viewport: {width: 980, height: 760}, colorScheme: mode === 'ip' ? 'dark' : 'light' });
      const offline = mode === 'offline-ip';
      await openFixture(page, origin + '/__transactions?mode=desktop-connections&remove-case=' + mode + (offline ? '&disconnected' : ''));
      const ended = mode === 'ip' || offline;
      await page.getByRole('tab').nth(ended ? 2 : 1).click();
      await page.waitForFunction(ended ? 'typeof window.__transactions.closedFrame === "function"' : 'typeof window.__transactions.frame === "function"');
      await page.evaluate(ended ? 'window.__transactions.emitClosed(["a"])' : 'window.__transactions.emit(["a"], true)');
      const row = page.locator('.conn-data-row').filter({hasText: 'a.example'});
      await row.locator('.conn-host').click({button: 'right'});
      if (ended) await page.getByRole('button', {name: enUS.connections.ruleSubjects.ip, exact: true}).click();
      await page.locator('[data-rule-remove-entry]').click();
      const dialog = page.getByRole('dialog', {name: enUS.rules.removeFromRule, exact: true});
      const close = dialog.getByRole('button',{name: enUS.common.close,exact:true}).last();
      const calls = () => page.evaluate(() => {
        const fx = (window as any).__transactions;
        return [fx.removeUpdates.length, fx.removeConfig.length, fx.removeClipboardCalls, fx.closeCalls.length];
      });
      expect(await dialog.locator('[data-rule-remove-confirm]').count()).toBe(0);
      expect(await dialog.locator('[data-rule-remove-target="suffix"]').count()).toBe(0);
      expect(await calls()).toEqual([0, 0, 0, 0]);
      if (mode === 'editor' || mode === 'multiple') {
        const blocked = dialog.locator(mode === 'multiple' ? '[data-rule-remove-target="multiple-exact"]' : '[data-rule-remove-target="last-one"]');
        expect(await blocked.count()).toBe(1);
        expect(await blocked.locator('[data-rule-remove-action]').count()).toBe(0);
        expect(await blocked.locator('.pp-path').count()).toBe(1);
        if(mode === 'editor') expect(await blocked.textContent()).toContain(enUS.rules.removeLastValue);
        expect(await blocked.textContent()).toContain(enUS.rules.editTitle);
        await blocked.locator('[data-rule-remove-edit]').click();
        await dialog.waitFor({state:'hidden'});
        await page.getByRole('dialog', {name: enUS.rules.editTitle, exact: true}).waitFor();
        expect(await calls()).toEqual([0, 0, 0, 0]);
      } else if (mode === 'escape') {
        await page.keyboard.press('Escape');
        await dialog.waitFor({state:'hidden'});
        expect(await row.locator('.conn-host').evaluate(el => el === el.ownerDocument.activeElement)).toBe(true);
        expect(await page.locator('.ctx-menu').count()).toBe(0);
        expect(await calls()).toEqual([0, 0, 0, 0]);
      } else {
        const target = dialog.locator(ended ? '[data-rule-remove-target="destination-exact"]' : '[data-rule-remove-target="domain-exact"]');
        await target.locator('.pp-nm').click();
        expect(await target.locator('.pp-path,bdi').count()).toBe(0);
        expect(await calls()).toEqual([0, 0, 0, 0]);
        await target.locator('[data-rule-remove-action]').press('Enter');
        if (mode === 'stale') {
          await page.waitForFunction('window.__transactions.toasts.length === 1');
          expect(await page.evaluate('window.__transactions.toasts[0]')).toMatchObject({
            channel: 'error', message: enUS.rules.removeFromRuleFail,
          });
          expect(await calls()).toEqual([1, 0, 0, 0]);
          expect(await target.locator('[data-rule-remove-action]').isVisible()).toBe(true);
        } else {
          if (mode === 'staged') {
            await target.locator('[data-rule-remove-status=staged]').waitFor();
            expect(await target.locator('[data-rule-remove-action]').count()).toBe(0);
            expect(await calls()).toEqual([0, 1, 0, 0]);
            expect(await page.evaluate('window.__transactions.removalDraft()')).toMatchObject({
              entityPath: ['trafficRules', 'domain-exact'], nextValue: {values: ['keep.example'], combineMode:'and'},
            });
            expect(await page.evaluate('window.__transactions.toasts.length')).toBe(0);
          } else {
            await target.waitFor({state:'hidden'});
            expect(await calls()).toEqual([1, 0, 0, 0]);
            const saved = await page.evaluate(() =>
              (window as any).__transactions.removeUpdates[0] as { plane: string; expected: Rule; next: Rule });
            expect(saved.plane).toBe('route');
            const previous = ended ? ['198.51.100.7','198.51.100.7/32','198.51.100.0/24']
              : ['a.example','A.EXAMPLE','keep.example'];
            expect(saved.expected.values).toEqual(previous);
            expect(saved.next.values).toEqual([previous[previous.length - 1]]);
            if (!ended) expect(saved.next.conditions?.[1].values).toEqual(['443']);
            expect(await page.evaluate('window.__transactions.toasts')).toEqual(offline ? [] : [expect.objectContaining({
              channel: 'success', message: enUS.rules.removeFromRuleDone,
            })]);
          }
          expect(await dialog.isVisible()).toBe(true);
          expect(await dialog.locator('.pp-tools input').evaluate(el=>el===el.ownerDocument.activeElement)).toBe(true);
          await close.click();
          await dialog.waitFor({state:'hidden'});
          if (mode === 'direct' || mode === 'staged') {
            await row.locator('.conn-host').click({button:'right'});
            await page.getByRole('button',{name:enUS.rules.addExisting,exact:false}).click();
            const candidate = page.getByRole('dialog',{name:enUS.rules.pickTitle,exact:true})
              .locator('[data-rule-append-target="domain-exact"]');
            const add = candidate.locator('[data-rule-append-action]');
            if (mode === 'staged') {
              await candidate.locator('[data-rule-append-status=staged]').waitFor();
              expect(await add.count()).toBe(0);
              await page.evaluate('window.__transactions.acceptRemovalDraft()');
            }
            await add.waitFor();
            expect(await calls()).toEqual(mode === 'direct' ? [1, 0, 0, 0] : [0, 1, 0, 0]);
          }
        }
      }
      await page.close();
    }));
  it.for(['partial', 'reject', 'false', 'missing-count', 'success'])('desktop close-all follows real detail frames and reports its receipt: %s', async (outcome, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-connections');
    await page.getByRole('tab').nth(1).click();
    await page.waitForFunction('typeof window.__transactions.frame === "function"');
    await page.evaluate('window.__transactions.emit(["a", "b"], true)');
    await page.locator('.conn-data-row').filter({ hasText: 'a.example' }).waitFor();
    const closeAll = page.getByRole('button', { name: enUS.connections.closeAll, exact: true });
    await closeAll.click();
    await page.locator('.conn-toolbar .confirming').click();
    await page.waitForFunction('!!window.__transactions.pending.all');
    // b really disappears while the request is pending; a remains live. The UI
    // must not suppress a, even if paused before the partial receipt arrives.
    await page.evaluate('window.__transactions.emit(["a"], true)');
    await page.locator('#conn-pause-btn').click();
    if (outcome === 'reject') await page.evaluate('window.__transactions.pending.all.reject(new Error("synthetic"))');
    else await page.evaluate((kind) => {
      const fixture = (window as any).__transactions;
      fixture.pending.all.resolve(kind === 'partial' ? {ok: true, closed: 1, failed: 1}
        : kind === 'false' ? {ok: false}
        : kind === 'missing-count' ? {ok: true}
        : {ok: true, closed: 2, failed: 0});
    }, outcome);
    await page.waitForFunction('window.__transactions.toasts.length > 0');
    expect(await page.locator('.conn-data-row').filter({ hasText: 'a.example' }).count()).toBe(1);
    expect(await page.locator('.conn-data-row').filter({ hasText: 'b.example' }).count()).toBe(0);
    expect(await page.evaluate('window.__transactions.toasts')).toEqual([{
      channel: outcome === 'success' ? 'success' : 'error',
      message: outcome === 'success' ? enUS.connections.closeAllDone : enUS.connections.closeFailed,
    }]);
    await page.close();
  }));
  it('update banner retains a rejected skip and only hides after native void success', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=update-banner');
    const skip = page.getByRole('button', { name: enUS.settings.update.bannerSkip, exact: true });
    await skip.click();
    expect(await page.locator('#app-update-banner').count()).toBe(1);
    await page.evaluate('window.__transactions.skip.reject(new Error("synthetic"))');
    await page.waitForFunction('window.__transactions.toasts.length === 1');
    expect(await page.evaluate('window.__transactions.toasts[0].message')).toBe(enUS.mobileSettings.update.skipFailedPlain);
    expect(await page.locator('#app-update-banner').count()).toBe(1);
    await skip.click();
    await page.evaluate('window.__transactions.skip.resolve()');
    await page.locator('#app-update-banner').waitFor({ state: 'detached' });
    expect(await page.evaluate('window.__transactions.skipVersion')).toBe('9.9.9');
    await page.close();
  }));
  it.for(['listener', 'get'])('desktop logs exposes a retry after failed %s and preserves received rows', async (failure, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs&failure=' + failure);
    await page.locator('#log-stream-error').waitFor();
    expect(await page.locator('#log-view').getByRole('status').count()).toBe(0);
    expect(await page.locator('.log-live').count()).toBe(0);
    if (failure === 'get') expect(await page.locator('.log-line').filter({hasText: 'Retained record 1'}).count()).toBe(1);
    const readsBefore = await page.evaluate<string[]>('window.__transactions.logReads.slice()');
    await page.getByRole('button', {name: enUS.common.retry, exact: true}).click();
    await page.locator('#log-stream-error').waitFor({state: 'detached'});
    await page.locator('.log-live').waitFor();
    expect(await page.locator('.log-line').count()).toBe(2);
    expect(await page.locator('.log-line').filter({hasText: 'Retained record 1'}).count()).toBe(1);
    expect(await page.evaluate('window.__transactions.logRegistrations')).toBe(2);
    if (failure === 'get') {
      const readsAfter = await page.evaluate<string[]>('window.__transactions.logReads');
      expect(readsAfter[1]).not.toBe(readsBefore[0]);
      expect(await page.evaluate('window.__transactions.logUnsubscribed')).toContain(readsBefore[0]);
      expect(await page.evaluate('window.__transactions.logUnlistened')).toBe(1);
    }
    await page.close();
  }));
  it('desktop logs keeps retry history pending while paused and resumes each native row only once', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs&failure=paused-get');
    await page.waitForFunction('!!window.__transactions.logGet');
    await page.evaluate('window.__transactions.emitLogRows([0])');
    await page.locator('.log-line').filter({hasText: 'Retained record 0'}).waitFor();
    const follow = page.locator('.log-tb-actions button').filter({has: page.locator('#log-follow-state')});
    await follow.click();
    await page.evaluate('window.__transactions.emitLogRows([1])');
    await page.waitForFunction('document.querySelector("#log-follow-state").parentElement.querySelector(".cnt")?.textContent === "1"');
    expect(await page.locator('.log-line').count()).toBe(1);
    await page.evaluate('window.__transactions.logGet.reject(new Error("synthetic owner registration failure"))');
    await page.locator('#log-stream-error').waitFor();
    const readsBefore = await page.evaluate<string[]>('window.__transactions.logReads.slice()');
    await page.getByRole('button', {name: enUS.common.retry, exact: true}).click();
    await page.locator('.log-live').waitFor();
    expect(await page.locator('#log-stream-error').count()).toBe(0);
    expect(await follow.getAttribute('aria-pressed')).toBe('false');
    expect(await follow.locator('.cnt').textContent()).toBe('2');
    expect(await page.locator('#log-count').textContent()).toBe('1');
    expect(await page.locator('.log-line').allTextContents()).toEqual([expect.stringContaining('Retained record 0')]);
    const readsAfter = await page.evaluate<string[]>('window.__transactions.logReads.slice()');
    expect(readsAfter).toHaveLength(2);
    expect(readsAfter[1]).not.toBe(readsBefore[0]);
    expect(await page.evaluate('window.__transactions.logUnsubscribed')).toContain(readsBefore[0]);
    expect(await page.evaluate('window.__transactions.logUnlistened')).toBe(1);
    await page.getByRole('button', {name: enUS.logs.scrollToBottom, exact: true}).click();
    await page.waitForFunction('document.querySelector("#log-count").textContent === "3"');
    expect(await follow.locator('.cnt').count()).toBe(0);
    expect(await follow.getAttribute('aria-pressed')).toBe('true');
    for (const id of [0, 1, 2]) {
      expect(await page.locator('.log-line').filter({hasText: 'Retained record ' + id}).count()).toBe(1);
    }
    await page.getByRole('button', {name: enUS.common.copy, exact: true}).click();
    const copied = await page.evaluate<string>('window.__transactions.copiedLogText');
    expect(copied.split('\n')).toHaveLength(3);
    expect(copied.match(/Retained record 1/g)).toHaveLength(1);
    await page.close();
  }));
  it('desktop logs holds Escape within one export-menu layer until release', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 980, height: 760 } });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs&dock');
    const launcher = page.locator('.floating-actions-trigger');
    await launcher.click();
    const exportButton = page.locator('.log-export > button');
    await exportButton.click();
    const menu = page.getByRole('menu');
    await menu.waitFor({ timeout: 1_000 });
    await page.keyboard.press('Tab');
    expect(await menu.getByRole('menuitem').first().evaluate(el => el === document.activeElement)).toBe(true);

    await page.keyboard.down('Escape');
    try {
      await menu.waitFor({ state: 'detached' });
      expect(await exportButton.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await launcher.getAttribute('aria-expanded')).toBe('true');

      await page.keyboard.down('Escape');
      expect(await launcher.getAttribute('aria-expanded')).toBe('true');
      expect(await exportButton.evaluate(el => el === document.activeElement)).toBe(true);
    } finally {
      await page.keyboard.up('Escape');
    }
    await page.keyboard.press('Escape');
    expect(await launcher.getAttribute('aria-expanded')).toBe('false');
    expect(await launcher.evaluate(el => el === document.activeElement)).toBe(true);
    await page.close();
  }));
  it('desktop logs follows wrapping on resize without moving a paused reader', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: {width: 1140, height: 760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs');
    // This fixture mounts only the screen: constrain the viewport as the desktop shell does.
    await page.addStyleTag({content: '#log-view { max-height: 220px; }'});
    await page.locator('.log-live').waitFor();
    await page.evaluate(`window.__transactions.logFrame(Array.from({length: 18}, (_, i) => ({
      _id: i + 3, timestamp: '2026-01-01T00:00:00Z', level: 'info', source: 'app',
      message: 'Synthetic log entry with wrapping text '.repeat(3) + i
    })))`);
    const view = page.locator('#log-view');
    const overflow = () => view.evaluate(el => el.scrollHeight - el.clientHeight);
    const atEnd = () => page.waitForFunction(() => {
      const el = document.querySelector('#log-view')!;
      return el.scrollTop > 0 && el.scrollHeight - el.clientHeight - el.scrollTop <= 1;
    }, null, { timeout: 1500 });
    await atEnd();
    const wideOverflow = await overflow();
    await page.setViewportSize({width: 800, height: 760});
    expect(await overflow()).toBeGreaterThan(wideOverflow);
    await atEnd();
    await view.hover();
    await page.mouse.wheel(0, -900);
    await page.getByRole('button', {name: enUS.logs.scrollToBottom, exact: true}).waitFor();
    await page.setViewportSize({width: 1140, height: 760});
    expect(await view.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeGreaterThan(1);
    await page.getByRole('button', {name: enUS.logs.scrollToBottom, exact: true}).click();
    await atEnd();
    // 直播跨越原先的 20 条分页边界后，短行也要铺满较高的日志卡片。
    await page.addStyleTag({content: '#log-view { height: 640px; max-height: 640px; flex: none; }'});
    await page.evaluate('window.__transactions.emitLogRows(Array.from({length: 81}, (_, i) => 21 + i))');
    await view.locator('.log-line').filter({hasText: 'Retained record 101'}).waitFor();
    await atEnd();
    expect(await view.locator('.log-line').count()).toBeLessThan(101);
    await page.close();
  }));
  it('desktop logs distinguishes confirmed empty results from loading, search, and privacy', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs&log-empty');
    const status = page.locator('#log-view').getByRole('status');
    await page.waitForFunction('!!window.__transactions.completeLogRead');
    expect(await status.count()).toBe(0);
    await page.evaluate('window.__transactions.completeLogRead([])');
    await status.getByText(enUS.logs.emptyTitle, {exact: false}).waitFor();
    expect(await status.textContent()).toContain(enUS.logs.emptyHint);
    await page.locator('#log-search').fill('nothing-matched');
    await page.waitForFunction('!!window.__transactions.completeLogSearch');
    expect(await status.count()).toBe(0);
    await page.evaluate('window.__transactions.completeLogSearch([])');
    await status.getByText(enUS.logs.noMatches, {exact: false}).waitFor();
    expect(await status.textContent()).toContain(enUS.logs.noMatchesHint);
    await page.evaluate('window.__transactions.logPrivacy(true)');
    await page.locator('#log-privacy-note').waitFor();
    expect(await status.count()).toBe(0);
    await page.close();
  }));
  it('desktop logs shows a failed direct level save and keeps the configured level', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=desktop-logs');
    const level = page.getByRole('button', {name: enUS.logs.levelAria, exact: true});
    await level.click();
    await page.getByRole('option', {name: 'DEBUG', exact: true}).click();
    await page.waitForFunction('window.__transactions.toasts.length === 1');
    expect(await page.evaluate('window.__transactions.toasts')).toEqual([{channel: 'error', message: enUS.common.saveFailed}]);
    expect(await level.textContent()).toContain('INFO');
    await page.close();
  }));
  it('Desktop inline Settings General editor maintains keyboard focus after successful update', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale:'en-US', viewport:{width:980,height:760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-settings-general');
    const edit = page.getByRole('button', {name:enUS.settings.general.privacyPasswordChange, exact:true});
    await edit.waitFor();
    await edit.press('Enter');
    const passwords = page.locator('input[type=password]');
    await passwords.first().waitFor();
    await passwords.first().press('Escape');
    await passwords.first().waitFor({state:'hidden'});
    expect(await edit.evaluate(el => document.activeElement === el)).toBe(true);
    await edit.press('Enter');
    const synthetic = ['fixture-before', 'fixture-after', 'fixture-after'];
    for (const [i,value] of synthetic.entries()) await passwords.nth(i).fill(value);
    await passwords.nth(2).press('Enter');
    await passwords.first().waitFor({state:'hidden'});
    await edit.waitFor();
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    expect(await edit.evaluate(el => el === document.activeElement)).toBe(true);
    await page.close();
  }));
  it('A delayed Settings General completion does not steal intentionally moved focus', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale:'en-US', viewport:{width:980,height:760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-settings-general&defer-pw-fixture');
    const edit = page.getByRole('button', {name:enUS.settings.general.privacyPasswordChange, exact:true});
    await edit.press('Enter');
    const passwords = page.locator('input[type=password]');
    const synthetic = ['fixture-before', 'fixture-after', 'fixture-after'];
    for (const [i,value] of synthetic.entries()) await passwords.nth(i).fill(value);
    await passwords.nth(2).press('Enter');
    await page.waitForFunction('typeof window.__transactions.releasePassword === "function"');
    const next = page.getByRole('button', {name:enUS.settings.general.lockNow,exact:true});
    await next.focus();
    await page.evaluate('window.__transactions.releasePassword()');
    await edit.waitFor();
    expect(await next.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    await page.close();
  }));
  it('A refused Settings General password save restores its field and can be retried', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale:'en-US', viewport:{width:980,height:760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-settings-general&defer-pw-fixture');
    const edit = page.getByRole('button', {name:enUS.settings.general.privacyPasswordChange, exact:true});
    await edit.press('Enter');
    const fields = page.locator('input[type=password]');
    for (const [i,value] of ['fixture-before','fixture-after','fixture-after'].entries()) await fields.nth(i).fill(value);
    const originField = fields.nth(2);
    await originField.press('Enter');
    await page.waitForFunction('typeof window.__transactions.releasePassword === "function"');
    await page.evaluate('window.__transactions.releasePassword(false)');
    const alert = page.getByRole('alert').getByText(enUS.common.saveFailed,{exact:true});
    await alert.waitFor();
    expect(await originField.evaluate(el => ({active: el === document.activeElement, enabled: !el.matches(':disabled'), valuesKept: (el as HTMLInputElement).value === 'fixture-after'})))
      .toEqual({active:true, enabled:true, valuesKept:true});
    await page.keyboard.press('Enter');
    await page.waitForFunction('typeof window.__transactions.releasePassword === "function" && window.__transactions.writes === 2');
    await page.evaluate('window.__transactions.releasePassword()');
    await edit.waitFor();
    expect(await alert.count()).toBe(0);
    expect(await edit.evaluate(el => el === document.activeElement)).toBe(true);
    await page.close();
  }));
  it.for(['outside control','open dialog'])('A refused Settings General password save preserves focus in an %s', async (target, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale:'en-US', viewport:{width:980,height:760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-settings-general&defer-pw-fixture');
    await page.getByRole('button', {name:enUS.settings.general.privacyPasswordChange, exact:true}).press('Enter');
    const fields = page.locator('input[type=password]');
    for (const [i,value] of ['fixture-before','fixture-after','fixture-after'].entries()) await fields.nth(i).fill(value);
    await fields.nth(2).press('Enter');
    await page.waitForFunction('typeof window.__transactions.releasePassword === "function"');
    const outer = target === 'outside control' ? page.getByRole('button',{name:enUS.settings.general.lockNow,exact:true}) : page.locator('dialog[open] input').first();
    if (target === 'open dialog') await page.evaluate('window.__transactions.openVpn("fixture-password-next-dialog")');
    await outer.focus();
    await page.evaluate('window.__transactions.releasePassword(false)');
    await page.waitForFunction('!document.querySelector("[data-sec=general] input[type=password]:disabled")');
    expect(await outer.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    await page.close();
  }));
  it('Settings General shortcut guard does not submit an IME-marked Enter or reopen on held Enter', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale:'en-US', viewport:{width:980,height:760} });
    await openFixture(page, origin + '/__transactions?mode=desktop-settings-general');
    const edit = page.getByRole('button', {name:enUS.settings.general.privacyPasswordChange, exact:true});
    await edit.press('Enter');
    const passwords = page.locator('input[type=password]');
    for (const [i,value] of ['fixture-before','fixture-after','fixture-after'].entries()) await passwords.nth(i).fill(value);
    await passwords.nth(2).dispatchEvent('keydown', {key:'Enter',isComposing:true,bubbles:true,cancelable:true});
    expect(await page.evaluate('window.__transactions.writes')).toBe(0);
    await page.keyboard.down('Enter');
    await edit.waitFor();
    expect(await edit.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.down('Enter');
    await page.keyboard.up('Enter');
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    expect(await passwords.count()).toBe(0);
    expect(await edit.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Enter');
    await passwords.first().waitFor();
    expect(await passwords.first().evaluate(el => el === document.activeElement)).toBe(true);
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    await page.close();
  }));
  it('desktop lock keeps a failed unlock-method read locked until an explicit retry succeeds', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({locale: 'en-US'});
    await openFixture(page, origin + '/__transactions?mode=desktop-lock-overlay');
    await page.waitForFunction('window.__transactions.authReads.length === 1');
    expect(await page.locator('#lock-pw').count()).toBe(0);
    await page.evaluate('window.__transactions.authReads[0].reject(new Error("synthetic"))');
    await page.getByRole('button', {name: enUS.common.retry, exact: true}).waitFor();
    expect(await page.locator('#lock-err').textContent()).toBe(enUS.privacy.unlockFailed);
    expect(await page.locator('#lock-pw').count()).toBe(0);
    await page.getByRole('button', {name: enUS.common.retry, exact: true}).click();
    await page.waitForFunction('window.__transactions.authReads.length === 2');
    await page.evaluate('window.__transactions.authReads[1].resolve({method: "password", biometry: null})');
    await page.locator('#lock-pw').fill('synthetic-password');
    await page.getByRole('button', {name: enUS.privacy.unlock, exact: true}).click();
    await page.locator('#lock-overlay').waitFor({state: 'detached'});
    expect(await page.evaluate('window.__transactions.unlockCalls')).toEqual(['synthetic-password']);
    await page.close();
  }));
  it('desktop lock ignores unlock-method replies from an earlier lock cycle', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({locale: 'en-US'});
    await openFixture(page, origin + '/__transactions?mode=desktop-lock-overlay');
    await page.waitForFunction('window.__transactions.authReads.length === 1');
    await page.evaluate('window.__transactions.locked(false)');
    await page.locator('#lock-overlay').waitFor({state: 'detached'});
    await page.evaluate('window.__transactions.locked(true)');
    await page.waitForFunction('window.__transactions.authReads.length === 2');
    await page.evaluate('window.__transactions.authReads[1].resolve({method: "password", biometry: null})');
    await page.locator('#lock-pw').waitFor();
    // The abandoned read claims the credential was removed, but must not change the new cycle.
    await page.evaluate('window.__transactions.authReads[0].resolve({method: "none", biometry: null})');
    await page.getByRole('button', {name: enUS.privacy.unlock, exact: true}).click();
    expect(await page.locator('#lock-err').textContent()).toBe(enUS.privacy.enterPassword);
    expect(await page.evaluate('window.__transactions.unlockCalls')).toEqual([]);
    await page.locator('#lock-pw').fill('synthetic-password');
    await page.getByRole('button', {name: enUS.privacy.unlock, exact: true}).click();
    await page.locator('#lock-overlay').waitFor({state: 'detached'});
    expect(await page.evaluate('window.__transactions.unlockCalls')).toEqual(['synthetic-password']);
    await page.close();
  }));
  it('reports a rejected mobile DNS default write on its own row, then clears the error after retry', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 390, height: 844 } });
    try {
      await openFixture(page, origin + '/__transactions?mode=mobile-dns&fail-default', 'en-US');
      await page.locator('.mr-seg [role="tab"]').nth(1).click();
      const label = enUS.settings.dns.defaultUnmatched;
      const row = page.locator('[data-setting="dns-default-action"]');
      const trigger = row.getByRole('button', { name: label, exact: true });
      const reject = page.getByRole('dialog', { name: label, exact: true }).getByRole('option')
        .filter({ hasText: enUS.rules.dnsActionReject });
      const rowError = row.locator('[data-write-error="dns-default-action"]');
      await trigger.click();
      await reject.click();
      await rowError.waitFor();
      expect(await rowError.textContent()).toBe(enUS.common.saveFailed);
      expect(await page.locator('[data-write-error="dns-real-query-fallback"]').count()).toBe(0);
      expect(await trigger.textContent()).toContain(enUS.rules.dnsActionFakeIp);
      expect(await page.evaluate('window.__transactions.savedDnsDefault()')).toBe('fakeIp');
      expect(await page.evaluate('window.__transactions.dnsDefaultWrites.length')).toBe(1);
      await trigger.click();
      await reject.click();
      await rowError.waitFor({ state: 'hidden' });
      await expect.poll(() => trigger.textContent()).toContain(enUS.rules.dnsActionReject);
      expect(await page.evaluate('window.__transactions.savedDnsDefault()')).toBe('reject');
      expect(await page.evaluate('window.__transactions.dnsDefaultWrites.map(p => [p.dnsDefaults.unmatchedAction.type, p.dnsConfig.enableFakeIp])'))
        .toEqual([['reject', false], ['reject', false]]);
    } finally {
      await page.close();
    }
  }));

  it.for(['en-US', 'fa'] as const)('opens all built-in DNS guidance from one %s help button', async (locale, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const narrow = locale === 'fa';
    const page = await browser.newPage({ locale, viewport: { width: narrow ? 320 : 390, height: 844 } });
    await openFixture(page, origin + '/__transactions?mode=mobile-dns', locale);
    if (narrow) await page.evaluate(() => document.documentElement.style.setProperty('--font-scale', '2'));
    await page.locator('.mr-seg [role="tab"]').nth(1).click();
    const copy = fixtureCopy[locale];
    const { systemRules, systemRulesAlwaysFirst, systemRuleNodeTitle, systemRuleNodeAction,
      systemRuleBootstrapTitle, systemRuleBootstrapAction, systemRuleLocalTitle, systemRuleLocalAction } = copy.rules.dnsWorkspace;
    const help = page.getByRole('button', {name: copy.common.viewDetails.replace('{{title}}', systemRules), exact: true});
    const dialog = page.getByRole('dialog', {name: systemRules, exact: true});
    expect(await page.locator('details.mr-fold').count()).toBe(0);
    const box = (await help.boundingBox())!;
    expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
    await help.click();
    expect(await dialog.getByText(copy.settings.dns.builtinTag, { exact: true }).count()).toBe(0);
    for (const text of [systemRulesAlwaysFirst, systemRuleNodeTitle, systemRuleNodeAction, systemRuleBootstrapTitle,
      systemRuleBootstrapAction, systemRuleLocalTitle, systemRuleLocalAction, copy.mobileRules.dnsSystemPaneAbsent]) {
      expect(await dialog.getByText(text, { exact: true }).isVisible()).toBe(true);
    }
    await page.keyboard.press('Escape');
    await dialog.waitFor({state: 'hidden'});
    expect(await help.evaluate(node => node === document.activeElement)).toBe(true);
    await help.press('Space');
    await dialog.waitFor();
    await page.close();
  }));
  it.for([
    { locale: 'fa', mode: 'dns', width: 850, resolvers: ['192.168.0.1', '10.2.1.4', 'fd00::53'] },
    { locale: 'en-US', mode: 'desktop-settings-dns', width: 530, resolvers: ['fd00:aaaa:bbbb:cccc:dddd:eeee:ffff:1234', '10.2.1.4'] },
    { locale: 'zh-CN', mode: 'desktop-settings-dns', width: 850, resolvers: ['fd00::53'] },
  ] as const)('lays out displaced DNS resolvers for $locale', async ({ locale, mode, width, resolvers }, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale, viewport: { width, height: 740 } });
    const query = new URLSearchParams({ mode });
    for (const resolver of resolvers) query.append('resolver', resolver);
    await openFixture(page, origin + '/__transactions?' + query, locale);
    if (mode === 'dns') await page.locator('details.dns-system-rules > summary').click();
    const warning = page.locator('.dns-takeover-warning');
    const summary = warning.locator('summary');
    await summary.getByText(fixtureCopy[locale].settings.dns.displacedResolversNote, { exact: true }).waitFor();
    if (mode === 'desktop-settings-dns') {
      expect(await warning.evaluate(el => el.previousElementSibling?.querySelector('.sr-title b')?.textContent))
        .toBe(fixtureCopy[locale].settings.advanced.takeoverSystemDns);
    }
    expect(await warning.locator('ul').isVisible()).toBe(false);
    await summary.press('Enter');
    const list = warning.getByRole('list');
    await list.waitFor();
    const items = list.getByRole('listitem');
    expect(await items.allTextContents()).toEqual(resolvers);
    expect(await items.locator('bdi[dir="ltr"]').count()).toBe(resolvers.length);
    expect(await list.evaluate(el => {
      const style = getComputedStyle(el);
      return [style.listStyleType, style.userSelect, style.direction];
    })).toEqual(['disc', 'text', locale === 'fa' ? 'rtl' : 'ltr']);
    if (locale === 'fa') {
      const first = (await items.nth(0).boundingBox())!;
      const second = (await items.nth(1).boundingBox())!;
      expect(first.y).toBeCloseTo(second.y);
      expect(first.x).toBeGreaterThan(second.x);
      await list.evaluate(el => { el.style.fontSize = '32px'; });
      expect((await items.nth(1).boundingBox())!.y).toBeGreaterThan((await items.nth(0).boundingBox())!.y);
      await list.evaluate(el => { el.style.fontSize = ''; });
      await page.setViewportSize({ width: 340, height: 740 });
      expect((await items.nth(1).boundingBox())!.y).toBeGreaterThan((await items.nth(0).boundingBox())!.y);
    } else if (locale === 'en-US') {
      expect((await items.nth(1).boundingBox())!.y).toBeGreaterThan((await items.nth(0).boundingBox())!.y);
    } else {
      expect((await items.nth(0).boundingBox())!.width).toBeGreaterThan((await list.boundingBox())!.width * 0.9);
    }
    expect(await list.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    if (mode === 'desktop-settings-dns') {
      await page.evaluate('window.__transactions.finishTakeover()');
      await warning.waitFor({ state: 'detached' });
    }
    await page.close();
  }));
  it.for(['route', 'dns', 'mobile-route', 'mobile-dns'])('staged %s toggle does not mutate disk and revert/reset restores visible value', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', hasTouch: mode === 'dns' });
    await openFixture(page, origin + '/__transactions?mode=' + mode);
    if (mode === 'mobile-dns') await page.locator('.mr-seg [role="tab"]').nth(1).click();
    if (mode === 'dns') {
      const { systemRules, systemRulesAlwaysFirst, defaultLast, systemRuleSummary, systemRuleNodeTitle, systemRuleNodeAction,
        systemRuleBootstrapTitle, systemRuleBootstrapAction, systemRuleLocalTitle, systemRuleLocalAction } = enUS.rules.dnsWorkspace;
      const systemRuleSummaries = [[systemRuleNodeTitle, systemRuleNodeAction], [systemRuleBootstrapTitle, systemRuleBootstrapAction],
        [systemRuleLocalTitle, systemRuleLocalAction]].map(([scope, action]) => systemRuleSummary.replace('{{scope}}', scope).replace('{{action}}', action));
      const fold = page.locator('details.dns-system-rules');
      const tip = page.locator('#tip.show');
      for (const [selector, title, description] of [
        ['.dns-system-rules', systemRules, [systemRulesAlwaysFirst, ...systemRuleSummaries]],
        ['.policy-default-policy', enUS.settings.dns.defaultUnmatched, [defaultLast]],
      ] as const) {
        const section = page.locator(selector);
        const help = section.getByRole('button', {name: enUS.common.viewDetails.replace('{{title}}', title), exact: true});
        await help.tap();
        await tip.waitFor();
        expect(await tip.innerText()).toBe([enUS.settings.dns.builtinTag, ...description].join(' · '));
        expect(await fold.getAttribute('open')).toBeNull();
        expect(await section.locator('.fld-fold-t > .pill, .dns-rule-stage-title > .pill').count()).toBe(0);
        await page.keyboard.press('Escape');
        await tip.waitFor({state: 'hidden'});
      }
      const summary = fold.locator(':scope > summary');
      expect(await summary.locator('.fld-fold-c').count()).toBe(0);
      const help = summary.getByRole('button');
      await summary.press('Enter');
      expect(await fold.getAttribute('open')).toBe('');
      expect(await fold.locator('#fakeip-filter-swt').isVisible()).toBe(true);
      expect(await fold.locator('#fold-fakeip-filter .fld-fold-c').isVisible()).toBe(true);
      await page.keyboard.press('Tab');
      expect(await help.evaluate(node => node === document.activeElement)).toBe(true);
      await page.keyboard.press('Enter');
      await tip.waitFor();
      expect(await fold.getAttribute('open')).toBe('');
      await page.keyboard.press('Escape');
      await help.click();
      await tip.waitFor();
      expect(await fold.getAttribute('open')).toBe('');
      await page.keyboard.press('Escape');
      await summary.press('Space');
      expect(await fold.getAttribute('open')).toBeNull();
    }
    const toggle = page.locator(mode.startsWith('mobile-') ? '#mr-rule-' + (mode.endsWith('dns') ? 'dns' : 'route') + '-r' : '#rule-list [role="switch"]');
    await toggle.click();
    await page.waitForFunction('window.__transactions.draftCount() === 1');
    expect(await page.evaluate('window.__transactions.disk()')).toBe(true);
    expect(await toggle.getAttribute('aria-checked')).toBe('false');
    await page.evaluate('window.__transactions.revert()');
    expect(await toggle.getAttribute('aria-checked')).toBe('true');
    await toggle.click();
    await page.waitForFunction('window.__transactions.draftCount() === 1');
    await page.evaluate('window.__transactions.reset()');
    expect(await toggle.getAttribute('aria-checked')).toBe('true');
    expect(await page.evaluate('window.__transactions.ruleCandidates')).toEqual([false, false]);
    expect(await page.evaluate('window.__transactions.writes')).toBe(0);
    await page.close();
  }));
  it.for([
    { mode: 'route', locale: 'en-US' }, { mode: 'dns', locale: 'zh-CN' },
    { mode: 'mobile-route', locale: 'en-US' }, { mode: 'mobile-dns', locale: 'fa' },
  ] as const)('actual $mode rule creation selects and sends exact placement', async ({ mode, locale }, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const mobile = mode.startsWith('mobile-');
    const lang = fixtureCopy[locale];
    const page = await browser.newPage({ locale, viewport: { width: mobile ? 390 : 980, height: 800 }, hasTouch: mobile });
    page.setDefaultTimeout(2200);
    await openFixture(page, origin + '/__transactions?mode=' + mode + '&direct=1&position=1', locale);
    if (mode === 'mobile-dns') await page.locator('.mr-seg [role="tab"]').nth(1).click();
    await page.getByRole('button', { name: mobile ? lang.rules.addNew : lang.rules.add, exact: true }).click();
    const form = page.locator(mobile ? '.m-form-panel:visible' : '.dlg:visible').filter({has: page.locator('[data-rule-placement]')});
    await form.waitFor();
    const select = form.locator('[data-rule-placement] button');
    await expect.poll(() => select.innerText()).toBe(lang.rules.placement.default);
    await select.click();
    await page.getByRole('option', { name: lang.rules.placement.before, exact: true }).click();
    const anchor = form.locator('[data-rule-placement-anchor] button');
    await anchor.click();
    expect(await page.getByRole('option', { name:/Other-plane rule/ }).count()).toBe(0);
    await page.getByRole('option', { name:/Rule under test/ }).click();
    await form.locator(mobile ? '#mrf-name' : '#rule-name').fill('Inserted test rule');
    await form.locator(mobile ? 'textarea.m-form-area' : 'textarea.cond-val-input').first().fill('inserted.example.test');
    await form.getByRole('button', {name:lang.common.save, exact:true}).click();
    await page.waitForFunction('window.__transactions.writes === 1');
    expect(await page.evaluate('window.__transactions.ruleAdd')).toMatchObject({
      body:{remarks:'Inserted test rule'}, plane:mode.endsWith('dns')?'dns':'route', position:{kind:'before', ruleId:'r'},
    });
    await form.waitFor({state:'hidden'});
    await page.close();
  }));
  it('desktop custom app keeps selections across condition tabs and saves a process alone', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', locale: 'en-US', viewport: { width: 640, height: 800 } });
    await openFixture(page, origin + '/__transactions?mode=desktop-app-add', 'en-US');
    const form = page.getByRole('dialog', { name: enUS.appAdd.title, exact: true });
    const add = form.getByRole('button', { name: enUS.appAdd.submit, exact: true });
    const processes = form.getByRole('button', { name: enUS.appAdd.matchProcess, exact: true });
    const domains = form.getByRole('button', { name: enUS.appAdd.matchDomain, exact: true });
    const ips = form.getByRole('button', { name: enUS.appAdd.matchIp, exact: true });
    const search = form.getByRole('searchbox', { name: enUS.appAdd.tagSearchPh, exact: true });
    await form.locator('#aad-name').fill('Desk app');
    const tabTops = await Promise.all([processes, domains, ips].map((tab) => tab.evaluate((el) => Math.round(el.getBoundingClientRect().top))));
    expect(new Set(tabTops).size).toBe(1);
    expect(await processes.getAttribute('aria-pressed')).toBe('true');
    expect(await form.getByText(enUS.rules.processScopeNote, { exact: true }).isVisible()).toBe(true);
    await add.click();
    await form.getByRole('alert').filter({ hasText: enUS.rules.errNoCond }).waitFor();
    expect(await page.evaluate('window.__transactions.writes')).toBe(0);

    await form.getByRole('button', { name: enUS.appAdd.procPick, exact: true }).click();
    const picker = page.getByRole('dialog', { name: enUS.procPick.title, exact: true });
    await picker.getByRole('checkbox', { name: /Desk Helper\.exe/ }).click();
    await picker.getByRole('button', { name: enUS.common.confirm, exact: true }).click();
    await picker.waitFor({ state: 'hidden' });

    await domains.click();
    expect(await search.count()).toBe(1);
    await search.fill('fixture');
    const domain = form.getByRole('button', { name: 'fixture-domain', exact: true });
    await domain.click();
    await form.getByRole('button', { name: enUS.appAdd.gotoResources, exact: true }).waitFor();
    await ips.click();
    await form.getByRole('button', { name: 'fixture-ip', exact: true }).waitFor();
    expect(await domain.count()).toBe(0);
    await domains.click();
    expect(await domain.getAttribute('aria-pressed')).toBe('true');
    await processes.click();
    expect(await search.count()).toBe(0);
    expect(await form.getByRole('textbox', { name: enUS.appAdd.procNames, exact: true }).inputValue()).toBe('Desk Helper.exe');
    await form.getByRole('button', { name: new RegExp(`^${enUS.rules.removeCondition}.*fixture-domain$`) }).click();
    expect(await form.getByRole('button', { name: enUS.appAdd.gotoResources, exact: true }).count()).toBe(0);
    await add.click();
    await form.waitFor({ state: 'hidden' });
    const id = expect.stringMatching(/^custom-/);
    expect(await page.evaluate('window.__transactions.appMutations')).toEqual([{ collection: 'customAppPresets', entityId: id, value: {
      id, name: 'Desk app', emoji: 'D', category: 'video', processNames: ['Desk Helper.exe'], geositeTags: [],
    } }]);
    expect(await page.evaluate('window.__transactions.writes')).toBe(1);
    await page.close();
  }));
  it.for(['route', 'mobile-route'])('actual %s rule form selects and saves process name casing independently', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const mobile = mode === 'mobile-route';
    const page = await browser.newPage({ reducedMotion: 'reduce', locale: 'en-US', viewport: { width: mobile ? 390 : 980, height: 800 }, hasTouch: mobile });
    await openFixture(page, origin + '/__transactions?mode=' + mode + '&direct=1&process-case=1', 'en-US');
    await page.getByRole('button', { name: mobile ? enUS.rules.addNew : enUS.rules.add, exact: true }).click();
    const form = page.locator(mobile ? '.m-form-panel:visible' : '.dlg:visible');
    const processLabel = enUS.rules.types.processName.name;
    await form.getByRole('button', { name: enUS.rules.matchType, exact: true }).click();
    await page.getByRole('option', { name: processLabel, exact: true }).click();

    const names = form.getByRole(mobile ? 'listbox' : 'group', { name: processLabel, exact: true });
    const lower = names.getByRole(mobile ? 'option' : 'button', { name: 'a', exact: true });
    const upper = names.getByRole(mobile ? 'option' : 'button', { name: 'A', exact: true });
    const state = mobile ? 'aria-selected' : 'aria-pressed';
    await lower.click();
    expect(await lower.getAttribute(state)).toBe('true');
    expect(await upper.getAttribute(state)).toBe('false');
    await upper.click();
    expect(await upper.getAttribute(state)).toBe('true');
    expect(await lower.getAttribute(state)).toBe('true');
    await form.locator(mobile ? '#mrf-name' : '#rule-name').fill('Case sensitive fixture');
    await form.getByRole('button', { name: enUS.common.save, exact: true }).click();
    await form.waitFor({ state: 'hidden' });
    expect(await page.evaluate('window.__transactions.processAdded')).toMatchObject({
      body: { type: 'processName', values: ['a', 'A'] }, plane: 'route',
    });

    const row = page.locator(mobile ? '.mr-row' : '.rule-item').filter({ hasText: 'Case sensitive fixture' });
    if (mobile) await row.getByRole('button', { name: enUS.mobileRules.more, exact: true }).click();
    await (mobile ? page : row).getByRole('button', { name: enUS.common.edit, exact: true }).click();
    await lower.click();
    expect(await lower.getAttribute(state)).toBe('false');
    expect(await upper.getAttribute(state)).toBe('true');
    await form.getByRole('button', { name: enUS.common.save, exact: true }).click();
    await form.waitFor({ state: 'hidden' });
    expect(await page.evaluate('window.__transactions.processUpdated')).toMatchObject({
      base: { values: ['a', 'A'] }, body: { values: ['A'] }, plane: 'route',
    });
    await page.close();
  }));
  it('desktop rule placement returns focus when its last target disappears', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 980, height: 800 } });
    page.setDefaultTimeout(2200);
    await openFixture(page, origin + '/__transactions?mode=route&direct=1&position=1', 'en-US');
    await page.getByRole('button', { name: enUS.rules.add, exact: true }).click();
    const form = page.locator('.dlg:visible').filter({ has: page.locator('[data-rule-placement]') });
    const mode = form.locator('[data-rule-placement] button');
    await mode.click();
    await page.getByRole('option', { name: enUS.rules.placement.before, exact: true }).click();
    const target = form.locator('[data-rule-placement-anchor] button');
    const draft = form.locator('#rule-name');
    await draft.fill('Pending draft');
    await target.click();
    await page.getByRole('option', { name: /Rule under test/ }).waitFor();
    await page.evaluate('window.__transactions.dropAnchor()');
    await page.getByRole('listbox').waitFor({ state: 'hidden' });
    await mode.and(page.locator(':focus')).waitFor();
    expect(await target.isDisabled()).toBe(true);
    expect(await target.getAttribute('aria-expanded')).toBe('false');
    expect(await draft.inputValue()).toBe('Pending draft');
    expect(await page.evaluate('window.__transactions.writes')).toBe(0);
    await page.close();
  }));
  it.for(['route', 'dns', 'mobile-route', 'mobile-dns'])('direct %s failure preserves newer same-ID and other-rule mirror updates', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=' + mode + '&direct=1');
    if (mode === 'mobile-dns') await page.locator('.mr-seg [role="tab"]').nth(1).click();
    const toggle = page.locator(mode.startsWith('mobile-') ? '#mr-rule-' + (mode.endsWith('dns') ? 'dns' : 'route') + '-r' : '#rule-list [role="switch"]');
    await toggle.click();
    await page.waitForFunction('typeof window.__transactions.rejectToggle === "function"');
    await page.evaluate('window.__transactions.newerMirror(); window.__transactions.rejectToggle(new Error("synthetic toggle failure"))');
    await page.waitForFunction('window.__transactions.mirror()[0].remarks === "Newer authoritative value"');
    // Let the rejected production handler settle before asserting it did not restore its old array.
    await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 0)));
    expect(await page.evaluate('window.__transactions.mirror().map(r => [r.id, r.remarks])')).toEqual([
      ['r', 'Newer authoritative value'], ['other', 'Concurrent added rule'],
    ]);
    expect(await page.evaluate('window.__transactions.disk()')).toBe(false);
    if (mode.startsWith('mobile-')) {
      const rows = page.locator('.mr-list > .mr-row');
      await rows.last().waitFor();
      const spacing = await rows.evaluateAll(items => items.map(row => {
        const { paddingBlockStart, paddingBlockEnd } = getComputedStyle(row);
        return [paddingBlockStart, paddingBlockEnd];
      }));
      expect(spacing).toEqual([['9px', '7px'], ['7px', '9px']]);
      const more = rows.first().getByRole('button', { name: enUS.mobileRules.more, exact: true });
      const hit = (await more.boundingBox())!;
      expect(Math.min(hit.width, hit.height)).toBeGreaterThanOrEqual(44);
    }
    await page.close();
  }));
  it.for(['res-url', 'res-catalog', 'network-profile'])('late %s completion closes only its captured instance beneath a new VPN dialog', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=' + mode + (mode === 'network-profile' ? '&mac-wifi' : ''));
    if (mode === 'res-url') await page.locator('#res-url').fill('https://example.invalid/fixture.srs');
    else if (mode === 'res-catalog') {
      await page.locator('.cat-tabs [role="tab"]').nth(1).click();
      await page.locator('.cat-item [role="checkbox"]').click();
    } else {
      const dialog = page.getByRole('dialog', { name: 'Edit Network Profile' });
      const permission = dialog.getByRole('button', { name: 'Recognize Current Wi-Fi' });
      await permission.waitFor();
      await dialog.getByRole('status').getByText(enUS.rules.networkProfile.wifiReadFailed, { exact: true }).waitFor();
      expect(await page.evaluate('window.__transactions.wifiChoiceReads')).toBe(1);
      expect(await dialog.getByRole('group', { name: 'Connected Wi-Fi' }).count()).toBe(0);
      await dialog.locator('.le-foot button').first().click();
      const wifi = dialog.getByRole('textbox', { name: 'Wi-Fi Names' });
      await wifi.focus();
      expect(await wifi.evaluate(input => {
        const style = getComputedStyle(input);
        const scrollport = input.closest('.dlg-body')!.getBoundingClientRect();
        const field = input.getBoundingClientRect();
        const reach = Math.max(0, parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset));
        return document.activeElement === input && style.outlineStyle !== 'none' &&
          field.left - reach >= scrollport.left && field.right + reach <= scrollport.right;
      })).toBe(true);
      await wifi.fill('  Office Wi-Fi  ');
      await wifi.press('Enter');
      await dialog.getByRole('button', { name: 'Retry', exact: true }).click();
      const connected = dialog.getByRole('group', { name: 'Connected Wi-Fi' });
      const saved = dialog.getByRole('button', { name: 'Saved Wi-Fi', exact: true });
      await connected.waitFor();
      expect(await connected.locator('bdi').allTextContents()).toEqual(['“  Office Wi-Fi  ”', '“ Café ”']);
      const alreadyAdded = connected.getByRole('button', { name: /Office Wi-Fi.*Already added/ });
      expect(await alreadyAdded.getAttribute('aria-disabled')).toBe('true');
      await connected.getByRole('button', { name: /Café/ }).click();
      const selected = connected.getByRole('button', { name: /Café.*Already added/ });
      expect(await selected.getAttribute('aria-disabled')).toBe('true');
      await selected.press('Enter');
      await saved.click();
      const listbox = dialog.getByRole('listbox');
      expect(await listbox.getByRole('option').count()).toBe(1);
      await listbox.getByRole('option', { name: '“café”', exact: true }).click();
      await wifi.nth(2).waitFor();
      expect(await wifi.count()).toBe(3);
      expect(await saved.count()).toBe(0);
      expect(await page.evaluate('window.__transactions.wifiPermissionCalls')).toEqual([true]);
      await permission.click();
      await dialog.getByText(enUS.rules.networkProfile.macWifiPermissionDenied, { exact: true }).waitFor();
      expect(await page.evaluate('window.__transactions.wifiPermissionCalls')).toEqual([true, false]);
    }
    await page.locator('dialog[open] .dlg-foot .flow').click();
    await page.waitForFunction('typeof window.__transactions.release === "function"');
    if (mode === 'network-profile') {
      expect(await page.evaluate('window.__transactions.profilePatch')).toEqual([
        { id: 'np', name: '  Original profile  ', enabled: true, match: { ssids: ['  Office Wi-Fi  ', ' Café ', 'café'] } },
      ]);
    }
    // Escape while saving must retain the original form; then another auth challenge arrives.
    await page.keyboard.press('Escape');
    expect(await page.evaluate('window.__transactions.stack().some(d => d.instanceId === window.__transactions.a)')).toBe(true);
    await page.evaluate('window.__transactions.b = window.__transactions.openVpn("b")');
    await page.locator('dialog[open]').last().locator('input').first().fill('Retained VPN draft');
    await page.evaluate('window.__transactions.release()');
    await page.waitForFunction('window.__transactions.stack().length === 1');
    expect(await page.evaluate('window.__transactions.stack()[0].instanceId')).toBe(await page.evaluate('window.__transactions.b'));
    expect(await page.locator('dialog[open] input').first().inputValue()).toBe('Retained VPN draft');
    await page.close();
  }));
  it.for(['res-url', 'network-profile'])('captured %s discard removes its own confirm and form without touching a newer VPN', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await openFixture(page, origin + '/__transactions?mode=' + mode);
    if (mode === 'res-url') await page.locator('#res-url').fill('https://example.invalid/fixture.srs');
    else await page.locator('dialog input').first().fill('Discarded profile draft');
    await page.locator('dialog[open] .dlg-x').click();
    await page.waitForFunction('window.__transactions.stack().length === 2');
    await page.evaluate('window.__transactions.captureConfirm(); window.__transactions.b = window.__transactions.openVpn("b"); window.__transactions.confirm()');
    await page.waitForFunction('window.__transactions.stack().length === 1');
    expect(await page.evaluate('window.__transactions.stack()[0].instanceId')).toBe(await page.evaluate('window.__transactions.b'));
    await page.close();
  }));

});

// Presentation fixtures use real consumers and real CSS; only backend receipts are synthetic.
const feedbackEntry = `
import React, { useLayoutEffect } from 'react';
import { createRoot } from 'react-dom/client';
import { mockIPC } from '@tauri-apps/api/mocks';
import { startPrivacyModeSync } from '/src/lib/privacy-mode-sync';
import { IPC_CHANNELS } from '/src/domain/ipc-channels';
import { DEMO_CONFIG } from '/harness-fixture';
import i18n, { i18nReady } from '/src/i18n';
const q = new URLSearchParams(location.search);
const mobile = q.get('mode') === 'mobile';
if (mobile && q.get('mobile-os') === 'android') document.documentElement.dataset.mobileOs = 'android';
const helperBridge = q.has('helper-bridge');
const recovery = q.get('recovery');
const ruleRepair = q.get('rule-repair');
const networkMode = q.get('network-mode');
if (recovery === 'seed') window.__POLARIS_TRAY_SCREEN__ = 'helper-recovery';
if (mobile) {
  await import('/src/styles/tokens.resolved.css');
  await import('/src/mobile/theme.css');
  await import('/src/mobile/mobile.css');
  await import('/src/mobile/forms/forms.css');
  await import('/src/mobile/settings/settings.css');
  await import('/src/mobile/redesign.css');
} else await import('/src/styles/index.css');
if (helperBridge) (await import('/src/lib/tooltip-engine')).initTooltips();
await i18nReady;
// Do not call changeLanguage without loading its bundle: production initialization
// has already selected the explicit navigator locale in this isolated context.
document.documentElement.dataset.theme = q.get('theme') || 'light';
document.documentElement.lang = i18n.language;
document.documentElement.dir = i18n.dir();
document.documentElement.dataset.os = helperBridge && q.has('os') ? q.get('os') : 'mac';
if (q.get('scale') === '2') document.documentElement.style.setProperty('--font-scale', '2');
const state = window.__feedback = { installs: 0, checks: 0, navigation: [], release: null, submitted: 0, closed: 0,
  configReads: 0, privacyReads: 0, privacyApplied: false, cleanExitReads: 0, pendingAcks: 0, trayReads: 0, unexpected: [] };
const config = structuredClone(DEMO_CONFIG);
const status = { supported: true, installed: false, ready: false, needsRepair: false, upgradeable: false, backgroundDisabled: false, loaded: null, pathMismatch: false, installedSingboxPath: null };
if (ruleRepair || networkMode) {
  config.language = 'en-US';
  if (networkMode) config.proxyModeType = networkMode;
  let running = !!networkMode;
  let networkOffline = running;
  let builtinRuleTags = networkMode || ['background', 'connect'].includes(ruleRepair) ? [] : ['geosite-cn'];
  let configHydrated = ruleRepair !== 'hydrate';
  const { emit } = await import('@tauri-apps/api/event');
  state.networkAvailability = (available) => {
    networkOffline = !available;
    return emit(IPC_CHANNELS.EVENT_NETWORK_AVAILABILITY_CHANGED, available);
  };
  state.switchNetwork = () => emit(IPC_CHANNELS.EVENT_PROXY_LIFECYCLE, { phase: 'ready', kind: 'reload', terminal: true, mainGeneration: 1 });
  state.changeLanguage = language => {
    config.language = language;
    return emit(IPC_CHANNELS.EVENT_CONFIG_CHANGED);
  };
  state.ruleStatusChanged = () => {
    builtinRuleTags = ['geosite-cn'];
    return emit(IPC_CHANNELS.EVENT_PROXY_LIFECYCLE, { phase: 'ready', kind: 'reload', terminal: true, mainGeneration: 1 });
  };
  mockIPC(async (command, payload) => {
    switch (command) {
      case 'config_get':
        if (!configHydrated) return new Promise(resolve => {
          state.releaseConfig = () => {
            configHydrated = true;
            resolve({ success: true, data: structuredClone(config) });
          };
        });
        return { success: true, data: structuredClone(config) };
      case 'proxy_get_status': return { success: true, data: {
        running, builtinRuleTags, actualServerId: running ? config.selectedServerId : null,
        ...(running && networkOffline && { networkOffline: true }),
      } };
      case 'proxy_stop':
        running = false;
        return { success: true };
      case 'system_proxy_get_status': return { success: true, data: { pointsToUs: true } };
      case IPC_CHANNELS.IP_INFO_GET: return { success: true, data: networkMode ? {
        revision: 1, direct: null, proxy: null, updatedAt: 0, proxyReachability: 'unreachable', dohBlocked: 'fallback',
      } : null };
      case 'proxy_start':
        builtinRuleTags = ['geosite-cn'];
        return { success: false, code: 'BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED', error: '合成的后端诊断' };
      case 'rule_resources_reset_builtin':
        state.repairPayload = payload;
        return new Promise(resolve => {
          state.rejectRepair = () => resolve({ success: false, code: 'RESOURCE_LIFECYCLE_BUSY', error: '合成的后端诊断' });
        });
      case 'config_get_privacy_mode':
      case 'app_take_clean_exit_flag':
      case 'plugin:notification|is_permission_granted': return { success: true, data: false };
      case 'helper_get_status': return { success: true, data: status };
      case 'subscription_create_list':
      case 'taildrop_tasks': return { success: true, data: [] };
      default: return { success: true, data: null };
    }
  }, { shouldMockEvents: true });
}
if (helperBridge) {
  // Only the native transport is synthetic: real React hooks, SettingsPage/useConfig,
  // helperApi, ipc-client's single unwrap and the actual confirmation dialog stay mounted.
  // This fixture neither installs nor talks to any native helper.
  const protocol = { lin: 10, win: 8 }[document.documentElement.dataset.os] ?? 7;
  const repair = { ...status, installed: true, needsRepair: true, version: protocol, expectedProtocolVersion: protocol,
    helperBuildId: 'fixture-helper-earlier', expectedBuildId: 'fixture-current-app',
    installedSingboxPath: '/Users/synthetic-fixture/private/core', diagnostic: 'synthetic raw status detail', selectedCore: { id: 'a'.repeat(64), version: 'fixture-core',
      providerFingerprint: 'b'.repeat(64), state: q.has('core-unavailable') ? 'unavailable' : 'invalid' } };
  const legacy = { ...repair, upgradeable: true, version: protocol - 1, selectedCore: { ...repair.selectedCore, state: 'absent' } };
  let observedStatus = repair;
  let pendingScreen = recovery === 'seed' || recovery === 'pending' ? 'helper-recovery' : null;
  state.revealTargets = [];
  state.installModes = [];
  state.forcedChecks = 0;
  mockIPC(async (command, payload) => {
    switch (command) {
      case 'plugin:notification|is_permission_granted': return false; // explicit synthetic denied permission, never request or notify
      case 'config_get': state.configReads++; return { success: true, data: config };
      case 'config_get_privacy_mode': state.privacyReads++; return { success: true, data: q.has('privacy-locked') };
      case 'app_take_clean_exit_flag': state.cleanExitReads++; return { success: true, data: false };
      case 'config_set_staged_pending':
        if (payload?.pending !== false || !Array.isArray(payload?.nodeIds) || payload.nodeIds.length !== 0) throw new Error('Unexpected nonempty staged fixture mutation');
        state.pendingAcks++; return { success: true };
      case 'app_startup_config_flags': return { success: true, data: { hardwareAcceleration: true, windowEffects: true, rememberWindowSize: true } };
      case 'tray_take_pending_screen': {
        state.trayReads++;
        const screen = pendingScreen; pendingScreen = null;
        if (recovery === 'late-pending' && state.trayReads === 1) return new Promise(resolve => {
          state.releasePending = () => resolve({ success: true, data: 'helper-recovery' });
        });
        return { success: true, data: screen };
      }
      case 'tray_show_main': {
        if (payload?.screen !== 'helper-recovery') throw new Error('Unexpected native reveal target');
        state.revealTargets.push(payload.screen); pendingScreen = payload.screen;
        // Real event API + raw IPC mock; this is not an actual separate native webview.
        const { emit } = await import('@tauri-apps/api/event');
        await emit('event:trayOpenScreen', payload.screen);
        return { success: true };
      }
      case 'core_get_version_info':
        state.coreVersionReads = (state.coreVersionReads || 0) + 1;
        return { success: true, data: { packagedVersion: 'fixture-packaged', bundledVersion: 'fixture-bundled', patchSet: 'c'.repeat(40) } };
      case 'version_get_info': return { success: true, data: { appVersion: 'fixture-app', coreVersion: 'fixture-packaged', coreBaseline: 'fixture-bundled' } };
      case 'update_get_progress': return { success: true, data: null };
      case 'helper_get_status':
        state.checks++;
        if (payload?.force === true) state.forcedChecks++;
        if (q.has('helper-status-race') && !state.releaseOlderReady && payload?.force !== true) {
          return new Promise(resolve => { state.releaseOlderReady = () => resolve({ success: true, data: {
            ...repair, needsRepair: false, ready: true, selectedCore: { ...repair.selectedCore, state: 'present' },
          } }); });
        }
        if (state.holdNextStatus && payload?.force !== true) {
          state.holdNextStatus = false;
          return new Promise(resolve => { state.releaseOldStatus = () => resolve({ success: true, data: repair }); });
        }
        return { success: true, data: observedStatus };
      case 'helper_install':
        state.installs++;
        state.installModes.push(payload?.mode ?? 'ordinary');
        return new Promise(resolve => {
          state.release = (errorCode = 'upgradeDeferred') => {
            if (errorCode === 'upgradeDeferred') observedStatus = legacy;
            if (errorCode === null) observedStatus = { ...repair, ready: true, needsRepair: false, helperBuildId: 'fixture-current-app', selectedCore: { ...repair.selectedCore, state: 'present' } };
            resolve({ success: true, data: { success: errorCode === null, errorCode, diagnostic: 'synthetic bounded helper rejection', status: observedStatus } });
          };
        });
      default: state.unexpected.push(command); throw new Error('Unexpected helper transport fixture command: ' + command);
    }
  }, { shouldMockEvents: true });
}
// Install the raw transport before importing production modules with startup effects.
// This is the same fail-closed privacy synchronizer that App mounts, not a forced unlock.
const [{ default: SettingsHelper }, { default: SettingsPage }, { DialogHost }, { useDialogStore }, { useAppStore }, { FormSheet }, { SettingsRow, SettingsGroup }, { WriteErrorsContext }, { Toaster }, { MobileToaster }, { MobileShell }, { helperApi, configApi }, { toast }, { useNavStore }] = await Promise.all([
  import('/src/components/screens/settings/SettingsHelper'),
  import('/src/components/screens/settings/SettingsPage'),
  import('/src/components/dialogs/DialogHost'),
  import('/src/components/dialogs/dialog-store'),
  import('/src/store/app-store'),
  import('/src/mobile/forms/FormSheet'),
  import('/src/mobile/settings/SettingsChrome'),
  import('/src/mobile/settings/write-feedback'),
  import('/src/components/layout/Toaster'),
  import('/src/mobile/MobileToaster'),
  import('/src/mobile/MobileShell'),
  import('/src/ipc/api-client'),
  import('/src/lib/error-handler'),
  import('/src/store/nav-store'),
]);
if (helperBridge) {
  useAppStore.setState({ config });
  if (!recovery) useNavStore.getState().enterSettings('helper');
  const { revealHelperRecovery } = await import('/src/domain/helper-recovery');
  const { handleProxyErrorEvent } = await import('/src/domain/proxy-error-routing');
  state.revealRecovery = revealHelperRecovery;
  state.errorEvent = code => handleProxyErrorEvent({ errorCode: code }, { t: key => i18n.t(key), refreshProxyStatus: async () => {} });
  state.scope = () => ({ scope: useNavStore.getState().scope, settings: useNavStore.getState().settingsScreen });
  state.setPrivacy = locked => useAppStore.getState().setPrivacyMode(locked);
  state.enterPrivacy = async () => {
    const { emit } = await import('@tauri-apps/api/event');
    await emit(IPC_CHANNELS.EVENT_ENTER_PRIVACY_MODE);
  };
  state.leave = () => useNavStore.getState().navigate('logs');
  state.returnToHelper = () => useNavStore.getState().enterSettings('helper');
  state.openCoreInfo = () => useNavStore.getState().enterSettings('update');
  state.captureConfirm = () => { const entry = useDialogStore.getState().stack.at(-1); if (entry?.kind !== 'confirm') throw new Error('Missing actual confirmation'); state.savedConfirm = entry.payload.onConfirm; };
} else {
  helperApi.getStatus = async () => { state.checks++; return status; };
  helperApi.onUpgradeable = () => () => {};
  helperApi.install = () => { state.installs++; return new Promise(resolve => { state.release = () => resolve({ success: false, errorCode: 'installerFailed', status }); }); };
  useNavStore.setState({ navigate: screen => { state.navigation.push(screen); } });
}
function HelperBridgeRoute() {
  React.useEffect(() => startPrivacyModeSync(configApi, locked => {
    useAppStore.getState().setPrivacyMode(locked);
    if (state.privacyReads > 0) state.privacyApplied = true;
  }), []);
  const scope = useNavStore(s => s.scope);
  // Same settings parent is genuinely unmounted when navigation changes scope.
  // The logs body itself is irrelevant and deliberately not fabricated as real log output.
  return <>{scope === 'settings' ? <SettingsPage /> : <div data-fixture-logs>synthetic logs destination</div>}<DialogHost /><Toaster /></>;
}
const synthetic = i18n.language === 'fa' ? 'این پیام آزمایشی فقط برای بررسی نمایش است و هیچ دادهٔ کاربری ندارد. ' : i18n.language === 'en-US' ? 'Synthetic layout detail with no user data or credentials. ' : '这是仅用于界面排版的合成错误说明，不含网址、凭据或用户数据。';
const long = i18n.t('feedback.followupIncomplete') + ' ' + synthetic.repeat(16);
state.connectionTitle = i18n.t('feedback.connectionFailed');
state.connectionError = () => toast.error(i18n.t('feedback.connectionFailed'), long, { sticky: true, dismiss: { label: '关闭提示' }, actions: [{ label: synthetic.repeat(2), onClick: () => state.submitted++ }] });
function FeedbackReady() {
  useLayoutEffect(() => {
    state.bootstrap = { language: i18n.language, resolvedLanguage: i18n.resolvedLanguage, direction: document.documentElement.dir, resourceLoaded: i18n.hasResourceBundle(i18n.language, 'translation'), sample: i18n.t('feedback.subscriptionSaved') };
    state.ready = true;
    return () => { state.ready = false; };
  }, []);
  return null;
}
const ProductionApp = ruleRepair || networkMode
  ? mobile ? (await import('/src/mobile/MobileApp')).MobileApp : (await import('/src/App')).default
  : null;
createRoot(document.getElementById('root')).render(<><FeedbackReady />{ProductionApp ? <ProductionApp /> : helperBridge ? <HelperBridgeRoute /> : mobile ?
  <MobileShell active="settings" onSelect={() => {}} toastHost={<MobileToaster />}><FormSheet title="订阅编辑" closeLabel="关闭表单" cancelLabel="取消" submitLabel="保存" onRequestClose={() => state.closed++} onSubmit={() => state.submitted++}
    notice={{ tone: 'err', title: i18n.t('feedback.subscriptionSaved'), text: long }}>
    <WriteErrorsContext.Provider value={{fixture:"保存失败"}}><SettingsGroup><SettingsRow id="fixture" label="设置校验" problem="参数无效" /></SettingsGroup></WriteErrorsContext.Provider>
    <div className="m-form-row"><label className="m-form-label" htmlFor="fixture-url">订阅地址</label><input className="m-form-input mono" id="fixture-url" defaultValue="https://example.invalid/synthetic" /></div>
    <p>{'只读合成表单内容。'.repeat(80)}</p>
  </FormSheet></MobileShell> : <div className="main-scroll" style={{ height: '100vh' }}><SettingsHelper /><Toaster /></div>}</>);
`;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('feedback presentation with production consumers and CSS', () => {
  let server: ViteDevServer;
  let browser: Browser;
  let origin: string;
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'feedback-presentation-fixture',
      resolveId(id) { if (id === '/feedback-presentation-fixture.tsx') return id; },
      load(id) { if (id === '/feedback-presentation-fixture.tsx') return feedbackEntry; },
      configureServer(vite) { vite.middlewares.use('/__feedback', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__feedback', '<html><div id="root"></div><script type="module" src="/feedback-presentation-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address === 'string') throw new Error('No fixture listener');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await chromium.launch({ chromiumSandbox: true, headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterEach(async ({ task }) => {
    const failed = task.result?.state === 'fail';
    const owner = fixtureCases.get(task.id);
    if (!owner) { enforceFixtureCleanup(['fixture-case-owner-missing'], failed, task.meta); return; }
    const cleanup = await closeFixturePages(browser, failed, task.name, owner);
    enforceFixtureCleanup(cleanup, failed, task.meta);
  });
  afterAll(async () => { await browser?.close(); await server?.close(); });

  async function evidence(page: import('@playwright/test').Page, scenario: string, selector: string) {
    const output = path.join(fixtureOutputRoot, 'feedback');
    mkdirSync(output, { recursive: true });
    const stability = await page.locator(selector).evaluate(async el => {
      await document.fonts.ready;
      const related = [el, ...Array.from(el.querySelectorAll('*'))];
      for (let ancestor = el.parentElement; ancestor; ancestor = ancestor.parentElement) related.push(ancestor);
      const animations = [...new Set(related.flatMap(node => node.getAnimations()))]
        .filter(animation => Number.isFinite(animation.effect?.getComputedTiming().iterations));
      await Promise.all(animations.map(animation => animation.finished));
      const sample = () => { const rect = el.getBoundingClientRect(); return [rect.x, rect.y, rect.width, rect.height]; };
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
      const before = sample();
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
      const after = sample();
      return { stable: before.every((value, index) => Math.abs(value - after[index]!) < 0.5), opacity: getComputedStyle(el).opacity };
    });
    expect(stability.stable).toBe(true);
    expect(stability.opacity).toBe('1');
    const facts = await page.locator(selector).evaluate(el => {
      const style = getComputedStyle(el), rect = el.getBoundingClientRect();
      const typography = Array.from(el.querySelectorAll('strong,p,.toast-msg,.toast-desc')).map(node => { const value = getComputedStyle(node); return { tag: node.tagName, fontSize: value.fontSize, fontWeight: value.fontWeight, lineHeight: value.lineHeight, color: value.color }; });
      return { fontSize: style.fontSize, fontWeight: style.fontWeight, lineHeight: style.lineHeight,
        color: style.color, background: style.backgroundColor, width: rect.width, height: rect.height,
        scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, typography };
    });
    await page.screenshot({ path: path.join(output, scenario + '.png'), fullPage: true });
    writeFileSync(path.join(output, scenario + '.json'), JSON.stringify({ schema: 'polaris-feedback-visual-fixture-v1',
      sourceSha: process.env.GITHUB_SHA ?? 'local-unverified', scenario, viewport: page.viewportSize(),
      browserVersion: browser.version(),
      presentation: await page.evaluate(() => ({ locale: document.documentElement.lang, direction: document.documentElement.dir, theme: document.documentElement.dataset.theme, rootFontSize: getComputedStyle(document.documentElement).fontSize })),
      fixtureOnly: true, stability, facts, visualVerdict: 'pending-human-review' }, null, 2));
  }

  it.for(['desktop', 'mobile'])('keeps the %s startup rule repair in the app language as configuration hydrates', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?rule-repair=hydrate&mode=' + mode);
    const dialog = page.getByRole('dialog');
    await dialog.getByText(zhCN.resources.repairBuiltinTitle, { exact: true }).waitFor();
    await page.waitForFunction('window.__feedback.releaseConfig !== undefined');
    await page.evaluate('window.__feedback.releaseConfig()');
    await page.locator('html[lang="en-US"]').waitFor({ state: 'attached' });
    expect(await dialog.getByRole('button', { name: enUS.common.cancel, exact: true }).isVisible()).toBe(true);
    expect(await dialog.getByText(enUS.resources.repairBuiltinTitle, { exact: true }).isVisible()).toBe(true);
    expect(await dialog.textContent()).toContain(enUS.resources.repairBuiltinMessage);
    expect(await dialog.getByRole('button', { name: enUS.resources.resetBuiltin, exact: true }).isVisible()).toBe(true);

    await dialog.getByRole('button', { name: enUS.resources.resetBuiltin, exact: true }).click();
    await page.waitForFunction('window.__feedback.rejectRepair !== undefined');
    expect(await page.evaluate('window.__feedback.repairPayload')).toEqual({ tag: 'all', tags: ['geosite-cn'] });
    for (const choice of ['auto', 'zh-CN']) {
      await page.evaluate(language => (window as any).__feedback.changeLanguage(language), choice);
      await page.waitForFunction(language => localStorage.getItem('polaris.language') === language, choice);
      await dialog.getByText(zhCN.resources.repairBuiltinTitle, { exact: true }).waitFor();
      expect(await dialog.textContent()).toContain(zhCN.resources.repairBuiltinMessage);
      expect(await dialog.getByRole('button', { name: zhCN.resources.resetBuiltin, exact: true }).isVisible()).toBe(true);
    }
    await page.evaluate('window.__feedback.rejectRepair()');
    await page.getByText(zhCN.resources.repairBuiltinBusy, { exact: true }).waitFor();
    expect(await dialog.getByText(zhCN.resources.repairBuiltinTitle, { exact: true }).isVisible()).toBe(true);
    await page.close();
  }));

  it.for(['startup', 'background', 'connect'])('shows %s rule repair in explicit English on a Chinese system', async (source, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await page.addInitScript(() => {
      (window as any).__POLARIS_SYSTEM_LANGUAGES__ = ['zh-Hans-CN'];
      localStorage.setItem('polaris.language', 'en-US');
    });
    await openFixture(page, origin + '/__feedback?rule-repair=' + source + '&lang=en-US');
    if (source === 'background') await page.evaluate('window.__feedback.ruleStatusChanged()');
    if (source === 'connect') await page.getByRole('button', { name: enUS.home.disconnectedClickToConnect }).click();
    const dialog = page.getByRole('dialog', { name: enUS.resources.repairBuiltinTitle });
    await dialog.waitFor();
    expect(await dialog.textContent()).toContain(enUS.resources.repairBuiltinMessage);
    expect(await dialog.getByRole('button', { name: enUS.resources.resetBuiltin, exact: true }).isVisible()).toBe(true);
    await dialog.getByRole('button', { name: enUS.common.cancel, exact: true }).click();
    await dialog.waitFor({ state: 'detached' });
    expect(await page.evaluate('window.__feedback.repairPayload')).toBeUndefined();
    await page.close();
  }));

  it.for(['systemProxy', 'manual', 'tun'])('announces desktop network transitions once in %s mode', async (mode, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'en-US' });
    await page.route(new RegExp('^https?://(?!127\\.0\\.0\\.1:' + new URL(origin).port + '/)'), route => route.abort());
    await openFixture(page, origin + '/__feedback?lang=en-US&network-mode=' + mode);
    const status = page.locator('.statusbar');
    const home = page.locator('#s-home');
    const waiting = enUS.home.statusWaitingForNetwork;
    const lost = page.getByText(enUS.home.networkDisconnected, { exact: true });
    const restored = page.getByText(enUS.home.networkRestored, { exact: true });
    await home.getByText(waiting, { exact: true }).waitFor();
    await status.getByText(waiting, { exact: true }).waitFor();
    expect(await lost.count()).toBe(0);
    expect(await restored.count()).toBe(0);
    expect(await home.getByText(enUS.home.proxyExitUnavailable, { exact: true }).count()).toBe(0);
    expect(await home.getByText(enUS.home.dohBlocked, { exact: true }).count()).toBe(0);

    await page.evaluate('window.__feedback.networkAvailability(true)');
    await restored.waitFor();
    await home.getByText(enUS.home.proxyExitUnavailable, { exact: true }).waitFor();
    await home.getByText(enUS.home.dohBlocked, { exact: true }).waitFor();
    await page.evaluate('window.__feedback.switchNetwork()');
    expect(await restored.count()).toBe(1);
    expect(await lost.count()).toBe(0);

    await page.evaluate('window.__feedback.networkAvailability(false)');
    await lost.waitFor();
    await status.getByText(waiting, { exact: true }).waitFor();
    expect(await lost.count()).toBe(1);
    expect(await home.getByText(enUS.home.proxyExitUnavailable, { exact: true }).count()).toBe(0);
    expect(await home.getByText(enUS.home.dohBlocked, { exact: true }).count()).toBe(0);
    await home.getByRole('button', { name: enUS.home.connectedClickToDisconnect }).click();
    await status.getByText(enUS.home.statusDisconnected, { exact: true }).waitFor();
    await page.close();
  }));

  // Incident regression: a typed deferral must replace the original repair action,
  // not leave the user repeating ordinary installs while recovery is elsewhere above it.
  it.for(['cancel', 'escape', 'close', 'scrim'])('Helper recovery %s dismisses the explanation without navigation or install', async (dismiss, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&recovery=event');
    await page.evaluate('window.__feedback.revealRecovery()');
    const dialog = page.getByRole('dialog', { name: zhCN.helper.connectionRecoveryTitle });
    await dialog.waitFor({ state: 'visible' });
    await page.evaluate('window.__feedback.revealRecovery()');
    expect(await page.getByRole('dialog').count()).toBe(1);
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    if (dismiss === 'escape') await page.keyboard.press('Escape');
    else if (dismiss === 'scrim') await page.mouse.click(1, 1);
    else await dialog.getByRole('button', { name: dismiss === 'cancel' ? zhCN.common.cancel : zhCN.common.close, exact: true }).click();
    await dialog.waitFor({ state: 'detached' });
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.close();
  }));

  it.for(['seed', 'pending'])('Helper recovery cold %s opens translated explanation before any settings navigation', async (delivery, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&recovery=' + delivery);
    const dialog = page.getByRole('dialog', { name: zhCN.helper.connectionRecoveryTitle });
    await dialog.waitFor({ state: 'visible' });
    expect(await dialog.textContent()).toContain(zhCN.helper.connectionRecoveryMessage);
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    await dialog.getByRole('button', { name: zhCN.helper.connectionRecoverySettings, exact: true }).click();
    await page.locator('[data-s="needs-repair"]').waitFor();
    expect(await page.evaluate('window.__feedback.scope()')).toEqual({ scope: 'settings', settings: 'helper' });
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.close();
  }));

  it('Helper recovery event then cancel ignores an older pending drain reply', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&recovery=late-pending');
    await page.evaluate('window.__feedback.revealRecovery()');
    const dialog = page.getByRole('dialog', { name: zhCN.helper.connectionRecoveryTitle });
    await dialog.getByRole('button', { name: zhCN.common.cancel, exact: true }).click();
    await page.evaluate(async () => { (window as any).__feedback.releasePending(); await new Promise(resolve => requestAnimationFrame(() => resolve(null))); });
    await dialog.waitFor({ state: 'detached' });
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.close();
  }));

  it.for(['HELPER_CORE_MISMATCH', 'HELPER_CORE_ABSENT', 'HELPER_CORE_INVALID'])('Helper recovery generic %s event shares the main prompt owner with await delivery', async (code, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&recovery=event');
    await page.evaluate(code => (window as any).__feedback.errorEvent(code), code);
    const dialog = page.getByRole('dialog', { name: zhCN.helper.connectionRecoveryTitle });
    await dialog.waitFor({ state: 'visible' });
    await page.evaluate('window.__feedback.revealRecovery()');
    expect(await page.getByRole('dialog').count()).toBe(1);
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.close();
  }));

  it('Helper recovery privacy hides the prompt and only unlock makes the choice available', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&recovery=seed&privacy-locked');
    const dialog = page.locator('dialog');
    await dialog.waitFor({ state: 'attached' });
    expect(await dialog.isVisible()).toBe(false);
    expect(await dialog.getAttribute('aria-hidden')).toBe('true');
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    // Synthetic external unlock, through the same actual setter used by privacy hydration.
    await page.evaluate('window.__feedback.setPrivacy(false)');
    await dialog.waitFor({ state: 'visible' });
    await dialog.getByRole('button', { name: zhCN.common.cancel, exact: true }).click();
    expect(await page.evaluate('window.__feedback.scope().scope')).toBe('main');
    await page.close();
  }));

  it('Helper raw IPC deferral reaches real SettingsPage and offers stop-and-upgrade for a known older Helper', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 640, height: 480 } });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    const repair = page.locator('[data-s="needs-repair"]');
    await repair.getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('window.__feedback.installs === 1 && typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release()');
    await page.locator('[data-testid="helper-install-failure"]').waitFor();
    // The parent and typed envelope must both be real before asserting the main operation.
    const checks = page.locator('[data-testid="helper-checks"]');
    expect(await checks.locator('dt').evaluateAll(rows => Object.fromEntries(rows.map(row => [row.textContent, row.nextElementSibling?.textContent])))).toEqual({
      [zhCN.helper.checkInstallation]: zhCN.helper.checkYes,
      [zhCN.helper.checkReady]: zhCN.helper.checkNo,
      [zhCN.helper.checkLoaded]: zhCN.helper.checkUnknown,
      [zhCN.helper.selectedCoreState]: zhCN.helper.coreState.absent,
    });
    expect(await checks.textContent()).toContain(zhCN.helper.checkScope);
    expect(await page.locator('[data-sec="helper"]').innerText()).not.toContain('fixture-core');
    const diagnostics = page.locator('[data-testid="helper-diagnostics"]');
    expect(await diagnostics.getAttribute('open')).toBeNull();
    expect(await diagnostics.locator('[data-testid="helper-checks"]').count()).toBe(1);
    expect(await checks.isVisible()).toBe(false);
    expect(await page.locator('[data-sec="helper"]').innerText()).not.toContain(zhCN.helper.checkScope);
    expect(await page.locator('[data-testid="helper-install-failure"]').isVisible()).toBe(true);
    expect(await diagnostics.locator('dd').first().isVisible()).toBe(false);
    await diagnostics.locator(':scope > summary').click();
    expect(await checks.isVisible()).toBe(true);
    expect(await diagnostics.locator('dt').evaluateAll(rows => Object.fromEntries(rows.map(row => [row.textContent?.trim(), row.nextElementSibling?.textContent])))).toEqual({
      [zhCN.helper.checkInstallation]: zhCN.helper.checkYes,
      [zhCN.helper.checkReady]: zhCN.helper.checkNo,
      [zhCN.helper.checkLoaded]: zhCN.helper.checkUnknown,
      [zhCN.helper.selectedCoreState]: zhCN.helper.coreState.absent,
      [zhCN.helper.selectedCoreId]: 'a'.repeat(64),
      [zhCN.helper.selectedCoreProvider]: 'b'.repeat(64),
    });
    expect(await diagnostics.innerText()).not.toContain(zhCN.helper.providerFingerprintTip);
    const identity = diagnostics.getByTestId('helper-diagnostic-identity');
    expect(await identity.locator('table').isVisible()).toBe(false);
    await identity.locator('summary').click();
    expect(await identity.locator('tbody tr').evaluateAll(rows => rows.map(row =>
      Array.from(row.querySelectorAll('td'), cell => cell.textContent)))).toEqual([
      ['6', '7'], ['fixture-helper-earlier', 'fixture-current-app'],
    ]);
    const providerInfo = diagnostics.getByRole('button', {
      name: zhCN.common.viewDetails.replace('{{title}}', zhCN.helper.selectedCoreProvider), exact: true,
    });
    await providerInfo.scrollIntoViewIfNeeded();
    expect(await providerInfo.evaluate(element => new Promise(resolve => {
      let prior = '';
      let stable = 0;
      let frames = 0;
      const measure = () => {
        const { x, y, width, height } = element.getBoundingClientRect();
        const current = [x, y, window.scrollX, window.scrollY].join(':');
        stable = current === prior ? stable + 1 : 0;
        prior = current;
        if (stable === 3) {
          resolve(document.elementFromPoint(x + width / 2, y + height / 2)?.closest('button') === element);
        } else if (++frames >= 30) {
          resolve(false);
        } else {
          requestAnimationFrame(measure);
        }
      };
      requestAnimationFrame(measure);
    }))).toBe(true);
    await providerInfo.click();
    expect(await page.locator('#tip.show').innerText()).toBe(zhCN.helper.providerFingerprintTip);
    await page.keyboard.press('Escape');
    const primary = page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true });
    await primary.waitFor({ state: 'visible' });
    expect(await repair.getByRole('button', { name: zhCN.helper.repairAction, exact: true }).count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await primary.click();
    const dialog = page.getByRole('dialog');
    await dialog.waitFor();
    expect(await dialog.textContent()).toContain(zhCN.helper.stopAndUpgradeWarning);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.evaluate('window.__feedback.captureConfirm()');
    await dialog.getByRole('button', { name: zhCN.common.cancel, exact: true }).click();
    await page.evaluate('window.__feedback.savedConfirm()');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.getByRole('button', { name: zhCN.helper.recheck, exact: true }).click();
    await page.waitForFunction('window.__feedback.forcedChecks >= 2');
    await primary.click();
    await page.evaluate('window.__feedback.captureConfirm()');
    await dialog.getByRole('button', { name: zhCN.helper.stopAndUpgradeConfirm, exact: true }).click();
    await page.evaluate('window.__feedback.savedConfirm(); window.__feedback.savedConfirm()');
    await page.waitForFunction('window.__feedback.installs === 2');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair', 'stopAndUpgrade']);
    await page.evaluate('window.__feedback.release("cancelled")');
    await page.waitForFunction(copy => document.querySelector('[data-testid="helper-install-failure"]')?.textContent?.includes(copy), zhCN.helper.actionError.cancelled);
    expect(await page.getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair', 'stopAndUpgrade']);
    await page.close();
  }));

  for (const width of [640, 320]) it(`Helper diagnostics disclosure and copy spacing at ${width}px`, async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 640 } });
    await page.route('**/*', route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
    await page.addInitScript(() => {
      (window as any).__fixtureDiagnosticCopies = [];
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
        writeText: async (value: string) => { (window as any).__fixtureDiagnosticCopies.push(value); },
      } });
    });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    const helper = page.locator('[data-sec="helper"]');
    const diagnostics = helper.locator('[data-testid="helper-diagnostics"]');
    const checks = diagnostics.locator('[data-testid="helper-checks"]');
    await checks.waitFor({ state: 'attached' });
    expect(await diagnostics.getAttribute('open')).toBeNull();
    expect(await checks.isVisible()).toBe(false);
    expect(await helper.innerText()).not.toContain(zhCN.helper.checksTitle);
    expect(await helper.innerText()).not.toContain(zhCN.helper.checkScope);
    expect(await helper.getByRole('button', { name: zhCN.helper.repairAction, exact: true }).isVisible()).toBe(true);
    await evidence(page, `helper-diagnostics-${width}-closed`, '[data-sec="helper"]');
    await diagnostics.locator(':scope > summary').click();
    expect(await checks.isVisible()).toBe(true);
    expect(await checks.locator('dt').count()).toBe(4);
    expect(await checks.innerText()).toContain(zhCN.helper.checkUnknown);
    expect(await checks.innerText()).toContain(zhCN.helper.checkScope);
    const identity = diagnostics.getByTestId('helper-diagnostic-identity');
    const json = diagnostics.getByTestId('helper-diagnostic-json');
    expect(await identity.getAttribute('open')).toBeNull();
    expect(await json.getAttribute('open')).toBeNull();
    expect(await checks.locator('[data-tone="neutral"]').innerText()).toBe(zhCN.helper.checkUnknown);
    expect(await checks.locator('[data-tone="err"]').innerText()).toBe(zhCN.helper.coreState.invalid);
    await identity.locator('summary').click();
    const copy = diagnostics.getByRole('button', { name: zhCN.helper.copyDiagnostics, exact: true });
    const geometry = await copy.evaluate(button => {
      const disclosure = button.closest('details')!;
      const fields = disclosure.querySelector('[data-testid="helper-diagnostic-identity"]')!;
      const actions = button.parentElement!;
      const bounds = disclosure.getBoundingClientRect();
      const buttonBounds = button.getBoundingClientRect();
      return { topGap: actions.getBoundingClientRect().top - fields.getBoundingClientRect().bottom,
        buttonFits: buttonBounds.left >= bounds.left && buttonBounds.right <= bounds.right + 1,
        hashesFit: [...disclosure.querySelectorAll<HTMLElement>('.diagnostic-fields dd')].every(node => node.scrollWidth <= node.clientWidth + 1),
        disclosureFits: disclosure.scrollWidth <= disclosure.clientWidth + 1 };
    });
    expect(geometry.topGap).toBeGreaterThanOrEqual(12);
    expect(geometry.buttonFits).toBe(true);
    expect(geometry.hashesFit).toBe(true);
    expect(geometry.disclosureFits).toBe(true);
    await copy.click();
    await page.waitForFunction('window.__fixtureDiagnosticCopies.length === 1');
    expect(await page.evaluate('JSON.parse(window.__fixtureDiagnosticCopies[0]).selectedCore')).toEqual({
      id: 'a'.repeat(64), providerFingerprint: 'b'.repeat(64), state: 'invalid',
    });
    expect(await diagnostics.innerText()).toContain(zhCN.helper.diagnosticsCopied);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await json.locator('summary').click();
    expect(await json.locator('textarea').inputValue()).toBe(await page.evaluate('window.__fixtureDiagnosticCopies[0]'));
    await json.locator('summary').click();
    await evidence(page, `helper-diagnostics-${width}-open`, '[data-testid="helper-diagnostics"]');
    await diagnostics.locator(':scope > summary').click();
    expect(await checks.isVisible()).toBe(false);
    expect(await helper.innerText()).not.toContain(zhCN.helper.checkScope);
    await page.close();
  }));

  it('keeps a newer manual Helper status when the initial read returns late', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&core-unavailable&helper-status-race');
    await page.waitForFunction('typeof window.__feedback.releaseOlderReady === "function"');
    await page.locator('[data-s="checking"]').getByRole('button', { name: zhCN.helper.recheck, exact: true }).press('Enter');
    const unavailable = page.locator('[data-s="admission-unavailable"]');
    await unavailable.waitFor();
    await page.evaluate(async () => {
      (window as any).__feedback.releaseOlderReady();
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });
    expect(await unavailable.isVisible()).toBe(true);
    expect(await page.locator('[data-s="installed"]').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.forcedChecks')).toBe(1);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.close();
  }));

  it('Helper raw status and CoreInfo keep service checks, versions and copied identities separate', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    // Synthetic clipboard sink in this disposable context: the real UI handler
    // executes, but no system clipboard or existing browser profile is accessed.
    await page.addInitScript(() => {
      (window as any).__fixtureDiagnosticCopies = [];
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
        writeText: async (value: string) => { (window as any).__fixtureDiagnosticCopies.push(value); },
      } });
    });
    await openFixture(page, origin + '/__feedback?helper-bridge&core-unavailable');
    const unavailable = page.locator('[data-s="admission-unavailable"]');
    await unavailable.getByRole('button', { name: zhCN.helper.recheck, exact: true }).click();
    expect(await unavailable.innerText()).toContain(zhCN.helper.coreState.unavailable);
    expect(await page.getByRole('button', { name: zhCN.helper.repairAction, exact: true }).count()).toBe(0);
    expect(await page.getByRole('button', { name: zhCN.helper.upgradeHelperAction, exact: true }).count()).toBe(0);
    await page.waitForFunction('window.__feedback.forcedChecks === 1');
    await page.locator('[data-testid="helper-checks"]').waitFor({ state: 'attached' });
    const helperDiagnostics = page.locator('[data-testid="helper-diagnostics"]');
    expect(await helperDiagnostics.getAttribute('open')).toBeNull();
    expect(await helperDiagnostics.locator('[data-testid="helper-checks"]').isVisible()).toBe(false);
    await helperDiagnostics.locator(':scope > summary').click();
    expect(await helperDiagnostics.locator('[data-testid="helper-checks"]').isVisible()).toBe(true);
    expect(await helperDiagnostics.innerText()).toContain(zhCN.helper.checkScope);
    await helperDiagnostics.getByRole('button', { name: zhCN.helper.copyDiagnostics, exact: true }).click();
    await page.waitForFunction('window.__fixtureDiagnosticCopies.length === 1');
    expect(await page.evaluate('JSON.parse(window.__fixtureDiagnosticCopies[0])')).toEqual({
      helper: { supported: true, installed: true, ready: false, loaded: null, upgradeable: false, needsRepair: true,
        backgroundDisabled: false, pathMismatch: false, version: 7, expectedProtocolVersion: 7,
        helperBuildId: 'fixture-helper-earlier', expectedBuildId: 'fixture-current-app' },
      selectedCore: { id: 'a'.repeat(64), providerFingerprint: 'b'.repeat(64), state: 'unavailable' },
    });
    expect(await helperDiagnostics.innerText()).toContain(zhCN.helper.diagnosticsCopied);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    await page.evaluate('window.__feedback.openCoreInfo()');
    const card = page.locator('#core-info-card');
    await card.waitFor();
    await page.waitForFunction(() => document.querySelector('[data-core-info="selected-version"]')?.textContent === 'fixture-core');
    await page.waitForFunction(() => document.querySelector('[data-core-info="packaged"]')?.textContent === 'fixture-packaged');
    expect(await card.locator('[data-core-info="packaged"]').textContent()).toBe('fixture-packaged');
    expect(await card.locator('[data-core-info="bundled"]').textContent()).toBe('fixture-bundled');
    expect(await card.locator('[data-core-info="selected-version"]').textContent()).toBe('fixture-core');
    expect(await card.locator('[data-core-info="installed-state"]').textContent()).toBe(zhCN.helper.coreState.unavailable);
    const selectedStateRow = card.locator('.set-row').filter({ has: page.locator('[data-core-info="installed-state"]') });
    const checkScope = selectedStateRow.getByRole('img', { name: zhCN.helper.checkScope, exact: true });
    expect(await checkScope.count()).toBe(1);
    expect(await checkScope.isVisible()).toBe(true);
    expect(await checkScope.getAttribute('data-tip')).toBe(zhCN.helper.checkScope);
    expect(await checkScope.getAttribute('tabindex')).toBe('0');
    expect(await card.innerText()).not.toContain(zhCN.helper.checkScope);
    await checkScope.focus();
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Tab');
    expect(await checkScope.evaluate(icon => icon === document.activeElement && icon.matches(':focus-visible'))).toBe(true);
    const coreDiagnostics = card.locator('[data-testid="core-diagnostics"]');
    expect(await coreDiagnostics.getAttribute('open')).toBeNull();
    expect(await coreDiagnostics.locator('[data-core-info="selected-id"]').isVisible()).toBe(false);
    expect(await card.innerText()).not.toContain('a'.repeat(64));
    expect(await card.innerText()).not.toContain('b'.repeat(64));
    await coreDiagnostics.locator('summary').click();
    expect(await coreDiagnostics.locator('[data-core-info="selected-id"]').textContent()).toBe('a'.repeat(64));
    expect(await coreDiagnostics.locator('[data-core-info="provider"]').textContent()).toBe('b'.repeat(64));
    expect(await coreDiagnostics.innerText()).not.toContain(zhCN.helper.providerFingerprintTip);
    await coreDiagnostics.locator('dt .info-i').click();
    expect(await page.locator('#tip.show').innerText()).toBe(zhCN.helper.providerFingerprintTip);
    await page.keyboard.press('Escape');
    await coreDiagnostics.getByRole('button', { name: zhCN.helper.copyDiagnostics, exact: true }).click();
    await page.waitForFunction('window.__fixtureDiagnosticCopies.length === 2');
    expect(await page.evaluate('JSON.parse(window.__fixtureDiagnosticCopies[1])')).toEqual({
      selectedCore: { id: 'a'.repeat(64), providerFingerprint: 'b'.repeat(64), state: 'unavailable' },
    });
    expect(await coreDiagnostics.innerText()).toContain(zhCN.helper.diagnosticsCopied);
    expect(await page.evaluate('window.__feedback.coreVersionReads')).toBe(1);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual([]);
    expect(await page.evaluate('window.__feedback.unexpected')).toEqual([]);
    await page.close();
  }));

  it.for(['after-reply', 'before-reply'])('Helper deferral survives real settings unmount %s without re-install or automatic stop', async (timing, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    await page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('window.__feedback.installs === 1 && typeof window.__feedback.release === "function"');
    if (timing === 'before-reply') {
      await page.evaluate('window.__feedback.leave()');
      await page.locator('[data-fixture-logs]').waitFor();
    }
    await page.evaluate('window.__feedback.release()');
    if (timing === 'after-reply') {
      await page.locator('[data-testid="helper-install-failure"]').waitFor();
      await page.getByRole('button', { name: zhCN.helper.viewLogsAction, exact: true }).click();
      await page.locator('[data-fixture-logs]').waitFor();
    }
    await page.evaluate('window.__feedback.returnToHelper()');
    await page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).waitFor({ state: 'visible' });
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.close();
  }));

  it('Helper real parent remount retains the in-flight lock and clears feedback only after success', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    const primary = page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true });
    await primary.click();
    await page.waitForFunction('window.__feedback.installs === 1');
    await page.evaluate('window.__feedback.leave()');
    await page.locator('[data-fixture-logs]').waitFor();
    await page.evaluate('window.__feedback.returnToHelper()');
    await primary.waitFor();
    expect(await primary.isDisabled()).toBe(true);
    await primary.evaluate(element => { (element as HTMLButtonElement).click(); (element as HTMLButtonElement).click(); });
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.evaluate('window.__feedback.release(null)');
    await page.locator('[data-s="installed"]').waitFor();
    const installed = page.locator('[data-s="installed"]');
    expect(await installed.innerText()).toContain(zhCN.helper.statusInstalled);
    // The retired ordinary-ready copy must stay absent after its locale key is removed.
    expect(await installed.innerText()).not.toContain("辅助服务已就绪，可接收请求。下方分别列出服务与选定内核安装内容的检查结果。");
    expect(await installed.getByRole('button', { name: zhCN.helper.recheck, exact: true }).isVisible()).toBe(true);
    expect(await installed.getByRole('button', { name: zhCN.helper.uninstall, exact: true }).isVisible()).toBe(true);
    expect(await page.locator('[data-testid="helper-diagnostics"]').getAttribute('open')).toBeNull();
    await evidence(page, 'helper-installed-ready', '[data-sec="helper"]');
    expect(await page.evaluate('window.__feedback.forcedChecks')).toBeGreaterThanOrEqual(1);
    expect(await page.locator('[data-testid="helper-install-failure"]').count()).toBe(0);
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.close();
  }));

  it('Helper terminal refresh wins over a delayed pre-install status read in the remounted parent', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    await page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('window.__feedback.installs === 1');
    await page.evaluate('window.__feedback.leave()');
    await page.locator('[data-fixture-logs]').waitFor();
    await page.evaluate('window.__feedback.holdNextStatus = true; window.__feedback.returnToHelper()');
    await page.waitForFunction('typeof window.__feedback.releaseOldStatus === "function"');
    await page.evaluate('window.__feedback.release(null)');
    await page.locator('[data-s="installed"]').waitFor();
    await page.evaluate('window.__feedback.releaseOldStatus()');
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
    expect(await page.locator('[data-s="installed"]').count()).toBe(1);
    expect(await page.locator('[data-s="needs-repair"]').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.close();
  }));

  it('Helper real settings unmount discards confirmation but retains typed recovery presentation', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    await page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release()');
    await page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).click();
    await page.getByRole('dialog').waitFor();
    await page.evaluate('window.__feedback.captureConfirm(); window.__feedback.leave()');
    await page.locator('[data-fixture-logs]').waitFor();
    await page.evaluate('window.__feedback.savedConfirm(); window.__feedback.returnToHelper()');
    await page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).waitFor();
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.close();
  }));

  it.for(['win', 'unknown'])('Helper raw typed deferral on %s cannot select migration', async (platform, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&os=' + platform);
    const primary = page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true });
    await primary.click();
    await page.waitForFunction('typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release()');
    await page.locator('[data-testid="helper-install-failure"]').waitFor();
    await page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.upgradeHelperAction, exact: true }).waitFor();
    expect(await page.getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).count()).toBe(0);
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['ordinary']);
    await page.close();
  }));

  it('Helper Linux typed deferral requires a fresh forward-only confirmation', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge&os=lin');
    const repair = page.locator('[data-s="needs-repair"]');
    await repair.getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release()');
    await page.locator('[data-testid="helper-install-failure"]').waitFor();
    const migration = page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true });
    await migration.waitFor();
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['ordinary']);
    await migration.click();
    const dialog = page.getByRole('dialog');
    await dialog.waitFor();
    expect(await dialog.textContent()).toContain(zhCN.helper.linuxStopAndUpgradeTitle);
    expect(await dialog.textContent()).toContain(zhCN.helper.linuxStopAndUpgradeWarning);
    await page.evaluate('window.__feedback.captureConfirm()');
    await dialog.getByRole('button', { name: zhCN.common.cancel, exact: true }).click();
    await page.evaluate('window.__feedback.savedConfirm()');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['ordinary']);
    await migration.click();
    await dialog.waitFor();
    await dialog.getByRole('button', { name: zhCN.helper.stopAndUpgradeConfirm, exact: true }).click();
    await page.waitForFunction('window.__feedback.installs === 2');
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['ordinary', 'stopAndUpgrade']);
    await page.evaluate('window.__feedback.release(null)');
    await page.locator('[data-s="installed"]').waitFor();
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.unexpected')).toEqual([]);
    await page.close();
  }));

  it('Helper raw privacy lock hides the open confirmation and sends no migration', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    await page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release()');
    await page.locator('[data-s="needs-upgrade"]').getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).click();
    const dialog = page.locator('dialog');
    await dialog.waitFor({ state: 'visible' });
    await page.evaluate('window.__feedback.enterPrivacy()');
    await dialog.waitFor({ state: 'hidden' });
    expect(await dialog.getAttribute('aria-hidden')).toBe('true');
    expect(await page.locator('dialog[open]').count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    expect(await page.evaluate('window.__feedback.unexpected')).toEqual([]);
    await page.close();
  }));

  it('Helper raw macOS repair failure does not authorize migration', async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN' });
    await openFixture(page, origin + '/__feedback?helper-bridge');
    await page.locator('[data-s="needs-repair"]').getByRole('button', { name: zhCN.helper.repairAction, exact: true }).click();
    await page.waitForFunction('typeof window.__feedback.release === "function"');
    await page.evaluate('window.__feedback.release("installerFailed")');
    await page.locator('[data-testid="helper-install-failure"]').waitFor();
    expect(await page.getByRole('button', { name: zhCN.helper.stopAndUpgradeAction, exact: true }).count()).toBe(0);
    expect(await page.evaluate('window.__feedback.installModes')).toEqual(['repair']);
    await page.close();
  }));

  for (const width of [1280, 640]) for (const theme of ['light', 'dark']) {
    it(`Helper failure hierarchy and original actions ${width}/${theme}`, async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 800 } });
      await openFixture(page, origin + '/__feedback?theme=' + theme);
      const install = page.getByRole('button', { name: zhCN.helper.installAction, exact: true });
      await install.click();
      await page.waitForFunction('typeof window.__feedback.release === "function"');
      expect(await page.evaluate('window.__feedback.installs')).toBe(1);
      await page.evaluate('window.__feedback.release()');
      const notice = page.locator('[data-testid="helper-install-failure"] [data-feedback-notice]');
      await notice.waitFor();
      await evidence(page, `helper-${width}-${theme}`, '[data-feedback-notice]');
      expect(await notice.getAttribute('role')).toBe('region');
      expect(await notice.locator('.feedback-notice-detail').textContent()).toContain('安装命令执行失败');
      expect(await notice.locator('.feedback-notice-hint').textContent()).not.toContain('查看日志');
      const title = await notice.locator('strong').evaluate(el => parseFloat(getComputedStyle(el).fontSize));
      const body = await notice.locator('.feedback-notice-detail').evaluate(el => parseFloat(getComputedStyle(el).fontSize));
      expect(title).toBeGreaterThan(body);
      await page.getByRole('button', { name: '重新检测', exact: true }).click();
      expect(await page.evaluate('window.__feedback.installs')).toBe(1);
      const logs = notice.getByRole('button', { name: '查看日志', exact: true });
      await logs.focus();
      expect(await logs.evaluate(el => el === document.activeElement)).toBe(true);
      await evidence(page, `helper-focus-${width}-${theme}`, '[data-feedback-notice]');
      await page.keyboard.press('Enter');
      expect(await page.evaluate('window.__feedback.navigation')).toEqual(['logs']);
      expect(await notice.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
      await page.close();
    }));
  }

  for (const width of [390, 320]) for (const scale of [1, 2]) {
    it(`long mobile FormSheet notice retains focus, scrolling and footer ${width}/${scale}`, async (fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
      const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 568 } });
      await openFixture(page, origin + `/__feedback?mode=mobile&theme=${width === 390 ? 'light' : 'dark'}&scale=${scale}`);
      const notice = page.locator('.m-form-notice-detailed');
      await notice.waitFor();
      await evidence(page, `mobile-notice-${width}-font${scale}`, '.m-form-notice-detailed');
      expect(await notice.getAttribute('role')).toBe('status');
      expect(await notice.locator('strong').textContent()).toBe('订阅已保存');
      expect(await page.locator('[data-write-error="fixture"]').getAttribute('role')).toBe('status');
      expect(await page.locator('[data-setting="fixture"]').textContent()).toContain('参数无效');
      expect(await page.locator('[data-setting="fixture"]').textContent()).toContain('保存失败');
      const geometry = await page.evaluate(() => {
        const row = document.querySelector('[data-setting="fixture"]')!.getBoundingClientRect();
        const error = document.querySelector('[data-write-error="fixture"]')!.getBoundingClientRect();
        const field = document.querySelector('label[for="fixture-url"]')!.getBoundingClientRect();
        const input = document.querySelector('#fixture-url')!.getBoundingClientRect();
        return { rowBottom: row.bottom, errorBottom: error.bottom, fieldTop: field.top, fieldBottom: field.bottom, inputTop: input.top,
          bodyFits: document.documentElement.scrollWidth <= innerWidth };
      });
      expect(geometry.errorBottom).toBeLessThanOrEqual(geometry.rowBottom + 1);
      expect(geometry.rowBottom).toBeLessThanOrEqual(geometry.fieldTop);
      expect(geometry.fieldBottom).toBeLessThanOrEqual(geometry.inputTop);
      expect(geometry.bodyFits).toBe(true);
      // FormSheet owns the viewport; its hidden primary navigation still
      // retains all destination names without laying out five text labels.
      const nav = page.locator('.m-nav');
      expect(await nav.evaluate(el => getComputedStyle(el).display)).toBe('none');
      expect(await nav.locator('.m-nav-item').evaluateAll(items => items.map(tab =>
        Boolean(tab.getAttribute('aria-label')) && !tab.textContent?.trim() &&
        tab.querySelector('svg.m-nav-icon')?.getAttribute('aria-hidden') === 'true',
      ))).toEqual([true, true, true, true, true]);
      expect(await notice.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
      expect(await notice.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
      await notice.focus();
      await page.keyboard.press('End');
      await page.waitForFunction('document.querySelector(".m-form-notice-detailed").scrollTop > 0');
      expect(await notice.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      const save = page.getByRole('button', { name: '保存', exact: true });
      const box = await save.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.y + box!.height).toBeLessThanOrEqual(569);
      expect(box!.height).toBeGreaterThanOrEqual(48);
      await page.getByLabel('订阅地址').focus();
      await page.keyboard.press('Tab');
      expect(await page.evaluate('document.activeElement?.tagName')).not.toBe('BODY');
      await evidence(page, `mobile-notice-scrolled-${width}-font${scale}`, '.m-form-notice-detailed');
      await save.click();
      expect(await page.evaluate('window.__feedback.submitted')).toBe(1);
      await page.close();
    }));
  }

  it.for(['zh-CN', 'en-US', 'fa'])('the real Toaster keeps long %s detail and dismissal within the viewport', async (lang, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: lang, viewport: { width: 640, height: 800 } });
    await openFixture(page, origin + '/__feedback?theme=light&lang=' + lang);
    await page.locator('[data-s="none"]').waitFor();
    await page.evaluate('window.__feedback.connectionError()');
    await page.locator('.toast.show').waitFor();
    await evidence(page, `connection-toast-long-${lang}-640-light`, '.toast.show');
    expect(await page.locator('.toast-msg').textContent()).toBe(await page.evaluate('window.__feedback.connectionTitle'));
    expect((await page.locator('.toast-desc').textContent())!.length).toBeGreaterThan(300);
    const toastBox = await page.locator('.toast.show').boundingBox();
    expect(toastBox).not.toBeNull();
    expect(toastBox!.y).toBeGreaterThanOrEqual(0);
    expect(toastBox!.y + toastBox!.height).toBeLessThanOrEqual(801);
    expect(toastBox!.x).toBeGreaterThanOrEqual(0);
    expect(toastBox!.x + toastBox!.width).toBeLessThanOrEqual(641);
    const detail = page.locator('.toast-desc');
    expect(await detail.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
    await detail.focus();
    await page.keyboard.press('End');
    await page.waitForFunction('document.querySelector(".toast-desc").scrollTop > 0');
    const close = page.getByRole('button', { name: '关闭提示', exact: true });
    await close.focus();
    expect(await close.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Enter');
    await page.locator('.toast').waitFor({ state: 'detached' });
    expect(await page.evaluate('window.__feedback.installs')).toBe(0);
    await page.close();
  }));
  it.for(['web', 'android'])('the independent MobileToaster keeps long actions and dismissal reachable above a FormSheet (%s)', async (platform, fixtureContext) => runFixtureCase(fixtureContext, browser, async (browser) => {
    const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 320, height: 568 } });
    await openFixture(page, origin + '/__feedback?mode=mobile&theme=dark&mobile-os=' + platform);
    await page.locator('.m-form-notice-detailed').waitFor();
    const host = page.locator('#mobile-toast-host');
    expect(await host.evaluate(el => el.childElementCount === 0 && getComputedStyle(el).pointerEvents === 'none')).toBe(true);
    await page.evaluate('window.__feedback.connectionError()');
    const toast = page.locator('.m-toast-dismissible');
    await toast.waitFor();
    await evidence(page, 'mobile-toast-long-actions-320-dark' + (platform === 'android' ? '-android' : ''), '.m-toast-dismissible');
    const box = await toast.boundingBox();
    expect(box!.y).toBeGreaterThanOrEqual(0);
    expect(box!.y + box!.height).toBeLessThanOrEqual(569);
    expect(await toast.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    const columns = await toast.evaluate(el => {
      const body = el.querySelector('.m-toast-body')!.getBoundingClientRect();
      const actions = el.querySelector('.m-toast-actions')!.getBoundingClientRect();
      return { bodyWidth: body.width, toastWidth: el.clientWidth, bodyBottom: body.bottom, actionsTop: actions.top };
    });
    expect(columns.bodyWidth).toBeGreaterThan(columns.toastWidth * 0.8);
    expect(columns.actionsTop).toBeGreaterThanOrEqual(columns.bodyBottom);

    const detail = toast.locator('.m-toast-desc');
    expect(await detail.evaluate(el => getComputedStyle(el).pointerEvents)).toBe('auto');
    await detail.hover();
    await page.mouse.wheel(0, 250);
    await page.waitForFunction('document.querySelector(".m-toast-desc").scrollTop > 0');
    await detail.evaluate(el => { el.scrollTop = 0; });
    const save = page.getByRole('button', { name: '保存', exact: true });
    await save.focus();
    await page.keyboard.press('Tab');
    expect(await detail.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.press('End');
    await page.waitForFunction('document.querySelector(".m-toast-desc").scrollTop > 0');
    const action = toast.locator('.m-toast-action');
    await page.keyboard.press('Tab');
    expect(await action.evaluate(el => el === document.activeElement)).toBe(true);
    const close = toast.getByRole('button', { name: '关闭提示', exact: true });
    const closeBox = await close.boundingBox();
    expect(closeBox!.width).toBeGreaterThanOrEqual(48);
    expect(closeBox!.height).toBeGreaterThanOrEqual(48);
    await page.keyboard.press('Tab');
    expect(await close.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Enter');
    await toast.waitFor({ state: 'detached' });
    expect(await save.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await host.count()).toBe(1);

    const messages = host.locator('.m-toast-dismissible');
    await page.evaluate('window.__feedback.connectionError(); window.__feedback.connectionError();');
    const firstDetail = messages.first().locator('.m-toast-desc');
    await firstDetail.waitFor({ state: 'visible' });
    await page.keyboard.press('Tab');
    expect(await firstDetail.evaluate(el => el === document.activeElement)).toBe(true);
    const second = messages.nth(1);
    await second.getByRole('button', { name: '关闭提示', exact: true }).click();
    await second.waitFor({ state: 'detached' });
    expect(await firstDetail.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await page.evaluate('window.__feedback.submitted')).toBe(0);
    expect(await page.evaluate('window.__feedback.installs')).toBe(0);
    await page.close();
  }));

});
