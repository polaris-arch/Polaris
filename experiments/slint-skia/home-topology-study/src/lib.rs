//! Isolated CompactTopology binding. The aggregate producer, request owner,
//! privacy choice and routing state stay outside the renderer.
pub mod receipt;
slint::include_modules!();
pub mod binding;

#[cfg(test)]
mod receipt_tests;

#[cfg(test)]
mod checks {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
    use slint::{
        platform::{Key, PointerEventButton, WindowEvent},
        ComponentHandle, LogicalPosition, PhysicalSize,
    };

    use super::{StudyPhase, TopologyStudy};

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
    fn actual_compact_component_consumes_the_verified_rust_receipt() {
        use crate::{
            binding,
            receipt::{project, Availability, Receipt},
            receipt_tests::{request, sample},
        };
        use polaris_stats_engine::project_connections_topology;
        use std::{cell::RefCell, rc::Rc};

        let app = fixture(1, 390, 420);
        let expected = request("", 4);
        let entries = [
            sample("docs.example.test", "Direct"),
            sample("docs.example.test", "Block"),
            sample("docs.example.test", "SG · Fixture"),
            sample("other.example.test", "Direct"),
            sample("", "Direct"),
        ];
        let aggregate = project_connections_topology(&entries, "", 10, 4);
        let reply = Receipt {
            request: expected,
            aggregate: Some(&aggregate),
        };
        let vm = Rc::new(RefCell::new(
            project(Availability::Awaiting(expected), Some(reply), None).unwrap(),
        ));
        app.set_typed_receipt_enabled(true);
        assert_eq!(app.get_receipt().phase, StudyPhase::Loading);
        assert!(labeled(&app, "Fetching status...").is_some());
        assert_eq!(app.get_visible_host_count(), 0);
        app.set_receipt(binding::model(&vm.borrow()));
        assert_eq!(app.get_receipt().total, 5);
        assert_eq!(app.get_visible_host_count(), 2);
        assert_eq!(button_count(&app), 2);
        assert!(labeled(&app, "docs.example.test · 3").is_some());
        assert!(labeled(&app, "Blocked · 1").is_none());
        // The old fixture's rows must not leak into the Rust-fed study.
        assert!(labeled(&app, "assets.example.net · 4").is_none());

        let weak = app.as_weak();
        let selected = vm.clone();
        app.on_typed_inspect_requested(move |id| {
            let mut state = selected.borrow_mut();
            if state.toggle_inspection(id.as_str()) {
                weak.unwrap().set_receipt(binding::model(&state));
            }
        });
        labeled(&app, "docs.example.test · 3")
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
        for route in ["SG · Fixture · 1", "Direct · 1", "Blocked · 1"] {
            assert!(labeled(&app, route).is_some(), "missing {route}");
        }
        assert_eq!(app.get_receipt().selected_id, "host:docs.example.test");

        let hidden = project(Availability::Hidden, Some(reply), None).unwrap();
        app.set_receipt(binding::model(&hidden));
        assert_eq!(app.get_visible_host_count(), 0);
        assert_eq!(button_count(&app), 0);
        assert!(labeled(&app, "Blocked · 1").is_none());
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
