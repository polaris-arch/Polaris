import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { NetworkProfile, UserConfig } from '@/contracts/types';
import i18n, { i18nReady } from '@/i18n';

const probe = vi.hoisted(() => ({
  config: null as UserConfig | null,
  loading: false,
}));

vi.mock('@/components/screens/settings/use-config', () => ({
  useConfig: () => ({
    config: probe.config,
    loading: probe.loading,
    error: null,
    update: () => Promise.resolve(),
    reload: () => Promise.resolve(),
  }),
}));
const { NetworkProfileFormPanel } = await import('./NetworkProfileFormPanel');

beforeAll(async () => {
  await i18nReady;
  await i18n.changeLanguage('en-US');
});

const PROFILE: NetworkProfile = {
  id: 'np-1',
  name: 'Office',
  enabled: true,
  match: { ssids: [' Office Wi-Fi ', '  '] },
};

beforeEach(() => {
  probe.config = { networkProfiles: [PROFILE] } as unknown as UserConfig;
  probe.loading = false;
});

const en = (key: string, vars?: Record<string, unknown>): string => i18n.t(key, vars ?? {}) as string;
const esc = (s: string): string => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;');
describe('network profile editor', () => {
  it('presents one literal Wi-Fi list with help and retains exact saved values', () => {
    const html = renderToStaticMarkup(<NetworkProfileFormPanel instanceId="f1" profileId="np-1" />);
    expect(html).toContain('data-list-editor="mnp-ssids"');
    expect(html).toContain('value=" Office Wi-Fi "');
    expect(html).toContain('value="  "');
    expect(html).toContain(esc(en('common.viewDetails', { title: en('rules.networkProfile.ssids') })));
    expect(html).not.toContain('m-form-seg');
    expect(html).not.toContain(esc(en('common.bulkImport')));
  });

  it('keeps an existing DNS-only profile editable with its original display name', () => {
    const legacy = { ...PROFILE, match: {} };
    probe.config = { networkProfiles: [legacy] } as UserConfig;
    const html = renderToStaticMarkup(<NetworkProfileFormPanel instanceId="f2" profileId={legacy.id} />);
    expect(html).toContain(esc(en('rules.networkProfile.editTitle')));
    expect(html).toContain('value="Office"');
    expect(html).toContain(esc(en('mobileRules.networkProfile.listEmpty')));
  });
});

describe('④ 读取态', () => {
  it('读失败 ⇒ 说清楚 + 重试，且不画表单（空表一提交会覆盖盘上全部场景）', () => {
    probe.config = null;
    const html = renderToStaticMarkup(<NetworkProfileFormPanel instanceId="f5" />);
    expect(html).toContain(esc(en('common.configLoadFail')));
    expect(html).toContain(`>${esc(en('common.retry'))}</button>`);
    expect(html).not.toContain('mnp-ssids');
  });

  it('加载中 ⇒ 加载中，不给重试', () => {
    probe.config = null;
    probe.loading = true;
    const html = renderToStaticMarkup(<NetworkProfileFormPanel instanceId="f6" />);
    expect(html).toContain(esc(en('common.loading')));
    expect(html).not.toContain(`>${esc(en('common.retry'))}</button>`);
  });

  it('编辑的场景已被删 ⇒ 说「已被删除」，不悄悄变成新建', () => {
    const html = renderToStaticMarkup(<NetworkProfileFormPanel instanceId="f7" profileId="np-gone" />);
    expect(html).toContain(esc(en('rules.networkProfile.missing')));
    expect(html).not.toContain('mnp-ssids');
  });
});
