use std::{cell::RefCell, num::NonZeroU64, time::Duration};

use i_slint_backend_testing::{mock_elapsed_time, AccessibleRole, ElementQuery};
use polaris_updater::{
    popup::{PopupAction, UpdatePopupState, DONE_AUTO_CLOSE_MS, NO_UPDATE_AUTO_CLOSE_MS},
    state::PopupPhase,
};
use slint::{
    platform::{PointerEventButton, WindowEvent},
    Weak,
};

use super::*;

struct FixtureTransport {
    owner: std::rc::Weak<Owner>,
    attached: RefCell<Option<Weak<UpdatePopupFixture>>>,
}

impl PopupTransport for FixtureTransport {
    fn send_state(&self, _: polaris_updater::popup::PopupPublication<'_>) -> Result<(), String> {
        Ok(())
    }
    fn set_content_height(&self, _: u32) -> Result<(), String> {
        Ok(())
    }

    fn enqueue_close(&self) -> Result<(), String> {
        let owner = self.owner.upgrade().ok_or("owner no longer exists")?;
        assert!(
            owner.slot.try_lock().is_err(),
            "only nonblocking enqueue may occur under lock"
        );
        owner.close_attempts.set(owner.close_attempts.get() + 1);
        if owner.reject.get() {
            return Err("test queue closed".into());
        }
        let window = self.attached.borrow().clone().ok_or("window not attached")?;
        owner.queued.borrow_mut().push(window.clone());
        Timer::single_shot(owner.close_delay.get(), move || {
            if let Some(window) = window.upgrade() {
                window.hide().unwrap();
            }
        });
        Ok(())
    }
}

#[derive(Default)]
struct Owner {
    slot: Mutex<Option<PopupSession<FixtureTransport>>>,
    dispatched: RefCell<Vec<AcceptedPopupAction>>,
    queued: RefCell<Vec<Weak<UpdatePopupFixture>>>,
    close_attempts: Cell<usize>,
    close_delay: Cell<Duration>,
    reject: Cell<bool>,
}

impl PopupOwner for Owner {
    type Transport = FixtureTransport;
    fn popup_slot(&self) -> &Mutex<Option<PopupSession<FixtureTransport>>> {
        &self.slot
    }
    fn dispatch(&self, source: PopupActionInput, action: AcceptedPopupAction) {
        assert!(
            self.slot.try_lock().is_ok(),
            "effect dispatch must not run under the owner lock"
        );
        assert_eq!(
            admit_popup_action(self.slot.lock().unwrap().as_ref(), source),
            Ok(AcceptedPopupAction {
                action: action.action,
                version: action.version.clone(),
                include_prerelease: action.include_prerelease,
            })
        );
        self.dispatched.borrow_mut().push(action);
    }
}

impl Owner {
    fn open(self: &Rc<Self>, version: &str) {
        let mut session = PopupSession::new(FixtureTransport {
            owner: Rc::downgrade(self),
            attached: RefCell::new(None),
        });
        session.open(UpdatePopupState::remind(version, "v1"));
        *self.slot.lock().unwrap() = Some(session);
    }
    fn publish(&self, state: UpdatePopupState) {
        self.slot
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .reuse(state)
            .unwrap();
    }
    fn terminal(&self, phase: PopupPhase) -> PopupAutoClose {
        self.slot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .auto_close_receipt(phase)
            .unwrap()
    }
}

struct Shell {
    owner: Rc<Owner>,
    stages: RefCell<Vec<Anchor>>,
    shows: Cell<usize>,
    replace_during_seed: Cell<bool>,
    reject_attach: Cell<bool>,
}

impl Shell {
    fn new(owner: Rc<Owner>) -> Self {
        Self {
            owner,
            stages: RefCell::new(Vec::new()),
            shows: Cell::new(0),
            replace_during_seed: Cell::new(false),
            reject_attach: Cell::new(false),
        }
    }
}

impl NativeShell for Shell {
    fn prepare_seeded_hidden(
        &self,
        window: &UpdatePopupFixture,
        anchor: Anchor,
    ) -> Result<(), String> {
        assert!(
            self.owner.slot.try_lock().is_ok(),
            "seed/placement cannot be under the owner lock"
        );
        assert!(!window.window().is_visible());
        assert!(!window.get_model().title.is_empty(), "seed before reveal");
        self.stages.borrow_mut().push(anchor);
        if self.replace_during_seed.get() {
            self.owner.open("replacement");
            return Ok(());
        }
        if self.reject_attach.get() {
            return Err("test attachment rejected".into());
        }
        let slot = self.owner.slot.lock().unwrap();
        let transport = slot.as_ref().unwrap().transport();
        let mut attached = transport.attached.borrow_mut();
        assert!(attached.is_none(), "each session binds only its exact window");
        *attached = Some(window.as_weak());
        Ok(())
    }
    fn show_without_activation(&self, window: &UpdatePopupFixture) -> Result<(), String> {
        assert!(
            self.owner.slot.try_lock().is_ok(),
            "reveal cannot be under the owner lock"
        );
        self.shows.set(self.shows.get() + 1);
        // Functional headless composition only; this is not an OS focus receipt.
        window.show().map_err(|e| e.to_string())
    }
}

fn advance(ms: u64) {
    mock_elapsed_time(Duration::from_millis(ms));
}

fn driver() -> (Rc<Owner>, Rc<Shell>, NativePopupDriver<Owner, Shell>) {
    i_slint_backend_testing::init_no_event_loop();
    let owner = Rc::new(Owner::default());
    let shell = Rc::new(Shell::new(owner.clone()));
    let driver = NativePopupDriver::new(owner.clone(), shell.clone());
    (owner, shell, driver)
}

fn synthetic_evidence() -> NativeEvidence {
    NativeEvidence {
        shared_owner: true,
        seeded_before_show: true,
        legacy_anchor: true,
        no_activation_on_show: true,
        interactive_without_taskbar: true,
        live_appearance: true,
    }
}

fn appearance(rev: u64) -> Appearance<'static> {
    Appearance {
        revision: NonZeroU64::new(rev).unwrap(),
        locale: "en-US",
        dark: rev > 1,
    }
}

fn present(driver: &mut NativePopupDriver<Owner, Shell>, appearance_revision: u64) -> Present {
    driver
        .present(synthetic_evidence(), appearance(appearance_revision), None)
        .unwrap()
}

fn window(driver: &NativePopupDriver<Owner, Shell>) -> &UpdatePopupFixture {
    driver.mounted.as_ref().unwrap().panel.window()
}

fn click(window: &UpdatePopupFixture, label: &str) {
    ElementQuery::from_root(window)
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label(label)
        .find_first()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
}

#[test]
fn startup_and_tray_reuse_one_seeded_surface_without_reshow_or_reanchor() {
    let (owner, shell, mut driver) = driver();
    assert_eq!(
        driver
            .present(NativeEvidence::default(), appearance(1), None)
            .unwrap(),
        Present::KeepLegacy
    );
    assert_eq!(present(&mut driver, 1), Present::NoOwner);
    owner.open("v2");
    let monitor = MonitorBounds {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
        scale: 1.0,
    };
    assert_eq!(
        driver
            .present(synthetic_evidence(), appearance(1), Some(monitor))
            .unwrap(),
        Present::Opened
    );
    assert_eq!(present(&mut driver, 1), Present::Reused);
    owner.publish(UpdatePopupState::progress(13, None, None));
    assert_eq!(present(&mut driver, 2), Present::Refreshed);
    assert_eq!(present(&mut driver, 1), Present::NeedsFreshRead);
    assert_eq!(shell.shows.get(), 1);
    assert_eq!(
        *shell.stages.borrow(),
        [Anchor::BottomRight { x: 1524, y: 880 }]
    );
    assert_eq!(window(&driver).get_model().percentage, 13);
}

#[test]
fn current_click_and_native_close_use_the_owner_dispatcher_and_old_click_does_not() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    owner.publish(UpdatePopupState::remind("v3", "v1"));
    click(window(&driver), "Update"); // stale until refreshed
    assert!(owner.dispatched.borrow().is_empty());
    assert_eq!(present(&mut driver, 1), Present::Refreshed);
    click(window(&driver), "Update");
    window(&driver)
        .window()
        .dispatch_event(WindowEvent::CloseRequested);
    let dispatched = owner.dispatched.borrow();
    assert_eq!(dispatched[0].action, PopupAction::Update);
    assert_eq!(dispatched[0].version.as_deref(), Some("v3"));
    assert_eq!(dispatched[1].action, PopupAction::Close);
    assert!(
        window(&driver).window().is_visible(),
        "the executor owns the close effect"
    );
}

#[test]
fn startup_seed_replaced_before_reveal_never_activates_the_old_surface() {
    let (owner, shell, mut driver) = driver();
    owner.open("v2");
    shell.replace_during_seed.set(true);
    assert_eq!(present(&mut driver, 1), Present::NeedsFreshRead);
    assert_eq!(shell.shows.get(), 0);
    assert!(driver.mounted.is_none());
    shell.replace_during_seed.set(false);
    assert_eq!(present(&mut driver, 1), Present::Opened);
    assert!(window(&driver).get_model().title.contains("replacement"));
}

#[test]
fn rejected_native_attachment_never_shows_or_queues_close_and_owner_can_retry() {
    let (owner, shell, mut driver) = driver();
    owner.open("v2");
    shell.reject_attach.set(true);
    assert_eq!(
        driver.present(synthetic_evidence(), appearance(1), None),
        Err("test attachment rejected".to_owned())
    );
    assert!(driver.mounted.is_none());
    assert!(owner.slot.lock().unwrap().is_some());
    assert!(owner.queued.borrow().is_empty());
    assert_eq!(shell.shows.get(), 0);

    shell.reject_attach.set(false);
    assert_eq!(present(&mut driver, 1), Present::Opened);
    assert_eq!(shell.shows.get(), 1);
}

#[test]
fn actual_slint_timer_uses_original_deadline_and_replay_does_not_rearm() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    owner.publish(UpdatePopupState::done(None, "/synthetic/polaris.deb"));
    assert_eq!(present(&mut driver, 1), Present::Refreshed);
    let receipt = owner.terminal(PopupPhase::Done);
    let now = Instant::now();
    let deadline = now + Duration::from_millis(DONE_AUTO_CLOSE_MS);
    assert_eq!(driver.arm_at(receipt, deadline, now), ArmClose::Armed);
    advance(500);
    assert!(owner
        .slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .replay()
        .unwrap());
    assert_eq!(present(&mut driver, 2), Present::Refreshed);
    let later = now + Duration::from_millis(500);
    assert_eq!(
        driver.arm_at(
            receipt,
            later + Duration::from_millis(DONE_AUTO_CLOSE_MS),
            later
        ),
        ArmClose::Duplicate
    );
    advance(299);
    assert_eq!(driver.last_dismissal(), None);
    advance(1);
    assert_eq!(driver.last_dismissal(), Some(Dismissal::Enqueued));
    assert!(owner.slot.lock().unwrap().is_none());
    assert_eq!(owner.queued.borrow().len(), 1);
    advance(1);
    assert!(!window(&driver).window().is_visible());
}

#[test]
fn stale_terminal_timer_cannot_close_newer_publication_or_reopened_window() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    let now = Instant::now();
    owner.publish(UpdatePopupState::no_update(Some("v2".into())));
    let old = owner.terminal(PopupPhase::NoUpdate);
    assert_eq!(
        driver.arm_at(
            old,
            now + Duration::from_millis(NO_UPDATE_AUTO_CLOSE_MS),
            now
        ),
        ArmClose::Armed
    );
    owner.publish(UpdatePopupState::remind("v3", "v1"));
    advance(NO_UPDATE_AUTO_CLOSE_MS);
    assert_eq!(driver.last_dismissal(), Some(Dismissal::Replaced));
    assert!(owner.queued.borrow().is_empty());
    owner.publish(UpdatePopupState::no_update(Some("v3".into())));
    let second = owner.terminal(PopupPhase::NoUpdate);
    assert_eq!(
        driver.arm_at(
            second,
            now + Duration::from_millis(NO_UPDATE_AUTO_CLOSE_MS),
            now
        ),
        ArmClose::Armed
    );
    owner.open("v4");
    advance(NO_UPDATE_AUTO_CLOSE_MS);
    assert_eq!(driver.last_dismissal(), Some(Dismissal::Replaced));
    assert!(owner.queued.borrow().is_empty());
    assert_eq!(present(&mut driver, 1), Present::Opened);
    assert_eq!(driver.arm_at(second, now, now), ArmClose::Stale);
    assert!(owner.slot.lock().unwrap().is_some());
    assert!(window(&driver).window().is_visible());
}

#[test]
fn close_enqueue_rejection_keeps_the_authority_and_surface() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    owner.publish(UpdatePopupState::no_update(Some("v2".into())));
    let receipt = owner.terminal(PopupPhase::NoUpdate);
    let now = Instant::now();
    owner.reject.set(true);
    assert_eq!(driver.arm_at(receipt, now, now), ArmClose::Armed);
    advance(1);
    assert_eq!(driver.last_dismissal(), Some(Dismissal::EnqueueRejected));
    assert_eq!(driver.arm_at(receipt, now, now), ArmClose::Duplicate);
    advance(1);
    assert_eq!(owner.close_attempts.get(), 1);
    assert!(owner.slot.lock().unwrap().is_some());
    assert!(owner.queued.borrow().is_empty());
    assert!(window(&driver).window().is_visible());
}

#[test]
fn fallback_disposes_only_candidate_surface_and_keeps_the_session_for_legacy() {
    let (owner, shell, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    let old = window(&driver).clone_strong();
    assert_eq!(
        driver
            .present(NativeEvidence::default(), appearance(1), None)
            .unwrap(),
        Present::KeepLegacy
    );
    assert!(!old.window().is_visible());
    assert!(owner.slot.lock().unwrap().is_some());
    assert!(owner.queued.borrow().is_empty());
    assert_eq!(shell.shows.get(), 1);
}

#[test]
fn delayed_attachment_uses_remaining_noupdate_time_not_a_new_three_seconds() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    owner.publish(UpdatePopupState::no_update(Some("v2".into())));
    let receipt = owner.terminal(PopupPhase::NoUpdate);
    let published = Instant::now();
    let deadline = published + Duration::from_millis(NO_UPDATE_AUTO_CLOSE_MS);
    assert_eq!(
        driver.arm_at(receipt, deadline, deadline - Duration::from_millis(2)),
        ArmClose::Armed
    );
    advance(1);
    assert!(owner.slot.lock().unwrap().is_some());
    advance(1);
    assert!(owner.slot.lock().unwrap().is_none());
    assert_eq!(owner.queued.borrow().len(), 1);
}

#[test]
fn a_queued_close_and_held_old_gesture_cannot_target_a_reopened_component() {
    let (owner, _, mut driver) = driver();
    owner.open("v2");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    let old = window(&driver).clone_strong();
    owner.publish(UpdatePopupState::done(None, "/synthetic/polaris.deb"));
    let receipt = owner.terminal(PopupPhase::Done);
    let now = Instant::now();
    owner.close_delay.set(Duration::from_millis(30));
    assert_eq!(driver.arm_at(receipt, now, now), ArmClose::Armed);
    advance(1);
    assert_eq!(driver.last_dismissal(), Some(Dismissal::Enqueued));
    assert!(
        old.window().is_visible(),
        "the close is only queued, not observed"
    );
    assert!(owner.slot.lock().unwrap().is_none());

    owner.open("v3");
    assert_eq!(present(&mut driver, 1), Present::Opened);
    assert_eq!(owner.queued.borrow().len(), 1);
    old.invoke_intent(UpdateIntent::Close);
    assert!(owner.dispatched.borrow().is_empty());
    advance(30);
    assert!(!old.window().is_visible());
    assert!(window(&driver).window().is_visible());
    assert!(owner
        .slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .last_state()
        .is_some());
}
