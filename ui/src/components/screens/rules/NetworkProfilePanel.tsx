import { FloatingActions } from '@/shared/FloatingActions';
/* Desktop network profiles and their existing edit dialog. */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import type { NetworkProfile } from '@/contracts/types';
import { useEffectiveRules } from '@/store/app-store';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { api } from '@/ipc';
import type { MacWifiPermissionState } from '@/ipc/api/network-profiles';
import {
  buildNetworkProfile,
  criteriaSummary,
  isValidSsid,
  networkProfileWifiOverlaps,
  profileRowStatus,
  PROFILE_MATCH_KEYS,
  profileRefCounts,
  validateNetworkProfileDraft,
  type NetworkProfileFormError,
  type ProfileMatch,
} from '@/domain/network-profile';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import { Csel } from '@/components/dialogs/Csel';
import { Modal } from '@/components/dialogs/Modal';
import { InfoIcon } from '@/components/InfoIcon';
import { NetworkProfileIcon, PlusIcon } from '@/components/Icons';
import { useConfig, type UseConfigResult } from '../settings/use-config';
import { ListEditor } from '../settings/ListEditor';
import { Spinner, Switch, TextInput } from '../settings/Primitives';
import { shellPlatformFromDataOs } from '../settings/settings-logic';
import { useResolvedProbes } from './network-profile-probes';
import { MatchDot } from './MatchDot';
import { NetworkProfileWifiChoices, useWifiForegroundRefresh, type MacWifiPermissionRead } from '@/shared/NetworkProfileWifiChoices';
import { NetworkProfileWifiOverlap } from '@/shared/NetworkProfileWifiOverlap';

/** 场景列表行的命中态一行（桌面专用排版；圆点本身与移动端共用 `MatchDot`）。 */
function MatchLine({ match, t }: { match: ProfileMatch; t: TFunction }) {
  const text = t(PROFILE_MATCH_KEYS[match]);
  return (
    <div className="card-sub np-match" style={{ marginTop: 4 }}>
      <MatchDot match={match} label={text} />
      {text}
    </div>
  );
}

function ProfileList({ config, update }: { config: NonNullable<UseConfigResult['config']>; update: UseConfigResult['update'] }) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const { armed, confirmTwice } = useConfirmTwice();
  const trafficRules = useEffectiveRules('route');
  const dnsRules = useEffectiveRules('dns');
  const profiles = useMemo(() => config.networkProfiles ?? [], [config.networkProfiles]);
  const { resolved } = useResolvedProbes(config);

  const commit = (next: NetworkProfile[]) => {
    void update({ networkProfiles: next });
  };

  if (profiles.length === 0) {
    return (
      <div className="stub network-profile-empty">
        <p>{t('rules.networkProfile.empty')}</p>
      </div>
    );
  }

  return (
    <div className="dns-resource-list">
      {profiles.map((profile) => {
        const refs = profileRefCounts(profile.id, trafficRules, dnsRules);
        const summary = criteriaSummary(profile);
        const status = profileRowStatus(profile, resolved);
        const delKey = `network-profile:${profile.id}`;
        const confirming = armed === delKey;
        return (
          <article key={profile.id} className="card dns-resource-card neutral-action-material">
            <div
              className="dns-resource-summary"
              style={{ gridTemplateColumns: 'minmax(0,1fr) auto' }}
            >
              <span className="dns-resource-title">
                {profile.name}
                {!profile.enabled && (
                  <span className="pill" style={{ marginInlineStart: 6 }}>
                    {t('rules.networkProfile.disabledBadge')}
                  </span>
                )}
              </span>
              <span className="dns-resource-actions">
                <Switch
                  checked={profile.enabled}
                  onChange={(enabled) =>
                    commit(profiles.map((p) => (p.id === profile.id ? { ...p, enabled } : p)))
                  }
                  aria-label={t('rules.networkProfile.enabled')}
                />
                <button
                  type="button"
                  className="btn ghost sm"
                  onClick={() => open({ kind: 'network-profile', profileId: profile.id })}
                >
                  {t('common.edit')}
                </button>
                <button
                  type="button"
                  className={confirming ? 'btn ghost sm danger-text confirming' : 'btn ghost sm danger-text'}
                  onClick={() =>
                    confirmTwice(`network-profile:${profile.id}`, () =>
                      commit(profiles.filter((p) => p.id !== profile.id)),
                    )
                  }
                >
                  {t(confirming ? 'common.confirmAgain' : 'common.delete')}
                </button>
              </span>
              <span className="dns-resource-meta" style={{ gridColumn: '1 / -1', whiteSpace: 'pre-wrap' }}>
                {summary.count > 0 && <>{t('rules.networkProfile.ssidSummary', { count: summary.count, names: `\u2068${summary.sample}\u2069` })}{' · '}</>}
                {t('rules.networkProfile.refs', { route: refs.route, dns: refs.dns })}
              </span>
              <div style={{ gridColumn: '1 / -1' }}>
                {status.state === 'ok' && <MatchLine match={status.match} t={t} />}
                {status.state === 'unavailable' && <div className="warn-line">{t(status.messageKey)}</div>}
                <NetworkProfileWifiOverlap overlaps={networkProfileWifiOverlaps(profile, profiles)} />
                {/* 删除有引用的场景：原地二次点击的武装态里说清后果（spec §6.2「删除有引用的场景时二次确认，
                    并说明这些规则会停止生效」）。规则本身不动 —— 悬空引用按 fail-closed 不生成（§3.4-2）。 */}
                {confirming && refs.route + refs.dns > 0 && (
                  <div className="err-line">
                    {t('rules.networkProfile.deleteRefsWarn', { count: refs.route + refs.dns })}
                  </div>
                )}
              </div>
            </div>
          </article>
        );
      })}
    </div>
  );
}

/** 加载 / 失败态的外壳（口径同 `DnsResourceState`）。 */
function ConfigShell({
  instanceId,
  titleId,
  title,
  render,
}: {
  instanceId: string;
  titleId: string;
  title: string;
  render: (cfg: UseConfigResult & { config: NonNullable<UseConfigResult['config']> }) => React.ReactNode;
}) {
  const { t } = useTranslation();
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const close = () => closeInstance(instanceId);
  const cfg = useConfig();
  if (cfg.loading || cfg.error || !cfg.config) {
    return (
      <Modal
        titleId={titleId}
        title={title}
        icon={<NetworkProfileIcon />}
        onClose={close}
        className="entry-form-dlg form-dialog-material"
        footer={
          <>
            <button type="button" className="btn ghost" onClick={close}>{t('common.close')}</button>
            {cfg.error && (
              <button type="button" className="btn flow" onClick={() => void cfg.reload()}>
                {t('common.retry')}
              </button>
            )}
          </>
        }
      >
        {cfg.loading ? (
          <div className="dns-workspace-loading"><Spinner /></div>
        ) : (
          <div className="stub"><p>{t('common.configLoadFail')}</p></div>
        )}
      </Modal>
    );
  }
  return <>{render({ ...cfg, config: cfg.config })}</>;
}

export default function NetworkProfilesScreen() {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const { config, update, loading, error, reload } = useConfig();
  const title = t('rules.networkProfile.title');
  return (
    <section className="screen network-profile-screen">
      <h1 className="sr-only">{title}</h1>
      <FloatingActions direct={
        <button type="button" className="floating-actions-trigger"
          aria-label={t('rules.networkProfile.add')} disabled={!config || loading || !!error}
          onClick={() => open({ kind: 'network-profile' })}>
            <PlusIcon />
        </button>
      } />

      {loading ? (
        <div className="dns-workspace-loading"><Spinner /></div>
      ) : error || !config ? (
        <div className="stub">
          <p>{t('common.configLoadFail')}</p>
          <button type="button" className="btn flow" onClick={() => void reload()}>{t('common.retry')}</button>
        </div>
      ) : <ProfileList config={config} update={update} />}
    </section>
  );
}

function Field({
  label,
  tip,
  required,
  children,
}: {
  label: string;
  tip?: string;
  required?: boolean;
  children: React.ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <div className="fld">
      <span className="fld-l">
        {label}
        {required && <span className="req-star"> *</span>}
        {tip && <InfoIcon tip={tip} triggerLabel={t('common.viewDetails', { title: label })} />}
      </span>
      {children}
    </div>
  );
}

const MAC_WIFI_PERMISSION_HELP = {
  servicesDisabled: 'rules.networkProfile.macWifiServicesDisabled',
  notDetermined: 'rules.networkProfile.macWifiPermissionHint',
  denied: 'rules.networkProfile.macWifiPermissionDenied',
  restricted: 'rules.networkProfile.macWifiPermissionRestricted',
  readFailed: 'rules.networkProfile.macWifiPermissionReadFailed',
  timedOut: 'rules.networkProfile.macWifiPermissionTimedOut',
} as const;

function MacWifiPermission({ status, onStatus, disabled }: {
  status?: MacWifiPermissionState;
  onStatus: (result: MacWifiPermissionRead) => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const [action, setAction] = useState<'request' | 'settings' | 'retry'>();
  const [settingsFailed, setSettingsFailed] = useState(false);
  const attempt = useRef({ id: 0, asking: false });
  const settingsReturn = useRef(false);
  const read = useCallback(async (ask: boolean) => {
    const current = attempt.current;
    if (current.asking) return;
    const id = ++current.id;
    current.asking = ask;
    const isCurrent = () => id === attempt.current.id;
    let status: MacWifiPermissionState = 'readFailed';
    try {
      const result = await api.networkProfile.requestWifiPermission(!ask);
      status = result?.state ?? 'readFailed';
    } catch {
      // Unavailable authorization status can be retried from the editor.
    }
    if (!isCurrent()) return;
    current.asking = false;
    onStatus({ status, isCurrent });
  }, [onStatus]);

  const recheck = useCallback(() => { void read(false); }, [read]);
  useEffect(() => {
    recheck();
    return () => {
      attempt.current = { id: attempt.current.id + 1, asking: false };
    };
  }, [recheck]);
  useWifiForegroundRefresh(recheck, true, settingsReturn);

  if (!status || status === 'authorized') return null;
  const actionForStatus = status === 'notDetermined' ? 'request'
    : status === 'servicesDisabled' || status === 'denied' ? 'settings'
    : status === 'restricted' ? undefined : 'retry';
  const activate = async () => {
    if (!actionForStatus || action) return;
    setAction(actionForStatus);
    try {
      if (actionForStatus === 'settings') {
        setSettingsFailed(false);
        settingsReturn.current = true;
        await api.networkProfile.openWifiLocationSettings();
      } else {
        await read(actionForStatus === 'request');
      }
    } catch {
      settingsReturn.current = false;
      setSettingsFailed(true);
    } finally {
      setAction(undefined);
    }
  };

  return (
    <div style={{ display: 'grid', gap: 'var(--sp-1)', marginBlockEnd: 'var(--sp-1)', justifyItems: 'start' }}>
      <div className="card-sub" role="status">{t(MAC_WIFI_PERMISSION_HELP[status])}</div>
      {actionForStatus && (
        <button type="button" className="btn ghost sm" disabled={disabled || !!action}
          style={{ whiteSpace: 'normal', textAlign: 'start' }}
          onClick={() => void activate()}>
          {t(actionForStatus === 'request' ? 'rules.networkProfile.wifiPermission'
            : actionForStatus === 'settings' ? 'rules.networkProfile.macWifiOpenSettings' : 'common.retry')}
        </button>
      )}
      {actionForStatus === 'settings' && settingsFailed &&
        <div className="err-line" role="alert">{t('rules.networkProfile.macWifiSettingsManual')}</div>}
    </div>
  );
}

function ProfileForm({
  instanceId,
  config,
  update,
  base,
  onSaved,
}: {
  instanceId: string;
  config: NonNullable<UseConfigResult['config']>;
  update: UseConfigResult['update'];
  base?: NetworkProfile;
  onSaved?: (profileId: string) => void;
}) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const close = () => closeInstance(instanceId);
  const isEdit = base != null;
  const [id] = useState(() => base?.id ?? `np-${crypto.randomUUID()}`);
  const [name, setName] = useState(base?.name ?? '');
  const [ssids, setSsids] = useState<string[]>(() => [...(base?.match?.ssids ?? [])]);
  const [macPermission, setMacPermission] = useState<MacWifiPermissionRead>();
  const mac = shellPlatformFromDataOs() === 'mac';
  const pendingSsid = useRef<(() => void) | null>(null);
  const [enabled, setEnabled] = useState(base?.enabled ?? true);
  const [dirty, setDirty] = useState(false);
  const [error, setError] = useState<NetworkProfileFormError | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const touch = () => {
    setDirty(true);
    setError(null);
  };
  const draft = buildNetworkProfile({ name, ssids, enabled }, id, base?.name);

  const requestClose = () => {
    if (submitting) return;
    if (!dirty && !pendingSsid.current) {
      close();
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('rules.discardTitle'),
        message: (t) => t('rules.discardMsg'),
        confirmLabel: (t) => t('rules.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          close();
        },
      },
    });
  };

  const handleSubmit = async () => {
    if (submitting) return;
    const focusPending = pendingSsid.current;
    if (focusPending) { focusPending(); return; }
    const err = validateNetworkProfileDraft({ name, ssids });
    setError(err);
    if (err) return;
    const profiles = config.networkProfiles ?? [];
    const next = isEdit ? profiles.map((p) => (p.id === id ? draft : p)) : [...profiles, draft];
    setSubmitting(true);
    try {
      await update({ networkProfiles: next }, { throwOnError: true });
      close();
      onSaved?.(id);
    } catch {
      // useConfig 已显示保存失败原因；保留弹窗和草稿供用户修正或重试。
    } finally {
      setSubmitting(false);
    }
  };

  const errorKey = error === 'name' ? 'rules.networkProfile.errName'
    : error === 'noCriteria' ? 'rules.networkProfile.errNoCriteria' : 'rules.networkProfile.errSsid';

  return (
    <Modal
      titleId="network-profile-title"
      title={t(isEdit ? 'rules.networkProfile.editTitle' : 'rules.networkProfile.newTitle')}
      icon={<NetworkProfileIcon />}
      onClose={requestClose}
      className="entry-form-dlg form-dialog-material"
      footer={
        <>
          <button type="button" className="btn ghost" onClick={requestClose} disabled={submitting}>
            {t('common.cancel')}
          </button>
          <button type="button" className="btn flow" onClick={() => void handleSubmit()} disabled={submitting}>
            {t('common.save')}
          </button>
        </>
      }
    >
      <Field label={t('rules.networkProfile.name')} required>
        <TextInput
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            touch();
          }}
          placeholder={t('rules.networkProfile.namePh')}
          aria-label={t('rules.networkProfile.name')}
        />
        {error === 'name' && <div className="err-line">{t(errorKey)}</div>}
      </Field>

      <Field label={t('rules.networkProfile.ssids')} tip={t('rules.networkProfile.ssidsHint')} required>
        {mac && <MacWifiPermission status={macPermission?.status} onStatus={setMacPermission} disabled={submitting} />}
        <NetworkProfileWifiChoices
          ssids={ssids} disabled={submitting} mac={mac} macPermission={macPermission}
          onSelect={ssid => {
            setSsids(current => current.includes(ssid) ? current : [...current, ssid]);
            touch();
          }}
          renderSavedChoices={(names, label, onChange) => (
            <Csel value="" onChange={onChange} disabled={submitting} ariaLabel={label} placeholder={label}
              className="np-saved-wifi" options={names.map(ssid => ({ value: ssid, label: `“${ssid}”` }))} />
          )}
        />
        <ListEditor
          value={ssids}
          literalEntries
          entryIdentity={(ssid) => ssid}
          validateEntry={isValidSsid}
          invalidEntryMessage={t('rules.networkProfile.errSsid')}
          onPendingChange={(focus) => { pendingSsid.current = focus; }}
          onChange={(next) => {
            setSsids(next);
            touch();
          }}
          placeholder={t('rules.networkProfile.ssidPh')}
          ariaLabel={t('rules.networkProfile.ssids')}
          addLabel={t('common.add')}
        />
        <NetworkProfileWifiOverlap overlaps={networkProfileWifiOverlaps(draft, config.networkProfiles)} />
        {error && error !== 'name' && <div className="err-line">{t(errorKey)}</div>}
      </Field>

      <div className="fld swt-row">
        <div className="swt-tx">
          <span className="swt-label">
            <b>{t('rules.networkProfile.enabled')}</b>
            <InfoIcon
              tip={t('rules.networkProfile.enabledHint')}
              triggerLabel={t('common.viewDetails', { title: t('rules.networkProfile.enabled') })}
            />
          </span>
        </div>
        <Switch
          checked={enabled}
          onChange={(next) => {
            setEnabled(next);
            touch();
          }}
          aria-label={t('rules.networkProfile.enabled')}
        />
      </div>
    </Modal>
  );
}

export function NetworkProfileDialog({
  instanceId,
  profileId,
  onSaved,
}: {
  instanceId: string;
  profileId?: string;
  onSaved?: (profileId: string) => void;
}) {
  const { t } = useTranslation();
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const close = () => closeInstance(instanceId);
  const title = t(profileId ? 'rules.networkProfile.editTitle' : 'rules.networkProfile.newTitle');
  return (
    <ConfigShell
      instanceId={instanceId}
      titleId="network-profile-title"
      title={title}
      render={({ config, update }) => {
        const base = profileId ? config.networkProfiles?.find((p) => p.id === profileId) : undefined;
        if (profileId && !base) {
          return (
            <Modal
              titleId="network-profile-title"
              title={title}
              icon={<NetworkProfileIcon />}
              onClose={close}
              className="entry-form-dlg form-dialog-material"
              footer={<button type="button" className="btn ghost" onClick={close}>{t('common.close')}</button>}
            >
              <div className="stub"><p>{t('rules.networkProfile.missing')}</p></div>
            </Modal>
          );
        }
        return <ProfileForm instanceId={instanceId} config={config} update={update} base={base} onSaved={onSaved} />;
      }}
    />
  );
}
