import { isValidElement, type ComponentProps, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, expect, it, vi } from 'vitest';
import type { DnsConfig, UserConfig } from '@/contracts/types';
import { DEMO_CONFIG } from '../../../../harness-fixture';

type SwitchProps = ComponentProps<typeof import('./Primitives').Switch>;
const platform = vi.hoisted(() => ({ value: undefined as string | undefined }));
const controls = vi.hoisted((): SwitchProps[] => []);
const resourceFixture = vi.hoisted(() => ({ config: undefined as UserConfig | undefined }));
vi.mock('./use-config', () => ({
  useConfig: () => ({ config: resourceFixture.config, loading: false, error: null, update: vi.fn() }),
}));
vi.mock('../../dialogs/Modal', async (original) => {
  const actual = await original<typeof import('../../dialogs/Modal')>();
  return {
    ...actual,
    Modal: ({ children }: { children: ReactNode }) => (
      <actual.ModalContext.Provider value={{ cselCloseRef: { current: null } }}>
        {children}
      </actual.ModalContext.Provider>
    ),
  };
});
vi.mock('./settings-logic', async (original) => ({
  ...await original<typeof import('./settings-logic')>(),
  shellPlatformFromDataOs: () => platform.value,
}));
vi.mock('./Primitives', async (original) => {
  const actual = await original<typeof import('./Primitives')>();
  return {
    ...actual,
    SetRow: (props: ComponentProps<typeof actual.SetRow>) => {
      // Other rows contain browser portal editors, outside this switch's contract.
      if (props.label !== 'settings.advanced.takeoverSystemDns') return null;
      if (!isValidElement<SwitchProps>(props.children) || props.children.type !== actual.Switch) {
        throw new Error('HOST_DNS_SWITCH_MISSING');
      }
      controls.push(props.children.props);
      return <actual.SetRow {...props} />;
    },
  };
});
vi.mock('react-i18next', async (original) => ({
  ...await original<typeof import('react-i18next')>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));
await (await import('@/i18n')).i18nReady;
const { default: SettingsDns } = await import('./SettingsDns');
const { DnsGroupDialog, DnsServerDialog } = await import('../../dialogs/DnsResourceDialog');
const { DnsGroupFormPanel, DnsServerFormPanel } = await import('@/mobile/forms/DnsResourceFormPanel');

beforeEach(() => { platform.value = undefined; controls.length = 0; resourceFixture.config = undefined; });
it.each([
  { os: 'win', mode: 'tun' },
  { os: 'win', mode: 'systemProxy' },
  { os: 'mac', mode: 'tun' },
  { os: 'mac', mode: 'systemProxy' },
  { os: 'lin', mode: 'tun' },
  { os: 'lin', mode: 'manual' },
  { os: undefined, mode: 'tun' },
] satisfies Array<{ os: string | undefined; mode: UserConfig['proxyModeType'] }>)('system DNS takeover on $os in $mode', ({ os, mode }) => {
  platform.value = os;
  const update = vi.fn(async () => {});
  const dns: DnsConfig = {
    domesticDns: 'https://223.5.5.5/dns-query', foreignDns: 'https://1.1.1.1/dns-query',
    enableFakeIp: true, takeoverSystemDns: true,
  };
  const config: UserConfig = { ...DEMO_CONFIG, proxyModeType: mode, dnsConfig: dns };
  // A real renderer installs the dispatcher used by external Zustand modules too.
  // Capture the real Switch's props while rendering the actual row and control.
  const html = renderToStaticMarkup(<SettingsDns config={config} update={update} section="runtime" />);
  if (os === 'win') {
    expect(html).not.toContain('settings.advanced.takeoverSystemDns');
    expect(controls).toHaveLength(0);
    expect(update).not.toHaveBeenCalled();
    return;
  }
  expect(controls).toHaveLength(1);
  const [control] = controls;
  if (!control) throw new Error('HOST_DNS_SWITCH_MISSING');
  expect(control.checked).toBe(true);
  expect(control.disabled).toBeUndefined();
  expect(control.ineffective).toBe(mode !== 'tun');
  control.onChange(false);
  expect(update).toHaveBeenCalledWith({ dnsConfig: { ...dns, takeoverSystemDns: false } });
  if (mode === 'tun') {
    expect(html).not.toContain('settings.tun.requiresTun');
  } else {
    expect(html).toContain('>settings.tun.requiresTun</span>');
    expect(control.describedBy).toBeTruthy();
  }
});

it('shows Bootstrap outbound as a fixed value on both editors', () => {
  resourceFixture.config = {
    ...DEMO_CONFIG,
    dnsServers: [{
      id: 'builtin-bootstrap', name: 'Bootstrap', type: 'https', enabled: true,
      endpoint: { host: '1.1.1.1', port: 443, path: '/dns-query' }, outbound: { type: 'direct' },
    }],
  };
  for (const form of [
    <DnsServerDialog instanceId="host-dns" serverId="builtin-bootstrap" />,
    <DnsServerFormPanel instanceId="mobile-dns" serverId="builtin-bootstrap" />,
  ]) {
    const html = renderToStaticMarkup(form);
    expect(html).toContain('>settings.dns.outboundDirect</span>');
    expect(html).toContain('>settings.dns.bootstrapDirectOnly<');
    expect(html).not.toContain('aria-label="settings.dns.serverOutbound"');
    expect(html).not.toContain('id="mdsf-outbound"');
  }
  const desktop = renderToStaticMarkup(<DnsServerDialog instanceId="host-new" />);
  expect(desktop).toMatch(/<button type="button" class="csel-trigger" aria-haspopup="listbox" aria-expanded="false" aria-label="settings.dns.serverOutbound"/);
  const mobile = renderToStaticMarkup(<DnsServerFormPanel instanceId="mobile-new" />);
  expect(mobile).toContain('>settings.dns.outboundCurrentExit<');
  expect(mobile).toContain('id="mdsf-outbound"');
});

it('keeps a missing member and race degradation visible while offering group mode help on demand', () => {
  resourceFixture.config = {
    ...DEMO_CONFIG,
    dnsServers: [{ id: 'live', name: 'Live', type: 'local', enabled: true, outbound: { type: 'direct' } }],
    dnsServerGroups: [{ id: 'race', name: 'Race', mode: 'race', members: ['live', 'missing'], enabled: true }],
  };
  for (const form of [
    <DnsGroupDialog instanceId="host-group" groupId="race" />,
    <DnsGroupFormPanel instanceId="mobile-group" groupId="race" />,
  ]) {
    const html = renderToStaticMarkup(form);
    expect(html).toContain('>settings.dns.groupRaceDegraded<');
    expect(html).toContain('rules.dnsActionUnavailable');
    expect(html).toContain('aria-label="common.viewDetails"');
    expect(html).not.toContain('>settings.dns.groupRaceDesc<');
  }
});
