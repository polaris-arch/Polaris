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

    mod core_management_binding {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../application-ui/slint_core_management.rs"
        ));
    }

    #[test]
    fn core_management_panel_renders_owned_readouts_without_actions() {
        use i_slint_backend_testing::AccessibleRole;
        use polaris_application_ui::{
            core_management_panel::{project, ConnectionCountReceipt},
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, RateSample,
        };

        i_slint_backend_testing::init_no_event_loop();
        let panel = CoreManagementPanelFixture::new().unwrap();
        panel.window().set_size(PhysicalSize::new(285, 185));
        panel.show().unwrap();

        let group = |label| {
            let mut groups = ElementQuery::from_root(&panel)
                .match_accessible_role(AccessibleRole::Groupbox)
                .match_accessible_label(label)
                .find_all();
            assert_eq!(groups.len(), 1);
            groups.pop().unwrap()
        };
        let text = |group: &ElementHandle, label: &str| {
            let mut matches = group
                .query_descendants()
                .match_accessible_role(AccessibleRole::Text)
                .match_accessible_label(label)
                .find_all();
            assert_eq!(matches.len(), 1, "expected one readout {label}");
            let value = matches.pop().unwrap();
            assert!(value.size().width > 0.0);
        };
        let set = |home: &HomeApplicationState, now_ms, count| {
            panel.set_panel(core_management_binding::model(&project(
                home, now_ms, count,
            )));
        };

        let mut home = HomeApplicationState::default();
        let run = CoreRun {
            generation: 4,
            pid: 8,
            started_at: 1,
        };
        let count = |active| Some(ConnectionCountReceipt { run, active });
        set(&home, 1_000, count(23));
        let card = || group("sing-box Core");
        text(&card(), "Fetching status...");
        text(&card(), "Connections —");

        home.observe_core(CorePhase::Running(run), ExitLabel::Direct);
        set(&home, 1_000, None);
        text(&card(), "Connected");
        text(&card(), "Upload —");
        text(&card(), "Download —");
        text(&card(), "Connections —");

        home.observe_rates(RateSample {
            generation: run.generation,
            observed_at_ms: 1_000,
            measured: Some((0, 1024)),
        });
        set(&home, 1_000, count(0));
        text(&card(), "Upload 0 B/s");
        text(&card(), "Download 1.00 KB/s");
        text(&card(), "Connections 0");

        set(&home, 1_000, count(23));
        text(&card(), "Connections 23");
        set(&home, 3_001, None);
        text(&card(), "Upload —");
        text(&card(), "Download —");
        text(&card(), "Connections —");

        let replaced = CoreRun { pid: 9, ..run };
        home.observe_core(CorePhase::Running(replaced), ExitLabel::Direct);
        set(&home, 1_000, count(23));
        text(&card(), "Connections —");
        text(&card(), "Upload —");
        home.observe_core_status(CorePhase::Running(replaced), ExitLabel::Direct, true);
        set(
            &home,
            1_000,
            Some(ConnectionCountReceipt {
                run: replaced,
                active: 123,
            }),
        );
        text(&card(), "Waiting for network");
        text(&card(), "Connections —");

        home.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        set(&home, 1_000, count(0));
        text(&card(), "Proxy unavailable");
        text(&card(), "Connections —");

        panel.set_dark(true);
        panel.set_language(4);
        home.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        set(&home, 1_000, count(0));
        let rtl = group("هسته sing-box");
        text(&rtl, "قطع");
        text(&rtl, "اتصالات —");
        text(&rtl, "ارسال —");
        text(&rtl, "دریافت —");
        assert!(ElementQuery::from_root(&panel)
            .match_accessible_role(AccessibleRole::Button)
            .find_all()
            .is_empty());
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
    fn current_exit_names_a_read_only_group_around_the_actual_route() {
        use i_slint_backend_testing::AccessibleRole;
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};

        let app = set_up(1, 390);
        let route_group = |label: &str| {
            let candidates = ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Groupbox)
                .match_accessible_label(label)
                .find_all();
            assert_eq!(candidates.len(), 1, "expected one named current exit group for {label}");
            candidates.into_iter().next().unwrap()
        };
        let contains = |group: &ElementHandle, name: &str| {
            group.query_descendants()
                .match_accessible_role(AccessibleRole::Text)
                .match_accessible_label(name)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        app.set_home(binding::model(&state.view()));
        let group = route_group("Exit Node");
        assert!(contains(&group, "—"));
        assert!(!contains(&group, "Exit Node"), "do not speak the heading twice");
        let original_bounds = (group.absolute_position(), group.size());

        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Direct);
        app.set_home(binding::model(&state.view()));
        assert!(contains(&route_group("Exit Node"), "Direct"));

        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        app.set_home(binding::model(&state.view()));
        assert!(contains(&route_group("Exit Node"), "—"));
        assert!(!contains(&route_group("Exit Node"), "Direct"));

        state.observe_core(
            CorePhase::Running(CoreRun { generation: 8, pid: 11, started_at: 1 }),
            ExitLabel::Named("Office route".into()),
        );
        app.set_home(binding::model(&state.view()));
        let group = route_group("Exit Node");
        assert!(contains(&group, "Office route"));
        assert_eq!((group.absolute_position(), group.size()), original_bounds);
        app.set_language(4);
        let group = route_group("نود خروجی");
        assert!(contains(&group, "Office route"));
        assert!(!contains(&group, "نود خروجی"), "do not speak the RTL heading twice");
        assert!(buttons(&app).is_empty());
    }

    #[test]
    fn home_traffic_rates_have_localized_direction_labels_without_button_roles() {
        use i_slint_backend_testing::AccessibleRole;
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };

        let app = set_up(1, 390);
        let role = |label: &str| {
            let matches = ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_all();
            assert_eq!(matches.len(), 1, "one labeled rate for {label}");
            assert_eq!(matches[0].accessible_role(), Some(AccessibleRole::Text));
            assert!(matches[0].size().width > 0.0);
        };
        let mut state = HomeApplicationState::default();
        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 8,
                pid: 11,
                started_at: 1,
            }),
            ExitLabel::Direct,
        );
        state.observe_rates(RateSample {
            generation: 8,
            observed_at_ms: 1_000,
            measured: Some((1_048_576, 0)),
        });
        let mut cursor = HomeViewCursor::default();
        app.set_home(binding::model(&state.view_since_at(&mut cursor, 1_000).unwrap()));
        let languages = [
            (0, "下载", "上传"),
            (1, "Download", "Upload"),
            (2, "下載", "上傳"),
            (3, "Загрузка", "Отдача"),
            (4, "دریافت", "ارسال"),
        ];

        for (language, down, up) in languages {
            app.set_language(language);
            role(&format!("{down} 0 B/s"));
            role(&format!("{up} 1.00 MB/s"));
        }

        app.set_home(binding::model(&state.view_since_at(&mut cursor, 3_001).unwrap()));
        for (language, down, up) in languages {
            app.set_language(language);
            role(&format!("{down} —"));
            role(&format!("{up} —"));
        }
        assert!(buttons(&app).is_empty());
    }

    #[test]
    fn release_rail_settings_shows_language_and_theme_without_edit_controls() {
        let app = set_up(1, 1060);
        app.set_settings_enabled(true);
        let dark_before = app.get_dark();
        app.set_appearance(AppearanceModel {
            available: true,
            saved_language: "繁體中文".into(),
            theme: AppearanceTheme::Dark,
        });
        labeled(&app, "Settings").mock_single_click(PointerEventButton::Left);
        assert!(labeled(&app, "Appearance").size().width > 0.0);
        assert!(labeled(&app, "Language: 繁體中文").size().width > 0.0);
        assert!(labeled(&app, "Theme: Dark").size().width > 0.0);
        assert_eq!(
            buttons(&app).len(),
            3,
            "only Home, Settings and About can act"
        );
        assert_eq!(
            app.get_dark(),
            dark_before,
            "read-only labels don't change the window palette"
        );
        labeled(&app, "Home").invoke_accessible_default_action();
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Appearance")
            .find_first()
            .is_none());
    }

    #[test]
    fn unreadable_settings_are_not_system_defaults_and_compact_rtl_can_return() {
        let app = set_up(4, 400);
        app.set_settings_enabled(true);
        labeled(&app, "تنظیمات").invoke_accessible_default_action();
        labeled(&app, "زبان: —");
        labeled(&app, "پوسته: —");
        app.set_appearance(AppearanceModel {
            available: true,
            saved_language: "".into(),
            theme: AppearanceTheme::System,
        });
        labeled(&app, "زبان: سیستم");
        labeled(&app, "پوسته: سیستم");
        assert_eq!(buttons(&app).len(), 2);
        let home = labeled(&app, "خانه");
        assert!(
            home.absolute_position().x < 100.0,
            "RTL return belongs at left"
        );
        home.mock_single_click(PointerEventButton::Left);
        labeled(&app, "تنظیمات");
    }

    #[test]
    fn late_settings_navigation_cannot_reopen_disabled_page_or_fixture() {
        let app = set_up(1, 1060);
        let shows_settings = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Appearance")
                .find_first()
                .is_some()
        };
        app.set_settings_enabled(true);
        app.invoke_show_settings(true);
        assert!(shows_settings());
        app.set_settings_enabled(false);
        assert!(
            !shows_settings(),
            "removing availability immediately restores Home"
        );
        app.invoke_show_settings(true);
        assert!(
            !shows_settings(),
            "late intent must not reopen a disabled route"
        );
        app.set_settings_enabled(true);
        assert!(
            !shows_settings(),
            "old intent must not reopen on reenabling"
        );
        app.invoke_show_settings(true);
        assert!(shows_settings());
        app.set_fixture(true);
        app.invoke_show_settings(true);
        assert!(
            !shows_settings(),
            "a fixture never exposes the live Settings page"
        );
        app.set_fixture(false);
        assert!(!shows_settings());
    }

    #[test]
    fn wide_rtl_uses_the_right_desktop_rail_and_can_return_home() {
        let app = set_up(4, 1060);
        app.set_settings_enabled(true);
        let settings = labeled(&app, "تنظیمات");
        assert!(settings.absolute_position().x > 850.0);
        settings.invoke_accessible_default_action();
        labeled(&app, "ظاهر");
        let home = labeled(&app, "خانه");
        assert!(home.absolute_position().x > 850.0);
        home.invoke_accessible_default_action();
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("ظاهر")
            .find_first()
            .is_none());
    }

    #[test]
    fn about_credits_original_slint_widget_and_uses_bundled_identity_only() {
        let app = set_up(1, 360);
        app.set_settings_enabled(true);
        app.set_dark(true);
        app.invoke_show_about(true); // Home cannot open a hidden Settings child.
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("#MadeWithSlint")
            .find_first()
            .is_none());
        labeled(&app, "Settings").invoke_accessible_default_action();
        labeled(&app, "About").mock_single_click(PointerEventButton::Left);
        let credit = labeled(&app, "#MadeWithSlint");
        let origin = credit.absolute_position();
        let size = credit.size();
        assert!(origin.x >= 0.0 && origin.x + size.width <= 360.0 && size.height > 0.0);
        labeled(&app, "sing-box Core · Bundled Version: —");
        app.set_bundled_core("v1.15.0-polaris-alpha.16.18".into());
        labeled(
            &app,
            "sing-box Core · Bundled Version: v1.15.0-polaris-alpha.16.18",
        );
        let display = labeled(&app, "Display");
        display.invoke_accessible_default_action();
        labeled(&app, "Appearance");
        labeled(&app, "Home").invoke_accessible_default_action();
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("#MadeWithSlint")
            .find_first()
            .is_none());
    }

    #[test]
    fn pending_hidden_means_no_action_nodes() {
        let app = set_up(1, 1060);
        app.set_fixture(true);
        assert!(buttons(&app).is_empty());
        app.set_pending(true);
        assert_eq!(buttons(&app).len(), 2);
        app.set_pending(false);
        assert!(buttons(&app).is_empty());
    }

    #[test]
    fn pointer_keyboard_and_accessibility_use_the_intended_callbacks() {
        let app = set_up(1, 1060);
        app.set_fixture(true);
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
    fn real_pending_receipts_update_the_existing_strip_without_exposing_fixture_actions() {
        use polaris_application_ui::{HomeApplicationState, PendingApplication};

        let app = set_up(1, 1060);
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let apply = Rc::new(Cell::new(0));
        let calls = apply.clone();
        app.on_apply_requested(move || calls.set(calls.get() + 1));
        app.set_pending(true); // Synthetic bits are not live observations.
        assert!(buttons(&app).is_empty());
        assert!(!has_label("1 pending change(s)"));

        let mut state = HomeApplicationState::default();
        for (receipt, title) in [
            (PendingApplication::SavedNodes(3), "3 pending change(s)"),
            (PendingApplication::SavedConfig, "Config change pending"),
            (
                PendingApplication::NativeRetirement,
                "Old network entry closure is unconfirmed",
            ),
            (
                PendingApplication::Unconfirmed,
                "Pending details could not be confirmed.",
            ),
        ] {
            state.observe_pending(receipt);
            app.set_home(binding::model(&state.view()));
            assert!(has_label(title), "missing live label: {title}");
            assert!(buttons(&app).is_empty());
        }
        state.observe_pending(PendingApplication::Hidden);
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Pending details could not be confirmed."));
        assert!(buttons(&app).is_empty());
        assert_eq!(apply.get(), 0);

        app.set_fixture(true);
        assert!(has_label("1 pending change(s)"));
        assert_eq!(buttons(&app).len(), 2);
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
    fn saved_caption_reaches_existing_home_exit_only_when_confirmed_stopped() {
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};
        let app = set_up(1, 1060);
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Named("old runtime".into()));
        state.observe_saved_stopped_exit(ExitLabel::Named("香港 02".into()));
        app.set_home(binding::model(&state.view()));
        assert!(has_label("香港 02") && has_label("Disconnected"));
        assert!(!has_label("old runtime"));

        state.observe_saved_stopped_exit(ExitLabel::Direct);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Direct"));
        assert!(!has_label("Direct (No Chain)"));
        state.observe_saved_stopped_exit(ExitLabel::Blocked);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Blocked"));

        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("late saved".into()));
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Blocked") && !has_label("late saved"));

        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 5,
                pid: 7,
                started_at: 9,
            }),
            ExitLabel::Direct,
        );
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Direct (No Chain)"));
        assert!(!has_label("Disconnected"));
    }

    #[test]
    fn replaced_running_exit_epoch_does_not_reset_the_mounted_traffic_card() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, PendingApplication,
            RateSample,
        };
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        let app = set_up(1, 1060);
        let run = CoreRun {
            generation: 8,
            pid: 11,
            started_at: 1,
        };
        let publish = |state: &mut HomeApplicationState, cursor: &mut HomeViewCursor, generation| {
            // In the desktop surface these calls run before updating the mounted Dashboard.
            state.invalidate_replaced_run(generation);
            if let Some(view) = state.view_since_at(cursor, 2_000) {
                app.set_home(binding::model(&view));
            }
        };
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        let old = Arc::new(AtomicBool::new(true));
        let previous = Arc::downgrade(&old);
        state.observe_core(CorePhase::Running(run), ExitLabel::Named("Old outlet".into()));
        state.bind_running_exit_scope(move || {
            previous
                .upgrade()
                .is_some_and(|epoch| epoch.load(Ordering::Acquire))
        });
        for (at, measured) in [(1_000, (0, 0)), (2_000, (20, 30))] {
            state.observe_rates(RateSample {
                generation: run.generation,
                observed_at_ms: at,
                measured: Some(measured),
            });
        }
        state.observe_pending(PendingApplication::SavedNodes(4));
        publish(&mut state, &mut cursor, run.generation);
        labeled(&app, "Old outlet");
        let original = app.get_home();
        assert_eq!(original.download.as_str(), "30 B/s");
        assert!(!original.download_path.is_empty());
        assert!(!original.traffic_axis_upper.is_empty());
        assert_eq!((original.pending_kind, original.pending_nodes), (1, 4));

        // Keep the old epoch allocated to exercise retirement, not only dropped pointers.
        old.store(false, Ordering::Release);
        publish(&mut state, &mut cursor, run.generation);
        assert!(!has_label("Old outlet"));
        let retired = app.get_home();
        assert_eq!((retired.exit_kind, retired.exit_name.as_str()), (0, ""));
        assert_eq!(retired.phase, original.phase);
        assert_eq!(retired.upload, original.upload);
        assert_eq!(retired.download, original.download);
        assert_eq!(retired.upload_path, original.upload_path);
        assert_eq!(retired.download_path, original.download_path);
        assert_eq!(retired.traffic_axis_upper, original.traffic_axis_upper);
        assert_eq!((retired.pending_kind, retired.pending_nodes), (1, 4));

        let new = Arc::new(AtomicBool::new(true));
        let replacement = Arc::downgrade(&new);
        state.observe_core(CorePhase::Running(run), ExitLabel::Named("New outlet".into()));
        state.bind_running_exit_scope(move || {
            replacement
                .upgrade()
                .is_some_and(|epoch| epoch.load(Ordering::Acquire))
        });
        publish(&mut state, &mut cursor, run.generation);
        labeled(&app, "New outlet");
        assert_eq!(app.get_home().download_path, original.download_path);

        // A replacement Core is not inferred from the stamp; old rates must now disappear.
        publish(&mut state, &mut cursor, run.generation + 1);
        let replaced = app.get_home();
        assert!(!has_label("New outlet"));
        assert_eq!(replaced.phase, 0);
        assert_eq!(replaced.download.as_str(), "—");
        assert!(replaced.download_path.is_empty() && replaced.traffic_axis_upper.is_empty());
        assert_eq!((replaced.pending_kind, replaced.pending_nodes), (1, 4));
        assert!(!old.load(Ordering::Acquire) && new.load(Ordering::Acquire));
    }

    #[test]
    fn stopped_fault_updates_only_existing_home_footer_and_recovery_clears_it() {
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeStoppedFault};
        let app = set_up(1, 1060);
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("Saved outlet".into()));
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Proxy unavailable") && has_label("Saved outlet"));
        assert!(!has_label("Disconnected"));
        state.observe_stopped_fault(HomeStoppedFault::None);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Disconnected") && has_label("Saved outlet"));
        state.observe_core_status(
            CorePhase::Running(CoreRun {
                generation: 6,
                pid: 8,
                started_at: 10,
            }),
            ExitLabel::Direct,
            true,
        );
        state.observe_stopped_fault(HomeStoppedFault::Generic);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Waiting for network"));
        assert!(!has_label("Proxy unavailable"));
    }

    #[test]
    fn helper_registration_guidance_uses_only_the_existing_localized_status_footer() {
        use polaris_application_ui::{CorePhase, ExitLabel, HomeApplicationState, HomeStoppedFault};

        let app = set_up(0, 360);
        let status = || {
            ElementHandle::find_by_element_id(&app, "Dashboard::status-label")
                .next()
                .expect("existing footer")
        };
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        state.observe_stopped_fault(HomeStoppedFault::HelperRegistration);
        let before = status().size();
        for (lang, message) in [
            (0, "助手登记失败，请用原账户正常重开。"),
            (1, "Helper registration failed. Reopen as original user."),
            (2, "助手登記失敗，請用原帳號正常重開。"),
            (3, "Помощник: откройте под прежним аккаунтом."),
            (4, "ثبت یاور ناموفق بود؛ با حساب اصلی دوباره باز کنید."),
        ] {
            app.set_language(lang);
            app.set_home(binding::model(&state.view()));
            labeled(&app, message);
            assert_eq!(status().size(), before);
            assert!(buttons(&app).is_empty(), "no fake Helper or Settings action");
        }
        app.set_language(1);
        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        state.observe_stopped_fault(HomeStoppedFault::HelperRegistration);
        app.set_home(binding::model(&state.view()));
        labeled(&app, "Starting");
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        app.set_home(binding::model(&state.view()));
        labeled(&app, "Disconnected");
    }

    #[test]
    fn shared_home_cards_can_use_separate_qualified_panes_without_new_state() {
        use polaris_application_ui::home_adaptive::{
            plan, Arrangement, Card, Geometry, Placement, Plan, SafeArea, SafePane,
        };
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, RateSample,
        };

        i_slint_backend_testing::init_no_event_loop();
        let window = HomeCardsInSafePanes::new().unwrap();
        window.window().set_size(PhysicalSize::new(740, 420));
        window.show().unwrap();
        let panes = [
            SafePane {
                id: 1,
                area: SafeArea {
                    inline: 330.0,
                    block: 380.0,
                },
            },
            SafePane {
                id: 2,
                area: SafeArea {
                    inline: 340.0,
                    block: 380.0,
                },
            },
        ];
        let geometry = Geometry::Book {
            panes,
            qualified_outer_tracks: true,
        };
        let Plan::Ready { lanes, .. } = plan(geometry, 16.0, 12.0, Arrangement::Inactive).unwrap()
        else {
            panic!("qualified fold must have Home lanes");
        };
        let pane_for = |card| {
            let lane = lanes
                .iter()
                .find(|lane| lane.cards.contains(&card))
                .unwrap();
            let Placement::Pane { id } = lane.placement else {
                panic!("a qualified fold card must not straddle the fold");
            };
            match id {
                1 => PaneSlot {
                    left: 14.0,
                    span: panes[0].area.inline,
                },
                2 => PaneSlot {
                    left: 370.0,
                    span: panes[1].area.inline,
                },
                _ => panic!("unknown safe pane"),
            }
        };
        window.set_exit(pane_for(Card::Current));
        window.set_trend(pane_for(Card::TrafficChart));
        let mut state = HomeApplicationState::default();
        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 8,
                pid: 11,
                started_at: 1,
            }),
            ExitLabel::Named("已确认出口".into()),
        );
        for at in [1_000, 2_000] {
            state.observe_rates(RateSample {
                generation: 8,
                observed_at_ms: at,
                measured: Some((0, 0)),
            });
        }
        let mut cursor = polaris_application_ui::HomeViewCursor::default();
        window.set_home(binding::model(
            &state.view_since_at(&mut cursor, 2_000).unwrap(),
        ));
        let exit = ElementQuery::from_root(&window)
            .match_accessible_label("已确认出口")
            .find_first()
            .expect("typed receipt was rendered by the shared exit card");
        let chart =
            ElementHandle::find_by_element_id(&window, "HomeTrafficTrendCard::actual-download")
                .next()
                .expect("measured zero has a real path, not an empty card");
        let right = |item: &ElementHandle| item.absolute_position().x + item.size().width;
        assert!(exit.absolute_position().x >= 14.0 && right(&exit) <= 344.0);
        assert!(chart.absolute_position().x >= 370.0 && right(&chart) <= 710.0);

        // Apply one new Rust model to both cards; no redraw-side copy or
        // fixture label is allowed to keep old data after stopped.
        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        window.set_home(binding::model(
            &state.view_since_at(&mut cursor, 2_001).unwrap(),
        ));
        assert!(ElementQuery::from_root(&window)
            .match_accessible_label("已确认出口")
            .find_first()
            .is_none());
        assert!(ElementHandle::find_by_element_id(
            &window,
            "HomeTrafficTrendCard::actual-download"
        )
        .next()
        .is_none());
        assert!(ElementQuery::from_root(&window)
            .match_accessible_label("暂无采样")
            .find_first()
            .is_some());
    }

    #[test]
    fn flow_draws_live_paths_without_consuming_fixture_and_breaks_on_reprime() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };

        let app = set_up(1, 1060);
        app.set_traffic_path("M 0 38 L 100 5".into());
        let exists = |id: &str| -> bool {
            ElementHandle::find_by_element_id(&app, &format!("HomeTrafficTrendCard::{id}"))
                .next()
                .is_some()
        };
        let axis_title = "Traffic Trend · Last 60 seconds · 0 B/s – 50 B/s";
        let has_axis = || {
            ElementQuery::from_root(&app)
                .match_accessible_label(axis_title)
                .find_first()
                .is_some()
        };
        assert!(!exists("fixture-trend"));
        assert!(!exists("actual-download"));
        assert!(!has_axis());

        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 8,
                pid: 11,
                started_at: 1,
            }),
            ExitLabel::Direct,
        );
        for (at, measured) in [
            (1000, Some((0, 0))),
            (2000, Some((0, 0))),
            (3000, None),
            (4000, Some((10, 20))),
            (5000, Some((15, 30))),
        ] {
            state.observe_rates(RateSample {
                generation: 8,
                observed_at_ms: at,
                measured,
            });
        }
        let view = state.view_since_at(&mut cursor, 5000).unwrap();
        assert_eq!(view.download_path.matches('M').count(), 2);
        app.set_home(binding::model(&view));
        assert!(exists("actual-download"));
        assert!(exists("actual-upload"));
        assert!(!exists("fixture-trend"));
        assert_eq!(app.get_home().download.as_str(), "30 B/s");
        assert!(has_axis());

        let stale = state.view_since_at(&mut cursor, 7001).unwrap();
        app.set_home(binding::model(&stale));
        assert!(exists("actual-download"));
        assert_eq!(app.get_home().download.as_str(), "—");
        assert!(has_axis(), "historic paths retain their scale without claiming a live rate");

        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        app.set_home(binding::model(
            &state.view_since_at(&mut cursor, 7100).unwrap(),
        ));
        assert!(!exists("actual-download"));
        assert!(!exists("actual-upload"));
        assert!(!has_axis());
        app.set_fixture(true);
        assert!(exists("fixture-trend"));
        assert!(!exists("actual-download"));
        assert!(!has_axis());
    }

    #[test]
    fn mounted_flow_uses_current_app_rate_units_for_captions_and_axis() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };

        let app = set_up(1, 390);
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        state.observe_core(
            CorePhase::Running(CoreRun {
                generation: 8,
                pid: 11,
                started_at: 1,
            }),
            ExitLabel::Direct,
        );
        for at in [1_000, 2_000] {
            state.observe_rates(RateSample {
                generation: 8,
                observed_at_ms: at,
                measured: Some((10_496, 1_048_576)),
            });
        }
        let initial = state.view_since_at(&mut cursor, 2_000).unwrap();
        app.set_home(binding::model(&initial));
        assert_eq!(app.get_home().upload.as_str(), "10.3 KB/s");
        assert_eq!(app.get_home().download.as_str(), "1.00 MB/s");
        assert_eq!(app.get_home().download_path.as_str(), initial.download_path);
        let axis = "Traffic Trend · Last 60 seconds · 0 B/s – 1.91 MB/s";
        labeled(&app, axis);

        let stale = state.view_since_at(&mut cursor, 4_001).unwrap();
        app.set_home(binding::model(&stale));
        assert_eq!(app.get_home().upload.as_str(), "—");
        assert_eq!(app.get_home().download.as_str(), "—");
        labeled(&app, axis); // Historic curve still uses its shared physical scale.
    }

    #[test]
    fn same_run_counter_rollback_drops_history_but_ordinary_reprime_retains_it() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };
        let app = set_up(1, 620);
        let mut state = HomeApplicationState::default();
        let mut cursor = HomeViewCursor::default();
        let run = CoreRun { generation: 8, pid: 11, started_at: 1 };
        state.observe_core(CorePhase::Running(run), ExitLabel::Direct);
        let receipt = |observed_at_ms, measured| RateSample {
            generation: run.generation,
            observed_at_ms,
            measured,
        };
        let publish = |state: &HomeApplicationState, cursor: &mut HomeViewCursor, now_ms| {
            app.set_home(binding::model(&state.view_since_at(cursor, now_ms).unwrap()));
        };
        for at in [2_000, 3_000] {
            state.observe_rates(receipt(at, Some((10, 10))));
        }
        publish(&state, &mut cursor, 3_000);
        assert!(!app.get_home().download_path.is_empty());
        state.observe_rates_with_discontinuity(receipt(4_000, None), true, false);
        publish(&state, &mut cursor, 4_000);
        assert_eq!(app.get_home().download.as_str(), "—");
        assert!(!app.get_home().download_path.is_empty());

        // A newer measured frame can coalesce over the actual rollback.
        state.observe_rates_with_discontinuity(receipt(5_000, Some((0, 0))), true, true);
        publish(&state, &mut cursor, 5_000);
        assert_eq!(app.get_home().download.as_str(), "0 B/s");
        assert!(app.get_home().download_path.is_empty());
        assert!(app.get_home().traffic_axis_upper.is_empty());
        labeled(&app, "No samples yet");

        state.observe_rates(receipt(6_000, Some((5, 5))));
        publish(&state, &mut cursor, 6_000);
        assert_eq!(app.get_home().download_path.as_str().matches('C').count(), 1);
        assert_eq!(app.get_home().traffic_axis_upper.as_str(), "5 B/s");
    }

    #[test]
    fn flow_empty_copy_does_not_confuse_live_zero_or_expiry_with_loading() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };

        let app = set_up(1, 1060);
        let exists = |id| {
            ElementHandle::find_by_element_id(&app, &format!("HomeTrafficTrendCard::{id}"))
                .next()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        for (dark, w) in [(false, 1060), (true, 390)] {
            let mut cursor = HomeViewCursor::default();
            app.set_dark(dark);
            app.window().set_size(PhysicalSize::new(w, 515));
            state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
            app.set_home(binding::model(
                &state.view_since_at(&mut cursor, 1_000).unwrap(),
            ));
            assert!(labeled(&app, "No samples yet").size().width > 0.0);
            assert!(!exists("actual-download"));
            assert_eq!(app.get_home().download.as_str(), "—");

            state.observe_core(
                CorePhase::Running(CoreRun {
                    generation: 8,
                    pid: 11,
                    started_at: 1,
                }),
                ExitLabel::Direct,
            );
            let zero_at = |observed_at_ms| RateSample {
                generation: 8,
                observed_at_ms,
                measured: Some((0, 0)),
            };
            state.observe_rates(zero_at(1_000));
            app.set_home(binding::model(
                &state.view_since_at(&mut cursor, 1_000).unwrap(),
            ));
            assert!(exists("flow-empty")); // One sample has a rate, but no drawn series.
            assert_eq!(app.get_home().download.as_str(), "0 B/s");
            state.observe_rates(zero_at(2_000));
            app.set_home(binding::model(
                &state.view_since_at(&mut cursor, 2_000).unwrap(),
            ));
            assert!(!exists("flow-empty"));
            assert!(exists("actual-download"));

            app.set_home(binding::model(
                &state.view_since_at(&mut cursor, 4_001).unwrap(),
            ));
            assert!(!exists("flow-empty"));
            assert!(exists("actual-download"));
            assert_eq!(app.get_home().download.as_str(), "—");
            app.set_home(binding::model(
                &state.view_since_at(&mut cursor, 62_001).unwrap(),
            ));
            assert!(exists("flow-empty"));
            assert!(!exists("actual-download"));
            assert!(labeled(&app, "No samples yet").size().width > 0.0);
        }
        for (language, label) in [
            (0, "暂无采样"),
            (2, "尚無取樣"),
            (3, "Пока нет измерений"),
            (4, "هنوز نمونه‌ای نیست"),
        ] {
            app.set_language(language);
            assert!(labeled(&app, label).size().width > 0.0);
        }
    }

    #[test]
    fn live_status_reports_confirmed_network_wait_in_the_current_language_and_recovers() {
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};

        let app = set_up(1, 1060);
        app.set_core_status("Fixture override".into());
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        let phase = CorePhase::Running(CoreRun {
            generation: 8,
            pid: 11,
            started_at: 1,
        });
        state.observe_core_status(phase, ExitLabel::Direct, true);
        app.set_home(binding::model(&state.view()));
        for (lang, label) in [
            (0, "等待网络"),
            (1, "Waiting for network"),
            (2, "等待網路"),
            (3, "Ожидание сети"),
            (4, "در انتظار شبکه"),
        ] {
            app.set_language(lang);
            assert!(has_label(label), "missing live waiting state for {lang}");
            assert!(!has_label("Fixture override"));
        }
        app.set_language(1);
        state.observe_core_status(phase, ExitLabel::Direct, false);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Connected"));
        state.observe_core_status(CorePhase::Unavailable, ExitLabel::Direct, true);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Proxy unavailable"));
        assert!(!has_label("Waiting for network"));
        app.set_fixture(true);
        assert!(has_label("Fixture override"));
    }

    #[test]
    fn narrow_phone_does_not_expand_the_viewport() {
        let app = set_up(4, 390);
        app.set_fixture(true);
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
        app.set_fixture(true);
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
        app.set_fixture(true);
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
