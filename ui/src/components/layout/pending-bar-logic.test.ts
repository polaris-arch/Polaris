import { describe, it, expect } from 'vitest';
import {
  pendingChangesCount,
  hasPendingWork,
  applyOutcome,
  applyReceiptState,
  nativeRetirementDebts,
  mergeNativeRetirements,
  preserveNativeRetirements,
  nativeRetirementsAfterLifecycle,
  dismissApplyState,
  settleAppliedFailure,
  hostEffectsAccepted,
  hostRetryAvailable,
  type ApplyState,
  type HostApplyState,
  runtimePersistenceRecoveryEnded,
  runtimeApplyRejectedKey,
  applyStateOnLifecycle,
  composeBarView,
  stagedPhaseOf,
  pendingPhaseOf,
  type ApplyStatus,
  type BarInput,
  type PendingPhase,
  type StagedPhase,
} from './pending-bar-logic';

const PENDING_NONE = { added: [], modified: [], removed: [], restartDeferred: false };
const PENDING_ONE = { ...PENDING_NONE, added: ['a'] };

/** 合成表的入参默认取「表第一行」（clean × none），逐格只覆盖它关心的那几项。 */
function barInput(over: Partial<BarInput> = {}): BarInput {
  return {
    stagedPhase: 'clean',
    pendingPhase: 'none',
    stagedCount: 0,
    pendingCount: 0,
    applyError: null,
    // 既有各格默认「核在跑」——它们量的是 A×B 合成，不是运行态闸门。
    // 闸门本身另有专门的 describe（见文件末「coreRunning 闸门」）。
    coreRunning: true,
    coreGeneration: 7,
    ...over,
  };
}

const ids = (input: Partial<BarInput>): string[] =>
  composeBarView(barInput(input)).actions.map((a) => a.id);

const disabledIds = (input: Partial<BarInput>): string[] =>
  composeBarView(barInput(input))
    .actions.filter((a) => a.disabled)
    .map((a) => a.id);

describe('pendingChangesCount', () => {
  // 三个集合都是「运行核尚未吃进去的差异」，都由「立即应用」解决 → 都计入。
  // 变异对照：从实现里去掉 removed 那一项 → 本条转红（条上数字会比 popover 行数少）。
  it('计数 = added + modified + removed', () => {
    expect(pendingChangesCount({ added: ['a', 'b'], modified: ['c'], removed: ['d'], restartDeferred: false })).toBe(4);
  });

  // 变异对照：去掉 modified 那一项 → 本条转红。这条同时钉住 P1 修的那个症状——
  // modified 曾恒空，导致「测速说已编辑未生效，而 bar 上没有那个节点」。
  it('只有 modified 时也必须计数（modified 不再恒空）', () => {
    expect(pendingChangesCount({ added: [], modified: ['a', 'b'], removed: [], restartDeferred: false })).toBe(2);
  });

  it('只有 removed 时也必须计数', () => {
    expect(pendingChangesCount({ added: [], modified: [], removed: ['a'], restartDeferred: false })).toBe(1);
  });

  it('全空 → 0（操作条不渲染）', () => {
    expect(pendingChangesCount({ added: [], modified: [], removed: [], restartDeferred: false })).toBe(0);
  });

  // 核未运行 / 畸形对象缺字段 → 不抛，按 0 降级
  it('畸形对象缺字段 → 不抛，恒 0', () => {
    expect(
      pendingChangesCount({} as unknown as Parameters<typeof pendingChangesCount>[0])
    ).toBe(0);
  });

  // 变异对照：把某一项的 `?? 0` 去掉 → 本条转红（后端降级/旧版载荷缺键即整条崩）。
  it('部分缺字段（只有 added）→ 按已有项计数，不抛', () => {
    expect(
      pendingChangesCount({ added: ['a'] } as unknown as Parameters<
        typeof pendingChangesCount
      >[0])
    ).toBe(1);
  });
});

describe('runtimePersistenceRecoveryEnded', () => {
  const superseded = [{ code: 'OWNER_STATE_SUPERSEDED', path: 'desired' }];
  it('ends only a confirmed superseded desired-owner recovery', () => {
    expect(runtimePersistenceRecoveryEnded('conflict', superseded)).toBe(true);
    expect(runtimePersistenceRecoveryEnded('unconfirmed', superseded)).toBe(false);
    expect(runtimePersistenceRecoveryEnded('conflict', [{ code: 'OWNER_STATE_SUPERSEDED', path: 'active' }])).toBe(false);
    expect(runtimePersistenceRecoveryEnded('conflict', [{ code: 'CONFLICT', path: 'desired' }])).toBe(false);
    expect(runtimePersistenceRecoveryEnded('conflict')).toBe(false);
  });
});

describe('applyOutcome（spec §2.5 Q8：applied 不再报成功）', () => {
  it('identifies an unconfirmed scoped exit route or paired-core protocol mismatch', () => {
    expect(applyOutcome('unconfirmed', [{ code: 'TAILSCALE_SCOPED_EXIT_UNCONFIRMED', path: 'endpoints.tailscale.scoped_exit' }]))
      .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'home.pendingScopedExitRoute' } });
    expect(applyOutcome('unconfirmed', [{ code: 'CORE_BUNDLE_MISMATCH', path: 'runtime.protocol' }]))
      .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'errors.coreBundleMismatch' } });
    for (const reasons of [undefined, [], [{ code: 'CORE_BUNDLE_MISMATCH', path: 'other' }],
      [{ code: 'UNAVAILABLE', path: 'runtime.protocol' }]]) {
      expect(applyOutcome('unconfirmed', reasons))
        .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'home.pendingHotUnconfirmed' } });
    }
  });
  // C-8：`applied` 只意味着 schedule_restart() 已排程，重启成没成走 proxyStarted/proxyError。
  // 变异对照：把 applied 腿改回 `{phase:'idle', toast:{kind:'success',…}}` → 本条转红。
  // 这正是 Q8 表第三行点名的洞：「排程了但核没起来」时旧实现会报「已应用」。
  it('tracks a scheduled restart and leaves deferred work to the pending snapshot', () => {
    expect(applyOutcome('applied')).toEqual({ phase: 'applying', toast: null });
    expect(applyOutcome('deferred')).toEqual({ phase: 'idle', toast: null });
    expect(pendingPhaseOf(applyOutcome('deferred').phase, PENDING_ONE)).toBe('pending');
  });

  // skipped = 核未运行，没有重启在飞 → 不进 applying（否则条会卡在「应用中…」等一个永不到来的
  // proxyStarted）。变异对照：把 skipped 并进 applied 腿 → 本条转红。
  it('skipped（核未运行）→ 静默回 idle', () => {
    expect(applyOutcome('skipped')).toEqual({
      phase: 'idle',
      toast: null,
    });
  });

  // IPC 失败（null）/ 未知态 → 失败 + error toast，绝不静默吞。
  // 变异对照：把 default 腿改成 `{phase:'idle', toast:null}` → 本条转红。
  it('null / undefined（IPC 失败或未知态）→ failed + error toast', () => {
    for (const s of [null, undefined]) {
      expect(applyOutcome(s)).toEqual({
        phase: 'failed',
        toast: { kind: 'error', key: 'home.pendingApplyFailed' },
      });
    }
  });

  /**
   * 「toast 说失败而条仍是琥珀」这种同一件事两个说法，此前靠 `isApplyFailure` 与
   * `applyResultToastKey` 同源来守。P4 把两者并成一个函数后，同源变成结构性成立，
   * 于是这条门改为跨 `applyOutcome` → `composeBarView` 断言：凡判 failed 的状态，条必红。
   *
   * 变异对照：把 `composeBarView` 的 `clean × applyFailed` 那格 `err` 改成 false → 本条转红。
   */
  it('凡 applyOutcome 判 failed 的状态，条必进 `.err` 红', () => {
    const ALL: (ApplyStatus | null | undefined)[] = [
      'applied',
      'deferred',
      'skipped',
      null,
      undefined,
    ];
    for (const s of ALL) {
      const phase = applyOutcome(s).phase;
      const view = composeBarView(
        barInput({ pendingPhase: pendingPhaseOf(phase, PENDING_ONE) })
      );
      expect(view.err, `状态 ${String(s)} 上「判失败」与「条转红」分叉`).toBe(phase === 'failed');
    }
  });
});

describe('hasPendingWork', () => {
  const none = { added: [], modified: [], removed: [], restartDeferred: false };

  // 变异对照：把实现改回 `pendingChangesCount(pending) > 0` → 本条转红。
  // 守的正是「保存不重启」在 UI 上完全无痕这个洞：改 mixedPort/TUN/DNS 一个节点都不动，
  // 三个数组恒空，条若只看计数就永不出现。
  it('节点差集全空但 restartDeferred → 条必须出现', () => {
    expect(hasPendingWork({ ...none, restartDeferred: true })).toBe(true);
  });

  it('全空且无欠账 → 条不出现', () => {
    expect(hasPendingWork(none)).toBe(false);
  });

  // 变异对照：把实现改成 `pending.restartDeferred === true`（丢掉计数腿）→ 本条转红。
  it('有节点差集就出现，与 restartDeferred 无关', () => {
    expect(hasPendingWork({ ...none, added: ['a'] })).toBe(true);
    expect(hasPendingWork({ ...none, added: ['a'], restartDeferred: true })).toBe(true);
  });

  // 后端降级 / 旧版载荷缺键 → 按「没有欠账」降级。**不得**因缺键把条恒亮：
  // 一条永远消不掉的「待应用」比不显示更糟（用户点「立即应用」也清不掉它）。
  it('畸形对象缺字段 → 不抛，判 false', () => {
    expect(hasPendingWork({} as unknown as Parameters<typeof hasPendingWork>[0])).toBe(false);
  });

  // 非布尔真值（后端将来若误发字符串）→ 严格比较挡住，不按 truthy 放行。
  it('restartDeferred 非严格 true 不算欠账', () => {
    expect(
      hasPendingWork({ ...none, restartDeferred: 'yes' as unknown as boolean })
    ).toBe(false);
  });
});

describe('settleAppliedFailure', () => {
  const failed: ApplyState = { phase: 'failed', reason: 'hot apply failed' };

  it('a publish outside the bar empties pending → failure ends', () => {
    expect(settleAppliedFailure(failed, false)).toEqual({ phase: 'idle', reason: null });
  });

  it('persistence debt remains → failure stays', () => {
    const persistence: ApplyState = { ...failed, persistenceOnly: true };
    expect(settleAppliedFailure(persistence, false)).toBe(persistence);
  });

  it('pending work remains → failure stays', () => {
    expect(settleAppliedFailure(failed, true)).toBe(failed);
  });

  it('unconfirmed outcome → failure stays', () => {
    const unconfirmed: ApplyState = { ...failed, transactionId: 'tx-2', reconciling: true };
    expect(settleAppliedFailure(unconfirmed, false)).toBe(unconfirmed);
    const unreconciled: ApplyState = { ...failed, transactionId: 'tx-2' };
    expect(settleAppliedFailure(unreconciled, false)).toBe(unreconciled);
  });

  it('native cleanup UNKNOWN without a registered debt → failure stays', () => {
    const unknown = applyReceiptState({ phase: 'applying', reason: null }, { status: 'nativeCleanupUnknown' });
    expect(unknown).toMatchObject({ phase: 'failed', outcomeUnknown: true });
    expect(settleAppliedFailure(unknown, false)).toBe(unknown);
  });

  it('host effects without an owner → failure stays', () => {
    const ownerless: ApplyState = { ...failed, hostReconciling: false, outcomeUnknown: true };
    expect(settleAppliedFailure(ownerless, false)).toBe(ownerless);
  });
});

// ---------------------------------------------------------------------------
// §2.4 合成呈现规则 —— 表逐行落地。表是 SoT，这里逐格钉住，改表必须同步改这里。
// ---------------------------------------------------------------------------
describe('composeBarView：A=clean 那四行', () => {
  // 变异对照：把 `case 'none'` 的 HIDDEN 换成任何 visible 视图 → 转红（条会在无事可做时常驻 36px）。
  it('clean × none → 隐藏', () => {
    expect(composeBarView(barInput()).visible).toBe(false);
  });

  // 变异对照：把 titleKey 改成 pendingStagedTitle → 转红（「待应用」被说成「待保存」，
  // 而这两句话对应的用户下一步动作完全不同）。
  it('clean × pending → 「N 项待应用」+ 仅[立即应用]', () => {
    const v = composeBarView(barInput({ pendingPhase: 'pending', pendingCount: 3 }));
    expect(v).toMatchObject({ visible: true, err: false, titleKey: 'home.pendingBarTitle' });
    expect(v.titleVars).toEqual({ count: 3 });
    expect(v.actions).toEqual([{ id: 'apply', disabled: false }]);
  });

  // restartDeferred-only：三个节点数组恒空但确有欠账。
  // 变异对照：删掉 `pendingCount === 0` 那个三元 → 条上出现「0 项待应用」→ 转红。
  it('clean × pending 且计数为 0（只有 restartDeferred）→ 不许说「0 项待应用」', () => {
    const v = composeBarView(barInput({ pendingPhase: 'pending', pendingCount: 0 }));
    expect(v.titleKey).toBe('home.pendingBarConfigOnly');
    expect(v.titleVars).toEqual({});
  });

  it('只在保存设置可撤销且未在应用时提供撤销', () => {
    const input = { savedSettingsRevertAvailable: true };
    expect(ids({ ...input, pendingPhase: 'pending' })).toContain('revertSaved');
    expect(ids({ ...input, pendingPhase: 'applyFailed' })).toContain('revertSaved');
    expect(ids({ ...input, pendingPhase: 'applying' })).toEqual(['apply']);
  });

  // 变异对照：把 apply 的 disabled 改成 false → 转红（用户能在重启在飞时再点一次，连点叠 force-restart）。
  it('clean × applying → 「应用中…」+ 按钮在位但禁用', () => {
    const v = composeBarView(barInput({ pendingPhase: 'applying' }));
    expect(v).toMatchObject({ visible: true, err: false, titleKey: 'home.pendingApplying' });
    expect(composeBarView(barInput({ pendingPhase: 'applying', reconnectScheduled: true })).titleKey)
      .toBe('home.pendingReconnectScheduled');
    expect(v.actions).toEqual([{ id: 'apply', disabled: true }]);
  });

  // 变异对照：把 err 改成 false → 转红（`.pending-bar.err` 又变回死 CSS，失败只剩 2.2s 的 toast）。
  it('clean × applyFailed → `.err` + [重试][忽略]', () => {
    const v = composeBarView(barInput({ pendingPhase: 'applyFailed' }));
    expect(v).toMatchObject({ visible: true, err: true, titleKey: 'home.pendingApplyFailed' });
    expect(v.actions).toEqual([
      { id: 'retryApply', disabled: false },
      { id: 'dismissApply', disabled: false },
    ]);
  });

  // 变异对照：把带原因那条腿删掉（恒用无原因 key）→ 转红。后端给了原因却不显示 = 用户只知道
  // 「失败了」，不知道下一步该干什么。
  it('applyFailed 有原因 ⇒ 换成带 {{reason}} 的那句', () => {
    const v = composeBarView(barInput({ pendingPhase: 'applyFailed', applyError: '核起不来' }));
    expect(v.titleKey).toBe('home.pendingApplyFailedReason');
    expect(v.titleVars).toEqual({ reason: '核起不来' });
  });
});

describe('composeBarView：A=staged 那三行 + 一格 spec 缺口', () => {
  // 变异对照：从 stagedActions 里去掉 'apply' → 转红。表里 staged×none 明写三颗按钮：
  // 有 staged 但差集为空时，「立即应用」= 保存 + 重启，仍是用户要的那条快路。
  it('staged × none → 「N 项待保存」+ [重置][保存]', () => {
    const v = composeBarView(barInput({ stagedPhase: 'staged', stagedCount: 2 }));
    expect(v).toMatchObject({ visible: true, err: false, titleKey: 'home.pendingStagedTitle' });
    expect(v.titleVars).toEqual({ count: 2 });
    expect(ids({ stagedPhase: 'staged', stagedCount: 2 })).toEqual(['reset', 'save']);
    expect(disabledIds({ stagedPhase: 'staged', stagedCount: 2 })).toEqual([]);
  });

  // 变异对照：把 titleVars 写成单个 count → 转红。这一格必须同时说出两个数，
  // 「5 项待保存 → 保存 → 2 项待应用」的收缩全靠它们对得上（S-7）。
  it('staged × pending → 两个数都要说出来', () => {
    const v = composeBarView(
      barInput({ stagedPhase: 'staged', pendingPhase: 'pending', stagedCount: 2, pendingCount: 3 })
    );
    expect(v.titleKey).toBe('home.pendingStagedAndPending');
    expect(v.titleVars).toEqual({ staged: 2, pending: 3 });
  });

  // 变异对照：删掉 pendingCount===0 的分支 → 条上出现「另有 0 项待应用」→ 转红。
  it('staged × pending 且待应用计数为 0 → 不许说「另有 0 项待应用」', () => {
    const v = composeBarView(
      barInput({ stagedPhase: 'staged', pendingPhase: 'pending', stagedCount: 2, pendingCount: 0 })
    );
    expect(v.titleKey).toBe('home.pendingStagedAndConfig');
    expect(v.titleVars).toEqual({ count: 2 });
  });

  // 表注：这一格真实可达（点完「立即应用」后在核重启完成前又改了别的）。
  // 变异对照：把 apply 的 disabled 去掉 → 转红；把 reset/save 也禁掉 → 转红
  //（重启在飞不该拦住用户继续保存别的编辑）。
  it('staged × applying → [重置][保存] 可用、[立即应用] 禁用', () => {
    const input = { stagedPhase: 'staged' as StagedPhase, pendingPhase: 'applying' as PendingPhase, stagedCount: 2 };
    expect(composeBarView(barInput(input)).titleKey).toBe('home.pendingApplyingWithStaged');
    expect(composeBarView(barInput({ ...input, reconnectScheduled: true })).titleKey)
      .toBe('home.pendingReconnectScheduledWithStaged');
    expect(ids(input)).toEqual(['reset', 'save', 'apply']);
    expect(disabledIds(input)).toEqual(['apply']);
  });

  /**
   * **spec §2.4 表里没有这一格**（已在交付里单列）。可达路径：保存成功清空 staged → apply 失败 →
   * 用户又改了别的。落法按两维各自贡献推出：A 给三颗，B 额外给[忽略]并点红。
   * 变异对照：让它退回 `clean × applyFailed` 的两颗按钮 → 转红（用户手上的 N 项待保存
   * 会连同[重置][保存]一起从条上消失，只剩一个说不清的红）。
   */
  it('staged × applyFailed（spec 缺口，按两维贡献补）→ 红 + 三颗 + [忽略]', () => {
    const input = { stagedPhase: 'staged' as StagedPhase, pendingPhase: 'applyFailed' as PendingPhase, stagedCount: 2 };
    expect(composeBarView(barInput(input)).err).toBe(true);
    expect(ids(input)).toEqual(['reset', 'save', 'apply', 'dismissApply']);
  });
});

describe('composeBarView：A 的两个动作生命周期态盖住整行 B（表末两行的 `*`）', () => {
  const ALL_B: PendingPhase[] = ['none', 'pending', 'applying', 'applyFailed'];

  // 变异对照：把 saving 的分派挪到 clean/staged 之后（不再优先）→ 表末行的 `*` 失效 → 转红。
  it('saving × 任意 B → 「保存中…」，等待热应用回执再展示应用动作', () => {
    for (const b of ALL_B) {
      const input = { stagedPhase: 'saving' as StagedPhase, pendingPhase: b, stagedCount: 2 };
      const v = composeBarView(barInput(input));
      expect(v, `B=${b}`).toMatchObject({ visible: true, err: false, titleKey: 'home.pendingSaving' });
      expect(ids(input), `B=${b}`).toEqual(['reset', 'save']);
      expect(disabledIds(input), `B=${b}`).toEqual(['reset', 'save']);
    }
  });

  // NFR-1 的 UI 面：保存失败后条目一条不丢，条给的是 [重置][重试保存]。
  // 变异对照：在这一格加上 'dismissApply'/'apply' → 转红（「忽略」一次失败的保存
  // 会让用户以为改动还在路上，而它其实哪也没去）。
  it('saveFailed × 任意 B → `.err` + [重置][重试保存]', () => {
    for (const b of ALL_B) {
      const input = { stagedPhase: 'saveFailed' as StagedPhase, pendingPhase: b, stagedCount: 2 };
      expect(composeBarView(barInput(input)).err, `B=${b}`).toBe(true);
      expect(ids(input), `B=${b}`).toEqual(['reset', 'retrySave']);
    }
  });

  it('saveFailed 恒用稳定本地化文案，不接收原始诊断', () => {
    const v = composeBarView(barInput({ stagedPhase: 'saveFailed' }));
    expect(v.titleKey).toBe('home.pendingSaveFailed');
    expect(v.titleVars).toEqual({});
  });

  // 变异对照：给任一可见格漏写 titleKey（留空串）→ 转红。一条 36px 的空白琥珀条比不显示更糟。
  it('凡可见的格必有文案', () => {
    const ALL_A: StagedPhase[] = ['clean', 'staged', 'saving', 'saveFailed'];
    for (const a of ALL_A) {
      for (const b of ALL_B) {
        const v = composeBarView(barInput({ stagedPhase: a, pendingPhase: b, stagedCount: 1, pendingCount: 1 }));
        if (!v.visible) continue;
        expect(v.titleKey, `${a} × ${b} 是一条没文案的空条`).not.toBe('');
      }
    }
  });
});

describe('两个维度各自的取值（合成的入口，不得在组件里另写一套）', () => {
  // 变异对照：把 `saveStatus !== 'idle'` 改成只判 'saving' → saveFailed 格永不可达 → 转红。
  it('stagedPhaseOf：动作态优先于条目数派生', () => {
    expect(stagedPhaseOf('idle', 0)).toBe('clean');
    expect(stagedPhaseOf('idle', 2)).toBe('staged');
    expect(stagedPhaseOf('saving', 2)).toBe('saving');
    // 保存失败后条目仍在（NFR-1），此时必须是 saveFailed 而不是 staged。
    expect(stagedPhaseOf('saveFailed', 2)).toBe('saveFailed');
  });

  // 变异对照：把 hasPendingWork 换回 `pendingChangesCount>0` → 最后一条转红
  //（restartDeferred 那笔欠账在 UI 上完全无痕）。
  it('pendingPhaseOf：本次 apply 的生命周期优先于静态差集', () => {
    expect(pendingPhaseOf('idle', PENDING_NONE)).toBe('none');
    expect(pendingPhaseOf('idle', PENDING_ONE)).toBe('pending');
    expect(pendingPhaseOf('applying', PENDING_ONE)).toBe('applying');
    expect(pendingPhaseOf('failed', PENDING_ONE)).toBe('applyFailed');
    // 差集已清空但重启还在飞：条要继续说「应用中…」，不能提前隐身。
    expect(pendingPhaseOf('applying', PENDING_NONE)).toBe('applying');
    expect(pendingPhaseOf('idle', { ...PENDING_NONE, restartDeferred: true })).toBe('pending');
  });
});

/**
 * 「立即应用」的运行态闸门。
 *
 * 变异锁：把 `gateApply` 改成恒等（不过滤）→ 下面每一条都转红。
 * 判据是**不渲染**而非禁用：禁用读作「现在不能点」，而核没在跑时这件事根本不存在
 * ——改动本就会在下次起核时带上，摆一颗按钮只会让用户以为自己漏做了一步。
 */
describe('composeBarView —— coreRunning 闸门', () => {
  const ids = (v: ReturnType<typeof composeBarView>) => v.actions.map((a) => a.id);

  it('核没跑 + 有 staged：只剩 [重置][保存]，没有「立即应用」', () => {
    const v = composeBarView(barInput({ stagedPhase: 'staged', stagedCount: 2, coreRunning: false }));
    expect(ids(v)).toEqual(['reset', 'save']);
  });

  it('核在跑且有已保存待应用的改动：保留显式 Apply', () => {
    const v = composeBarView(barInput({ stagedPhase: 'staged', pendingPhase: 'pending', stagedCount: 2, coreRunning: true }));
    expect(ids(v)).toEqual(['reset', 'save', 'apply']);
  });

  it('核没跑 + applyFailed：连「重试应用」也不出，只留「忽略」', () => {
    const v = composeBarView(
      barInput({ stagedPhase: 'clean', pendingPhase: 'applyFailed', coreRunning: false })
    );
    expect(ids(v)).toEqual(['dismissApply']);
  });

  it('核没跑 + 保存中：禁用态的那颗「立即应用」同样不渲染', () => {
    const v = composeBarView(barInput({ stagedPhase: 'saving', coreRunning: false }));
    expect(ids(v)).toEqual(['reset', 'save']);
  });
});

/**
 * **停核不产生「未保存」状态**（陈先生 2026-07-30：「我手动停止内核之后，提示我保存」）。
 *
 * 「脏/未保存」（A 维度）与「待应用差集」（B 维度）是**两个状态、两个真值源**：
 * A = `staged-config-store.entries`（渲染端，磁盘之前）；B = 后端 `pending_changes()`（磁盘 vs 运行核）。
 * 停核只动 B —— 后端没了「运行核」这个分母，差集恒空（`runtime/proxy.rs` 的 `empty()` 腿），
 * 而 `entries` 一个字节都不碰。故停核**只能**让条从有变无，绝不可能凭空长出一个「保存」。
 *
 * 这两条把该不变式钉在合成层：B 侧无论取什么值、核跑不跑，A=clean 时都不许出现[保存]/[重试保存]，
 * 文案也不许说「待保存」。变异对照：在 `composeBarView` 任一 `stagedPhase === 'clean'` 行里
 * 加一颗 `act('save')`（例如「核没跑就把「立即应用」换成「保存」」这种想当然的落法）→ 立刻转红。
 */
/**
 * 「应用中…」的收场判据（`event:proxyLifecycle` → ApplyState）。
 *
 * 这条通道存在的**全部理由**：后端 `proxyStarted/Stopped` 只由命令层发，「立即应用」触发的是后端
 * 自驱的去抖重启，两条都不发 ⇒ 条此前只能等 12s 兜底轮询。而「差集变空」**不能**代替它 ——
 * 起核失败时差集同样为空，拿它判成功会把失败报成成功。
 */
describe('applyStateOnLifecycle ownership', () => {
  const t = (key: string) => key;
  const current = { phase: 'applying' as const, reason: null, applyId: 7, mainGeneration: 10 };
  const event = { kind: 'restart' as const, terminal: true, applyId: 7, mainGeneration: 11 };
  it('keeps unrelated or missing-attribution outcomes applying while tracking their generation', () => {
    expect(applyStateOnLifecycle({ phase: 'idle', reason: null }, { ...event, phase: 'ready' }, t)).toBeNull();
    expect(applyStateOnLifecycle(current, { ...event, phase: 'ready', applyId: 8 }, t)).toEqual({ ...current, mainGeneration: 11 });
    expect(applyStateOnLifecycle(current, { ...event, phase: 'ready', applyId: undefined }, t)).toEqual({ ...current, mainGeneration: 11 });
    expect(applyStateOnLifecycle(current, { ...event, phase: 'failed', mainGeneration: 9 }, t)).toBeNull();
  });
  it.each(['ready', 'failed'] as const)('advances the floor before rejecting another apply and ignores delayed owned %s', (phase) => {
    const observed = applyStateOnLifecycle(current, { ...event, applyId: 8, mainGeneration: 12, phase: 'ready' }, t)!;
    expect(observed).toEqual({ ...current, mainGeneration: 12 });
    // Same sequence applies to buffered events delivered before the Apply receipt is bound.
    expect(applyStateOnLifecycle(observed, { ...event, phase, mainGeneration: 11 }, t)).toBeNull();
    expect(applyStateOnLifecycle(observed, { ...event, phase, mainGeneration: 13 }, t))
      .toEqual({ phase: phase === 'ready' ? 'idle' : 'failed', reason: null, mainGeneration: 13 });
  });
  it('tracks an unattributed start without completing a scheduled restart or lowering its floor', () => {
    const observed = applyStateOnLifecycle(current, { ...event, kind: 'start', phase: 'ready', applyId: undefined, mainGeneration: 12 }, t)!;
    expect(observed).toEqual({ ...current, mainGeneration: 12 });
    expect(applyStateOnLifecycle(observed, { ...event, phase: 'ready', applyId: 8, mainGeneration: 11 }, t)).toBeNull();
    expect(applyStateOnLifecycle(observed, { ...event, phase: 'ready', applyId: 8, mainGeneration: 12 }, t)).toBeNull();
    const stopped = applyStateOnLifecycle(observed, { ...event, phase: 'stopped', terminal: false, mainGeneration: 13 }, t)!;
    expect(stopped).toEqual({ ...current, mainGeneration: 13 });
    expect(applyStateOnLifecycle(stopped, { ...event, phase: 'ready', mainGeneration: 14 }, t)).toEqual({ phase: 'idle', reason: null, mainGeneration: 14 });
  });
  it.each([0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, Number.MAX_SAFE_INTEGER + 1])('invalid generation %s cannot advance the floor or complete Apply', (mainGeneration) => {
    expect(applyStateOnLifecycle(current, { ...event, phase: 'ready', mainGeneration }, t)).toBeNull();
    expect(applyStateOnLifecycle(current, { ...event, phase: 'failed', applyId: 8, mainGeneration }, t)).toBeNull();
  });
  it.each(['ready', 'failed'] as const)('keeps intermediate stopped until owned %s', (phase) => {
    const stopped = applyStateOnLifecycle(current, { ...event, phase: 'stopped', terminal: false }, t)!;
    expect(stopped.phase).toBe('applying');
    expect(applyStateOnLifecycle(stopped, { ...event, phase, mainGeneration: 12 }, t))
      .toEqual({ phase: phase === 'ready' ? 'idle' : 'failed', reason: null, mainGeneration: 12 });
  });
  it('a newer explicit stop cancels neutrally and later starts are unrelated', () => {
    const stopped = applyStateOnLifecycle(current, { ...event, kind: 'stop', phase: 'stopped', applyId: undefined }, t)!;
    expect(stopped).toEqual({ phase: 'idle', reason: null, mainGeneration: 11 });
    expect(applyStateOnLifecycle(stopped, { ...event, phase: 'ready', mainGeneration: 12 }, t)).toBeNull();
  });
  it.each([
    ['HELPER_NOT_INSTALLED', 'errors.helperNotInstalledDesc'],
    ['STARTUP_FAILED', 'errors.startupFailed'],
    ['SYSTEM_DNS_TAKEOVER_FAILED', 'errors.systemDnsTakeoverFailed'],
    [undefined, null],
  ])('localizes owned failure %s without diagnostics', (errorCode, reason) => {
    expect(applyStateOnLifecycle(current, { ...event, phase: 'failed', errorCode: errorCode ?? undefined, message: 'private diagnostic' }, t))
      .toEqual({ phase: 'failed', reason, mainGeneration: 11 });
  });
});

describe('A/B 不混同 —— 停核（只动 B）不得产出「未保存」语义', () => {
  const ALL_B: PendingPhase[] = ['none', 'pending', 'applying', 'applyFailed'];
  /** A 维度专属的动作与文案：B 侧任何取值都不得产出它们。 */
  const A_ONLY_ACTIONS = ['save', 'retrySave', 'reset'];
  const A_ONLY_TITLES = [
    'home.pendingStagedTitle',
    'home.pendingStagedAndPending',
    'home.pendingStagedAndConfig',
    'home.pendingSaving',
    'home.pendingSaveFailed',
    'home.pendingApplyingWithStaged',
  ];

  it('A=clean × B 全取值 × 核跑/不跑：没有「保存」类按钮，文案也不提「待保存」', () => {
    for (const b of ALL_B) {
      for (const coreRunning of [true, false]) {
        const v = composeBarView(
          barInput({ stagedPhase: 'clean', stagedCount: 0, pendingPhase: b, coreRunning })
        );
        for (const bad of A_ONLY_ACTIONS) {
          expect(
            v.actions.map((a) => a.id),
            `B=${b} coreRunning=${coreRunning}：B 侧凭空产出了 A 维度的「${bad}」`
          ).not.toContain(bad);
        }
        expect(
          A_ONLY_TITLES,
          `B=${b} coreRunning=${coreRunning}：B 侧的文案说成了「待保存」`
        ).not.toContain(v.titleKey);
      }
    }
  });

  // 停核后前端那次 pull 必得空集（后端无分母 → `empty()` 腿）⇒ 条整条隐身，而不是换成「保存」。
  // 变异对照：让 `pendingPhaseOf` 在核停时返回 'pending'（或让 clean × none 变 visible）→ 转红。
  it('停核后的真实入参（差集空 + 核没跑 + 无 staged）→ 条整条隐藏', () => {
    expect(pendingPhaseOf('idle', PENDING_NONE)).toBe('none');
    expect(
      composeBarView(barInput({ stagedPhase: 'clean', pendingPhase: 'none', coreRunning: false }))
        .visible
    ).toBe(false);
  });
});


describe('HOT receipt outcomes', () => {
  it('completes a committed receipt without waiting for a process lifecycle event', () => {
    expect(applyOutcome('hotApplied').phase).toBe('idle');
    expect(applyOutcome('applied').phase).toBe('applying');
  });
  it('keeps persistence pending visible without offering a second Apply', () => {
    const outcome = applyOutcome('hotDurabilityPending');
    expect(outcome).toEqual({ phase: 'durabilityPending', toast: null });
    const view = composeBarView(barInput({ pendingPhase: pendingPhaseOf(outcome.phase, PENDING_NONE) }));
    expect(view.visible).toBe(true);
    expect(view.titleKey).toBe('home.pendingHotDurabilityPending');
    expect(view.actions).toEqual([]);
  });
  it('offers only persistence recovery when an original receipt is available', () => {
    const input = barInput({ pendingPhase: 'durabilityPending', persistenceRetryAvailable: true });
    expect(composeBarView(input).actions).toEqual([{ id: 'retryPersistence', disabled: false }]);
    expect(composeBarView({ ...input, coreRunning: false }).actions).toEqual([]);
  });
  it.each(['clean', 'staged'] as const)('preserves persistence-only retry after failure with %s drafts', (stagedPhase) => {
    const view = composeBarView(barInput({ stagedPhase, pendingPhase: 'applyFailed', persistenceOnly: true,
      persistenceRetryAvailable: true }));
    expect(view.actions).toEqual([{ id: 'retryPersistence', disabled: false }]);
    expect(view.err).toBe(true);
  });
  it('requires a separate exit action after confirmed owner supersession', () => {
    const view = composeBarView(barInput({ stagedPhase: 'staged', pendingPhase: 'applyFailed', persistenceOnly: true,
      persistenceRetryAvailable: true, persistenceRecoveryEnded: true }));
    expect(view.actions).toEqual([{ id: 'dismissApply', disabled: false }]);
    expect(view.err).toBe(true);
  });
  it.each(['conflict', 'rejected', 'unconfirmed'] as const)('%s is never success', (status) => {
    expect(applyOutcome(status).phase).toBe('failed');
    expect(applyOutcome(status).toast?.kind).toBe('error');
  });
  it('restartRequired does not start or claim a restart', () => {
    expect(applyOutcome('restartRequired')).toEqual({ phase: 'idle', toast: null });
  });
});

describe('durable desired owner conflicts', () => {
  it('explains newer saved settings only for the trusted reason and path', () => {
    expect(applyOutcome('conflict', [{ code: 'OWNER_STATE_SUPERSEDED', path: 'desired' }]))
      .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'home.pendingHotOwnerSuperseded' } });
    for (const reasons of [undefined, [{ code: 'OWNER_STATE_SUPERSEDED', path: 'other' }], [{ code: 'arbitrary kernel message', path: 'desired' }]]) {
      expect(applyOutcome('conflict', reasons).toast?.key).toBe('home.pendingHotConflict');
    }
  });
});


it('localizes an unconfirmed LAN gateway prerequisite only at the exact gateway path', () => {
  const code = 'LAN_GATEWAY_FORWARDING_UNCONFIRMED';
  expect(applyOutcome('rejected', [{ code, path: 'inbounds.tun.gateway.forwarding' }]))
    .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'errors.lanGatewayForwardingUnconfirmed' } });
  expect(applyOutcome('rejected', [{ code, path: 'unrelated' }]))
    .toEqual({ phase: 'failed', toast: { kind: 'error', key: 'home.pendingHotRejected' } });
});


it('distinguishes interrupted TUN sessions from unconfirmed restoration', () => {
  const reset = { code: 'TUN_SESSIONS_RESET', path: 'inbounds' };
  const restore = { code: 'TUN_RESTORATION_INCOMPLETE', path: 'inbounds' };
  expect(applyOutcome('rejected', [reset]).toast?.key).toBe('home.pendingTunReset');
  expect(applyOutcome('unconfirmed', [restore]).toast?.key).toBe('home.pendingTunRestore');
  expect(applyOutcome('unconfirmed', [reset, restore]).toast?.key).toBe('home.pendingTunRestoreAndReset');
  expect(applyOutcome('rejected', [{ ...reset, path: 'other' }]).toast?.key).toBe('home.pendingHotRejected');
});

it('Vision rejection explains the exact trusted compatibility reason', () => {
  expect(runtimeApplyRejectedKey([{code: 'VISION_TRANSPORT_UNSUPPORTED', path: 'outbounds.vision.transport'}])).toBe('nodes.invalidVisionTransport');
  expect(runtimeApplyRejectedKey([{code: 'VISION_TRANSPORT_UNSUPPORTED', path: 'private.raw'}])).toBe('home.pendingHotRejected');
});


describe('independent host acceptance and Core durability', () => {
  const effect = { preview: { kind: 'systemProxy' as const, scopeDigest: 'scope', beforeDigest: 'before', targetDigest: 'target' },
    outcome: 'applied' as const, receiptId: 'physical-receipt', cleanupPending: false, retryable: false, reasonCode: null };
  const host: HostApplyState = { executionId: 'host-new', runtimeGeneration: 7, selectionIntentGeneration: 9,
    phase: 'pending', coreState: 'committed' };
  const core = { transactionId: 'original-core', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  const state = (): ApplyState => ({ phase: 'durabilityPending', reason: null, transactionId: core.transactionId,
    configurationDurable: false, coreRecovery: core, persistenceOnly: true, reconciling: true,
    host: { ...host }, hostReconciling: true });
  const receipt = { ok: true, status: 'hotApplied' as const, hostExecutionId: host.executionId,
    runtimeGeneration: 7, selectionIntentGeneration: 9, hostEffects: [effect] };

  it.each(['hostEffectsPending', 'hostEffectsFailed'] as const)('%s never produces an applied toast', status => {
    expect(applyOutcome(status)).toEqual({ phase: 'idle', toast: null });
  });

  it('keeps HostOnly debt visible with no configuration diff and no Core transaction', () => {
    const pending = applyReceiptState({ phase: 'idle', reason: null }, { ...receipt, status: 'hostEffectsPending',
      hostEffects: undefined, coreState: 'unchanged', configurationDurable: true }, true);
    expect(pending.transactionId).toBeUndefined();
    expect(pending.coreRecovery).toBeUndefined();
    expect(pending.host).toMatchObject({ phase: 'pending', executionId: 'host-new' });
    const view = composeBarView(barInput({ host: pending.host, pendingCount: 0 }));
    expect(view.visible).toBe(true);
    expect(view.titleKey).toBe('home.pendingHostEffectsPending');
    expect(view.actions).toEqual([]);
  });

  it('keeps a committed Core and failed host debt separate, offering a fresh review rather than Apply', () => {
    const failed = applyReceiptState(state(), { ...receipt, status: 'hostEffectsFailed',
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }], coreState: 'committed' });
    const view = composeBarView(barInput({ host: failed.host, persistenceRetryAvailable: true }));
    expect(view.visible).toBe(true);
    expect(view.err).toBe(true);
    expect(view.titleKey).toBe('home.pendingHostCoreCommittedFailed');
    expect(view.detailKey).toBe('home.pendingHostAndDurabilityPending');
    expect(view.actions.map(action => action.id)).toEqual(['retryPersistence', 'retryHost']);
    expect(failed.coreRecovery).toEqual(core);
    expect(failed.configurationDurable).toBe(false);
  });

  it.each(['unknown', 'recoveryPending'] as const)('offers status-only inspection while %s cleanup is unresolved', outcome => {
    const failed: HostApplyState = { ...host, phase: 'failed',
      effects: [{ ...effect, outcome, cleanupPending: true, retryable: true }] };
    expect(hostRetryAvailable(failed)).toBe(false);
    expect(ids({ host: failed })).toEqual(['checkHost']);
  });

  it('settles host acceptance without consuming the original Core persistence recovery', () => {
    const accepted = applyReceiptState(state(), receipt);
    expect(accepted.host?.phase).toBe('settled');
    expect(accepted.hostReconciling).toBe(false);
    expect(accepted.coreRecovery).toEqual(core);
    expect(accepted.phase).toBe('durabilityPending');
    expect(accepted.configurationDurable).toBe(false);
  });

  it('settles original Core persistence without clearing failed host effects', () => {
    const current = { ...state(), host: { ...host, phase: 'failed' as const } };
    const persisted = applyReceiptState(current, { status: 'hotApplied', transactionId: core.transactionId,
      runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: true });
    expect(persisted.coreRecovery).toBeUndefined();
    expect(persisted.configurationDurable).toBe(true);
    expect(persisted.host).toEqual(current.host);
    expect(composeBarView(barInput({ host: persisted.host })).visible).toBe(true);
  });

  it('does not treat a HostOnly durable flag as persistence evidence for another Core transaction', () => {
    const next = applyReceiptState(state(), { ...receipt, configurationDurable: true });
    expect(next.coreRecovery).toEqual(core);
    expect(next.configurationDurable).toBe(false);
    expect(next.phase).toBe('durabilityPending');
    expect(next.host?.phase).toBe('settled');
  });

  it.each([
    { hostExecutionId: 'host-old', runtimeGeneration: 7, selectionIntentGeneration: 9 },
    { hostExecutionId: 'host-new', runtimeGeneration: 6, selectionIntentGeneration: 9 },
    { hostExecutionId: 'host-new', runtimeGeneration: 7, selectionIntentGeneration: 8 },
  ])('a late mismatched host owner cannot clear the newer debt: %j', owner => {
    const current = state();
    const next = applyReceiptState(current, { ...receipt, ...owner, configurationDurable: true });
    expect(next.host).toEqual(current.host);
    expect(next.hostReconciling).toBe(true);
    expect(next.coreRecovery).toEqual(core);
    expect(next.configurationDurable).toBe(false);
  });

  it('accepts a new execution only on the explicit dispatch path and does not regress settled receipts', () => {
    const current = { ...state(), host: { ...host, phase: 'failed' as const } };
    const newer = applyReceiptState(current, { ...receipt, hostExecutionId: 'host-next', selectionIntentGeneration: 10 }, true);
    expect(newer.host).toMatchObject({ executionId: 'host-next', selectionIntentGeneration: 10, phase: 'settled' });
    const delayed = applyReceiptState(newer, { ...receipt, hostExecutionId: 'host-next',
      selectionIntentGeneration: 10, status: 'hostEffectsPending', hostEffects: undefined });
    expect(delayed.host).toEqual(newer.host);
  });

  it('requires nonempty cleanup-confirmed physical results for host acceptance', () => {
    expect(hostEffectsAccepted([effect])).toBe(true);
    expect(hostEffectsAccepted([{ ...effect, outcome: 'unchanged' }])).toBe(true);
    expect(hostEffectsAccepted([])).toBe(false);
    expect(hostEffectsAccepted(undefined)).toBe(false);
    expect(hostEffectsAccepted([{ ...effect, cleanupPending: true }])).toBe(false);
    expect(hostEffectsAccepted([{ ...effect, cleanupPending: undefined } as unknown as typeof effect])).toBe(false);
    expect(hostEffectsAccepted([{ ...effect, outcome: 'unknown' }])).toBe(false);
    expect(hostEffectsAccepted([effect, { ...effect, outcome: 'failedUnchanged' }])).toBe(false);
  });

  it('does not regress durable Core state when a later host status repeats the older pending durability', () => {
    const current: ApplyState = { phase: 'idle', reason: null, transactionId: core.transactionId, configurationDurable: true, host };
    const next = applyReceiptState(current, { ...receipt, transactionId: core.transactionId,
      status: 'hostEffectsPending', configurationDurable: false, hostEffects: undefined });
    expect(next.configurationDurable).toBe(true);
    expect(next.coreRecovery).toBeUndefined();
    expect(next.phase).toBe('idle');
    expect(next.host?.phase).toBe('pending');
  });

  it('keeps draft saving separate and routes a changed candidate through normal explicit Apply', () => {
    const failed: HostApplyState = { ...host, phase: 'failed',
      effects: [{ ...effect, outcome: 'failedRestored', retryable: true }] };
    expect(ids({ host: failed, stagedPhase: 'staged', stagedCount: 1 })).toEqual(['reset', 'save', 'apply']);
    expect(ids({ host: failed, stagedPhase: 'staged', stagedCount: 1 })).not.toContain('retryHost');
    expect(ids({ host: failed, pendingPhase: 'pending', pendingCount: 1 })).toEqual(['apply']);
    expect(ids({ host: failed, pendingPhase: 'pending', pendingCount: 0 })).toEqual(['retryHost']);
    expect(ids({ host: failed, coreRunning: false })).not.toContain('retryHost');
    expect(disabledIds({ host: failed, persistenceRetryAvailable: true, persistenceRetrying: true })).toContain('retryPersistence');
  });
});


describe('host evidence does not borrow activity from another generation', () => {
  it.each([undefined, 6, 8])('a committed old receipt does not label generation %s as active', coreGeneration => {
    const view = composeBarView(barInput({ coreGeneration, host: { executionId: 'old', runtimeGeneration: 7,
      selectionIntentGeneration: 9, phase: 'failed', coreState: 'committed' } }));
    expect(view.visible).toBe(true);
    expect(view.titleKey).toBe('home.pendingHostEffectsFailed');
  });
  it('retains a host execution observer for an ambiguous HostOnly receipt', () => {
    const next = applyReceiptState({ phase: 'failed', reason: null }, { status: 'unconfirmed',
      hostExecutionId: 'host-only', runtimeGeneration: 7, selectionIntentGeneration: 9 }, true);
    expect(next.host).toMatchObject({ executionId: 'host-only', phase: 'pending' });
    expect(next.hostReconciling).toBe(true);
    expect(next.coreRecovery).toBeUndefined();
  });
  it('a first host id with no physical acceptance results remains explicit debt even with hotApplied', () => {
    const next = applyReceiptState({ phase: 'idle', reason: null }, { status: 'hotApplied',
      hostExecutionId: 'host-only', runtimeGeneration: 7, selectionIntentGeneration: 9,
      coreState: 'unchanged', configurationDurable: true, hostEffects: [] }, true);
    expect(next.host).toMatchObject({ executionId: 'host-only', phase: 'failed' });
    expect(hostRetryAvailable(next.host)).toBe(false);
    expect(composeBarView(barInput({ host: next.host })).visible).toBe(true);
  });
});


describe('host retry cannot hide the older Core recovery leg', () => {
  const core = { transactionId: 'original-core', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  const effect = { preview: { kind: 'dns' as const, scopeDigest: 'scope', beforeDigest: 'before', targetDigest: 'target' },
    outcome: 'applied' as const, receiptId: 'physical-receipt', cleanupPending: false, retryable: false, reasonCode: null };
  it.each([true, false])('foreign-intent HostOnly-shaped metadata with durable=%s cannot consume original Core recovery', configurationDurable => {
    const current: ApplyState = { phase: 'idle', reason: null, transactionId: core.transactionId,
      coreRecovery: core, configurationDurable: false, persistenceOnly: true, reconciling: true };
    const next = applyReceiptState(current, { status: 'hotApplied', hostExecutionId: 'host-next',
      runtimeGeneration: 7, selectionIntentGeneration: 10, coreState: 'unchanged',
      configurationDurable, hostEffects: [effect] }, true);
    expect(next.host?.phase).toBe('settled');
    expect(next.coreRecovery).toEqual(core);
    expect(next.configurationDurable).toBe(false);
    expect(next.phase).toBe('durabilityPending');
    expect(ids({ host: next.host, pendingPhase: 'durabilityPending', persistenceRetryAvailable: true })).toEqual(['retryPersistence']);
  });
  it('allows exiting only a confirmed obsolete Core recovery while retaining the independent host debt', () => {
    const host: HostApplyState = { executionId: 'host-current', runtimeGeneration: 7,
      selectionIntentGeneration: 10, phase: 'pending', coreState: 'committed' };
    expect(ids({ host, persistenceRetryAvailable: true, persistenceRecoveryEnded: true })).toEqual(['dismissApply']);
    expect(composeBarView(barInput({ host, persistenceRetryAvailable: true, persistenceRecoveryEnded: true })).detailKey)
      .not.toBe('home.pendingHostAndDurabilityPending');
  });
});


describe('dismissing only the intended recovery account', () => {
  it('retains host debt when the original Core owner was superseded', () => {
    const host: HostApplyState = { executionId: 'host-current', runtimeGeneration: 7,
      selectionIntentGeneration: 10, phase: 'failed' };
    const next = dismissApplyState({ phase: 'failed', reason: 'obsolete Core target', host,
      transactionId: 'old', coreRecovery: { transactionId: 'old', runtimeGeneration: 7, selectionIntentGeneration: 9 },
      persistenceOnly: true, persistenceRecoveryEnded: true, reconciling: false });
    expect(next.host).toEqual(host);
    expect(next.coreRecovery).toBeUndefined();
    expect(next.transactionId).toBeUndefined();
    expect(next.persistenceOnly).toBe(false);
    expect(next.phase).toBe('idle');
    expect(composeBarView(barInput({ host: next.host })).visible).toBe(true);
  });
});


describe('HostOnly persistenceTransactionId names the original recovery account', () => {
  it('does not invent a HostOnly transaction or use the host intent as the original Core intent', () => {
    const next = applyReceiptState({ phase: 'idle', reason: null }, { status: 'hostEffectsFailed',
      persistenceTransactionId: 'original-core', hostExecutionId: 'host-only', runtimeGeneration: 7,
      selectionIntentGeneration: 9, configurationDurable: false, coreState: 'unchanged' }, true);
    expect(next.transactionId).toBeUndefined();
    expect(next.coreRecovery).toEqual({ transactionId: 'original-core', runtimeGeneration: 7 });
    expect(next.phase).toBe('durabilityPending');
    expect(next.configurationDurable).toBe(false);
    expect(disabledIds({ host: next.host, persistenceRetryAvailable: true, persistenceOwnerPending: true }))
      .toContain('retryPersistence');
  });

  it('preserves an already-known original owner instead of rebasing it from host metadata', () => {
    const original = { transactionId: 'original-core', runtimeGeneration: 7, selectionIntentGeneration: 4 };
    const next = applyReceiptState({ phase: 'durabilityPending', reason: null, coreRecovery: original,
      configurationDurable: false }, { status: 'hostEffectsPending', persistenceTransactionId: 'original-core',
      hostExecutionId: 'host-only', runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: false }, true);
    // Conservative parsing of a cross-intent projection is not backend permission for that operation.
    expect(next.coreRecovery).toEqual(original);
    expect(next.transactionId).toBeUndefined();
  });

  it('can update a specifically named original durability account without clearing host failure', () => {
    const original = { transactionId: 'original-core', runtimeGeneration: 7, selectionIntentGeneration: 9 };
    const host: HostApplyState = { executionId: 'host-only', runtimeGeneration: 7,
      selectionIntentGeneration: 9, phase: 'failed' };
    const next = applyReceiptState({ phase: 'durabilityPending', reason: null,
      coreRecovery: original, configurationDurable: false, host }, { status: 'hostEffectsFailed',
      persistenceTransactionId: 'original-core', hostExecutionId: 'host-only',
      runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: true });
    expect(next.coreRecovery).toBeUndefined();
    expect(next.configurationDurable).toBe(true);
    expect(next.host?.phase).toBe('failed');
    expect(composeBarView(barInput({ host: next.host })).visible).toBe(true);
  });
});


describe('a real new Core correction differs from HostOnly durability', () => {
  const original = { transactionId: 'old-core', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  it('uses an explicitly committed new Core transaction to replace obsolete recovery after a fresh Plan', () => {
    const next = applyReceiptState({ phase: 'durabilityPending', reason: null, transactionId: 'old-core',
      coreRecovery: original, configurationDurable: false }, { status: 'hostEffectsPending',
      transactionId: 'real-noop-correction', hostExecutionId: 'host-after-correction',
      runtimeGeneration: 7, selectionIntentGeneration: 10, coreState: 'committed', configurationDurable: true }, true);
    expect(next.transactionId).toBe('real-noop-correction');
    expect(next.coreRecovery).toBeUndefined();
    expect(next.configurationDurable).toBe(true);
    expect(next.host?.phase).toBe('pending');
    expect(composeBarView(barInput({ host: next.host })).visible).toBe(true);
  });
  it('does not replace original recovery using a HostOnly unchanged Core scope or an unrelated observer', () => {
    const current: ApplyState = { phase: 'durabilityPending', reason: null, coreRecovery: original, configurationDurable: false };
    const result = { status: 'hostEffectsPending' as const, transactionId: 'unrelated', hostExecutionId: 'host',
      runtimeGeneration: 7, selectionIntentGeneration: 10, coreState: 'unchanged' as const, configurationDurable: true };
    expect(applyReceiptState(current, result, true).coreRecovery).toEqual(original);
    expect(applyReceiptState(current, { ...result, coreState: 'committed' }, false).coreRecovery).toEqual(original);
  });
});


// Core has already committed K; D, host acceptance and old native ingress disposal remain separate facts.
describe('original native listener retirement account', () => {
  const native = { transactionId: 'native-A', runtimeGeneration: 7, selectionIntentGeneration: 9,
    retirementState: 'UNKNOWN' as const, reason: { code: 'LISTENER_RETIREMENT_FAILED' as const, path: 'inbounds' as const } };
  const state = (): ApplyState => ({ phase: 'idle', reason: null });
  const result = { status: 'nativeCleanupUnknown' as const, transactionId: 'native-A', runtimeGeneration: 7,
    selectionIntentGeneration: 9, coreState: 'committed' as const, configurationDurable: true,
    retirementState: 'UNKNOWN', nativeRetirements: [native] };
  const effect = { preview: { kind: 'dns' as const, scopeDigest: 'dns', beforeDigest: 'before', targetDigest: 'target' },
    outcome: 'applied' as const, receiptId: 'accepted-host', cleanupPending: false, retryable: false, reasonCode: null };

  it('keeps exact UNKNOWN visible at K/D success and empty node scope, without an applied toast or another Apply', () => {
    const next = applyReceiptState(state(), result, true);
    expect(next.configurationDurable).toBe(true);
    expect(next.coreRecovery).toBeUndefined();
    expect(next.nativeRetirements).toEqual([native]);
    expect(applyOutcome(result.status)).toEqual({ phase: 'idle', toast: null });
    const view = composeBarView(barInput({ nativeRetirements: next.nativeRetirements,
      coreCommitted: true, configurationDurable: true }));
    expect(view).toMatchObject({ visible: true, err: true, titleKey: 'home.pendingNativeCleanupUnknown',
      detailKey: 'home.pendingNativeCleanupDetail', accountDetailKeys: ['home.pendingNativeSavedActive'] });
    expect(view.actions).toEqual([{ id: 'checkNative', disabled: false }]);
    expect(view.actions.map(action => action.id)).not.toContain('dismissApply');
    expect(ids({ nativeRetirements: [native], configurationPending: true })).toEqual(['apply', 'checkNative']);
    expect(ids({ nativeRetirements: [native], stagedPhase: 'staged', stagedCount: 1 })).toEqual(['reset', 'save', 'apply', 'checkNative']);
    const failed = { stagedPhase: 'saveFailed', stagedCount: 1, pendingPhase: 'durabilityPending',
      persistenceRetryAvailable: true } as const;
    expect(ids({ ...failed, nativeRetirements: [native] })).toEqual(['retryPersistence', 'checkNative']);
    expect(ids({ ...failed, persistenceRetryAvailable: false })).toEqual(['reset', 'retrySave']);
  });

  it('a native-unknown classification without its complete original proof fails closed', () => {
    expect(applyReceiptState(state(), { ...result, nativeRetirements: undefined }, true).phase).toBe('failed');
  });

  it('does not call accepted-carrier PENDING a listener close failure', () => {
    const pending = applyReceiptState(state(), { ...result, status: 'hotApplied', retirementState: 'PENDING',
      nativeRetirements: undefined }, true);
    expect(pending.nativeRetirements).toBeUndefined();
    expect(applyOutcome('hotApplied')).toEqual({ phase: 'idle', toast: null });
    expect(composeBarView(barInput({ nativeRetirements: pending.nativeRetirements })).visible).toBe(false);
  });

  it.each([
    { retirementState: 'PENDING' }, { retirementState: 'DRAINED' },
    { reason: { code: 'LISTENER_RETIREMENT_FAILED', path: 'private.path' } },
    { reason: { code: 'untrusted message', path: 'inbounds' } }, { reason: undefined },
    { transactionId: '' }, { runtimeGeneration: 0 }, { runtimeGeneration: 1.5 },
    { selectionIntentGeneration: -1 }, { selectionIntentGeneration: Number.MAX_SAFE_INTEGER + 1 },
  ])('requires the complete fixed attributed native proof: %j', change => {
    expect(nativeRetirementDebts([{ ...native, ...change }] as unknown as typeof result.nativeRetirements)).toEqual([]);
  });

  it('preserves native A through accepted HostOnly B and a later committed NoOp correction', () => {
    const current = applyReceiptState(state(), result, true);
    const host = applyReceiptState(current, { status: 'nativeCleanupUnknown', hostExecutionId: 'host-B',
      runtimeGeneration: 7, selectionIntentGeneration: 10, coreState: 'unchanged', configurationDurable: true,
      hostEffects: [effect], nativeRetirements: [native] }, true);
    expect(host.host).toMatchObject({ executionId: 'host-B', selectionIntentGeneration: 10, phase: 'settled' });
    expect(host.nativeRetirements).toEqual([native]);
    const view = composeBarView(barInput({ host: host.host, nativeRetirements: host.nativeRetirements }));
    expect(view.visible).toBe(true);
    expect(view.accountDetailKeys).toContain('home.pendingNativeHostSettled');
    const corrected = applyReceiptState(host, { status: 'hotApplied', transactionId: 'noop-C', runtimeGeneration: 7,
      selectionIntentGeneration: 11, coreState: 'committed', configurationDurable: true, nativeRetirements: [] }, true);
    expect(corrected.transactionId).toBe('noop-C');
    expect(corrected.nativeRetirements).toEqual([native]);
    expect(dismissApplyState(corrected).nativeRetirements).toEqual([native]);
  });

  it('retains native A when original persistence finishes or obsolete desired recovery exits', () => {
    const current = applyReceiptState(state(), { ...result, configurationDurable: false }, true);
    expect(current.coreRecovery?.transactionId).toBe('native-A');
    const durable = applyReceiptState(current, { ...result, nativeRetirements: undefined });
    expect(durable.coreRecovery).toBeUndefined();
    expect(durable.nativeRetirements).toEqual([native]);
    const exited = dismissApplyState({ ...current, phase: 'failed', persistenceRecoveryEnded: true });
    expect(exited.nativeRetirements).toEqual([native]);
    const view = composeBarView(barInput({ nativeRetirements: current.nativeRetirements,
      configurationDurable: false, persistenceRetryAvailable: true }));
    expect(view.accountDetailKeys).toContain('home.pendingNativeSaveUnconfirmed');
    expect(view.accountDetailKeys).not.toContain('home.pendingNativeSavedActive');
    expect(view.actions.map(action => action.id)).toEqual(['retryPersistence', 'checkNative']);
  });

  it('merges different original owners and ignores absent/empty or pseudo-DRAINED evidence', () => {
    const another = { ...native, transactionId: 'native-B', selectionIntentGeneration: 10 };
    const current = mergeNativeRetirements(state(), [native, another]);
    expect(mergeNativeRetirements(current, [native]).nativeRetirements).toEqual([native, another]);
    for (const nativeRetirements of [undefined, [], [{ ...native, retirementState: 'DRAINED' }]]) {
      const next = applyReceiptState(current, { ...result, retirementState: 'DRAINED',
        nativeRetirements: nativeRetirements as typeof result.nativeRetirements });
      expect(next.nativeRetirements).toEqual([native, another]);
    }
    const raced = preserveNativeRetirements(current, { ...state(), nativeRetirements: [{ ...another, transactionId: 'native-C' }] });
    expect(raced.nativeRetirements?.map(debt => debt.transactionId)).toEqual(['native-A', 'native-B', 'native-C']);
  });

  it('requires real terminal lifecycle completion and a matching fresh status, never just a larger generation', () => {
    const current = mergeNativeRetirements(state(), [native]);
    const event = { kind: 'stop' as const, terminal: true, phase: 'stopped' as const, mainGeneration: 8 };
    for (const frame of [
      { ...event, terminal: false }, { ...event, kind: 'restart' as const },
      { ...event, phase: 'failed' as const }, { ...event, kind: 'unknown' as const },
      { ...event, mainGeneration: Number.NaN },
    ]) expect(nativeRetirementsAfterLifecycle(current, frame, { running: false, mainGeneration: 8 })).toBe(current);
    expect(nativeRetirementsAfterLifecycle(current, event, undefined)).toBe(current);
    expect(nativeRetirementsAfterLifecycle(current, event, { running: true, mainGeneration: 8 })).toBe(current);
    expect(nativeRetirementsAfterLifecycle(current, event, { running: false, mainGeneration: 9 })).toBe(current);
    const failedRestart = { kind: 'restart' as const, terminal: true, phase: 'failed' as const, mainGeneration: 9 };
    expect(nativeRetirementsAfterLifecycle(current, failedRestart, { running: true, mainGeneration: 9 })).toBe(current);
    const stopped = nativeRetirementsAfterLifecycle(current, event, { running: false, mainGeneration: 8 });
    expect(stopped.nativeRetirements).toEqual([]);
    expect(stopped.nativeEndedBeforeGeneration).toBe(8);
    expect(mergeNativeRetirements(stopped, [native]).nativeRetirements).toEqual([]);
  });

  it('keeps successor B debt when a late original stop A arrives, and clears only a completed replacement', () => {
    const successor = { ...native, transactionId: 'native-B', runtimeGeneration: 9, selectionIntentGeneration: 10 };
    const current = mergeNativeRetirements(state(), [native, successor]);
    const late = { kind: 'stop' as const, terminal: true, phase: 'stopped' as const, mainGeneration: 8 };
    expect(nativeRetirementsAfterLifecycle(current, late, { running: true, mainGeneration: 9 })).toBe(current);
    const priorEnded = nativeRetirementsAfterLifecycle(current, late, { running: false, mainGeneration: 8 });
    expect(priorEnded.nativeRetirements).toEqual([successor]);
    const ready = { kind: 'start' as const, terminal: true, phase: 'ready' as const, mainGeneration: 10 };
    expect(nativeRetirementsAfterLifecycle(current, ready, { running: true, mainGeneration: 10 }).nativeRetirements).toEqual([]);
  });
});
