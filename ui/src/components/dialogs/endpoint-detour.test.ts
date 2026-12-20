/**
 * endpoint 前置代理（detour）—— 纯逻辑测试 ＋ **一道源码结构门**（门 C）。
 *
 * # ⚠️ 门 C 是**结构门**（如实标注，别当它是行为门）
 *
 * 本仓 vitest 是 `environment: 'node'`（无 jsdom），弹窗**渲染不了** ⇒ 「提交侧真的清掉了 detour」
 * 这件事没法在这一层直测。门 C 判据是「提交侧源码调了 `applyDetour(`」，抓的是 2026-09-06 那条
 * 已发生缺陷的回归，不是「控件真的接对了」。真接线由下面的纯函数测试（`endpointDetourOptions` /
 * `applyDetour` / `draftFromServer` ⇄ `buildWgServer` 往返）与 Rust 侧
 * `builder/generate.rs` 的三条产物门（detour 落进 JSON / endpoint 目标被排除 / 悬空被剪）覆盖。
 *
 * # 抓不到什么
 *
 *  - 控件**摆在哪个区**（主区/高级折叠）、顺序、样式 —— 结构门不看这些。
 *  - **真核行为**：前置代理不支持 UDP 时 WG 到底表现成什么样，本层测不到（语义已在
 *    2026-07-31 的本机 loopback A/B 里实测，结论记在 `crates/config-engine/src/singbox/endpoint.rs`）。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { ServerConfig } from '@/contracts/types';
import {
  DETOUR_NONE,
  applyDetour,
  detourDraftValue,
  endpointDetourOptions,
} from './detour-options';
import { draftFromServer, buildWgServer, emptyWgDraft } from './wg-logic';
import { initTsDraft } from './ts-settings-logic';

function read(rel: string): string {
  return readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
}

const srv = (id: string, extra: Partial<ServerConfig> = {}): ServerConfig =>
  ({ id, name: id.toUpperCase(), protocol: 'vless', address: 'a', port: 443, ...extra }) as ServerConfig;

describe('endpointDetourOptions —— 候选集', () => {
  it('首项恒是「不串联」哨兵，其后是可作 detour 目标的节点', () => {
    const opts = endpointDetourOptions([srv('a'), srv('b')], undefined, '直连');
    expect(opts[0]).toEqual([DETOUR_NONE, '直连']);
    expect(opts.map(([v]) => v)).toEqual([DETOUR_NONE, 'a', 'b']);
  });

  it('排除自身（自指是环，生成侧的环检测会整条丢掉）', () => {
    const opts = endpointDetourOptions([srv('a'), srv('b')], 'a', '直连');
    expect(opts.map(([v]) => v)).toEqual([DETOUR_NONE, 'b']);
  });

  it('排除原生和自定义端点，并保留自定义出站作为候选', () => {
    const servers = [
      srv('proxy'),
      srv('wg', { protocol: 'wireguard' }),
      srv('ts', { protocol: 'tailscale' }),
      srv('custom-endpoint', { protocol: 'custom', customSettings: { outbound: { type: 'openconnect' }, isEndpoint: true } }),
      srv('custom-outbound', { protocol: 'custom', customSettings: { outbound: { type: 'socks' } } }),
    ];
    const opts = endpointDetourOptions(servers, undefined, '直连');
    expect(opts.map(([v]) => v)).toEqual([DETOUR_NONE, 'proxy', 'custom-outbound']);
  });

  it('存量端点引用只用于回显，仍可明确取消串联', () => {
    const endpoint = srv('custom-endpoint', {
      protocol: 'custom',
      customSettings: { outbound: { type: 'openconnect' }, isEndpoint: true },
    });
    const node = srv('node', { detour: endpoint.id });
    expect(endpointDetourOptions([endpoint], node.id, '直连', node.detour)).toContainEqual([
      endpoint.id, endpoint.name, true,
    ]);
    expect(detourDraftValue(node)).toBe(endpoint.id);
    expect(applyDetour(node, DETOUR_NONE).detour).toBeUndefined();
  });
});

describe('applyDetour / detourDraftValue —— 提交与回显成对', () => {
  it('不串联 ⇒ 删除已有引用', () => {
    const s = srv('a', { detour: 'old' });
    applyDetour(s, DETOUR_NONE);
    expect('detour' in s).toBe(false);
  });

  it('非字符串 ⇒ 同样删键', () => {
    for (const v of [undefined, 42]) {
      const s = srv('a', { detour: 'old' });
      applyDetour(s, v);
      expect('detour' in s, `值 ${String(v)} 应删键`).toBe(false);
    }
  });

  it.each(['front', 'direct', ' direct ', '   '])('前置节点 ID %j 原样保存并回显', (id) => {
    const s = srv('a');
    applyDetour(s, id);
    expect(s.detour).toBe(id);
    expect(detourDraftValue(s)).toBe(id);
  });

  it('缺席回显 = 哨兵（缺省即默认）', () => {
    expect(detourDraftValue(srv('a'))).toBe(DETOUR_NONE);
    expect(detourDraftValue(undefined)).toBe(DETOUR_NONE);
  });
});

describe('WG / TS 草稿 ⇄ ServerConfig 往返带上 detour', () => {
  const wgNode = srv('w1', {
    protocol: 'wireguard',
    detour: 'front',
    wireguardSettings: {
      privateKey: 'priv',
      peerPublicKey: 'pub',
      localAddress: ['10.0.0.2/32'],
    },
  });

  it('draftFromServer 取顶层 detour（不是 wireguardSettings 里的）', () => {
    expect(draftFromServer(wgNode).detour).toBe('front');
  });

  it('buildWgServer 由草稿定夺 —— 改成哨兵能真正清掉存量值', () => {
    const kept = buildWgServer('WG', draftFromServer(wgNode), wgNode);
    expect(kept.detour).toBe('front');
    const cleared = buildWgServer(
      'WG',
      { ...draftFromServer(wgNode), detour: DETOUR_NONE },
      wgNode
    );
    expect('detour' in cleared).toBe(false);
  });

  it('新增态默认不串联', () => {
    expect(emptyWgDraft().detour).toBe(DETOUR_NONE);
  });

  it('initTsDraft 同样取顶层 detour', () => {
    expect(initTsDraft(srv('t1', { protocol: 'tailscale', detour: 'front' })).detour).toBe('front');
    expect(initTsDraft(srv('t1', { protocol: 'tailscale' })).detour).toBe(DETOUR_NONE);
  });
});

describe('前置代理候选：endpoint 腿的 VPN 客户端同样排除', () => {
  it('openconnect / openvpn-client 不在候选里', () => {
    // 它们的 tag 落 `endpoints[]`，不在 `outbounds[]` ⇒ 指向它们的 detour 是悬空引用，
    // 生成侧会把**引用方整个节点**剪掉并上报 invalid（不是「多一个没用的选项」那么轻）。
    // 判据从只认 WG/TS 的 `isMeshProtocol` 换成 `landsInEndpoints` 才覆盖到这两个。
    const servers = [
      { id: 'oc', name: 'OC', protocol: 'openconnect' },
      { id: 'ov', name: 'OV', protocol: 'openvpn-client' },
      { id: 'mq', name: 'MQ', protocol: 'masque-client' },
      { id: 'v', name: 'V', protocol: 'vless' },
    ] as ServerConfig[];
    const ids = endpointDetourOptions(servers, undefined, '不串联').map(([v]) => v);
    expect(ids).not.toContain('oc');
    expect(ids).not.toContain('ov');
    expect(ids).not.toContain('mq');
    expect(ids).toContain('v');
  });
});

// ════════════════════════════════════════════════════════════════════════════
/**
 * 门 C：**凡是写回 `detour` 的表单，提交侧一律走 `applyDetour`** —— 清空必须真的清得掉。
 *
 * 2026-09-06 复审抓到的上游缺陷（两处，两端同批修）：`NodeDialog` / 移动端 `NodeFormPanel` 的
 * 提交侧手写成 `if (detour) meta.detour = detour;` —— 选了「不串联」时**不写键**，而
 * `codecBase = { ...base, ...meta }` 让存量 `base.detour` 从 spread 里活下来，
 * `protoCodec[proto].toConfig` 全程不碰 detour（`proto-codec.ts` 里除一条注释外零 `detour`）
 * ⇒ 写回的 `full.detour` 仍是旧值：界面显示「不串联」而流量照走前置代理，且用户没有任何办法清掉它。
 * 紧邻的 `bindInterface` 有显式 `delete full.bindInterface`，detour 漏了这一手。
 *
 * 「没有任何门」正是这条缺陷活到今天的原因。本门按「提交侧」而不是「有没有控件」取材，
 * 故 FieldSpec 表项与手写控件两种形态都在射程内。
 */
const DETOUR_SUBMITTERS: ReadonlyArray<{ file: string; src: string; via?: string }> = [
  { file: 'NodeDialog.tsx', src: read('./NodeDialog.tsx') },
  { file: 'TsSettingsDialog.tsx', src: read('./TsSettingsDialog.tsx') },
  { file: 'WarpDialog.tsx', src: read('./WarpDialog.tsx') },
  // WgDialog 的写回下沉在 `wg-logic.ts#buildWgServer`（同一函数）。
  { file: 'WgDialog.tsx', src: read('./WgDialog.tsx'), via: read('./wg-logic.ts') },
  { file: 'mobile/forms/NodeFormPanel.tsx', src: read('../../mobile/forms/NodeFormPanel.tsx') },
  /* 批 3 的三张组网表（移动端）。WG 那条的写回同样下沉在 `wg-logic.ts#buildWgServer`。 */
  { file: 'mobile/forms/WarpPanel.tsx', src: read('../../mobile/forms/WarpPanel.tsx') },
  { file: 'mobile/forms/TsSettingsPanel.tsx', src: read('../../mobile/forms/TsSettingsPanel.tsx') },
  {
    file: 'mobile/forms/WgPanel.tsx',
    src: read('../../mobile/forms/WgPanel.tsx'),
    via: read('./wg-logic.ts'),
  },
];

describe('门 C：写 detour 的表单，提交侧全部走 applyDetour（含手写控件的那两处）', () => {
  for (const f of DETOUR_SUBMITTERS) {
    it(`${f.file}：提交侧调了 applyDetour（哨兵/空值 ⇒ 删键）`, () => {
      const wired = f.src.includes('applyDetour(') || (f.via ?? '').includes('applyDetour(');
      expect(
        wired,
        `${f.file} 的 detour 没接到 applyDetour —— 选「不串联」清不掉存量值：` +
          '界面写着不串联，流量照走前置代理',
      ).toBe(true);
    });
  }

  it('🔴 行为腿：`{...base, ...meta}` 那条起底路径上，清空真的删得掉键（不是留下旧值）', () => {
    /* 逐字复刻两处提交侧的形状：base 带存量 detour，meta 是「选了不串联所以不写这个键」的覆盖层。
       没有 `applyDetour` 这一手时，spread 会让 `base.detour` 活下来 —— 下面第一条断言就是它。 */
    const base = srv('n1', { detour: 'front' });
    const meta = { id: 'n1', name: 'N1', protocol: 'vless', address: 'a', port: 443 } as ServerConfig;
    const naive = { ...base, ...meta } as ServerConfig;
    expect(naive.detour, '对照组自己塌了：spread 之后旧值本就没了，那本门无从说话').toBe('front');
    // 生产的那一手：空值（= 移动端/桌面的「不串联」状态值）⇒ 删键。
    const fixed = applyDetour({ ...base, ...meta } as ServerConfig, '');
    expect('detour' in fixed, '选了「不串联」而磁盘上的串联关系没被清掉').toBe(false);
    // 正面对照：选了一个真节点时值要留住（否则「删得掉」可能只是「什么都不写」）。
    expect(applyDetour({ ...base, ...meta } as ServerConfig, 'other').detour).toBe('other');
  });
});
