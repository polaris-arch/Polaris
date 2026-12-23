import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { FieldRenderer, type FieldSpec } from './FieldSpec';

vi.mock('react-i18next', async (importOriginal) => ({
  ...await importOriginal<typeof import('react-i18next')>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));
await (await import('@/i18n')).i18nReady;

const SPEC: FieldSpec = {
  t: 'switch',
  k: 'example',
  label: 'wg.alwaysRoute',
  hint: 'wg.alwaysRouteHint',
  disabledHint: 'meshInbound.pendingApply',
};

/** 确定性 t 返回键名；不依赖全局 i18n 是否已初始化，译文完整性由 i18n coverage 负责。 */
const render = (spec: FieldSpec, value: unknown = false) =>
  renderToStaticMarkup(<FieldRenderer spec={spec} value={value as never} onChange={() => {}} />);

describe('switch 禁用态：可见但不可写，且说明为什么', () => {
  it('自检：常态（未禁用）确实渲染出一个可用开关 + 常态 hint —— 阴性对照', () => {
    const html = render(SPEC);
    expect(html).toContain('role="switch"');
    expect(html).not.toContain('disabled');
    expect(html).toContain('wg.alwaysRouteHint');
    expect(html).not.toContain('meshInbound.pendingApply');
  });

  it('不变式1+2：禁用时仍然渲染，且带原生 disabled（onChange 结构上不可达）', () => {
    // 牙：把 `disabled={off}` 删掉 → 开关可点 → 红。
    const html = render({ ...SPEC, disabled: true });
    expect(html).toContain('role="switch"');
    expect(html).toContain('disabled');
    // 「可见」= 标签还在。若哪天有人改回 `when` 那种整条滤掉的写法，标签会一起消失。
    expect(html).toContain('wg.alwaysRoute');
  });

  it('不变式3：禁用时信息提示换成「为什么不能开」，常态说明不再显示', () => {
    // 牙：把 hint 的三元换成恒取 spec.hint → 用户读到的是一条拨不动的开关「拨动后会怎样」→ 红。
    const html = render({ ...SPEC, disabled: true });
    expect(html).toContain('meshInbound.pendingApply');
    expect(html).not.toContain('wg.alwaysRouteHint');
  });

  it('禁用但没给 disabledHint → 退回常态 hint（不留空白，也不吞掉说明）', () => {
    const { disabledHint: _k, ...noDisabledHint } = SPEC as Extract<
      FieldSpec,
      { t: 'switch' }
    >;
    const html = render({ ...noDisabledHint, disabled: true });
    expect(html).toContain('disabled');
    expect(html).toContain('wg.alwaysRouteHint');
  });

  it('禁用与「开/关」正交：已开启的开关被禁用时，aria-checked 仍如实报 true', () => {
    // 已保存的值在不可编辑时仍需正确显示。
    // 界面必须如实显示「它现在是开的、而你不能改」，不能假装是关的。
    const html = render({ ...SPEC, disabled: true }, true);
    expect(html).toContain('aria-checked="true"');
    expect(html).toContain('disabled');
    expect(html).toContain('class="warn-line"');
  });
});
