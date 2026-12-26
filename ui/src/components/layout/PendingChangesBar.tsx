// HOT receipts settle directly; only explicit restart scheduling uses the existing attributed lifecycle path.
/**
 * 全局待应用/待保存操作条（原型 `.pending-bar`：CSS prototype.css:551-564 / markup L2447-2455 / 行为 L3277-3310）。
 *
 * **为什么在 layout 而不在 Home**（P2，spec §2.6 P1 / U-6）：待应用差集是**全局**语义 —— 规则页、设置页、
 * 节点页都能产生它。此前它是 `HomeScreen` 的内联卡片（靠 `screens.css` 的 `#s-home > .pending-bar`
 * override 掉 docked 专有属性），后果是「在设置页改完东西看不到任何反馈」。现挂 `AppShell` 的 `<main>` 内、
 * `.main-scroll` 与 `<StatusBar />` 之间 —— 与 `AppUpdateBanner`（`main` 顶）分居 flex 列两端，中间
 * `.main-scroll` 吸收剩余高度，两者互不挤压。因是 `main` 的直接子元素，**结构上不可能跨到侧栏上**（原型注释）。
 *
 * # 条的态 = 两个正交维度的合成，不是一个状态机（spec §2.4）
 *
 * - **A：staged**（前端，磁盘之前）—— 来自 `staged-config-store`，「重置 / 保存」作用于它。
 * - **B：pending**（磁盘 vs 运行核）—— 来自 `store.pendingChanges` + 本次 apply 的生命周期，「立即应用」作用于它。
 *
 * 硬塞成一个状态机会得到 16 个态里 8 个不可达（spec 原话）。故文案与按钮集全部由纯函数
 * `composeBarView(A, B)` 派生，本组件只负责「取两个维度的值 + 把动作接回去」。
 *
 * `.show` uses the content height so localized labels and actions can wrap.
 *
 * # 「应用中…」的收场不由 `applyPendingChanges` 的返回值定（C-8 / spec §2.5 Q8）
 *
 * `applied` 只意味着 `schedule_restart()` 已排程，**重启到底成没成走的是另一条通道**。故点完「立即应用」
 * 后条进 `applying`、不报成功。
 *
 * **收场只接受 `event:proxyLifecycle` 的本次 applyId + 有效 generation**：
 * restart 的中间 stopped 不收场；匹配的 terminal ready/failed 才决定结果。
 * 较新的显式 stop 中性取消本次等待。无归属的 started/error 广播不能证明本次 Apply 完成。
 * 监听先注册，早于命令回执到达的事件先有界缓存，再绑定回执里的 force_restart_seq。
 *
 * `.err` 态（原型 `:531`/`:534`，此前是**零使用点的死 CSS**）：toast 是 fire-and-forget（2.2s 自动消失），
 * 失败信息一闪即逝；条本身转红才是持续可见的那一份。重试 / 忽略即清红 —— 条只反映**最近一次**尝试的
 * 结果，不累积历史失败。
 */

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { StagedConflictDialog } from '@/components/dialogs/StagedConflictDialog';
import { api } from '@/ipc';
import { RestartApplyDialog } from '@/components/dialogs/RestartApplyDialog';
import { ImpactApplyDialog } from '@/components/dialogs/ImpactApplyDialog';
import { toast } from '@/lib/error-handler';
import { cn } from '@/lib/utils';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { usePendingApply } from '@/components/layout/use-pending-apply';
import {
  ACTION_LABEL,
  pendingConfigDetails,
  pendingNodeGroups,
  type BarActionId,
} from './pending-bar-logic';

/** 实心主按钮与其他动作区分。断流的那颗永远是主按钮。 */
const PRIMARY_ACTIONS: ReadonlySet<BarActionId> = new Set<BarActionId>(['apply', 'retryApply', 'retryPersistence', 'retryHost']);

/**
 * 「重置」的原地二次确认 key（原型 :4070 `reset-pending` → `confirmTwice(t,'放弃全部待应用改动？',…)`）。
 *
 * 为什么只有这一颗要闸：本条常驻主界面底部，重置与「保存」「立即应用」并排且同尺寸，一次误点
 * **丢光全部未保存编辑**；而 popover 里的逐条 `pd-x` 撤销（:296-303）只丢一条，不设闸。
 * 其余动作（保存/应用/重试/忽略）都不销毁用户输入，不该分摊弹窗疲劳。
 */
const RESET_KEY = 'reset-pending';
const REVERT_SAVED_KEY = 'revert-saved-proxy-settings:';

export default function PendingChangesBar() {
  const {
    t, pending, stagedEntries, saveStatus, view,
    apply, clearFailure, runApplyAction, onApply, applyTakeover,
    restartPrompt, setRestartPrompt, impactChoice,
  } = usePendingApply();
  const servers = useAppStore((s) => s.servers);
  const conflict = useStagedConfigStore((s) => s.conflict);
  const applyRequested = useAppStore((s) => s.applyRequested);
  /** 明细 popover 开合（原型 `.pd-pop`）。 */
  const [detailOpen, setDetailOpen] = useState(false);
  const { armed, confirmTwice } = useConfirmTwice();
  const barRef = useRef<HTMLDivElement>(null);
  const configDetails = detailOpen && pending.restartDeferred ? pendingConfigDetails(pending, t) : null;

  /* 点外部 / Esc 关闭（对齐首页出口选单、节点页 add-menu 的既有模式）。 */
  useEffect(() => {
    if (!detailOpen || typeof document === 'undefined') return;
    const onDown = (e: MouseEvent) => {
      if (!barRef.current?.contains(e.target as Node)) setDetailOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setDetailOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [detailOpen]);

  /* 冲突弹窗（Q8-b 第 4 步）。挂在条上而不是 DialogHost 栈里：它的生命周期完全由 store 的
     `conflict` 字段决定（保存那一步开、裁决/取消关），走命令式 push/pop 会多出一个能与该字段
     分叉的真值。渲染位置无所谓 —— `Modal` 是原生 `<dialog>` + top-layer。
     **必须排在 `view.visible` 早退之前**：条被隐藏时弹窗也得能显示，否则用户会遇到
     「点了保存什么也没发生」。 */
  const conflictDialog =
    conflict === null ? null : (
      <StagedConflictDialog
        conflicts={conflict}
        onResolve={(ids) => void useStagedConfigStore.getState().resolveConflict(ids)}
        onDismiss={() => useStagedConfigStore.getState().dismissConflict()}
      />
    );

  const runAction = (id: BarActionId): void => {
    switch (id) {
      case 'reset':
        // 原地二次点击（`lib/confirm-twice.ts`），不弹窗 —— 见 RESET_KEY 头注。
        confirmTwice(RESET_KEY, () => useStagedConfigStore.getState().reset());
        return;
      case 'revertSaved': {
        const token = pending.savedSettingsRevertToken;
        if (!token) return;
        confirmTwice(REVERT_SAVED_KEY + token, () => {
          void api.proxy.revertSavedSettings(token).then(
            reverted => {
              if (reverted) clearFailure();
              else toast.error(t('common.saveFailed'));
            },
            () => toast.error(t('common.saveFailed')),
          );
        });
        return;
      }
      case 'save':
      case 'retrySave':
        void useStagedConfigStore.getState().save();
        return;
      default:
        runApplyAction(id);
    }
  };

  // 确认框已确认「立即生效」的一次性请求：直接应用已保存候选（不保存草稿），跳过「立即应用」与重启二次确认。
  // onApply 守卫不放行（已有 apply 在飞等）时不换 applyRequest，意图保留到守卫状态变化后再消费。
  useEffect(() => {
    if (!applyRequested) return;
    applyTakeover(applyRequested);
  }, [applyRequested, apply.phase, apply.host?.phase, apply.host?.superseded]);
  const barVisible = view.visible || restartPrompt !== null || impactChoice.prompt !== null;
  useLayoutEffect(() => {
    const bar = barRef.current;
    const win = bar?.closest<HTMLElement>('.win');
    if (!bar || !win) return;

    const syncHeight = () => win.style.setProperty('--pending-bar-h', `${bar.getBoundingClientRect().height}px`);
    syncHeight();
    const observer = new ResizeObserver(syncHeight);
    observer.observe(bar, { box: 'border-box' });
    return () => {
      observer.disconnect();
      win.style.removeProperty('--pending-bar-h');
    };
  }, [barVisible]);
  if (!barVisible) return conflictDialog;

  /** 转圈只挂在「正在跑的那颗」上：保存在飞 → 保存钮，重启在飞 → 立即应用钮。 */
  const spins = (id: BarActionId): boolean =>
    (id === 'save' && saveStatus === 'saving') || (id === 'apply' && apply.phase === 'applying');

  return (
    <div
      className={cn('pending-bar show', view.err && 'err')}
      role="status"
      aria-live="polite"
      ref={barRef}
    >
      <span className="pb-ic" aria-hidden>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
          <path d="M10.3 3.9 2.4 18a1.9 1.9 0 0 0 1.7 2.9h15.8A1.9 1.9 0 0 0 21.6 18L13.7 3.9a1.9 1.9 0 0 0-3.4 0Z" strokeLinejoin="round" />
          <path d="M12 9v4" strokeLinecap="round" />
          <circle cx="12" cy="16.6" r="0.9" fill="currentColor" stroke="none" />
        </svg>
      </span>
      {/* `.pb-tx` 一直带着 `cursor:pointer`（prototype.css:564）却没有任何 onClick —— 假可点。
          真正缺的不是把手型去掉，而是它本该开的那个明细：「3 项待应用」不说是哪三项，用户没法判断
          现在重启值不值。接上 popover 后手型才名副其实。 */}
      <button
        type="button"
        className="pb-tx"
        aria-expanded={detailOpen}
        aria-haspopup="true"
        data-tip={t('home.pendingDetailTip')}
        onClick={() => setDetailOpen((v) => !v)}
      >
        <b>{t(view.titleKey, view.titleVars)}</b>
        {view.accountDetailKeys?.map(key => <div key={key}>{t(key)}</div>)}
        {view.detailKey !== '' && <div>{t(view.detailKey)}</div>}
      </button>
      <div className="pb-acts" data-revert-pair={view.actions.length === 2 && view.actions[0].id === 'revertSaved'}>
        {view.actions.map((a) => {
          // 武装态：翻实心红（`.btn.confirming`）+ 换文案，与原型 confirmTwice 对文字按钮的两条动作一致。
          const arming = (a.id === 'reset' && armed === RESET_KEY)
            || (a.id === 'revertSaved' && armed === REVERT_SAVED_KEY + pending.savedSettingsRevertToken);
          return (
            <button
              key={a.id}
              type="button"
              className={cn(
                'btn sm',
                a.id === 'revertSaved' ? 'warn-action' : PRIMARY_ACTIONS.has(a.id) ? 'flow' : 'ghost',
                arming && 'confirming',
              )}
              disabled={a.disabled}
              onClick={() => runAction(a.id)}
            >
              {spins(a.id) && <span className="spinner" />}
              {arming ? t(a.id === 'reset' ? 'home.pendingResetConfirm' : 'common.confirm')
                : t(a.id === 'dismissApply' && apply.persistenceRecoveryEnded ? 'home.pendingExitPersistenceRecoveryBtn' : ACTION_LABEL[a.id])}
            </button>
          );
        })}
      </div>
      {detailOpen && (
        <div className="pd-pop" role="group">
          {view.titleKey === 'home.pendingNativeCleanupUnknown' && (
            <div className="card-sub" style={{ padding: '6px 8px', whiteSpace: 'normal', overflowWrap: 'anywhere' }}>
              <b>{t(view.titleKey)}</b>
              {view.accountDetailKeys?.map(key => <p key={key}>{t(key)}</p>)}
              <p>{t('home.pendingNativeCleanupDetail')}</p>
            </div>
          )}
          {/* 待保存组：逐条可撤销（FR-3）+ 逐条标生效类别（FR-9）。撤销走「移除后重放」，
              效果等价于「这一条从未加入过」。 */}
          {stagedEntries.length > 0 && (
            <div>
              <div className="pd-h">{t('home.pendingGroupStaged')}</div>
              {stagedEntries.map((e) => (
                <div className="pd-row" key={e.id}>
                  <span className="dot idle" aria-hidden />
                  <span className="pd-l" data-tip={e.label}>
                    {e.label}
                  </span>
                  <button
                    type="button"
                    className="pd-x"
                    data-tip={t('home.pendingRevertOne')}
                    aria-label={t('home.pendingRevertOne')}
                    onClick={() => {
                      // 原型 `:4072` 撤销后 notify「已撤销该项改动」。缺它时唯一反馈是「这一行消失了」——
                      // 与「点歪了、点到别的行」在观感上无从区分，而这条动作不可撤销（撤销没有撤销）。
                      useStagedConfigStore.getState().revert(e.id);
                      toast.success(t('home.pendingRevertedOne'));
                    }}
                  >
                    <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
                      <path d="M5 5l14 14M19 5L5 19" />
                    </svg>
                  </button>
                </div>
              ))}
            </div>
          )}
          {configDetails && (
            <div>
              {configDetails.heading && <div className="pd-h">{configDetails.heading}</div>}
              {configDetails.rows.map(row => (
                <div className="pd-row" key={row}>
                  <span style={{ overflowWrap: 'anywhere' }}>{row}</span>
                </div>
              ))}
            </div>
          )}
          {/* 三组的顺序、标签与 id 回落与移动端明细同一份；只在 popover 开着时推导。 */}
          {pendingNodeGroups(pending, servers).map((g) => (
            <div key={g.key}>
              <div className="pd-h">{t(g.labelKey)}</div>
              {g.rows.map((r) => (
                <div className="pd-row" key={r.id}>
                  <span className="dot idle" aria-hidden />
                  <span className="pd-l" data-tip={r.name}>
                    {r.name}
                  </span>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}
      {conflictDialog}
      {impactChoice.prompt !== null && (
        <ImpactApplyDialog prompt={impactChoice.prompt}
          onDismiss={impactChoice.dismiss}
          onConfirm={() => { if (impactChoice.prompt) void onApply(undefined, undefined, impactChoice.prompt.token); }} />
      )}
      {restartPrompt !== null && (
        <RestartApplyDialog prompt={restartPrompt}
          onDismiss={() => {
            setRestartPrompt(null);
            void api.proxy.cancelRuntimeRestart(restartPrompt.token)
              .catch(() => toast.error(t('errors.operationFailed')));
          }}
          onConfirm={() => void onApply(restartPrompt.token)} />
      )}
    </div>
  );
}
