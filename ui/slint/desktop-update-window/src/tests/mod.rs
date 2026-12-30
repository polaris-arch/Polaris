use std::{cell::RefCell, rc::Rc, sync::OnceLock};

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use polaris_updater::popup::{PopupSession, PopupTransport, UpdateErrCode, UpdatePopupState};
use slint::{
    platform::{Key, PointerEventButton, WindowEvent},
    ComponentHandle, Model,
};

use super::*;

struct NoTransport;
impl PopupTransport for NoTransport {
    fn send_state(&self, _: polaris_updater::popup::PopupPublication<'_>) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn expanding_a_tray_group_reveals_its_nodes_without_losing_the_header() {
    i_slint_backend_testing::init_no_event_loop();
    for (count, keyboard) in [(3, false), (200, true)] {
        let tray = TrayPresentation::new().unwrap();
        let frame = move |open: bool| {
            let row = |name: &str, action: &str| TrayRow {
                name: name.into(),
                action: action.into(),
                enabled: true,
                ..TrayRow::default()
            };
            let mut nodes = vec![row("Back", "@back")];
            let manage = row("Manage", "tray_manage_nodes");
            for i in 1..=8 {
                nodes.push(TrayRow {
                    group: true,
                    checked: open && i == 5,
                    group_rows: if open && i == 5 { count + 1 } else { 0 },
                    ..row(&format!("Group {i}"), &format!("@group:{i}"))
                });
                if open && i == 5 {
                    nodes.push(manage.clone());
                    for n in 1..=count {
                        nodes.push(TrayRow {
                            is_node: true,
                            checked: n == 1,
                            ..row(&format!("Node {n}"), "node")
                        });
                    }
                }
            }
            if !open {
                nodes.push(manage);
            }
            TrayFrame {
                nodes: ModelRc::new(VecModel::from(nodes)),
                ..TrayFrame::default()
            }
        };
        tray.set_frame(frame(false));
        tray.set_show_nodes(true);
        tray.window().set_size(LogicalSize::new(268., 264.));
        tray.show().unwrap();
        let weak = tray.as_weak();
        tray.on_action(move |action| {
            assert_eq!(action, "@group:5");
            let tray = weak.unwrap();
            let open = tray.get_frame().nodes.row_data(5).unwrap().checked;
            tray.set_frame(frame(!open));
        });
        let visible = |label| {
            let button = ElementQuery::from_root(&tray)
                .match_accessible_label(label)
                .find_first()
                .unwrap_or_else(|| panic!("{label} not in view"));
            let y = button.absolute_position().y;
            assert!(
                y >= 87. && y + button.size().height <= 247.,
                "{label} at {y}"
            );
            button
        };
        let group = visible("Group 5");
        assert_eq!(group.accessible_expanded(), Some(false));
        if keyboard {
            tray.invoke_focus_menu_row(5);
            tray.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::Return.into(),
            });
            tray.window().dispatch_event(WindowEvent::KeyPressRepeated {
                text: Key::Return.into(),
            });
            tray.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::Return.into(),
            });
        } else {
            group.mock_single_click(PointerEventButton::Left);
        }
        assert_eq!(visible("Group 5").accessible_expanded(), Some(true));
        assert_eq!(visible("Node 1").accessible_checked(), Some(true));
        assert_eq!(visible("Node 3").accessible_checked(), Some(false));
        if keyboard {
            tray.invoke_focus_menu_row(106);
            let y = visible("Node 100").absolute_position().y;
            tray.set_frame(frame(true));
            assert_eq!(visible("Node 100").absolute_position().y, y);
        } else {
            visible("Group 5").mock_single_click(PointerEventButton::Left);
            assert!(!tray.get_frame().nodes.row_data(5).unwrap().checked);
            visible("Group 5");
        }
    }
}

#[test]
fn tray_keeps_quit_and_back_in_view_with_keyboard_and_pointer() {
    i_slint_backend_testing::init_no_event_loop();
    for (dark, rtl, open, back, quit) in [
        (false, false, "All Nodes", "Back", "Quit Polaris"),
        (true, true, "همه گره‌ها", "بازگشت", "خروج از Polaris"),
    ] {
        let tray = TrayPresentation::new().unwrap();
        let row = |name: &str, action: &str| TrayRow {
            name: name.into(),
            action: action.into(),
            enabled: true,
            ..TrayRow::default()
        };
        let mut menu = vec![row(open, "@nodes")];
        let mut nodes = vec![row(back, "@back")];
        for index in 0..30 {
            menu.push(row(&format!("Action {index}"), "action"));
            nodes.push(row(&format!("Node {index}"), "node"));
        }
        menu.push(row(quit, "tray_quit"));
        tray.set_frame(TrayFrame {
            status: "Polaris".into(),
            description: "Network".into(),
            menu: ModelRc::new(VecModel::from(menu)),
            nodes: ModelRc::new(VecModel::from(nodes)),
            ..TrayFrame::default()
        });
        tray.set_dark(dark);
        tray.set_rtl(rtl);
        tray.window().set_size(LogicalSize::new(268., 290.));
        tray.show().unwrap();
        tray.invoke_reset_menu();

        let button = |label| {
            let mut buttons = ElementQuery::from_root(&tray)
                .match_accessible_role(AccessibleRole::Button)
                .match_accessible_label(label)
                .find_all();
            assert_eq!(buttons.len(), 1, "{label}");
            let button = buttons.pop().unwrap();
            let pos = button.absolute_position();
            let size = button.size();
            assert!(pos.x >= 0. && pos.x + size.width <= 268., "{label}");
            assert!(pos.y >= 0. && pos.y + size.height <= 290., "{label}");
            button
        };
        let intents = Rc::new(RefCell::new(Vec::new()));
        let received = intents.clone();
        tray.on_action(move |action| received.borrow_mut().push(action.to_string()));
        let tray_weak = tray.as_weak();
        tray.on_keyboard_move(move |_, movement| {
            let view = tray_weak.unwrap();
            let frame = view.get_frame();
            let count = if view.get_show_nodes() {
                frame.nodes
            } else {
                frame.menu
            }
            .row_count();
            view.invoke_focus_menu_row(if movement == 2 { count as i32 - 1 } else { 0 });
        });
        let key = |key: Key| {
            tray.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            tray.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        };
        let quit_y = button(quit).absolute_position().y;
        key(Key::End);
        key(Key::Return);
        assert_eq!(*intents.borrow(), ["tray_quit"]);
        button("Action 0").mock_single_click(PointerEventButton::Left);
        key(Key::End);
        key(Key::Return);
        assert_eq!(*intents.borrow(), ["tray_quit", "action", "tray_quit"]);

        key(Key::Home);
        key(Key::Return);
        assert!(tray.get_show_nodes());
        let back_y = button(back).absolute_position().y;
        key(Key::End);
        key(Key::Space);
        assert_eq!(
            *intents.borrow(),
            ["tray_quit", "action", "tray_quit", "node"]
        );
        assert_eq!(button(back).absolute_position().y, back_y);
        key(Key::Home);
        key(Key::Return);
        assert!(!tray.get_show_nodes());
        assert_eq!(button(quit).absolute_position().y, quit_y);

        button(open).mock_single_click(PointerEventButton::Left);
        assert!(tray.get_show_nodes());
        button(back).mock_single_click(PointerEventButton::Left);
        assert!(!tray.get_show_nodes());
        button(quit).mock_single_click(PointerEventButton::Left);
        assert_eq!(
            *intents.borrow(),
            ["tray_quit", "action", "tray_quit", "node", "tray_quit"]
        );
    }
}

#[test]
fn tray_refresh_preserves_the_focused_action_and_retires_a_stale_pointer_press() {
    use slint::LogicalPosition;

    i_slint_backend_testing::init_no_event_loop();
    let tray = TrayPresentation::new().unwrap();
    let frame = |actions: &[&str]| TrayFrame {
        nodes: ModelRc::new(VecModel::from(
            actions
                .iter()
                .map(|action| TrayRow {
                    name: (*action).into(),
                    action: (*action).into(),
                    enabled: true,
                    is_node: true,
                    ..TrayRow::default()
                })
                .collect::<Vec<_>>(),
        )),
        ..TrayFrame::default()
    };
    let selected = Rc::new(RefCell::new(Vec::new()));
    let recorded = selected.clone();
    tray.on_action(move |action| recorded.borrow_mut().push(action.to_string()));
    tray.set_frame(frame(&["tray_select:a", "tray_select:b"]));
    tray.set_show_nodes(true);
    let window = tray.window();
    window.set_size(LogicalSize::new(268., 290.));
    tray.show().unwrap();
    let enter = || {
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
    };

    tray.invoke_focus_menu_row(0);
    tray.refresh_frame(frame(&["tray_select:b", "tray_select:a"]));
    assert_eq!(tray.get_keyboard_index(), 1);
    enter();
    assert_eq!(*selected.borrow(), ["tray_select:a"]);

    tray.refresh_frame(frame(&["tray_select:b"]));
    assert_eq!(tray.get_keyboard_index(), -1);
    enter();
    assert_eq!(*selected.borrow(), ["tray_select:a"]);

    let row = ElementQuery::from_root(&tray)
        .match_accessible_label("tray_select:b")
        .find_first()
        .unwrap();
    let position = row.absolute_position();
    let size = row.size();
    let position =
        LogicalPosition::new(position.x + size.width / 2., position.y + size.height / 2.);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    tray.refresh_frame(frame(&["tray_select:a", "tray_select:b"]));
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(*selected.borrow(), ["tray_select:a"]);

    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(*selected.borrow(), ["tray_select:a", "tray_select:a"]);

    // The displayed command can also change without moving or changing its action code.
    let toggle = |command: &str| TrayFrame {
        nodes: [TrayRow {
            action: "tray_toggle".into(),
            name: command.into(),
            focus_id: command.into(),
            enabled: true,
            ..TrayRow::default()
        }]
        .into(),
        ..TrayFrame::default()
    };
    tray.refresh_frame(toggle("tray.connect"));
    tray.invoke_focus_menu_row(0);
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    tray.refresh_frame(toggle("tray.disconnect"));
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(tray.get_keyboard_index(), -1);
    assert_eq!(selected.borrow().len(), 2);
}

#[test]
fn tools_can_open_observed_usbip_services_without_any_vpn_endpoints() {
    use slint::{ModelRc, VecModel};

    i_slint_backend_testing::init_no_event_loop();
    for rtl in [false, true] {
        let dashboard = SingBoxDashboard::new().unwrap();
        dashboard.set_rtl(rtl);
        dashboard.set_page(6);
        dashboard.set_frame(DashboardFrame {
            tool_quality: "Network Quality".into(),
            tool_stun: "STUN".into(),
            tool_endpoints: "Endpoints".into(),
            ..DashboardFrame::default()
        });
        dashboard.show().unwrap();
        let tool = |label| {
            ElementQuery::from_root(&dashboard)
                .match_accessible_role(AccessibleRole::Button)
                .match_accessible_label(label)
                .find_first()
        };
        assert!(tool("USB/IP").is_none());
        assert!(tool("Endpoints").is_none());

        dashboard.set_usbip_services(ModelRc::new(VecModel::from(vec![DashboardUsbService {
            label: "USB/IP · fixture".into(),
            ..DashboardUsbService::default()
        }])));
        tool("USB/IP")
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(dashboard.get_tool_type(), 2);
        tool("STUN")
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(dashboard.get_tool_type(), 1);
        assert!(tool("USB/IP").is_some());

        dashboard.set_usbip_services(ModelRc::default());
        assert!(tool("USB/IP").is_none());
    }
}

fn fixture(locale: &str) -> (PopupSession<NoTransport>, BoundPopupView) {
    i_slint_backend_testing::init_no_event_loop();
    let mut owner = PopupSession::new(NoTransport);
    assert!(owner.view().is_none());
    let _ = owner.seed(UpdatePopupState::remind("v2", "v1"));
    let frame = DisplayFrame::project(&owner.view().unwrap(), locale, false);
    let view = BoundPopupView::seed_frame(frame).unwrap();
    view.window().show().unwrap();
    (owner, view)
}

fn button(panel: &BoundPopupView, label: &str) -> ElementHandle {
    ElementQuery::from_root(panel.window())
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label(label)
        .find_first()
        .unwrap_or_else(|| panic!("missing visible button {label}"))
}

fn stage(
    owner: &mut PopupSession<NoTransport>,
    panel: &mut BoundPopupView,
    state: UpdatePopupState,
) {
    owner.reuse(state).unwrap();
    assert_eq!(
        panel.apply_frame(DisplayFrame::project(
            &owner.view().unwrap(),
            "en-US",
            false
        )),
        Refresh::Displayed
    );
}

fn frozen_legacy() -> &'static Value {
    static BASELINE: OnceLock<Value> = OnceLock::new();
    BASELINE.get_or_init(|| {
        serde_json::from_str(include_str!("../../baselines/dev-1964c385-popup.json"))
            .expect("valid frozen desktop popup baseline")
    })
}

fn assert_legacy_geometry(view: &BoundPopupView, wire_phase: &str) {
    let geometry = &frozen_legacy()["geometry"];
    let size = view.window().window().size();
    assert_eq!(
        u64::from(size.width),
        geometry["width"].as_u64().expect("baseline width"),
        "{wire_phase}"
    );
    assert_eq!(
        u64::from(size.height),
        geometry["height_by_phase"][wire_phase]
            .as_u64()
            .expect("baseline height"),
        "{wire_phase}"
    );
}

#[test]
fn actual_owner_drives_five_phases_and_geometry_without_a_placeholder_first_frame() {
    let (mut owner, mut view) = fixture("en-US");
    assert_eq!(
        frozen_legacy()["geometry"]["height_by_phase"]
            .as_object()
            .unwrap()
            .len(),
        polaris_updater::state::PopupPhase::ALL.len(),
    );
    assert_legacy_geometry(&view, "remind");
    assert_eq!(view.window().get_model().title, "New Version v2");
    assert_eq!(view.window().get_model().detail, "Current v1");
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::progress(32, Some(2048), None),
    );
    assert_legacy_geometry(&view, "progress");
    assert_eq!(view.window().get_model().detail, "2.00 KB");
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::done(None, "/private/cache/Polaris.deb"),
    );
    assert_legacy_geometry(&view, "done");
    assert_eq!(view.window().get_model().detail, "v2 · Polaris.deb");
    assert_eq!(view.window().get_model().percentage, 100);
    stage(&mut owner, &mut view, UpdatePopupState::no_update(None));
    assert_legacy_geometry(&view, "noupdate");
    assert_eq!(
        view.window().get_model().detail,
        "This check found no package for v2"
    );
    assert_eq!(view.window().get_model().percentage, 0);
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::error(UpdateErrCode::RecheckFailed, "private diagnostic"),
    );
    assert_legacy_geometry(&view, "error");
    assert_eq!(view.window().get_model().detail, "Update check failed");
    assert_eq!(view.window().get_model().pane, UpdatePane::Error);
}

#[test]
fn mouse_and_keyboard_emit_intent_only_and_progress_refresh_keeps_focused_button() {
    let (mut owner, mut view) = fixture("en-US");
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = received.clone();
    view.window()
        .on_intent(move |intent| sink.borrow_mut().push(intent));
    button(&view, "Changelog").mock_single_click(PointerEventButton::Left);
    assert_eq!(*received.borrow(), [UpdateIntent::ViewLog]);
    assert!(matches!(
        owner.view().unwrap().body,
        PopupBody::Remind { .. }
    ));
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::progress(0, None, None),
    );
    button(&view, "Continue in Background").mock_single_click(PointerEventButton::Left);
    assert_eq!(
        *received.borrow(),
        [UpdateIntent::ViewLog, UpdateIntent::Cancel]
    );
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::progress(50, Some(1), Some(2)),
    );
    for key in [Key::Return, Key::Escape] {
        view.window()
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    }
    assert_eq!(
        *received.borrow(),
        [
            UpdateIntent::ViewLog,
            UpdateIntent::Cancel,
            UpdateIntent::Cancel,
            UpdateIntent::Close
        ]
    );
    assert!(matches!(
        owner.view().unwrap().body,
        PopupBody::Progress { .. }
    ));
}

#[test]
fn existing_locales_keep_in_bounds_and_reopened_owner_cannot_feed_previous_window() {
    let (mut owner, mut view) = fixture("en-US");
    for locale in ["zh-CN", "zh-TW", "en-US", "ru", "fa"] {
        assert_eq!(
            view.apply_frame(DisplayFrame::project(&owner.view().unwrap(), locale, true)),
            Refresh::Displayed
        );
        assert_eq!(view.window().get_model().rtl, locale == "fa");
        let buttons = ElementQuery::from_root(view.window())
            .match_accessible_role(AccessibleRole::Button)
            .find_all();
        assert_eq!(buttons.len(), 5, "{locale}");
        for b in buttons {
            let p = b.absolute_position();
            let s = b.size();
            assert!(
                p.x >= 0.0 && p.y >= 0.0 && p.x + s.width <= 380.0 && p.y + s.height <= 184.0,
                "{locale}: {p:?} {s:?}"
            );
        }
    }
    owner.reset();
    assert!(owner.view().is_none());
    let _ = owner.seed(UpdatePopupState::remind("v3", "v2"));
    assert_eq!(
        view.apply_frame(DisplayFrame::project(
            &owner.view().unwrap(),
            "en-US",
            false
        )),
        Refresh::StaleWindow
    );
    assert_ne!(view.window().get_model().title, "New Version v3");
}

#[test]
fn progress_labels_follow_legacy_binary_units_and_decimal_precision() {
    for (bytes, expected) in [
        (0, "0 B"),
        (1023, "1023 B"),
        (1024, "1.00 KB"),
        (10_496, "10.3 KB"),
        (102_400, "100 KB"),
        (2_147_483_648, "2.00 GB"),
    ] {
        assert_eq!(byte_label(bytes), expected);
    }
}

#[test]
fn fixture_palette_matches_frozen_dev_popup_roles_in_both_themes() {
    let (_owner, view) = fixture("en-US");
    let palettes = view.window().global::<PopupInk>();
    for (theme, palette) in [
        ("dark", palettes.get_dark()),
        ("light", palettes.get_light()),
    ] {
        let source = frozen_legacy()["palette"][theme]
            .as_object()
            .expect("frozen theme roles");
        assert_eq!(source.len(), 15, "{theme}");
        for (key, actual) in [
            ("surface", palette.surface),
            ("text", palette.text),
            ("text-dim", palette.dim),
            ("accent", palette.accent),
            ("action-hover", palette.accent_hover),
            ("action-pressed", palette.accent_down),
            ("on-accent", palette.on_accent),
            ("err", palette.error_color),
            ("border", palette.edge),
            ("control-edge", palette.control_edge),
            ("ring", palette.ring),
            ("hover", palette.hover),
            ("track", palette.track),
            ("badge-accent", palette.badge_text),
            ("badge-surface", palette.badge_surface),
        ] {
            let hex = source[key].as_str().expect("frozen color value");
            assert_eq!(hex.len(), 6, "{theme}/{key}");
            let rgb = u32::from_str_radix(hex, 16).unwrap();
            let expected =
                slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
            assert_eq!(actual, expected, "{theme} {key}");
        }
    }
}

#[test]
fn same_window_delayed_publication_cannot_roll_back_mounted_progress() {
    let (mut owner, mut view) = fixture("en-US");
    let first = owner.view().unwrap();
    let stale = PopupView {
        generation: first.generation,
        publication_revision: first.publication_revision,
        invitation_revision: first.invitation_revision,
        width: first.width,
        height: first.height,
        body: PopupBody::Remind {
            version: Some("v2"),
            current_version: Some("v1"),
        },
        close_action: first.close_action,
        row_actions: first.row_actions,
    };
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::progress(32, Some(2048), None),
    );
    assert_eq!(
        view.apply_frame(DisplayFrame::project(&stale, "ru", true)),
        Refresh::StalePublication
    );
    assert_eq!(view.window().get_model().detail, "2.00 KB");
    assert_eq!(view.window().window().size().height, 116);
}

#[test]
fn native_gestures_carry_the_displayed_publication_to_the_same_action_owner() {
    use polaris_updater::popup::action::{admit_popup_action, PopupActionRejection};

    let (mut owner, mut view) = fixture("en-US");
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = received.clone();
    view.on_action(move |request| sink.borrow_mut().push(request));

    button(&view, "Update").mock_single_click(PointerEventButton::Left);
    let first = received.borrow_mut().remove(0);
    assert_eq!(
        admit_popup_action(Some(&owner), first)
            .unwrap()
            .version
            .as_deref(),
        Some("v2")
    );

    // Same phase, same button, different invitation: the delayed old click
    // must not be interpreted as consent to the new version.
    stage(&mut owner, &mut view, UpdatePopupState::remind("v3", "v1"));
    assert_eq!(
        admit_popup_action(Some(&owner), first),
        Err(PopupActionRejection::StalePublication)
    );
    button(&view, "Update").mock_single_click(PointerEventButton::Left);
    let second = received.borrow_mut().remove(0);
    assert_eq!(
        admit_popup_action(Some(&owner), second)
            .unwrap()
            .version
            .as_deref(),
        Some("v3")
    );

    view.window()
        .window()
        .dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
    let escape = received.borrow_mut().remove(0);
    stage(
        &mut owner,
        &mut view,
        UpdatePopupState::progress(2, None, None),
    );
    assert_eq!(
        admit_popup_action(Some(&owner), escape).unwrap().action,
        PopupAction::Close
    );
    let mut reopened = PopupSession::new(NoTransport);
    let _ = reopened.seed(UpdatePopupState::remind("v4", "v1"));
    assert_eq!(
        admit_popup_action(Some(&reopened), escape),
        Err(PopupActionRejection::StaleWindow)
    );
}
