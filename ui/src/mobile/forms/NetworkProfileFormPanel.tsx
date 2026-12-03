import { configWriteFeedback } from '@/store/config-write-feedback';
import { MobileInfo } from '../MobileInfo';
import { useRef, useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import type { NetworkProfile, UserConfig } from '@/contracts/types';
import {
  buildNetworkProfile,
  isValidSsid,
  validateNetworkProfileDraft,
  type NetworkProfileFormError,
} from '@/domain/network-profile';
import { useConfig, type UseConfigResult } from '@/components/screens/settings/use-config';
import { NetworkProfileWifiChoices } from '@/components/screens/rules/NetworkProfileWifiChoices';
import { toast } from '@/lib/error-handler';
import { editRoute } from '@/lib/staged-config';
import { useStagingActive } from '@/store/use-staging-active';
import { MobileListEditor } from '../settings/SettingsChrome';
import { FormSheet } from './FormSheet';
import { useMobileFormStore } from './form-store';

export function NetworkProfileFormPanel({
  instanceId,
  profileId,
  onSaved,
}: {
  instanceId: string;
  profileId?: string;
  onSaved?: (profileId: string) => void;
}): ReactElement {
  const { t } = useTranslation();
  const closeInstance = useMobileFormStore((s) => s.closeInstance);
  const cfg = useConfig();
  const title = t(profileId ? 'rules.networkProfile.editTitle' : 'rules.networkProfile.newTitle');
  const close = (): void => closeInstance(instanceId);

  /* 配置读取态（桌面 `ConfigShell`）：加载中 / 读失败带重试。不在读失败时画一张空表 ——
     那张空表一提交就会拿「空集合 + 新场景」覆盖掉盘上全部场景。 */
  if (cfg.config === null) {
    const failed = !cfg.loading;
    return (
      <FormSheet
        compact
        title={title}
        onRequestClose={close}
        closeLabel={t('common.close')}
        cancelLabel={t('common.close')}
        submitLabel={failed ? t('common.retry') : undefined}
        onSubmit={failed ? () => void cfg.reload() : undefined}
      >
        <p className="m-form-msg">{failed ? t('common.configLoadFail') : t('common.loading')}</p>
      </FormSheet>
    );
  }

  const base = profileId ? cfg.config.networkProfiles?.find((p) => p.id === profileId) : undefined;
  /* 编辑的那个场景已被删（别处删掉、或暂存被撤销）：说清楚，不悄悄变成「新建」。 */
  if (profileId && !base) {
    return (
      <FormSheet
        compact
        title={title}
        onRequestClose={close}
        closeLabel={t('common.close')}
        cancelLabel={t('common.close')}
      >
        <p className="m-form-msg">{t('rules.networkProfile.missing')}</p>
      </FormSheet>
    );
  }
  return (
    <ProfileForm
      instanceId={instanceId}
      config={cfg.config}
      update={cfg.update}
      base={base}
      onSaved={onSaved}
    />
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
  config: UserConfig;
  update: UseConfigResult['update'];
  base?: NetworkProfile;
  onSaved?: (profileId: string) => void;
}): ReactElement {
  const { t } = useTranslation();
  const tr = (key: string, vars?: Record<string, unknown>): string => t(key, vars ?? {}) as string;
  const open = useMobileFormStore((s) => s.open);
  const closeInstance = useMobileFormStore((s) => s.closeInstance);
  const hasInstance = useMobileFormStore((s) => s.hasInstance);
  const stagingEnabled = useStagingActive();
  const isEdit = base !== undefined;

  const [id] = useState(() => base?.id ?? `np-${crypto.randomUUID()}`);
  const [name, setName] = useState(base?.name ?? '');
  const [ssids, setSsids] = useState<string[]>(() => [...(base?.match?.ssids ?? [])]);
  const pendingSsid = useRef<(() => void) | null>(null);
  const [enabled, setEnabled] = useState(base?.enabled ?? true);
  const [dirty, setDirty] = useState(false);
  const [error, setError] = useState<NetworkProfileFormError | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [notice, setNotice] = useState<{ tone: 'ok' | 'info' | 'err'; text: string } | undefined>();

  const touch = (): void => {
    setDirty(true);
    setError(null);
  };
  const draft = buildNetworkProfile({ name, ssids, enabled }, id, base?.name);

  const requestClose = (): void => {
    if (submitting) return;
    if (!dirty && !pendingSsid.current) {
      closeInstance(instanceId);
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: tr('rules.discardTitle'),
        message: tr('rules.discardMsg'),
        confirmLabel: tr('rules.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          closeInstance(instanceId);
        },
      },
    });
  };

  const submit = (): void => {
    if (submitting) return;
    const focusPending = pendingSsid.current;
    if (focusPending) { focusPending(); return; }
    const invalid = validateNetworkProfileDraft({ name, ssids });
    setError(invalid);
    if (invalid !== null) return;
    const profiles = config.networkProfiles ?? [];
    const next = isEdit ? profiles.map((p) => (p.id === id ? draft : p)) : [...profiles, draft];
    setSubmitting(true);
    setNotice(undefined);
    void (async () => {
      try {
        const canAnnounce = configWriteFeedback();
        await update({ networkProfiles: next }, { throwOnError: true });
        closeInstance(instanceId);
        onSaved?.(id);
        if (editRoute('networkProfiles', stagingEnabled) === 'direct' && canAnnounce()) toast.success(t('common.saved'));
      } catch (err) {
        console.error('[mobile-network-profile-form] save failed:', err);
        /* 表单可能已被关掉（异步 continuation）⇒ 先确认宿主还在再落回显。 */
        if (hasInstance(instanceId)) setNotice({ tone: 'err', text: tr('common.saveFailed') });
      } finally {
        if (hasInstance(instanceId)) setSubmitting(false);
      }
    })();
  };

  const errorKey = error === 'name' ? 'rules.networkProfile.errName'
    : error === 'noCriteria' ? 'rules.networkProfile.errNoCriteria' : 'rules.networkProfile.errSsid';

  const listLabels = {
    addLabel: tr('common.add'),
    importLabel: tr('common.bulkImport'),
    importHint: tr('settings.listImportHint'),
    removeLabel: tr('common.delete'),
    confirmLabel: tr('common.confirm'),
    cancelLabel: tr('common.cancel'),
    emptyLabel: tr('mobileRules.networkProfile.listEmpty'),
  };

  return (
    <FormSheet
      title={tr(isEdit ? 'rules.networkProfile.editTitle' : 'rules.networkProfile.newTitle')}
      onRequestClose={requestClose}
      closeLocked={submitting}
      closeLabel={tr('common.close')}
      cancelLabel={tr('common.cancel')}
      submitLabel={tr(isEdit ? 'common.save' : 'common.add')}
      submitDisabled={submitting}
      onSubmit={submit}
      notice={notice}
    >
      <div className="m-form-row">
        <label className="m-form-label" htmlFor="mnp-name">
          {tr('rules.networkProfile.name')}
          <span className="m-form-req" aria-hidden>
            *
          </span>
        </label>
        <input
          id="mnp-name"
          className="m-form-input"
          value={name}
          placeholder={tr('rules.networkProfile.namePh')}
          onChange={(e) => {
            setName(e.target.value);
            touch();
          }}
        />
        {error === 'name' && <p className="m-form-err">{tr(errorKey)}</p>}
      </div>

      <div className="m-form-row">
        <MobileInfo
          title={tr('rules.networkProfile.ssids')}
          summary={<span className="m-form-label">{tr('rules.networkProfile.ssids')}</span>}
          details={tr('rules.networkProfile.ssidsHint')}
        />
        <NetworkProfileWifiChoices mobile ssids={ssids} disabled={submitting} onSelect={ssid => {
          setSsids(current => current.includes(ssid) ? current : [...current, ssid]);
          touch();
        }} />
        <MobileListEditor
          id="mnp-ssids"
          value={ssids}
          literalEntries
          entryIdentity={(ssid) => ssid}
          validateEntry={isValidSsid}
          invalidEntryMessage={tr('rules.networkProfile.errSsid')}
          onPendingChange={(focus) => { pendingSsid.current = focus; }}
          onChange={(next) => {
            setSsids(next);
            touch();
          }}
          placeholder={tr('rules.networkProfile.ssidPh')}
          ariaLabel={tr('rules.networkProfile.ssids')}
          {...listLabels}
        />
        {error && error !== 'name' && <p className="m-form-err">{tr(errorKey)}</p>}
      </div>

      <div className="m-form-row m-form-switch">
        <div className="m-form-switch-tx">
          <MobileInfo
            title={tr('rules.networkProfile.enabled')}
            summary={<span className="m-form-label" id="mnp-enabled">{tr('rules.networkProfile.enabled')}</span>}
            details={tr('rules.networkProfile.enabledHint')}
          />
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={enabled}
          aria-labelledby="mnp-enabled"
          className={`m-form-swt${enabled ? ' on' : ''}`}
          onClick={() => {
            setEnabled(!enabled);
            touch();
          }}
        />
      </div>
    </FormSheet>
  );
}
