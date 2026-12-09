/**
 * 「规则 → DNS」工作区：解析规则与 DNS 资源视图。
 *
 * 内容顺序：优先级链 → 系统保护规则帮助 → 自定义规则数 → 有序规则列表 → 未命中默认动作。
 * 对应桌面 `RulesScreen.tsx`（plane='dns'）的 :640-745。
 *
 * 规则、服务器与服务器组共用工作区；切换标签不进入导航栈。
 *
 * # 本批做不到的两处，各自在场且带可见理由（IA §3.3 第 2 条）
 *
 * 1. **系统保护规则设置面板**：桌面在这里内嵌 `SettingsDns`（`DnsPolicyWorkspace` 的
 *    `view="system"`）。移动端将三条规则的说明和设置入口指引放在标题旁的帮助中。
 * 2. **未命中默认动作的修改**：桌面用 `Csel`，移动端对应物是 `select-sheet`；但它的选项集要
 *    `buildDnsActionGroups` 那整套（服务器 / 分组 / Hosts / 响应动作四个分组），
 *    与「加/改 DNS 服务器」的表单是同一条腿，一起归后续线。**当前值照常显示** ——
 *    隐藏它等于让用户以为默认动作不存在。
 */

import { useState, type ReactElement, type ReactNode } from 'react';
import { ReferenceLinkIcon } from '@/components/Icons';
import { dnsResourceReferenceText, type DnsResourceReference } from '@/components/dialogs/dns-resource-logic';
import {
  ActionSheet,
  Cards,
  EmptyState,
  GroupedReferenceDetails,
  InlineError,
  OrderedList,
  PriorityFlow,
  Switch,
} from './Primitives';
import { DNS_SYSTEM_RULES } from '@/domain/dns-system-rules';
import { RuleRow } from './RuleRow';
import { MobileInfo } from '../../MobileInfo';
import type { RuleRowBinding } from './TrafficSegment';

/** Display names and formatted references come from the same config as the mutation guards. */
export interface DnsResourceRow {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  builtin?: boolean;
  references: readonly DnsResourceReference[];
}

const DNS_REFERENCE_GROUP: Record<DnsResourceReference['scope'], string> = {
  policy: 'mobileRules.seg.dns',
  group: 'rules.dnsWorkspace.groupsTab',
  server: 'rules.dnsWorkspace.shortServersTab',
  defaults: 'rules.chainDefault',
};

function DnsResourceReferences({ row, t }: { row: DnsResourceRow; t: DnsSegmentProps['t'] }): ReactElement {
  const [open, setOpen] = useState(false);
  if (!row.references.length)
    return <span className="mr-reference-empty" role="img" aria-label={t('resources.unreferenced')}>–</span>;
  const summary = t('rules.dnsWorkspace.referenceCount', { count: row.references.length });
  return <>
    <button type="button" className="rc-reference-info" aria-label={summary} aria-haspopup="dialog"
      aria-expanded={open} onClick={() => setOpen(true)}>
      <ReferenceLinkIcon combinedStroke />
      <bdi>{row.references.length}</bdi>
    </button>
    {open && <ActionSheet title={row.name} actions={[]} onClose={() => setOpen(false)} closeLabel={t('common.close')}
      body={<GroupedReferenceDetails summary={summary} titleOf={kind => t(DNS_REFERENCE_GROUP[kind])}
        entries={row.references.map(reference => ({
          kind: reference.scope,
          label: reference.scope === 'defaults' ? dnsResourceReferenceText(reference, t) : reference.name,
        }))} />} />}
  </>;
}

export interface DnsSegmentProps {
  t: (key: string, vars?: Record<string, unknown>) => string;
  rows: readonly RuleRowBinding[];
  /** Settings’ shared selector controls; supplied by the Rules config owner. */
  defaultControls: ReactNode;
  /** `hostsFirst` 时的「未命中后的服务器」；其余动作为 undefined。 */
  defaultFallbackText?: string;
  errorOf: (key: string) => string | undefined;
  /** 帮助中的设置入口指引。 */
  systemPaneAbsentReason: string;
}

export function DnsSegment({
  t,
  rows,
  defaultControls,
  defaultFallbackText,
  systemPaneAbsentReason,
  errorOf,
}: DnsSegmentProps): ReactElement {
  const systemRulesTitle = t('rules.dnsWorkspace.systemRules');
  return (
    <>
      <section className="mr-dns-context">
        <Cards>
          <PriorityFlow
            label={t('rules.dnsWorkspace.priority')}
            steps={[
              { id: 'system', label: t('rules.dnsWorkspace.systemStage'), active: true },
              { id: 'custom', label: t('rules.chainCustom') },
              { id: 'default', label: t('rules.chainDefault') },
            ]}
          />
        </Cards>
        <div className="mr-card-h">
          <span>{systemRulesTitle}</span>
          <MobileInfo title={systemRulesTitle} details={
            <section className="mr-dns-help">
              <p className="mr-dns-help-order">{t('rules.dnsWorkspace.systemRulesAlwaysFirst')}</p>
              <dl>
                {DNS_SYSTEM_RULES.map(({ scope, action }) => (
                  <div key={scope}><dt>{t(scope)}</dt><dd>{t(action)}</dd></div>
                ))}
              </dl>
              <p className="mr-dns-help-foot">{systemPaneAbsentReason}</p>
            </section>
          } />
        </div>
      </section>

      <section className="mr-dns-custom">
        <div className="mr-card-h">
          <span>{t('rules.chainCustom')}</span>
          <MobileInfo title={t('rules.chainCustom')} details={t('rules.priorityTip')} />
        </div>
        <InlineError text={errorOf('order:dns')} />

        {/* 有序列表：DNS 规则同样是「首个命中生效」，同样恒单列。 */}
        {rows.length === 0 ? (
          <EmptyState text={t('rules.empty')} />
        ) : (
          <OrderedList label={t('rules.chainCustom')}>
            {rows.map((row, i) => (
              <RuleRow
                key={row.rule.id}
                {...row}
                t={t}
                plane="dns"
                index={i}
                error={errorOf(`rule:${row.rule.id}`)}
                isFirst={i === 0}
                isLast={i === rows.length - 1}
              />
            ))}
          </OrderedList>
        )}
      </section>

      {/* 未命中默认动作：桌面 `DnsPolicyWorkspace.tsx:240-267`，位置同样在规则列表之后。 */}
      <section className="mr-card">
        <div className="mr-dns-default-options">{defaultControls}</div>
        {defaultFallbackText != null && (
          <div className="mr-note">
            {t('rules.dnsHostsFallback')} · {defaultFallbackText}
          </div>
        )}
      </section>
    </>
  );
}

/** Shared by the two peer DNS resource tabs; rule order is handled separately. */
export function DnsResourcePage({
  t,
  rows,
  emptyText,
  enableLabel,
  onToggle,
  onEdit,
  onDelete,
  deleteConfirmingId,
  errorOf,
}: {
  t: (key: string, vars?: Record<string, unknown>) => string;
  rows: readonly DnsResourceRow[];
  emptyText: string;
  enableLabel: string;
  onToggle: (id: string, next: boolean) => void;
  onEdit: (id: string) => void;
  onDelete: (id: string) => void;
  /** 处于「再点一次即删」武装态的那一行（状态由屏单点持有，同规则行 / 资源行）。 */
  deleteConfirmingId: string | null;
  errorOf: (key: string) => string | undefined;
}): ReactElement {
  if (rows.length === 0) return <EmptyState text={emptyText} />;
  return (
    <div className="m-item-grid mr-scene-grid" data-flow="multi">
      {rows.map((row) => {
        const confirming = deleteConfirmingId === row.id;
        return (
          <article key={row.id} className="mr-scene-card page-content-surface" aria-label={row.name}>
            <div className="mr-scene-head">
              <div className="rc-title-line">
                <h3 className="mr-row-title">{row.name}</h3>
                <DnsResourceReferences row={row} t={t} />
              </div>
              <div className="mr-scene-actions">
                <Switch
                  id={`mr-dnsres-${row.id}`}
                  label={`${enableLabel} ${row.name}`}
                  disabledReason={row.builtin === true ? t('settings.dns.builtinRequired') : undefined}
                  checked={row.enabled}
                  onChange={() => onToggle(row.id, !row.enabled)}
                  disabled={row.builtin === true}
                />
                <button type="button" className="m-settings-btn" onClick={() => onEdit(row.id)}>
                  {t('common.edit')}
                </button>
                {row.builtin !== true && (
                  <button
                    type="button"
                    className={confirming ? 'm-settings-btn danger confirming' : 'm-settings-btn'}
                    data-scene-danger=""
                    onClick={() => onDelete(row.id)}
                  >
                    {confirming ? t('common.confirmAgain') : t('common.delete')}
                  </button>
                )}
              </div>
            </div>
            <div className="mr-row-sub mr-scene-detail">{row.description}</div>
            <InlineError text={errorOf(`dnsres:${row.id}`)} />
          </article>
        );
      })}
    </div>
  );
}
