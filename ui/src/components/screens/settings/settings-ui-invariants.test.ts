/**
 * Settings UI 治理门。
 *
 * 这里守的是页面级规则，而不是某个页面当下的像素：
 *  1. 下拉只能经共享 Select → Csel，禁止重新引入系统原生弹层；
 *  2. 设置项与从属内容只能用语义分组组件组织，页面不得靠内联边框补缝；
 *  3. 静态帮助统一进入标题旁信息提示，常驻 desc 只承载当前状态/警告/动作。
 *  4. 设置页标题与短说明保持同行，说明文案不以句号制造段落感。
 */
import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';

const here = fileURLToPath(new URL('.', import.meta.url));
const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
const stripComments = (source: string) =>
  source.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');

const settingScreens = readdirSync(here)
  .filter((name) => /^Settings.+\.tsx$/.test(name) && !IS_TEST_ONLY_MODULE.test(name))
  .map((name) => ({ name, source: stripComments(read(`./${name}`)) }));

describe('Settings UI 使用统一组件与语义分组', () => {
  it('所有设置页都不直接渲染原生 select', () => {
    for (const { name, source } of settingScreens) {
      expect(source, `${name} 重新引入了系统原生下拉`).not.toMatch(/<\/?select\b/);
    }
  });

  it('页面不以内联上下边框拼装设置分组', () => {
    for (const { name, source } of settingScreens) {
      expect(source, `${name} 使用了内联 borderTop/borderBottom`).not.toMatch(
        /\bborder(?:Top|Bottom)\s*:/,
      );
      expect(source, `${name} 使用了 border: 0 局部消线`).not.toMatch(/\bborder\s*:\s*0\b/);
    }
  });

  it('可见标签与无障碍名称不写死自然语言', () => {
    const technicalNames = new Set(['MTU', 'CIDR', 'MAC', 'FakeIP', 'DoH URL']);
    const violations: string[] = [];
    for (const { name, source } of settingScreens) {
      for (const match of source.matchAll(/\b(?:label|aria-label|ariaLabel)="([^"]+)"/g)) {
        if (!technicalNames.has(match[1])) violations.push(`${name}: ${match[1]}`);
      }
    }
    expect(violations, '自然语言应来自 locale；这里只允许跨语言同形的技术名').toEqual([]);
  });

  it('开关行只常驻简短名称，复杂说明统一进入信息提示', () => {
    const violations: string[] = [];
    for (const { name, source } of settingScreens) {
      // The conditional Windows warning is covered by actual platform render cases.
      // All other switch rows still reject permanently expanded static explanations.
      const copy = name === 'SettingsTun.tsx'
        ? source.replace(/<SetRow\s+id="set-strict-route"[\s\S]*?<\/SetRow>/, '') : source;
      if (/<SetRow\b[^>]*\bdesc=\{[^}]+\}[^>]*>\s*(?:\{\/\*[\s\S]*?\*\/\}\s*)?<Switch/.test(copy))
        violations.push(name);
    }
    expect(violations, '开关行仍永久铺开说明，应改用 SetRow tip').toEqual([]);
  });

  it('折叠清单的静态说明也使用 Fold tip，不在内容区铺 fld-hint', () => {
    for (const { name, source } of settingScreens) {
      expect(source, `${name} 的折叠清单仍在内容区常驻静态说明`).not.toContain('fld-hint');
    }
  });
});
