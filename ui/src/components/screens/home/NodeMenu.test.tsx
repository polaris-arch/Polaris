import { beforeEach, describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { MeasurementProjection } from '@/contracts/measurement-display';
import type { ServerConfig } from '@/contracts/types';
import { MeasurementLabel } from '@/mobile/MeasurementLabel';
import type { NodeMenuProps } from './NodeMenu';

// Initial-render contract with actual React and grouping; no effect simulation.
// Stateful click/async publication/reopen coverage lives in the existing browser
// app-transactions suite, which mounts the complete production component.
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('@/mobile/SavedAutoSelectControls', () => ({ SavedAutoSelectControls: () => null }));
const measurements = vi.hoisted(() => ({
  servers: [] as ServerConfig[],
  projections: {} as Record<string, MeasurementProjection>,
  snapshot: null as null | { schedule: { state: string }; rows: Record<string, { nativeHttp: null }> },
  readError: false,
}));
vi.mock('@/store/app-store', () => ({ useAppStore: (pick: (state: unknown) => unknown) => pick({ config: { servers: measurements.servers } }) }));
vi.mock('@/store/use-latency-store', () => ({ useLatencyStore: (pick: (state: unknown) => unknown) => pick(measurements) }));
const speedTestStop = vi.hoisted(() => ({ current: null as null | { pending: boolean; run: () => void } }));
vi.mock('@/store/use-speed-test-run', () => ({ useStopSpeedTest: () => speedTestStop.current }));
vi.mock('../nodes/NdFlag', () => ({ flagCodeForName: () => null }));
vi.mock('@/components/FlagImg', () => ({ FlagImg: () => null }));
const { NodeMenu } = await import('./NodeMenu');
const props: NodeMenuProps = {
  open: true,
  servers: [{ id: 'node-a', name: 'Loop A', protocol: 'socks', address: '127.0.0.1', port: 1, subscriptionId: 'fixture' }],
  subscriptions: [{ id: 'fixture', name: 'Package loopback', url: 'https://fixture.invalid', autoUpdate: false, createdAt: '2026-01-01T00:00:00Z' }],
  selectedServerId: 'node-a', latencies: {}, blockDisabledReason: null,
  onPick: () => {}, onPickDirect: () => {}, onPickBlock: () => {}, onTestAll: () => {}, onManage: () => {},
};
beforeEach(() => {
  measurements.servers = props.servers;
  measurements.projections = {};
  measurements.snapshot = null;
  measurements.readError = false;
});
describe('NodeMenu initial render (not a browser lifecycle substitute)', () => {
  it('commits the selected group expanded without waiting for a passive effect', () => {
    const html = renderToStaticMarkup(<NodeMenu {...props} />);
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('role="option"');
    expect(html).toContain('Loop A');
  });
  it('includes a distant selected node in the first render without mounting the entire group', () => {
    const servers = Array.from({ length: 185 }, (_, index) => ({
      ...props.servers[0], id: `node-${index}`, name: `Loop ${index}`,
    }));
    const html = renderToStaticMarkup(<NodeMenu {...props} servers={servers} selectedServerId="node-184" />);
    expect(html).toContain('aria-selected="true"');
    expect(html).toContain('Loop 184');
    expect(html).not.toContain('>Loop 0<');
  });
  it('keeps unconfirmed selection collapsed instead of guessing a group', () => {
    const html = renderToStaticMarkup(<NodeMenu {...props} selectedServerId={null} />);
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain('role="option"');
  });
  it('places appended MASQUE nodes beside their numbered name family', () => {
    const servers = ['JP10', 'JP01', 'JP02', 'JP01-MASQUE'].map((name, index): NodeMenuProps['servers'][number] => ({
      ...props.servers[0], id: name, name, protocol: index === 3 ? 'masque-client' : 'vless',
    }));
    const html = renderToStaticMarkup(<NodeMenu {...props} servers={servers} selectedServerId="JP01" />);
    const positions = ['JP01', 'JP01-MASQUE', 'JP02', 'JP10'].map(name => html.indexOf(`>${name}<`));
    expect(positions.every(position => position >= 0)).toBe(true);
    expect(positions).toEqual([...positions].sort((a, b) => a - b));
    expect(servers.map(server => server.name)).toEqual(['JP10', 'JP01', 'JP02', 'JP01-MASQUE']);
  });
  it('turns "test all" into a stop action only while a batch runs', () => {
    const foot = () => renderToStaticMarkup(<NodeMenu {...props} testBusy />).split('class="nm-foot"')[1] ?? '';
    expect(foot()).toMatch(/<button[^>]*disabled=""[^>]*><span>nodes\.testAll</);
    speedTestStop.current = { pending: false, run: () => {} };
    expect(foot()).toMatch(/<button(?![^>]*disabled)[^>]*aria-label="nodes\.stopTest"[^>]*><span>common\.stop</);
    speedTestStop.current = { pending: true, run: () => {} };
    expect(foot()).toMatch(/<button[^>]*disabled=""[^>]*aria-label="nodes\.stopTest"/);
    speedTestStop.current = null;
  });
  it('retains the closed target identity for the parent aria-controls', () => {
    const html = renderToStaticMarkup(<NodeMenu {...props} open={false} />);
    expect(html).toContain('id="node-menu"');
    expect(html).toContain('role="listbox"');
    expect(html).toContain('hidden=""');
    expect(html).not.toContain('ns-grp');
  });
  it('shows pending only for the matching manual targets or native pending rows', () => {
    const servers = [...props.servers, ...['B', 'C'].map(name => ({ ...props.servers[0], id: 'node-' + name.toLowerCase(), name }))];
    measurements.servers = servers;
    measurements.projections = { 'node-b': { state: 'success', latency: 9999 }, 'node-c': { state: 'failed' } };
    measurements.snapshot = { schedule: { state: 'disabled' }, rows: { 'node-a': { nativeHttp: null } } };
    const html = renderToStaticMarkup(<NodeMenu {...props} servers={servers} testingTargets={new Set(['node-b'])} testBusy />);
    const rows = [...html.matchAll(/<button[^>]+role="option"[^>]*>(.*?)<\/button>/g)].map(match => match[1]);
    expect(rows.filter(row => row.includes('data-measurement-state="pending"'))).toHaveLength(2);
    expect(rows.find(row => row.includes('>Loop A<'))).toContain('>mobileHome.latencyChecking</span>');
    expect(rows.find(row => row.includes('>B<'))).not.toContain('9999 ms');
    expect(rows.find(row => row.includes('>C<'))).toContain('data-measurement-state="failed"');
    expect(renderToStaticMarkup(<MeasurementLabel serverId="node-a" />)).toContain('data-measurement-state="unmeasured"');
    const networkBusy = renderToStaticMarkup(<NodeMenu {...props} servers={servers} testBusy />);
    expect(networkBusy).toContain('>9999 ms</span>');
    expect(networkBusy.match(/data-measurement-state="pending"/g)).toHaveLength(1);
    const changed = [{ ...servers[0], address: 'staged.invalid' }, ...servers.slice(1)];
    expect(renderToStaticMarkup(<NodeMenu {...props} servers={changed} />)).not.toContain('data-measurement-state="pending"');
    const notNodes = renderToStaticMarkup(<NodeMenu {...props} selectedServerId="__direct__" testingTargets={new Set(['__direct__', '__block__'])} />);
    expect(notNodes).not.toContain('data-measurement-state=');
  });
});
