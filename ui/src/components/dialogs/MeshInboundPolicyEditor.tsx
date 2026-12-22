/** Desktop mesh inbound policy editor; the pure submit boundary is shared with mobile. */
import { useTranslation } from 'react-i18next';
import type { MeshInboundGrant, MeshInboundPolicy, ServerConfig } from '@/contracts/types';
import { InfoIcon } from '../InfoIcon';
import { Csel } from './Csel';
import { FieldRenderer } from './FieldSpec';
import { meshInboundHelp, meshLanForwardField, meshLanForwardSupported, newMeshInboundGrant } from './mesh-inbound-policy';
export { normalizeMeshInboundPolicy, meshInboundPolicyError, applyMeshInboundPolicy } from './mesh-inbound-policy';

const split = (text: string): string[] => text.split(/[\n,]/).map((part) => part.trim());

export function MeshInboundPolicyEditor({ value, onChange, idPrefix, protocol }: {
  value: MeshInboundPolicy | undefined;
  onChange: (next: MeshInboundPolicy | undefined) => void;
  idPrefix: string;
  protocol: ServerConfig['protocol'];
}) {
  const { t } = useTranslation();
  const services = value?.mode === 'services' ? value : undefined;
  const mode = value?.mode === 'services' ? 'legacy' : value?.mode ?? 'legacy';
  const canForwardGrant = protocol !== 'ikev2-client';
  const rules = value?.mode === 'allowlist' ? value.rules : [];
  const edit = (index: number, next: MeshInboundGrant) => onChange({
    mode: 'allowlist', rules: rules.map((rule, i) => i === index ? next : rule),
  });
  return (
    <div className="fld">
      <div className="fld-l fld-l-info">
        <span>{t('meshInbound.title')}</span>
        <InfoIcon tip={meshInboundHelp(t, protocol === 'tailscale')} triggerLabel={t('common.viewDetails', { title: t('meshInbound.title') })} />
      </div>
      <Csel
        id={`${idPrefix}-mesh-inbound-mode`}
        ariaLabel={t('meshInbound.title')}
        value={mode}
        options={[
          { value: 'legacy', label: t('meshInbound.legacy') },
          { value: 'block', label: t('meshInbound.block') },
          { value: 'allowlist', label: t('meshInbound.allowlist') },
        ]}
        onChange={(next) => onChange(next === 'legacy' ? undefined : next === 'block' ? { mode: 'block' } : { mode: 'allowlist', rules: [] })}
      />
      {mode === 'legacy' && meshLanForwardSupported(protocol) && <>
        <FieldRenderer spec={meshLanForwardField(protocol)} value={services?.forward}
          onChange={(forward) => onChange({ mode: 'services', forward: forward === true, targetCidrs: services?.targetCidrs ?? [] })} />
        {services?.forward && <>
          <label className="fld-l" htmlFor={`${idPrefix}-mesh-lan-cidrs`}>{t('meshInbound.destCidrs')}</label>
          <input id={`${idPrefix}-mesh-lan-cidrs`} className="input mono" dir="ltr" spellCheck={false}
            value={services.targetCidrs.join(',')}
            onChange={(event) => onChange({ ...services, targetCidrs: event.target.value.split(',') })}
            placeholder="192.168.1.0/24, fd12:3456::/64" />
        </>}
      </>}
      {mode === 'allowlist' && <>
        {rules.length === 0 && <div className="warn-line" role="status">{t('meshInbound.emptyBlocks')}</div>}
        {rules.map((rule, index) => <div key={index} className="fld">
          <div className="fld-l">{t('meshInbound.rule', { number: index + 1 })}</div>
          <label className="fld-l" htmlFor={`${idPrefix}-mesh-source-${index}`}>{t('meshInbound.source')}</label>
          <input id={`${idPrefix}-mesh-source-${index}`} className="input mono" value={rule.sourceCidrs.join(', ')}
            onChange={(event) => edit(index, { ...rule, sourceCidrs: split(event.target.value) })}
            placeholder={t('meshInbound.sourcePlaceholder')} />
          <div className="fld-l">{t('meshInbound.network')}</div>
          <Csel id={`${idPrefix}-mesh-network-${index}`} ariaLabel={t('meshInbound.network')}
            value={rule.network} onChange={(network) => edit(index, { ...rule, network: network as MeshInboundGrant['network'] })}
            options={[{ value: 'tcp', label: 'TCP' }, { value: 'udp', label: 'UDP' }, { value: 'both', label: 'TCP + UDP' }]} />
          <label className="fld-l" htmlFor={`${idPrefix}-mesh-ports-${index}`}>{t('meshInbound.ports')}</label>
          <input id={`${idPrefix}-mesh-ports-${index}`} className="input mono" value={rule.ports.join(', ')}
            onChange={(event) => edit(index, { ...rule, ports: split(event.target.value) })}
            placeholder={t('meshInbound.portsPlaceholder')} />
          <div className="fld-l">{t('meshInbound.target')}</div>
          <Csel id={`${idPrefix}-mesh-target-${index}`} ariaLabel={t('meshInbound.target')}
            value={rule.target} onChange={(target) => edit(index, { ...rule, target: target as MeshInboundGrant['target'], targetCidrs: undefined })}
            options={[
              { value: 'local', label: t('meshInbound.local') },
              ...(canForwardGrant || rule.target === 'forward'
                ? [{ value: 'forward', label: t('meshInbound.forward'), disabled: !canForwardGrant }] : []),
            ]} />
          {rule.target === 'forward' && <>
            <div className="fld-l fld-l-info">
              <label htmlFor={`${idPrefix}-mesh-dest-${index}`}>{t('meshInbound.destCidrs')}</label>
              {canForwardGrant && <InfoIcon tip={t(protocol === 'masque-client' ? 'meshInbound.masqueLanForwardHint' : 'meshInbound.forwardBoundary')} />}
            </div>
            <input id={`${idPrefix}-mesh-dest-${index}`} className="input mono" value={(rule.targetCidrs ?? []).join(', ')}
              onChange={(event) => edit(index, { ...rule, targetCidrs: split(event.target.value) })}
              placeholder={t('meshInbound.destCidrsPlaceholder')} readOnly={!canForwardGrant} />
            {!canForwardGrant && <div className="warn-line">{t('meshInbound.ikev2ForwardUnavailable')}</div>}
          </>}
          <button type="button" className="btn ghost sm" onClick={() => onChange({ mode: 'allowlist', rules: rules.filter((_, i) => i !== index) })}>
            {t('meshInbound.remove')}
          </button>
        </div>)}
        <button type="button" className="btn ghost sm" onClick={() => onChange({ mode: 'allowlist', rules: [...rules, newMeshInboundGrant()] })}>
          {t('meshInbound.add')}
        </button>
      </>}
    </div>
  );
}
