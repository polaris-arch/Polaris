import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ReactElement } from 'react';
import type { Rule } from '@/contracts/types';
import { PROBE_REASON_KEYS, type RuleProfileBadge } from '@/domain/network-profile';
import { RuleRow } from './RuleRow';
import { NetworkProfilesPage, type NetworkProfileRowModel } from './NetworkProfilesPage';
import { mobileReasonKey } from './network-profile-copy';

/** 插值可见的 `t`：`key` 或 `key{json}`，断言能同时看见键与插进去的值。 */
const t = (key: string, vars?: Record<string, unknown>): string =>
  vars && Object.keys(vars).length > 0 ? `${key}${JSON.stringify(vars)}` : key;

const rule: Rule = {
  id: 'r1',
  type: 'domain',
  values: ['corp.example'],
  action: 'direct',
  enabled: true,
  remarks: '公司内网',
  networkProfileId: 'np-1',
};

const noop = (): void => {};
function row(badge: RuleProfileBadge | null): string {
  return renderToStaticMarkup(
    <RuleRow
      t={t}
      rule={rule}
      index={0}
      enabled
      plane="route"
      isFirst
      isLast
      deleteConfirming={false}
      sheetOpen={false}
      onOpenSheet={noop}
      onToggle={noop}
      onMove={noop}
      onReorder={noop}
      onDuplicate={noop}
      onDelete={noop}
      networkProfileBadge={badge}
    />,
  );
}

describe('① 规则行的场景徽标（角标⑤）', () => {
  it('不挂场景 ⇒ 一个字都不画（正面对照：挂了就画）', () => {
    expect(row(null)).not.toContain('rules.networkProfile.');
    expect(row({ state: 'ok', name: '公司', match: 'unknown' })).toContain('rules.networkProfile.badge{&quot;name&quot;:&quot;公司&quot;}');
  });

  it('徽标保留正常、停用、已删除、待配置与不可用的规则说明', () => {
    const cases: Array<[RuleProfileBadge, string, boolean, string | null]> = [
      [{ state: 'ok', name: '公司', match: 'unknown' }, 'rules.networkProfile.badge{"name":"公司"}', false, null],
      [{ state: 'missing' }, 'rules.networkProfile.badgeMissing', true, 'rules.networkProfile.badgeMissingTip'],
      [{ state: 'disabled', name: '公司' }, 'rules.networkProfile.badge{"name":"公司"}', true, 'rules.networkProfile.badgeDisabledTip'],
      [
        { state: 'unavailable', name: '公司', messageKey: 'rules.networkProfile.ssidMissing' },
        'rules.networkProfile.badge{"name":"公司"}',
        true,
        'rules.networkProfile.badgeUnavailableTip{"reason":"rules.networkProfile.ssidMissing"}',
      ],
    ];
    for (const [badge, pill, warn, note] of cases) {
      const html = row(badge);
      // Only applicable profiles have a match indicator.
      const dot =
        badge.state === 'ok'
          ? '<span class="dot np-unknown" role="img" aria-label="rules.networkProfile.matchUnknown"></span>'
          : '';
      expect(html, `${badge.state}：徽标没画`).toContain(
        `${warn ? 'mr-pill warn' : 'mr-pill'}">${dot}${pill.replace(/"/g, '&quot;')}<`,
      );
      if (note === null) {
        expect(html, `${badge.state}：正常那档不该有 warn 说明行`).not.toContain('class="mr-note warn"');
      } else {
        expect(html, `${badge.state}：常驻说明缺了（§4.12）`).toContain(
          `class="mr-note warn">${note.replace(/"/g, '&quot;')}</div>`,
        );
      }
    }
  });

  it('keeps the independent DHCP resolver’s mobile wording', () => {
    expect(mobileReasonKey(PROBE_REASON_KEYS.dhcpNeedsPrivilege!)).toBe('mobileRules.networkProfile.reasonDhcpNoPermission');
    expect(mobileReasonKey(PROBE_REASON_KEYS.profileInvalid!)).toBe(PROBE_REASON_KEYS.profileInvalid);
  });
});

function page(over: Partial<Parameters<typeof NetworkProfilesPage>[0]> = {}): string {
  const el: ReactElement = (
    <NetworkProfilesPage
      t={t}
      loadState="ready"
      rows={[]}
      onRetry={noop}
      onToggle={noop}
      onEdit={noop}
      onDelete={noop}
      errorOf={() => undefined}
      openWifiSettings={async () => true}
      recheckWifiPermission={noop}
      {...over}
    />
  );
  return renderToStaticMarkup(el);
}

const ROW_OK: NetworkProfileRowModel = {
  id: 'np-1',
  name: '公司',
  enabled: true,
  summary: { count: 1, sample: ' Office Wi-Fi ' },
  refs: '2 条流量规则、1 条 DNS 规则在用',
};

describe('② 场景列表', () => {
  it('读取态三档：加载中 / 读失败（带重试）/ 就绪（列表）', () => {
    expect(page({ loadState: 'loading' })).toContain('common.loading');
    const failed = page({ loadState: 'error' });
    expect(failed).toContain('common.configLoadFail');
    expect(failed).toContain('>common.retry</button>');
    expect(failed).not.toContain('rules.networkProfile.empty');
    const ready = page({ rows: [ROW_OK] });
    expect(ready).not.toContain('rules.networkProfile.enabledHint');
    expect(ready).toContain('公司');
    expect(ready).toContain(ROW_OK.refs);
  });

  it('空列表说「还没有网络场景」（不是空白）', () => {
    expect(page({ rows: [] })).toContain('rules.networkProfile.empty');
  });

  it('renders legacy correction and disabled state without inventing matches', () => {
    const html = page({ rows: [
      { ...ROW_OK, summary: { count: 0, sample: '' }, unavailable: 'ADD-WIFI-NAME' },
      { ...ROW_OK, id: 'np-2', name: 'Off', enabled: false },
    ] });
    expect(html).toContain('<div class="mr-note warn">ADD-WIFI-NAME</div>');
    const disabled = html.slice(html.indexOf('>Off<'));
    expect(disabled).toContain('rules.networkProfile.disabledBadge');
    expect(disabled).not.toContain('ADD-WIFI-NAME');
    expect(disabled).toContain(' Office Wi-Fi ');
  });

  it('三颗动作真的通到容器（编辑 / 删除 / 启停各带自己那一行的 id）', () => {
    const seen: string[] = [];
    const el = NetworkProfilesPage({
      t,
      loadState: 'ready',
      rows: [ROW_OK],
      onRetry: noop,
      onToggle: (id, next) => seen.push(`toggle:${id}:${String(next)}`),
      onEdit: (id) => seen.push(`edit:${id}`),
      onDelete: (id) => seen.push(`delete:${id}`),
      errorOf: () => undefined,
      openWifiSettings: async () => true,
      recheckWifiPermission: noop,
    });
    /* 纯函数组件：从返回的元素树里找到三颗的 onClick / onChange 直接调（node 环境点不了按钮）。 */
    const walk = (node: unknown): void => {
      if (node === null || typeof node !== 'object') return;
      if (Array.isArray(node)) {
        node.forEach(walk);
        return;
      }
      const props = (node as { props?: Record<string, unknown> }).props;
      if (!props) return;
      if (typeof props.onClick === 'function' && typeof props.children === 'string') {
        if (props.children === 'common.edit' || props.children === 'common.delete') (props.onClick as () => void)();
      }
      if (typeof props.onChange === 'function' && props.label === 'rules.networkProfile.enabled 公司') (props.onChange as () => void)();
      walk(props.children);
    };
    walk(el);
    expect(seen.sort()).toEqual(['delete:np-1', 'edit:np-1', 'toggle:np-1:false']);
  });

  it('写失败落在那一行上（`np:<id>`）', () => {
    const html = page({ rows: [ROW_OK], errorOf: (key) => (key === 'np:np-1' ? 'SAVE-FAILED' : undefined) });
    expect(html).toContain('SAVE-FAILED');
  });
});

describe('③ 命中态（N4）：三态圆点 + 文案', () => {
  const STATES = [
    ['matched', 'dot ok', 'IN'],
    ['unmatched', 'dot idle', 'OUT'],
    ['unknown', 'dot np-unknown', 'UNKNOWN'],
  ] as const;

  it('有命中态时显示圆点和文案，停用或不可用时不显示圆点', () => {
    for (const [state, cls, text] of STATES) {
      const html = page({ rows: [{ ...ROW_OK, match: { state, text } }] });
      expect(html, state).toContain(
        `<div class="mr-note mr-np-match"><span class="${cls}" role="img" aria-label="${text}"></span>${text}</div>`,
      );
    }
    expect(page({ rows: [ROW_OK] })).not.toContain('class="dot');
  });

  it('规则行的命中态换圆点；停用、已删除或不可用时无圆点', () => {
    for (const [state, cls] of STATES) {
      expect(row({ state: 'ok', name: '公司', match: state }), state).toContain(`<span class="${cls}" role="img"`);
    }
    for (const badge of [
      { state: 'missing' },
      { state: 'disabled', name: '公司' },
      { state: 'unavailable', name: '公司', messageKey: PROBE_REASON_KEYS.profileInvalid! },
    ] as RuleProfileBadge[])
      expect(row(badge), badge.state).not.toContain('class="dot');
  });
});
