/**
 * 地区卡说明文案随 reverse 反转的渲染断言（真机 2026-07-20 §1.4 伴生项）。
 *
 * 旧实现恒显正向文案「你所在地区的流量直连，其余全部走代理」，开启回国后语义相反却不变 → 误导。
 * 渲染方式同 ReverseRoutingBadge.test.tsx：node 环境 + renderToStaticMarkup，i18n mock 成恒等。
 */
import { describe, it, expect, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { RegionRoutingConfig } from '@/contracts/types';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: "3rdParty", init: () => {} },
}));

const { GeoCard } = await import('./GeoCard');

function markup(routing: RegionRoutingConfig): string {
  return renderToStaticMarkup(
    <GeoCard regionRouting={routing} onChange={() => {}} />
  );
}

/** 取地区分流卡标题旁的说明。 */
function tipKeyOf(routing: RegionRoutingConfig): string | undefined {
  return markup(routing).match(/class="card-h card-h-info"[^>]*>[^<]*<button[^>]*data-tip="([^"]+)"/)?.[1];
}

describe('GeoCard 说明文案', () => {
  it('正向 → 正向语义文案', () => {
    expect(tipKeyOf({ enabled: true, region: 'cn', reverse: false })).toEqual(['rules.regionRoutingSub', 'rules.routingPriority'].join('\n\n'));
  });

  it('reverse=true → 切换到反向语义文案', () => {
    expect(tipKeyOf({ enabled: true, region: 'cn', reverse: true })).toEqual(['rules.regionRoutingSubReverse', 'rules.routingPriority'].join('\n\n'));
  });

  it('说明放在帮助按钮中，不占卡片正文', () => {
    const html = markup({ enabled: true, region: 'cn', reverse: false });
    expect(html).toMatch(/<button[^>]*data-tip="rules.backHomeTip"[^>]*data-tip-activate/);
    expect(html.replace(/<[^>]*>/g, '')).not.toMatch(/rules\.(backHomeTip|regionRoutingSub|routingPriority|priorityTip)/);
  });
});

describe('GeoCard 关态收起', () => {
  const on: RegionRoutingConfig = { enabled: true, region: 'cn', reverse: false };
  const off: RegionRoutingConfig = { enabled: false, region: 'cn', reverse: false };

  it('开 → 地区选择与「回国」都在', () => {
    const html = markup(on);
    expect(html).toContain('geo-region');
    expect(html).toMatch(/role="switch"[^>]*aria-label="rules.backHome"/);
  });

  it('关 → 二者都不渲染（不是 disabled，是不存在）', () => {
    // 变异守卫：删掉 `{enabled && (…)}` 包裹 → 两条断言都转红。
    const html = markup(off);
    expect(html).not.toContain('geo-region');
    expect(html).not.toContain('aria-label="rules.backHome"');
  });

  it('优先级流程条与关态无关，恒在（讲的是全局链，非地区分流参数）', () => {
    expect(markup(off)).toContain('rl-chain-flow');
  });
});
