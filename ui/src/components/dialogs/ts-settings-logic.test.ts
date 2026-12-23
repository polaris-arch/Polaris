/**
 * TsSettingsDialog 纯逻辑单测 —— 重点是「**缺省即默认**」这条纪律，它没有别的门守着。
 *
 * 类型检查、build、覆盖门（`contracts/protocol-settings-coverage.test.ts`）**都发现不了**
 * 「把默认值写成了显式值」：键在、类型对、覆盖面也齐，只是磁盘上多了一份默认值副本。
 * 它的代价要到「日后改默认」那天才显形——存量配置不跟随，两个真值源开始分叉。故单独钉。
 */
import { describe, it, expect } from 'vitest';
import type { SelectOption } from './field-spec';
import type { ServerConfig, TailscaleSettings } from '@/contracts/types';
import { tsNodeStatus } from '@/domain/tailscale-conn-state';
import type { TailscaleStatusEvent, TailscaleStatusPeer, TailscaleStatusSnapshot } from '@/contracts/tailscale-status';
import {
  buildTsSettings,
  exitNodeOptions,
  initTsDraft,
  invalidTsCidrs,
  tsCredentialClearIntent,
  tsCredentialSource,
  tsCredentialSaveErrorKey,
  EXIT_CUSTOM,
  type ExitNodeLabels,
} from './ts-settings-logic';

function node(ts: NonNullable<ServerConfig['tailscaleSettings']>): ServerConfig {
  return { id: 'ts1', name: 'TS', protocol: 'tailscale', address: '', port: 0, tailscaleSettings: ts };
}

describe('initTsDraft：缺席回显 = 该字段真实缺省', () => {
  it('空设置（TsLoginDialog 新建节点写的就是 {}）不凭空造值', () => {
    const d = initTsDraft(node({}));
    // 缺省 true 的那一个（meshAlwaysRoutesSubnets / mesh_always_routes_subnets 都是 unwrap_or(true)）
    expect(d.alwaysRouteSubnets).toBe(true);
    // 缺省 false 的那一批
    expect(d.resolveByName).toBe(false);
    expect(d.acceptRoutes).toBe(false);
    expect(d.acceptDefaultResolvers).toBe(false);
    expect(d.sshServer).toBe(false);
    expect(d.ephemeral).toBe(false);
    // 未设 ≠ 0（R2：number 空 = undefined，绝不塞 0）
    expect(d.relayServerPort).toBeUndefined();
    expect(d.listenPort).toBeUndefined();
    expect(d.routes).toBe('');
  });

  it('显式值照原样回显（含 alwaysRouteSubnets 的显式 false）', () => {
    const d = initTsDraft(
      node({
        alwaysRouteSubnets: false,
        resolveByName: true,
        relayServerPort: 41641,
        routes: ['192.168.50.0/24', '10.0.0.0/24'],
      })
    );
    expect(d.alwaysRouteSubnets).toBe(false);
    expect(d.resolveByName).toBe(true);
    expect(d.relayServerPort).toBe(41641);
    expect(d.routes).toBe('192.168.50.0/24, 10.0.0.0/24');
  });

  it('无节点（未登录）也给出全套合法草稿，不是 undefined 洞', () => {
    const d = initTsDraft(undefined);
    expect(d.alwaysRouteSubnets).toBe(true);
    expect(d.exitNode).toBe('');
  });
});

describe('buildTsSettings：用户没动过就不写显式值（删键而非写 false/0/[]）', () => {
  it('空设置往返一圈后，默认字段不落盘', () => {
    const out = buildTsSettings({}, initTsDraft(node({})));
    expect(Object.prototype.hasOwnProperty.call(out, 'reverseMesh')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'resolveByName')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'acceptDefaultResolvers')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'relayServerPort')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'routes')).toBe(false);
  });

  it('开了才写，且只写 true（不写 false 占位）', () => {
    const d = { ...initTsDraft(node({})), resolveByName: true };
    const out = buildTsSettings({}, d);
    expect(out.resolveByName).toBe(true);
  });

  it('从开到关：磁盘上的旧显式值被**删掉**，不是留一个 false', () => {
    const base: TailscaleSettings = { resolveByName: true, routes: ['10.0.0.0/8'] };
    const out = buildTsSettings(base, { ...initTsDraft(node(base)), resolveByName: false, routes: '' });
    expect(Object.prototype.hasOwnProperty.call(out, 'reverseMesh')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'resolveByName')).toBe(false);
    expect(Object.prototype.hasOwnProperty.call(out, 'routes')).toBe(false);
  });

  it('drops legacy interface options while retaining received and advertised routes', () => {
    const legacy = {
      reverseMesh: true, system_interface: true, system_interface_name: 'old-tun',
      routes: ['10.0.0.0/8'], advertiseRoutes: ['192.168.50.0/24'],
    };
    const draft = initTsDraft(node(legacy));
    expect(draft).not.toHaveProperty('reverseMesh');
    const saved = buildTsSettings(legacy, draft);
    for (const key of ['reverseMesh', 'system_interface', 'system_interface_name']) {
      expect(saved).not.toHaveProperty(key);
    }
    expect(saved).toMatchObject({
      acceptRoutes: true, routes: legacy.routes, advertiseRoutes: legacy.advertiseRoutes,
    });
  });

  it('acceptDefaultResolvers 受 resolveByName 门控：关了按名解析就不留残值', () => {
    // 后端只在 resolve_by_name==Some(true) 的分支里读它（builder/dns.rs:1069/1214）——
    // 留一个孤立的 true 就是磁盘上躺着一个永不生效的值。
    const d = { ...initTsDraft(node({})), resolveByName: false, acceptDefaultResolvers: true };
    expect(Object.prototype.hasOwnProperty.call(buildTsSettings({}, d), 'acceptDefaultResolvers')).toBe(false);
    const d2 = { ...d, resolveByName: true };
    expect(buildTsSettings({}, d2).acceptDefaultResolvers).toBe(true);
  });

  it('relayServerPort 越界/0/非整数一律按未设（越界会让整份 UserConfig 反序列化失败）', () => {
    const mk = (v: unknown) => buildTsSettings({}, { ...initTsDraft(node({})), relayServerPort: v as number });
    for (const bad of [0, -1, 65536, 99999, 1.5, undefined]) {
      expect(
        Object.prototype.hasOwnProperty.call(mk(bad), 'relayServerPort'),
        `relayServerPort=${bad} 不该落盘`
      ).toBe(false);
    }
    expect(mk(1).relayServerPort).toBe(1);
    expect(mk(65535).relayServerPort).toBe(65535);
    expect(mk(41641).relayServerPort).toBe(41641);
  });

  /**
   * `listenPort` 与 `relayServerPort` 现在共用 `portOrUndefined` —— 正因为共用，这条不能省：
   * 抽公共判据的收益是「不漂」，代价是「一处改错两个字段一起坏」，所以两个字段都要各自有门。
   */
  it('listenPort 同一口径：越界/0/非整数按未设，合法值原样落盘', () => {
    const mk = (v: unknown) =>
      buildTsSettings({}, { ...initTsDraft(node({})), listenPort: v as number });
    for (const bad of [0, -1, 65536, 99999, 1.5, undefined]) {
      expect(
        Object.prototype.hasOwnProperty.call(mk(bad), 'listenPort'),
        `listenPort=${bad} 不该落盘`
      ).toBe(false);
    }
    expect(mk(1).listenPort).toBe(1);
    expect(mk(65535).listenPort).toBe(65535);
    expect(mk(41641).listenPort).toBe(41641);
  });

  it('listenPort 从设到清：磁盘上的旧值被删掉，不是留一个 0', () => {
    const base: TailscaleSettings = { listenPort: 41641 };
    const out = buildTsSettings(base, { ...initTsDraft(node(base)), listenPort: undefined });
    expect(Object.prototype.hasOwnProperty.call(out, 'listenPort')).toBe(false);
  });

  it('填了 routes 自动开 acceptRoutes（否则 tsnet 不接收这些段，路由白配）', () => {
    const d = { ...initTsDraft(node({})), routes: '192.168.50.0/24', acceptRoutes: false };
    const out = buildTsSettings({}, d);
    expect(out.acceptRoutes).toBe(true);
    expect(out.routes).toEqual(['192.168.50.0/24']);
  });

  it('routes 与 advertiseRoutes 各走各的，绝不互相灌入', () => {
    const d = { ...initTsDraft(node({})), routes: '10.1.0.0/24', advertiseRoutes: '10.2.0.0/24' };
    const out = buildTsSettings({}, d);
    expect(out.routes).toEqual(['10.1.0.0/24']);
    expect(out.advertiseRoutes).toEqual(['10.2.0.0/24']);
  });

  it('authKey 等未建模字段经 base 原样保全（本弹窗不该覆写 TsLoginDialog 的产物）', () => {
    const out = buildTsSettings({ authKey: 'tskey-auth-xxx' }, initTsDraft(node({})));
    expect(out.authKey).toBe('tskey-auth-xxx');
  });

  it('不为 Tailscale 写 allowInternet（该语义由 exitNode 派生，写了就是第二个真值源）', () => {
    const out = buildTsSettings({}, { ...initTsDraft(node({})), exitNode: 'peer-1' });
    expect(Object.prototype.hasOwnProperty.call(out, 'allowInternet')).toBe(false);
    expect(out.exitNode).toBe('peer-1');
  });
});

// ════════════════════════════════════════════════════════════════════════════
// 清除 Auth Key —— 保全规则的唯一例外
// ════════════════════════════════════════════════════════════════════════════

/**
 * 哨兵 key：特征串只此一处出现，于是「它有没有漏到别处（配置 / DOM / 日志）」是可判的。
 * 真 key 形如 `tskey-auth-xxxxx`，这里保留同前缀，免得判据被「长得不像 key 所以没人管」绕过。
 */
const SENTINEL_KEY = 'tskey-auth-SENTINEL-DO-NOT-RENDER';

/**
 * 全字段样本：`TailscaleSettings` 的**每一个**键都给上非缺省值。
 *
 * 「清除没误伤别的字段」只挑两三个字段看是测不出来的 —— 漏掉的恰恰是没被挑中的那个。
 * 故下面的不误伤判据落在**整个对象相等**上，而这个样本负责让那个相等有内容。
 */
const FULL_TS: TailscaleSettings = {
  authKey: SENTINEL_KEY,
  allowInternet: false,
  alwaysRouteSubnets: false,
  exitNode: 'peer-1',
  exitNodeAllowLanAccess: true,
  acceptRoutes: true,
  routes: ['192.168.50.0/24'],
  controlUrl: 'https://headscale.example.com',
  hostname: 'sway-macbook',
  ephemeral: true,
  advertiseRoutes: ['10.0.0.0/8'],
  advertiseTags: ['tag:server'],
  sshServer: true,
  relayServerPort: 41641,
  listenPort: 41642,
  resolveByName: true,
  acceptDefaultResolvers: true,
};

describe('buildTsSettings 的 clearAuthKey：删得掉、不误伤、不回流', () => {
  const fullDraft = () => initTsDraft(node(FULL_TS));

  it('自检：样本真的覆盖 TailscaleSettings 全字段，且提交后一个都没丢（否则下面的相等是空转）', () => {
    const kept = buildTsSettings(FULL_TS, fullDraft(), false);
    expect(Object.keys(kept).sort()).toEqual(Object.keys(FULL_TS).sort());
  });

  it('判据1 正向：清除后 authKey 这个键真的没了（不是留个空串）', () => {
    const out = buildTsSettings(FULL_TS, fullDraft(), true);
    expect(Object.prototype.hasOwnProperty.call(out, 'authKey')).toBe(false);
    // 阴性对照：同一份入参不清除 ⇒ key 原样保全。缺了这条，上面那行在「本函数把什么都删了」时也绿。
    const kept = buildTsSettings(FULL_TS, fullDraft(), false);
    expect(kept.authKey).toBe(SENTINEL_KEY);
  });

  it('判据2 不误伤：与「不清除」的产物**逐字段**相等，差集恰好只有 authKey', () => {
    const draft = fullDraft();
    const kept = buildTsSettings(FULL_TS, draft, false);
    const cleared = buildTsSettings(FULL_TS, draft, true);
    const expected = { ...kept };
    delete expected.authKey;
    // 全对象相等：controlUrl / hostname / routes / exitNode / 端口 / 三个布尔…… 一个都不许变。
    expect(cleared).toEqual(expected);
  });

  it('判据3 不回流：清除意图在，接着改别的设置也不会被 base 带回来', () => {
    // 用户清了 key 之后没关窗，顺手改了主机名 —— 这一次提交同样经 buildTsSettings，
    // 而它的 base 仍是 store 里那份带 key 的现值。旧实现（靠 `{...base}` 保全、无本入参）此处必红。
    const cleared = buildTsSettings(FULL_TS, { ...fullDraft(), hostname: 'renamed' }, true);
    expect(Object.prototype.hasOwnProperty.call(cleared, 'authKey')).toBe(false);
    expect(cleared.hostname).toBe('renamed');
    // 再走一轮（模拟「清除后第二次编辑」）：产物自己当 base，依然不许长出 key。
    const again = buildTsSettings(cleared, { ...fullDraft(), hostname: 'renamed-2' }, true);
    expect(Object.prototype.hasOwnProperty.call(again, 'authKey')).toBe(false);
  });

  it('清除产物里不含哨兵串的任何片段（序列化后整串搜，不只看那一个键）', () => {
    const out = buildTsSettings(FULL_TS, fullDraft(), true);
    expect(JSON.stringify(out)).not.toContain('SENTINEL');
    // 正向对照：证明这条断言抓得住 —— 不清除时它必然命中。
    expect(JSON.stringify(buildTsSettings(FULL_TS, fullDraft(), false))).toContain('SENTINEL');
  });
});

describe('invalidTsCidrs：口径与后端 sanitize_cidr_list 一致', () => {
  it('合法段全过', () => {
    const d = { ...initTsDraft(node({})), routes: '192.168.50.0/24, 10.0.0.0/8', advertiseRoutes: 'fd7a:115c:a1e0::/48' };
    expect(invalidTsCidrs(d)).toEqual([]);
  });

  it('后端会静默丢弃的那几类必须被前端逮住', () => {
    // 掩码越界 / 八位组越界 / 非 IP —— Rust is_valid_ip_cidr 判非法后 sanitize 直接剔除该条。
    const d = { ...initTsDraft(node({})), routes: '10.0.0.0/40, 300.300.300.300, abc', advertiseRoutes: '' };
    expect(invalidTsCidrs(d)).toEqual(['10.0.0.0/40', '300.300.300.300', 'abc']);
  });

  it('本机路由接受主机地址，宣告子网需清除主机位且不能是默认路由', () => {
    const bad = ['1.2.3.4/33', '1.2.3.4', '1.2.3.4/24', 'fd00::1/64', '::/0', '0.0.0.0/0'];
    const d = { ...initTsDraft(node({})), routes: '1.2.3.4', advertiseRoutes: [...bad, '1.2.3.4/32', 'fd00::1/128'].join(', ') };
    expect(invalidTsCidrs(d)).toEqual(bad);
  });

  it('空输入不算非法（可选字段）', () => {
    expect(invalidTsCidrs(initTsDraft(node({})))).toEqual([]);
  });
});

// ════════════════════════════════════════════════════════════════════════════
// exitNodeOptions
// ════════════════════════════════════════════════════════════════════════════

/**
 * 出口下拉的候选构造 —— 本仓 vitest 是 `environment:'node'`（无 jsdom），组件层测不了，
 * 故「列不列 / 禁不禁 / 标不标」必须活在纯函数里才有门可守。
 *
 * 用 ASCII 假文案而非真译文：本测试断言的是**哪条注记出现在哪一行**，不是译得对不对
 * （译文齐不齐由 `i18n/locale-parity.test.ts` 守）。
 */
const L: ExitNodeLabels = {
  none: '<none>',
  custom: '<custom>',
  inUse: '<in-use>',
};

function peer(p: Partial<TailscaleStatusPeer> & { hostName: string }): TailscaleStatusPeer {
  return {
    ip: `100.64.0.${p.hostName.length}`,
    online: true,
    exitNode: false,
    exitNodeOption: true,
    active: false,
    ...p,
  };
}

function status(serverId: string, peers: TailscaleStatusPeer[]): TailscaleStatusEvent {
  return {
    serverId, peers, backendState: 'Running', loggedIn: true,
    tailscaleIPs: [], expired: false, canShareFiles: false,
    waitingFileCount: 0, receivingFileCount: 0, unreadFileCount: 0,
  };
}

describe('TS exit candidates stay within the selected node', () => {
  const a = peer({ hostName: 'tailnet-a-exit', ip: '100.64.0.10' });
  const b = peer({ hostName: 'tailnet-b-exit', ip: '100.65.0.20' });
  const snapshot: TailscaleStatusSnapshot = {
    connected: true,
    statuses: [status('ts-b', [b]), status('ts-a', [a])],
  };

  it('keeps another control plane out of choices while retaining a manually saved exit', () => {
    const options = exitNodeOptions(tsNodeStatus(snapshot, 'ts-a')?.peers ?? [], 'manual-a', L);
    expect(devices(options).map(([value]) => value)).toEqual([a.ip, 'manual-a']);
    expect(options.map(([value]) => value)).not.toContain(b.ip);
  });

  it('never borrows peers when the selected node has no frame', () => {
    const missing = { ...snapshot, statuses: [status('ts-b', [b])] };
    expect(tsNodeStatus(missing, 'ts-a')?.peers ?? []).toEqual([]);
    expect(tsNodeStatus(missing, undefined)?.peers ?? []).toEqual([]);
    expect(exitNodeOptions(tsNodeStatus(missing, 'ts-a')?.peers ?? [], 'manual-a', L)).toEqual([
      ['', '<none>'], ['manual-a', 'manual-a'], [EXIT_CUSTOM, '<custom>'],
    ]);
  });
});

/** 只取设备行（掐掉首尾的「无 / 自定义…」），断言时不必每条都数偏移。 */
const devices = (opts: readonly SelectOption[]) => opts.slice(1, -1);
const labelOf = (opts: readonly SelectOption[], value: string) =>
  opts.find((o) => o[0] === value)?.[1];
const disabledOf = (opts: readonly SelectOption[], value: string) =>
  opts.find((o) => o[0] === value)?.[2];

describe('exitNodeOptions：列全部 peer（不再按 exitNodeOption 过滤）', () => {
  /**
   * 牙：把「列全部」改回「只列 exitNodeOption」（例如给 `peers` 加一道
   * `.filter((p) => p.exitNodeOption)`）→ 未广告的那台整行消失 → 本条转红。
   */
  it('未广告出口的 peer 也在列表里，且被禁用 + 标注原因', () => {
    const opts = exitNodeOptions([peer({ hostName: 'adv' }), peer({ hostName: 'plain', exitNodeOption: false })], '', L);
    expect(devices(opts).map((o) => o[0])).toEqual(['100.64.0.3', '100.64.0.5']);
    expect(disabledOf(opts, '100.64.0.5')).toBe(true);
    expect(devices(opts)[1].slice(3)).toEqual([true, 'nonExit']);
    // 可作出口的那台不禁用、也不带「未广告」注记。
    expect(disabledOf(opts, '100.64.0.3')).toBe(false);
    expect(devices(opts)[0].slice(3)).toEqual([true, 'exit']);
  });

  it('首尾恒为「无 / 自定义…」，值分别是空串与哨兵', () => {
    const opts = exitNodeOptions([peer({ hostName: 'a' })], '', L);
    expect(opts[0]).toEqual(['', '<none>']);
    expect(opts[opts.length - 1]).toEqual([EXIT_CUSTOM, '<custom>']);
  });

  it('零 peer（核没跑 / 未登录）时只剩「无 + 自定义…」，不崩不空白', () => {
    expect(exitNodeOptions([], '', L)).toEqual([['', '<none>'], [EXIT_CUSTOM, '<custom>']]);
  });
});

describe('exitNodeOptions：使用中、在线与出口资格分别呈现', () => {
  it.each([
    [true, true, 'exit'], [true, false, 'nonExit'],
    [false, true, 'exit'], [false, false, 'nonExit'],
  ] as const)('online=%s, advertised=%s', (online, exitNodeOption, capability) => {
    const device = peer({ hostName: 'x', ip: '100.64.0.9', exitNode: true, online, exitNodeOption });
    expect(devices(exitNodeOptions([device], '', L))[0]).toEqual([
      device.ip, 'x · 100.64.0.9 · <in-use>', !exitNodeOption, online, capability,
    ]);
  });
});

describe('exitNodeOptions：当前已配置项恒豁免禁用', () => {
  it('已配置的那台即使没广告出口也可选', () => {
    const opts = exitNodeOptions(
      [peer({ hostName: 'mine', exitNodeOption: false }), peer({ hostName: 'other', exitNodeOption: false })],
      'mine',
      L
    );
    expect(disabledOf(opts, 'mine')).toBe(false);
    expect(disabledOf(opts, '100.64.0.5')).toBe(true);
    // 豁免只豁免「能不能选」，不粉饰事实：注记照旧写明未广告出口。
    expect(opts.find(([value]) => value === 'mine')?.[4]).toBe('nonExit');
  });

  it('按 ip 配置也命中（sing-box exit_node 两种写法都合法），且不另生重复行', () => {
    const opts = exitNodeOptions([peer({ hostName: 'nas', ip: '100.64.0.7', exitNodeOption: false })], '100.64.0.7', L);
    expect(devices(opts)).toHaveLength(1);
    // 该行的选项值取「已配置值」，回显✓ 落在设备行上而不是另加一行裸 IP。
    expect(devices(opts)[0][0]).toBe('100.64.0.7');
    expect(disabledOf(opts, '100.64.0.7')).toBe(false);
    expect(labelOf(opts, '100.64.0.7')).toBe('nas · 100.64.0.7');
  });

  it('未配置（空串）不豁免任何人，含 ip 为空的 peer', () => {
    const opts = exitNodeOptions([peer({ hostName: 'noip', ip: '', exitNodeOption: false })], '', L);
    expect(disabledOf(opts, 'noip')).toBe(true);
  });
});

describe('exitNodeOptions：已保存值恒可寻址（Csel 的 value 必须命中某一行）', () => {
  /**
   * 牙：删掉末尾那段兜底行 → 核没跑时下拉触发器显示空白、已配置的出口凭空消失 → 本条转红。
   * 这一格**不是**禁用豁免能替代的：豁免只能救列表里已有的行，救不了空列表。
   */
  it('peers 为空时补一行原样值（核没跑的主场景）', () => {
    const opts = exitNodeOptions([], 'ghost-host', L);
    expect(opts).toEqual([['', '<none>'], ['ghost-host', 'ghost-host'], [EXIT_CUSTOM, '<custom>']]);
  });

  it('手填的 IP（自定义出口存盘后回显）同样补得到行', () => {
    const opts = exitNodeOptions([peer({ hostName: 'a' })], '100.99.99.99', L);
    expect(opts.map((o) => o[0])).toEqual(['', '100.64.0.1', '100.99.99.99', EXIT_CUSTOM]);
  });

  it('已保存值命中列表里的 peer 时**不**补重复行', () => {
    const opts = exitNodeOptions([peer({ hostName: 'a' })], 'a', L);
    expect(opts.map((o) => o[0])).toEqual(['', 'a', EXIT_CUSTOM]);
  });

  it('哨兵值 `__custom__` 不当作已保存主机名补行', () => {
    const opts = exitNodeOptions([peer({ hostName: 'a' })], EXIT_CUSTOM, L);
    expect(opts.map((o) => o[0])).toEqual(['', '100.64.0.1', EXIT_CUSTOM]);
  });
});

describe('exitNodeOptions：排序与去重（Csel 靠 value 唯一定位选中行）', () => {
  it('在线设备在前，同一组内可作出口优先，状态与禁用独立', () => {
    const opts = exitNodeOptions(
      [
        peer({ hostName: 'z-adv-online', ip: '100.64.0.1' }),
        peer({ hostName: 'b-plain-online', ip: '100.64.0.2', exitNodeOption: false }),
        peer({ hostName: 'a-adv-offline', ip: '100.64.0.3', online: false }),
        peer({ hostName: 'a-plain-offline', ip: '100.64.0.4', online: false, exitNodeOption: false }),
        peer({ hostName: 'a-adv-online', ip: '100.64.0.5' }),
      ],
      '',
      L
    );
    expect(devices(opts).map((o) => o[1].split(' · ')[0])).toEqual([
      'a-adv-online',
      'z-adv-online',
      'b-plain-online',
      'a-adv-offline',
      'a-plain-offline',
    ]);
    expect(devices(opts).map((o) => o[3])).toEqual([true, true, true, false, false]);
  });

  /**
   * 牙：去掉去重（或把去重判据换回 hostName 之外的东西）→ 出现两个同值行 →
   * `Csel.tsx:129` 的 findIndex 永远命中第一行，第二行选不中、两行同时打勾 → 本条转红。
   */
  it('同一 peer 出现在多个 TS 节点的快照里只留一行', () => {
    const p = peer({ hostName: 'shared', ip: '100.64.0.6' });
    const opts = exitNodeOptions([p, { ...p }], '', L);
    expect(devices(opts)).toHaveLength(1);
  });

  it('同名不同机各用自己的 IP，旧主机名单独回显而不冒充排在前面的设备', () => {
    const peers = [
      peer({ hostName: 'dup', ip: '100.64.0.1', online: false, exitNodeOption: false }),
      peer({ hostName: 'dup', ip: '100.64.0.2' }),
    ];
    const initial = devices(exitNodeOptions([peers[1]], '', L))[0][0];
    expect(initial).toBe('100.64.0.2');
    expect(labelOf(exitNodeOptions(peers, '', L), initial)).toBe('dup · 100.64.0.2');
    const opts = exitNodeOptions(peers, 'dup', L);
    expect(devices(opts)).toEqual([
      ['100.64.0.2', 'dup · 100.64.0.2', false, true, 'exit'],
      ['100.64.0.1', 'dup · 100.64.0.1', true, false, 'nonExit'],
      ['dup', 'dup', true],
    ]);
    expect(disabledOf(exitNodeOptions(peers, '100.64.0.1', L), '100.64.0.1')).toBe(false);
  });

  it('hostName 缺失退到 ip 作选项值；两者皆空的 peer 无法寻址，只能丢', () => {
    const opts = exitNodeOptions(
      [peer({ hostName: '', ip: '100.64.0.8' }), peer({ hostName: '', ip: '' })],
      '',
      L
    );
    expect(devices(opts).map((o) => o[0])).toEqual(['100.64.0.8']);
    expect(labelOf(opts, '100.64.0.8')).toBe('100.64.0.8');
    // 「无」那一行的空串值没有被 peer 抢走（否则选「无」等于选那台机器）。
    expect(opts[0]).toEqual(['', '<none>']);
  });

  it('不改动入参数组（组件里 peers 来自 useState，就地排序会是隐性写状态）', () => {
    const input = [peer({ hostName: 'b' }), peer({ hostName: 'a' })];
    exitNodeOptions(input, '', L);
    expect(input.map((p) => p.hostName)).toEqual(['b', 'a']);
  });
});


describe('credential clear intent and settings projection', () => {
  it('captures the original active-or-retained revision without re-signing a changed saved node', () => {
    const saved = node({ retainedAuthKeyAvailable: false, tailscaleCredentialRevision: 'revision-A' });
    const intent = tsCredentialClearIntent(saved);
    expect(intent).toEqual({ action: 'clear', expectedCredentialRevision: 'revision-A' });
    saved.tailscaleSettings = { retainedAuthKeyAvailable: true, tailscaleCredentialRevision: 'revision-B' };
    expect(intent?.expectedCredentialRevision).toBe('revision-A');
    expect(tsCredentialClearIntent(node({}))).toBeUndefined();
    expect(tsCredentialClearIntent(node({ authKey: 'synthetic', tailscaleCredentialRevision: 'legacy-active' }))).toEqual({ action: 'clear', expectedCredentialRevision: 'legacy-active' });
  });

  it('editable settings strip raw retained secrets and metadata while preserving ordinary active keys and source tags', () => {
    const raw = { authKey: 'synthetic-active', sourceTag: 'source', retainedAuthKey: { authKey: 'synthetic-retained', controlAuthority: 'https://issuer.example' },
      retainedAuthKeyAvailable: false, tailscaleCredentialRevision: 'revision-A' };
    const settings = raw as unknown as TailscaleSettings;
    const output = buildTsSettings(settings, initTsDraft(node(settings)));
    expect(output.authKey).toBe('synthetic-active');
    expect(output.sourceTag).toBe('source');
    expect(output).not.toHaveProperty('retainedAuthKey');
    expect(output).not.toHaveProperty('retainedAuthKeyAvailable');
    expect(output).not.toHaveProperty('tailscaleCredentialRevision');
    expect(buildTsSettings(settings, initTsDraft(node(settings)), true)).not.toHaveProperty('authKey');
    expect(raw.retainedAuthKey.authKey).toBe('synthetic-retained');
  });

  it('recovers presentation metadata for the same staged target without borrowing another node or source', () => {
    const saved = node({ sourceTag: 'A', retainedAuthKeyAvailable: false, tailscaleCredentialRevision: 'revision-A' });
    const staged = { ...saved, tailscaleSettings: { sourceTag: 'A', hostname: 'edited' } };
    expect(tsCredentialSource(staged, [saved])).toBe(saved);
    const other = { ...saved, id: 'other' };
    expect(tsCredentialSource(staged, [other])).toBe(staged);
    const imported = { ...staged, tailscaleSettings: { sourceTag: 'B' } };
    expect(tsCredentialSource(imported, [saved])).toBe(imported);
  });

  it('credential errors only expose the exact finite safe reason', () => {
    expect(tsCredentialSaveErrorKey({ message: 'credentialRevisionChanged' })).toBe('ts.reasonCredentialChanged');
    expect(tsCredentialSaveErrorKey({ message: 'invalidCredentialIntent' })).toBe('ts.reasonCredentialIntent');
    expect(tsCredentialSaveErrorKey({ message: 'credentialRevisionChanged synthetic-private' })).toBe('common.saveFailed');
    expect(tsCredentialSaveErrorKey('invalidCredentialIntent')).toBe('common.saveFailed');
  });
});
