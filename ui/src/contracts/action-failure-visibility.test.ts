/**
 * 托盘在主窗关闭时也需独立反馈动作失败。用户提示使用本地化文案，原始诊断留在日志。
 */
import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

const read = (rel: string): string => readFileSync(join(REPO_ROOT, rel), 'utf8');

function productionUiSources(dir: string): string[] {
  return readdirSync(join(REPO_ROOT, dir), { withFileTypes: true }).flatMap((entry) => {
    const rel = join(dir, entry.name);
    if (entry.isDirectory()) return productionUiSources(rel);
    return /\.(ts|tsx)$/.test(entry.name) && !/\.test\.(ts|tsx)$/.test(entry.name) ? [rel] : [];
  });
}

const TRAY_MENU = 'ui/src/tray/TrayMenu.tsx';

/** 用户可感知的动作 channel——它们的 invoke 失败必须有回显，禁 `.catch(() => {})`。
 * （TRAY_HIDE / TRAY_RESIZE 是窗口管线自检，失败不属于「用户动作失败」，不在射程。） */
const ACTION_CHANNELS_BANNED_SWALLOWS = [
  'TRAY_SHOW_MAIN).catch(() => {})',
  'TRAY_ENTER_LIGHTWEIGHT).catch(() => {})',
  'TRAY_QUIT).catch(() => {})',
] as const;

/** lockNow 的顺序语义（Med-1）：必须「await 成功 → 才 hide」。先 hide 再 await 的旧序在失败时
 * 连 notice 都无处显示。以 indexOf 顺序钉住——重排回去（hide 在 await 之前）即红。 */
const LOCKNOW_AWAIT_NEEDLE = 'await api.config.setPrivacyMode(true);';
const LOCKNOW_HIDE_NEEDLE = 'hide();';

describe('点击类失败必须可见', () => {
  it('生产 toast 不得把 Error.message/String(error) 作为用户详情直出', () => {
    const rawDetail = /toast\.(?:error|warning|info|success)\([^;]{0,240}(?:err|error)\.(?:message|toString)|toast\.(?:error|warning|info|success)\([^;]{0,240}String\((?:err|error)\)/s;
    const offenders = productionUiSources('ui/src')
      .filter((rel) => rawDetail.test(read(rel)))
      .map((rel) => rel);
    expect(offenders, 'raw Error 诊断不得进入用户 toast；请保留 console.error 并改用稳定 i18n 文案').toEqual([]);
  });

  it('托盘动作 channel 上不得再有静默吞错', () => {
    const src = read(TRAY_MENU);
    for (const needle of ACTION_CHANNELS_BANNED_SWALLOWS) {
      expect(
        src.includes(needle),
        `${TRAY_MENU} 出现 \`${needle}\` —— 动作失败又变回零反馈的「点击无反应」（W14）`,
      ).toBe(false);
    }
  });

  it('lockNow 必须「await 成功才 hide」——先关浮层再试锁定，失败时 notice 无处显示（Med-1）', () => {
    const src = read(TRAY_MENU);
    // 两个锚点必须取自**同一个区间**：awaitAt 曾在整个 TrayMenu.tsx 上 indexOf、hideAt 只在 lockNow
    // 区间内取，两者相减比较 ⇒ 只要 lockNow **之前**任何位置出现同形 await 串，`awaitAt < hideAt`
    // 就恒成立，而 lockNow 内真实的 hide-before-await 缺陷照样绿。
    const lockNowStart = src.indexOf('const lockNow');
    expect(lockNowStart, 'TrayMenu 里找不到 `const lockNow`——顺序判据失去取材面').toBeGreaterThan(-1);
    const lockNowEnd = src.indexOf('};', lockNowStart);
    expect(lockNowEnd, 'lockNow 区间右界 `};` 未找到——顺序判据失去取材面').toBeGreaterThan(lockNowStart);
    const region = src.slice(lockNowStart, lockNowEnd);
    const awaitAt = region.indexOf(LOCKNOW_AWAIT_NEEDLE);
    const hideAt = region.indexOf(LOCKNOW_HIDE_NEEDLE);
    expect(awaitAt, 'lockNow 里的 setPrivacyMode 调用形态变了（await 不在了？）').toBeGreaterThan(-1);
    expect(hideAt, 'lockNow 里没有 hide()——顺序判据失效，需同步更新').toBeGreaterThan(-1);
    expect(
      awaitAt < hideAt,
      'lockNow 的 hide() 又跑到了 await 之前：失败时浮层已收起、隐私态没进、notice 无处显示',
    ).toBe(true);
  });

  it('五个辅助语种的 actionFailed 都带双插值占位（i18n 零硬编码的落点）', () => {
    for (const lang of ['zh-CN', 'zh-TW', 'en-US', 'ru', 'fa']) {
      const rel = `ui/src/i18n/locales/auxiliary/${lang}.json`;
      const tray = JSON.parse(read(rel)).tray as Record<string, string>;
      expect(tray.actionFailed, `${rel} 缺 tray.actionFailed`).toBeTruthy();
      expect(
        tray.actionFailed.includes('{{action}}') && tray.actionFailed.includes('{{detail}}'),
        `${rel} 的 actionFailed 丢了插值占位，notice 会渲染出原始模板`,
      ).toBe(true);
    }
  });
});
