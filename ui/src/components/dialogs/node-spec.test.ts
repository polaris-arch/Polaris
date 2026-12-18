/**
 * `describeProbeResult`（C10 custom 协议内核兼容性 probe 的展示态映射）纯函数单测。
 *
 * 本仓 vitest 是 `environment:'node'`（无 jsdom），`NodeDialog` 引入即会因模块加载期碰 DOM 而炸
 * （同 `FieldSpec.switch-disabled.test.tsx` 文档所述 WarpDialog/WgDialog 的先例），故渲染出来的按钮/
 * 提示条测不到；能测、也必须测的是它背后这个纯映射——它决定「用户看到支持/不支持/无法判定的
 * 哪一句」，映射错了整块 UI 就会文不对题。
 */
import { describe, expect, it } from 'vitest';
import { draftFromSpecs } from './field-spec';
import {
  describeProbeResult,
  allFields,
  isMeshTunnelNodeProtocol,
  meshTunnelNodeProtocols,
  nodeFieldGroup,
  PROTO_GROUP_ORDER,
  PROTO_OPTIONS,
  protosInGroup,
  type ProbeOutboundResult,
} from './node-spec';

describe('describeProbeResult', () => {
  it('ok:true → supported，且不携带任何诊断字段', () => {
    const r: ProbeOutboundResult = { ok: true };
    expect(describeProbeResult(r)).toEqual({ kind: 'supported' });
  });

  it('indeterminate:true → indeterminate，即便后端捎带了 error 文案也不采信', () => {
    // 后端目前对这一态固定回一句中文（`probe_verdict` 的 Indeterminate 分支）；调用方必须只认
    // `indeterminate` 标志位、自己用本地 i18n 渲染文案，不能把这句话透出去——否则非中文界面会看到
    // 一句写死的中文。这条测试钉住「不采信」这个决策本身。
    const r: ProbeOutboundResult = {
      ok: false,
      indeterminate: true,
      error: '内核不可用或超时，无法判定兼容性',
    };
    const d = describeProbeResult(r);
    expect(d.kind).toBe('indeterminate');
    expect(d).not.toHaveProperty('message');
  });

  it('ok:false 带 errorPath → unsupported 只透出结构化路径，原始诊断不进入展示态', () => {
    const r: ProbeOutboundResult = {
      ok: false,
      error: 'json: unknown field "bogus_field"',
      errorPath: 'outbounds[0].bogus_field',
      errorRaw:
        'FATAL[0000] decode config at /tmp/x.json: outbounds[0].bogus_field: json: unknown field "bogus_field"',
    };
    expect(describeProbeResult(r)).toEqual({
      kind: 'unsupported',
      keyPath: 'outbounds[0].bogus_field',
    });
  });

  it('ok:false 无 errorPath（解析不出键路径）→ unsupported.keyPath 是 undefined，不是空串', () => {
    const r: ProbeOutboundResult = {
      ok: false,
      error: 'invalid character \'t\' looking for beginning of object key string: row 1, column 3',
      errorRaw:
        'FATAL[0000] decode config at /tmp/x.json: invalid character \'t\' looking for beginning of object key string: row 1, column 3',
    };
    const d = describeProbeResult(r);
    expect(d.kind).toBe('unsupported');
    if (d.kind === 'unsupported') {
      expect(d.keyPath).toBeUndefined();
      expect(d).not.toHaveProperty('message');
      expect(d).not.toHaveProperty('raw');
    }
  });

  it('ok:false 且 errorRaw 缺失（理论兜底腿）也不把 error 作为展示文案', () => {
    const r: ProbeOutboundResult = { ok: false, error: 'boom' };
    expect(describeProbeResult(r)).toEqual({
      kind: 'unsupported',
      keyPath: undefined,
    });
  });
});

describe('协议下拉的分组与顺序', () => {
  it('普通代理与组网隧道共同完全覆盖 PROTO_OPTIONS，且入口互斥', () => {
    const ordinary = PROTO_GROUP_ORDER.flatMap((g) => protosInGroup(g));
    const mesh = meshTunnelNodeProtocols();
    const laid = [...ordinary, ...mesh];
    expect([...laid].sort()).toEqual(PROTO_OPTIONS.map(([v]) => v).sort());
    expect(new Set(laid).size).toBe(laid.length);
    expect(mesh.every((proto) => !ordinary.includes(proto))).toBe(true);
  });

  it('Custom 单独一组且置底', () => {
    expect(PROTO_GROUP_ORDER[PROTO_GROUP_ORDER.length - 1]).toBe('custom');
    expect(protosInGroup('custom')).toEqual(['custom']);
  });

  it('lists tunnel protocols by display name and keeps IKEv2 out of the ordinary proxy menu', () => {
    expect(meshTunnelNodeProtocols()).toEqual(['ikev2-client', 'masque-client', 'openconnect', 'openvpn-client']);
    expect(PROTO_GROUP_ORDER.flatMap((g) => protosInGroup(g))).not.toContain('ikev2-client');
  });

  it('MASQUE 展示名与 wire 名解耦，只从组网入口进', () => {
    expect(new Map(PROTO_OPTIONS).get('masque-client')).toBe('MASQUE');
    expect(isMeshTunnelNodeProtocol('masque-client')).toBe(true);
    expect(PROTO_GROUP_ORDER.flatMap((g) => protosInGroup(g))).not.toContain('masque-client');
  });

  it('Tailcat 与 Tor 同在代理组（无地址 outbound），不进组网入口', () => {
    expect(new Map(PROTO_OPTIONS).get('tailcat')).toBe('Tailcat');
    expect(protosInGroup('proxy')).toEqual(expect.arrayContaining(['tor', 'tailcat']));
    expect(isMeshTunnelNodeProtocol('tailcat')).toBe(false);
  });

  it('所有普通分组都按展示名排序，NaiveProxy 归入常用', () => {
    const label = new Map(PROTO_OPTIONS);
    for (const group of PROTO_GROUP_ORDER) {
      const names = protosInGroup(group).map((p) => label.get(p)!);
      expect(names).toEqual([...names].sort((a, b) => a.localeCompare(b, 'en', { sensitivity: 'base' })));
    }
    expect(protosInGroup('common')).toContain('naive');
  });

  it('OpenConnect 协议名保持简洁，厂商只在表单内选择', () => {
    expect(new Map(PROTO_OPTIONS).get('openconnect')).toBe('OpenConnect');
  });

  it('入口判据只表达组网表单归属，不存在 vpn 协议分组', () => {
    expect(PROTO_GROUP_ORDER).toEqual(['common', 'proxy', 'custom']);
    expect(isMeshTunnelNodeProtocol('openconnect')).toBe(true);
    expect(isMeshTunnelNodeProtocol('openvpn-client')).toBe(true);
    expect(isMeshTunnelNodeProtocol('vless')).toBe(false);
  });
});

describe('nodeFieldGroup：保存被拒时定位出错字段所在分组', () => {
  it('Tailcat 的 DERP 服务器在基础组（NodeDialog 合成「连接」页）', () => {
    expect(nodeFieldGroup('tailcat', 'derpServers')).toBe('basic');
  });

  it('凡有透传袋的协议，extraJson / ovpnTlsExtraJson 都在高级组', () => {
    const withBag = PROTO_OPTIONS.map(([p]) => p).filter((p) => allFields(p).some((f) => f.k === 'extraJson'));
    expect(withBag.length, '取材面塌了：一个带 extraJson 的协议都没找到').toBeGreaterThanOrEqual(6);
    for (const p of withBag) expect(nodeFieldGroup(p, 'extraJson'), p).toBe('advanced');
    expect(nodeFieldGroup('openvpn-client', 'ovpnTlsExtraJson')).toBe('advanced');
  });

  it('该协议没有此字段 → null（不乱切页）', () => {
    expect(nodeFieldGroup('vless', 'derpServers')).toBeNull();
  });
});


describe('Snell v4 obfs controls', () => {
  const fields = allFields('snell');
  const field = (key: string) => {
    const found = fields.find((candidate) => candidate.k === key);
    if (!found) throw new Error(`Missing Snell field: ${key}`);
    return found;
  };

  it('a new form starts with no obfs and offers enabled TLS without an imported value', () => {
    const draft = draftFromSpecs(fields);
    expect(draft.version).toBe('4');
    expect(draft.obfsMode).toBe('none');
    expect(draft.obfsHost).toBe('');
    const mode = field('obfsMode');
    expect(mode.t).toBe('select');
    if (mode.t !== 'select') throw new Error('Snell obfs must be selectable');
    expect(mode.options.find(([value]) => value === 'tls')?.[2]).not.toBe(true);
    expect(mode.options.some(([value]) => value === 'tls')).toBe(true);
    expect(field('obfsMode').when?.(draft)).toBe(true);
    expect(field('mode').when?.(draft)).toBe(false);
  });

  it.each([
    ['none', false], ['http', true], ['tls', true], ['future', false],
  ] as const)('v4 %s: host visibility matches the active obfs mode', (obfsMode, visible) => {
    const draft = { ...draftFromSpecs(fields), obfsMode };
    expect(field('obfsHost').when?.(draft)).toBe(visible);
  });

  it.each(['none', 'http', 'tls'] as const)('v6 hides stale %s obfs controls', (obfsMode) => {
    const draft = { ...draftFromSpecs(fields), version: '6', obfsMode, obfsHost: 'stale.example' };
    expect(field('obfsMode').when?.(draft)).toBe(false);
    expect(field('obfsHost').when?.(draft)).toBe(false);
    expect(field('mode').when?.(draft)).toBe(true);
  });
});
