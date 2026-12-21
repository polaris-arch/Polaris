//! In-process Slint tests; no devices, configuration, or real traffic.
#[cfg(test)]
mod checks {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
    use slint::{
        platform::{Key, PointerEventButton, WindowEvent},
        ComponentHandle, LogicalPosition, PhysicalSize,
    };

    slint::include_modules!();

    fn fixture(locale: i32, w: u32, h: u32) -> TopologyStudy {
        i_slint_backend_testing::init_no_event_loop();
        let app = TopologyStudy::new().unwrap();
        app.set_locale(locale);
        app.window().set_size(PhysicalSize::new(w, h));
        app.show().unwrap();
        app
    }

    fn labeled(app: &TopologyStudy, text: &str) -> Option<ElementHandle> {
        ElementQuery::from_root(app)
            .match_accessible_label(text)
            .find_first()
    }

    fn button_count(app: &TopologyStudy) -> usize {
        ElementQuery::from_root(app)
            .match_accessible_role(AccessibleRole::Button)
            .find_all()
            .len()
    }

    #[test]
    fn activity_rows_keep_their_outbound_identity_and_ignore_aggregate_clicks() {
        let app = fixture(1, 390, 420);
        let route = labeled(&app, "SG · Polaris Relay · 5").unwrap();
        let direct = labeled(&app, "Direct · 3").unwrap();
        let blocked = labeled(&app, "Blocked · 1").unwrap();
        assert!(route.absolute_position().y + route.size().height <= direct.absolute_position().y);
        assert!(
            direct.absolute_position().y + direct.size().height <= blocked.absolute_position().y
        );

        assert_eq!(button_count(&app), 3);
        assert_eq!(
            labeled(&app, "Others · 2").unwrap().accessible_role(),
            Some(AccessibleRole::Text)
        );
        let asset = labeled(&app, "assets.example.net · 4").unwrap();
        asset.mock_single_click(PointerEventButton::Left);
        assert_eq!(app.get_selected_id(), "host:assets");
        assert!(labeled(&app, "Blocked · 1").is_none());
        assert!(labeled(&app, "Direct · 4").is_some());
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        assert!(app.get_selected_id().is_empty());
        assert!(labeled(&app, "Direct · 4").is_none());
    }

    #[test]
    fn confirmed_empty_and_no_match_do_not_masquerade_as_loading_or_stopped() {
        let app = fixture(1, 360, 400);
        for (phase, spoken) in [
            (StudyPhase::Stopped, "Proxy stopped"),
            (StudyPhase::Loading, "Fetching status..."),
            (StudyPhase::Empty, "No active connections"),
            (StudyPhase::NoMatch, "No matches"),
            (StudyPhase::Hidden, ""),
        ] {
            app.set_phase(phase);
            assert_eq!(app.get_visible_host_count(), 0);
            assert_eq!(button_count(&app), 0);
            assert!(labeled(&app, "Blocked · 1").is_none());
            if !spoken.is_empty() {
                assert!(labeled(&app, spoken).is_some(), "missing {spoken}");
            }
        }
    }

    #[test]
    fn rtl_split_keeps_routes_inside_logical_viewport() {
        let app = fixture(4, 340, 380);
        assert_eq!(app.window().size().width, 340);
        for label in ["SG · Polaris Relay · 5", "مستقیم · 3", "مسدود · 1"] {
            let item = labeled(&app, label).unwrap();
            let p = item.absolute_position();
            assert!(p.x >= 0.0 && p.x + item.size().width <= 340.0);
        }
    }

    #[test]
    fn short_pane_scroll_preserves_single_expanded_host() {
        let app = fixture(1, 510, 245);
        assert_eq!(app.get_selected_id(), "host:docs");
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(250.0, 140.0),
            delta_x: 0.0,
            delta_y: -320.0,
        });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(250));
        let aggregate = labeled(&app, "Others · 2").unwrap();
        let point = aggregate.absolute_position();
        assert!(point.y >= 65.0 && point.y + aggregate.size().height <= 233.0);
        assert_eq!(app.get_selected_id(), "host:docs");
        assert_eq!(app.window().size().height, 245);
    }

    #[test]
    fn baseline_narrow_fallback_has_no_added_disclosure_actions() {
        let app = fixture(1, 390, 420);
        app.set_improved(false);
        assert_eq!(app.get_visible_host_count(), 4);
        assert_eq!(button_count(&app), 0);
        assert!(labeled(&app, "Blocked · 1").is_none());
        assert!(labeled(&app, "assets.example.net · 4").is_some());
    }
}
