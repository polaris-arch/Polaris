/**
 * 自动隐私锁的闲置计时（桌面，挂在 `App.tsx`）。2026-12 按隐私锁升级设计 §5.2 改为后端判定。
 *
 * 锁不锁由后端按墙钟判定：`config_get_privacy_mode` 每次读取都按此刻的时间判断闲置是否满 10 分钟，
 * 没有 Polaris 密码时不锁（R2）。本 hook 只做两件事，逻辑与移动端共用 `armIdlePrivacyLock`：
 *  · 上报活动（`privacy_touch`）：距上次上报满 60 秒才再报；窗口失焦或进后台时立即报一次；
 *  · 让后端判一次：前台计时到点、窗口获得焦点或回到前台时。主窗关到托盘后 WebView 销毁，
 *    重开时的水合读取同样由后端判定，离开超过 10 分钟就上锁。
 *
 * 仅当开了自动隐私锁且当前未锁时武装（`shouldArmIdleLock`）。冷启动时 store 先按锁定处理，
 * 水合读到「未锁」才武装，所以挂载那次上报不会抢在冷启动判定之前（§1.3 K3）。
 * 判定失败落 toast：「没锁上」是用户会照着行动的安全承诺，不能静默。
 */

import { useEffect } from 'react';
import { useAppStore, useEffectiveConfig } from '@/store/app-store';
import { api } from '@/ipc';
import i18n from '@/i18n';
import { toast } from '@/lib/error-handler';
import { IDLE_PRIVACY_LOCK_MS, shouldArmIdleLock } from '@/domain/privacy';
import { armIdlePrivacyLock, errorCode } from '@/mobile/privacy-lock';

/** 比移动端多了 `mousemove` / `wheel`：桌面上看内容时常常只动鼠标、滚滚轮。`scroll` 挂捕获相才收得到元素内滚动。 */
const DESKTOP_IDLE_ACTIVITY_EVENTS = [
  'mousemove',
  'mousedown',
  'keydown',
  'wheel',
  'touchstart',
  'scroll',
] as const;

export function useIdlePrivacyLock(): void {
  const autoPrivacyMode = useEffectiveConfig((c) => c?.autoPrivacyMode ?? false);
  const privacyMode = useAppStore((s) => s.privacyMode);

  useEffect(() => {
    if (!shouldArmIdleLock(autoPrivacyMode, privacyMode)) return undefined;
    return armIdlePrivacyLock(
      window,
      {
        touch: (atMs) => {
          void api.privacy.touch(atMs).catch((err: unknown) => {
            console.warn('[privacy] failed to record activity:', errorCode(err));
          });
        },
        check: () => {
          void api.config.getPrivacyMode().then(
            (locked) => {
              if (locked) useAppStore.getState().setPrivacyMode(true);
            },
            (err: unknown) => {
              console.error('[privacy] idle check failed:', errorCode(err));
              toast.error(i18n.t('settings.general.autoPrivacyMode'), i18n.t('mobileSettings.general.privacyLockFailed'));
            },
          );
        },
        hidden: () => document.visibilityState === 'hidden',
      },
      IDLE_PRIVACY_LOCK_MS,
      globalThis,
      Date.now,
      { events: DESKTOP_IDLE_ACTIVITY_EVENTS, windowFocus: true },
    );
  }, [autoPrivacyMode, privacyMode]);
}
