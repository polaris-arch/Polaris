// HOT receipts settle directly; only explicit restart scheduling uses the existing attributed lifecycle path.
/**
 * 移动端的**待应用 / 待保存操作条** —— 落进外壳早就备好的 `.m-pending-slot`。
 *
 * # 接线之前那个槽位恒空
 *
 * 三个产生方在移动端俱在（节点变更 / 订阅刷新 / 设置改动），而差集的两条腿（pull 与 push）
 * 一条都没挂 ⇒ `store.pendingChanges` 恒为空对象、`staged-config-store` 的条目没有任何呈现面。
 * 后果是移动端上「保存了但还没进核」这件事**完全不可见**：用户改完设置、界面毫无反应，
 * 而核里跑的还是旧配置。喂数那半在 `app-wiring.ts`（pull + PUSH + started/stopped/自动更新四个触发点），
 * 本文件是它的呈现面。
 *
 * # 判定全部复用桌面那份纯逻辑，本文件不新造一条
 *
 * `components/layout/pending-bar-logic.ts` 的 `composeBarView(A, B)` 是两个正交维度的合成
 * （A=staged 前端未落盘 / B=pending 磁盘 vs 运行核），**不是一个状态机**（硬塞成状态机会得到
 * 16 格里 8 个不可达）。移动端另起一套等于让同一份状态在两个客户端上得到两种解释。
 * 复用的还有：`applyOutcome`（apply 排程结果 → 下一态）、`applyStateOnLifecycle`
 * （本次 applyId/generation 的终态收场，中间 stopped 不判失败）、
 * `APPLY_CONFIRM_TIMEOUT_MS`（12s 兜底）。
 *
 * 桌面 `PendingChangesBar.tsx` 本体不能直接复用：它的外观全落在 `.pending-bar` / `.btn flow` /
 * `.pd-pop` 这些类上，而这些类住在 `prototype.css` / `components.css` —— 桌面那条五层层叠链，
 * `import` 即违约契约 A1（`MobileShell` 头注早登记过这条）。
 *
 * # 三处与桌面**不同**的处置，逐条写明为什么
 *
 * ① **明细走 `FormSheet`，不是桌面那种向上弹的 popover。** 条上的文字区就是入口（同桌面 `.pb-tx`），
 *    点开后内容与桌面 `.pd-pop` 同一份口径：待保存组（逐条撤销，同一个 `revert(id)` + 同一句 toast）、
 *    配置变更行、added / modified / removed 三组节点名（`pendingNodeGroups`，id 回落同桌面）。
 *    `.pd-pop` 的定位依赖桌面 docked 条，长列表在停靠区里也放不下；`FormSheet` 本文件已在用，
 *    自带滚动、遮罩与返回键出栈。没有可列的明细时文字区不是按钮，不开空面板。
 *    B 维的短说明「已保存的改动仍待应用」照旧保留。
 * ② **「重置」的二次确认走 `useConfirmTwice`**（与桌面同一份实现、同一个 2600ms）。这颗按钮一次
 *    误点丢光全部未保存编辑，而移动端的手指比鼠标更容易误点；其余动作都不销毁用户输入，不设闸。
 * ③ **保存冲突就地呈现，不开弹窗。** 桌面在 `conflict !== null` 时开 `StagedConflictDialog` 逐项选择，
 *    弹窗层住在 `components/dialogs/**`（契约 A1 禁入）。不处理的话，用户点「保存」会得到
 *    **什么都没发生**（`save()` 在冲突时把 `saveStatus` 退回 idle 并 return false）——正是本轮在修的
 *    那类静默。这里落成条上的一档：标题说「保存冲突」、副行列出冲突项的名字，两颗按钮
 *    [用我的]（`resolveConflict` 全量）/ [取消]（`dismissConflict`，改动仍留在暂存里）。
 *    ⚠️ 如实登记射程：这是**整批**裁决，不是桌面那样的逐项裁决。逐项面归表单批。
 */

import { useRef, useState, type ReactElement } from 'react';
import { api } from '@/ipc';
import { restartReasonKeys } from '@/components/dialogs/restart-apply-reasons';
import { FormSheet } from './forms/FormSheet';
import { ImpactApplySummary, impactApplyDisclosure } from '@/shared/ImpactApplySummary';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { usePendingApply } from '@/components/layout/use-pending-apply';
import {
  ACTION_LABEL,
  hasPendingWork,
  pendingConfigDetails,
  pendingNodeGroups,
  type BarActionId,
} from '@/components/layout/pending-bar-logic';
import { toast } from '@/lib/error-handler';

// Visual priority only: keep Apply prominent when both Save and Apply are offered.
const PRIMARY_ACTIONS: readonly BarActionId[] = ['retryApply', 'apply', 'retryPersistence', 'retryHost', 'retrySave', 'save'];

/** 「重置」的原地二次确认 key（同桌面 `PendingChangesBar` 的 `RESET_KEY`）。 */
const RESET_KEY = 'mobile-reset-pending';
const REVERT_SAVED_KEY = 'mobile-revert-saved-proxy-settings:';

function focusPageAfterBarCloses(bar: HTMLDivElement | null): () => void {
  const page = bar?.closest('.m-shell')?.querySelector<HTMLElement>('.m-page');
  return () => {
    if (!bar || !page) return;
    // A detail sheet normally returns to its opener. The last edit removes both.
    requestAnimationFrame(() => {
      if (!bar.isConnected && document.activeElement === document.body && !document.hidden &&
          !document.querySelector('[aria-modal="true"], [data-overlay="privacy-lock"]')) {
        page.focus({ preventScroll: true });
      }
    });
  };
}

export function MobilePendingBar(): ReactElement | null {
  const {
    t, pending, stagedEntries, saveStatus, pendingPhase, view,
    apply, clearFailure, runApplyAction, onApply,
    restartPrompt, setRestartPrompt, impactChoice,
  } = usePendingApply();
  const servers = useAppStore((s) => s.servers);
  const conflict = useStagedConfigStore((s) => s.conflict);
  const { armed, confirmTwice } = useConfirmTwice();
  const barRef = useRef<HTMLDivElement>(null);
  const [detailOpen, setDetailOpen] = useState(false);
  const configDetails = detailOpen && pending.restartDeferred ? pendingConfigDetails(pending, t) : null;

  /* ── 冲突档：优先于常规合成（用户点了保存却什么都没发生，先把这件事说清楚）─────────── */
  if (conflict !== null && conflict.length > 0) {
    return (
      <div className="m-pending m-pending-err" role="status" aria-live="polite">
        <div className="m-pending-text">
          <b>{t('home.stagedConflictTitle')}</b>
          <span className="m-pending-detail">{conflict.map((c) => c.label).join(' · ')}</span>
        </div>
        <div className="m-pending-acts">
          <button
            type="button"
            className="m-pending-btn"
            onClick={() => useStagedConfigStore.getState().dismissConflict()}
          >
            {t('common.cancel')}
          </button>
          <button
            type="button"
            className="m-pending-btn m-pending-primary"
            onClick={() =>
              void useStagedConfigStore.getState().resolveConflict(conflict.map((c) => c.entryId))
            }
          >
            {t('home.stagedConflictMine')}
          </button>
        </div>
      </div>
    );
  }

  // 明细随最后一项一起消失时收起，免得下一批改动出现时面板自己弹开。
  const detail = stagedEntries.length > 0 || hasPendingWork(pending);
  if (detailOpen && !detail) setDetailOpen(false);
  if (!view.visible && restartPrompt === null && impactChoice.prompt === null) return null;

  const runAction = (id: BarActionId): void => {
    switch (id) {
      case 'reset':
        confirmTwice(RESET_KEY, () => {
          const hadDrafts = useStagedConfigStore.getState().entries.length > 0;
          useStagedConfigStore.getState().reset();
          if (hadDrafts && useStagedConfigStore.getState().entries.length === 0) {
            toast.success(t('home.pendingResetDone'));
          }
        });
        return;
      case 'revertSaved': {
        const token = pending.savedSettingsRevertToken;
        if (!token) return;
        confirmTwice(REVERT_SAVED_KEY + token, async () => {
          try {
            if (!await api.proxy.revertSavedSettings(token)) {
              toast.error(t('common.saveFailed'));
              return;
            }
            clearFailure();
          } catch {
            toast.error(t('common.saveFailed'));
          }
        });
        return;
      }
      case 'save':
      case 'retrySave': {
        const restoreFocus = focusPageAfterBarCloses(barRef.current);
        void useStagedConfigStore.getState().save().then(saved => { if (saved) restoreFocus(); });
        return;
      }
      default:
        runApplyAction(id);
    }
  };

  const confirming = view.actions.find(({ id }) => id === 'reset' && armed === RESET_KEY
    || id === 'revertSaved' && armed === REVERT_SAVED_KEY + pending.savedSettingsRevertToken)?.id;
  const primary = !confirming && PRIMARY_ACTIONS.find(id => view.actions.some(action => action.id === id && !action.disabled));

  // 文字区：有可列的明细时是入口（按钮），否则只是说明（不给一颗点了也打不开的按钮）。
  const text = (
    <>
      <span className="m-pending-title">
        <b>{armed === RESET_KEY ? t('home.pendingResetShortConfirm') : t(view.titleKey, view.titleVars)}</b>
        {detail && (
          <svg className="m-pending-caret" aria-hidden="true" viewBox="0 0 16 16" fill="none">
            <path d="m4 6 4 4 4-4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
        )}
      </span>
      {view.accountDetailKeys?.map(key => <span className="m-pending-detail" key={key}>{t(key)}</span>)}
      {view.detailKey !== '' && (apply.nativeRetirements?.length || pending.nativeRetirements?.length || apply.host && apply.host.phase !== 'settled') ? (
        <span className="m-pending-detail">{t(view.detailKey)}</span>
      ) : saveStatus !== 'saving' && pendingPhase === 'pending' && (
        <span className="m-pending-detail">{t('home.pendingSavedStillNeedsApply')}</span>
      )}
    </>
  );

  return (
    <div
      ref={barRef}
      className={`m-pending${view.err ? ' m-pending-err' : ''}`}
      role="status"
      aria-live="polite"
    >
      {detail ? (
        <button
          type="button"
          className="m-pending-text"
          aria-expanded={detailOpen}
          aria-haspopup="dialog"
          onClick={() => setDetailOpen(true)}
        >
          {text}
        </button>
      ) : <div className="m-pending-text">{text}</div>}
      <div className="m-pending-acts" data-revert-pair={view.actions.length === 2 && view.actions[0].id === 'revertSaved'}>
        {view.actions.map((a) => {
          const arming = a.id === confirming;
          return (
            <button
              key={a.id}
              type="button"
              className={`m-pending-btn${a.id === primary ? ' m-pending-primary' : ''}${
                a.id === 'revertSaved' ? ' m-pending-revert' : a.id === 'reset' ? ' m-pending-reset' : ''
              }${
                arming ? ' m-pending-confirming confirming' : ''
              }`}
              disabled={a.disabled}
              onClick={() => runAction(a.id)}
            >
              {arming ? t('common.confirm') : t(a.id === 'dismissApply' && apply.persistenceRecoveryEnded ? 'home.pendingExitPersistenceRecoveryBtn' : ACTION_LABEL[a.id])}
            </button>
          );
        })}
      </div>
      {detailOpen && detail && (
        <FormSheet compact title={t(view.titleKey, view.titleVars)}
          onRequestClose={() => setDetailOpen(false)} closeLabel={t('common.close')}>
          {stagedEntries.length > 0 && (
            <section>
              <h3 className="m-pending-h">{t('home.pendingGroupStaged')}</h3>
              {stagedEntries.map((e) => (
                <div className="m-pending-row" key={e.id}>
                  <span>{e.label}</span>
                  <button
                    type="button"
                    className="m-pending-btn"
                    onClick={() => {
                      const restoreFocus = focusPageAfterBarCloses(barRef.current);
                      useStagedConfigStore.getState().revert(e.id);
                      toast.success(t('home.pendingRevertedOne'));
                      restoreFocus();
                    }}
                  >
                    {t('home.pendingRevertOne')}
                  </button>
                </div>
              ))}
            </section>
          )}
          {configDetails && (
            <section>
              {configDetails.heading && <h3 className="m-pending-h">{configDetails.heading}</h3>}
              {configDetails.rows.map(row => <div className="m-pending-row" key={row}>{row}</div>)}
            </section>
          )}
          {pendingNodeGroups(pending, servers).map((g) => (
            <section key={g.key}>
              <h3 className="m-pending-h">{t(g.labelKey)}</h3>
              {g.rows.map((r) => <div className="m-pending-row" key={r.id}>{r.name}</div>)}
            </section>
          ))}
        </FormSheet>
      )}
      {impactChoice.prompt !== null && (
        <FormSheet compact title={t('home.impactApplyTitle')}
          onRequestClose={impactChoice.dismiss} closeLabel={t('common.close')}
          cancelLabel={t('common.cancel')} submitLabel={t('home.impactApplyConfirm')}
          submitDisabled={impactApplyDisclosure(impactChoice.prompt).blocked}
          onSubmit={() => {
            const prompt = impactChoice.prompt;
            if (prompt && !impactApplyDisclosure(prompt).blocked) void onApply(undefined, undefined, prompt.token);
          }}>
          <ImpactApplySummary prompt={{ coreImpacts: impactChoice.prompt.coreImpacts, hostEffects: impactChoice.prompt.hostEffects }} />
        </FormSheet>
      )}
      {restartPrompt !== null && (
        <FormSheet
          compact
          title={t('home.restartApplyTitle')}
          onRequestClose={async () => {
            setRestartPrompt(null);
            try {
              await api.proxy.cancelRuntimeRestart(restartPrompt.token);
            } catch {
              toast.error(t('errors.operationFailed'));
            }
          }}
          closeLabel={t('common.close')}
          cancelLabel={t('home.restartApplyKeepConnection')}
          submitLabel={t('home.restartApplyConfirm')}
          onSubmit={() => void onApply(restartPrompt.token)}
        >
          <p className="m-form-msg">{t('home.restartApplyDescription')}</p>
          <ul>{restartReasonKeys(restartPrompt.reasons).map((key) => <li key={key}>{t(key)}</li>)}</ul>
        </FormSheet>
      )}
    </div>
  );
}
