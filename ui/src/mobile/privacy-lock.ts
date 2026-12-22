/**
 * 移动端**隐私锁**的全部非呈现逻辑（W-16；2026-12 按隐私锁升级设计 C3 重写）。
 * 桌面（`components/layout/LockOverlay.tsx`、`SettingsGeneral.tsx`、`lib/use-idle-privacy-lock.ts`）复用同一套判定与认证（C5）。
 *
 * # 解锁方式由后端判定（设计 §3）
 *
 * 后端 `privacy_auth_method` 返回 `system`（系统凭据可用）/ `password`（只剩 Polaris 密码）/
 * `none`（两者都没有）。遮罩与设置页只用它决定怎么画；每个写类命令在后端各自重新判定，不信前端。
 * 没有「没设密码就放行」这一档：`none` 时后端既不上锁、也不接受任何解锁。
 *
 * # 🔴 退出隐私态只有两个出口，都在后端（设计 §3.3）
 *
 *  · [`submitSystemUnlock`] → `privacy_authenticate`：系统认证成功后，后端在临界区内解锁并广播；
 *  · [`submitPrivacyUnlock`] → `privacy_unlock`：后端校验哈希通过后解锁并广播。
 * 本层**不**调 `setPrivacyMode(false)`，也不手改 store：解锁由后端 emit `exitPrivacyMode`，
 * 经 `startPrivacyModeSync` 收敛进 store ⇒ 遮罩卸载。全移动树里 `setPrivacyMode` 只剩
 * [`lockPrivacyNow`] 那一处，且只传 `true`（只进不出）。
 *
 * # 上锁由后端墙钟判定（设计 §5.2）
 *
 * 后端记最后交互时间，`config_get_privacy_mode` 每次读取都按此刻的时间判定闲置是否满 10 分钟
 * （后台时间计入，`method = none` 时不锁）。前端只做两件事：[`armIdlePrivacyLock`] 上报活动
 * （`privacy_touch`），并在前台计时到点、回到前台时让后端判一次。冷启动因此自然成立：进程刚起
 * 时最后交互时间为 0，水合那一次读取就会上锁，前端不再单独补锁。
 *
 * # 为什么闲置计时抽成一个吃「事件靶子」的普通函数
 *
 * 本仓 vitest 跑 `environment:'node'`、没有 jsdom，`renderToStaticMarkup` 不跑 effect ⇒ 计时逻辑若留在 hook 体里，
 * 「把 arm 整段删掉」这个变异**没有任何门守得住**。抽出来之后判据能喂一个假靶子 + 假计时器直接驱动它。
 */

import { api } from '@/ipc';
import { IDLE_PRIVACY_LOCK_MS, resolveUnlockAttempt } from '@/domain/privacy';
import type { PrivacyPolicyReadiness } from './privacy-resume-readiness';

declare global {
  interface Window {
    /** iOS 原生遮挡层回前台时调用（`PrivacyShield.swift`）；由 `app-wiring.ts` 在开关打开时注册。 */
    __polarisPrivacyResume?: () => Promise<PrivacyResumeReceipt | null | void>;
  }
}

export type PrivacyAuth = Awaited<ReturnType<typeof api.privacy.authMethod>>;

/**
 * 闲置计时监听的用户活动事件。
 *
 * 比桌面那份（`lib/use-idle-privacy-lock.ts`）少了 `mousemove` / `wheel` —— 触屏上这两条要么不发、
 * 要么只在接了鼠标的平板上零星发；多留两个恒不触发的监听不产生任何能力。`scroll` 保留：
 * 滚动是移动端最常见的「人在看」信号，而它**不一定**伴随 `touchstart`（惯性滚动期间没有触点）；
 * 接了外接鼠标/触控板只用滚轮浏览的那一档，它更是唯一的活动信号（`wheel` 已被去掉）。
 *
 * 🔴 **`scroll` 必须捕获相才收得到**（2026-09-06 复审 minor，已修）。本仓滚动的是内层
 * `div.m-scroll{overflow-y:auto}`（`mobile.css:150`），**不是** document —— 而 `scroll` 事件在
 * Element 上派发时**不冒泡**（只有 Document 那一发会投到 `window`）。此前这个监听挂在 `window`
 * 的冒泡相上 ⇒ 用户在应用里滚多久都一次不触发，五个事件里实际只有四个是活的。
 * 见 [`armIdlePrivacyLock`] 里那次 `capture: true` 与判据 A 组那条捕获相断言。
 */
export const MOBILE_IDLE_ACTIVITY_EVENTS = [
  'touchstart',
  'touchmove',
  'pointerdown',
  'keydown',
  'scroll',
] as const;

/**
 * [`armIdlePrivacyLock`] 需要的最小事件靶子。生产传 `window`；判据传一个假的。
 *
 * `options` 两侧都带 `capture`：**注册与拆卸的 capture 必须相等**，否则 `removeEventListener`
 * 认不出那条监听（DOM 规范按 `(type, callback, capture)` 三元组匹配），拆卸会静默失败 ——
 * 表现是切一次开关就多叠一条永不清除的监听。
 */
export interface IdleActivityTarget {
  addEventListener(
    type: string,
    listener: () => void,
    options?: { passive?: boolean; capture?: boolean },
  ): void;
  removeEventListener(type: string, listener: () => void, options?: { capture?: boolean }): void;
}

/** [`armIdlePrivacyLock`] 需要的最小计时器（判据用假计时器把 10 分钟压成一次手动触发）。 */
export interface IdleTimers {
  setTimeout(handler: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

/** 活动上报的最小间隔：后端只需知道「最后一次活动大约在何时」，不必每次触摸都打一次 IPC。 */
export const PRIVACY_TOUCH_INTERVAL_MS = 60 * 1000;

/**
 * [`armIdlePrivacyLock`] 监听哪些事件。桌面另传一份（`lib/use-idle-privacy-lock.ts`）：活动事件多了鼠标，
 * 且窗口失焦、获得焦点与进后台、回前台同样处理（桌面窗口失焦时页面仍可见，`visibilitychange` 不发）。
 * `blur` / `focus` 挂冒泡相：在 `window` 的捕获相上挂会收到每一个元素的焦点变化。
 */
export interface IdleListen {
  events: readonly string[];
  windowFocus: boolean;
}

/** [`armIdlePrivacyLock`] 与后端之间的三条腿。生产接 `privacy_touch` / `config_get_privacy_mode` / `document`。 */
export interface IdlePrivacyLockPort {
  /** 上报最后交互时间（`privacy_touch`）。 */
  touch(atMs: number): void;
  /** 让后端按此刻的时间判定一次（`config_get_privacy_mode`，满 10 分钟且 `method ≠ none` 时上锁）。 */
  check(): void;
  /** 页面此刻是否在后台。 */
  hidden(): boolean;
}

/**
 * 武装闲置计时，返回拆卸闭包。
 *
 *  · 挂载即算一次活动并上报：挂载只发生在后端刚判过「没锁」之后（水合、解锁、拨开开关），
 *    此后的闲置从这一刻算起；
 *  · 每次活动重置前台计时，距上次上报满 [`PRIVACY_TOUCH_INTERVAL_MS`] 才再上报一次；
 *  · 前台计时到点 ⇒ `check()`，由后端决定锁不锁（`method = none` 时后端不锁，也不报错）；
 *  · 进后台 ⇒ 立即上报最后一次活动的时间；回前台 ⇒ `check()`，并按剩余时间重排计时
 *    （iOS 后台会冻结 JS 计时器，后台经过的时间只有后端的墙钟算得对）。桌面的窗口失焦、获得焦点
 *    与之相同（见 [`IdleListen`]）。
 *
 * ⚠️ 调用方负责判「该不该武装」（`shouldArmIdleLock`）—— 已锁时不武装。
 */
export function armIdlePrivacyLock(
  target: IdleActivityTarget,
  port: IdlePrivacyLockPort,
  delayMs: number = IDLE_PRIVACY_LOCK_MS,
  timers: IdleTimers = globalThis,
  now: () => number = Date.now,
  listen: IdleListen = { events: MOBILE_IDLE_ACTIVITY_EVENTS, windowFocus: false },
): () => void {
  let handle: unknown;
  let lastActivityAt = now();
  let reportedAt = lastActivityAt;
  port.touch(lastActivityAt);
  const schedule = (ms: number): void => {
    timers.clearTimeout(handle);
    handle = timers.setTimeout(() => port.check(), ms);
  };
  const onActivity = (): void => {
    lastActivityAt = now();
    if (lastActivityAt - reportedAt >= PRIVACY_TOUCH_INTERVAL_MS) {
      reportedAt = lastActivityAt;
      port.touch(lastActivityAt);
    }
    schedule(delayMs);
  };
  const onHide = (): void => {
    reportedAt = lastActivityAt;
    port.touch(lastActivityAt);
  };
  const onShow = (): void => {
    port.check();
    schedule(Math.max(0, lastActivityAt + delayMs - now()));
  };
  const onVisibility = (): void => (port.hidden() ? onHide() : onShow());
  for (const event of listen.events) {
    /* 🔴 `capture: true` 是 `scroll` 那一条的**成因**（见 `MOBILE_IDLE_ACTIVITY_EVENTS` 头注）：
       元素滚动不冒泡，冒泡相的 window 监听一次都收不到。捕获相从根往下走，收得到。
       其余四条事件本来就冒泡，捕获相对它们只是提前一相到达，不改变语义。 */
    target.addEventListener(event, onActivity, { passive: true, capture: true });
  }
  /* `visibilitychange` 派发在 document 上，事件路径经过 window；它不算用户活动，不重置计时。 */
  target.addEventListener('visibilitychange', onVisibility, { capture: true });
  if (listen.windowFocus) {
    target.addEventListener('blur', onHide);
    target.addEventListener('focus', onShow);
  }
  schedule(delayMs);
  return () => {
    timers.clearTimeout(handle);
    /* 拆卸的 capture 必须与注册相等（见 [`IdleActivityTarget`] 头注）。 */
    for (const event of listen.events) {
      target.removeEventListener(event, onActivity, { capture: true });
    }
    target.removeEventListener('visibilitychange', onVisibility, { capture: true });
    if (listen.windowFocus) {
      target.removeEventListener('blur', onHide);
      target.removeEventListener('focus', onShow);
    }
  };
}

/** 后端结构化错误码（`IpcError.code`）。日志只记它，不记错误对象本身（设计 §7「日志」）。 */
export function errorCode(err: unknown): string {
  const code = (err as { code?: unknown } | null)?.code;
  return typeof code === 'string' ? code : 'unknown';
}

/**
 * 读解锁方式。读不到时 `auth` 为 `null`、`errorKey` 是提示行的 i18n 键，由调用方显示并给重试 —— 不猜一个方式：
 * 猜成 `password` 会在系统可用时给出一个后端必然拒绝的密码框，猜成 `system` 则反过来。
 * §1.3 K2：系统认证因环境暂不可用、又没有 Polaris 密码时后端保持锁定（`PRIVACY_SYSTEM_AUTH_ENVIRONMENT`），
 * 提示怎么恢复，与桌面同一个键；有密码时后端直接返回 `password`，遮罩换成密码框。
 */
export async function readPrivacyAuth(): Promise<{ auth: PrivacyAuth | null; errorKey: string | null }> {
  try {
    return { auth: await api.privacy.authMethod(), errorKey: null };
  } catch (err) {
    const code = errorCode(err);
    console.error('[mobile] failed to read unlock method:', code);
    return {
      auth: null,
      errorKey: code === 'PRIVACY_SYSTEM_AUTH_ENVIRONMENT' ? 'privacy.systemAuthEnvironment' : 'privacy.unlockFailed',
    };
  }
}

/**
 * 自动弹系统认证前向后端确认锁定仍然有效（同桌面 C5）：挂载解锁界面之后，隐私态仍可能变化。
 * 本次读取失败则跳过自动弹出，按钮仍可手动点。
 */
export async function confirmPrivacyLocked(): Promise<boolean> {
  try {
    return await api.config.getPrivacyMode();
  } catch (err) {
    console.error('[mobile] failed to read privacy state before automatic authentication:', errorCode(err));
    return false;
  }
}

/**
 * 一次认证尝试的结局。各支各有各的界面呈现，**不许折叠**：
 *  · `require-input` —— 密码形态下没输入。本地判定，不打后端（同桌面 `resolveUnlockAttempt`）。
 *  · `rejected` —— 后端说密码不对（`{ok:false}`）。
 *  · `failed` —— 这次调用本身没走通，或系统认证未通过。**与 `rejected` 分开**：
 *    把「没问成」显示成「密码错」会让用户一遍遍重打一个其实正确的密码。
 *  · `canceled` —— 用户取消了系统认证。不提示（设计 §6.2）。
 *  · `method-changed` —— 后端判定的解锁方式变了（系统凭据被移除，或系统重新可用）。
 *    调用方重新读 [`readPrivacyAuth`]，界面随之换形态。
 *  · `unlocked` —— 认证通过。锁屏上它意味着后端已解锁；设置页上它意味着可以改开关。
 */
export type UnlockOutcome =
  | 'require-input'
  | 'unlocked'
  | 'rejected'
  | 'failed'
  | 'canceled'
  | 'method-changed';

function failureOutcome(err: unknown): UnlockOutcome {
  const code = errorCode(err);
  if (code === 'PRIVACY_AUTH_CANCELED') return 'canceled';
  if (code === 'PRIVACY_SYSTEM_AUTH_UNAVAILABLE' || code === 'PRIVACY_SYSTEM_AUTH_REQUIRED') {
    return 'method-changed';
  }
  console.error('[privacy] authentication failed:', code);
  return 'failed';
}

/**
 * 用 Polaris 密码认证（`method = password`）。锁屏解锁与设置页改开关共用。
 *
 * `showOutcome` 是这一层的用户可见通道（遮罩上那行提示 / 设置页那一行红字），
 * 故 `write-failure-visibility.test.ts` 把本文件按 `reporter` 形态登记在它名下。
 */
export async function submitPrivacyUnlock(
  input: string,
  showOutcome: (outcome: UnlockOutcome) => void,
): Promise<void> {
  if (resolveUnlockAttempt(true, input) === 'require-input') {
    showOutcome('require-input');
    return;
  }
  try {
    /* 🔴 校验与解锁都在后端：`ok:true` 时后端已翻转并广播，本层不再碰隐私态。 */
    const verdict = await api.privacy.unlock(input);
    showOutcome(verdict.ok ? 'unlocked' : 'rejected');
  } catch (err) {
    showOutcome(failureOutcome(err));
  }
}

/**
 * 用系统凭据认证（`method = system`）。`reason` 只是系统弹窗上的提示文字，结果由后端读系统 API 判定。
 * 锁屏解锁与设置页改开关共用。
 */
export async function submitSystemUnlock(
  reason: string,
  showOutcome: (outcome: UnlockOutcome) => void,
): Promise<void> {
  try {
    await api.privacy.authenticate(reason);
    showOutcome('unlocked');
  } catch (err) {
    showOutcome(failureOutcome(err));
  }
}

/** 认证结局 → 提示行的 i18n 键；`null` = 这一支不该显示任何文字。 */
export function unlockOutcomeMessageKey(outcome: UnlockOutcome): string | null {
  switch (outcome) {
    case 'require-input':
      return 'privacy.enterPassword';
    case 'rejected':
      return 'privacy.wrongPassword';
    case 'failed':
      /* 「没问成」不是「密码错」：单独一句，绝不与 `wrongPassword` 共用。 */
      return 'privacy.unlockFailed';
    case 'unlocked':
    case 'canceled':
    case 'method-changed':
      return null;
  }
}

/** 系统认证按钮的文字键：写明认证方式；拿不准具体方式时写「解锁」，不臆测（设计 §8 第 1 条）。 */
export function systemUnlockLabelKey(biometry: PrivacyAuth['biometry']): string {
  if (biometry === 'faceId') return 'privacy.unlockWithFaceId';
  if (biometry === 'touchId') return 'privacy.unlockWithTouchId';
  if (biometry === 'windowsHello') return 'privacy.unlockWithHello';
  return 'privacy.unlock';
}

/**
 * 立即锁定：**只进不出**。后端在 `method = none` 时拒绝上锁（`PRIVACY_NEEDS_CREDENTIAL`），
 * 失败连同原始错误交给 `showOutcome`（设置页落成那一行红字）；成功传 `null`。
 */
export async function lockPrivacyNow(showOutcome: (failure: unknown) => void): Promise<void> {
  try {
    await api.config.setPrivacyMode(true);
    showOutcome(null);
  } catch (err) {
    console.error('[privacy] lock failed:', errorCode(err));
    showOutcome(err);
  }
}

/**
 * Android：打开系统安全设置让用户设锁屏（设计 §4.2）。跳过去之后，下一次回到前台调 `onReturn`
 * 重新判定解锁方式。结局交给 `showOutcome`（同 [`lockPrivacyNow`]）：成功传 `null`，失败传原始错误。
 */
export async function openLockSettings(
  onReturn: () => void,
  showOutcome: (failure: unknown) => void,
): Promise<void> {
  try {
    await api.privacy.openLockSettings();
  } catch (err) {
    console.error('[mobile] failed to open system security settings:', errorCode(err));
    showOutcome(err);
    return;
  }
  showOutcome(null);
  const onVisible = (): void => {
    if (document.visibilityState !== 'visible') return;
    document.removeEventListener('visibilitychange', onVisible);
    onReturn();
  };
  document.addEventListener('visibilitychange', onVisible);
}

/**
 * 设置页「隐私与安全」组显示哪些行（设计 §6.1，按 §1.3 K1 更正）。开启隐私锁就必须有 Polaris 密码作兜底，
 * 所以这几行看的是「有没有 Polaris 密码」，不看解锁方式。`hasPassword = null` = 还没读到：
 * 不藏「立即锁定」（后端按 R2 自行拒绝），只有确认没有密码才显示「未生效」提示。
 *  · `password` —— Polaris 密码行：开关已开，或正在按 R4 先设密码再打开；
 *  · `lockNow` —— 开关已开且不是确认没有密码；
 *  · `needsCredential` —— 开关已开而没有密码（旧版升级上来的用户）：不上锁，提示设置密码；
 *  · `clearPassword` —— 开关已关且确认有密码：密码行只给「清除密码」（开着时后端拒绝清除）。
 */
export function privacySettingsRows(
  autoPrivacyMode: boolean,
  hasPassword: boolean | null,
  enabling: boolean,
): { password: boolean; lockNow: boolean; needsCredential: boolean; clearPassword: boolean } {
  return {
    password: autoPrivacyMode || enabling,
    lockNow: autoPrivacyMode && hasPassword !== false,
    needsCredential: autoPrivacyMode && hasPassword === false,
    clearPassword: !autoPrivacyMode && !enabling && hasPassword === true,
  };
}

/** 回前台时等锁屏画好的上限：两帧没到（WebView 仍未出图）也放行，原生遮挡层不能一直挂着。 */
const RESUME_FRAME_DEADLINE_MS = 500;

/**
 * iOS 原生遮挡层撤掉之前的握手（`window.__polarisPrivacyResume`，设计 §5.1）。
 *
 * 先让后端按此刻判定；**只在后端确认已锁之后**写 store（方向安全：写 `true` 只会多盖一层）；
 * 再等两帧，让锁屏先画出来，遮挡层撤掉时看不到锁定前的内容。读失败不写 store，由
 * `startPrivacyModeSync` 的事件与重试兜底，原生侧照常撤遮挡（fail-open）。
 */
export async function resumePrivacyLock(
  applyLocked: () => void,
  frame?: (callback: () => void) => unknown,
  timers?: IdleTimers,
  readPolicy?: () => PrivacyPolicyReadiness | null,
): Promise<PrivacyResumeReceipt | null> {
  const captureEnabledSerial = (): number | null => {
    try {
      const policy = readPolicy?.();
      return policy?.enabled === true && Number.isSafeInteger(policy.configSerial) && policy.configSerial > 0
        ? policy.configSerial : null;
    } catch {
      return null; // An unavailable policy is not evidence; still complete the legacy wait below.
    }
  };
  const serial = captureEnabledSerial();
  const observed = await observePrivacyResume(applyLocked, frame, timers);
  if (serial === null || captureEnabledSerial() !== serial
    || observed.lock === 'unknown' || observed.frameWait !== 'two-animation-frames') return null;
  return { configSerial: serial, lock: observed.lock, frameWait: observed.frameWait };
}

/** A current document's authoritative enabled-policy and renderer-side evidence.
 * Native still owns the exact window, mount, activation and physical presentation. */
export interface PrivacyResumeReceipt {
  configSerial: number;
  lock: 'locked' | 'unlocked';
  frameWait: 'two-animation-frames';
}

export interface PrivacyResumeObservation {
  lock: 'locked' | 'unlocked' | 'unknown';
  frameWait: 'two-animation-frames' | 'deadline';
}

/** The existing resume operation, recording its independent results for a
 * future host. Animation callbacks are not proof of physical presentation. */
export async function observePrivacyResume(
  applyLocked: () => void,
  frame: (callback: () => void) => unknown = (callback) => requestAnimationFrame(callback),
  timers: IdleTimers = globalThis,
): Promise<PrivacyResumeObservation> {
  let lock: PrivacyResumeObservation['lock'] = 'unknown';
  try {
    const locked = await api.config.getPrivacyMode();
    if (locked) applyLocked(); // Keep the mounted host's conservative write direction.
    if (locked === true) lock = 'locked';
    else if (locked === false) lock = 'unlocked';
  } catch (err) {
    console.error('[mobile] failed to read privacy state on resume:', errorCode(err));
  }
  const frameWait = await new Promise<PrivacyResumeObservation['frameWait']>((resolve) => {
    const deadline = timers.setTimeout(() => resolve('deadline'), RESUME_FRAME_DEADLINE_MS);
    frame(() => frame(() => {
      timers.clearTimeout(deadline);
      resolve('two-animation-frames');
    }));
  });
  return { lock, frameWait };
}
