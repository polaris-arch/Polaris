import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import type { InstalledApp } from '@/contracts/types';

export type AppMatchKind = 'process' | 'app' | 'geosite' | 'geoip';
type MatchTab = { id: AppMatchKind; label: string };

interface Props {
  identity?: 'process' | 'app';
  active: AppMatchKind;
  onChange: (kind: AppMatchKind) => void;
  geosite: ReadonlySet<string>;
  geoip: ReadonlySet<string>;
  identities: readonly string[];
  apps?: readonly InstalledApp[] | null;
  available: ReadonlySet<string>;
  onRemove: (kind: AppMatchKind, value: string) => void;
  mobileTabs?: (items: MatchTab[], label: string) => ReactNode;
}

/** Tabs only switch candidates. All selected conditions remain visible and match independently. */
export function AppMatchConditions({
  identity, active, onChange, geosite, geoip, identities, apps, available, onRemove, mobileTabs,
}: Props) {
  const { t } = useTranslation();
  const heading = t('rules.conditions');
  const tabs: MatchTab[] = [
    { id: 'geosite', label: t('appAdd.matchDomain') },
    { id: 'geoip', label: t('appAdd.matchIp') },
  ];
  if (identity) {
    tabs.unshift({ id: identity, label: identity === 'app' ? t('mobileRules.seg.apps') : t('appAdd.matchProcess') });
  }
  const selected = tabs.flatMap(({ id, label }) => {
    const values = id === 'geosite' ? geosite : id === 'geoip' ? geoip : identities;
    return [...values].map((value) => {
      const missing = (id === 'geosite' || id === 'geoip') && !available.has(`${id}-${value}`);
      const name = id === 'app' ? apps?.find((app) => app.packageName === value)?.label || value : value;
      return (
        <button
          key={`${id}-${value}`}
          type="button"
          className={mobileTabs ? 'app-match-remove' : `aad-sel-chip${missing ? ' miss' : ''}`}
          onClick={() => onRemove(id, value)}
          aria-label={`${t('rules.removeCondition')} ${label} ${name === value ? value : `${name} ${value}`}`}
          aria-description={missing ? t('rules.candidateNotLocal') : undefined}
          data-tip={!mobileTabs && missing ? t('rules.candidateNotLocal') : undefined}
        >
          <span className={mobileTabs ? `mr-pill${missing ? ' warn' : ''}` : 'aad-sel-value'}>
            <span className="aad-sel-k">{label}</span>
            <bdi>{name}</bdi>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.2} aria-hidden="true">
              <path d="M5 5l14 14M19 5L5 19" />
            </svg>
          </span>
        </button>
      );
    });
  });

  return (
    <>
      <div className={mobileTabs ? 'm-form-label' : 'fld-l'}>
        {heading} <span className={mobileTabs ? 'm-form-opt' : 'aad-hint'}>{t('rules.combineOr')}</span>
      </div>
      {mobileTabs ? mobileTabs(tabs, heading) : (
        <div className="sub-tabs form-tabs" data-form-segments role="group" aria-label={heading}>
          {tabs.map(({ id, label }) => (
            <button key={id} type="button" className={id === active ? 'on' : undefined}
              aria-pressed={id === active} onClick={() => onChange(id)}>
              {label}
            </button>
          ))}
        </div>
      )}
      {selected.length > 0 && <div className="aad-tag-sel">{selected}</div>}
    </>
  );
}
