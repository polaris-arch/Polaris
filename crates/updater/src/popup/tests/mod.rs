use super::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[test]
fn present_slot_only_reopens_after_exact_destruction_and_commits_after_open() {
    fn session(presence: PopupWindowPresence, fail_send: bool) -> PopupSession<PresenceProbe> {
        let mut session = PopupSession::new(PresenceProbe {
            presence,
            sends: AtomicUsize::new(0),
            fail_send,
        });
        let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
        session
    }

    let request = || UpdatePopupState::remind("v3", "v1");
    for (presence, fail_send, expected_version) in [
        (PopupWindowPresence::Attached, false, "v3"),
        (PopupWindowPresence::Attached, true, "v3"),
        (PopupWindowPresence::Unknown, false, "v2"),
    ] {
        let mut slot = Some(session(presence, fail_send));
        let generation = slot.as_ref().unwrap().generation();
        let result = PopupSession::present_in_slot(&mut slot, request(), |_| {
            panic!("opened without destruction")
        });
        assert_eq!(
            result.is_ok(),
            presence == PopupWindowPresence::Attached && !fail_send
        );
        let kept = slot.as_ref().unwrap();
        assert_eq!(kept.generation(), generation);
        assert_eq!(
            kept.last_state().unwrap().version.as_deref(),
            Some(expected_version)
        );
    }

    let mut slot = Some(session(PopupWindowPresence::Destroyed, false));
    let previous = slot.as_ref().unwrap().generation();
    assert_eq!(
        PopupSession::present_in_slot(&mut slot, request(), |_| Err("show refused".to_owned())),
        Err("show refused".to_owned())
    );
    assert!(slot.is_none());
    PopupSession::present_in_slot(&mut slot, request(), |state| {
        let mut candidate = session(PopupWindowPresence::Attached, false);
        let _ = candidate.seed(state);
        Ok(candidate)
    })
    .unwrap();
    let current = slot.as_ref().unwrap();
    assert_ne!(current.generation(), previous);
    assert_eq!(current.last_state().unwrap().version.as_deref(), Some("v3"));
}

/// 记录推送过的状态与对应的操作凭据。
#[derive(Debug, Default)]
struct RecordingTransport {
    sent: RefCell<Vec<UpdatePopupState>>,
    receipts: RefCell<Vec<action::PopupActionReceipt>>,
    fail: bool,
}

impl RecordingTransport {
    fn failing() -> Self {
        Self {
            fail: true,
            ..Self::default()
        }
    }
}

impl PopupTransport for RecordingTransport {
    fn send_state(&self, publication: PopupPublication<'_>) -> Result<(), String> {
        if self.fail {
            return Err("mock: window destroyed".into());
        }
        self.sent.borrow_mut().push(publication.state.clone());
        self.receipts
            .borrow_mut()
            .push(publication.view().action_receipt());
        Ok(())
    }
}

struct PresenceProbe {
    presence: PopupWindowPresence,
    sends: AtomicUsize,
    fail_send: bool,
}

impl PopupTransport for PresenceProbe {
    fn window_presence(&self) -> PopupWindowPresence {
        self.presence
    }

    fn send_state(&self, _: PopupPublication<'_>) -> Result<(), String> {
        self.sends.fetch_add(1, Ordering::Relaxed);
        if self.fail_send {
            return Err("publication failed".to_owned());
        }
        Ok(())
    }
}

#[test]
fn owner_show_reuses_the_type_erased_attached_transport_without_a_new_generation() {
    let transport = Arc::new(PresenceProbe {
        presence: PopupWindowPresence::Attached,
        sends: 0.into(),
        fail_send: false,
    });
    let mut session = RuntimePopupSession::new(transport.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let generation = session.generation();

    let replacement = session
        .reuse_attached_window(UpdatePopupState::remind("v3", "v1"))
        .unwrap();

    assert!(replacement.is_none());
    assert_eq!(session.generation(), generation);
    assert_eq!(session.last_state().unwrap().version.as_deref(), Some("v3"));
    assert_eq!(transport.sends.load(Ordering::Relaxed), 1);
}

#[test]
fn owner_show_returns_replacement_only_after_exact_destruction() {
    let transport = Arc::new(PresenceProbe {
        presence: PopupWindowPresence::Destroyed,
        sends: 0.into(),
        fail_send: false,
    });
    let mut session = RuntimePopupSession::new(transport.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));

    let replacement = session
        .reuse_attached_window(UpdatePopupState::remind("v3", "v1"))
        .unwrap()
        .unwrap();

    assert_eq!(replacement.version.as_deref(), Some("v3"));
    assert_eq!(session.last_state().unwrap().version.as_deref(), Some("v2"));
    assert_eq!(transport.sends.load(Ordering::Relaxed), 0);
}

#[test]
fn owner_show_cannot_replace_a_transport_without_lifecycle_evidence() {
    let mut session = PopupSession::new(RecordingTransport::default());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));

    assert!(session
        .reuse_attached_window(UpdatePopupState::remind("v3", "v1"))
        .is_err());
    assert_eq!(session.last_state().unwrap().version.as_deref(), Some("v2"));
    assert!(session.transport().sent.borrow().is_empty());
}

#[test]
fn owner_show_does_not_convert_publication_failure_to_replacement_permission() {
    let mut session = PopupSession::new(PresenceProbe {
        presence: PopupWindowPresence::Attached,
        sends: 0.into(),
        fail_send: true,
    });
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let generation = session.generation();

    assert!(matches!(
        session.reuse_attached_window(UpdatePopupState::remind("v3", "v1")),
        Err(ref error) if error == "publication failed"
    ));
    assert_eq!(session.generation(), generation);
    assert_eq!(session.last_state().unwrap().version.as_deref(), Some("v3"));
}

#[derive(Default)]
struct CloseRecordingTransport {
    attempts: AtomicUsize,
    rejected: AtomicBool,
}

impl PopupTransport for CloseRecordingTransport {
    fn send_state(&self, _state: PopupPublication<'_>) -> Result<(), String> {
        Ok(())
    }

    fn enqueue_close(&self) -> Result<(), String> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        if self.rejected.load(Ordering::Relaxed) {
            Err("closed event loop".to_owned())
        } else {
            Ok(())
        }
    }
}

// ── #300/#301 不变式 ──

#[test]
fn seed_publishes_the_initial_frame_from_owned_state() {
    let mut s = PopupSession::new(RecordingTransport::default());
    assert!(!s.is_seeded());
    let initial = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));
    assert_eq!(
        initial.view().body,
        projection::PopupBody::Remind {
            version: Some("4.2.4"),
            current_version: Some("v4.2.3"),
        }
    );
    assert!(s.is_seeded());
    assert_eq!(s.last_state().unwrap().phase, PopupPhase::Remind);
}

#[test]
fn initial_publication_carries_remind_geometry() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let initial = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));
    assert_eq!(initial.view().width, POPUP_WIDTH);
    assert_eq!(initial.view().height, 184);
}

#[test]
fn replay_after_seed_always_has_payload() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));

    assert!(s.replay().unwrap(), "seed 之后可重放当前帧");
    let sent = s.transport().sent.borrow();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].phase, PopupPhase::Remind);
}

#[test]
fn replay_without_seed_has_no_publication() {
    // 哨兵：未 open 就重放 → false（本移植下不可达；若为 true 说明 last_state 被别处写脏）。
    let s: PopupSession<RecordingTransport> = PopupSession::new(RecordingTransport::default());
    assert!(!s.replay().unwrap());
    assert!(s.transport().sent.borrow().is_empty());
}

#[test]
fn send_state_writes_last_state_even_when_push_fails() {
    // 上游把 `lastPopupState = state` 放在 destroyed 检查之前（UpdateService.ts:637），
    // 正是为了「推送失败也不让重放失去依据」。此处钉住该时序。
    let mut s = PopupSession::new(RecordingTransport::failing());
    let _ = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));

    let r = s.send_state(UpdatePopupState::progress(42, None, None));
    assert!(r.is_err(), "mock transport 应报失败");
    // 关键：推送失败，但 last_state 已推进到 progress。
    assert_eq!(s.last_state().unwrap().phase, PopupPhase::Progress);
    assert_eq!(s.last_state().unwrap().percentage, Some(42));
}

// ── 代次（🟡#4/F1）：进程级发号，跨会话不复用 ──

/// 🟡#4/F1：代次语义——`seed` 从**进程级**计数领新号；`reuse` / `send_state`（同窗流转）不换号；
/// **跨会话**（旧会话被丢弃、新会话从 `new` 重开）必须领到更大的号。
///
/// 生存域是这条守卫的命门（复审 F1 的教训）：若代次是每会话对象自增，宿主「关旧窗 →
/// 3s 内开新窗」恰好撞回同一编号（1==1），陈旧定时器照样关掉新窗——判据在单会话内全绿、
/// 在标称主场景失效。故第 4 条（跨会话）是本测试的真牙。
///
/// **变异探针**：把 `seed` 的领号改回 `self.generation += 1` ⇒ 第 4 条红；挪进 `reuse` ⇒
/// 第 3 条红；删掉 ⇒ 第 2 条红。
#[test]
fn generation_is_process_scoped_and_advances_only_on_new_windows() {
    let mut s = PopupSession::new(RecordingTransport::default());
    assert_eq!(s.generation(), 0, "未建窗的会话代次是 0（未领号）");
    let _ = s.seed(UpdatePopupState::remind("v1.2.0", "v1.1.0"));
    let first = s.generation();
    assert!(first > 0, "建窗后必须已从进程计数领到号");
    s.reuse(UpdatePopupState::progress(30, None, None)).unwrap();
    s.send_state(UpdatePopupState::no_update(Some("v1.2.0".to_string())))
        .unwrap();
    assert_eq!(
        s.generation(),
        first,
        "同一扇窗的状态流转（reuse/send_state）不得换号 —— 换了会作废本窗的合法定时器"
    );
    // 跨会话（= 复审 F1 的主场景）：模拟宿主「关窗清槽（丢弃整个 session）→ 另一条腿
    // 新建弹窗（new 一个新 session 再 open）」。新窗必须领到**更大**的号——否则两扇窗
    // 同号，旧窗的定时器 fire 时对上号，把新窗关掉。
    drop(s);
    let mut s2 = PopupSession::new(RecordingTransport::default());
    assert_eq!(s2.generation(), 0, "新会话建窗前同样未领号");
    let _ = s2.seed(UpdatePopupState::remind("v1.3.0", "v1.1.0"));
    assert!(
        s2.generation() > first,
        "跨会话必须领到更大的号（实得 {} ≤ 旧窗 {}）—— 每会话自增的代次会让\
             「关旧 3s 内开新」撞回同号，陈旧定时器关掉新窗（复审 F1）",
        s2.generation(),
        first
    );
}

// ── 邀请过的版本号：会话级事实，跨 phase 不蒸发 ──

/// 🟡 **不变量：一次弹窗会话邀请过的版本号，跨 phase 一直在。**
///
/// `progress` / `error` / `done` 三个构造点都不填 `version`。不继承的话，会话一离开 remind 就
/// 忘了自己邀请过谁，而 `Error` 态恰恰挂着**两个**需要它的动作（[`PopupAction::is_valid_for`]
/// 白名单里的 `Retry` 与 `ManualDownload`）：
///  - `Retry`：宿主拿它与复查回来的版本对账。恒 `None` ⇒ 恒判「变了」⇒ 退回 remind、一个字节
///    都不下，「重试」退化成「返回」。
///  - `ManualDownload`：拿它拼该版本的 release tag 页；`None` 回落泛列表页（#311 修的就是这个）。
///
/// **变异探针**：删掉 `send_state` 里那三行继承 ⇒ 本条转红（且 `error` 那格恰好复刻真实故障）。
#[test]
fn the_invited_version_survives_phase_changes() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind_with_channel(
        "v1.2.0", "v1.1.0", true,
    ));

    for (step, state) in [
        ("progress", UpdatePopupState::progress(30, None, None)),
        (
            "error",
            UpdatePopupState::error(UpdateErrCode::DownloadFailed, "net down"),
        ),
        ("done", UpdatePopupState::done(None, "/tmp/polaris.dmg")),
        ("noupdate", UpdatePopupState::no_update(None)),
    ] {
        s.send_state(state).unwrap();
        assert_eq!(
            s.last_state().unwrap().version.as_deref(),
            Some("v1.2.0"),
            "{step} 态把邀请版本弄丢了 —— error 态丢它会让「重试」永不下载"
        );
        assert_eq!(
            s.last_state().unwrap().include_prerelease,
            Some(true),
            "{step} 态把邀请通道弄丢了 —— 复查会改用稳定版候选集"
        );
    }

    // 推给 renderer 的载荷也得带着它（宿主读的是 `popup_state()`，而它就是 last_state 的克隆；
    // 这里连推送侧一起钉，免得将来有人只改 last_state 不改推送）。
    let sent = s.transport().sent.borrow();
    assert!(
        sent.iter().all(|p| p.version.as_deref() == Some("v1.2.0")),
        "推送出去的状态里版本号丢了：{sent:?}"
    );
}

/// 🟡 **新邀请压过旧记忆：`remind` 恒显式带版本，不被继承值污染。**
///
/// 继承只在 `version.is_none()` 时发生。这条钉住「同一会话里换了个版本重新提醒」时不会举着
/// 上一轮的版本号 —— 本批 `update_popup_action` 的对账不一致分支正是这么用的。
#[test]
fn a_fresh_remind_overrides_the_inherited_version() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind("v1.2.0", "v1.1.0"));
    s.send_state(UpdatePopupState::progress(10, None, None))
        .unwrap();
    s.send_state(UpdatePopupState::remind("v1.3.0", "v1.1.0"))
        .unwrap();
    assert_eq!(
        s.last_state().unwrap().version.as_deref(),
        Some("v1.3.0"),
        "新一轮 remind 必须覆盖继承来的旧版本号"
    );
}

// ── 状态流转 ──

#[test]
fn reuse_branch_sends_state_immediately() {
    // 复用分支（Polaris createUpdatePopup:542-545）：直接下发 + 早返回。
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));
    s.transport().sent.borrow_mut().clear();

    s.reuse(UpdatePopupState::progress(5, None, None)).unwrap();
    let sent = s.transport().sent.borrow();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].phase, PopupPhase::Progress);
}

#[test]
fn reset_clears_state_on_close() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind("4.2.4", "v4.2.3"));
    assert!(s.is_seeded());
    s.reset();
    assert!(!s.is_seeded());
}

// ── 布局 / 载荷 ──

#[test]
fn popup_heights_match_upstream_layout() {
    // 逐字对齐 update-popup-layout.ts:18-28。
    assert_eq!(popup_height_for(PopupPhase::Remind), 184);
    assert_eq!(popup_height_for(PopupPhase::Error), 152);
    assert_eq!(popup_height_for(PopupPhase::Progress), 116);
    assert_eq!(popup_height_for(PopupPhase::Done), 116);
    // 上游无此态（本移植新增），与 progress/done 同档，见 `popup_height_for` 文档。
    assert_eq!(popup_height_for(PopupPhase::NoUpdate), 116);
    assert_eq!(POPUP_WIDTH, 380);
    assert_eq!(DONE_AUTO_CLOSE_MS, 800);
    // 钉的是**关系**不是数值：3s 属判断值、可调；「不得短于 done 的确认动画」才是不变量
    // （沿用 800ms 等于让那句话一闪而过 = 说了等于没说）。经 `let` 读取是为了绕开
    // clippy::assertions_on_constants —— 它只认常量表达式，而这里要断言的正是两个常量的关系。
    let (settle_ms, read_ms) = (DONE_AUTO_CLOSE_MS, NO_UPDATE_AUTO_CLOSE_MS);
    assert!(
        read_ms > settle_ms,
        "「没有可下载的更新」是唯一要求用户读完一句话的终态，停留时间不得短于 done 的确认动画"
    );
}

/// 🟡 **分母未知时不许拿已收字节凑一个假分母。**
///
/// 清单 `fileSize` 缺失或为 0 时 `total_bytes` 必须是 `None`：渲染端据此只显示已收量。
/// 传 `Some(0)` 进来也当没有 —— 否则前端会算出 `x / 0.0 MB` 甚至除零。
///
/// **变异探针**：去掉 `total.filter(|n| *n > 0)` ⇒ 第二条转红。
#[test]
fn progress_bytes_are_carried_verbatim_and_a_zero_total_is_not_a_denominator() {
    let p = UpdatePopupState::progress(37, Some(19_240_000), Some(52_000_000));
    assert_eq!(p.received_bytes, Some(19_240_000), "已收字节须是回调原值");
    assert_eq!(p.total_bytes, Some(52_000_000));

    let zero = UpdatePopupState::progress(37, Some(19_240_000), Some(0));
    assert_eq!(
        zero.total_bytes, None,
        "`fileSize` 为 0 = 分母未知，不得当成真分母"
    );
    assert_eq!(zero.received_bytes, Some(19_240_000), "已收量仍是真的");

    let blind = UpdatePopupState::progress(0, None, None);
    assert_eq!((blind.received_bytes, blind.total_bytes), (None, None));
}

#[test]
fn progress_percentage_clamped() {
    assert_eq!(
        UpdatePopupState::progress(200, None, None).percentage,
        Some(100)
    );
}

#[test]
fn done_state_is_full_and_matches_layout() {
    // done 与 progress 同高（116），进度条留满值——否则最后一帧掉回 0。
    let d = UpdatePopupState::done(Some("v1.2.0".into()), "/tmp/updates/polaris.dmg");
    assert_eq!(d.phase, PopupPhase::Done);
    assert_eq!(d.percentage, Some(100));
    assert_eq!(d.height(), 116);
    // 「完成」必须说得出下的是哪一版、落在哪儿 —— 否则它与「什么都没下」长得一模一样。
    assert_eq!(d.version.as_deref(), Some("v1.2.0"));
    assert_eq!(d.file_path.as_deref(), Some("/tmp/updates/polaris.dmg"));
    // done 态用户无按钮可点，仅容 close 兜底（上游白名单）。
    assert!(PopupAction::Close.is_valid_for(PopupPhase::Done));
    assert!(!PopupAction::Cancel.is_valid_for(PopupPhase::Done));
}

/// 🟡 **「没有可下载的更新」是独立一档，且它与 `done` 在载荷上分得开。**
///
/// 分不开就等于没分：若本态也带 `file_path` / 满格 `percentage`，渲染端只要读错一个字段
/// 就又把它画成「下载完成」。这里钉住它**只**带主语。
///
/// **变异探针**：把 `no_update` 改成 `done(version, "")` ⇒ phase / file_path 两条转红。
#[test]
fn no_update_state_carries_only_its_subject() {
    let n = UpdatePopupState::no_update(Some("v1.2.0".into()));
    assert_eq!(n.phase, PopupPhase::NoUpdate);
    assert_eq!(n.version.as_deref(), Some("v1.2.0"), "得说得出是关于哪一版");
    assert_eq!(n.file_path, None, "一个字节都没下，不许带落位路径");
    assert_eq!(
        n.percentage, None,
        "不许带进度 —— 满格进度条正是那句谎话的形状"
    );
    assert_eq!(n.height(), 116);
    // 终态：只容 close 兜底（角标 × 与 Esc 都发它）。
    assert!(PopupAction::Close.is_valid_for(PopupPhase::NoUpdate));
    assert!(!PopupAction::Retry.is_valid_for(PopupPhase::NoUpdate));
    assert!(!PopupAction::Update.is_valid_for(PopupPhase::NoUpdate));
}

// ── 动作白名单 ──

#[test]
fn action_whitelist_per_phase_matches_upstream() {
    use PopupAction::{Cancel, Close, ManualDownload, Retry, Skip, Update, ViewLog};
    // remind：update / later / skip / viewLog
    assert!(Update.is_valid_for(PopupPhase::Remind));
    assert!(Skip.is_valid_for(PopupPhase::Remind));
    assert!(ViewLog.is_valid_for(PopupPhase::Remind));
    assert!(!Retry.is_valid_for(PopupPhase::Remind));
    assert!(Close.is_valid_for(PopupPhase::Remind));
    // progress：关闭界面，不打断后台任务
    assert!(Cancel.is_valid_for(PopupPhase::Progress));
    assert!(Close.is_valid_for(PopupPhase::Progress));
    assert!(!Update.is_valid_for(PopupPhase::Progress));
    // error：retry / manualDownload / close
    assert!(Retry.is_valid_for(PopupPhase::Error));
    assert!(ManualDownload.is_valid_for(PopupPhase::Error));
    assert!(Close.is_valid_for(PopupPhase::Error));
    assert!(!Cancel.is_valid_for(PopupPhase::Error));
}

#[test]
fn terminal_states_preserve_the_invited_version_and_only_done_has_a_file() {
    let mut s = PopupSession::new(RecordingTransport::default());
    let _ = s.seed(UpdatePopupState::remind("v1.2.0", "v1.1.0"));
    s.send_state(UpdatePopupState::done(None, "/tmp/updates/polaris.dmg"))
        .unwrap();
    let done = s.last_state().unwrap();
    assert_eq!(done.file_path.as_deref(), Some("/tmp/updates/polaris.dmg"));
    assert_eq!(done.version.as_deref(), Some("v1.2.0"));
    s.send_state(UpdatePopupState::no_update(None)).unwrap();
    let current = s.last_state().unwrap();
    assert_eq!(current.version.as_deref(), Some("v1.2.0"));
    assert_eq!(current.file_path, None);
}

#[test]
fn auto_close_requires_the_expected_terminal_phase() {
    let mut session = PopupSession::new(RecordingTransport::default());
    assert_eq!(session.auto_close_receipt(PopupPhase::NoUpdate), None);
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    assert_eq!(session.auto_close_receipt(PopupPhase::Remind), None);
    assert_eq!(session.auto_close_receipt(PopupPhase::Done), None);
    session.reuse(UpdatePopupState::no_update(None)).unwrap();
    assert_eq!(session.auto_close_receipt(PopupPhase::Done), None);
    assert!(session.auto_close_receipt(PopupPhase::NoUpdate).is_some());
}

#[test]
fn auto_close_dismisses_one_exact_publication_even_after_replay() {
    let transport = Arc::new(CloseRecordingTransport::default());
    let mut session = PopupSession::new(Arc::clone(&transport));
    let _ = session.seed(UpdatePopupState::no_update(None));
    let receipt = session.auto_close_receipt(PopupPhase::NoUpdate).unwrap();
    assert!(session.replay().unwrap());
    let mut slot = Some(session);
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(true));
    assert!(slot.is_none());
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(false));
    assert_eq!(transport.attempts.load(Ordering::Relaxed), 1);
}

#[test]
fn auto_close_does_not_target_a_reopened_window_with_the_same_phase() {
    let mut session = PopupSession::new(RecordingTransport::default());
    let _ = session.seed(UpdatePopupState::no_update(None));
    let receipt = session.auto_close_receipt(PopupPhase::NoUpdate).unwrap();
    let _ = session.seed(UpdatePopupState::no_update(None));
    let mut slot = Some(session);
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(false));
    assert!(slot.is_some());
}

#[test]
fn auto_close_does_not_target_a_newer_publication_in_the_same_window() {
    let mut session = PopupSession::new(RecordingTransport::default());
    let _ = session.seed(UpdatePopupState::no_update(None));
    let receipt = session.auto_close_receipt(PopupPhase::NoUpdate).unwrap();
    let generation = session.generation();
    session
        .reuse(UpdatePopupState::no_update(Some("v3".to_owned())))
        .unwrap();
    let mut slot = Some(session);
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(false));
    assert_eq!(slot.as_ref().unwrap().generation(), generation);
    assert_eq!(
        slot.unwrap().last_state().unwrap().version.as_deref(),
        Some("v3")
    );
}

#[test]
fn auto_close_preserves_owner_if_window_enqueue_fails() {
    let transport = Arc::new(CloseRecordingTransport::default());
    transport.rejected.store(true, Ordering::Relaxed);
    let mut session = PopupSession::new(Arc::clone(&transport));
    let _ = session.seed(UpdatePopupState::done(None, "/tmp/test-package"));
    let receipt = session.auto_close_receipt(PopupPhase::Done).unwrap();
    let mut slot = Some(session);
    assert_eq!(
        receipt.dismiss_attached(&mut slot),
        Err("closed event loop".to_owned())
    );
    assert!(slot.is_some());
    assert_eq!(transport.attempts.load(Ordering::Relaxed), 1);
    transport.rejected.store(false, Ordering::Relaxed);
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(true));
    assert_eq!(receipt.dismiss_attached(&mut slot), Ok(false));
    assert_eq!(transport.attempts.load(Ordering::Relaxed), 2);
}

#[test]
fn first_frame_delivery_and_replay_share_the_typed_owner_receipt() {
    let mut session = PopupSession::new(RecordingTransport::default());
    let old = session
        .seed(UpdatePopupState::remind("v2", "v1"))
        .view()
        .action_receipt();
    assert_eq!(session.view().unwrap().action_receipt(), old);
    session.replay().unwrap();
    session.reuse(UpdatePopupState::remind("v3", "v1")).unwrap();
    session.replay().unwrap();
    let next = session.view().unwrap().action_receipt();
    assert_eq!(*session.transport().receipts.borrow(), [old, next, next]);
    assert_ne!(next, old);
    assert_eq!(
        action::admit_popup_action(Some(&session), old.request(PopupAction::Update)),
        Err(action::PopupActionRejection::StalePublication)
    );
}

#[test]
fn a_transport_without_close_capability_does_not_report_success() {
    let transport = RecordingTransport::default();
    assert_eq!(
        transport.enqueue_close(),
        Err("popup transport does not support close enqueue".to_owned())
    );
}

#[test]
fn seed_requires_no_transport_and_progress_updates_the_same_generation() {
    let mut session = PopupSession::new(RecordingTransport::default());
    assert!(session.publication().is_none());
    let publication = session.seed(UpdatePopupState::remind("2", "1"));
    let view = publication.view();
    let generation = view.generation;
    let initial_receipt = view.action_receipt();
    assert!(session.transport().receipts.borrow().is_empty());
    session.replay().unwrap();
    assert_eq!(*session.transport().receipts.borrow(), [initial_receipt]);

    session
        .send_state(UpdatePopupState::progress(25, Some(64), Some(0)))
        .unwrap();
    let publication = session.publication().unwrap();
    let view = publication.view();
    assert_eq!(view.generation, generation);
    assert_eq!(
        view.body,
        projection::PopupBody::Progress {
            percentage: 25,
            transfer: Some(projection::PopupTransfer {
                received_bytes: 64,
                total_bytes: None
            }),
            mirror: false,
        },
    );
    assert_eq!(
        *session.transport().receipts.borrow(),
        [initial_receipt, view.action_receipt()]
    );
    assert_ne!(view.action_receipt(), initial_receipt);
}

#[test]
fn terminal_close_delay_is_bound_to_the_current_phase_receipt() {
    use std::time::Duration;

    let mut session = PopupSession::new(RecordingTransport::default());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    assert!(session.auto_close_receipt(PopupPhase::Remind).is_none());

    session
        .reuse(UpdatePopupState::done(None, "/synthetic/update.deb"))
        .unwrap();
    let done = session.auto_close_receipt(PopupPhase::Done).unwrap();
    assert_eq!(done.delay(), Duration::from_millis(800));
    assert!(session.auto_close_receipt(PopupPhase::NoUpdate).is_none());
    assert!(session.replay().unwrap());
    assert!(done.matches(&session));

    session
        .reuse(UpdatePopupState::no_update(Some("v2".into())))
        .unwrap();
    let no_update = session.auto_close_receipt(PopupPhase::NoUpdate).unwrap();
    assert_eq!(no_update.delay(), Duration::from_millis(3_000));
    assert!(session.auto_close_receipt(PopupPhase::Done).is_none());
    assert!(no_update.matches(&session));
    assert!(!done.matches(&session));
}
