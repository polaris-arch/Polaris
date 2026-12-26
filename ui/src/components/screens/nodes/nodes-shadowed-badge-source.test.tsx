import { describe, it, expect, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ServerConfig, UserConfig } from '@/contracts/types';
import type { MeshNodeRouteBadge } from '@/domain/mesh-route-badges';
import { DEMO_CONFIG } from '../../../../harness-fixture';

vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({
    t: (key: string, vars?: Record<string, unknown>) =>
      vars
        ? `${key}|${Object.entries(vars)
            .map(([k, v]) => `${k}=${String(v)}`)
            .join('|')}`
        : key,
    i18n: { language: 'zh-CN' },
  }),
}));

/** node 无 document，而部分模块加载期就要写 `<html dir/lang>` / portal 到 body。 */
(globalThis as unknown as { document: unknown }).document = {
  documentElement: { dir: '', lang: '', dataset: {}, getAttribute: () => null, setAttribute: () => {} },
  body: { nodeType: 1 },
};

const ts = (id: string, name: string): ServerConfig =>
  ({
    id,
    name,
    protocol: 'tailscale',
    address: '',
    port: 0,
    tailscaleSettings: {},
  }) as ServerConfig;

/**
 * 两个 tailnet **不相交**的 Tailscale 节点。
 *
 * 「不相交」这件事渲染端根本看不见 —— 真实前缀只存在于运行期观测地址里
 * （`ts-home` 观测到 `32.0.0.28` 的自建 tailnet、`ts-office` 观测到 `100.64.5.5` 的官方段），
 * 而 `ServerConfig` 上没有这个维度。故渲染端**无法**对这个形态给出正确答案，只能不画。
 */
const SERVERS = [ts('ts-home', '家里'), ts('ts-office', '公司')];

const firstFrame = async (): Promise<string> => {
  const config: UserConfig = {
    ...DEMO_CONFIG,
    servers: SERVERS,
    subscriptions: [],
    selectedServerId: 'ts-home',
    customRules: [],
    appRules: [],
  };
  const seed = { config, servers: SERVERS, selectedServerId: 'ts-home', rules: [] };
  const { useAppStore } = await import('@/store/app-store');
  useAppStore.setState(seed);
  // zustand 在服务端渲染下读初始态快照，只 setState 会对着空 store 渲染（同 initial-tab-first-frame）。
  Object.assign(useAppStore.getInitialState(), seed);
  const NodesScreen = (await import('./NodesScreen')).default;
  return renderToStaticMarkup(<NodesScreen />);
};

const occurrences = (src: string, needle: string): number => src.split(needle).length - 1;

it('桌面 Tailscale 卡保留协议标签，空传输摘要不留下占位 span', async () => {
  const html = await firstFrame();
  expect(occurrences(html, 'Tailscale')).toBeGreaterThanOrEqual(2);
  expect(html).not.toContain('nd-xfer');
  expect(html).not.toContain('mesh · wg');
});

const NAMES: ReadonlyMap<string, string> = new Map(SERVERS.map((s) => [s.id, s.name]));

const cardMarkup = async (badge: MeshNodeRouteBadge): Promise<string> => {
  const { NodeCard } = await import('./NodeCard');
  return renderToStaticMarkup(<NodeCard server={SERVERS[1]} meshRouteBadge={badge} serverNameById={NAMES} />);
};

describe('桌面节点卡的组网路由提示', () => {
  it('报告返回前不把两个不同的 tailnet 标为冲突', async () => {
    const html = await firstFrame();
    expect(occurrences(html, 'class="nd-card')).toBe(2);
    expect(html).not.toContain('nd-cap shadow');
  });

  it('明确区分无冲突和报告不可用', async () => {
    const clear = await cardMarkup({ kind: 'clear' });
    const unknown = await cardMarkup({ kind: 'unknown' });
    expect(clear).not.toContain('nd-cap shadow');
    expect(clear).not.toContain('nodes.meshRouteUnknown');
    expect(unknown).toContain('nodes.meshRouteUnknown');
    expect(unknown).not.toContain('nd-cap shadow');
  });

  it('已确认的冲突列出网段和节点名，保留不完整提示', async () => {
    const html = await cardMarkup({
      kind: 'blocked',
      blocks: [{ cidr: '10.0.0.0/24', byServerId: 'ts-home' }],
      incomplete: true,
    });
    expect(html).toContain('nd-cap shadow');
    expect(html).toContain('10.0.0.0/24');
    expect(html).toContain('家里');
    expect(html).toContain('nodes.meshRouteIncomplete');
  });

  it('已移除的节点不泄露内部标识', async () => {
    const html = await cardMarkup({
      kind: 'blocked',
      blocks: [{ cidr: '10.0.0.0/24', byServerId: 'missing-private-id' }],
      incomplete: false,
    });
    expect(html).toContain('settings.tun.meshEvidence.unknownNode');
    expect(html).not.toContain('missing-private-id');
  });
});
