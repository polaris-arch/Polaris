/**
 * 设置 → 关于（移动端）。桌面对照：`components/screens/settings/SettingsAbout.tsx`。
 *
 * 源码许可与产物条款分开显示。仓根 NOTICE 明确了 Android APK 的 GPLv3
 * 分发方式，未在同一节给 iOS 产物下结论。iOS 只指向随附许可说明。
 *
 * # 完全卸载：一句话，不是一个动作（IA §4.9）
 *
 * 桌面的危险区会去删助手、用户数据与内核，并逐项报结果（含「本平台做不到」）。移动端没有这个动作 ——
 * 卸载经系统的应用管理进行。但**不能就这么静默丢掉**：丢掉会留下「我的数据到底删没删」这个没人回答
 * 的问题。Polaris 的说明里保留系统卸载的路径及数据删除范围。
 */

import { useEffect, useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import polarisLogoUrl from '../../../../assets/branding/polaris-logo.svg?url&no-inline';
import type { AppVersionInfo } from '@/contracts/types/update';
import { systemApi, versionApi } from '@/ipc/api-client';
import { SETTINGS_ROW_GEOMETRY, SettingsGroup, SettingsRow } from './SettingsChrome';
import { usesAppleAppUpdates } from './app-update-check';
import { useWriteError, type CommitWrite } from './write-feedback';

/** 仓库根的 LICENSE（MIT，Polaris 本体源码）与 NOTICE（第三方组件 + 按平台的分发条款）。 */
const LICENSE_URL = 'https://github.com/polaris-arch/Polaris/blob/polaris-main/LICENSE';
const NOTICE_URL = 'https://github.com/polaris-arch/Polaris/blob/polaris-main/NOTICE';
const RELEASES_URL = 'https://github.com/polaris-arch/Polaris/releases';
const ISSUES_URL = 'https://github.com/polaris-arch/Polaris/issues';

/**
 * 外链只发一次 IPC，不用 `<a href>`：两者都有导航权，WebView 上一次点击会开两个标签。
 *
 * # 打开失败必须看得见（裁定 #14）
 *
 * 这条腿此前是 `catch` → `console.error` —— 也就是裁定 #14 原文点名的那个形态：有 catch，
 * 而 catch 里对用户什么都没做。真机上表现为「点了 LICENSE，什么都没发生」，用户会一直点。
 * `systemApi.openExternal` 在 Android 上要经 Intent 找一个能开 http(s) 的 Activity，**没有浏览器
 * 时它会真的失败**，不是理论风险。
 *
 * 修法是复用本屏那一套（`write-feedback.ts` 的 `commit`）而不是另造：错误落进同一张表、渲染在
 * 同一格红字里。取文换成外链那两句 —— 这条腿一个字节的配置都不写，套「保存失败」的壳会让人去查配置。
 */
const ABOUT_ACTIONS = {
  releases: { url: RELEASES_URL, label: 'settings.about.releases', icon: 'M12 3v11M8 10l4 4 4-4M4 19h16' },
  issues: { url: ISSUES_URL, label: 'settings.about.reportIssue', icon: 'M12 3a9 9 0 1 0 .01 0M12 8v5M12 16h.01' },
  license: { url: LICENSE_URL, label: null, icon: 'M6 3h9l4 4v14H6zM9 12h6M9 16h4' },
  notice: { url: NOTICE_URL, label: 'settings.about.notice', icon: 'M12 3a9 9 0 1 0 .01 0M12 11v5M12 8h.01' },
} as const;

function ExternalAction({ id, commit }: { id: keyof typeof ABOUT_ACTIONS; commit: CommitWrite }): ReactElement {
  const { t } = useTranslation();
  const action = ABOUT_ACTIONS[id];
  const error = useWriteError(id);
  return (
    <div className="m-about-action" data-setting={id} style={SETTINGS_ROW_GEOMETRY}>
      <button type="button" className="m-settings-btn" data-external={id}
        onClick={() => { commit(id, systemApi.openExternal(action.url), () => t('mobileSettings.about.openLinkFailed')); }}>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
          <path d={action.icon} />
        </svg>
        {action.label ? t(action.label) : 'LICENSE'}
      </button>
      {error && <p className="m-about-link-error" data-write-error={id} role="status">{error}</p>}
    </div>
  );
}

/** Validate the native version payload at runtime; desktop and mobile share coreVersion. */
export function narrowVersionInfo(payload: unknown): AppVersionInfo | null {
  if (typeof payload !== 'object' || payload === null) return null;
  const p = payload as Record<string, unknown>;
  if (typeof p.appVersion !== 'string' || typeof p.coreVersion !== 'string') return null;
  return {
    appVersion: p.appVersion,
    coreVersion: p.coreVersion,
    // 基线只进「关于」页的展示位，缺了不该把整段版本号一起打掉。
    coreBaseline: typeof p.coreBaseline === 'string' ? p.coreBaseline : '',
  };
}

export function AboutPage({ commit }: { commit: CommitWrite }): ReactElement {
  const { t } = useTranslation();
  const isIOS = usesAppleAppUpdates();
  const [info, setInfo] = useState<AppVersionInfo | null>(null);

  useEffect(() => {
    void versionApi
      .getInfo()
      .then((payload) => setInfo(narrowVersionInfo(payload)))
      .catch(() => undefined);
  }, []);

  return (
    <>
      <SettingsGroup>
        <div className="m-about-hero" data-setting="about-version" style={SETTINGS_ROW_GEOMETRY}>
          <img src={polarisLogoUrl} width={64} height={64} alt="" />
          <h2>Polaris</h2>
          <p className="m-about-version">
            {info?.appVersion ? `v${info.appVersion}` : '—'}
            {info?.coreVersion ? ` · sing-box ${info.coreVersion}` : ''}
          </p>
          <p className="m-about-intro">{t('settings.about.intro')}</p>
          <p className="m-about-note">{t('settings.about.noTelemetry')}</p>
          <div className="m-about-actions">
            {!isIOS && <ExternalAction id="releases" commit={commit} />}
            <ExternalAction id="issues" commit={commit} />
          </div>
          <p className="m-about-note">{t('mobileSettings.about.uninstallNote')}</p>
        </div>
      </SettingsGroup>

      <SettingsGroup header={t('mobileSettings.about.licenseBlock')}>
        <SettingsRow
          first
          id="license-source"
          label={t('mobileSettings.about.licenseSource')}
          desc={t('mobileSettings.about.licenseSourceValue')}
        />
        <SettingsRow
          id="license-artifact"
          label={t('mobileSettings.about.licenseArtifact')}
          desc={t(isIOS
            ? 'mobileSettings.about.licenseArtifactNotice'
            : 'mobileSettings.about.licenseArtifactValue')}
        />
        <div className="m-about-actions m-about-license-actions">
          <ExternalAction id="license" commit={commit} />
          <ExternalAction id="notice" commit={commit} />
        </div>
      </SettingsGroup>
    </>
  );
}
