import { useCallback, useEffect, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import type { ProxyModeType, TakeoverApplyOwner } from '@/contracts/types';
import { api } from '@/ipc';
import { IpcError } from '@/ipc/ipc-client';
import { withConfigWriteLock } from '@/lib/config-write-lock';
import { notifyDesktop } from '@/lib/desktop-notify';
import { toast } from '@/lib/error-handler';
import { useAppStore } from '@/store/app-store';
import { configWriteFeedback } from '@/store/config-write-feedback';

export const INTERCEPT_OPTS: { v: ProxyModeType; labelKey: string }[] = [
  { v: 'systemProxy', labelKey: 'home.takeoverSystemProxy' },
  { v: 'tun', labelKey: 'home.takeoverTun' },
  { v: 'manual', labelKey: 'home.takeoverManual' },
];

export function useDesktopTakeoverChange(hasConfig: boolean) {
  const { t, i18n } = useTranslation();
  const openDialog = useDialogStore((s) => s.open);
  const closeDialog = useDialogStore((s) => s.close);
  const takeoverPreviewRequest = useRef(0);
  useEffect(() => () => {
    takeoverPreviewRequest.current += 1;
  }, []);

  /* 接管模式及 FakeIP-TUN 修正在后端最新配置事务内一次完成。 */
  const applyIntercept = useCallback(
    async (v: ProxyModeType, request: number, expectedOwner?: TakeoverApplyOwner) => {
      if (!hasConfig) return;
      const canAnnounce = configWriteFeedback();
      try {
        const result = await withConfigWriteLock(async () => {
          if (request === takeoverPreviewRequest.current) {
            return api.config.setTakeover(v, expectedOwner, expectedOwner === undefined);
          }
        });
        if (!result) return;
        const { corrected, changed, owner, status, pendingApply } = result;
        // 仅在真把 false 改回 true 时提示（罕见且有实际副作用需告知）；纯消费 flag 不打扰用户。
        // toast 在主窗可见时够用，但接管方式亦可从**托盘浮层**（独立窗口，FX-tray 已加入口）切换 →
        // 主窗 toast 此时看不到，故并发一条系统通知兜底（对齐 上游 notify-user；正文不含节点身份）。
        // 审计 diag-update：此前仅 toast.info，托盘触发的 FakeIP 自动启用会被完全漏掉。
        if (corrected) {
          toast.info(i18n.t('settings.proxyMode.fakeIpAutoEnabled'));
          void notifyDesktop(
            () => i18n.t('notify.fakeIpTun.title'),
            () => i18n.t('notify.fakeIpTun.body')
          );
        }
        if (request !== takeoverPreviewRequest.current) return;
        if (owner) useAppStore.getState().setApplyRequested(owner);
        if (result.autoRebuilt && canAnnounce()) {
          toast.info(i18n.t('home.pendingReconnectScheduled'));
        } else if (!expectedOwner && status === 'saved' && changed && !pendingApply && !corrected && canAnnounce()) {
          const label = INTERCEPT_OPTS.find((option) => option.v === v)?.labelKey;
          if (label) toast.success(i18n.t('common.savedValue', { value: i18n.t(label) }));
        }
        return status;
      } catch (err) {
        if (request !== takeoverPreviewRequest.current) return;
        console.error('[desktop takeover] set intercept failed:', err);
        const code = err instanceof IpcError ? err.code : undefined;
        if (code === 'CONFIG_TAKEOVER_BLOCKED_BY_PENDING') {
          toast.warning(i18n.t('home.pendingSavedStillNeedsApply'));
        } else {
          toast.error(i18n.t(code === 'CONFIG_TAKEOVER_CONFLICT' ? 'home.pendingHotConflict' : 'settings.proxyMode.failUpdate'));
        }
      }
    },
    [hasConfig, i18n]
  );

  /* 运行中先尝试热应用。需要手动应用时才获取确认令牌。 */
  const onInterceptChange = useCallback(
    async (v: ProxyModeType) => {
      if (!hasConfig) return;
      const request = ++takeoverPreviewRequest.current;
      try {
        const status = await applyIntercept(v, request);
        if (status !== 'needsManual' || request !== takeoverPreviewRequest.current) return;
        const { owner, pendingApply } = await api.config.previewTakeover(v);
        if (request !== takeoverPreviewRequest.current) return;
        openDialog({
          kind: 'confirm',
          payload: {
            title: (t) => t('settings.proxyMode.confirmTitle'),
            message: (t) => pendingApply
              ? `${t('settings.proxyMode.confirmDesc')}\n${t('settings.proxyMode.confirmPendingNote')}`
              : t('settings.proxyMode.confirmDesc'),
            confirmLabel: (t) => t('settings.proxyMode.confirmBtn'),
            onConfirm: () => {
              closeDialog();
              void applyIntercept(v, request, owner);
            },
          },
        });
      } catch (error) {
        if (request !== takeoverPreviewRequest.current) return;
        console.error('[desktop takeover] preview intercept failed:', error);
        toast.error(t(error instanceof IpcError && error.code === 'CONFIG_TAKEOVER_CONFLICT'
          ? 'home.pendingHotConflict' : 'settings.proxyMode.failUpdate'));
      }
    },
    [hasConfig, applyIntercept, openDialog, closeDialog, t]
  );

  return onInterceptChange;
}
