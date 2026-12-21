//! Tests of the actual Slint component. Synthetic clicks through the Slint
//! testing backend, not OS input, desktop window or Core acceptance.
#[cfg(test)]
mod checks {
    use i_slint_backend_testing::{ElementHandle, ElementQuery};
    use slint::{
        platform::{Key, PointerEventButton, WindowEvent},
        ComponentHandle, LogicalPosition, PhysicalSize,
    };
    use std::{cell::Cell, rc::Rc};

    slint::include_modules!();
    mod binding {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../application-ui/slint_home.rs"
        ));
    }

    fn set_up(lang: i32, w: u32) -> Dashboard {
        i_slint_backend_testing::init_no_event_loop();
        let app = Dashboard::new().unwrap();
        app.set_language(lang);
        app.window().set_size(PhysicalSize::new(w, 515));
        app.show().unwrap();
        app
    }

    fn buttons(app: &Dashboard) -> Vec<ElementHandle> {
        ElementQuery::from_root(app)
            .match_predicate(|element| {
                element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
            })
            .find_all()
    }

    fn labeled(app: &Dashboard, label: &str) -> ElementHandle {
        ElementQuery::from_root(app)
            .match_accessible_label(label)
            .find_first()
            .unwrap_or_else(|| panic!("missing {label}"))
    }

    #[test]
    fn pending_hidden_means_no_action_nodes() {
        let app = set_up(1, 1060);
        assert!(buttons(&app).is_empty());
        app.set_pending(true);
        assert_eq!(buttons(&app).len(), 2);
        app.set_pending(false);
        assert!(buttons(&app).is_empty());
    }

    #[test]
    fn pointer_keyboard_and_accessibility_use_the_intended_callbacks() {
        let app = set_up(1, 1060);
        app.set_pending(true);
        let apply = Rc::new(Cell::new(0));
        let reset = Rc::new(Cell::new(0));
        let a = apply.clone();
        let r = reset.clone();
        app.on_apply_requested(move || a.set(a.get() + 1));
        app.on_reset_requested(move || r.set(r.get() + 1));
        let apply_button = labeled(&app, "Apply Now");
        let reset_button = labeled(&app, "Reset");
        assert!(reset_button.absolute_position().x < apply_button.absolute_position().x);
        let origin = apply_button.absolute_position();
        let size = apply_button.size();
        let window = app.window().size();
        assert!(
            origin.x >= 0.0
                && origin.y >= 0.0
                && size.width > 0.0
                && size.height > 0.0
                && origin.x + size.width <= window.width as f32
                && origin.y + size.height <= window.height as f32,
            "Apply hit target outside the test viewport: {origin:?} {size:?} {window:?}"
        );
        apply_button.mock_single_click(PointerEventButton::Left);
        assert_eq!((apply.get(), reset.get()), (1, 0));
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        assert_eq!((apply.get(), reset.get()), (2, 0));
        reset_button.invoke_accessible_default_action();
        assert_eq!((apply.get(), reset.get()), (2, 1));
    }

    #[test]
    fn observed_exit_respects_running_state_and_never_shows_fixture_live() {
        let app = set_up(1, 1060);
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        app.set_exit_value("Fixture only".into());
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Named("stale config".into()));
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Fixture only"));
        assert!(!has_label("stale config"));

        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 2,
                pid: 6,
                started_at: 1,
            }),
            ExitLabel::Named("Confirmed outlet".into()),
        );
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Confirmed outlet"));
        assert!(!has_label("Fixture only"));

        state.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Confirmed outlet"));
        app.set_fixture(true);
        assert!(has_label("Fixture only"));
    }

    #[test]
    fn narrow_phone_does_not_expand_the_viewport() {
        let app = set_up(4, 390);
        app.window().set_size(PhysicalSize::new(390, 844));
        app.set_pending(true);
        assert_eq!(app.window().size().width, 390);
        for button in buttons(&app) {
            let p = button.absolute_position();
            assert!(p.x >= 0.0 && p.x + button.size().width <= 390.0);
        }
    }

    #[test]
    fn short_landscape_can_scroll_until_apply_is_reachable() {
        let app = set_up(1, 923);
        app.window().set_size(PhysicalSize::new(923, 390));
        app.set_pending(true);
        assert_eq!(app.window().size().height, 390);
        // Off-screen actions are not focusable via the test tree until scrolled into view.
        assert!(buttons(&app).is_empty());
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(475.0, 220.0),
            delta_x: 0.0,
            delta_y: -155.0,
        });
        let button = labeled(&app, "Apply Now");
        let after = button.absolute_position().y;
        assert!(
            after >= 0.0 && after + button.size().height <= 390.0,
            "{after}"
        );

        let applied = Rc::new(Cell::new(false));
        let callback = applied.clone();
        app.on_apply_requested(move || callback.set(true));
        button.mock_single_click(PointerEventButton::Left);
        assert!(applied.get());
    }

    #[test]
    fn narrow_persian_controls_are_mirrored_and_fit_inside_the_window() {
        let app = set_up(4, 448);
        app.set_dark(true);
        app.set_pending(true);
        let apply = labeled(&app, "همین حالا اعمال کن");
        let reset = labeled(&app, "بازنشانی");
        let x_apply = apply.absolute_position().x;
        let x_reset = reset.absolute_position().x;
        assert!(0.0 <= x_apply && x_apply + apply.size().width <= x_reset);
        assert!(x_reset + reset.size().width <= 448.0);
    }

    #[test]
    fn motion_is_opt_in_and_does_not_delay_committed_state() {
        i_slint_backend_testing::init_no_event_loop();
        let app = MotionStudy::new().unwrap();
        assert!(app.get_reduced_motion());
        assert_eq!(app.get_page_motion(), 0);
        assert_eq!(app.get_disclosure_motion(), 0);
        assert_eq!(app.get_receipt_motion(), 0);
        app.set_reduced_motion(false);
        assert_eq!(app.get_page_motion(), 160);
        app.invoke_commit_page(1);
        assert_eq!(app.get_page(), 1);
        app.invoke_commit_disclosure(true);
        assert!(app.get_disclosure_open());
        app.invoke_begin_submission(10);
        assert_eq!(app.get_status_text(), "等待回执");
        app.invoke_resolve_submission(9, true);
        assert_eq!(app.get_status_text(), "等待回执");
        app.invoke_resolve_submission(10, true);
        assert_eq!(app.get_status_text(), "已确认");
        app.set_reduced_motion(true);
        assert_eq!(app.get_receipt_motion(), 0);
        assert_eq!(app.get_status_text(), "已确认");
    }
}
