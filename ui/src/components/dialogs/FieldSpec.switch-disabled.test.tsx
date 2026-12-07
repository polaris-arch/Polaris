/**
 * `FieldSpec` switch 的禁用态 —— 「可见但禁用 + 说明为什么」这条形态的门。
 *
 * # 为什么这道门是**渲染门**（本仓少数几道之一）
 *
 * vitest 是 `environment:'node'`、无 jsdom，但 `renderToStaticMarkup` 只要 React 本身，不需要 DOM
 * （既有先例：`components/screens/settings/terminal-env-and-fold.test.tsx`）。所以「开关渲染出来没有」
 * 「带没带 `disabled`」「hint 换没换」这三件事是**能真测的**，不必退化成源码 grep。
 * 测不到的是几何与交互（真机才有）——本门不碰那两样。
 *
 * # 守什么
 *
 * WARP 的 System 接入模式不能开启（WARP 走 system 内核接口会与主 TUN 抢 utun ⇒
 * `Connect: resource busy` FATAL，真机实证见 `domain/warp.ts`）。专用 WARP 表单只展示适用字段，
 * 因此不渲染这一项；通用 WireGuard 编辑器仍可能打开 WARP 存量配置，必须展示禁用项并解释原因。
 *
 * 三条不变式：
 *  1. 禁用的开关**仍然渲染**（可见），不是被滤掉；
 *  2. 它带原生 `disabled` ⇒ 点击事件根本不派发 ⇒ `onChange` 结构上不可达（不是「拦得住就好」）；
 *  3. 禁用时显示的是**为什么不能开**，不是那条描述「开启后会怎样」的常态 hint。
 *
 * # 抓不到什么
 *
 *  - `.swt:disabled` 的视觉（不透明度/光标）—— CSS 不在渲染射程内，真机看。
 *  - `WgDialog` 本体在 node 环境 import 即炸（`document is not defined`）；下面第二组改测零 React 的
 *    `wgSpec()` / `warpAdvancedSpec()` 返回值。
 */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { FieldRenderer, type FieldSpec, type FormValues } from './FieldSpec';
import { wgSpec } from './wg-spec';
import { desktopMeshFields } from './mesh-form-layout';
import { warpAdvancedSpec } from './warp-spec';
import { WARP_ENDPOINT_DOMAIN } from '@/domain/warp';

vi.mock('react-i18next', async (importOriginal) => ({
  ...await importOriginal<typeof import('react-i18next')>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));
await (await import('@/i18n')).i18nReady;

const SPEC: FieldSpec = {
  t: 'switch',
  k: 'reverseMesh',
  label: 'wg.reverseMesh',
  hint: 'wg.reverseMeshHint',
  disabledHint: 'wg.reverseMeshWarp',
};

/** 确定性 t 返回键名；不依赖全局 i18n 是否已初始化，译文完整性由 i18n coverage 负责。 */
const render = (spec: FieldSpec, value: unknown = false) =>
  renderToStaticMarkup(<FieldRenderer spec={spec} value={value as never} onChange={() => {}} />);

describe('switch 禁用态：可见但不可写，且说明为什么', () => {
  it('自检：常态（未禁用）确实渲染出一个可用开关 + 常态 hint —— 阴性对照', () => {
    const html = render(SPEC);
    expect(html).toContain('role="switch"');
    expect(html).not.toContain('disabled');
    expect(html).toContain('wg.reverseMeshHint');
    expect(html).not.toContain('wg.reverseMeshWarp');
  });

  it('不变式1+2：禁用时仍然渲染，且带原生 disabled（onChange 结构上不可达）', () => {
    // 牙：把 `disabled={off}` 删掉 → 开关可点 → 红。
    const html = render({ ...SPEC, disabled: true });
    expect(html).toContain('role="switch"');
    expect(html).toContain('disabled');
    // 「可见」= 标签还在。若哪天有人改回 `when` 那种整条滤掉的写法，标签会一起消失。
    expect(html).toContain('wg.reverseMesh');
  });

  it('不变式3：禁用时信息提示换成「为什么不能开」，常态说明不再显示', () => {
    // 牙：把 hint 的三元换成恒取 spec.hint → 用户读到的是一条拨不动的开关「拨动后会怎样」→ 红。
    const html = render({ ...SPEC, disabled: true });
    expect(html).toContain('wg.reverseMeshWarp');
    expect(html).not.toContain('wg.reverseMeshHint');
  });

  it('禁用但没给 disabledHint → 退回常态 hint（不留空白，也不吞掉说明）', () => {
    const { disabledHint: _k, ...noDisabledHint } = SPEC as Extract<
      FieldSpec,
      { t: 'switch' }
    >;
    const html = render({ ...noDisabledHint, disabled: true });
    expect(html).toContain('disabled');
    expect(html).toContain('wg.reverseMeshHint');
  });

  it('禁用与「开/关」正交：已开启的开关被禁用时，aria-checked 仍如实报 true', () => {
    // 通用 WireGuard 编辑器遇到存量 reverseMesh:true 的 WARP 节点时就是这一态 ——
    // 界面必须如实显示「它现在是开的、而你不能改」，不能假装是关的。
    const html = render({ ...SPEC, disabled: true }, true);
    expect(html).toContain('aria-checked="true"');
    expect(html).toContain('disabled');
    expect(html).toContain('class="warn-line"');
  });

  it('桌面组网开关仅在受支持系统的 TUN 可操作，且保留已保存的 Windows 选项', () => {
    for (const field of ['reverseMesh', 'sysIface'] as const) {
      const specs = [{ ...SPEC, k: field, disabled: false }];
      for (const platform of ['mac', 'lin', 'win'] as const) {
        if (platform === 'win' && field === 'reverseMesh') {
          expect(desktopMeshFields(specs, platform, 'tun', false, field)).toHaveLength(0);
          const [saved] = desktopMeshFields(specs, platform, 'tun', true, field);
          expect(saved).toMatchObject({ disabled: true, disabledHint: 'meshInbound.systemInterfaceSavedWindows' });
          continue;
        }
        for (const [mode, reason] of [
          ['systemProxy', 'meshInbound.systemInterfaceSavedProxy'],
          ['manual', 'meshInbound.systemInterfaceSavedManual'],
        ] as const) {
          const [saved] = desktopMeshFields(specs, platform, mode, true, field);
          const html = render(saved, true);
          expect(html).toContain('aria-checked="true"');
          expect(html).toContain('aria-describedby=');
          expect(html).toContain('disabled');
          expect(html).toContain('class="warn-line"');
          expect(html).toContain(reason);
          expect(desktopMeshFields(specs, platform, mode, false, field)[0]).toMatchObject({
            disabled: true,
            disabledHint: 'meshInbound.systemInterfaceTunOnly',
          });
        }
        expect(desktopMeshFields(specs, platform, 'tun', true, field)).toBe(specs);
      }
    }
  });
});

/**
 * 两张表单的 `reverseMesh` 职责边界 —— 直接看生产字段表的返回值。
 *
 * 这道门同时防两种回退：把不适用项重新塞进 WARP 专用表单（WARP 的全部字段都来自
 * `warpAdvancedSpec`），以及让通用 WG 编辑器里的 WARP 开关恢复可写或重新被隐藏。
 * 渲染面由上面一组与 `mobile/forms/mesh-forms.test.tsx` 补上。
 */
describe('reverseMesh 表单边界：WARP 专用表单省略，通用 WG 可见但禁用', () => {
  const reverseMesh = (draft: FormValues) => {
    const entry = wgSpec(draft, undefined, [], []).find((f) => f.k === 'reverseMesh');
    if (entry?.t !== 'switch') throw new Error('通用 WG 表单里没有 reverseMesh 开关');
    return entry;
  };

  it('WARP 专用表单不展示不适用的 reverseMesh 项', () => {
    expect(warpAdvancedSpec([], '', []).map((f) => f.k)).not.toContain('reverseMesh');
  });

  it('WG：按 WARP 判据禁用（不是写死 true —— 普通 WG 节点必须还能开）', () => {
    expect(reverseMesh({ address: `engage.${WARP_ENDPOINT_DOMAIN}` }).disabled).toBe(true);
    expect(reverseMesh({ address: '203.0.113.7' }).disabled).toBe(false);
  });

  it('WG 不得再用 when 把它整条隐掉', () => {
    expect('when' in reverseMesh({ address: `engage.${WARP_ENDPOINT_DOMAIN}` })).toBe(false);
  });
});
