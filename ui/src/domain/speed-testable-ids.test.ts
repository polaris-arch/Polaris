/**
 * 「全量测速」目标集选取回归测（`speedTestableIds`）—— 钉死「主窗口只测速当前节点」那条真机指控。
 *
 * 根因是 UI 层：`HomeScreen` 曾硬编码 `speedTest([currentServer.id])`，而后端分波批量编排一直是好的。
 * 对齐 上游 `connection-control-card.tsx:156` 的 `useSpeedTest(servers)` → `use-speed-test.ts:48-50`。
 *
 * 本文件锁两件事：
 *  1. 集合是**全量节点**（不是当前节点、不是当前订阅、不是可见列表）；
 *  2. 过滤口径是 `isSpeedTestable`（**不是**无脑全测）—— 结构性测不出真值的节点必须排除，
 *     否则会产出假数值（reverseMesh 走 OS default 测出直连假好值、TS-mesh-only 是公网黑洞必假超时）。
 */

import { describe, it, expect } from 'vitest';

import { desktopSpeedTestCaps, manualSpeedTestCaps, speedTestableIds, speedTestSystemInterfaceBlock } from './endpoint-routes';
import type { ServerConfig } from '@/contracts/types';

const srv = (id: string, extra: Partial<ServerConfig> = {}): ServerConfig =>
  ({ id, name: id, protocol: 'vmess', server: 'example.com', port: 443, ...extra }) as ServerConfig;

describe('speedTestableIds：全量而非单节点', () => {
  it('普通节点全部纳入（**保序**，结果按请求序流式回填）', () => {
    const servers = [srv('a'), srv('b'), srv('c')];
    expect(speedTestableIds(servers)).toEqual(['a', 'b', 'c']);
  });

  it('空节点列表 → 空集（调用方据此提示而非空跑）', () => {
    expect(speedTestableIds([])).toEqual([]);
  });
});

describe('speedTestableIds：过滤口径 = isSpeedTestable（不产假数值）', () => {
  it('reverseMesh（system 内核接口）排除 —— 否则 dial 走 OS default 测出直连假好值', () => {
    const servers = [srv('ok'), srv('rev', { protocol: 'wireguard', wireguardSettings: { reverseMesh: true } } as Partial<ServerConfig>)];
    expect(speedTestableIds(servers)).toEqual(['ok']);
  });

  it('custom endpoint 排除（raw-JSON 无 gate 真值）', () => {
    const servers = [srv('ok'), srv('cus', { protocol: 'custom', customSettings: { isEndpoint: true } } as Partial<ServerConfig>)];
    expect(speedTestableIds(servers)).toEqual(['ok']);
  });

  it('uses the applied takeover while running and never starts a second Tailscale', () => {
    const servers = [
      srv('wg', { protocol: 'wireguard', wireguardSettings: { reverseMesh: true } } as Partial<ServerConfig>),
      srv('ts', { protocol: 'tailscale', tailscaleSettings: { reverseMesh: true, exitNode: 'exit' } } as Partial<ServerConfig>),
    ];
    const tun = { running: true, appliedProxyModeType: 'tun' } as const;
    const systemProxy = { running: true, appliedProxyModeType: 'systemProxy' } as const;
    expect(speedTestableIds(servers, desktopSpeedTestCaps(tun, 'systemProxy', 'lin'))).toEqual([]);
    expect(speedTestableIds(servers, desktopSpeedTestCaps(systemProxy, 'tun', 'mac'))).toEqual(['wg', 'ts']);
    expect(speedTestableIds(servers, desktopSpeedTestCaps(tun, 'tun', 'win'))).toEqual(['wg', 'ts']);
    expect(speedTestableIds(servers, desktopSpeedTestCaps({ running: false }, 'manual', 'lin'))).toEqual(['wg']);
    expect(speedTestableIds(servers, desktopSpeedTestCaps({ running: false }, undefined, 'lin'))).toEqual(['wg']);
    expect(speedTestableIds(servers, manualSpeedTestCaps(true, 'android'))).toEqual(['wg', 'ts']);
  });

  it('TS-exit 是 **path-aware**：主核池不可用（代理没跑）时排除，可用时纳入', () => {
    const servers = [srv('ok'), srv('ts', { protocol: 'tailscale', tailscaleSettings: { exitNode: 'node-x' } } as Partial<ServerConfig>)];

    // 代理未运行 → 主核池不可用 → TS-exit 不可测（临时核建不出第二 tsnet 实例）
    expect(speedTestableIds(servers, { mainCorePool: false })).toEqual(['ok']);
    // 代理在跑 → 池可用 → 纳入
    expect(speedTestableIds(servers, { mainCorePool: true })).toEqual(['ok', 'ts']);
  });

  it('uses a running managed TUN core for VPN system interfaces and permits userspace probes in other modes', () => {
    const servers = [
      srv('oc', { protocol: 'openconnect', openconnectSettings: { system: true } }),
      srv('ovpn', { protocol: 'openvpn-client', openvpnClientSettings: { system: true } }),
    ];
    const ids = ['oc', 'ovpn'];
    for (const platform of ['mac', 'lin', 'win'] as const) {
      const stoppedTun = desktopSpeedTestCaps({ running: false }, 'tun', platform);
      expect(speedTestableIds(servers, stoppedTun)).toEqual([]);
      for (const server of servers) {
        expect(speedTestSystemInterfaceBlock(server, stoppedTun)).toBe('system-interface-requires-helper');
      }
      expect(speedTestableIds(servers, desktopSpeedTestCaps(
        { running: true, appliedProxyModeType: 'tun' }, 'manual', platform,
      ))).toEqual(ids);
      expect(speedTestableIds(servers, desktopSpeedTestCaps({ running: false }, 'systemProxy', platform))).toEqual(ids);
    }
    expect(speedTestableIds(servers, manualSpeedTestCaps(false, 'android'))).toEqual(ids);
  });

  it('iOS explicit stopped actions may prepare normal main; PC and Android retain independent eligibility', () => {
    const servers = [srv('ok'), srv('ts', { protocol: 'tailscale', tailscaleSettings: { exitNode: 'node-x' } } as Partial<ServerConfig>), srv('ts-lan', { protocol: 'tailscale' } as Partial<ServerConfig>)];
    expect(speedTestableIds(servers, manualSpeedTestCaps(false, 'ios'))).toEqual(['ok', 'ts']);
    for (const platform of ['android', 'windows', 'macos']) {
      expect(speedTestableIds(servers, manualSpeedTestCaps(false, platform))).toEqual(['ok']);
    }
    expect(speedTestableIds(servers, manualSpeedTestCaps(true, 'android'))).toEqual(['ok', 'ts']);
    expect(speedTestableIds(servers, manualSpeedTestCaps(false, 'ios'), new Set(['ts']))).toEqual(['ok']);
  });

  it('TS-mesh-only（无 exitNode）恒排除：公网黑洞必假超时，池可用也不测', () => {
    const servers = [srv('ok'), srv('tsm', { protocol: 'tailscale' } as Partial<ServerConfig>)];
    expect(speedTestableIds(servers, { mainCorePool: true })).toEqual(['ok']);
  });

  it('普通 WG mesh-only（allowInternet=off）同样排除 —— 与 TS-mesh-only 对称', () => {
    // 关了「允许访问外网」的组网节点，peer.allowed_ips 只含具体段（wireguardPeerAllowedIps），
    // 公网探测 URL 不命中 cryptokey routing 即被丢弃 → 必返 -1，而 -1 在 UI 上读作「真实超时」= 假数值。
    const servers = [
      srv('ok'),
      srv('wgLan', {
        protocol: 'wireguard',
        wireguardSettings: { allowInternet: false },
      } as Partial<ServerConfig>),
    ];
    expect(speedTestableIds(servers, { mainCorePool: true })).toEqual(['ok']);
    // 反向：默认/显式开启外网的 WG 仍可测（别把整族 WireGuard 一起误排）。
    const on = [
      srv('wgDefault', { protocol: 'wireguard', wireguardSettings: {} } as Partial<ServerConfig>),
      srv('wgOn', {
        protocol: 'wireguard',
        wireguardSettings: { allowInternet: true },
      } as Partial<ServerConfig>),
    ];
    expect(speedTestableIds(on)).toEqual(['wgDefault', 'wgOn']);
  });

  it('全部不可测 → 空集（调用方提示「无可测节点」，不发空请求）', () => {
    const servers = [srv('tsm', { protocol: 'tailscale' } as Partial<ServerConfig>)];
    expect(speedTestableIds(servers, { mainCorePool: true })).toEqual([]);
  });
});
