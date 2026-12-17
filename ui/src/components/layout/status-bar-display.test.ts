import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { ProxyStatus, UserConfig } from '@/contracts/types';
import StatusBar from './StatusBar';
import {
  resolveStatusBarExitIp,
  resolveStatusBarLatencyText,
  resolveStatusBarNodeName,
  resolveStatusBarStatusPresentation,
  shouldShowStatusBarLatency,
} from './status-bar-display';

const exitFixture = vi.hoisted(() => ({
  proxyStatus: null as ProxyStatus | null,
  config: null as UserConfig | null,
  selectedServerId: 'b' as string | null,
  servers: [{ id: 'a', name: 'Fixture A' }, { id: 'b', name: 'Fixture B' }],
}));

vi.mock('@/store/app-store', () => ({
  useAppStore: (select: (state: typeof exitFixture) => unknown) => select(exitFixture),
  useEffectiveConfig: (select: (config: UserConfig | null) => unknown = config => config) => select(exitFixture.config),
}));

vi.mock('@/store/use-latency-store', async importOriginal => ({
  ...await importOriginal<typeof import('@/store/use-latency-store')>(),
  useLatencyStore: (select: (state: {
    currentProjections: Record<string, { state: 'success'; latency: number; measuredAt?: number }>;
  }) => unknown) => select({ currentProjections: {
    a: { state: 'success', latency: 24, measuredAt: 1 },
    b: { state: 'success', latency: 93 },
  } }),
}));

vi.mock('react-i18next', async importOriginal => ({
  ...await importOriginal<typeof import('react-i18next')>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en-US' } }),
}));

it('keeps the status bar on the runtime exit until the saved switch is confirmed', () => {
  const render = () => renderToStaticMarkup(createElement(StatusBar));
  exitFixture.config = { proxyModeType: 'tun', selectedServerId: 'b', servers: exitFixture.servers } as UserConfig;
  exitFixture.proxyStatus = { running: true, actualServerId: 'a' } as ProxyStatus;
  expect(render()).toMatch(/Fixture A[\s\S]*id="sb-lat" class="[^"]* fast" style="opacity:0.45"[\s\S]*24 ms/);

  exitFixture.proxyStatus = { running: true, actualServerId: 'b' } as ProxyStatus;
  expect(render()).toMatch(/Fixture B[\s\S]*id="sb-lat" class="[^"]* mid"[^>]*>[\s\S]*93 ms/);

  exitFixture.proxyStatus = { running: true, actualServerId: '__block__' } as ProxyStatus;
  expect(render()).toContain('class="act-block-txt">home.routingBlock</span>');

  exitFixture.proxyStatus = { running: true, actualServerId: null } as ProxyStatus;
  expect(render()).toContain('autoSelect.pendingNode');

  exitFixture.proxyStatus = { running: false } as ProxyStatus;
  expect(render()).toMatch(/Fixture B[\s\S]*id="sb-lat"[^>]*>—<\/span>/);

  exitFixture.config = { ...exitFixture.config, selectionIntent: { mode: 'auto', scope: 'global' }, autoSelectEnabled: true };
  expect(render()).toContain('autoSelect.pendingNode');
  exitFixture.config = null;
  exitFixture.proxyStatus = null;
  exitFixture.selectedServerId = null;
  exitFixture.servers = [];
  expect(render()).toContain('home.plsConfigServer');
});

describe('resolveStatusBarNodeName', () => {
  it('直连选中 → 显「直连」标签，不看是否有 currentServer', () => {
    expect(resolveStatusBarNodeName(true, undefined, '直连', '请先配置服务器')).toBe('直连');
    expect(resolveStatusBarNodeName(true, '香港 01', '直连', '请先配置服务器')).toBe('直连');
  });

  it('非直连 + 有节点 → 节点名（不随连接态切换成"未连接"）', () => {
    expect(resolveStatusBarNodeName(false, '香港 01', '直连', '请先配置服务器')).toBe('香港 01');
  });

  it('非直连 + 无节点 → 占位符，而非重复的"未连接"状态文案', () => {
    expect(resolveStatusBarNodeName(false, undefined, '直连', '请先配置服务器')).toBe(
      '请先配置服务器'
    );
  });

  /**
   * 阻断选中 → 显「阻断」，**不得**落到占位符。
   *
   * 这是「不能谎报」的核心一条：哨兵不是节点 id ⇒ serverName 恒 undefined ⇒ 漏判就会显示
   * 「请先配置服务器」，而用户明明选了一个有效出口且核在跑。
   * 变异锁：删掉 `if (blockSelected) return blockLabel` → 转红。
   */
  it('阻断选中 → 显「阻断」，不落占位符', () => {
    expect(resolveStatusBarNodeName(false, undefined, '直连', '请先配置服务器', true, '阻断')).toBe(
      '阻断'
    );
  });

  /**
   * 阻断**不得**被显示成「直连」—— 两者都是哨兵出口，合并判据会让状态栏把「流量全丢」
   * 说成「本机直连」，是最坏的一种谎报。
   */
  it('阻断与直连不得互相冒充', () => {
    expect(resolveStatusBarNodeName(false, undefined, '直连', '占位', true, '阻断')).not.toBe(
      '直连'
    );
    // direct 优先级在前：两个标志同真时（不该发生）显直连，但绝不能显占位符。
    expect(resolveStatusBarNodeName(true, undefined, '直连', '占位', true, '阻断')).toBe('直连');
  });

  /** 两个哨兵都不选时，新增的两个尾参默认值不得改变原有三条口径（回归保护）。 */
  it('尾参缺省时行为与改造前一致', () => {
    expect(resolveStatusBarNodeName(false, '香港 01', '直连', '占位')).toBe('香港 01');
    expect(resolveStatusBarNodeName(false, undefined, '直连', '占位')).toBe('占位');
  });
});

describe('resolveStatusBarLatencyText', () => {
  it('断开时恒 "—"，即便延迟值残留（不清空旧值也不能显示）', () => {
    expect(resolveStatusBarLatencyText(false, 86)).toBe('—');
    expect(resolveStatusBarLatencyText(false, null)).toBe('—');
    expect(resolveStatusBarLatencyText(false, undefined)).toBe('—');
  });

  it('连接 + 有效延迟 → "N ms"', () => {
    expect(resolveStatusBarLatencyText(true, 86)).toBe('86 ms');
  });

  it('连接 + 未测/超时 → "—"', () => {
    expect(resolveStatusBarLatencyText(true, null)).toBe('—');
    expect(resolveStatusBarLatencyText(true, undefined)).toBe('—');
  });
});

describe('shouldShowStatusBarLatency', () => {
  it('只有语义态为已连接时展示历史测速值', () => {
    expect(shouldShowStatusBarLatency('connected')).toBe(true);
    for (const status of [
      'starting',
      'stopping',
      'proxy-unavailable',
      'disconnected',
      'waiting-for-network',
      'takeover-degraded',
      'exit-blocked',
      'exit-unreachable',
    ] as const) {
      expect(shouldShowStatusBarLatency(status)).toBe(false);
    }
  });
});

describe('resolveStatusBarStatusPresentation', () => {
  it('故障层级使用结构化色阶与 i18n key，不携带用户语言字面量', () => {
    expect(resolveStatusBarStatusPresentation('connected')).toEqual({
      tone: 'ok',
      labelKey: 'home.statusConnected',
    });
    expect(resolveStatusBarStatusPresentation('waiting-for-network')).toEqual({
      tone: 'warn',
      labelKey: 'home.statusWaitingForNetwork',
    });
    expect(resolveStatusBarStatusPresentation('exit-unreachable')).toEqual({
      tone: 'warn',
      labelKey: 'home.statusExitUnreachable',
      hintKey: 'home.proxyExitUnavailableHint',
    });
    expect(resolveStatusBarStatusPresentation('proxy-unavailable')).toEqual({
      tone: 'err',
      labelKey: 'home.statusProxyUnavailable',
      hintKey: 'home.statusProxyUnavailableHint',
    });
  });
});

describe('resolveStatusBarExitIp', () => {
  it('连接态只认代理 IP，不回落本地 IP（探测中不得把本地 IP 当出口展示）', () => {
    expect(resolveStatusBarExitIp(true, '203.0.113.1', '198.51.100.1')).toBe('203.0.113.1');
    expect(resolveStatusBarExitIp(true, undefined, '198.51.100.1')).toBe('—');
  });

  it('未连接态只认本地 IP，不回落代理 IP', () => {
    expect(resolveStatusBarExitIp(false, '203.0.113.1', '198.51.100.1')).toBe('198.51.100.1');
    expect(resolveStatusBarExitIp(false, '203.0.113.1', undefined)).toBe('—');
  });
});
