/**
 * DNS 一等策略工作区的资源面。
 *
 * 与规则列表同属 `DNS` 页面，但继续复用设置页已经验证过的 `useConfig().update` 漏斗：
 * DNS Server / Group / 未命中默认动作仍只有一条暂存、写盘、失败回滚路径，不在规则页另造保存协议。
 */

import { useTranslation } from 'react-i18next';
import type {
  DnsPolicyAction,
  DnsServerGroup,
  DnsServerResource,
} from '@/contracts/types';
import { toast } from '@/lib/error-handler';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { Csel, type CselGroup } from '@/components/dialogs/Csel';
import { InfoIcon } from '@/components/InfoIcon';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import {
  dnsGroupReferences,
  dnsResourceReferenceText,
  dnsServerReferences,
  isProtectedDnsServer,
  type DnsResourceReference,
} from '@/components/dialogs/dns-resource-logic';
import {
  buildDnsActionGroups,
  buildDnsRealQueryFallbackGroups,
  dnsActionFromChoice,
  dnsDefaultActionChoice,
  dnsDefaultFallbackChoice,
  dnsRealQueryFallbackChoice,
  dnsRealQueryFallbackFromChoice,
  dnsServerDescription,
  dnsServerDisplayName,
} from '@/components/dialogs/dns-action-options';
import { useConfig } from '../settings/use-config';
import SettingsDns from '../settings/SettingsDns';
import { Spinner, Switch } from '../settings/Primitives';

export type DnsWorkspaceView = 'rules' | 'servers' | 'groups' | 'system';

/*
 * 🔴 引用图与内置保护判据住在 `@/components/dialogs/dns-resource-logic`（纯 `.ts`），这里只再导出。
 *
 * 搬出去的是依赖边不是代码风格：移动端的 DNS 二级页要用**同一张**引用图做删除护栏，
 * 而从本 `.tsx` 取它会把整棵桌面工作区（连带 `SettingsDns` / `Csel`）拖进移动端闭包。
 * 既有消费点（`../settings/SettingsDns.test.ts` 从本文件 import 它们）一行未改。
 */
export {
  dnsServerReferences,
  dnsGroupReferences,
  type DnsResourceReference,
} from '@/components/dialogs/dns-resource-logic';

function viewError(t: (key: string) => string) {
  return <div className="stub"><p>{t('common.configLoadFail')}</p></div>;
}

/** Use the saved choice kind, never the translated label or a shifting group position. */
function collapsibleDnsPolicyGroups(groups: readonly CselGroup[], selected: string) {
  const options = groups.map((group) => {
    const kind = group.options[0]?.value.split(':', 1)[0];
    const id = kind === 'group' || kind === 'server' || kind === 'hosts' ? kind : 'response';
    return { ...group, id };
  });
  const current = options.find((group) => group.options.some((option) => option.value === selected));
  return { options, openGroupIds: new Set(current ? [current.id] : []) };
}

export function DnsPolicyWorkspace({ view }: { view: DnsWorkspaceView }) {
  const { t } = useTranslation();
  const { config, loading, error, update } = useConfig();
  const { armed, confirmTwice } = useConfirmTwice();
  const openDialog = useDialogStore((state) => state.open);

  const dnsServers = config?.dnsServers ?? [];
  const dnsGroups = config?.dnsServerGroups ?? [];

  if (loading) return <div className="dns-workspace-loading"><Spinner /></div>;
  if (error || !config) return viewError(t);
  const loadedConfig = config;

  const dnsConfig = config.dnsConfig ?? {
    domesticDns: 'https://223.5.5.5/dns-query',
    foreignDns: 'https://1.1.1.1/dns-query',
    enableFakeIp: true,
  };
  const dnsDefaults = config.dnsDefaults ?? {
    directServerId: 'builtin-domestic',
    proxyServerId: 'builtin-remote',
    unmatchedAction: dnsConfig.enableFakeIp === false
      ? ({ type: 'server', serverId: 'builtin-domestic' } as DnsPolicyAction)
      : ({ type: 'fakeIp' } as DnsPolicyAction),
  };

  function dnsServerName(server: DnsServerResource): string {
    return dnsServerDisplayName(server, t);
  }

  function patchDnsServer(id: string, patch: Partial<DnsServerResource>) {
    void update({
      dnsServers: dnsServers.map((server) => (server.id === id ? { ...server, ...patch } : server)),
    });
  }

  function rejectReferencedDelete(references: DnsResourceReference[]): boolean {
    if (references.length === 0) return false;
    toast.error(
      t('settings.dns.resourceInUse'),
      t('settings.dns.resourceInUseDesc', {
        refs: references.map((reference) => dnsResourceReferenceText(reference, t)).join(t('common.listSeparator')),
      }),
    );
    return true;
  }

  function requestDeleteDnsServer(id: string) {
    if (isProtectedDnsServer(id)) return;
    if (rejectReferencedDelete(dnsServerReferences(loadedConfig, id))) return;
    confirmTwice(`dns-server:${id}`, () => {
      void update({ dnsServers: dnsServers.filter((server) => server.id !== id) });
    });
  }

  function patchDnsGroup(id: string, patch: Partial<DnsServerGroup>) {
    void update({
      dnsServerGroups: dnsGroups.map((group) => (group.id === id ? { ...group, ...patch } : group)),
    });
  }

  function requestDeleteDnsGroup(id: string) {
    if (rejectReferencedDelete(dnsGroupReferences(loadedConfig, id))) return;
    confirmTwice(`dns-group:${id}`, () => {
      void update({ dnsServerGroups: dnsGroups.filter((group) => group.id !== id) });
    });
  }

  const defaultActionValue = dnsDefaultActionChoice(dnsDefaults);
  const defaultActionGroups = buildDnsActionGroups({
    servers: dnsServers,
    groups: dnsGroups,
    nodes: config.servers ?? [],
    t,
    currentValue: defaultActionValue,
    // 未命中默认没有预定义记录编辑器，因此不暴露一个只能选、不能完整配置的半能力。
    responses: ['fakeIp', 'reject'],
  });

  const defaultFallbackValue = dnsDefaultFallbackChoice(dnsDefaults);
  const defaultFallbackGroups = buildDnsActionGroups({
    servers: dnsServers,
    groups: dnsGroups,
    nodes: config.servers ?? [],
    t,
    currentValue: defaultFallbackValue,
    includeHosts: false,
    responses: ['fakeIp', 'reject'],
  });

  const realQueryFallbackValue = dnsRealQueryFallbackChoice(dnsDefaults);
  const realQueryFallbackGroups = buildDnsRealQueryFallbackGroups({
    servers: dnsServers,
    nodes: config.servers ?? [],
    t,
    currentValue: realQueryFallbackValue,
  });

  function setRealQueryFallback(value: string) {
    const realQueryFallbackAction = dnsRealQueryFallbackFromChoice(value);
    if (!realQueryFallbackAction) return;
    void update({ dnsDefaults: { ...dnsDefaults, realQueryFallbackAction } });
  }

  function commitDefaultAction(unmatchedAction: DnsPolicyAction) {
    void update({
      dnsConfig: {
        ...dnsConfig,
        enableFakeIp: unmatchedAction.type === 'fakeIp',
        fakeIpTunAutoEnable: false,
      },
      dnsDefaults: { ...dnsDefaults, unmatchedAction },
    });
  }

  function setDefaultAction(value: string) {
    commitDefaultAction(dnsActionFromChoice(value, defaultFallbackValue));
  }

  function setDefaultFallback(value: string) {
    if (dnsDefaults.unmatchedAction?.type !== 'hostsFirst') return;
    commitDefaultAction(dnsActionFromChoice(
      `hosts:${dnsDefaults.unmatchedAction.hostsServerId}`,
      value,
    ));
  }

  if (view === 'system') {
    return <SettingsDns config={config} update={update} embedded section="policy" />;
  }

  if (view === 'rules') {
    const defaultRuleTitle = t('settings.dns.defaultUnmatched');
    const fallbackRuleTitle = t('settings.dns.realQueryFallback');
    const heading = (title: string, tip: string) => (
      <div>
        <div className="card-h dns-rule-stage-title">
          <span>{title}</span>
          <InfoIcon tip={tip} triggerLabel={t('common.viewDetails', { title })} />
        </div>
      </div>
    );
    return (
      <section className="card policy-default-policy" aria-label={t('settings.dns.defaults')}>
        <div className="policy-default-row">
          {heading(defaultRuleTitle, `${t('settings.dns.builtinTag')} · ${t('rules.dnsWorkspace.defaultLast')}`)}
          <Csel
            value={defaultActionValue}
            onChange={setDefaultAction}
            {...collapsibleDnsPolicyGroups(defaultActionGroups, defaultActionValue)}
            ariaLabel={defaultRuleTitle}
            className="policy-default-action"
          />
        </div>
        {defaultActionValue === 'fakeIp' && (
          <div className="policy-default-row policy-default-detail">
            {heading(fallbackRuleTitle, t('settings.dns.realQueryFallbackHint'))}
            <Csel
              value={realQueryFallbackValue}
              onChange={setRealQueryFallback}
              {...collapsibleDnsPolicyGroups(realQueryFallbackGroups, realQueryFallbackValue)}
              ariaLabel={fallbackRuleTitle}
              className="policy-default-action"
            />
          </div>
        )}
        {dnsDefaults.unmatchedAction?.type === 'hostsFirst' && (
          <div className="policy-default-detail">
            <span>{t('rules.dnsHostsFallback')}</span>
            <Csel
              value={defaultFallbackValue}
              onChange={setDefaultFallback}
              options={defaultFallbackGroups}
              ariaLabel={t('rules.dnsHostsFallback')}
              className="policy-default-action"
            />
          </div>
        )}
      </section>
    );
  }

  if (view === 'servers') {
    return (
      <section className="dns-resource-pane">
        <div className="dns-resource-list">
          {dnsServers.map((server) => {
            const builtin = isProtectedDnsServer(server.id);
            const referenceCount = dnsServerReferences(loadedConfig, server.id).length;
            return (
              <article key={server.id} className="card dns-resource-card neutral-action-material">
                <div className="dns-resource-summary">
                  <span className="dns-resource-title">{dnsServerName(server)}</span>
                  <span className="dns-resource-meta">
                    {dnsServerDescription(server, config.servers, t)}
                    {' · '}{t('rules.dnsWorkspace.referenceCount', { count: referenceCount })}
                  </span>
                  <span className="dns-resource-actions">
                    <Switch
                      checked={server.enabled}
                      disabled={builtin}
                      tip={builtin ? t('settings.dns.builtinRequired') : undefined}
                      onChange={(enabled) => patchDnsServer(server.id, { enabled })}
                      aria-label={t('settings.dns.serverEnabled')}
                    />
                    <button
                      type="button"
                      className="btn ghost sm"
                      onClick={() => openDialog({ kind: 'dns-server', serverId: server.id })}
                    >
                      {t('common.edit')}
                    </button>
                    {!builtin && (
                      <button
                        type="button"
                        className={armed === `dns-server:${server.id}` ? 'btn ghost sm danger-text confirming' : 'btn ghost sm danger-text'}
                        onClick={() => requestDeleteDnsServer(server.id)}
                      >
                        {t(armed === `dns-server:${server.id}` ? 'common.confirmAgain' : 'common.delete')}
                      </button>
                    )}
                  </span>
                </div>
              </article>
            );
          })}
        </div>
      </section>
    );
  }

  return (
    <section className="dns-resource-pane">
      <div className="dns-resource-list">
        {dnsGroups.length === 0 && <div className="stub"><p>{t('rules.dnsWorkspace.groupsEmpty')}</p></div>}
        {dnsGroups.map((group) => {
          const memberServers = group.members
            .map((id) => dnsServers.find((server) => server.id === id))
            .filter((server): server is DnsServerResource => server != null);
          const outboundKinds = new Set(memberServers.map((server) => (
            server.outbound.type === 'node' ? `node:${server.outbound.nodeId}` : server.outbound.type
          )));
          const referenceCount = dnsGroupReferences(loadedConfig, group.id).length;
          return (
          <article key={group.id} className="card dns-resource-card neutral-action-material">
            <div className="dns-resource-summary">
              <span className="dns-resource-title">{group.name}</span>
              <span className="dns-resource-meta">
                {t(group.mode === 'race' ? 'settings.dns.groupRace' : 'settings.dns.groupFallback')}
                {' · '}{t('rules.dnsWorkspace.memberCount', { count: group.members.length })}
                {' · '}{t('rules.dnsWorkspace.referenceCount', { count: referenceCount })}
                {outboundKinds.size > 1 ? ` · ${t('rules.dnsActionMixedOutbound')}` : ''}
              </span>
              <span className="dns-resource-actions">
                <Switch
                  checked={group.enabled}
                  onChange={(enabled) => patchDnsGroup(group.id, { enabled })}
                  aria-label={t('settings.dns.groupEnabled')}
                />
                <button
                  type="button"
                  className="btn ghost sm"
                  onClick={() => openDialog({ kind: 'dns-group', groupId: group.id })}
                >
                  {t('common.edit')}
                </button>
                <button
                  type="button"
                  className={armed === `dns-group:${group.id}` ? 'btn ghost sm danger-text confirming' : 'btn ghost sm danger-text'}
                  onClick={() => requestDeleteDnsGroup(group.id)}
                >
                  {t(armed === `dns-group:${group.id}` ? 'common.confirmAgain' : 'common.delete')}
                </button>
              </span>
            </div>
          </article>
          );
        })}
      </div>
    </section>
  );
}

export default DnsPolicyWorkspace;
