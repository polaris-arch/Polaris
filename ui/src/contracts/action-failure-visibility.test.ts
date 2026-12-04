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
