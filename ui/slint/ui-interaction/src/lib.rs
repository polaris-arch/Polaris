//! Tests of the actual Slint component. Synthetic clicks through the Slint
//! testing backend, not OS input, desktop window or Core acceptance.
#[cfg(test)]
use checks::{ActivityOperation, ApplicationPage, Dashboard};
#[cfg(test)]
#[path = "../../desktop-surface/src/picker_exit.rs"]
mod picker_exit;
#[cfg(test)]
#[path = "../../desktop-surface/src/window/tools.rs"]
mod tools;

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

    mod policy {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../application-ui/slint_policy.rs"
        ));
    }

    fn set_up(lang: i32, w: u32) -> Dashboard {
        i_slint_backend_testing::init_no_event_loop();
        let app = Dashboard::new().unwrap();
        app.global::<PolicyKeys>().on_step(policy::step);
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

    // On compact screens the last tab can start outside the viewport with wider fonts.
    fn scroll_row_right(app: &Dashboard, first: &ElementHandle) {
        let start = first.absolute_position();
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(start.x + 8., start.y + first.size().height / 2.),
            delta_x: -(app.window().size().width as f32),
            delta_y: 0.,
        });
    }

    // The testing backend bypasses Winit. Deliver the same pre-dispatch
    // observation and one ordinary press/release, without a focus shortcut.
    fn tool_press(app: &Dashboard, field: &str) {
        use i_slint_core::window::{PopupWindowLocation, WindowInner};
        let window = app.window();
        let inner = WindowInner::from_pub(window);
        let field = labeled(app, field);
        let pos = field.absolute_position();
        let size = field.size();

        let PopupWindowLocation::ChildWindow(origin) = inner.active_popups()[0].location else {
            panic!("expected an embedded tool panel")
        };
        let position = LogicalPosition::new(
            origin.x + pos.x + size.width / 2.,
            origin.y + pos.y + size.height / 2.,
        );
        desktop_press(app, position);
    }

    fn page_press(app: &Dashboard, target: &ElementHandle) {
        let pos = target.absolute_position();
        let size = target.size();
        desktop_press(
            app,
            LogicalPosition::new(pos.x + size.width / 2., pos.y + size.height / 2.),
        );
    }

    fn desktop_press(app: &Dashboard, position: LogicalPosition) {
        let window = app.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        super::tools::prepare_tool_press(app, position, true);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    fn search_from_tool_menu(app: &Dashboard, field: &str) {
        let window = app.window();
        let inner = i_slint_core::window::WindowInner::from_pub(window);
        assert_eq!(inner.active_popups().len(), 2);
        tool_press(app, field);
        assert_eq!(inner.active_popups().len(), 1);
        window.dispatch_event(WindowEvent::KeyPressed { text: "k".into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: "k".into() });
    }

    fn node_tools(app: &Dashboard) -> ElementHandle {
        ElementQuery::from_root(app)
            .match_predicate(|e| e.accessible_id().as_deref() == Some("polaris.nodes.actions"))
            .find_first()
            .expect("nodes toolbar launcher")
    }

    #[test]
    fn desktop_update_banner_clears_window_controls_and_routes_the_offered_version() {
        let app = set_up(1, 980);
        app.set_desktop_window_frame_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_desktop_update_banner(DesktopUpdateBanner {
            version: "v1.2".into(),
            title: "New version v1.2".into(),
            open: "View update".into(),
            skip: "Skip version".into(),
            dismiss: "Dismiss offer".into(),
        });
        let sent = Rc::new(Cell::new(None));
        let watch = sent.clone();
        app.on_desktop_settings_requested(move |action, _, version| {
            watch.set(Some((action, version.to_string())));
        });
        let open = labeled(&app, "View update");
        let mut labels = app.get_desktop_window_labels();
        labels.minimize = "Minimize".into();
        app.set_desktop_window_labels(labels);
        let minimize = labeled(&app, "Minimize");
        let bottom = minimize.absolute_position().y + minimize.size().height;
        assert!(bottom <= 30. && open.absolute_position().y >= bottom);
        assert_eq!(
            open.absolute_position().y,
            labeled(&app, "Dismiss offer").absolute_position().y
        );
        labeled(&app, "Skip version").invoke_accessible_default_action();
        assert_eq!(
            sent.take(),
            Some((DesktopSettingsAction::SkipUpdateBanner, "v1.2".into()))
        );
        labeled(&app, "Dismiss offer").invoke_accessible_default_action();
        assert_eq!(
            sent.take(),
            Some((DesktopSettingsAction::DismissUpdateBanner, "v1.2".into()))
        );
        open.invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Update);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("View update")
            .find_first()
            .is_none());
        for action in ["Skip version", "Dismiss offer"] {
            assert_eq!(labeled(&app, action).accessible_enabled(), Some(true));
        }
        assert_eq!(
            sent.take(),
            Some((DesktopSettingsAction::DismissUpdateBanner, "v1.2".into()))
        );
    }

    #[test]
    fn mobile_connections_overview_exposes_the_shared_top_count() {
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_connection_activity_enabled(true);
        app.set_page(ApplicationPage::Connections);
        app.set_connection_activity_scope(ConnectionActivityScope::Top);
        app.set_activity_rankings(ActivityRankings {
            title: "Overview".into(),
            hosts_title: "Domains".into(),
            outbounds_title: "Outbounds".into(),
            limit_label: "Top 10".into(),
            count_label: "Top count".into(),
            status: PageStatus::Ready,
            limit: 10,
            ..Default::default()
        });
        let count = Rc::new(Cell::new(0));
        let changed = count.clone();
        app.on_activity_top_limit_requested(move |limit| changed.set(limit));
        let overview = labeled(&app, "Overview");
        assert_eq!(
            overview.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::Tab)
        );
        assert_eq!(overview.accessible_item_selected(), Some(true));
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Search connections")
            .find_first()
            .is_none());
        let limit = labeled(&app, "Top count 5");
        assert_eq!(
            limit.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::Button)
        );
        limit.invoke_accessible_default_action();
        assert_eq!(count.get(), 5);
    }

    #[test]
    fn active_connections_pause_requires_the_published_census_and_can_resume() {
        let app = set_up(1, 725);
        app.set_page(ApplicationPage::Connections);
        app.set_connection_activity_enabled(true);
        app.set_connection_activity_scope(ConnectionActivityScope::Active);
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        app.on_connection_activity_pause_requested(move || seen.set(seen.get() + 1));

        labeled(&app, "Expand quick actions").mock_single_click(PointerEventButton::Left);
        labeled(&app, "Pause").invoke_accessible_default_action();
        assert_eq!(count.get(), 0);
        app.set_activity_paging(ActivityPaging {
            can_pause: true,
            ..Default::default()
        });
        labeled(&app, "Pause").invoke_accessible_default_action();
        assert_eq!(count.get(), 1);

        app.set_connection_activity_paused(true);
        app.set_activity_paging(ActivityPaging::default());
        labeled(&app, "Expand quick actions").mock_single_click(PointerEventButton::Left);
        labeled(&app, "Resume").invoke_accessible_default_action();
        assert_eq!(count.get(), 2);
    }

    #[test]
    fn node_toolbar_uses_option_ids_and_home_keeps_its_latency_switch() {
        use slint::{ModelRc, VecModel};
        let app = set_up(1, 1060);
        let request = Rc::new(Cell::new(None));
        let sent = request.clone();
        app.on_node_sort_requested(move |sort| sent.set(Some(sort)));

        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_search_enabled(true);
        app.set_node_list_labels(NodeListLabels {
            locate: "Locate".into(),
            locate_hint: "Locate current node".into(),
            view: "View Mode".into(),
            cards: "Cards".into(),
            list: "List".into(),
            sort: "Sort By".into(),
            protocol: "Protocol".into(),
            ..Default::default()
        });
        app.set_node_list_sort_options(RoutingChoices {
            ids: ModelRc::new(VecModel::from(vec!["name".into(), "lat".into()])),
            labels: ModelRc::new(VecModel::from(vec!["Name".into(), "Latency".into()])),
        });
        app.set_node_protocol_options(RoutingChoices {
            ids: ModelRc::new(VecModel::from(vec!["".into(), "wireguard".into()])),
            labels: ModelRc::new(VecModel::from(vec!["All".into(), "WireGuard".into()])),
        });
        let view = Rc::new(Cell::new(None));
        let changed = view.clone();
        app.on_node_view_requested(move |list| changed.set(Some(list)));
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        labeled(&app, "List").mock_single_click(PointerEventButton::Left);
        assert_eq!(view.take(), Some(true));
        assert_eq!(labeled(&app, "Cards").accessible_checked(), Some(true));
        app.set_node_preferred_list(true);
        assert_eq!(labeled(&app, "List").accessible_checked(), Some(true));

        let weak = app.as_weak();
        app.on_node_search_edited(move |query| weak.unwrap().set_node_search(query));
        labeled(&app, "Protocol").mock_single_click(PointerEventButton::Left);
        search_from_tool_menu(&app, "Search");
        assert_eq!(app.get_node_search(), "k");

        let picked = Rc::new(Cell::new(None));
        let sent = picked.clone();
        app.on_node_list_sort_requested(move |id| sent.set(Some(id)));
        let sent = picked.clone();
        app.on_node_protocol_requested(move |id| sent.set(Some(id)));
        for (label, id) in [("Sort By", "lat"), ("Protocol", "wireguard")] {
            labeled(&app, label).mock_single_click(PointerEventButton::Left);
            for key in [Key::DownArrow, Key::Return] {
                app.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
                app.window()
                    .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            }
            assert_eq!(picked.take().as_deref(), Some(id));
            let tools = node_tools(&app);
            assert_eq!(tools.accessible_expanded(), Some(false));
            if id == "lat" {
                tools.mock_single_click(PointerEventButton::Left);
            }
        }
        assert_eq!(request.take(), None);

        // An open tool panel must not cost a second click on the sidebar.
        app.set_full_navigation(true);
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        page_press(&app, &labeled(&app, "Home"));
        assert_eq!(app.get_page(), ApplicationPage::Home);
        let label = "Sort by Latency";
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            sort_label: label.into(),
            sort_latency: true,
            ..HomeNodeControls::default()
        });
        app.set_home_picker_open(true);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let picker = labeled(&app, label);
        assert_eq!(picker.accessible_checked(), Some(true));
        picker.invoke_accessible_default_action();
        assert_eq!(request.take(), Some(false));
    }

    #[test]
    fn group_measurement_and_stop_use_the_same_controls_on_nodes_and_home() {
        let app = set_up(1, 390);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_measure_enabled(true);
        app.set_node_scope("sub:one".into());
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            measure_all_enabled: true,
            measure_group_label: "Test group".into(),
            stop_label: "Stop test".into(),
            ..HomeNodeControls::default()
        });
        let clicks = Rc::new(Cell::new(0));
        let sent = clicks.clone();
        app.on_measure_node_group_requested(move |scope| {
            assert_eq!(scope, "sub:one");
            sent.set(sent.get() + 1);
        });
        let other = Rc::new(Cell::new(0));
        let sent = other.clone();
        app.on_measure_all_nodes_requested(move || sent.set(sent.get() + 1));
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        labeled(&app, "Test group").invoke_accessible_default_action();
        assert_eq!((clicks.get(), other.get()), (1, 0));
        assert_eq!(node_tools(&app).accessible_expanded(), Some(false));
        let mut model = app.get_home_node_controls();
        model.measurement_busy = true;
        model.stoppable_run = "7".into();
        app.set_home_node_controls(model);
        app.set_node_measure_enabled(false);
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        labeled(&app, "Stop test").invoke_accessible_default_action();
        app.set_page(ApplicationPage::Home);
        app.set_home_picker_open(true);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        labeled(&app, "Stop test").invoke_accessible_default_action();
        assert_eq!((clicks.get(), other.get()), (1, 2));

        app.set_home_picker_open(false);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_measure_enabled(true);
        app.set_node_list_labels(NodeListLabels {
            speed_group_action: "Test group".into(),
            speed_group: "Group".into(),
            speed_all: "All".into(),
            ..Default::default()
        });
        app.set_home_node_controls(HomeNodeControls::default());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        for label in ["Test group", "Test All"] {
            let disabled = labeled(&app, label);
            assert_eq!(disabled.accessible_enabled(), Some(false));
            disabled.invoke_accessible_default_action();
        }
        assert_eq!((clicks.get(), other.get()), (1, 2));
    }

    #[test]
    fn mobile_node_speed_actions_explain_the_scope_without_starting_a_test() {
        let app = set_up(1, 402);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        let mut nav = mobile_bottom_navigation(431.);
        nav.bounds.y = 0.;
        nav.bounds.h = 504.;
        app.set_mobile_navigation(nav);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_search_enabled(true);
        app.set_node_measure_enabled(true);
        app.set_node_list_labels(NodeListLabels {
            speed_group: "Group".into(),
            speed_group_action: "Test group".into(),
            speed_all: "All".into(),
            speed_stop: "Stop".into(),
            ..Default::default()
        });
        app.set_home_node_controls(HomeNodeControls {
            group_measurement_notice: "No testable nodes".into(),
            all_measurement_notice: "Waiting for the VPN".into(),
            ..Default::default()
        });
        let sent = Rc::new(Cell::new(0));
        let all = sent.clone();
        app.on_measure_all_nodes_requested(move || all.set(all.get() + 1));
        let group = sent.clone();
        app.on_measure_node_group_requested(move |_| group.set(group.get() + 1));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        labeled(&app, "Expand quick actions").mock_single_click(PointerEventButton::Left);
        for (label, reason) in [
            ("Test group", "No testable nodes"),
            ("Test All", "Waiting for the VPN"),
        ] {
            let why = labeled(&app, label);
            assert_eq!(why.accessible_description().as_deref(), Some(reason));
            why.invoke_accessible_default_action();
            assert_eq!(why.accessible_expanded(), Some(true));
            labeled(&app, "Close").invoke_accessible_default_action();
            assert_eq!(why.accessible_expanded(), Some(false));
        }
        assert!(app.invoke_application_back());
        app.set_external_node_tools(true);
        assert!(app.invoke_toggle_page_tools(Default::default()));
        assert_eq!(app.get_node_sheet_height(), 0.);
        let group = labeled(&app, "Test group");
        group.invoke_accessible_default_action();
        labeled(&app, "No testable nodes");
        assert_eq!(group.accessible_expanded(), Some(true));
        labeled(&app, "Close").invoke_accessible_default_action();
        assert_eq!(group.accessible_expanded(), Some(false));
        assert!(app.get_quick_actions_open());
        assert_eq!(app.get_node_sheet_height(), 0.);
        assert_eq!(sent.get(), 0);
        app.set_home_node_controls(HomeNodeControls {
            group_measurement_notice: "No testable nodes".into(),
            measure_all_enabled: true,
            ..Default::default()
        });
        assert_eq!(
            labeled(&app, "Test group")
                .accessible_description()
                .as_deref(),
            Some("No testable nodes")
        );
        labeled(&app, "Test All").invoke_accessible_default_action();
        assert_eq!(sent.get(), 1);
    }

    #[test]
    fn success_toast_restarts_without_reflow_and_never_reappears_after_lock() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 980);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_empty("Empty list".into());
        app.set_subscription_editor_available(true);
        app.set_subscription_label("Subscriptions".into());
        let message = "Built-in resources reset";
        let visible = || {
            ElementQuery::from_root(&app)
                .match_accessible_label(message)
                .find_first()
                .is_some()
        };
        for mobile in [false, true] {
            let width = if mobile { 320 } else { 980 };
            app.window().set_size(PhysicalSize::new(width, 760));
            app.set_viewport(ApplicationViewport {
                mobile,
                text_scale: if mobile { 1.5 } else { 1. },
                ..Default::default()
            });
            mock_elapsed_time(0);
            let item = labeled(&app, "Empty list");
            let before = (item.absolute_position(), item.size());
            app.invoke_show_toast(message.into());
            mock_elapsed_time(2000);
            let toast = labeled(&app, message);
            assert!(toast.absolute_position().x >= 0.);
            assert!(toast.absolute_position().x + toast.size().width <= width as f32);
            if !mobile {
                assert!(
                    toast.absolute_position().y + toast.size().height
                        < node_tools(&app).absolute_position().y
                );
            }
            assert_eq!((item.absolute_position(), item.size()), before);
            app.invoke_show_toast(message.into());
            mock_elapsed_time(1600);
            assert!(visible());
            mock_elapsed_time(1700);
            assert!(!visible());
            app.invoke_show_toast(message.into());
            app.set_privacy_covered(true);
            mock_elapsed_time(0);
            assert!(!visible());
            app.set_privacy_covered(false);
            mock_elapsed_time(0);
            assert!(!visible());
        }
    }

    #[test]
    fn mobile_subscription_menu_opens_at_the_bottom_and_stays_for_copy_only() {
        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 812));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_scope("sub:one".into());
        app.set_subscription_editor_available(true);
        app.set_subscription_label("Subscription".into());
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            id: "one".into(),
            revision: "7".into(),
            name: "Sample group".into(),
            more: "More subscription actions".into(),
            rename: "Rename".into(),
            edit_url: "Edit URL".into(),
            copy_url: "Copy URL".into(),
            remove: "Delete subscription".into(),
            ..Default::default()
        });
        let last = Rc::new(Cell::new(None));
        let observed = last.clone();
        let revision = Rc::new(Cell::new("7"));
        let expected = revision.clone();
        app.on_subscription_action(move |action, id, draft, _| {
            assert_eq!(
                (id.as_str(), draft.revision.as_str()),
                ("one", expected.get())
            );
            observed.set(Some(action));
        });
        page_press(&app, &labeled(&app, "More subscription actions"));
        let inner = i_slint_core::window::WindowInner::from_pub(app.window());
        let copy = labeled(&app, "Copy URL");
        assert!(copy.absolute_position().y > 406.);
        assert!(copy.size().width > 300.);
        tool_press(&app, "Copy URL");
        assert_eq!(last.take(), Some(SubscriptionAction::CopyUrl));
        assert_eq!(inner.active_popups().len(), 1);
        app.invoke_show_error_toast("Copy failed".into());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let failure = labeled(&app, "Copy failed");
        assert!(failure.absolute_position().y + failure.size().height < copy.absolute_position().y);
        revision.set("8");
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            revision: revision.get().into(),
            quota: "2 GB / 5 GB".into(),
            ..app.get_node_subscription_summary()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(inner.active_popups().len(), 1);
        tool_press(&app, "Copy URL");
        assert_eq!(last.take(), Some(SubscriptionAction::CopyUrl));
        app.invoke_show_toast("Link copied".into());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let notice = labeled(&app, "Link copied");
        assert!(notice.absolute_position().y + notice.size().height < copy.absolute_position().y);
        tool_press(&app, "Rename");
        assert_eq!(last.take(), Some(SubscriptionAction::EditName));
        assert!(inner.active_popups().is_empty());

        page_press(&app, &labeled(&app, "More subscription actions"));
        app.set_node_scope("sub:two".into());
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            id: "two".into(),
            ..app.get_node_subscription_summary()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(inner.active_popups().is_empty());
        app.set_node_scope("sub:one".into());
        app.set_settings_enabled(true);
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            id: "one".into(),
            busy: true,
            interval: "Update interval".into(),
            ..app.get_node_subscription_summary()
        });
        page_press(&app, &labeled(&app, "More subscription actions"));
        tool_press(&app, "Rename");
        assert_eq!(last.take(), None);
        tool_press(&app, "Copy URL");
        assert_eq!(last.take(), Some(SubscriptionAction::CopyUrl));
        tool_press(&app, "Update interval");
        assert_eq!(app.get_page(), ApplicationPage::Update);
        assert!(inner.active_popups().is_empty());
    }

    #[test]
    fn desktop_subscription_refresh_keeps_read_only_actions_available() {
        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_settings_enabled(true);
        app.set_node_status(PageStatus::Ready);
        app.set_node_scope("sub:one".into());
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            id: "one".into(),
            revision: "7".into(),
            name: "Sample group".into(),
            more: "More subscription actions".into(),
            rename: "Rename".into(),
            edit_url: "Edit URL".into(),
            copy_url: "Copy URL".into(),
            interval: "Update interval".into(),
            remove: "Delete subscription".into(),
            remove_with_count: "Remove 19 nodes".into(),
            busy: true,
            ..Default::default()
        });
        let last = Rc::new(Cell::new(None));
        let observed = last.clone();
        app.on_subscription_action(move |action, id, draft, _| {
            assert_eq!((id.as_str(), draft.revision.as_str()), ("one", "7"));
            observed.set(Some(action));
        });
        let menu = labeled(&app, "More subscription actions");
        assert_eq!(menu.accessible_expanded(), Some(false));
        page_press(&app, &menu);
        assert_eq!(menu.accessible_expanded(), Some(true));
        for action in ["Rename", "Edit URL", "Remove 19 nodes"] {
            assert_eq!(labeled(&app, action).accessible_enabled(), Some(false));
        }
        tool_press(&app, "Copy URL");
        assert_eq!(last.take(), Some(SubscriptionAction::CopyUrl));
        assert_eq!(menu.accessible_expanded(), Some(false));
        page_press(&app, &menu);
        tool_press(&app, "Update interval");
        assert_eq!(app.get_page(), ApplicationPage::Update);
    }

    #[test]
    fn subscription_group_remove_opens_the_same_revision_confirmation() {
        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_scope("sub:one".into());
        app.set_node_subscription_summary(NodeSubscriptionSummary {
            id: "one".into(),
            revision: "7".into(),
            name: "Sample group".into(),
            refresh: "Refresh subscription".into(),
            edit: "Edit subscription".into(),
            more: "More subscription actions".into(),
            remove: "Delete subscription".into(),
            ..Default::default()
        });
        let menu = labeled(&app, "More subscription actions");
        let edits = Rc::new(Cell::new(0));
        let observed = edits.clone();
        app.on_subscription_action(move |action, id, draft, _| {
            assert_eq!(action, SubscriptionAction::Edit);
            assert_eq!((id.as_str(), draft.revision.as_str()), ("one", "7"));
            observed.set(observed.get() + 1);
        });
        menu.mock_single_click(PointerEventButton::Left);
        page_press(&app, &menu);
        assert_eq!(edits.get(), 0);
        menu.mock_single_click(PointerEventButton::Left);
        page_press(&app, &labeled(&app, "Edit subscription"));
        assert_eq!(edits.get(), 1);

        let prepare = Rc::new(Cell::new(0));
        let requests = prepare.clone();
        app.on_subscription_action(move |action, id, draft, _| {
            assert_eq!(action, SubscriptionAction::PrepareRemoval);
            assert_eq!(id, "one");
            assert_eq!(draft.revision, "7");
            assert_eq!(draft.url, "");
            requests.set(requests.get() + 1);
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Delete subscription")
            .find_first()
            .is_none());
        page_press(&app, &menu);
        tool_press(&app, "Delete subscription");
        assert_eq!(prepare.get(), 1);
        assert_eq!(menu.accessible_expanded(), Some(false));

        app.set_subscription_editor_open(true);
        app.set_subscription_draft(SubscriptionDraft {
            open: true,
            id: "one".into(),
            revision: "7".into(),
            ..Default::default()
        });
        app.set_subscription_model(SubscriptionModel {
            entry: SubscriptionEntry::Removal,
            requires_replacement: true,
            confirm: "Confirm removal".into(),
            close: "Close confirmation".into(),
            ..Default::default()
        });
        let confirm = labeled(&app, "Confirm removal");
        assert_eq!(confirm.accessible_enabled(), Some(false));
        confirm.invoke_accessible_default_action();
        assert_eq!(prepare.get(), 1);

        // Closing the confirmation without a pointer restores the originating menu button.
        let weak = app.as_weak();
        app.on_subscription_action(move |action, _, _, _| {
            assert_eq!(action, SubscriptionAction::Close);
            let app = weak.unwrap();
            app.set_subscription_editor_open(false);
            app.set_subscription_draft(SubscriptionDraft::default());
        });
        labeled(&app, "Close confirmation").invoke_accessible_default_action();
        assert!(!app.get_subscription_editor_open());
        let menu = labeled(&app, "More subscription actions");
        i_slint_backend_testing::testing_backend::mock_elapsed_time(1);
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        assert_eq!(menu.accessible_expanded(), Some(true));
    }

    fn append_to_focused_line(app: &Dashboard, suffix: &str) {
        // On Apple, End scrolls. Slint exposes Command+Right as Control+Right.
        let apple = cfg!(target_vendor = "apple");
        let window = app.window();
        let press = |text| window.dispatch_event(WindowEvent::KeyPressed { text });
        let release = |text| window.dispatch_event(WindowEvent::KeyReleased { text });
        if apple {
            press(Key::Control.into());
        }
        let end = if apple { Key::RightArrow } else { Key::End };
        press(end.into());
        release(end.into());
        if apple {
            release(Key::Control.into());
        }
        press(suffix.into());
        release(suffix.into());
    }

    #[test]
    fn node_import_keyboard_focus_and_escape_use_the_editor_actions() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_add_label("Add node".into());
        app.set_node_desktop_add_actions(ModelRc::new(VecModel::from(vec![
            NodeEditorButton {
                action: NodeEditorAction::Create,
                label: "Create node".into(),
                ..Default::default()
            },
            NodeEditorButton {
                action: NodeEditorAction::Mesh,
                label: "Add mesh access".into(),
                ..Default::default()
            },
            NodeEditorButton {
                action: NodeEditorAction::ImportNodes,
                label: "Import nodes".into(),
                ..Default::default()
            },
        ])));
        let add_menu = || {
            ElementQuery::from_root(&app)
                .match_predicate(|element| {
                    element.accessible_id().as_deref() == Some("polaris.nodes.add-menu.trigger")
                })
                .find_first()
                .expect("desktop node add menu launcher")
        };
        let draft = Rc::new(Cell::new(slint::SharedString::default()));
        let dismissals = Rc::new(Cell::new(0));
        let openings = Rc::new(Cell::new(0));
        let observed_draft = draft.clone();
        let observed_dismissals = dismissals.clone();
        let observed_openings = openings.clone();
        app.on_node_editor_requested(move |action, key, value| match action {
            NodeEditorAction::ImportNodes => {
                assert_eq!(key, "desktop-add-menu");
                observed_openings.set(observed_openings.get() + 1);
            }
            NodeEditorAction::Change if key == "import-draft" => observed_draft.set(value),
            NodeEditorAction::Cancel => observed_dismissals.set(observed_dismissals.get() + 1),
            _ => {}
        });
        let key = |text: slint::SharedString| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        let mut model = NodeEditorModel {
            open: true,
            heading: "Import nodes".into(),
            paste_label: "Share links".into(),
            close_label: "Cancel".into(),
            show_paste: true,
            keep_import_draft: true,
            ..Default::default()
        };
        node_tools(&app).mock_single_click(PointerEventButton::Left);
        add_menu().mock_single_click(PointerEventButton::Left);
        assert_eq!(add_menu().accessible_expanded(), Some(true));
        labeled(&app, "Import nodes").mock_single_click(PointerEventButton::Left);
        assert_eq!(openings.get(), 1);
        assert_eq!(node_tools(&app).accessible_expanded(), Some(false));
        app.set_node_editor_model(model.clone());
        key("x".into());
        assert_eq!(draft.take(), "x");
        key(Key::Escape.into());
        assert_eq!(dismissals.get(), 1);

        model.show_paste = false;
        app.set_node_editor_model(model.clone());
        key(Key::Escape.into());
        assert_eq!(dismissals.get(), 2);

        model.show_paste = true;
        app.set_node_editor_model(model.clone());
        append_to_focused_line(&app, "y");
        assert_eq!(draft.take(), "xy", "the paste view must retain its draft");

        app.set_node_import_draft("File contents".into());
        append_to_focused_line(&app, "!");
        assert_eq!(draft.take(), "File contents!");

        app.set_node_editor_model(NodeEditorModel::default());
        key(Key::Return.into());
        assert!(app.get_node_import_draft().is_empty());
        assert_eq!(node_tools(&app).accessible_expanded(), Some(true));
        key(Key::Tab.into());
        key(Key::Return.into());
        assert_eq!(add_menu().accessible_expanded(), Some(true));
        key(Key::End.into());
        key(Key::Return.into());
        assert_eq!(
            openings.get(),
            2,
            "the restored opener should reach the same import action by keyboard"
        );

        app.set_node_editor_model(model);
        labeled(&app, "Cancel").mock_single_click(PointerEventButton::Left);
        assert_eq!(dismissals.get(), 3);
        app.set_node_editor_model(NodeEditorModel::default());
        key(Key::Return.into());
        assert_eq!(
            openings.get(),
            2,
            "pointer dismissal should leave the opener unfocused"
        );
        assert_eq!(node_tools(&app).accessible_expanded(), Some(false));
    }

    #[test]
    fn mobile_add_menu_closes_on_an_outside_tap_without_dismissing_a_drag_or_editor() {
        let app = set_up(1, 402);
        app.set_external_navigation(true);
        let viewport = ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        };
        app.set_viewport(viewport.clone());
        app.set_page(ApplicationPage::Nodes);
        let add = NodeEditorModel {
            open: true,
            menu: true,
            heading: "Add node".into(),
            close_label: "Cancel".into(),
            controls: [NodeEditorButton {
                action: NodeEditorAction::Create,
                label: "Create manually".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        app.set_node_status(PageStatus::Ready);
        app.set_node_add_label("Add node".into());
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        app.set_node_search_enabled(true);
        app.set_node_list_labels(NodeListLabels {
            close_search: "Close search".into(),
            ..Default::default()
        });
        let menu = add.clone();
        let closes = Rc::new(Cell::new(0));
        let watch = closes.clone();
        let weak = app.as_weak();
        app.on_node_editor_requested(move |kind, _, _| {
            if kind == NodeEditorAction::Add {
                weak.unwrap().set_node_editor_model(menu.clone());
            } else if kind == NodeEditorAction::Cancel {
                watch.set(watch.get() + 1);
                weak.unwrap()
                    .set_node_editor_model(NodeEditorModel::default());
            }
        });
        let outside = LogicalPosition::new(4., 30.);
        let button = PointerEventButton::Left;
        let tap = |position| {
            app.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            app.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        labeled(&app, "Expand quick actions").mock_single_click(button);
        labeled(&app, "Add node").mock_single_click(button);
        let entry = labeled(&app, "Create manually");
        let inner = entry.absolute_position();
        // Side padding within the sheet isn't part of the backdrop.
        tap(LogicalPosition::new(inner.x - 4., inner.y + 8.));
        app.window().dispatch_event(WindowEvent::PointerPressed {
            position: outside,
            button,
        });
        for position in [LogicalPosition::new(4., 68.), outside] {
            app.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
        }
        app.window().dispatch_event(WindowEvent::PointerReleased {
            position: outside,
            button,
        });
        assert_eq!(closes.get(), 0);
        tap(outside);
        assert_eq!(closes.get(), 1);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        // The next key must be handled by the re-mounted launcher.
        let reopen = || {
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            labeled(&app, "Expand quick actions");
            app.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::Return.into(),
            });
            app.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::Return.into(),
            });
            labeled(&app, "Add node")
        };
        reopen().mock_single_click(button);
        labeled(&app, "Create manually");
        assert!(app.invoke_application_back());
        assert_eq!(closes.get(), 2);
        reopen().mock_single_click(button);
        // With the keyboard visible the inline Add exists briefly before the dock returns.
        app.set_mobile_navigation(MobileNavigation::default());
        assert!(app.invoke_application_back());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        labeled(&app, "Add node");
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        reopen();
        labeled(&app, "Search").mock_single_click(button);
        labeled(&app, "Close search");
        // Search can also hide the dock before the Add action starts.
        app.set_mobile_navigation(MobileNavigation::default());
        labeled(&app, "Add node").mock_single_click(button);
        labeled(&app, "Create manually");
        assert!(app.invoke_application_back());
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        reopen();
        assert!(app.invoke_application_back());
        assert_eq!(closes.get(), 4);

        app.set_node_editor_model(NodeEditorModel {
            open: true,
            show_paste: true,
            ..Default::default()
        });
        tap(outside);
        assert_eq!(
            closes.get(),
            4,
            "the import editor keeps its own cancellation"
        );

        app.set_node_editor_model(add);
        app.set_node_sheet_hosted(true);
        app.set_viewport(ApplicationViewport {
            inset_start: 60.,
            ..viewport
        });
        tap(outside);
        assert_eq!(
            closes.get(),
            4,
            "the hosted sheet keeps its own cancellation"
        );
    }

    #[test]
    fn mobile_node_import_leaves_keyboard_closed_and_keeps_submit_outside_the_scroll() {
        use slint::{ModelRc, VecModel};
        let app = set_up(1, 400);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 2.176,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_sheet_hosted(true);
        let control = |action, label: &str| NodeEditorButton {
            action,
            label: label.into(),
            ..Default::default()
        };
        let mut model = NodeEditorModel {
            open: true,
            show_paste: true,
            keep_import_draft: true,
            heading: "Import".into(),
            instructions: "Import to saved nodes".into(),
            paste_label: "Paste links".into(),
            close_label: "Cancel".into(),
            controls: ModelRc::new(VecModel::from(vec![
                control(NodeEditorAction::Preview, "Parse"),
                control(NodeEditorAction::ReadFile, "File"),
            ])),
            ..Default::default()
        };
        let sent = Rc::new(Cell::new(None));
        let observed = sent.clone();
        app.on_node_editor_requested(move |action, _, text| observed.set(Some((action, text))));
        app.set_node_editor_model(model.clone());
        let key = || {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: "a".into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: "a".into() });
        };
        key();
        assert!(app.get_node_import_draft().is_empty());
        let input = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::TextInput)
            .match_accessible_label("Paste links")
            .find_first()
            .unwrap();
        input.mock_single_click(PointerEventButton::Left);
        key();
        assert_eq!(app.get_node_import_draft(), "a");
        let preferred = app.get_node_sheet_height();
        app.window().set_size(PhysicalSize::new(400, 378));
        let file = labeled(&app, "File");
        let parse = labeled(&app, "Parse");
        assert!(file.absolute_position().y + file.size().height <= parse.absolute_position().y);
        assert_eq!(app.get_node_sheet_height(), preferred);
        // The status strip can overlap the native sheet after folding with the keyboard open.
        let mut viewport = app.get_viewport();
        viewport.inset_end = 60.;
        app.set_viewport(viewport);
        assert!(parse.absolute_position().x + parse.size().width <= 340.);
        assert!(file.absolute_position().x + file.size().width <= 340.);
        parse.mock_single_click(PointerEventButton::Left);
        assert_eq!(sent.take(), Some((NodeEditorAction::Preview, "a".into())));

        // A two-line validation message replaces the hint instead of pushing it under the header.
        model.notice = "Paste links\nor a subscription".into();
        app.set_node_editor_model(model.clone());
        let notice = labeled(&app, "Paste links\nor a subscription");
        assert!(notice.absolute_position().y + notice.size().height <= input.absolute_position().y);
        let named = ElementQuery::from_root(&app)
            .match_accessible_label("Paste links")
            .find_all();
        assert_eq!(named.len(), 1);
        assert_eq!(input.accessible_label().as_deref(), Some("Paste links"));
        model.notice = "".into();
        model.show_paste = false;
        model.summary = ModelRc::new(VecModel::from(vec!["Node".into(); 20]));
        model.controls = ModelRc::new(VecModel::from(vec![
            control(NodeEditorAction::ImportNodes, "Edit"),
            control(NodeEditorAction::CommitImport, "Import 20"),
        ]));
        app.set_node_editor_model(model);
        let commit = labeled(&app, "Import 20");
        assert!(commit.absolute_position().y + commit.size().height <= 378.);
        app.window().dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Return.into(),
        });
        assert_eq!(sent.take(), None);
        commit.mock_single_click(PointerEventButton::Left);
        assert_eq!(
            sent.take(),
            Some((NodeEditorAction::CommitImport, "".into()))
        );
    }

    #[test]
    fn subscription_editor_initial_focus_and_escape_preserve_the_active_draft() {
        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Nodes);
        let mut model = SubscriptionModel {
            entry: SubscriptionEntry::Standard,
            name: "Name".into(),
            url: "URL".into(),
            ..Default::default()
        };
        app.set_subscription_model(model.clone());
        app.set_subscription_draft(SubscriptionDraft {
            open: true,
            id: "sub".into(),
            revision: "9".into(),
            ..Default::default()
        });
        app.set_subscription_editor_open(true);
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "n".into() });
        assert_eq!(app.get_subscription_draft().name, "n");
        assert!(app.get_subscription_draft().url.is_empty());

        model.entry = SubscriptionEntry::Url;
        app.set_subscription_model(model.clone());
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "u".into() });
        assert_eq!(app.get_subscription_draft().url, "u");
        let actions = Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = actions.clone();
        app.on_subscription_action(move |action, id, draft, _| {
            assert_eq!(id, "sub");
            assert_eq!(draft.revision, "9");
            assert_eq!(draft.name, "n");
            assert_eq!(draft.url, "u");
            observed.borrow_mut().push(action);
        });
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert_eq!(*actions.borrow(), [SubscriptionAction::LeaveForm]);

        model.confirm_discard = true;
        app.set_subscription_model(model);
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert_eq!(
            *actions.borrow(),
            [
                SubscriptionAction::LeaveForm,
                SubscriptionAction::KeepEditing
            ],
        );
    }

    #[test]
    fn mobile_connection_notice_uses_the_power_row_before_growing() {
        let app = set_up(0, 440);
        app.set_home_actions(HomeActions {
            connection: ConnectionAction::Connect,
            ..Default::default()
        });
        let connections = Rc::new(Cell::new(0));
        let count = connections.clone();
        app.on_connection_requested(move |action| {
            assert_eq!(action, ConnectionAction::Connect);
            count.set(count.get() + 1);
        });
        let layout = |width, scale| {
            app.set_viewport(ApplicationViewport {
                mobile: true,
                text_scale: scale,
                ..Default::default()
            });
            app.set_mobile_home_layout(HomeLayout {
                ready: true,
                lanes: slint::ModelRc::new(slint::VecModel::from(vec![HomeLaneView {
                    width,
                    height: 510.0,
                    ..Default::default()
                }])),
            });
        };
        let show_notice = |notice: &str| {
            let mut details = app.get_home_details();
            details.mobile_connection_notice = notice.into();
            app.set_home_details(details);
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            labeled(&app, "网络检测").absolute_position().y
        };
        layout(420.0, 1.0);
        app.set_home(HomeModel {
            phase: -1,
            ..Default::default()
        });
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            ..Default::default()
        });
        let first = show_notice("");
        let power = labeled(&app, "已断开 · 点击连接");
        let power_y = power.absolute_position().y;
        app.set_home(HomeModel {
            phase: 0,
            ..Default::default()
        });
        assert_eq!(show_notice(""), first);
        let center_y = |item: &ElementHandle| item.absolute_position().y + item.size().height / 2.;
        // Pixel-aligned glyph boxes can be odd in height next to the 44px button.
        let offset = center_y(&labeled(&app, "出口未确认")) - center_y(&power);
        assert!(offset.abs() <= 0.5, "exit label off center by {offset}px");
        let notice = "无法确认连接已就绪，请检查连接后重试。";
        assert_eq!(show_notice(notice), first);
        assert_eq!(power.absolute_position().y, power_y);
        let single = labeled(&app, notice).size().height;
        assert!(single > 0.0);
        let exit = buttons(&app)
            .into_iter()
            .find(|button| {
                button
                    .accessible_label()
                    .is_some_and(|name| name.contains("出口未确认"))
            })
            .expect("the exit button identifies the current exit");
        assert!(exit.size().height >= 44.);
        assert!(
            exit.absolute_position().y + exit.size().height
                <= labeled(&app, notice).absolute_position().y
        );
        labeled(&app, notice).mock_single_click(PointerEventButton::Left);
        assert!(!app.get_home_picker_open());
        assert_eq!(connections.get(), 0);
        power.mock_single_click(PointerEventButton::Left);
        assert_eq!(connections.get(), 1);
        labeled(&app, "出口未确认").mock_single_click(PointerEventButton::Left);
        assert!(app.get_home_picker_open());
        app.set_home_picker_open(false);

        layout(300.0, 1.5);
        let long = notice.repeat(4);
        let next = show_notice(&long);
        let wrapped = labeled(&app, &long);
        assert!(wrapped.size().height > single);
        assert!(wrapped.absolute_position().y + wrapped.size().height <= next);

        // A direct route and its phase still fit together on the 320 dp phone.
        app.window().set_size(PhysicalSize::new(320, 708));
        layout(320., 1.);
        app.set_home(HomeModel {
            phase: 1,
            saved_exit_kind: 1,
            ..Default::default()
        });
        let mut details = app.get_home_details();
        let description = "本机直连 · 不经代理";
        details.analysis.direct_description = description.into();
        app.set_home_details(details);
        show_notice("");
        let caption = labeled(&app, description);
        let status = labeled(&app, "已断开");
        let power = labeled(&app, "已断开 · 点击连接");
        assert!((center_y(&caption) - center_y(&status)).abs() < 1.);
        assert!(
            caption.absolute_position().x + caption.size().width <= status.absolute_position().x
        );
        let status_end = status.absolute_position().x + status.size().width;
        assert!(
            status_end <= power.absolute_position().x,
            "status ends at {status_end}, power starts at {}",
            power.absolute_position().x
        );
    }

    fn mobile_measurement_home() -> Dashboard {
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_mobile_home_layout(HomeLayout {
            ready: true,
            lanes: slint::ModelRc::new(slint::VecModel::from(vec![HomeLaneView {
                x: 10.0,
                y: 16.0,
                width: 370.0,
                height: 460.0,
            }])),
        });
        app.set_home(HomeModel {
            phase: 3,
            exit_kind: 3,
            exit_name: "Attached Exit".into(),
            ..Default::default()
        });
        app
    }

    #[test]
    fn mobile_home_keeps_the_batch_action_at_the_end_of_a_narrow_card() {
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};

        let app = mobile_measurement_home();
        app.window().set_size(PhysicalSize::new(568, 900));
        let area = Rect {
            x: 0.,
            y: 0.,
            width: 568.,
            height: 810.,
        };
        binding::set_mobile_home_layout(&app, MobileHomeGeometry::Continuous(area), 1.).unwrap();
        app.set_home(HomeModel {
            phase: 1,
            saved_exit_kind: 1,
            ..Default::default()
        });
        let mut details = app.get_home_details();
        details.analysis.sentinel_latency_reason = "Direct connection".into();
        app.set_home_details(details);
        app.set_home_node_controls(HomeNodeControls {
            all_measurement_notice: "No testable nodes".into(),
            ..Default::default()
        });
        let info = labeled(&app, "Node Latency · Not checked");
        let all = labeled(&app, "Test All");
        assert!(all.absolute_position().x >= info.absolute_position().x + info.size().width);
    }

    #[test]
    fn mobile_home_does_not_redirect_a_held_measurement_to_another_target() {
        let app = mobile_measurement_home();
        let clicks = Rc::new(Cell::new(0));
        let current = clicks.clone();
        app.on_measure_current_node_requested(move |_| current.set(current.get() + 1));
        let all = clicks.clone();
        app.on_measure_all_nodes_requested(move || all.set(all.get() + 1));

        let controls = |id: &str, run: &str| HomeNodeControls {
            current_measurable_id: id.into(),
            measure_all_enabled: true,
            stop_label: "Stop".into(),
            measurement_busy: !run.is_empty(),
            stoppable_run: run.into(),
            ..Default::default()
        };
        let hold = |label: &str, next: HomeNodeControls| {
            let target = labeled(&app, label);
            assert_eq!(target.accessible_enabled(), Some(true));
            let origin = target.absolute_position();
            let position = LogicalPosition::new(
                origin.x + target.size().width / 2.,
                origin.y + target.size().height / 2.,
            );
            let button = PointerEventButton::Left;
            app.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            app.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            binding::publish_home_controls(&app, next);
            app.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        app.set_home_node_controls(controls("A", ""));
        hold(
            "Test Current · Node Latency · Not checked",
            controls("B", ""),
        );
        let bounds = |label: &str| {
            let button = labeled(&app, label);
            (button.absolute_position(), button.size())
        };
        let current_bounds = bounds("Test Current · Node Latency · Not checked");
        let batch_bounds = bounds("Test All");
        app.set_home_node_controls(controls("B", "7"));
        assert_eq!(
            bounds("Test Current · Node Latency · Not checked"),
            current_bounds
        );
        assert_eq!(bounds("Stop"), batch_bounds);
        hold("Stop", controls("B", "8"));
        hold("Stop", controls("B", ""));
        assert_eq!(clicks.get(), 0);

        hold(
            "Test Current · Node Latency · Not checked",
            controls("B", ""),
        );
        hold("Test All", controls("B", ""));
        assert_eq!(clicks.get(), 2);
        let mut busy = controls("B", "");
        busy.measurement_busy = true;
        busy.current_display_name = "Attached Exit".into();
        // While iOS starts its VPN, show this request, never a previous reading
        // or the progress of a different target.
        app.set_home(HomeModel {
            phase: 1,
            saved_exit_kind: 3,
            saved_exit_name: "Attached Exit".into(),
            ..Default::default()
        });
        busy.current_display_latency = "72 ms".into();
        app.set_home_node_controls(busy.clone());
        labeled(&app, "Test Current · Node Latency · Not checked");
        busy.current_display_checking = true;
        busy.current_display_latency = "Checking".into();
        app.set_home_node_controls(busy);
        for phase in [1, 2, -1] {
            app.set_home(HomeModel {
                phase,
                ..app.get_home()
            });
            labeled(&app, "Test Current · Node Latency · Checking");
        }
        assert!(app.get_node_measurement_progress().is_empty());
        for label in ["Test Current · Node Latency · Checking", "Test All"] {
            let action = labeled(&app, label);
            assert_eq!(action.accessible_enabled(), Some(false));
            action.invoke_accessible_default_action();
        }
        assert_eq!(clicks.get(), 2);
    }

    #[test]
    fn mobile_observed_current_measurement_is_independent_of_pool_and_node_writes() {
        let app = mobile_measurement_home();
        app.set_home_node_controls(HomeNodeControls {
            ios_read_only: true,
            current_measurable_id: "attached".into(),
            ..Default::default()
        });
        let current = Rc::new(Cell::new(0));
        let seen = current.clone();
        app.on_measure_current_node_requested(move |id| {
            assert_eq!(id, "attached");
            seen.set(seen.get() + 1);
        });
        app.on_measure_all_nodes_requested(|| panic!("no node pool is available"));
        app.on_home_node_select_requested(|_| panic!("the observed tunnel has no exit write"));
        app.on_network_check_requested(|| panic!("current measurement is not a network check"));
        labeled(&app, "Test Current · Node Latency · Not checked")
            .invoke_accessible_default_action();
        assert_eq!(current.get(), 1);
        assert!(!app.get_home_picker_open());
        let all = labeled(&app, "Test All");
        assert_eq!(all.accessible_enabled(), Some(false));
        all.invoke_accessible_default_action();
        assert_eq!(current.get(), 1);

        // A disconnect can arrive between pointer down and up. The same saved
        // node must keep its action slot and never turn that tap into a batch.
        let controls = app.get_home_node_controls();
        app.set_home_node_controls(HomeNodeControls {
            measure_all_enabled: true,
            ..controls.clone()
        });
        let button = labeled(&app, "Test Current · Node Latency · Not checked");
        let pos = button.absolute_position();
        let position = LogicalPosition::new(
            pos.x + button.size().width / 2.,
            pos.y + button.size().height / 2.,
        );
        let button = PointerEventButton::Left;
        app.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        let attached = app.get_home();
        app.set_home_node_controls(HomeNodeControls {
            measure_all_enabled: true,
            ..Default::default()
        });
        for phase in [-1, 2] {
            app.set_home(HomeModel {
                phase,
                saved_exit_kind: 3,
                saved_exit_name: "Attached Exit".into(),
                ..Default::default()
            });
            for name in ["Test Current · Node Latency · Not checked", "Test All"] {
                assert_eq!(labeled(&app, name).accessible_enabled(), Some(false));
            }
        }
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(current.get(), 1);
        // Auto can lose its live exit before Stop settles. The closing label
        // is cosmetic and grants neither a measurement target nor a reading.
        app.set_home_details(HomeDetails {
            closing_name: "Attached Exit".into(),
            closing_protocol: "SOCKS".into(),
            ..Default::default()
        });
        for phase in [3, -1] {
            app.set_home(HomeModel {
                phase,
                ..Default::default()
            });
            labeled(&app, "Attached Exit");
            labeled(&app, "SOCKS");
            labeled(&app, "Node Latency · Not checked");
            assert!(ElementQuery::from_root(&app)
                .match_accessible_label("Test Current · Node Latency · Not checked")
                .find_first()
                .is_none());
        }
        app.set_home(HomeModel {
            phase: 1,
            saved_exit_kind: 1,
            ..Default::default()
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Attached Exit")
            .find_first()
            .is_none());
        app.set_home_details(HomeDetails::default());
        app.set_home(attached);
        app.set_home_node_controls(controls);

        // The saved catalog can be browsed without choosing an exit on the observed tunnel.
        let row = |id: &str, name: &str| NodeRowView {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        app.on_auto_scope_requested(|_, _| panic!("an observed tunnel has no Auto write"));
        let opened = Rc::new(Cell::new(false));
        let seen = opened.clone();
        app.on_home_picker_group_toggled(move |id| seen.set(id == "manual"));
        let searched = Rc::new(Cell::new(false));
        let seen = searched.clone();
        app.on_home_picker_search_edited(move |query| seen.set(query == "Paris"));
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            ios_read_only: true,
            picker_title: "Node List · Read Only".into(),
            picker_search_label: "Search nodes…".into(),
            choices: slint::ModelRc::new(slint::VecModel::from(vec![
                row("__direct__", "Direct"),
                row("__block__", "Block"),
                NodeRowView {
                    auto_choice: true,
                    ..row("auto:global", "Auto")
                },
                NodeRowView {
                    group_heading: true,
                    ..row("manual", "Manual")
                },
                row("paris", "Paris"),
            ])),
            ..app.get_home_node_controls()
        });
        labeled(&app, "Node List · Read Only").invoke_accessible_default_action();
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(app.get_home_picker_open());
        for name in ["Direct", "Block", "Auto", "Paris"] {
            let choice = labeled(&app, name);
            assert_eq!(choice.accessible_enabled(), Some(false));
            choice.invoke_accessible_default_action();
        }
        labeled(&app, "Manual").invoke_accessible_default_action();
        labeled(&app, "Search nodes…").set_accessible_value("Paris");
        assert!(opened.get() && searched.get());
        assert_eq!(current.get(), 1);
        app.set_home_picker_open(false);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);

        app.set_home_node_controls(HomeNodeControls {
            ios_read_only: true,
            current_measurement_notice: "Waiting for the VPN".into(),
            all_measurement_notice: "No testable nodes".into(),
            ..Default::default()
        });
        let mut details = app.get_home_details();
        details.analysis.close = "Dismiss details".into();
        details.mobile_connection_notice = "Waiting for the VPN".into();
        app.set_home_details(details);
        for (label, description) in [
            ("Test All", "No testable nodes"),
            ("Node Latency · Not checked", "Waiting for the VPN"),
        ] {
            let reason = labeled(&app, label);
            assert_eq!(
                reason.accessible_description().as_deref(),
                Some(description)
            );
            assert_eq!(reason.accessible_expanded(), Some(false));
            reason.invoke_accessible_default_action();
            assert_eq!(reason.accessible_expanded(), Some(true));
            labeled(&app, description);
            labeled(&app, "Dismiss details").invoke_accessible_default_action();
            assert_eq!(reason.accessible_expanded(), Some(false));
            assert_eq!(current.get(), 1);
        }
    }

    #[test]
    fn mobile_services_wrap_without_reordering_or_triggering_a_check() {
        let app = set_up(1, 440);
        app.on_network_check_requested(|| panic!("service details cannot trigger a check"));
        let mut details = app.get_home_details();
        details.analysis.close = "Dismiss details".into();
        details.services = slint::ModelRc::new(slint::VecModel::from(
            (0..7)
                .map(|n| HomeServiceBadge {
                    name: format!("Service {n}").into(),
                    status: "Idle".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ));
        app.set_home_details(details);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        let layout = |width| {
            app.set_mobile_home_layout(HomeLayout {
                ready: true,
                lanes: [HomeLaneView {
                    width,
                    height: 510.0,
                    ..Default::default()
                }]
                .into(),
            });
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        };
        let cell = |index| labeled(&app, &format!("Service {index} · Idle"));
        let at = |index| cell(index).absolute_position();
        layout(408.);
        let pitch = cell(0).size().width + 1.;
        assert!(pitch >= 45.);
        assert_eq!(cell(0).size().height, 44.);
        assert!((at(6).x - at(0).x - 6. * pitch).abs() < 1.);
        assert_eq!(at(6).y, at(0).y);
        layout(345.);
        assert_eq!(at(5).y, at(0).y);
        assert_eq!(at(6).y - at(0).y, 45.);
        assert_eq!(at(6).x, at(0).x);
        cell(6).invoke_accessible_default_action();
        labeled(&app, "Dismiss details").invoke_accessible_default_action();
        app.set_language(4);
        layout(408.);
        assert!((at(0).x - at(6).x - 6. * pitch).abs() < 1.);
    }

    #[test]
    fn mobile_home_picker_only_focuses_the_current_exit_on_keyboard_open() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = mobile_measurement_home();
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            picker_reveal: 1,
            choices: slint::ModelRc::new(slint::VecModel::from(vec![NodeRowView {
                id: "current".into(),
                name: "Attached Exit".into(),
                selection_already_current: true,
                ..Default::default()
            }])),
            ..Default::default()
        });
        let selected = Rc::new(Cell::new(false));
        let seen = selected.clone();
        app.on_home_node_select_requested(move |id| seen.set(id == "current"));
        let press = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            mock_elapsed_time(400);
        };
        for label in ["Switch Node", "Attached Exit · Switch Node"] {
            labeled(&app, label).mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(400);
            assert!(app.get_home_picker_open());
            // Touch leaves the first Tab for the close button.
            press(Key::Tab);
            press(Key::Return);
            assert!(!app.get_home_picker_open());
            assert!(!selected.get());
            press(Key::Return);
            assert!(app.get_home_picker_open());
            press(Key::Return);
            assert!(selected.replace(false));
            press(Key::Escape);
            assert!(!app.get_home_picker_open());

            labeled(&app, label).mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(400);
            labeled(&app, "Attached Exit").mock_single_click(PointerEventButton::Left);
            assert!(selected.replace(false));
            app.set_home_picker_open(false);
            mock_elapsed_time(400);
            press(Key::Return);
            assert!(
                !app.get_home_picker_open(),
                "touch selection refocused {label}"
            );
        }
    }

    #[test]
    fn mobile_home_picker_releases_input_while_the_sheet_retires() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};
        use i_slint_core::{
            item_tree::{ItemTreeRc, ItemTreeWeak},
            window::{PopupWindowLocation, WindowInner},
        };

        let app = mobile_measurement_home();
        crate::picker_exit::install(&app);
        app.set_external_navigation(true);
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            picker_search_label: "Search exits".into(),
            sort_label: "Sort exits".into(),
            latency_label: "Latency".into(),
            ..Default::default()
        });
        let sorted = Rc::new(Cell::new(false));
        let result = sorted.clone();
        app.on_node_sort_requested(move |_| result.set(true));
        let edited = Rc::new(Cell::new(0));
        let edits = edited.clone();
        app.on_home_picker_search_edited(move |_| edits.set(edits.get() + 1));
        let window = app.window();
        let inner = WindowInner::from_pub(window);
        let center = |control: &ElementHandle| {
            let at = control.absolute_position();
            let size = control.size();
            LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
        };
        let click = |position| {
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerMoved { position });
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        let rendered_on_top = |tree: &ItemTreeWeak| {
            inner.draw_contents(|items, _| {
                items
                    .last()
                    .is_some_and(|(top, _)| ItemTreeWeak::ptr_eq(tree, top))
            }) == Some(true)
        };
        let open = |launcher| {
            click(launcher);
            mock_elapsed_time(0);
            assert!(app.get_home_picker_open());
            let tree = {
                let popups = inner.active_popups();
                let [popup] = &*popups else {
                    panic!("reopening must yield exactly one interactive picker");
                };
                assert!(matches!(
                    &popup.location,
                    PopupWindowLocation::ChildWindow(_)
                ));
                ItemTreeRc::downgrade(&popup.component)
            };
            assert!(rendered_on_top(&tree));
            tree
        };
        let assert_dismissed = |tree: &ItemTreeWeak, reduced_motion: bool| {
            assert!(inner.active_popups().is_empty());
            mock_elapsed_time(0);
            assert!(!app.get_home_picker_open());
            assert_eq!(rendered_on_top(tree), !reduced_motion);
            assert_eq!(tree.upgrade().is_some(), !reduced_motion);
        };

        for reduced_motion in [false, true] {
            app.set_page(ApplicationPage::Home);
            app.set_reduced_motion(reduced_motion);
            mock_elapsed_time(1_000);
            let launcher = center(&labeled(&app, "Attached Exit · Switch Node"));
            let nodes_tab = ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Tab)
                .match_accessible_label("Nodes")
                .find_first()
                .expect("Nodes tab on the home dock");
            let nodes = center(&nodes_tab);
            let scrim = LogicalPosition::new(window.size().width as f32 / 2., 1.);

            // Back can interrupt a held action. Neither its release nor subsequent
            // keystrokes belong to the departing search panel.
            let held = open(launcher);
            mock_elapsed_time(400);
            let position = center(&labeled(&app, "Sort exits"));
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            assert!(app.invoke_dismiss_mobile_home_picker());
            assert_dismissed(&held, reduced_motion);
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
            assert!(!sorted.get());
            mock_elapsed_time(250);
            assert!(held.upgrade().is_none());

            let search = open(launcher);
            mock_elapsed_time(400);
            click(center(&labeled(&app, "Search exits")));
            let type_key = || {
                window.dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
                window.dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
            };
            type_key();
            let before = edited.get();
            assert!(before > 0);
            assert!(app.invoke_dismiss_mobile_home_picker());
            assert_dismissed(&search, reduced_motion);
            type_key();
            assert_eq!(edited.get(), before);

            let first = open(launcher);
            mock_elapsed_time(400);
            click(scrim);
            assert_dismissed(&first, reduced_motion);
            assert_eq!(app.get_page(), ApplicationPage::Home);

            // Reopen at the original position while the old sheet can still paint.
            let second = open(launcher);
            assert!(first.upgrade().is_none());
            mock_elapsed_time(400);

            // Android Back invokes the same dismissal before falling through to navigation.
            assert!(app.invoke_dismiss_mobile_home_picker());
            assert_dismissed(&second, reduced_motion);
            assert_eq!(app.get_page(), ApplicationPage::Home);
            click(nodes);
            assert_eq!(app.get_page(), ApplicationPage::Nodes);
            assert!(inner.active_popups().is_empty());

            mock_elapsed_time(1_000);
            assert!(second.upgrade().is_none());
        }

        app.set_page(ApplicationPage::Home);
        app.set_reduced_motion(false);
        mock_elapsed_time(1_000);
        let sheet = open(center(&labeled(&app, "Attached Exit · Switch Node")));
        let sort_y = || center(&labeled(&app, "Sort exits")).y;
        let start = sort_y();
        mock_elapsed_time(50);
        let moving = sort_y();
        app.set_reduced_motion(true);
        mock_elapsed_time(0);
        let stopped = sort_y();
        assert!(
            start > moving && moving > stopped,
            "{start} → {moving} → {stopped}"
        );
        mock_elapsed_time(400);
        assert_eq!(stopped, sort_y());
        assert!(app.invoke_dismiss_mobile_home_picker());
        assert_dismissed(&sheet, true);
    }

    #[test]
    fn home_picker_restores_search_text_when_the_mobile_card_rebuilds() {
        let app = set_up(1, 720);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        let set_lanes = |leading, trailing| {
            let lane = |x| HomeLaneView {
                x,
                y: 16.0,
                width: 330.0,
                height: 440.0,
            };
            app.set_mobile_home_layout(HomeLayout {
                ready: true,
                lanes: slint::ModelRc::new(slint::VecModel::from(vec![
                    lane(leading),
                    lane(trailing),
                ])),
            });
        };
        set_lanes(14., 370.);
        let controls = HomeNodeControls {
            picker_enabled: true,
            picker_search_label: "Search nodes…".into(),
            ..Default::default()
        };
        app.set_home_node_controls(controls);
        app.set_home_picker_open(true);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let weak = app.as_weak();
        app.on_home_picker_search_edited(move |query| {
            assert_eq!(query, "  PaRis");
            let app = weak.unwrap();
            let mut controls = app.get_home_node_controls();
            controls.picker_query = query;
            controls.picker_searching = true;
            app.set_home_node_controls(controls);
        });

        // On a continuous display the bottom sheet is centered, independent of the card column.
        let centered = labeled(&app, "Search nodes…");
        assert!(centered.absolute_position().x > 40.0 && centered.size().width > 500.0);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            force_single_column: true,
            ..Default::default()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let original = labeled(&app, "Search nodes…");
        assert!(original.absolute_position().x < 370.0);
        assert!(original.absolute_position().x + original.size().width <= 344.0);
        original.set_accessible_value("  PaRis");
        assert!(app.get_home_node_controls().picker_searching);
        set_lanes(370., 14.);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let rebuilt = labeled(&app, "Search nodes…");
        assert!(rebuilt.absolute_position().x >= 370.0);
        assert_eq!(rebuilt.accessible_value().as_deref(), Some("  PaRis"));
        assert!(app.get_home_picker_open());
    }

    #[test]
    fn home_picker_reports_distinct_exits_and_disabled_block_without_dispatch() {
        let app = set_up(1, 1060);
        let choice = |id: &str, protocol: &str| NodeRowView {
            id: id.into(),
            name: "Same Name".into(),
            protocol: protocol.into(),
            status: "25 ms".into(),
            ..Default::default()
        };
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            picker_search_label: "Search nodes…".into(),
            choices: slint::ModelRc::new(slint::VecModel::from(vec![
                NodeRowView {
                    id: "__block__".into(),
                    name: "Block".into(),
                    invalid_reason: "Direct mode".into(),
                    ..Default::default()
                },
                NodeRowView {
                    id: "sub:one".into(),
                    name: "Group".into(),
                    status: "2".into(),
                    group_heading: true,
                    group_open: true,
                    ..Default::default()
                },
                NodeRowView {
                    saved_label: "Saved".into(),
                    ..choice("saved", "WIREGUARD")
                },
                NodeRowView {
                    current_label: "Current Exit".into(),
                    confirmed_runtime_exit: true,
                    ..choice("live", "HYSTERIA2")
                },
            ])),
            picker_reveal: 4,
            ..Default::default()
        });
        let selections = Rc::new(Cell::new(0));
        let sent = selections.clone();
        app.on_home_node_select_requested(move |id| {
            assert_eq!(id, "saved");
            sent.set(sent.get() + 1);
        });
        app.on_node_select_requested(|_| panic!("the Nodes page owns its selection callback"));
        let groups = Rc::new(Cell::new(0));
        let sent = groups.clone();
        app.on_home_picker_group_toggled(move |id| {
            assert_eq!(id, "sub:one");
            sent.set(sent.get() + 1);
        });
        app.set_home_picker_open(true);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);

        let blocked = labeled(&app, "Block");
        assert_eq!(blocked.accessible_enabled(), Some(false));
        assert_eq!(
            blocked.accessible_description().as_deref(),
            Some("Direct mode")
        );
        blocked.invoke_accessible_default_action();
        assert_eq!(selections.get(), 0);
        assert!(app.get_home_picker_open());

        let group = labeled(&app, "Group · 2");
        assert_eq!(group.accessible_expanded(), Some(true));
        group.invoke_accessible_default_action();
        assert_eq!(groups.get(), 1);
        let mut picker = app.get_home_node_controls();
        picker.picker_searching = true;
        app.set_home_node_controls(picker);
        labeled(&app, "Group · 2").invoke_accessible_default_action();
        assert_eq!(groups.get(), 1);

        assert_eq!(
            labeled(&app, "Same Name · HYSTERIA2 · 25 ms · Current Exit").accessible_checked(),
            Some(true)
        );
        let saved = labeled(&app, "Same Name · WIREGUARD · 25 ms · Saved");
        assert_eq!(saved.accessible_checked(), Some(false));
        saved.invoke_accessible_default_action();
        assert_eq!(selections.get(), 1);
    }

    #[test]
    fn home_picker_centers_an_interior_exit_and_reveals_an_expanded_group() {
        use i_slint_backend_testing::{
            set_motion_preference, testing_backend::mock_elapsed_time, MotionPreference,
        };

        let app = set_up(1, 980);
        app.set_settings_enabled(true);
        let settings = labeled(&app, "Settings");
        set_motion_preference(MotionPreference::Reduced);
        let publish = |open: bool| {
            let rows = (1..=185)
                .filter(|i| open || !(96..=97).contains(i))
                .map(|i| NodeRowView {
                    id: format!("row-{i}").into(),
                    name: format!("Exit {i}").into(),
                    group_heading: i == 95 || i == 98,
                    group_open: i == 95 && open,
                    selection_already_current: i == 93,
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            app.set_home_node_controls(HomeNodeControls {
                picker_enabled: true,
                picker_search_label: "Search exits".into(),
                manage_label: "Manage exits".into(),
                choices: slint::ModelRc::new(slint::VecModel::from(rows)),
                picker_reveal: if open { 0 } else { 93 },
                ..Default::default()
            });
            mock_elapsed_time(0);
        };
        publish(false);
        buttons(&app)
            .into_iter()
            .find(|e| {
                e.accessible_label()
                    .is_some_and(|s| s.starts_with("Switch Node · "))
            })
            .expect("desktop exit selector")
            .invoke_accessible_default_action();
        mock_elapsed_time(0);
        let press = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            mock_elapsed_time(0);
        };
        // Escape returns focus even if the launcher wasn't initially focused.
        press(Key::Escape);
        assert!(!app.get_home_picker_open());
        press(Key::Return);
        assert!(app.get_home_picker_open());

        // The host closes the picker on a successful keyboard selection.
        app.set_home_picker_open(false);
        mock_elapsed_time(0);
        press(Key::Return);
        assert!(app.get_home_picker_open());
        let search = labeled(&app, "Search exits");
        let top = search.absolute_position().y + search.size().height;
        let bottom = labeled(&app, "Manage exits").absolute_position().y;
        let current = labeled(&app, "Exit 93");
        let center = current.absolute_position().y + current.size().height / 2.;
        assert!(
            (center - (top + bottom) / 2.).abs() <= 1.,
            "{top} {center} {bottom}"
        );
        let called = Rc::new(Cell::new(false));
        let sent = called.clone();
        app.on_home_picker_group_toggled(move |id| {
            assert_eq!(id, "row-95");
            sent.set(true);
        });
        labeled(&app, "Exit 95").mock_single_click(PointerEventButton::Left);
        assert!(called.get());
        publish(true);
        assert!(labeled(&app, "Exit 95").absolute_position().y >= top);
        let last = labeled(&app, "Exit 97");
        assert!(last.absolute_position().y + last.size().height <= bottom);

        // Publishing new choices replaces the clicked group row.
        press(Key::Escape);
        assert!(!app.get_home_picker_open());
        press(Key::Return);
        assert!(app.get_home_picker_open());
        press(Key::Escape);
        assert!(!app.get_home_picker_open());
        press(Key::Return);
        assert!(app.get_home_picker_open());

        // The first click outside the picker also activates the intended control.
        settings.mock_single_click(PointerEventButton::Left);
        mock_elapsed_time(0);
        assert!(!app.get_home_picker_open());
        assert_eq!(app.get_page(), ApplicationPage::Settings);
    }

    #[test]
    fn home_picker_reveals_the_last_exit_on_open_or_late_confirmation_only_once() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 1060);
        let publish = |reveal| {
            let rows = (1..=72)
                .map(|i| NodeRowView {
                    id: format!("row-{i}").into(),
                    name: format!("Exit {i}").into(),
                    selection_already_current: i == reveal,
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            app.set_home_node_controls(HomeNodeControls {
                picker_enabled: true,
                choices: slint::ModelRc::new(slint::VecModel::from(rows)),
                picker_reveal: reveal,
                ..Default::default()
            });
            mock_elapsed_time(0);
        };
        let last_visible = || {
            let _ = buttons(&app);
            mock_elapsed_time(0);
            ElementQuery::from_root(&app)
                .match_accessible_label("Exit 72")
                .find_first()
                .filter(|row| {
                    (0.0..=515.0 - row.size().height).contains(&row.absolute_position().y)
                })
        };
        for confirmed in [true, false] {
            publish(if confirmed { 72 } else { 0 });
            app.set_home_picker_open(true);
            mock_elapsed_time(0);
            if !confirmed {
                assert!(last_visible().is_none());
                publish(72);
            }
            let last = last_visible().expect("current exit at the end of the picker");
            // ElementHandle maps the row through its enclosing PopupWindow.
            last.scroll(0., 480.);
            mock_elapsed_time(250);
            assert!(
                last_visible().is_none(),
                "manual scroll away, confirmed={confirmed}"
            );
            publish(0);
            publish(72);
            assert!(last_visible().is_none(), "do not steal the scroll position");
            app.set_home_picker_open(false);
            mock_elapsed_time(0);
        }
    }

    #[test]
    fn home_auto_choice_dispatches_a_scope_without_picking_a_node() {
        let app = set_up(1, 1060);
        app.set_home_node_controls(HomeNodeControls {
            picker_enabled: true,
            choices: slint::ModelRc::new(slint::VecModel::from(vec![NodeRowView {
                id: "auto:subscription:fixture".into(),
                name: "Auto".into(),
                status: "Waiting for confirmation".into(),
                auto_choice: true,
                ..Default::default()
            }])),
            ..Default::default()
        });
        let scopes = Rc::new(Cell::new(0));
        let sent = scopes.clone();
        app.on_auto_scope_requested(move |page, scope| {
            assert_eq!(page, ApplicationPage::Home);
            assert_eq!(scope, "auto:subscription:fixture");
            sent.set(sent.get() + 1);
        });
        app.on_home_node_select_requested(|_| panic!("Auto is not a single node"));
        app.on_node_select_requested(|_| panic!("Auto is a routing scope"));
        let open = || {
            buttons(&app)
                .into_iter()
                .find(|button| {
                    button
                        .accessible_label()
                        .is_some_and(|s| s.starts_with("Switch Node · "))
                })
                .expect("home exit selector")
                .invoke_accessible_default_action();
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            assert!(app.get_home_picker_open());
            app.get_home_picker_session()
        };
        let original = open();
        labeled(&app, "Auto · Waiting for confirmation").invoke_accessible_default_action();
        assert_eq!(scopes.get(), 1);
        assert!(app.get_home_picker_open());

        let mut model = app.get_home_node_controls();
        model.auto_selection_busy = true;
        app.set_home_node_controls(model);
        labeled(&app, "Auto · Waiting for confirmation").invoke_accessible_default_action();
        assert_eq!(scopes.get(), 1);

        app.set_home_picker_open(false);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let reopened = open();
        let mut model = app.get_home_node_controls();
        model.auto_selection_busy = false;
        app.set_home_node_controls(model);
        binding::finish_home_auto_selection(&app, original, Ok("Old save"));
        assert!(
            app.get_home_picker_open(),
            "old receipt closed the new picker"
        );
        binding::finish_home_auto_selection(&app, original, Err("Old failure"));
        assert!(app.get_action_feedback().is_empty());
        binding::finish_home_auto_selection(&app, reopened, Ok(""));
        assert!(app.get_home_picker_open());
        binding::finish_home_auto_selection(&app, reopened, Err("Retry"));
        assert!(app.get_home_picker_open());
        assert_eq!(app.get_action_feedback(), "Retry");
        binding::finish_home_auto_selection(&app, reopened, Ok("Saved"));
        assert!(!app.get_home_picker_open());
        assert_eq!(app.get_action_feedback(), "Saved");
    }

    #[test]
    fn narrow_subscription_keeps_the_full_failure_label_and_fits_the_badge() {
        let app = set_up(3, 320);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.5,
            ..Default::default()
        });
        let title = "Subscription with a long name";
        let failure = "Subscription update failed, try again later";
        app.set_node_scopes(
            [NodeScope {
                id: "sub:team".into(),
                label: title.into(),
                count: "12".into(),
                failure: failure.into(),
                failure_short: "Failed".into(),
                ..Default::default()
            }]
            .into(),
        );
        for lang in [3, 4] {
            app.set_language(lang);
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            let tab = labeled(&app, &format!("{title}  12 · {failure}"));
            let badge = ElementQuery::from_root(&app)
                .match_id("NodesPane::notice")
                .find_first()
                .expect("visible failure badge");
            let offset = badge.absolute_position().x - tab.absolute_position().x;
            assert!(badge.size().width > 0. && badge.size().width <= tab.size().width / 2.);
            assert!(offset >= 0. && offset + badge.size().width <= tab.size().width);
        }
    }

    #[test]
    fn node_group_paging_returns_focus_to_each_edge_without_selecting_it() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 320);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_list_labels(NodeListLabels {
            previous_groups: "Earlier groups".into(),
            next_groups: "Later groups".into(),
            ..Default::default()
        });
        let view = app.as_weak();
        app.on_node_scope_requested(move |id| view.unwrap().set_node_scope(id));
        let long_name = ["Subscription with a name wider than the visible tab strip"; 4].join(" ");
        let groups = |count| {
            let mut tabs: Vec<_> = (0..count)
                .map(|i| NodeScope {
                    id: format!("{i}").into(),
                    label: format!("Subscription {i}").into(),
                    ..Default::default()
                })
                .collect();
            if let Some(tab) = tabs.get_mut(1) {
                tab.label = long_name.as_str().into();
                tab.count = "12".into();
                tab.failure = "Update failed".into();
            }
            ModelRc::new(VecModel::from(tabs))
        };
        let visible = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        let press = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            mock_elapsed_time(0);
        };
        app.set_node_scope("0".into());
        for (width, lang) in [(320, 2), (390, 2), (390, 4), (740, 2), (980, 4)] {
            app.set_viewport(ApplicationViewport {
                mobile: width < 740,
                ..Default::default()
            });
            app.window().set_size(PhysicalSize::new(width, 844));
            app.set_language(lang);
            app.set_node_scopes(groups(12));
            mock_elapsed_time(0);
            if width < 740 {
                let tab = labeled(&app, &format!("{long_name}  12 · Update failed"));
                assert!((44.0..=176.0).contains(&tab.size().width));
            } else {
                let tab = labeled(&app, &format!("{long_name} · 12 · Update failed"));
                assert!(tab.size().width <= width as f32);
            }
            assert!(!visible("Earlier groups"));
            for (arrow, from, to) in [("Later groups", "0", "11"), ("Earlier groups", "11", "0")] {
                let control = labeled(&app, arrow);
                let edge = labeled(&app, &format!("Subscription {from}"));
                let right = control.absolute_position().x > edge.absolute_position().x;
                assert_eq!(right, (to == "11") != (lang == 4));
                control.mock_single_click(PointerEventButton::Left);
                mock_elapsed_time(0);
                for _ in 0..24 {
                    if !visible(arrow) {
                        break;
                    }
                    press(Key::Return);
                }
                assert!(!visible(arrow));
                for key in [Key::Return, Key::Space] {
                    app.window()
                        .dispatch_event(WindowEvent::KeyPressRepeated { text: key.into() });
                }
                assert_eq!(app.get_node_scope(), from);
                press(Key::Space);
                assert_eq!(app.get_node_scope(), to);
            }
            app.set_node_scopes(groups(1));
            mock_elapsed_time(0);
            assert!(!visible("Earlier groups") && !visible("Later groups"));
            app.set_node_scopes(ModelRc::default());
            mock_elapsed_time(0);
        }
    }

    #[test]
    fn desktop_node_group_pages_overlap_a_complete_tab_in_both_directions() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 740);
        app.set_platform_font_family("FixedTestFont".into());
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_scope("0".into());
        app.set_node_list_labels(NodeListLabels {
            previous_groups: "Earlier groups".into(),
            next_groups: "Later groups".into(),
            ..Default::default()
        });
        let labels: Vec<_> = (0..18)
            .map(|index| format!("Subscription {index:02}"))
            .collect();
        let wide_labels: Vec<_> = labels
            .iter()
            .map(|label| format!("{label} regional relay"))
            .collect();
        let set_groups = |labels: &[String]| {
            app.set_node_scopes(ModelRc::new(VecModel::from(
                labels
                    .iter()
                    .enumerate()
                    .map(|(index, label)| NodeScope {
                        id: index.to_string().into(),
                        label: label.as_str().into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )));
            mock_elapsed_time(0);
        };
        let viewport = || {
            ElementQuery::from_root(&app)
                .match_id("NodesPane::tabs")
                .find_first()
                .expect("node group viewport")
        };
        let edge = |element: &ElementHandle, right: bool| {
            element.absolute_position().x + if right { element.size().width } else { 0. }
        };
        let fully_visible = |tab: &ElementHandle, strip: &ElementHandle| {
            edge(tab, false) >= edge(strip, false) - 1. && edge(tab, true) <= edge(strip, true) + 1.
        };
        for (lang, rtl) in [(2, false), (4, true)] {
            app.set_language(lang);
            set_groups(&labels);
            let strip = viewport();
            for (arrow, later) in [
                ("Later groups", true),
                ("Later groups", true),
                ("Earlier groups", false),
            ] {
                // Slint excludes offscreen tabs from the accessible tree.
                let mut visible = labels.iter().filter_map(|label| {
                    ElementQuery::from_root(&app)
                        .match_accessible_label(label.as_str())
                        .find_first()
                        .filter(|tab| fully_visible(tab, &strip))
                });
                let overlap = if later {
                    visible.next_back()
                } else {
                    visible.next()
                }
                .expect("a complete tab before paging");
                labeled(&app, arrow).mock_single_click(PointerEventButton::Left);
                mock_elapsed_time(0);
                let align_right = later == rtl;
                assert!((edge(&overlap, align_right) - edge(&strip, align_right)).abs() <= 1.);
                assert!(fully_visible(&overlap, &strip));
                assert_eq!(app.get_node_scope(), "0");
            }
            app.set_node_scopes(ModelRc::default());
            mock_elapsed_time(0);

            set_groups(&wide_labels);
            let strip = viewport();
            let first = labeled(&app, &wide_labels[0]);
            let next = labeled(&app, &wide_labels[1]);
            assert!(fully_visible(&first, &strip));
            assert!(next.size().width > strip.size().width / 2.);
            assert!(next.size().width <= strip.size().width);
            assert!(!fully_visible(&next, &strip));
            labeled(&app, "Later groups").mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(0);
            assert!(fully_visible(&next, &strip));
            assert!((edge(&next, rtl) - edge(&strip, rtl)).abs() <= 1.);
            assert_eq!(app.get_node_scope(), "0");
            app.set_node_scopes(ModelRc::default());
            mock_elapsed_time(0);
        }
    }

    #[test]
    fn nodes_auto_choice_and_subscription_failure_keep_their_scope() {
        let app = set_up(1, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_select_enabled(true);
        app.set_node_search_enabled(true);
        app.set_node_search("no visible node".into());
        app.set_node_scope("mesh".into());
        app.set_node_scopes(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeScope {
                id: "mesh".into(),
                label: "Mesh".into(),
                ..Default::default()
            },
            NodeScope {
                id: "sub:team".into(),
                label: "Team".into(),
                failure: "Update failed".into(),
                ..Default::default()
            },
        ])));
        let choice = |id: &str, name: &str| NodeRowView {
            id: id.into(),
            name: name.into(),
            status: "Waiting for confirmation".into(),
            auto_choice: true,
            ..Default::default()
        };
        app.set_node_auto_choices(slint::ModelRc::new(slint::VecModel::from(vec![choice(
            "auto:mesh",
            "Auto",
        )])));
        let scopes = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sent = scopes.clone();
        app.on_auto_scope_requested(move |page, scope| {
            assert_eq!(page, ApplicationPage::Nodes);
            sent.borrow_mut().push(scope.to_string());
        });
        app.on_node_select_requested(|_| panic!("Auto is a routing scope"));
        assert_eq!(
            labeled(&app, "Team · Update failed").accessible_enabled(),
            Some(true)
        );
        let auto = || labeled(&app, "Auto · Waiting for confirmation");
        auto().invoke_accessible_default_action();
        let mut model = app.get_home_node_controls();
        model.auto_selection_busy = true;
        app.set_home_node_controls(model.clone());
        assert_eq!(auto().accessible_enabled(), Some(false));
        auto().invoke_accessible_default_action();
        model.auto_selection_busy = false;
        app.set_home_node_controls(model);
        auto().invoke_accessible_default_action();
        assert_eq!(*scopes.borrow(), ["auto:mesh", "auto:mesh"]);
        assert_eq!(app.get_node_scope(), "mesh");
        assert_eq!(app.get_node_search(), "no visible node");

        app.set_node_scope("all".into());
        app.set_node_auto_choices(slint::ModelRc::new(slint::VecModel::from(vec![
            choice("auto:global", "Auto · All"),
            choice("auto:manual", "Auto · Manual"),
        ])));
        let manual = "Auto · Manual · Waiting for confirmation";
        labeled(&app, "Auto · All · Waiting for confirmation").invoke_accessible_default_action();
        labeled(&app, manual).invoke_accessible_default_action();
        assert_eq!(&scopes.borrow()[2..], ["auto:global", "auto:manual"]);

        app.set_node_batch(NodeBatchView {
            active: true,
            ..Default::default()
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label(manual)
            .find_all()
            .is_empty());
    }

    #[test]
    fn locate_current_clears_an_empty_view_and_keeps_the_anchor_when_reflowing() {
        let app = set_up(1, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_search_enabled(true);
        app.set_node_search("absent".into());
        app.set_node_list_labels(NodeListLabels {
            locate: "Locate".into(),
            locate_hint: "Locate current node".into(),
            ..Default::default()
        });
        let weak = app.as_weak();
        app.on_node_locate_requested(move || {
            let app = weak.unwrap();
            app.set_node_search("".into());
            let rows = (0..72)
                .map(|i| NodeRowView {
                    id: format!("row-{i}").into(),
                    name: "Same name".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            app.set_node_reveal_index(36);
        });
        let locate = || {
            let tools = node_tools(&app);
            if tools.accessible_expanded() != Some(true) {
                tools.mock_single_click(PointerEventButton::Left);
            }
            labeled(&app, "Locate current node").mock_single_click(PointerEventButton::Left);
        };
        locate();
        assert_eq!(app.get_node_search(), "absent");
        app.set_node_locate_id("row-36".into());
        locate();
        assert_eq!(app.get_node_search(), "");
        assert_eq!(node_tools(&app).accessible_expanded(), Some(false));
        let top = || {
            for _ in 0..2 {
                let _ = buttons(&app);
                slint::platform::update_timers_and_animations();
            }
            ElementQuery::from_root(&app)
                .match_predicate(|e| e.accessible_id().is_some_and(|id| id == "row-36"))
                .find_first()
                .unwrap()
                .absolute_position()
                .y
        };
        let y = top();
        assert!((110.0..405.0).contains(&y), "located row top {y}");
        app.set_node_preferred_list(true);
        assert!((top() - y).abs() < 2.0);
        locate();
        assert!((110.0..405.0).contains(&top()));
    }

    #[test]
    fn node_card_and_action_share_confirmation_and_discard_an_old_owner() {
        let app = set_up(1, 1060);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        let set_candidate = |direct, apply_label: &str| {
            app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
                NodeRowView {
                    id: "candidate".into(),
                    name: "Candidate".into(),
                    select_directly_with_action: direct,
                    selection_apply_label: apply_label.into(),
                    ..NodeRowView::default()
                },
            ])));
        };
        set_candidate(true, "");
        app.set_node_select_enabled(true);
        app.set_node_selection_requires_confirmation(true);
        app.set_node_selection_context("run-one".into());

        let requests = Rc::new(Cell::new(0));
        let seen = requests.clone();
        app.on_node_select_requested(move |id| {
            assert_eq!(id, "candidate");
            seen.set(seen.get() + 1);
        });

        labeled(&app, "Candidate · Set as Exit").invoke_accessible_default_action();
        assert_eq!(
            requests.get(),
            0,
            "the first card action only arms selection"
        );
        labeled(&app, "Click Again to Confirm").invoke_accessible_default_action();
        assert_eq!(requests.get(), 1, "the button confirms the same card");

        labeled(&app, "Set as Exit").mock_single_click(PointerEventButton::Left);
        assert_eq!(
            requests.get(),
            2,
            "the explicit desktop button uses a healthy node once"
        );

        set_candidate(false, "Confirm pending changes");
        labeled(&app, "Set as Exit").invoke_accessible_default_action();
        assert_eq!(
            requests.get(),
            2,
            "pending changes require confirmation even on the button"
        );
        labeled(&app, "Confirm pending changes").invoke_accessible_default_action();
        assert_eq!(requests.get(), 3, "confirmation uses the pending node");

        set_candidate(true, "");
        app.set_node_preferred_list(true);
        labeled(&app, "Candidate · Set as Exit").invoke_accessible_default_action();
        assert_eq!(
            requests.get(),
            3,
            "a connected list row also arms selection"
        );
        app.set_node_selection_context("run-two".into());
        labeled(&app, "Candidate · Set as Exit").invoke_accessible_default_action();
        assert_eq!(
            requests.get(),
            3,
            "a replaced owner must be confirmed again"
        );
        assert!(labeled(&app, "Click Again to Confirm").size().width > 0.0);

        app.set_node_selection_requires_confirmation(false);
        labeled(&app, "Candidate · Set as Exit").invoke_accessible_default_action();
        assert_eq!(requests.get(), 4, "a confirmed stopped owner selects once");
    }

    #[test]
    fn large_mobile_node_keeps_both_actions_in_the_visible_pane() {
        let app = set_up(1, 669);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            force_single_column: true,
            text_scale: 2.176,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_measure_enabled(true);
        app.set_node_more_label("More".into());
        app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeRowView {
                id: "first".into(),
                name: "简体繁體混排 Polaris-Duo-0123456789-ABCDEFGHIJKLMN".into(),
                protocol: "socks".into(),
                status: "未測".into(),
                ..Default::default()
            },
        ])));
        app.set_node_measurable_ids(slint::ModelRc::new(slint::VecModel::from(vec![
            "first".into()
        ])));

        for width in [669, 464] {
            app.window().set_size(PhysicalSize::new(width, 300));
            let badge = labeled(&app, "socks");
            let test = labeled(&app, "Test");
            let more = labeled(&app, "More");
            for button in [&test, &more] {
                assert!(button.size().height >= 44.);
                assert!(button.absolute_position().y + button.size().height <= 300.);
                assert!(
                    button.absolute_position().x
                        >= badge.absolute_position().x + badge.size().width
                );
            }
            assert!(test.absolute_position().x + test.size().width <= more.absolute_position().x);
            let position = test.absolute_position();
            app.set_node_measure_enabled(false);
            let busy = labeled(&app, "Test");
            assert_eq!(busy.accessible_enabled(), Some(false));
            assert_eq!(busy.absolute_position(), position);
            assert_eq!(labeled(&app, "More").accessible_enabled(), Some(true));
            app.set_node_measure_enabled(true);
        }
        app.set_node_measurable_ids(Default::default());
        app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeRowView {
                id: "invalid".into(),
                name: "Invalid".into(),
                protocol: "socks".into(),
                invalid_label: "Invalid node config, skipped at startup".into(),
                invalid_reason: "Invalid configuration".into(),
                ..Default::default()
            },
        ])));
        let warning = labeled(&app, "Invalid configuration");
        let protocol = labeled(&app, "socks");
        assert!(
            warning.absolute_position().x + warning.size().width <= protocol.absolute_position().x
        );
        assert!(
            protocol.absolute_position().y + protocol.size().height
                <= warning.absolute_position().y + warning.size().height
        );
    }

    #[test]
    fn large_node_row_text_keeps_status_and_actions_reachable_in_a_narrow_pane() {
        let app = set_up(1, 320);
        app.window().set_size(PhysicalSize::new(320, 720));
        let viewport = ApplicationViewport {
            mobile: true,
            force_single_column: true,
            text_scale: 2.,
            ..Default::default()
        };
        app.set_viewport(viewport.clone());
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_select_enabled(true);
        app.set_node_selection_requires_confirmation(true);
        app.set_node_selection_context("run".into());
        app.set_node_measure_enabled(true);
        app.set_node_more_label("More".into());
        app.set_node_has_route_badges(true);
        let name = "A very long shared name prefix with a distinct node suffix";
        let status = "Interrupted; last measurement was 76 milliseconds";
        app.set_node_rows(slint::ModelRc::from([NodeRowView {
            id: "candidate".into(),
            name: name.into(),
            status: status.into(),
            flag: slint::Image::from_rgb8(slint::SharedPixelBuffer::new(3, 2)),
            has_flag: true,
            protocol: "Shadowsocks".into(),
            endpoint_label: "Public exit".into(),
            mesh_route_label: "Routes need review".into(),
            tailnet_label: "Connected".into(),
            ..Default::default()
        }]));
        app.set_node_measurable_ids(slint::ModelRc::from(["candidate".into()]));

        let assert_row = |measure_label, pane: std::ops::Range<f32>, inline: bool| {
            let row = ElementQuery::from_root(&app)
                .match_predicate(|e| e.accessible_id().is_some_and(|id| id == "candidate"))
                .find_first()
                .unwrap();
            assert!(row
                .query_descendants()
                .match_type_name("Image")
                .match_predicate(|e| e.size().width > e.size().height)
                .find_first()
                .is_none());
            let title = labeled(&app, name);
            let status = labeled(&app, status);
            assert!(
                title.absolute_position().y + title.size().height <= status.absolute_position().y
            );
            let measure = labeled(&app, measure_label);
            let more = labeled(&app, "More");
            for button in [&measure, &more] {
                let p = button.absolute_position();
                assert!(button.size().height >= 44. && button.size().width >= 44.);
                assert!(p.x >= pane.start && p.x + button.size().width <= pane.end);
                if inline {
                    assert!(title.absolute_position().x + title.size().width <= p.x);
                } else {
                    assert!(title.absolute_position().y + title.size().height <= p.y);
                }
            }
            assert!(
                measure.absolute_position().x + measure.size().width <= more.absolute_position().x
                    || more.absolute_position().x + more.size().width
                        <= measure.absolute_position().x
            );
        };

        assert_row("Test", 0. ..320., false);
        let measured = Rc::new(Cell::new(0));
        let seen = measured.clone();
        app.on_node_measure_requested(move |id| {
            assert_eq!(id, "candidate");
            seen.set(seen.get() + 1);
        });
        let more = Rc::new(Cell::new(0));
        let seen = more.clone();
        app.on_node_editor_requested(move |action, id, _| {
            assert_eq!(action, NodeEditorAction::More);
            assert_eq!(id, "candidate");
            seen.set(seen.get() + 1);
        });
        let selected = Rc::new(Cell::new(0));
        let seen = selected.clone();
        app.on_node_select_requested(move |id| {
            assert_eq!(id, "candidate");
            seen.set(seen.get() + 1);
        });

        labeled(&app, "Test").mock_single_click(PointerEventButton::Left);
        labeled(&app, "More").mock_single_click(PointerEventButton::Left);
        assert_eq!((measured.get(), more.get(), selected.get()), (1, 1, 0));
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Set as Exit")
            .find_first()
            .is_none());
        labeled(&app, name).mock_single_click(PointerEventButton::Left);
        assert_eq!(selected.get(), 0);
        labeled(&app, &format!("{name} · Click Again to Confirm"))
            .invoke_accessible_default_action();
        assert_eq!(selected.get(), 1);

        app.window().set_size(PhysicalSize::new(1024, 720));
        app.set_viewport(ApplicationViewport {
            force_single_column: false,
            mobile_column_cap: 2,
            tabletop: true,
            ..viewport.clone()
        });
        assert_row("Test", 0. ..1024., true);

        app.set_android_portrait_split(true);
        app.set_language(4);
        app.window().set_size(PhysicalSize::new(660, 720));
        app.set_viewport(ApplicationViewport {
            inset_end: 340.,
            ..viewport
        });
        assert_row("تست", 340. ..660., false);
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
            assert_eq!(
                candidates.len(),
                1,
                "expected one named current exit group for {label}"
            );
            candidates.into_iter().next().unwrap()
        };
        let contains = |group: &ElementHandle, name: &str| {
            group
                .query_descendants()
                .match_accessible_role(AccessibleRole::Text)
                .match_accessible_label(name)
                .find_first()
                .is_some()
        };
        let mut state = HomeApplicationState::default();
        app.set_home(binding::model(&state.view()));
        let group = route_group("Exit Node");
        assert!(contains(&group, "—"));
        assert!(
            !contains(&group, "Exit Node"),
            "do not speak the heading twice"
        );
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
            CorePhase::Running(CoreRun {
                generation: 8,
                pid: 11,
                started_at: 1,
            }),
            ExitLabel::Named("Office route".into()),
        );
        app.set_home(binding::model(&state.view()));
        let group = route_group("Exit Node");
        assert!(contains(&group, "Office route"));
        assert_eq!((group.absolute_position(), group.size()), original_bounds);
        app.set_language(4);
        let group = route_group("نود خروجی");
        assert!(contains(&group, "Office route"));
        assert!(
            !contains(&group, "نود خروجی"),
            "do not speak the RTL heading twice"
        );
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
        app.set_home(binding::model(
            &state.view_since_at(&mut cursor, 1_000).unwrap(),
        ));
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

        app.set_home(binding::model(
            &state.view_since_at(&mut cursor, 3_001).unwrap(),
        ));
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
    fn dashboard_requires_desktop_opt_in_and_unlocked_settings() {
        let app = set_up(1, 1060);
        app.set_settings_enabled(true);
        app.set_full_navigation(true);
        labeled(&app, "Settings").invoke_accessible_default_action();
        let entered = Rc::new(Cell::new(None));
        let (seen, weak) = (entered.clone(), app.as_weak());
        app.on_settings_pane_changed(move || {
            seen.set(Some(weak.unwrap().get_selected_setting()));
        });
        labeled(&app, "Network").invoke_accessible_default_action();
        assert_eq!(entered.get(), Some(SettingsPane::Network));

        let has_dashboard = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Open Dashboard")
                .find_first()
                .is_some()
        };
        assert!(!has_dashboard());
        app.set_network_settings_data(NetworkSettingsModel {
            dashboard_enabled: true,
            ..Default::default()
        });
        assert!(has_dashboard());

        let openings = Rc::new(Cell::new(0));
        let sent = Rc::clone(&openings);
        app.on_open_dashboard_requested(move || sent.set(sent.get() + 1));
        app.set_open_dashboard_enabled(true);
        labeled(&app, "Open Dashboard").invoke_accessible_default_action();
        assert_eq!(openings.get(), 1);

        app.set_privacy_covered(true);
        assert!(!has_dashboard());
        app.set_privacy_covered(false);
        assert!(has_dashboard());
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            ..Default::default()
        });
        assert!(!has_dashboard());
    }

    #[test]
    fn unreadable_settings_are_not_system_defaults_and_compact_rtl_can_return() {
        let app = set_up(4, 400);
        app.set_full_navigation(true);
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
        scroll_row_right(&app, &labeled(&app, "تنظیمات"));
        labeled(&app, "خانه").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Home);
    }

    #[test]
    fn late_settings_navigation_cannot_reopen_disabled_page() {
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
    }

    #[test]
    fn desktop_tray_navigation_finishes_only_the_confirmed_destination() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            cancel: "Keep editing".into(),
            discard: "Discard changes".into(),
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Traffic,
            name: "Unsubmitted".into(),
            ..Default::default()
        });
        app.on_routing_rule_dirty(|draft| !draft.name.is_empty());
        app.invoke_open_tray_page(ApplicationPage::Settings);
        labeled(&app, "Keep editing").invoke_accessible_default_action();
        assert_eq!(app.get_routing_rule_draft().name, "Unsubmitted");
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        app.invoke_open_tray_page(ApplicationPage::Nodes);
        app.invoke_open_tray_page(ApplicationPage::Settings);
        labeled(&app, "Discard changes").invoke_accessible_default_action();
        assert!(!app.get_routing_rule_draft().open);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);

        for dirty in [false, true] {
            app.set_page(ApplicationPage::Routing);
            app.set_routing_rule_draft(RoutingRuleDraft {
                open: true,
                section: RoutingSection::Traffic,
                name: "Parent".into(),
                ..Default::default()
            });
            app.set_routing_entity_draft(RoutingEntityDraft {
                open: true,
                kind: RoutingEntityKind::Network,
                dirty,
                ..Default::default()
            });
            mock_elapsed_time(0);
            app.invoke_open_tray_page(ApplicationPage::Nodes);
            if dirty {
                assert!(app.get_routing_entity_draft().open);
                labeled(&app, "Discard changes").invoke_accessible_default_action();
            }
            mock_elapsed_time(0);
            assert!(!app.get_routing_entity_draft().open);
            assert_eq!(app.get_routing_rule_draft().name, "Parent");
            labeled(&app, "Discard changes").invoke_accessible_default_action();
            assert_eq!(app.get_page(), ApplicationPage::Nodes);
        }

        app.invoke_open_tray_page(ApplicationPage::Settings);
        app.set_backup_enabled(true);
        app.invoke_show_backup(true);
        app.set_backup_copy(BackupCopy {
            cancel: "Keep backup".into(),
            discard_button: "Discard preview".into(),
            ..Default::default()
        });
        app.set_backup_data(BackupModel {
            preview: true,
            ..Default::default()
        });
        let weak = app.as_weak();
        app.on_backup_requested(move |action| {
            if action == BackupAction::Leave {
                return;
            }
            let ui = weak.upgrade().unwrap();
            let leave = action == BackupAction::RequestLeave;
            ui.set_backup_data(BackupModel {
                preview: action != BackupAction::ConfirmDiscard,
                discarding: leave,
                leave_after_discard: leave,
                ..Default::default()
            });
        });
        app.invoke_open_tray_page(ApplicationPage::Nodes);
        labeled(&app, "Keep backup").invoke_accessible_default_action();
        assert!(app.get_backup_settings_open());
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        app.invoke_open_tray_page(ApplicationPage::Nodes);
        labeled(&app, "Discard preview").invoke_accessible_default_action();
        assert!(!app.get_backup_settings_open());
        assert_eq!(app.get_page(), ApplicationPage::Nodes);

        app.set_node_editor_model(NodeEditorModel {
            open: true,
            show_paste: true,
            ..Default::default()
        });
        app.set_node_import_draft("Unsubmitted".into());
        app.invoke_open_tray_page(ApplicationPage::Settings);
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        assert_eq!(app.get_node_import_draft(), "Unsubmitted");
    }

    #[test]
    fn desktop_sidebar_reaches_each_rule_section_and_retains_the_selection_when_collapsed() {
        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_desktop_window_frame_enabled(true);
        let collapsed = Rc::new(Cell::new(None));
        let readback = collapsed.clone();
        app.on_sidebar_toggled(move |value| readback.set(Some(value)));
        // English uses “Routing” for both the group heading and the actionable destination.
        let button = |name: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(name)
                .find_all()
                .into_iter()
                .find(|item| {
                    item.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
                })
                .unwrap_or_else(|| panic!("missing sidebar button {name}"))
        };
        let expanded = button("Nodes").size().width;
        for (name, section) in [
            ("DNS", RoutingSection::Dns),
            ("Network Profiles", RoutingSection::Networks),
            ("App Policy", RoutingSection::Applications),
            ("Rule Resources", RoutingSection::Resources),
            ("Routing", RoutingSection::Traffic),
        ] {
            button(name).mock_single_click(PointerEventButton::Left);
            assert_eq!(app.get_page(), ApplicationPage::Routing, "{name}");
            assert_eq!(app.get_routing_section(), section, "{name}");
        }
        button("Collapse Sidebar").mock_single_click(PointerEventButton::Left);
        assert_eq!(collapsed.get(), Some(true));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(250);
        assert!(button("Nodes").size().width < expanded);
        button("DNS").invoke_accessible_default_action();
        button("Expand Sidebar").invoke_accessible_default_action();
        assert_eq!(collapsed.get(), Some(false));
        assert_eq!(app.get_routing_section(), RoutingSection::Dns);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(250);
        assert_eq!(button("Nodes").size().width, expanded);

        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_backup_enabled(true);
        button("Settings").invoke_accessible_default_action();
        assert!(app.get_show_general_settings());
        button("Display").invoke_accessible_default_action();
        assert!(!app.get_show_general_settings());
        assert!(!app.get_network_settings_open());
        app.invoke_open_tray_page(ApplicationPage::Settings);
        assert!(app.get_show_general_settings());
        for name in ["Network", "DNS", "TUN"] {
            button(name).mock_single_click(PointerEventButton::Left);
            assert!(app.get_network_settings_open(), "{name}");
            assert_eq!(app.get_coex_report_visible(), name == "Network");
            if name == "Network" {
                app.set_network_settings_data(NetworkSettingsModel {
                    confirmation_at_clear_proxy: true,
                    confirmation_title: "Clear system proxy?".into(),
                    cancel: "Cancel clear".into(),
                    busy: true,
                    ..Default::default()
                });
            } else {
                // A pending clear must never leave a disabled page with no cancel control.
                button("Cancel clear");
            }
        }
        app.set_network_settings_data(Default::default());
        button("Collapse Sidebar").invoke_accessible_default_action();
        button("Backup").invoke_accessible_default_action();
        assert!(app.get_backup_settings_open());
        let requested = Rc::new(Cell::new(None));
        let receipt = requested.clone();
        app.on_backup_requested(move |action| receipt.set(Some(action)));
        app.set_backup_data(BackupModel {
            preview: true,
            ..Default::default()
        });
        app.window().set_size(PhysicalSize::new(680, 515));
        button("Home").invoke_accessible_default_action();
        assert_eq!(requested.take(), Some(BackupAction::RequestLeave));
        assert!(app.get_backup_settings_open());
        app.set_backup_data(BackupModel {
            busy: true,
            ..Default::default()
        });
        app.invoke_open_helper_settings();
        assert!(app.get_backup_settings_open());
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        assert!(requested.take().is_none());
        app.set_backup_data(Default::default());
        app.window().set_size(PhysicalSize::new(1060, 515));
        button("Update").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Update);
        assert!(!app.get_backup_settings_open());
        app.set_desktop_preferences(DesktopSettingsModel {
            check_update: "Check for Updates".into(),
            ..Default::default()
        });
        app.set_update_check_enabled(true);
        let checked = Rc::new(Cell::new(false));
        let called = checked.clone();
        app.on_check_for_update(move || called.set(true));
        button("Check for Updates").invoke_accessible_default_action();
        assert!(checked.get());
        app.set_update(PageData {
            status: PageStatus::Ready,
            empty: "No update available".into(),
            ..Default::default()
        });
        labeled(&app, "No update available");
        let notes = "First line\nSecond line";
        let notes_label = "Release Notes · v1.2.3";
        let contains = |label| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        assert!(!contains(notes_label));
        let download = Rc::new(Cell::new(None));
        let request = download.clone();
        app.on_desktop_settings_requested(move |action, _, version| {
            request.set(Some((action, version.to_string())));
        });
        let mut update = DesktopUpdateTransfer {
            visible: true,
            offered_version: "v1.2.3".into(),
            download: "Download update".into(),
            release_notes_label: notes_label.into(),
            release_notes: notes.into(),
            ..Default::default()
        };
        app.set_desktop_update_transfer(update.clone());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(download.take().is_none());
        button("Download update").invoke_accessible_default_action();
        assert_eq!(
            download.take(),
            Some((
                DesktopSettingsAction::DownloadOfferedUpdate,
                "v1.2.3".into()
            ))
        );
        assert!(!contains(notes));
        button(notes_label).invoke_accessible_default_action();
        assert!(labeled(&app, notes).size().height > 0.0);
        button(notes_label).invoke_accessible_default_action();
        assert!(!contains(notes));
        button(notes_label).invoke_accessible_default_action();
        update.offered_version = "v1.2.4".into();
        update.release_notes_label = "Release Notes · v1.2.4".into();
        update.release_notes = "Next release".into();
        app.set_desktop_update_transfer(update);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(!contains(notes) && !contains("Next release"));
        button("Download update").invoke_accessible_default_action();
        assert_eq!(
            download.take(),
            Some((
                DesktopSettingsAction::DownloadOfferedUpdate,
                "v1.2.4".into()
            ))
        );
        button("Back to App").invoke_accessible_default_action();
        assert!(app.get_sidebar_collapsed());
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        assert_eq!(app.get_routing_section(), RoutingSection::Dns);

        button("Home").invoke_accessible_default_action();
        let mut details = app.get_home_details();
        details.doh_notice.title = "Encrypted DNS blocked".into();
        details.doh_notice.action = "Review DNS".into();
        app.set_home_details(details);
        let mut home = app.get_home();
        home.phase = 3;
        app.set_home(home);
        button("Review DNS").invoke_accessible_default_action();
        assert_eq!(app.get_selected_setting(), SettingsPane::Dns);
        button("Back to App").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Home);
    }

    #[test]
    fn desktop_window_drag_reaches_the_space_above_the_sidebar_and_main_pane() {
        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_desktop_window_frame_enabled(true);
        let drags = Rc::new(Cell::new(0));
        let seen = drags.clone();
        app.on_desktop_window_action(move |action, _, _| {
            assert_eq!(action, DesktopWindowAction::Drag);
            seen.set(seen.get() + 1);
        });
        for x in [400., 42.] {
            let count = drags.get();
            let button = PointerEventButton::Left;
            let mut position = LogicalPosition::new(x, 14.);
            app.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            for dx in [8., 15.] {
                position.x = x + dx;
                app.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
            }
            app.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(drags.get(), count + 1, "drag at x={x}");
        }
    }

    #[test]
    fn desktop_window_buttons_clear_the_right_sidebar_toggle() {
        let app = set_up(4, 1060);
        app.set_full_navigation(true);
        app.set_desktop_window_frame_enabled(true);
        let mut labels = app.get_desktop_window_labels();
        labels.minimize = "Minimize".into();
        app.set_desktop_window_labels(labels);

        let minimize = labeled(&app, "Minimize");
        let collapse = labeled(&app, "جمع کردن نوار کناری");
        assert!(
            collapse.absolute_position().y
                >= minimize.absolute_position().y + minimize.size().height
        );
        collapse.mock_single_click(PointerEventButton::Left);
        assert!(app.get_sidebar_collapsed());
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
        app.invoke_show_settings(true);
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
        app.window().set_size(PhysicalSize::new(1060, 975));
        app.set_desktop_settings_enabled(true);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Check for Updates")
            .find_first()
            .is_none());
        app.set_desktop_settings_enabled(false);
        let display = labeled(&app, "Display");
        display.invoke_accessible_default_action();
        labeled(&app, "Appearance");
        labeled(&app, "Home").invoke_accessible_default_action();
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("#MadeWithSlint")
            .find_first()
            .is_none());
    }

    fn publish_pending_node_changes(app: &Dashboard) {
        use polaris_application_ui::{HomeApplicationState, PendingApplication};

        let mut state = HomeApplicationState::default();
        state.observe_pending(PendingApplication::SavedNodes(1));
        app.set_home(binding::model(&state.view()));
        app.set_home_actions(HomeActions {
            can_apply: true,
            can_reset: true,
            ..Default::default()
        });
    }

    #[test]
    fn pending_hidden_means_no_action_nodes() {
        let app = set_up(1, 1060);
        let pending_actions = || {
            buttons(&app)
                .into_iter()
                .filter(|item| {
                    item.accessible_label()
                        .is_some_and(|label| matches!(label.as_str(), "Apply Now" | "Reset"))
                })
                .count()
        };
        assert_eq!(pending_actions(), 0);
        publish_pending_node_changes(&app);
        assert_eq!(pending_actions(), 2);
        app.set_home(HomeModel::default());
        assert_eq!(pending_actions(), 0);
    }

    #[test]
    fn reconnect_notice_outlives_the_diff_without_offering_another_apply() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = set_up(1, 980);
        publish_pending_node_changes(&app);
        let before = labeled(&app, "Apply Now").absolute_position();
        app.set_page(ApplicationPage::Nodes);
        mock_elapsed_time(0);
        assert_eq!(labeled(&app, "Apply Now").absolute_position(), before);
        app.set_home(HomeModel::default());
        app.set_pending_model(PendingModel {
            tracking_restart: true,
            message: "Reconnect scheduled".into(),
            review: "Review".into(),
            ..Default::default()
        });
        let cancels = Rc::new(Cell::new(0));
        let received = cancels.clone();
        app.on_pending_requested(move |action, ticket, _| {
            assert_eq!(action, PendingAction::Cancel);
            assert_eq!(ticket, "current");
            received.set(received.get() + 1);
        });
        for mobile in [false, true] {
            if mobile {
                app.window().set_size(PhysicalSize::new(390, 700));
                app.set_viewport(ApplicationViewport {
                    mobile: true,
                    ..Default::default()
                });
            }
            mock_elapsed_time(0);
            let review = labeled(&app, "Review");
            assert!(review.absolute_position().y >= before.y);
            assert!(
                review.absolute_position().x + review.size().width
                    < app.window().size().width as f32
            );
            labeled(&app, "Reconnect scheduled");
            assert!(!buttons(&app)
                .iter()
                .any(|b| b.accessible_label().as_deref() == Some("Apply Now")));
            let mut model = app.get_pending_model();
            model.open = true;
            model.ticket = "current".into();
            model.cancel = "Close".into();
            app.set_pending_model(model.clone());
            mock_elapsed_time(0);
            let _ = labeled(&app, "Close");
            let start = cancels.get();
            for key in [if mobile { Key::Backtab } else { Key::Tab }, Key::Escape] {
                let text: slint::SharedString = key.into();
                app.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                app.window()
                    .dispatch_event(WindowEvent::KeyReleased { text });
                mock_elapsed_time(0);
            }
            assert_eq!(cancels.get(), start + 1);
            model.open = false;
            app.set_pending_model(model);
            mock_elapsed_time(0);
        }
        app.set_pending_model(PendingModel::default());
        mock_elapsed_time(0);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Reconnect scheduled")
            .find_first()
            .is_none());
    }

    #[test]
    fn pointer_keyboard_and_accessibility_use_the_intended_callbacks() {
        let app = set_up(1, 1060);
        publish_pending_node_changes(&app);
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
    fn vpn_auth_submit_avoids_the_floating_keyboard() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use slint::{ModelRc, VecModel};

        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 700));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_vpn_auth(VpnAuthModel {
            ticket: "auth-ticket".into(),
            title: "VPN authentication".into(),
            fields: ModelRc::new(VecModel::from(vec![VpnAuthField {
                label: "Verification code".into(),
                kind: VpnAuthInputKind::Text,
                ..Default::default()
            }])),
            can_submit: true,
            can_cancel: true,
            submit: "Submit VPN authorization".into(),
            cancel: "Cancel VPN authorization".into(),
            ..Default::default()
        });
        let request = Rc::new(Cell::new(None));
        let received = request.clone();
        app.on_vpn_auth_requested(move |ticket, action| received.set(Some((ticket, action))));

        mock_elapsed_time(0);
        let submit = labeled(&app, "Submit VPN authorization");
        let original = submit.absolute_position();
        let size = submit.size();
        let keyboard = ChromeBox {
            x: original.x + size.width / 4.,
            y: original.y + size.height / 2. - 75.,
            w: size.width / 2.,
            h: 150.,
        };
        app.set_mobile_keyboard_occlusion(keyboard.clone());
        mock_elapsed_time(0);
        let y = submit.absolute_position().y;
        assert!(
            y + submit.size().height <= keyboard.y || y >= keyboard.y + keyboard.h,
            "the submit button remains behind the floating keyboard"
        );
        submit.mock_single_click(PointerEventButton::Left);
        let (ticket, action) = request
            .take()
            .expect("the relocated submit button is clickable");
        assert_eq!(ticket.as_str(), "auth-ticket");
        assert_eq!(action, VpnAuthAction::Submit);

        app.set_mobile_keyboard_occlusion(ChromeBox::default());
        mock_elapsed_time(0);
        assert_eq!(submit.absolute_position(), original);
    }

    #[test]
    fn privacy_password_and_unlock_avoid_the_floating_keyboard() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 700));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_top: 24.,
            inset_bottom: 18.,
            ..Default::default()
        });
        app.set_privacy_password_enabled(true);
        app.set_privacy_covered(true);
        let result = Rc::new(Cell::new(slint::SharedString::default()));
        let received = result.clone();
        app.on_privacy_unlock_password(move |password| received.set(password));

        mock_elapsed_time(0);
        let password = labeled(&app, "Polaris Password");
        let unlock = labeled(&app, "Unlock");
        let password_at = password.absolute_position();
        let unlock_at = unlock.absolute_position();
        app.set_privacy_feedback("Incorrect password".into());
        mock_elapsed_time(0);
        assert_eq!(password.absolute_position(), password_at);
        assert_eq!(unlock.absolute_position(), unlock_at);
        app.set_privacy_feedback("".into());
        mock_elapsed_time(0);
        let x = password_at.x + password.size().width / 4.;
        let keyboard = ChromeBox {
            x,
            y: unlock_at.y + unlock.size().height / 2. - 75.,
            w: unlock_at.x + unlock.size().width - x,
            h: 150.,
        };
        password.mock_single_click(PointerEventButton::Left);
        app.set_mobile_keyboard_occlusion(keyboard.clone());
        mock_elapsed_time(0);
        for item in [&password, &unlock] {
            let y = item.absolute_position().y;
            assert!(
                y + item.size().height <= keyboard.y || y >= keyboard.y + keyboard.h,
                "the password row remains behind the floating keyboard"
            );
        }
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
        unlock.mock_single_click(PointerEventButton::Left);
        assert_eq!(result.take(), "x");

        app.set_mobile_keyboard_occlusion(ChromeBox::default());
        mock_elapsed_time(0);
        assert_eq!(password.absolute_position(), password_at);
        assert_eq!(unlock.absolute_position(), unlock_at);

        // A docked keyboard can shrink the surface without a floating obstruction.
        app.window().set_size(PhysicalSize::new(390, 170));
        mock_elapsed_time(0);
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(195., 80.),
            delta_x: 0.,
            delta_y: -240.,
        });
        mock_elapsed_time(0);
        for item in [&password, &unlock] {
            let y = item.absolute_position().y;
            assert!(
                y >= 24. && y + item.size().height <= 152.,
                "unreachable unlock at {y}"
            );
        }
        app.window().set_size(PhysicalSize::new(390, 700));
        mock_elapsed_time(0);
        assert_eq!(unlock.absolute_position(), unlock_at);
    }

    #[test]
    fn real_pending_receipts_show_notices_without_authorized_actions() {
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
    }

    #[test]
    fn observed_exit_respects_running_state() {
        let app = set_up(1, 1060);
        let has_label = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};
        let mut state = HomeApplicationState::default();
        state.observe_core(CorePhase::Stopped, ExitLabel::Named("stale config".into()));
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("stale config"));
        let direct = "2001:db8::1";
        app.set_desktop_direct_address(direct.into());
        assert!(has_label(direct));
        app.set_page(ApplicationPage::Nodes);
        assert!(has_label(direct));
        app.set_privacy_covered(true);
        assert!(!has_label(direct));
        app.set_privacy_covered(false);
        app.set_page(ApplicationPage::Home);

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
        assert!(!has_label(direct));

        state.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Confirmed outlet"));
        assert!(!has_label(direct));
    }

    #[test]
    fn saved_caption_reaches_existing_home_exit_only_when_confirmed_stopped() {
        use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, HomeApplicationState};
        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_home_node_controls(HomeNodeControls {
            current_display_name: "香港 02".into(),
            current_display_address: "example.net:443".into(),
            current_measurable_id: "hk-2".into(),
            ..Default::default()
        });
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
        assert!(has_label("example.net:443"));
        let measurements = Rc::new(Cell::new(0));
        let seen = measurements.clone();
        app.on_measure_current_node_requested(move |id| {
            assert_eq!(id, "hk-2");
            seen.set(seen.get() + 1);
        });
        app.on_network_check_requested(|| panic!("a stopped tunnel has no exit to probe"));
        labeled(&app, "Test Current").invoke_accessible_default_action();
        assert_eq!(measurements.get(), 1);

        state.observe_saved_stopped_exit(ExitLabel::Direct);
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("example.net:443"));
        assert!(has_label("Direct"));
        assert!(!has_label("Direct (No Chain)"));
        state.observe_saved_stopped_exit(ExitLabel::Blocked);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Blocked"));

        state.observe_core(CorePhase::Starting, ExitLabel::Unknown);
        state.observe_saved_stopped_exit(ExitLabel::Named("late saved".into()));
        app.set_home(binding::model(&state.view()));
        assert!(!has_label("Blocked") && !has_label("late saved"));

        let running = CorePhase::Running(CoreRun {
            generation: 5,
            pid: 7,
            started_at: 9,
        });
        state.observe_core(running, ExitLabel::Direct);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Direct"));
        assert!(!has_label("Direct (No Chain)"));
        assert!(!has_label("Disconnected"));
        state.observe_core(running, ExitLabel::Named("香港 02".into()));
        app.set_home(binding::model(&state.view()));
        app.set_home_network_check_enabled(true);
        let checks = Rc::new(Cell::new(0));
        let seen = checks.clone();
        app.on_network_check_requested(move || seen.set(seen.get() + 1));
        labeled(&app, "Check").invoke_accessible_default_action();
        assert_eq!((measurements.get(), checks.get()), (2, 1));
        app.set_home_network_check_cooling(true);
        labeled(&app, "Test Current").invoke_accessible_default_action();
        assert_eq!((measurements.get(), checks.get()), (3, 1));
    }

    #[test]
    fn replaced_running_exit_epoch_does_not_reset_the_mounted_traffic_card() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor,
            PendingApplication, RateSample,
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
        let publish =
            |state: &mut HomeApplicationState, cursor: &mut HomeViewCursor, generation| {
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
        state.observe_core(
            CorePhase::Running(run),
            ExitLabel::Named("Old outlet".into()),
        );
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
        state.observe_core(
            CorePhase::Running(run),
            ExitLabel::Named("New outlet".into()),
        );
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
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeStoppedFault,
        };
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
        use polaris_application_ui::{
            CorePhase, ExitLabel, HomeApplicationState, HomeStoppedFault,
        };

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
            assert!(
                buttons(&app).is_empty(),
                "no fake Helper or Settings action"
            );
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
        use polaris_application_ui::{
            home_adaptive::{place_in_viewport, MobileHomeGeometry},
            mobile_chrome::Rect,
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, RateSample,
        };

        i_slint_backend_testing::init_no_event_loop();
        let window = HomeCardsInSafePanes::new().unwrap();
        window.window().set_size(PhysicalSize::new(740, 420));
        window.show().unwrap();
        let pane = |x, width| Rect {
            x,
            y: 0.,
            width,
            height: 380.,
        };
        let panes = place_in_viewport(
            MobileHomeGeometry::Book {
                panes: [pane(14., 330.), pane(370., 340.)],
                qualified_outer_tracks: true,
            },
            1.,
            false,
        )
        .unwrap();
        let slot = |r: Rect| PaneSlot {
            left: r.x,
            span: r.width,
        };
        window.set_exit(slot(panes[0]));
        window.set_trend(slot(panes[1]));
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
    fn flow_draws_live_paths_and_breaks_on_reprime() {
        use polaris_application_ui::{
            CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
        };

        let app = set_up(1, 1060);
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
        assert!(!exists("actual-download"));
        assert!(!has_axis());
        assert!(!exists("rate-tick"));
        assert!(!exists("time-tick"));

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
        assert_eq!(app.get_home().download.as_str(), "30 B/s");
        assert!(has_axis());
        assert!(exists("rate-tick"));
        assert!(exists("time-tick"));

        let stale = state.view_since_at(&mut cursor, 7001).unwrap();
        app.set_home(binding::model(&stale));
        assert!(exists("actual-download"));
        assert_eq!(app.get_home().download.as_str(), "—");
        assert!(
            has_axis(),
            "historic paths retain their scale without claiming a live rate"
        );

        state.observe_core(CorePhase::Stopped, ExitLabel::Unknown);
        app.set_home(binding::model(
            &state.view_since_at(&mut cursor, 7100).unwrap(),
        ));
        assert!(!exists("actual-download"));
        assert!(!exists("actual-upload"));
        assert!(!has_axis());
        assert!(!exists("rate-tick"));
        assert!(!exists("time-tick"));
    }

    #[test]
    fn topology_waits_for_the_current_search_result_and_preserves_stopped() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};
        use slint::{ModelRc, SharedString, VecModel};

        let app = set_up(1, 1060);
        // Keep the centered stopped label in the visible part of the home scrollport.
        app.window().set_size(PhysicalSize::new(1060, 1150));
        app.set_routing_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        app.set_home_flow_copy(HomeFlowCopy {
            search: "Search topology".into(),
            rule_back: "Back from topology rules".into(),
            compact: StudyLabels {
                title: "Connection Flow".into(),
                loading: "Loading topology".into(),
                empty: "No active connections".into(),
                no_match: "No matches".into(),
                stopped: "Proxy stopped".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(app.get_home_flow_width() > 0.0);
        let publish = |query: &str, phase| {
            app.set_home_flow(HomeFlow {
                query: query.into(),
                phase,
                ..Default::default()
            });
        };
        let exists = |label| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };

        publish("", StudyPhase::Empty);
        assert!(exists("No active connections"));

        // Use the observed host from the Rust projection test at the Dashboard's
        // HomeFlow boundary. Its nonempty rule subject is what makes it actionable.
        let width = app.get_home_flow_width();
        let host = "observed.example";
        let host_label = "observed.example · 3";
        let live = HomeFlow {
            phase: StudyPhase::Live,
            generation: "42".into(),
            total: 3,
            width,
            height: app.get_home_flow_height(),
            nodes: ModelRc::new(VecModel::from(vec![HomeFlowNode {
                id: "mid-observed.example".into(),
                title: host.into(),
                count: 3,
                column: HomeFlowColumn::Host,
                tone: HomeFlowTone::Proxy,
                x: width / 2.,
                y: 84.,
                size: 22.,
                rule_subject: host.into(),
                ..Default::default()
            }])),
            ..Default::default()
        };
        let openings = Rc::new(Cell::new(0));
        let seen = openings.clone();
        let window = app.as_weak();
        app.on_home_host_rule_requested(move |subject| {
            assert_eq!(subject.as_str(), host);
            seen.set(seen.get() + 1);
            window.unwrap().set_home_rule_plan(PageData {
                status: PageStatus::Ready,
                rows: ModelRc::new(VecModel::from(vec![PageRow {
                    id: "preview".into(),
                    title: "Rule options".into(),
                    ..Default::default()
                }])),
                ..Default::default()
            });
        });
        let press = |key: Key| {
            let text: SharedString = key.into();
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            mock_elapsed_time(0);
        };
        let back = "Back from topology rules";
        app.set_home_flow(live.clone());
        let node = labeled(&app, host_label);
        assert_eq!(node.accessible_role(), Some(AccessibleRole::Button));
        let origin = node.absolute_position();
        let size = node.size();
        let position =
            LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.);
        node.mock_single_click(PointerEventButton::Left);
        assert_eq!(openings.get(), 1);
        assert!(exists(back));
        for (key, count) in [(Key::Return, 2), (Key::Space, 3)] {
            press(Key::Escape);
            assert!(!exists(back));
            press(key);
            assert_eq!(
                openings.get(),
                count,
                "Escape should return focus to the host"
            );
            assert!(exists(back));
        }
        press(Key::Escape);
        labeled(&app, host_label).invoke_accessible_default_action();
        assert_eq!(openings.get(), 4);
        assert!(exists(back));

        app.set_home_flow_query("assets".into());
        app.set_home_flow(live);
        mock_elapsed_time(0);
        assert!(exists("Loading topology"));
        assert!(!exists("No active connections"));
        assert!(!exists(host_label));
        assert!(!exists(back));
        let button = PointerEventButton::Left;
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        press(Key::Return);
        assert_eq!(
            openings.get(),
            4,
            "the stale host must not reopen rule options"
        );
        assert!(!exists(back));

        publish("assets", StudyPhase::NoMatch);
        assert!(exists("No matches"));
        app.set_home_flow_query("assets.example".into());
        assert!(exists("Loading topology"));
        assert!(!exists("No matches"));
        publish("assets.example", StudyPhase::NoMatch);
        assert!(exists("No matches"));
        assert!(!exists("Loading topology"));

        publish("assets", StudyPhase::Stopped);
        labeled(&app, "Search topology").set_accessible_value("music");
        assert_eq!(app.get_home_flow_query().as_str(), "music");
        assert!(exists("Proxy stopped"));
        assert!(!exists("Loading topology"));

        app.set_language(4);
        app.window().set_size(PhysicalSize::new(520, 1150));
        app.set_home_flow_query("".into());
        app.set_home_flow(HomeFlow {
            phase: StudyPhase::Live,
            total: 3,
            max_host: 3,
            hosts: ModelRc::new(VecModel::from(vec![StudyHost {
                name: host.into(),
                count: 3,
                ..Default::default()
            }])),
            ..Default::default()
        });
        mock_elapsed_time(0);
        let compact = labeled(&app, host_label);
        assert_eq!(compact.accessible_role(), Some(AccessibleRole::Text));
        assert!(compact.absolute_position().x >= 0.);
        assert!(compact.absolute_position().x + compact.size().width <= 520.);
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
        let run = CoreRun {
            generation: 8,
            pid: 11,
            started_at: 1,
        };
        state.observe_core(CorePhase::Running(run), ExitLabel::Direct);
        let receipt = |observed_at_ms, measured| RateSample {
            generation: run.generation,
            observed_at_ms,
            measured,
        };
        let publish = |state: &HomeApplicationState, cursor: &mut HomeViewCursor, now_ms| {
            app.set_home(binding::model(
                &state.view_since_at(cursor, now_ms).unwrap(),
            ));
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
        assert_eq!(
            app.get_home().download_path.as_str().matches('C').count(),
            1
        );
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
        }
        app.set_language(1);
        state.observe_core_status(phase, ExitLabel::Direct, false);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Connected"));
        state.observe_core_status(CorePhase::Unavailable, ExitLabel::Direct, true);
        app.set_home(binding::model(&state.view()));
        assert!(has_label("Proxy unavailable"));
        assert!(!has_label("Waiting for network"));
    }

    #[test]
    fn narrow_phone_does_not_expand_the_viewport() {
        let app = set_up(4, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.window().set_size(PhysicalSize::new(390, 844));
        publish_pending_node_changes(&app);
        labeled(&app, "همین حالا اعمال کن");
        assert_eq!(app.window().size().width, 390);
        for button in buttons(&app) {
            let p = button.absolute_position();
            assert!(p.x >= 0.0 && p.x + button.size().width <= 390.0);
        }
    }

    #[test]
    fn mobile_account_action_keeps_node_identity_and_returns_to_the_list() {
        let app = set_up(1, 375);
        app.set_page(ApplicationPage::Nodes);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        let item = NodeEditorButton {
            action: NodeEditorAction::TailscaleAccount,
            label: "Account actions".into(),
            key: "ts-b".into(),
            ..Default::default()
        };
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            menu: true,
            controls: slint::ModelRc::from([item]),
            ..Default::default()
        });
        let weak = app.as_weak();
        app.on_node_editor_requested(move |action, id, _| {
            assert_eq!(action, NodeEditorAction::TailscaleAccount);
            assert_eq!(id, "ts-b");
            let app = weak.unwrap();
            app.set_node_editor_model(Default::default());
            app.set_mesh_draft(MeshDraft {
                id,
                ..Default::default()
            });
            app.set_mesh_model(MeshModel {
                form_open: true,
                account_entry: true,
                can_login: true,
                login: "Sign in".into(),
                login_confirmation: "Reconnection may be necessary".into(),
                confirm: "Confirm".into(),
                save: "Save settings".into(),
                ..Default::default()
            });
            app.set_mesh_editor_open(true);
        });
        let weak = app.as_weak();
        app.on_mesh_action(move |action, _, draft| {
            assert_eq!(action, MeshAction::Close);
            assert_eq!(draft.id, "ts-b");
            weak.unwrap().set_mesh_editor_open(false);
        });
        labeled(&app, "Account actions").mock_single_click(PointerEventButton::Left);
        assert!(app.get_mesh_editor_open());
        let sign_in = labeled(&app, "Sign in");
        assert!(sign_in.absolute_position().y >= 0.);
        assert!(sign_in.absolute_position().y + sign_in.size().height <= 515.);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Save settings")
            .find_first()
            .is_none());
        sign_in.mock_single_click(PointerEventButton::Left);
        app.window().dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Return.into(),
        });
        labeled(&app, "Confirm");
        assert!(app.invoke_application_back());
        assert!(!app.get_mesh_editor_open());
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
    }

    #[test]
    fn mobile_node_menu_docks_row_actions_and_leaves_the_native_header_to_uikit() {
        let app = set_up(1, 390);
        app.set_page(ApplicationPage::Nodes);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        let rows = [
            (NodeEditorAction::Connect, "Connect"),
            (NodeEditorAction::CopyLink, "Copy link"),
            (NodeEditorAction::Duplicate, "Clone"),
            (NodeEditorAction::Edit, "Edit"),
            (NodeEditorAction::Remove, "Delete"),
        ]
        .map(|(action, label)| NodeEditorButton {
            action,
            label: label.into(),
            ..Default::default()
        });
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            menu: true,
            heading: "Node A".into(),
            close_label: "Close menu".into(),
            controls: rows.into(),
            ..Default::default()
        });
        let action = Rc::new(Cell::new(None));
        let sent = action.clone();
        app.on_node_editor_requested(move |kind, _, _| sent.set(Some(kind)));
        let first = labeled(&app, "Connect");
        let last = labeled(&app, "Delete");
        assert_eq!(first.absolute_position().x, 16.);
        assert_eq!(first.size().width, 358.);
        assert_eq!(
            last.absolute_position().y - first.absolute_position().y,
            4. * 56.
        );
        assert!(last.absolute_position().y + last.size().height <= 515.);
        first.mock_single_click(PointerEventButton::Left);
        assert_eq!(action.take(), Some(NodeEditorAction::Connect));
        let sheet_height = app.get_node_sheet_height();
        assert!(app.get_node_sheet_native_menu() && sheet_height > 0.);
        labeled(&app, "Close menu");
        app.set_node_sheet_hosted(true);
        app.set_node_sheet_native_header(true);
        let hosted = labeled(&app, "Connect");
        assert!(hosted.absolute_position().y < 20.);
        assert_eq!(app.get_node_sheet_height(), sheet_height);
        labeled(&app, "Copy link").mock_single_click(PointerEventButton::Left);
        assert_eq!(action.take(), Some(NodeEditorAction::CopyLink));

        // On a landscape phone the five rows fit without scrolling, even
        // when the camera and navigation rail reserve different widths.
        app.set_node_sheet_hosted(false);
        app.set_node_sheet_native_header(false);
        app.window().set_size(PhysicalSize::new(956, 440));
        app.set_system_bottom_inset(20.);
        for (side, left, right) in [(1, 62., 80.), (-1, 80., 62.)] {
            app.set_native_rail_side(side);
            app.set_viewport(ApplicationViewport {
                mobile: true,
                inset_start: left,
                inset_end: right,
                inset_bottom: 20.,
                text_scale: 1.,
                ..Default::default()
            });
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
            let last = labeled(&app, "Delete");
            assert_eq!(last.absolute_position().x + last.size().width / 2., 478.);
            assert_eq!(last.size().height, 48.);
            assert!(last.absolute_position().y + last.size().height <= 420.);
        }
    }

    #[test]
    fn hosted_node_form_hands_save_to_the_native_header_only_while_it_owns_the_form() {
        let app = set_up(1, 390);
        app.set_page(ApplicationPage::Nodes);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        let mut model = NodeEditorModel {
            open: true,
            heading: "Edit node".into(),
            close_label: "Cancel".into(),
            controls: [
                NodeEditorButton {
                    action: NodeEditorAction::Save,
                    label: "Save node".into(),
                    key: "node-a".into(),
                    primary: true,
                    ..Default::default()
                },
                NodeEditorButton {
                    action: NodeEditorAction::Change,
                    label: "Show sensitive content".into(),
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        };
        app.set_node_editor_model(model.clone());
        let requested = Rc::new(Cell::new(None));
        let sent = requested.clone();
        app.on_node_editor_requested(move |action, key, _| sent.set(Some((action, key))));
        labeled(&app, "Save node");
        app.set_node_sheet_hosted(true);
        assert!(app.get_node_sheet_native_form());
        assert!(!app.invoke_save_native_node_form());

        app.set_node_sheet_native_form_header(true);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Save node")
            .find_first()
            .is_none());
        labeled(&app, "Show sensitive content");
        model.busy = true;
        app.set_node_editor_model(model.clone());
        assert!(!app.invoke_save_native_node_form());
        model.busy = false;
        model.block_primary = true;
        app.set_node_editor_model(model.clone());
        assert!(!app.invoke_save_native_node_form());
        assert_eq!(requested.take(), None);

        model.block_primary = false;
        app.set_node_editor_model(model.clone());
        assert!(app.invoke_save_native_node_form());
        assert_eq!(
            requested.take(),
            Some((NodeEditorAction::Save, "node-a".into()))
        );

        model.controls = [NodeEditorButton {
            action: NodeEditorAction::Preview,
            label: "Preview import".into(),
            ..Default::default()
        }]
        .into();
        app.set_node_editor_model(model);
        assert!(!app.get_node_sheet_native_form());
        assert!(!app.invoke_save_native_node_form());
        labeled(&app, "Preview import");
    }

    #[test]
    fn mobile_node_form_keeps_the_common_fields_above_independent_groups() {
        let app = set_up(1, 440);
        app.window().set_size(PhysicalSize::new(440, 956));
        app.set_page(ApplicationPage::Nodes);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_top: 62.,
            inset_bottom: 30.,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_system_bottom_inset(30.);
        let input = |key: &str| MeshField {
            key: key.into(),
            label: key.into(),
            kind: MeshFieldKind::Text,
            ..Default::default()
        };
        let mut password = MeshField {
            kind: MeshFieldKind::Secret,
            toggle_label: "Show password".into(),
            value: "example".into(),
            ..input("pwd")
        };
        let mut basic = NodeEditorGroup {
            key: "basic".into(),
            label: "Basic".into(),
            expanded: true,
            state_label: "Expanded".into(),
            fields: [input("user"), password.clone()].into(),
        };
        let mut advanced = NodeEditorGroup {
            key: "advanced".into(),
            label: "Advanced".into(),
            state_label: "Collapsed".into(),
            ..Default::default()
        };
        let mut form = NodeEditorModel {
            open: true,
            heading: "Edit node".into(),
            close_label: "Cancel".into(),
            fields: ["name", "protocol", "address", "port"].map(input).into(),
            endpoint_label: "Address / Port".into(),
            groups: [basic.clone(), advanced.clone()].into(),
            controls: [NodeEditorButton {
                action: NodeEditorAction::Save,
                label: "Save node".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        app.set_node_editor_model(form.clone());
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
        let editor = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Groupbox)
            .match_accessible_label("Edit node")
            .find_first()
            .unwrap();
        assert_eq!(editor.absolute_position().y, 96.);
        let field = |key: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::TextInput)
                .match_accessible_label(key)
                .find_first()
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        assert_eq!(
            field("address").absolute_position().y,
            field("port").absolute_position().y
        );
        assert!(field("port").size().width > 110.);
        let user_y = field("user").absolute_position().y;
        assert!(user_y > labeled(&app, "Basic").absolute_position().y);
        let save_y = labeled(&app, "Save node").absolute_position().y;
        let secret = field("pwd");
        let eye = labeled(&app, "Show password");
        assert!(secret.accessible_value().unwrap_or_default().is_empty());
        assert_eq!(eye.absolute_position().y, secret.absolute_position().y);
        assert_eq!(
            eye.absolute_position().x + eye.size().width,
            secret.absolute_position().x + secret.size().width
        );
        assert!(eye.size().width >= 44. && eye.size().height >= 44.);
        let section_y = labeled(&app, "Advanced").absolute_position().y;
        let reveal = Rc::new(Cell::new(false));
        let seen = reveal.clone();
        app.on_node_editor_requested(move |action, key, _| {
            seen.set(action == NodeEditorAction::Change && key == "reveal:pwd");
        });
        eye.mock_single_click(PointerEventButton::Left);
        assert!(reveal.get());
        password.revealed = true;
        password.toggle_label = "Hide password".into();
        basic.fields = [input("user"), password].into();
        form.groups = [basic.clone(), advanced.clone()].into();
        app.set_node_editor_model(form.clone());
        assert_eq!(field("pwd").accessible_value().as_deref(), Some("example"));
        assert_eq!(labeled(&app, "Advanced").absolute_position().y, section_y);
        reveal.set(false);
        labeled(&app, "Hide password").mock_single_click(PointerEventButton::Left);
        assert!(reveal.get());
        let opened = Rc::new(Cell::new(false));
        let seen = opened.clone();
        app.on_node_editor_requested(move |action, key, _| {
            seen.set(action == NodeEditorAction::ChooseSection && key == "advanced");
        });
        assert_eq!(
            labeled(&app, "Advanced").accessible_value().as_deref(),
            Some("Collapsed")
        );
        labeled(&app, "Advanced").mock_single_click(PointerEventButton::Left);
        assert!(opened.get());
        advanced.expanded = true;
        advanced.state_label = "Expanded".into();
        advanced.fields = [input("detour")].into();
        form.groups = [basic, advanced].into();
        app.set_node_editor_model(form);
        assert_eq!(
            labeled(&app, "Advanced").accessible_value().as_deref(),
            Some("Expanded")
        );
        assert!(field("detour").absolute_position().y > user_y);
        assert_eq!(field("user").absolute_position().y, user_y);
        assert_eq!(labeled(&app, "Save node").absolute_position().y, save_y);
    }

    #[test]
    fn android_landscape_node_form_shows_endpoint_fields_above_the_footer() {
        let app = set_up(1, 923);
        app.window().set_size(PhysicalSize::new(923, 411));
        app.set_external_navigation(true);
        app.set_android_landscape_window(true);
        let rail = MobileDock {
            dock: ui_box(861., 62., 52., 280.),
            ..Default::default()
        };
        app.set_mobile_navigation(MobileNavigation {
            mounted: true,
            bounds: ui_box(861., 53., 52., 334.),
            normal: rail.clone(),
            compact: rail,
            ..Default::default()
        });
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_top: 53.,
            inset_start: 48.,
            inset_end: 58.,
            inset_bottom: 24.,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_system_bottom_inset(24.);
        app.set_page(ApplicationPage::Nodes);
        let fields = [
            "name", "protocol", "address", "port", "security", "username", "password",
        ]
        .map(|key| MeshField {
            key: key.into(),
            label: key.into(),
            kind: MeshFieldKind::Text,
            ..Default::default()
        });
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            heading: "Edit node".into(),
            close_label: "Cancel".into(),
            fields: fields.into(),
            controls: [NodeEditorButton {
                action: NodeEditorAction::Save,
                label: "Save node".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        });
        // Flush the viewport change that installs the mobile form metrics.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
        let save = labeled(&app, "Save node");
        for key in ["address", "port"] {
            let field = ElementQuery::from_root(&app)
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::TextInput)
                .match_accessible_label(key)
                .find_first()
                .unwrap_or_else(|| panic!("missing {key} input"));
            assert!(
                field.size().height >= 38.,
                "{key} input height {}",
                field.size().height
            );
            let end = field.absolute_position().y + field.size().height;
            assert!(
                end <= save.absolute_position().y - 12.,
                "{key} ends at {end}, save starts at {}",
                save.absolute_position().y
            );
        }
        assert!(save.absolute_position().y + save.size().height <= 411. - 24.);
        // The iPhone rail can occupy a different inset from the camera side.
        app.set_android_landscape_window(false);
        app.set_native_rail_side(1);
        app.window().set_size(PhysicalSize::new(956, 440));
        app.set_mobile_navigation(MobileNavigation {
            bounds: ui_box(0., 0., 956., 419.),
            ..Default::default()
        });
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_start: 62.,
            inset_end: 80.,
            inset_bottom: 21.,
            text_scale: 1.,
            ..Default::default()
        });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
        let editor = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Groupbox)
            .match_accessible_label("Edit node")
            .find_first()
            .unwrap();
        assert!(
            (editor.size().width - 640.).abs() < 1.,
            "width {}",
            editor.size().width
        );
        assert!((editor.absolute_position().x - 158.).abs() < 1.);
        assert!(editor.absolute_position().y < 20.);
    }

    #[test]
    fn mobile_node_menu_uses_window_gutters_inside_the_safe_pane() {
        let app = set_up(1, 412);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            menu: true,
            controls: slint::ModelRc::from([
                NodeEditorButton {
                    action: NodeEditorAction::Create,
                    label: "Create node".into(),
                    ..Default::default()
                },
                NodeEditorButton {
                    action: NodeEditorAction::Mesh,
                    label: "Add mesh".into(),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        });
        let picked = Rc::new(Cell::new(None));
        let seen = picked.clone();
        app.on_node_editor_requested(move |action, _, _| seen.set(Some(action)));
        for (width, left, gutter) in [(412, 0., 16.), (720, 0., 20.), (852, 24., 24.)] {
            app.window().set_size(PhysicalSize::new(width, 850));
            app.set_viewport(ApplicationViewport {
                mobile: true,
                inset_start: left,
                text_scale: 1.,
                ..Default::default()
            });
            let row = labeled(&app, "Create node");
            let pane = width as f32 - left;
            let sheet = pane.min(640.);
            assert_eq!(
                row.absolute_position().x,
                left + (pane - sheet) / 2. + gutter
            );
            assert_eq!(row.size().width, sheet - 2. * gutter);
            let mesh = labeled(&app, "Add mesh");
            let second = mesh.absolute_position();
            assert_eq!(row.size().height, 48.);
            assert_eq!(second.y - row.absolute_position().y, 56.);
            let position = LogicalPosition::new(second.x + 60., second.y - 2.);
            let button = PointerEventButton::Left;
            app.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            app.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(picked.take(), None);
            mesh.mock_single_click(button);
            assert_eq!(picked.take(), Some(NodeEditorAction::Mesh));
        }
    }

    #[test]
    fn uikit_rail_reclaims_only_the_adjacent_node_gutter() {
        let app = set_up(1, 382);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            mobile_column_cap: 1,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_select_enabled(true);
        app.set_node_selection_context("fixture".into());
        app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeRowView {
                id: "first".into(),
                name: "First".into(),
                ..Default::default()
            },
        ])));
        let edges = |side| {
            app.set_native_rail_side(side);
            let row = labeled(&app, "First · Set as Exit");
            let left = row.absolute_position().x;
            (left, left + row.size().width)
        };
        let (left, right) = edges(0);
        assert_eq!(edges(-1), (left - 8., right));
        assert_eq!(edges(1), (left, right + 8.));
        assert_eq!(edges(0), (left, right));
    }

    #[test]
    fn android_portrait_split_changes_node_columns_and_the_narrow_settings_gutter() {
        let app = set_up(1, 700);
        app.set_external_navigation(true);
        app.window().set_size(PhysicalSize::new(700, 850));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            mobile_column_cap: 2,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_select_enabled(true);
        app.set_node_selection_context("fixture".into());
        app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeRowView {
                id: "first".into(),
                name: "First".into(),
                ..Default::default()
            },
            NodeRowView {
                id: "second".into(),
                name: "Second".into(),
                ..Default::default()
            },
        ])));
        let positions = || {
            (
                labeled(&app, "First · Set as Exit").absolute_position(),
                labeled(&app, "Second · Set as Exit").absolute_position(),
            )
        };
        let (first, second) = positions();
        assert!(first.x < second.x);
        assert_eq!(first.y, second.y);
        app.set_android_portrait_split(true);
        let (first, second) = positions();
        assert_eq!(first.x, second.x);
        assert!(first.y < second.y);
        app.set_android_portrait_split(false);
        let (first, second) = positions();
        assert!(first.x < second.x);

        app.set_language(4);
        let first_rtl = labeled(&app, "First").absolute_position();
        let second_rtl = labeled(&app, "Second").absolute_position();
        assert!(first_rtl.x > second_rtl.x);
        assert_eq!(first_rtl.y, second_rtl.y);
        app.set_language(1);

        app.set_settings_enabled(true);
        app.set_page(ApplicationPage::Settings);
        app.window().set_size(PhysicalSize::new(390, 700));
        labeled(&app, "Appearance").invoke_accessible_default_action();
        assert!(app.get_show_display_settings());
        // The page title and the card now share a label. Measure the card's
        // language row, independent of the back button in the page header.
        app.set_appearance(AppearanceModel {
            available: true,
            saved_language: "English".into(),
            theme: AppearanceTheme::Dark,
        });
        app.set_dark(false);
        assert!(app.get_effective_dark());
        let mut appearance = app.get_appearance();
        appearance.theme = AppearanceTheme::Light;
        app.set_appearance(appearance.clone());
        app.set_dark(true);
        assert!(!app.get_effective_dark());
        appearance.theme = AppearanceTheme::System;
        app.set_appearance(appearance);
        assert!(app.get_effective_dark());
        app.set_dark(false);
        assert!(!app.get_effective_dark());
        let appearance_x = || labeled(&app, "Language: English").absolute_position().x;
        let normal = appearance_x();
        app.set_android_portrait_split(true);
        assert_eq!(appearance_x(), normal - 4.);
        app.set_android_portrait_split(false);
        assert_eq!(appearance_x(), normal);
    }

    fn ui_box(x: f32, y: f32, w: f32, h: f32) -> ChromeBox {
        ChromeBox { x, y, w, h }
    }

    fn mobile_bottom_navigation(y: f32) -> MobileNavigation {
        let bar = MobileDock {
            dock: ui_box(10., y, 310., 64.),
            targets: slint::ModelRc::new(slint::VecModel::from(
                (0..5)
                    .map(|i| ui_box(10. + i as f32 * 62., y, 62., 64.))
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        };
        MobileNavigation {
            mounted: true,
            bounds: ui_box(10., y - 101., 382., 173.),
            launcher: ui_box(328., y, 64., 64.),
            compact: bar.clone(),
            normal: bar,
            ..Default::default()
        }
    }

    #[test]
    fn mobile_tab_indicator_follows_the_active_dock_and_respects_reduced_motion() {
        let app = set_up(1, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        let dock = |vertical: bool| {
            let mut nav = mobile_bottom_navigation(431.);
            let mut bar = nav.normal.clone();
            if vertical {
                bar.dock = ui_box(340., 70., 52., 260.);
            }
            bar.markers = slint::ModelRc::new(slint::VecModel::from(
                (0..5)
                    .map(|index| {
                        if vertical {
                            ui_box(346., 76. + 52. * index as f32, 40., 40.)
                        } else {
                            ui_box(21. + 62. * index as f32, 443., 40., 40.)
                        }
                    })
                    .collect::<Vec<_>>(),
            ));
            nav.compact = bar.clone();
            nav.normal = bar;
            nav
        };
        let marker = |ms| {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(ms));
            let item = ElementQuery::from_root(&app)
                .match_id("MobileChrome::selection")
                .find_first()
                .unwrap();
            let xy = item.absolute_position();
            let size = item.size();
            (xy.x, xy.y, size.width, size.height)
        };
        app.set_mobile_navigation(dock(false));
        assert_eq!(marker(300), (21., 443., 40., 40.));
        // A tap on the third tab changes the page once. The highlight must still
        // travel through the second tab instead of covering the gap in one frame.
        let position = LogicalPosition::new(165., 463.);
        let button = PointerEventButton::Left;
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        marker(0);
        let mut center = 41.;
        for _ in 0..6 {
            let (x, _, w, _) = marker(16);
            let next = x + w / 2.;
            assert!(next > center && next - center < 20., "{center} → {next}");
            center = next;
        }
        assert!((center - 103.).abs() < 10.);
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        assert_eq!(marker(150), (145., 443., 40., 40.));
        app.set_page(ApplicationPage::Settings);
        marker(0);
        let (x, _, w, h) = marker(75);
        assert!(
            x > 21. && x < 269. && w > 40. && w < 62. && h == 40.,
            "x={x}, w={w}, h={h}"
        );
        app.set_page(ApplicationPage::Nodes);
        marker(0);
        app.set_mobile_navigation(dock(true));
        let (x, y, w, h) = marker(60);
        assert!(
            x == 346. && w == 40. && y >= 76. && y + h <= 324. && h > 40. && h < 58.,
            "x={x}, y={y}, w={w}, h={h}"
        );
        let page_fading = || {
            ElementQuery::from_root(&app)
                .match_id("Dashboard::page-cover")
                .find_first()
                .is_some()
        };
        assert!(page_fading());
        app.set_reduced_motion(true);
        assert_eq!(marker(0), (346., 128., 40., 40.));
        assert!(!page_fading());
        assert_eq!(marker(250), (346., 128., 40., 40.));
        app.set_page(ApplicationPage::Home);
        assert_eq!(marker(0), (346., 76., 40., 40.));
    }

    #[test]
    fn mobile_tabs_announce_mobile_destinations_instead_of_desktop_sections() {
        use i_slint_backend_testing::AccessibleRole;
        let app = set_up(0, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        for (lang, home, rules) in [
            (0, "首页", "分流"),
            (2, "首頁", "分流"),
            (3, "Главная", "Маршруты"),
        ] {
            app.set_language(lang);
            for (label, selected) in [(home, true), (rules, false)] {
                let tab = ElementQuery::from_root(&app)
                    .match_accessible_role(AccessibleRole::Tab)
                    .match_accessible_label(label)
                    .find_first()
                    .unwrap_or_else(|| panic!("missing mobile tab {label}"));
                assert_eq!(tab.accessible_item_selected(), Some(selected));
            }
        }
    }

    #[test]
    fn mobile_page_entry_moves_the_destination_without_delaying_navigation() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        app.set_node_status(PageStatus::Ready);
        app.set_node_empty("No nodes".into());
        let x = |ms| {
            mock_elapsed_time(ms);
            labeled(&app, "No nodes").absolute_position().x
        };
        let tap = |x| {
            let position = LogicalPosition::new(x, 463.);
            let button = PointerEventButton::Left;
            app.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            app.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        mock_elapsed_time(300);
        tap(103.);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        let start = x(0);
        let middle = x(70);
        let settled = x(120);
        assert!(
            start > middle && middle > settled,
            "{start} {middle} {settled}"
        );
        assert_eq!(x(100), settled);
        tap(165.);
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        mock_elapsed_time(32);
        tap(103.);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        let back = x(0);
        let returning = x(70);
        assert!(
            back < returning && returning < settled,
            "{back} {returning}"
        );
        app.set_reduced_motion(true);
        assert_eq!(x(0), settled);
        tap(165.);
        tap(103.);
        assert_eq!(x(0), settled);
    }

    #[test]
    fn mobile_tab_keeps_its_press_when_the_host_republishes_the_dock() {
        use i_slint_core::{input::TouchPhase, lengths::LogicalPoint};
        use slint::platform::InternalEvent;

        let app = set_up(1, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_bottom: 84.,
            text_scale: 1.,
            ..Default::default()
        });
        let finger = |id, phase, y| {
            app.window()
                .dispatch_event(WindowEvent::internal(InternalEvent::Touch {
                    id,
                    position: LogicalPoint::new(103., y),
                    phase,
                    event_time: None,
                    history: Default::default(),
                }));
        };
        let touch = |phase, y| finger(0, phase, y);
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        touch(TouchPhase::Started, 490.); // Nodes, 5px above the bottom edge.
        touch(TouchPhase::Moved, 399.);
        touch(TouchPhase::Ended, 399.);
        assert_eq!(app.get_page(), ApplicationPage::Home);
        touch(TouchPhase::Started, 490.);
        touch(TouchPhase::Moved, 422.);
        touch(TouchPhase::Moved, 490.);
        touch(TouchPhase::Ended, 490.);
        assert_eq!(app.get_page(), ApplicationPage::Home);
        touch(TouchPhase::Started, 490.);
        touch(TouchPhase::Cancelled, 490.);
        assert_eq!(app.get_page(), ApplicationPage::Home);
        for movement in [0., 36.] {
            touch(TouchPhase::Started, 490.);
            finger(1, TouchPhase::Started, 300.);
            assert_eq!(app.get_page(), ApplicationPage::Home);
            finger(1, TouchPhase::Moved, 300. - movement);
            finger(1, TouchPhase::Ended, 300. - movement);
            touch(TouchPhase::Ended, 490.);
            assert_eq!(app.get_page(), ApplicationPage::Home);
        }
        touch(TouchPhase::Started, 490.);
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        assert_eq!(app.get_page(), ApplicationPage::Home);
        touch(TouchPhase::Ended, 490.);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
    }

    #[test]
    fn mobile_actions_follow_the_bottom_pane_and_keep_one_operation_owner() {
        let app = set_up(1, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_bottom: 200.,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_add_label("Add node".into());
        let added = Rc::new(Cell::new(0));
        let result = added.clone();
        app.on_node_editor_requested(move |action, _, _| {
            assert_eq!(action, NodeEditorAction::Add);
            result.set(result.get() + 1);
        });
        // A horizontal fold leaves an independent lower pane for the dock.
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        let count = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_all()
                .len()
        };
        assert_eq!(count("Add node"), 0);
        let show =
            || labeled(&app, "Expand quick actions").mock_single_click(PointerEventButton::Left);
        show();
        assert_eq!(count("Add node"), 1);
        assert!(app.invoke_application_back());
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        assert_eq!(added.get(), 0);

        show();
        let action = labeled(&app, "Add node");
        let pos = action.absolute_position();
        assert!(
            pos.x >= 10. && pos.y >= 330. && pos.y + action.size().height <= 431.,
            "action outside lower pane: {pos:?} {:?}",
            action.size()
        );
        action.mock_single_click(PointerEventButton::Left);
        assert_eq!(added.get(), 1);
        assert_eq!(count("Add node"), 0);

        // The Android IME consumes the dock. The page action remains usable.
        app.set_mobile_navigation(MobileNavigation::default());
        assert_eq!(count("Expand quick actions"), 0);
        assert_eq!(count("Add node"), 1);
        labeled(&app, "Add node").invoke_accessible_default_action();
        assert_eq!(added.get(), 2);

        // A search started in the panel stays there as the keyboard replaces the dock.
        app.set_node_search_enabled(true);
        app.set_node_list_labels(NodeListLabels {
            close_search: "Close search".into(),
            locate: "Locate".into(),
            locate_hint: "Locate current node".into(),
            protocol: "Protocol".into(),
            sort: "Sort By".into(),
            sort_action: "Sort".into(),
            ..Default::default()
        });
        app.set_node_protocol_options(RoutingChoices {
            ids: slint::ModelRc::from(["".into(), "wireguard".into()]),
            labels: slint::ModelRc::from(["All".into(), "WireGuard".into()]),
        });
        app.set_node_list_sort_options(RoutingChoices {
            ids: slint::ModelRc::from(["name".into(), "lat".into()]),
            labels: slint::ModelRc::from(["Name".into(), "Latency".into()]),
        });
        app.set_node_locate_id("active".into());
        let weak = app.as_weak();
        app.on_node_search_edited(move |query| weak.unwrap().set_node_search(query));
        let mut dock = mobile_bottom_navigation(431.);
        dock.bounds.y = 0.;
        dock.bounds.h = 504.;
        app.set_mobile_navigation(dock);
        // Mobile accessibility bridges expose the action label and its current value.
        let detail = || {
            labeled(&app, "Expand quick actions")
                .accessible_value()
                .unwrap_or_default()
        };
        assert!(detail().is_empty());
        app.set_node_protocol_filter(1);
        assert_eq!(detail(), "Protocol WireGuard");
        app.set_node_list_sort(1);
        show();
        assert!(app.invoke_application_back());
        assert_eq!(detail(), "Protocol WireGuard · Sort Latency");
        app.set_node_protocol_filter(0);
        assert_eq!(detail(), "Sort Latency");
        app.set_node_list_sort(0);
        assert!(detail().is_empty());

        // Dismissing the mobile options leaves the shortcut panel open. Picking
        // an option sends its stable id and dismisses both layers once.
        let chosen = Rc::new(Cell::new(None));
        let result = chosen.clone();
        app.on_node_list_sort_requested(move |id| result.set(Some(id)));
        let result = chosen.clone();
        app.on_node_protocol_requested(move |id| result.set(Some(id)));
        let press = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        };
        show();
        labeled(&app, "Sort By").mock_single_click(PointerEventButton::Left);
        assert_eq!(
            labeled(&app, "Name").accessible_value().as_deref(),
            Some("Default")
        );
        assert!(labeled(&app, "Latency")
            .accessible_value()
            .is_none_or(|value| value.is_empty()));
        press(Key::Escape);
        assert_eq!(chosen.take(), None);
        assert_eq!(count("Add node"), 1);
        // A tap should not move keyboard focus to Sort when the options close.
        press(Key::Return);
        assert_eq!(count("Latency"), 0);
        assert_eq!(count("Add node"), 1);
        // Re-selecting the active option dismisses the dock without a second request.
        for label in ["Sort By", "Protocol"] {
            labeled(&app, label).mock_single_click(PointerEventButton::Left);
            press(Key::Return);
            assert_eq!(chosen.take(), None);
            assert_eq!(count("Add node"), 0);
            show();
        }
        labeled(&app, "Sort By").mock_single_click(PointerEventButton::Left);
        press(Key::DownArrow);
        press(Key::Return);
        assert_eq!(chosen.take().as_deref(), Some("lat"));
        assert_eq!(count("Add node"), 0);

        // Scrolling the protocol filter to the last choice must not hide
        // its reset action or change the IDs behind the visible options.
        let protocols = [
            "All protocols",
            "VMess",
            "VLESS",
            "WireGuard",
            "OpenVPN",
            "Trojan",
            "SSH",
            "TLS",
            "HTTP",
            "SOCKS",
            "Tailscale",
            "MASQUE",
        ];
        app.set_node_protocol_options(RoutingChoices {
            ids: slint::ModelRc::from(protocols.map(|p| {
                if p == "All protocols" {
                    "".into()
                } else {
                    p.to_lowercase().into()
                }
            })),
            labels: slint::ModelRc::from(protocols.map(Into::into)),
        });
        app.set_node_protocol_filter(11);
        show();
        labeled(&app, "Protocol").mock_single_click(PointerEventButton::Left);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let reset = labeled(&app, "All protocols");
        let last = labeled(&app, "MASQUE");
        assert!(reset.absolute_position().y >= 0.);
        assert!(reset.absolute_position().y + reset.size().height <= last.absolute_position().y);
        // Starting a swipe on the pinned reset must not select it on release.
        let button = PointerEventButton::Left;
        let mut position = reset.absolute_position();
        position.x += reset.size().width / 2.;
        position.y += 10.;
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        for _ in 0..4 {
            position.y += 5.;
            i_slint_backend_testing::testing_backend::mock_elapsed_time(12);
            app.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
        }
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(chosen.take(), None);
        labeled(&app, "All protocols").invoke_accessible_default_action();
        assert_eq!(chosen.take().as_deref(), Some(""));
        assert_eq!(count("Add node"), 0);
        app.set_node_protocol_filter(0);

        // On an unfolded phone the compact dock stops well before the pane edge.
        let size = app.window().size();
        let viewport = app.get_viewport();
        app.window().set_size(PhysicalSize::new(852, 760));
        let mut wide = mobile_bottom_navigation(616.);
        wide.bounds = ChromeBox {
            x: 0.,
            y: 0.,
            w: 852.,
            h: 700.,
        };
        wide.launcher.x = 560.;
        app.set_mobile_navigation(wide.clone());
        let mut unfolded = viewport.clone();
        unfolded.inset_bottom = 144.;
        unfolded.mobile_column_cap = 2;
        app.set_android_landscape_window(true);
        app.set_viewport(ApplicationViewport {
            inset_start: 48.,
            ..unfolded.clone()
        });
        show();
        labeled(&app, "Sort By").mock_single_click(PointerEventButton::Left);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let row = labeled(&app, "Latency");
        assert!((row.absolute_position().x + row.size().width / 2. - 426.).abs() <= 1.);
        assert!(row.absolute_position().y + row.size().height <= 700.);
        press(Key::Escape);
        assert!(app.invoke_application_back());
        app.set_android_landscape_window(false);
        app.set_viewport(unfolded.clone());
        show();
        for (upper, lower) in [("Add node", "Protocol"), ("Search", "Sort By")] {
            let a = labeled(&app, upper);
            let b = labeled(&app, lower);
            assert_eq!(a.absolute_position().x, b.absolute_position().x);
            assert_eq!(a.size().width, b.size().width);
        }
        let menu_left = || labeled(&app, "Add node").absolute_position().x;
        let anchored = menu_left();
        assert!(anchored < 560.);
        labeled(&app, "Search").mock_single_click(PointerEventButton::Left);
        assert_eq!(count("Close search"), 1);
        labeled(&app, "Search").set_accessible_value("Paris");
        assert_eq!(menu_left(), anchored);
        // Android unmounts the dock before publishing the new content inset.
        app.set_mobile_navigation(MobileNavigation::default());
        app.set_viewport(ApplicationViewport {
            inset_bottom: 390.,
            ..unfolded.clone()
        });
        assert_eq!(menu_left(), anchored);
        let search = labeled(&app, "Search");
        assert!(search.absolute_position().y + search.size().height <= 370.);
        // A docked landscape keyboard can leave less space than the first two rows.
        app.set_viewport(ApplicationViewport {
            inset_bottom: 660.,
            ..unfolded.clone()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(search.absolute_position().y >= 0.);
        assert!(search.absolute_position().y + search.size().height <= 100.);
        assert_eq!(count("Close search"), 1);
        assert_eq!(count("Add node"), 1);
        assert_eq!(
            labeled(&app, "Search").accessible_value().as_deref(),
            Some("Paris")
        );
        app.set_mobile_navigation(wide);
        app.set_viewport(unfolded);
        assert_eq!(menu_left(), anchored);
        assert!(app.invoke_application_back());
        assert!(app.get_node_search().is_empty());
        assert_eq!(count("Close search"), 0);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        press(Key::Return);
        assert_eq!(count("Close search"), 1, "Back returns focus to Search");
        press(Key::Escape);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        press(Key::Return);
        assert_eq!(count("Close search"), 1, "Escape returns focus to Search");
        labeled(&app, "Close search").mock_single_click(PointerEventButton::Left);
        assert_eq!(count("Close search"), 0);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        press(Key::Return);
        assert_eq!(
            count("Close search"),
            0,
            "touch close must not focus Search"
        );
        assert!(app.invoke_application_back());

        app.set_mobile_navigation(MobileNavigation::default());
        app.window().set_size(size);
        app.set_viewport(viewport);
        // UIKit's More menu has no app-owned launcher. Use the same panel in the safe area.
        app.set_external_node_tools(true);
        assert_eq!(count("Add node"), 0);
        assert!(app.invoke_open_node_search());
        let located = Rc::new(Cell::new(0));
        let result = located.clone();
        app.on_node_locate_requested(move || result.set(result.get() + 1));
        labeled(&app, "Locate current node").mock_single_click(PointerEventButton::Left);
        assert_eq!(located.get(), 1);
        assert_eq!(count("Add node"), 0);
        // A UIKit rail launcher can be below mid-screen. The panel still opens inward.
        app.window().set_size(PhysicalSize::new(402, 760));
        app.set_native_rail_side(-1);
        app.set_native_launcher(ui_box(4., 390., 48., 48.));
        let mut viewport = app.get_viewport();
        viewport.inset_start = 60.;
        viewport.inset_bottom = 0.;
        app.set_viewport(viewport);
        assert!(app.invoke_toggle_page_tools(Default::default()));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(160);
        let add = labeled(&app, "Add node");
        assert!(add.absolute_position().x >= 60.);
        assert!(add.absolute_position().y + add.size().height > 390.);
        assert!(add.absolute_position().y < 438.);
        assert_eq!(count("Close"), 0);
        assert_eq!(app.get_node_sheet_height(), 0.);
        assert!(app.invoke_toggle_page_tools(Default::default()));
        assert_eq!(count("Add node"), 0);
        app.set_native_rail_side(0);
        app.set_native_launcher(ui_box(320., 680., 48., 48.));
        assert!(app.invoke_toggle_page_tools(Default::default()));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(160);
        let add = labeled(&app, "Add node");
        assert!(add.absolute_position().y + add.size().height <= 680.);

        // Cancel the second layer to return to the same grid without hosting an editor.
        labeled(&app, "Protocol").invoke_accessible_default_action();
        labeled(&app, "Close").invoke_accessible_default_action();
        assert!(app.get_quick_actions_open());
        assert_eq!(app.get_node_sheet_height(), 0.);
        assert_eq!(chosen.take(), None);
        // The accessible opener keeps focus after cancellation.
        let protocol_choices = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::ListItem)
                .match_accessible_label("WireGuard")
                .find_all()
                .len()
        };
        assert_eq!(protocol_choices(), 0);
        press(Key::Return);
        assert_eq!(protocol_choices(), 1);
        press(Key::Escape);
        assert_eq!(protocol_choices(), 0);
        assert!(app.get_quick_actions_open());
        labeled(&app, "Sort By").invoke_accessible_default_action();
        press(Key::DownArrow);
        press(Key::Return);
        assert_eq!(chosen.take().as_deref(), Some("lat"));
        assert!(!app.get_quick_actions_open());
    }

    #[test]
    fn mobile_tab_change_respects_node_editor_and_routing_discard() {
        use i_slint_backend_testing::AccessibleRole;

        let app = set_up(1, 402);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_bottom: 84.,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        app.set_routing_rule_copy(RoutingRuleCopy {
            cancel: "Cancel".into(),
            discard_title: "Discard rule changes?".into(),
            discard: "Discard".into(),
            ..Default::default()
        });
        let home_tab = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Tab)
                .match_accessible_label("Home")
                .find_first()
        };
        let tap_home = || {
            home_tab()
                .unwrap()
                .mock_single_click(PointerEventButton::Left)
        };

        // The node sheet unmounts the dock. Host navigation must also preserve the draft.
        app.set_page(ApplicationPage::Nodes);
        assert!(home_tab().is_some());
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            show_paste: true,
            keep_import_draft: true,
            ..Default::default()
        });
        app.set_node_import_draft("Unsubmitted".into());
        assert!(home_tab().is_none());
        assert!(!app.get_mobile_tab_allowed());
        assert!(!app.invoke_navigate_main(ApplicationPage::Home));
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        assert!(app.get_node_editor_model().open);
        assert_eq!(app.get_node_import_draft(), "Unsubmitted");
        app.set_node_editor_model(Default::default());

        // Closing a group editor clears its draft, not its last published model.
        app.set_mesh_editor_open(true);
        app.set_mesh_model(MeshModel {
            form_open: true,
            ..Default::default()
        });
        tap_home();
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        app.set_mesh_editor_open(false);
        tap_home();
        assert_eq!(app.get_page(), ApplicationPage::Home);

        app.set_page(ApplicationPage::Routing);
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Traffic,
            name: "Unsubmitted rule".into(),
            ..Default::default()
        });
        app.on_routing_rule_dirty(|draft| !draft.name.is_empty());
        // The portrait sheet covers the dock. Once the viewport widens,
        // the same draft must guard navigation through the visible tabs.
        assert!(home_tab().is_none());
        assert!(!app.get_mobile_tab_allowed());
        app.window().set_size(PhysicalSize::new(844, 515));
        tap_home();
        labeled(&app, "Discard rule changes?");
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        labeled(&app, "Cancel").invoke_accessible_default_action();
        assert_eq!(app.get_routing_rule_draft().name, "Unsubmitted rule");

        tap_home();
        labeled(&app, "Discard").invoke_accessible_default_action();
        assert!(!app.get_routing_rule_draft().open);
        tap_home();
        assert_eq!(app.get_page(), ApplicationPage::Home);
    }

    #[test]
    fn ios_settings_menu_wraps_beside_the_native_rail() {
        let app = set_up(1, 402);
        app.window().set_size(PhysicalSize::new(402, 720));
        app.set_external_navigation(true);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.5,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Settings);
        app.set_native_rail_side(1);
        app.set_native_launcher(ui_box(350., 179., 38., 38.));
        // UIKit publishes the new page before the toolbar can receive a tap.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let title = "Открыть системные настройки приложения";
        assert!(app.invoke_toggle_page_tools(title.into()));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(160);
        assert!(app.get_quick_actions_open());
        let item = labeled(&app, title);
        assert!(item.absolute_position().x + item.size().width <= 350.);
        assert!((179.0..217.0).contains(&item.absolute_position().y));
        assert!(item.size().height > 44.);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Collapse quick actions")
            .find_all()
            .is_empty());
        assert!(app.invoke_application_back());
        assert!(!app.get_quick_actions_open());
    }

    #[test]
    fn book_node_options_and_editor_stay_on_the_rail_side_even_when_the_ime_hides_it() {
        let app = set_up(1, 951);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            force_single_column: true,
            inset_end: 495.,
            ..Default::default()
        });
        app.set_book_columns(BookColumns {
            left: 0.,
            hinge_start: 456.,
            hinge_end: 496.,
            right: 872.,
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_book_rail_side(1);
        app.set_node_search_enabled(true);
        app.set_node_add_label("Add node".into());
        let rail = MobileDock {
            dock: ui_box(885., 122., 52., 300.),
            targets: slint::ModelRc::new(slint::VecModel::from(
                (0..5)
                    .map(|i| ui_box(885., 122. + i as f32 * 60., 52., 60.))
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        };
        app.set_mobile_navigation(MobileNavigation {
            compact: rail.clone(),
            normal: rail,
            mounted: true,
            bounds: ui_box(496., 0., 455., 515.),
            launcher: ui_box(887., 64., 48., 48.),
            ..Default::default()
        });
        app.set_node_list_labels(NodeListLabels {
            protocol: "Protocol".into(),
            sort: "Sort By".into(),
            sort_action: "Sort".into(),
            ..Default::default()
        });
        app.set_node_protocol_options(RoutingChoices {
            ids: slint::ModelRc::from(["".into(), "wireguard".into()]),
            labels: slint::ModelRc::from(["All".into(), "WireGuard".into()]),
        });
        app.set_node_list_sort_options(RoutingChoices {
            ids: slint::ModelRc::from(["name".into(), "lat".into()]),
            labels: slint::ModelRc::from(["Name".into(), "Latency".into()]),
        });
        let check_pane = |label, left, right| {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(200));
            let item = labeled(&app, label);
            let x = item.absolute_position().x;
            assert!(x >= left && x + item.size().width <= right, "{label}: {x}");
        };
        // Let the initial page and posture settle before the first tap.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(200));
        labeled(&app, "Expand quick actions").mock_single_click(PointerEventButton::Left);
        assert!(app.get_quick_actions_open());
        labeled(&app, "Sort By").mock_single_click(PointerEventButton::Left);
        check_pane("Latency", 496., 872.);
        // Dismiss the native popup layer before asking the page to close its menu.
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert!(app.get_quick_actions_open());
        assert!(app.invoke_application_back());
        assert!(!app.get_quick_actions_open());
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        app.set_node_editor_model(NodeEditorModel {
            open: true,
            heading: "Edit node".into(),
            close_label: "Close".into(),
            fields: ["name", "protocol", "address", "port"]
                .map(|key| MeshField {
                    key: key.into(),
                    label: key.into(),
                    kind: MeshFieldKind::Text,
                    ..Default::default()
                })
                .into(),
            controls: [NodeEditorButton {
                action: NodeEditorAction::Save,
                label: "Save node".into(),
                key: "one".into(),
                primary: true,
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        });
        check_pane("Save node", 496., 872.);
        app.set_mobile_navigation(MobileNavigation::default());
        check_pane("Save node", 496., 872.);
        app.set_book_rail_side(-1);
        check_pane("Save node", 0., 456.);
    }

    #[test]
    fn book_cards_respect_the_real_hinge_and_the_list_stays_on_the_reading_side() {
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};
        let app = set_up(1, 951);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            force_single_column: true,
            inset_end: 495.,
            mobile_column_cap: 1,
            ..Default::default()
        });
        let pane = |x, width| Rect {
            x,
            y: 0.,
            width,
            height: 515.,
        };
        binding::set_mobile_home_layout(
            &app,
            MobileHomeGeometry::Book {
                panes: [pane(0., 456.), pane(496., 376.)],
                qualified_outer_tracks: false,
            },
            1.,
        )
        .unwrap();
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Ready);
        app.set_node_rows(slint::ModelRc::new(slint::VecModel::from(vec![
            NodeRowView {
                id: "one".into(),
                name: "Aster".into(),
                protocol: "SOCKS".into(),
                transport: "tcp · none".into(),
                status: "Not tested".into(),
                ..Default::default()
            },
            NodeRowView {
                id: "two".into(),
                name: "Vega".into(),
                protocol: "SOCKS".into(),
                transport: "tcp · none".into(),
                status: "Not tested".into(),
                ..Default::default()
            },
        ])));
        let positions = || {
            (
                labeled(&app, "Aster").absolute_position(),
                labeled(&app, "Vega").absolute_position(),
            )
        };
        assert!(app.get_book_content());
        let (a, b) = positions();
        assert!(a.x < 456. && b.x >= 496. && a.y == b.y, "{a:?} {b:?}");
        let protocol = labeled(&app, "SOCKS");
        let detail = ElementQuery::from_root(&app)
            .match_id("NodeTile::transport-detail")
            .find_first()
            .expect("visible transport next to protocol");
        assert!(detail.size().width > 0.);
        assert!(
            detail.absolute_position().x >= protocol.absolute_position().x + protocol.size().width
        );
        assert_eq!(detail.absolute_position().y, protocol.absolute_position().y);
        let status = labeled(&app, "Not tested");
        assert!(
            protocol.absolute_position().y + protocol.size().height <= status.absolute_position().y
        );
        assert!(status.absolute_position().x < 100.);
        app.set_ts_exit_warning_id("a".into());
        app.set_ts_exit_warning_message("Exit unreachable".into());
        let (warn_a, warn_b) = positions();
        assert_eq!((warn_a.x, warn_b.x), (a.x, b.x));
        assert!(warn_a.y > a.y && warn_b.y == warn_a.y);
        app.set_ts_exit_warning_id("".into());
        app.set_node_preferred_list(true);
        let (a, b) = positions();
        assert!(a.x < 456. && b.x < 456. && a.y < b.y);
        app.set_node_preferred_list(false);
        app.set_language(4);
        let (a, b) = positions();
        assert!(a.x >= 496. && b.x < 456. && a.y == b.y);
        app.set_language(1);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_region_routing(RegionRoutingModel {
            available: true,
            title: "Region".into(),
            enabled: true,
            choices: slint::ModelRc::new(slint::VecModel::from(vec!["ir".into()])),
            choice_labels: slint::ModelRc::new(slint::VecModel::from(vec!["Choice".into()])),
            reverse_label: "Reverse".into(),
            ..Default::default()
        });
        assert!(labeled(&app, "Choice").absolute_position().x < 456.);
        assert!(labeled(&app, "Reverse").absolute_position().x >= 496.);
        let region = ElementQuery::from_root(&app)
            .match_accessible_label("Region")
            .find_all();
        assert!(region.iter().any(|item| item.absolute_position().x < 456.));
        assert!(region.iter().any(|item| item.absolute_position().x >= 496.));
        binding::set_mobile_home_layout(&app, MobileHomeGeometry::Continuous(pane(0., 456.)), 1.)
            .unwrap();
        assert!(!app.get_book_content());
        assert!(labeled(&app, "Region").absolute_position().x < 456.);
    }

    #[test]
    fn book_connections_keep_labels_and_actions_off_the_hinge_in_both_directions() {
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};
        let app = set_up(1, 951);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            force_single_column: true,
            text_scale: 1.,
            inset_end: 495.,
            ..Default::default()
        });
        let pane = |x, width| Rect {
            x,
            y: 0.,
            width,
            height: 515.,
        };
        binding::set_mobile_home_layout(
            &app,
            MobileHomeGeometry::Book {
                panes: [pane(0., 456.), pane(496., 376.)],
                qualified_outer_tracks: false,
            },
            1.,
        )
        .unwrap();
        app.set_connection_activity_enabled(true);
        app.set_page(ApplicationPage::Connections);
        app.set_connection_activity_scope(ConnectionActivityScope::Top);
        app.set_activity_rankings(ActivityRankings {
            title: "Overview".into(),
            count_label: "Top count".into(),
            hosts_title: "Domains".into(),
            status: PageStatus::Ready,
            limit: 10,
            ..Default::default()
        });
        assert!(app.get_book_content());
        assert!(labeled(&app, "Top count 5").absolute_position().x >= 496.);
        app.set_connection_activity_scope(ConnectionActivityScope::Active);
        let host = "long-label.example.test.very-long-hostname.example.test";
        app.set_connections(PageData {
            status: PageStatus::Ready,
            rows: [PageRow {
                id: "flow".into(),
                title: host.into(),
                value: "12.34 MiB / 56.78 MiB".into(),
                action: "Disconnect".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        });
        let left = |label| {
            let item = labeled(&app, label);
            item.absolute_position().x + item.size().width <= 456.
        };
        assert!(left(host));
        assert!(labeled(&app, "Disconnect").absolute_position().x >= 496.);
        app.set_language(4);
        assert!(left("Disconnect"));
        assert!(labeled(&app, host).absolute_position().x >= 496.);
        app.set_language(1);
        binding::set_mobile_home_layout(&app, MobileHomeGeometry::Continuous(pane(0., 456.)), 1.)
            .unwrap();
        assert!(!app.get_book_content());
        assert!(left(host) && left("Disconnect"));
    }

    #[test]
    fn mobile_settings_catalogue_uses_the_actual_hinge_and_returns_to_one_pane() {
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};

        let app = set_up(1, 951);
        app.set_external_navigation(true);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            force_single_column: true,
            inset_end: 495.0,
            ..Default::default()
        });
        let pane = |x, width| Rect {
            x,
            y: 0.,
            width,
            height: 515.,
        };
        let first = pane(0., 456.);
        let book = MobileHomeGeometry::Book {
            panes: [first, pane(496., 376.)],
            qualified_outer_tracks: false,
        };
        binding::set_mobile_home_layout(&app, book, 1.).unwrap();
        app.set_page(ApplicationPage::Settings);
        assert!(app.get_show_general_settings());
        assert!(app.get_mobile_settings_index());
        let row = labeled(&app, "Appearance");
        assert_eq!(row.absolute_position().x, 13.);
        assert_eq!(row.size().width, 430.);
        row.mock_single_click(PointerEventButton::Left);
        assert!(app.get_show_display_settings());
        binding::set_mobile_home_layout(&app, MobileHomeGeometry::Continuous(first), 1.).unwrap();
        assert!(app.get_mobile_settings_pushed());
        assert!(app.get_show_display_settings());
    }

    #[test]
    fn mobile_settings_catalogue_keeps_the_rail_gutter_and_clears_the_gesture_area() {
        let app = set_up(1, 883);
        app.window().set_size(PhysicalSize::new(883, 852));
        app.set_external_navigation(true);
        app.set_settings_enabled(true);
        app.set_android_landscape_window(true);
        let mut nav = mobile_bottom_navigation(0.);
        nav.normal.dock = ui_box(824., 536., 54., 264.);
        nav.compact = nav.normal.clone();
        app.set_mobile_navigation(nav.clone());
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            inset_start: 52.,
            inset_end: 64.,
            inset_bottom: 32.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Settings);
        let category = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
                .match_accessible_label("Appearance")
                .find_first()
                .unwrap()
        };
        let left = category().absolute_position().x;
        assert!(
            (left - 64.).abs() <= 2.,
            "expanded rail catalogue starts at {left}"
        );
        app.set_mobile_navigation(MobileNavigation::default());
        app.window().set_size(PhysicalSize::new(883, 410));
        assert_eq!(category().absolute_position().x, left);
        assert!(app.get_show_general_settings());

        app.window().set_size(PhysicalSize::new(923, 260));
        nav.normal.dock = ui_box(867., 0., 48., 236.);
        nav.compact = nav.normal.clone();
        app.set_mobile_navigation(nav);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            inset_start: 55.,
            inset_end: 64.,
            inset_top: 52.,
            inset_bottom: 24.,
            ..Default::default()
        });
        app.set_mobile_system_settings_enabled(true);
        let rows = [
            (MobileSettingAction::AutoConnect, "Auto connect"),
            (MobileSettingAction::PrivacyToggle, "Lock"),
            (MobileSettingAction::DisableLogFile, "Disable file logs"),
        ]
        .map(|(action, title)| MobileSettingRow {
            action,
            title: title.into(),
            switch: true,
            enabled: true,
            ..Default::default()
        });
        app.set_mobile_system_settings_rows(slint::ModelRc::new(slint::VecModel::from(Vec::from(
            rows,
        ))));
        let left = category().absolute_position().x;
        assert!((left - 67.).abs() <= 2., "rail catalogue starts at {left}");
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(460., 110.),
            delta_x: 0.,
            delta_y: -1000.,
        });
        // Measure the card, not the glyph or the switch inset inside the row.
        let last = ElementQuery::from_root(&app)
            .match_type_name("MobileSettingsPane")
            .find_all()
            .into_iter()
            .max_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
            .unwrap();
        let gap = 260. - last.absolute_position().y - last.size().height;
        assert_eq!(gap, 24., "last card should end at the system gesture inset");
    }

    #[test]
    fn mobile_settings_catalogue_follows_safe_width_without_remounting_the_selection() {
        let app = set_up(1, 923);
        app.set_external_navigation(true);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Settings);
        let category = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
                .match_accessible_label(label)
                .find_first()
                .unwrap()
        };

        assert!(app.get_mobile_settings_index());
        assert!(app.get_show_general_settings());
        assert!(!app.get_mobile_settings_pushed());
        let display = category("Appearance");
        let network = category("Network");
        let display_at = display.absolute_position();
        let network_at = network.absolute_position();
        assert_eq!(display_at.x, network_at.x);
        assert!(display_at.y < network_at.y);
        assert_eq!(display.size().width, network.size().width);
        // The split row fills the card up to its border, including the label gutters.
        let catalogue = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Groupbox)
            .match_accessible_label("Settings")
            .find_first()
            .unwrap();
        assert_eq!(display_at.x, catalogue.absolute_position().x + 1.0);
        assert!((catalogue.size().width - (923.0 - 24.0) / 6.0).abs() < 0.1);
        assert_eq!(display.size().width, catalogue.size().width - 2.0);
        assert!(display_at.x + display.size().width < app.window().size().width as f32 / 2.0);
        display.mock_single_click(PointerEventButton::Left);
        assert!(app.get_show_display_settings());
        assert!(!app.get_show_general_settings());
        assert!(display.size().height >= 44.0);

        network.mock_single_click(PointerEventButton::Left);
        assert!(app.get_network_settings_open());
        app.set_language(4);
        let display_at = category("ظاهر").absolute_position();
        let network_at = category("شبکه").absolute_position();
        assert_eq!(display_at.x, network_at.x);
        assert!(display_at.y < network_at.y);
        assert!(display_at.x > app.window().size().width as f32 / 2.0);
        assert!(app.get_network_settings_open());
        app.set_language(1);

        // The inner phone has room for a 12 em catalogue, even below 42 em.
        app.window().set_size(PhysicalSize::new(669, 951));
        app.set_ios_inner_portrait(true);
        assert!(app.get_mobile_settings_index());
        assert_eq!(category("Appearance").size().width, 190.0);
        assert!(app.get_show_network_settings());
        app.set_ios_inner_portrait(false);
        assert!(app.get_mobile_settings_pushed());
        app.window().set_size(PhysicalSize::new(923, 515));

        // The expanded pane has 12 px gutters on each side. Keep the selected page
        // at the 672 px split threshold and one pixel below it.
        app.set_viewport(ApplicationViewport {
            inset_start: 227.0,
            ..app.get_viewport()
        });
        assert!(app.get_mobile_settings_index());
        assert!(app.get_show_network_settings());
        app.set_viewport(ApplicationViewport {
            inset_start: 228.0,
            ..app.get_viewport()
        });
        assert!(app.get_mobile_settings_pushed());
        assert!(app.get_show_network_settings());
        assert!(!app.get_mobile_settings_index());
        app.set_privacy_covered(true);
        assert!(!app.invoke_application_back());
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        assert!(app.get_network_settings_open());
        app.set_privacy_covered(false);
        assert!(app.invoke_application_back());
        assert!(!app.get_network_settings_open());
        assert!(app.get_mobile_settings_index());
        assert!(!app.get_show_general_settings());

        app.window().set_size(PhysicalSize::new(923, 760));
        app.set_backup_enabled(true);
        let entered = Rc::new(Cell::new(None));
        let (seen, weak) = (entered.clone(), app.as_weak());
        app.on_settings_pane_changed(move || {
            seen.set(Some(weak.unwrap().get_selected_setting()));
        });
        for (label, pane) in [
            ("General", SettingsPane::General),
            ("Appearance", SettingsPane::Display),
            ("Network", SettingsPane::Network),
            ("DNS", SettingsPane::Dns),
            ("TUN", SettingsPane::Tun),
            ("Update", SettingsPane::Update),
            ("Backup", SettingsPane::Backup),
            ("General", SettingsPane::General),
            ("About", SettingsPane::About),
        ] {
            entered.set(None);
            category(label).invoke_accessible_default_action();
            if app.get_page() == ApplicationPage::Settings {
                // Same-page transitions must notify the host before the first paint.
                assert_eq!(entered.get(), Some(pane), "{label}");
            }
            assert!(app.get_mobile_settings_pushed(), "{label}");
            assert_eq!(app.get_selected_setting(), pane);
            assert_eq!(
                app.get_show_network_settings(),
                pane == SettingsPane::Network
            );
            assert!(app.invoke_application_back());
            assert_eq!(app.get_page(), ApplicationPage::Settings);
            assert!(app.get_mobile_settings_index(), "{label}");
        }
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Helper")
            .find_first()
            .is_none());
    }

    #[test]
    fn android_update_confirmation_does_not_install_or_download_on_back() {
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_settings_enabled(true);
        app.set_page(ApplicationPage::Update);
        let button = |action, label: &str| AndroidUpdateButton {
            action,
            label: label.into(),
        };
        use AndroidUpdateAction as A;
        app.set_android_update(AndroidUpdateModel {
            enabled: true,
            buttons: [
                button(A::Check, "Check now"),
                button(A::Reinstall, "Download again"),
            ]
            .into(),
            ..Default::default()
        });
        let requested = Rc::new(Cell::new(None));
        let seen = requested.clone();
        app.on_android_update_requested(move |action, _| seen.set(Some(action)));
        let check = labeled(&app, "Check now");
        let again = labeled(&app, "Download again");
        assert_eq!(check.absolute_position().y, again.absolute_position().y);
        assert!(check.absolute_position().x + check.size().width <= again.absolute_position().x);
        check.invoke_accessible_default_action();
        assert_eq!(requested.take(), Some(A::Check));
        labeled(&app, "Download again").invoke_accessible_default_action();
        assert_eq!(requested.take(), Some(A::Reinstall));
        app.set_android_update(AndroidUpdateModel {
            enabled: true,
            confirmation: "Redownload the current version?".into(),
            buttons: [button(A::Confirm, "Download"), button(A::Cancel, "Cancel")].into(),
            ..Default::default()
        });
        assert!(app.invoke_application_back());
        assert_eq!(requested.take(), Some(A::Cancel));
        assert_eq!(app.get_page(), ApplicationPage::Update);
        labeled(&app, "Download").invoke_accessible_default_action();
        assert_eq!(requested.take(), Some(A::Confirm));
    }

    #[test]
    fn backup_actions_scroll_into_the_safe_pane_after_folding() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 951);
        app.window().set_size(PhysicalSize::new(951, 669));
        app.set_external_navigation(true);
        app.set_external_settings_back(true);
        app.set_settings_enabled(true);
        app.set_backup_enabled(true);
        let viewport = ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            inset_top: 34.,
            inset_bottom: 34.,
            ..Default::default()
        };
        app.set_viewport(viewport.clone());
        app.set_page(ApplicationPage::Settings);
        app.set_backup_copy(BackupCopy {
            title: "Backup".into(),
            select_all: "Select all".into(),
            export_button: "Export selection".into(),
            import_button: "Import…".into(),
            ..Default::default()
        });
        app.set_backup_data(BackupModel {
            choices: slint::ModelRc::new(slint::VecModel::from(vec![
                BackupChoiceRow::default();
                10
            ])),
            warning: "Contains sensitive data".into(),
            can_submit: true,
            ..Default::default()
        });
        labeled(&app, "Backup").invoke_accessible_default_action();
        assert!(app.get_backup_settings_open());
        mock_elapsed_time(350);
        labeled(&app, "Export selection");
        app.set_viewport(ApplicationViewport {
            inset_end: 511.5,
            ..viewport
        });
        mock_elapsed_time(350);
        let all = labeled(&app, "Select all");
        let before = all.absolute_position().y;
        // Match the single-finger event sequence forwarded by the UIKit host.
        let button = PointerEventButton::Left;
        let mut position = LogicalPosition::new(120., 416.);
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        for y in [392., 284., 160., 66.] {
            mock_elapsed_time(16);
            position.y = y;
            app.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
        }
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        app.window().dispatch_event(WindowEvent::PointerExited);
        mock_elapsed_time(500);
        assert!(all.absolute_position().y < before);
        for button in [labeled(&app, "Export selection"), labeled(&app, "Import…")] {
            assert!(button.size().height >= 44.);
            assert!(button.absolute_position().y + button.size().height <= 635.);
        }
    }

    #[test]
    fn mobile_destination_reselect_scrolls_content_without_moving_the_settings_catalogue() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};

        let app = set_up(1, 923);
        app.set_external_navigation(true);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Settings);
        let catalogue = ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::Button)
            .match_accessible_label("Appearance")
            .find_first()
            .unwrap();
        catalogue.invoke_accessible_default_action();
        assert!(app.get_show_display_settings());
        app.window().set_size(PhysicalSize::new(923, 180));
        // Track the heading inside the scrollable card, not the labelled viewport.
        let detail = ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::Text)
            .match_accessible_label("Appearance")
            .find_all()
            .into_iter()
            .find(|item| {
                item.absolute_position().x
                    > catalogue.absolute_position().x + catalogue.size().width
            })
            .unwrap();
        let catalogue_y = catalogue.absolute_position().y;
        let detail_at = detail.absolute_position();
        let scroll_detail = || {
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(detail_at.x + 8.0, detail_at.y + 8.0),
                delta_x: 0.0,
                delta_y: -95.0,
            });
            assert!(detail.absolute_position().y < detail_at.y);
            assert_eq!(catalogue.absolute_position().y, catalogue_y);
        };
        scroll_detail();
        app.set_mobile_navigation(mobile_bottom_navigation(111.));
        let tab = |name| {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Tab)
                .match_accessible_label(name)
                .find_first()
                .unwrap()
        };
        let settings = tab("Settings");
        assert_eq!(settings.accessible_item_selected(), Some(true));
        assert_eq!(tab("Home").accessible_item_selected(), Some(false));
        let dock_position = settings.absolute_position();
        settings.mock_single_click(PointerEventButton::Left);
        mock_elapsed_time(0);
        assert_eq!(detail.absolute_position().y, detail_at.y);
        scroll_detail();
        assert_eq!(settings.absolute_position(), dock_position);

        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        mock_elapsed_time(0);
        assert_eq!(detail.absolute_position().y, detail_at.y);
        scroll_detail();
        let reselect_settings = || tab("Settings").invoke_accessible_default_action();
        reselect_settings();
        mock_elapsed_time(0);
        assert_eq!(catalogue.absolute_position().y, catalogue_y);
        assert_eq!(detail.absolute_position().y, detail_at.y);
        assert_eq!(app.get_page(), ApplicationPage::Settings);

        app.set_page(ApplicationPage::About);
        reselect_settings();
        assert_eq!(app.get_page(), ApplicationPage::About);
    }

    #[test]
    fn short_landscape_can_scroll_until_apply_is_reachable() {
        let app = set_up(1, 923);
        app.window().set_size(PhysicalSize::new(923, 390));
        publish_pending_node_changes(&app);
        assert_eq!(app.window().size().height, 390);
        let apply = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Apply Now")
                .find_first()
                .filter(|button| {
                    let y = button.absolute_position().y;
                    y >= 0.0 && y + button.size().height <= 390.0
                })
        };
        if apply().is_none() {
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(475.0, 220.0),
                delta_x: 0.0,
                delta_y: -220.0,
            });
        }
        let button = apply().expect("the pending action must be reachable");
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
        publish_pending_node_changes(&app);
        let apply = labeled(&app, "همین حالا اعمال کن");
        let reset = labeled(&app, "بازنشانی");
        let x_apply = apply.absolute_position().x;
        let x_reset = reset.absolute_position().x;
        assert!(0.0 <= x_apply && x_apply + apply.size().width <= x_reset);
        assert!(x_reset + reset.size().width <= 448.0);
    }

    #[test]
    fn cold_nodes_exposes_recovery_and_disables_an_unconfirmed_save() {
        use slint::{ModelRc, VecModel};

        let app = set_up(1, 448);
        app.set_page(ApplicationPage::Nodes);
        app.set_node_status(PageStatus::Unavailable);
        app.set_node_identity_conflicted(true);
        app.set_node_recovery_label("Review Duplicate IDs".into());
        app.set_node_recovery_text("Duplicate node IDs prevent switching.".into());
        let writes = Rc::new(Cell::new(0));
        let seen = writes.clone();
        let view = app.as_weak();
        app.on_node_editor_requested(move |action, _, _| match action {
            NodeEditorAction::ReviewIdentity => {
                let app = view.unwrap();
                app.set_node_editor_model(NodeEditorModel {
                    open: true,
                    heading: "Resolve Duplicate Node IDs".into(),
                    identity_repair: true,
                    close_label: "Close".into(),
                    block_primary: true,
                    acknowledge_label: "I understand that references stay with the selected nodes."
                        .into(),
                    controls: ModelRc::new(VecModel::from(vec![NodeEditorButton {
                        action: NodeEditorAction::SaveIdentity,
                        label: "Confirm and Save New IDs".into(),
                        primary: true,
                        ..Default::default()
                    }])),
                    ..Default::default()
                });
            }
            NodeEditorAction::SaveIdentity => seen.set(seen.get() + 1),
            _ => {}
        });
        labeled(&app, "Review Duplicate IDs").mock_single_click(PointerEventButton::Left);
        assert!(app.get_node_editor_model().open);
        labeled(&app, "Confirm and Save New IDs").invoke_accessible_default_action();
        assert_eq!(
            writes.get(),
            0,
            "the unconfirmed recovery cannot dispatch Save"
        );

        let mut draft = app.get_node_editor_model();
        draft.block_primary = false;
        draft.acknowledged = true;
        app.set_node_editor_model(draft);
        labeled(&app, "Confirm and Save New IDs").invoke_accessible_default_action();
        assert_eq!(writes.get(), 1);
    }

    #[test]
    fn rule_duplicate_uses_the_publication_of_the_pressed_row() {
        let app = set_up(2, 900);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            duplicate: "Duplicate".into(),
            more_actions: "More".into(),
            ..Default::default()
        });
        app.set_routing_pages(RoutingPages {
            saved_revision: "8".into(),
            saved_version: "base".into(),
            staged_revision: "4".into(),
            traffic: PageData {
                status: PageStatus::Ready,
                rows: slint::ModelRc::new(slint::VecModel::from(vec![PageRow {
                    id: "saved-rule".into(),
                    title: "Office".into(),
                    action: "Toggle".into(),
                    ..Default::default()
                }])),
                ..Default::default()
            },
            ..Default::default()
        });
        let writes = Rc::new(std::cell::RefCell::new(Vec::new()));
        let requests = writes.clone();
        app.on_save_routing_rule(move |request| requests.borrow_mut().push(request));
        labeled(&app, "Duplicate").invoke_accessible_default_action();
        {
            let requests = writes.borrow();
            assert_eq!(requests.len(), 1);
            let copy = &requests[0];
            assert_eq!(copy.section, RoutingSection::Traffic);
            assert_eq!(copy.id.as_str(), "saved-rule");
            assert_eq!(copy.saved_revision.as_str(), "8");
            assert_eq!(copy.saved_version.as_str(), "base");
            assert_eq!(copy.duplicate_staged_revision.as_str(), "4");
            assert!(copy.name.is_empty());
        }
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        labeled(&app, "More").invoke_accessible_default_action();
        assert_eq!(writes.borrow().len(), 1, "opening the menu must not write");
    }

    fn editable_rule_list(app: &Dashboard, mobile: bool, count: usize) {
        use slint::{ModelRc, VecModel};

        app.set_page(ApplicationPage::Routing);
        app.set_viewport(ApplicationViewport {
            mobile,
            ..Default::default()
        });
        app.set_routing_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            duplicate: "Duplicate".into(),
            more_actions: "More".into(),
            move_top: "Move to Top".into(),
            move_up: "Move Up".into(),
            move_down: "Move Down".into(),
            move_bottom: "Move to Bottom".into(),
            ..Default::default()
        });
        let rows = || PageData {
            status: PageStatus::Ready,
            rows: ModelRc::new(VecModel::from(
                (0..count)
                    .map(|index| PageRow {
                        id: format!("rule-{index}").into(),
                        title: format!("Rule {index}").into(),
                        detail: if index % 2 == 0 {
                            "example.org".into()
                        } else {
                            "".into()
                        },
                        action: "Toggle".into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        };
        app.set_routing_pages(RoutingPages {
            saved_revision: "8".into(),
            saved_version: "base".into(),
            staged_revision: "4".into(),
            traffic: rows(),
            dns: rows(),
            ..Default::default()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
    }

    #[test]
    fn mobile_rule_inspection_opens_each_plane_without_editing_and_closes_under_privacy() {
        let app = set_up(1, 402);
        app.window().set_size(PhysicalSize::new(402, 760));
        editable_rule_list(&app, true, 1);
        app.set_routing_writes_enabled(false);
        app.set_dns_protection(DnsProtectionModel {
            close_label: "Close details".into(),
            ..Default::default()
        });
        app.set_routing_rule_copy(RoutingRuleCopy {
            inspect_traffic: "Match Conditions / Traffic".into(),
            inspect_dns: "Match Conditions / DNS".into(),
            ..app.get_routing_rule_copy()
        });
        let reads = Rc::new(Cell::new(0));
        let requests = reads.clone();
        app.on_inspect_routing_rule(move |section, id, revision, version, stage| {
            assert_eq!(id, "rule-0");
            assert_eq!(revision, "8");
            assert_eq!(version, "base");
            assert_eq!(stage, "4");
            requests.set(requests.get() + 1);
            if section == RoutingSection::Traffic {
                "Traffic conditions and action".into()
            } else {
                "DNS conditions and answer".into()
            }
        });
        let count = Rc::new(Cell::new(0));
        let attempts = count.clone();
        app.on_open_routing_rule(move |_, _| attempts.set(attempts.get() + 1));
        let present = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };

        let route = labeled(&app, "Rule 0 · Match Conditions / Traffic");
        assert_eq!(reads.get(), 0);
        assert!(route
            .accessible_description()
            .is_none_or(|text| text.is_empty()));
        route.invoke_accessible_default_action();
        labeled(&app, "Traffic conditions and action");
        labeled(&app, "Close details").invoke_accessible_default_action();
        assert!(!present("Traffic conditions and action"));

        route.invoke_accessible_default_action();
        let text: slint::SharedString = Key::Escape.into();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        assert!(!present("Traffic conditions and action"));

        route.invoke_accessible_default_action();
        app.set_routing_section(RoutingSection::Dns);
        assert!(!present("Traffic conditions and action"));
        labeled(&app, "Rule 0 · Match Conditions / DNS").invoke_accessible_default_action();
        labeled(&app, "DNS conditions and answer");
        app.set_privacy_covered(true);
        assert!(!present("Rule 0 · Match Conditions / DNS"));
        app.set_privacy_covered(false);
        assert!(!present("DNS conditions and answer"));
        assert_eq!(reads.get(), 4);
        assert_eq!(count.get(), 0);
        assert!(!app.get_routing_rule_draft().open);
    }

    #[test]
    fn busy_rule_rows_block_writes_and_only_known_missing_resources_link_to_the_library() {
        let app = set_up(2, 1000);
        editable_rule_list(&app, false, 2);
        let mut copy = app.get_routing_rule_copy();
        copy.edit = "Edit".into();
        app.set_routing_rule_copy(copy);
        let toggle = labeled(&app, "Toggle Rule 0");
        let edit = labeled(&app, "Edit Rule 0");
        app.set_routing_edit_busy(true);
        assert_eq!(toggle.accessible_enabled(), Some(false));
        assert_eq!(edit.accessible_enabled(), Some(false));
        app.set_routing_edit_busy(false);
        assert_eq!(toggle.accessible_enabled(), Some(true));
        assert_eq!(edit.accessible_enabled(), Some(true));
        let mut pages = app.get_routing_pages();
        let mut row = slint::Model::row_data(&pages.traffic.rows, 0).unwrap();
        row.checked = true;
        pages.traffic.rows = slint::ModelRc::new(slint::VecModel::from(vec![row]));
        pages.missing_resource_tip = "Missing resource".into();
        pages.open_resources_label = "Open resources".into();
        app.set_routing_pages(pages.clone());
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Open resources Rule 0")
            .find_first()
            .is_none());
        pages.resources.missing_traffic =
            slint::ModelRc::new(slint::VecModel::from(vec!["rule-0".into()]));
        app.set_routing_pages(pages);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(
            labeled(&app, "Toggle Rule 0")
                .accessible_description()
                .as_deref(),
            Some("Missing resource")
        );
        labeled(&app, "Open resources Rule 0").invoke_accessible_default_action();
        assert_eq!(app.get_routing_section(), RoutingSection::Resources);
    }

    #[test]
    fn desktop_single_rule_removal_needs_confirmation_on_the_opened_publication() {
        let app = set_up(2, 900);
        editable_rule_list(&app, false, 1);
        app.set_routing_rule_copy(RoutingRuleCopy {
            edit: "Edit".into(),
            delete: "Delete rule".into(),
            confirm_delete: "Confirm delete?".into(),
            cancel: "Cancel".into(),
            ..app.get_routing_rule_copy()
        });
        let weak = app.as_weak();
        app.on_open_routing_rule(move |section, id| {
            let ui = weak.upgrade().unwrap();
            let pages = ui.get_routing_pages();
            ui.set_routing_rule_draft(RoutingRuleDraft {
                open: true,
                id,
                section,
                saved_revision: pages.saved_revision,
                saved_version: pages.saved_version,
                staged_revision: pages.staged_revision,
                ..Default::default()
            });
        });
        let writes = Rc::new(Cell::new(0));
        let seen = writes.clone();
        app.on_delete_routing_rule(move |draft| {
            assert_eq!(draft.id, "rule-0");
            assert_eq!(draft.saved_revision, "8");
            assert_eq!(draft.saved_version, "base");
            assert_eq!(draft.staged_revision, "5");
            seen.set(seen.get() + 1);
        });
        let click = |label: &str| labeled(&app, label).invoke_accessible_default_action();
        click("More Rule 0");
        let mut pages = app.get_routing_pages();
        pages.staged_revision = "5".into();
        app.set_routing_pages(pages);
        click("Delete rule");
        assert!(!app.get_routing_rule_draft().open);
        click("More Rule 0");
        click("Delete rule");
        click("Cancel");
        assert!(!app.get_routing_rule_draft().open);
        click("More Rule 0");
        click("Delete rule");
        app.set_routing_edit_busy(true);
        assert_eq!(
            labeled(&app, "Confirm delete?").accessible_enabled(),
            Some(false)
        );
        assert_eq!(writes.get(), 0);
        app.set_routing_edit_busy(false);
        click("Confirm delete?");
        assert_eq!(writes.get(), 1);
    }

    #[test]
    fn native_rule_mobile_menu_preserves_the_opened_row_and_move_boundaries() {
        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 780));
        editable_rule_list(&app, true, 2);
        let moves = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = moves.clone();
        app.on_move_routing_rule(move |source, delta, stage| {
            seen.borrow_mut()
                .push((source.id.to_string(), delta, stage.to_string()));
        });
        for (index, enabled, disabled, delta) in [
            (0, "Move Down", "Move Up", 1),
            (1, "Move Up", "Move Down", -1),
        ] {
            let trigger = labeled(&app, &format!("More Rule {index}"));
            let pos = trigger.absolute_position();
            let size = trigger.size();
            assert!(size.width >= 44.0 && size.height >= 44.0);
            desktop_press(
                &app,
                LogicalPosition::new(pos.x + size.width / 2., pos.y + 2.),
            );
            assert_eq!(labeled(&app, disabled).accessible_enabled(), Some(false));
            let target = labeled(&app, enabled);
            assert_eq!(target.accessible_enabled(), Some(true));
            target.invoke_accessible_default_action();
            assert_eq!(
                moves.take(),
                vec![(format!("rule-{index}"), delta, "4".to_string())]
            );
            assert_eq!(trigger.accessible_expanded(), Some(false));
        }
    }

    #[test]
    fn native_rule_menu_keeps_focus_and_uses_its_opened_publication() {
        let app = set_up(2, 900);
        editable_rule_list(&app, false, 4);
        let moves = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = moves.clone();
        app.on_move_routing_rule(move |source, delta, stage| {
            seen.borrow_mut().push((source.id, delta, stage));
        });
        let press = |key: Key| {
            let text: slint::SharedString = key.into();
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        labeled(&app, "More Rule 0").mock_single_click(PointerEventButton::Left);
        assert_eq!(
            labeled(&app, "Move to Top").accessible_enabled(),
            Some(false)
        );
        assert_eq!(labeled(&app, "Move Up").accessible_enabled(), Some(false));
        assert_eq!(labeled(&app, "Move Down").accessible_enabled(), Some(true));
        press(Key::Escape);
        assert!(moves.borrow().is_empty());
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Move Down")
            .find_first()
            .is_none());
        press(Key::Return);
        assert_eq!(labeled(&app, "Move Down").accessible_enabled(), Some(true));
        let mut pages = app.get_routing_pages();
        pages.staged_revision = "5".into();
        app.set_routing_pages(pages);
        press(Key::Return);
        assert_eq!(*moves.borrow(), [("rule-0".into(), 1, "4".into())]);
    }

    #[test]
    fn native_rule_desktop_drag_uses_the_target_row_original_index() {
        let app = set_up(2, 900);
        editable_rule_list(&app, false, 4);
        let moves = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = moves.clone();
        app.on_move_routing_rule(move |source, delta, stage| {
            seen.borrow_mut()
                .push((source.section, source.id, delta, stage));
        });
        let grips = || {
            ElementQuery::from_root(&app)
                .match_inherits("RuleReorderGrip")
                .find_all()
        };
        let rows = grips();
        assert_eq!(rows.len(), 4);
        let target = rows[3].absolute_position();
        rows[0].mock_drag(
            LogicalPosition::new(target.x + 4.0, target.y + 4.0),
            PointerEventButton::Left,
        );
        i_slint_backend_testing::testing_backend::mock_elapsed_time(2);
        assert_eq!(
            *moves.borrow(),
            [(RoutingSection::Traffic, "rule-0".into(), 3, "4".into())]
        );
    }

    #[test]
    fn native_rule_mobile_touch_pans_before_hold_and_inserts_at_the_row_center() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time as advance;
        use i_slint_core::{input::TouchPhase, lengths::LogicalPoint};
        use slint::platform::InternalEvent;

        let app = set_up(2, 412);
        editable_rule_list(&app, true, 24);
        let moves = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = moves.clone();
        app.on_move_routing_rule(move |source, delta, stage| {
            seen.borrow_mut().push((source.id, delta, stage));
        });
        let pos = |index: usize| {
            let grip = &ElementQuery::from_root(&app)
                .match_inherits("RuleReorderGrip")
                .find_all()[index];
            let p = grip.absolute_position();
            LogicalPoint::new(
                p.x + grip.size().width / 2.0,
                p.y + grip.size().height / 2.0,
            )
        };
        let touch = |position, phase| {
            app.window()
                .dispatch_event(WindowEvent::internal(InternalEvent::Touch {
                    id: 0,
                    position,
                    phase,
                    event_time: None,
                    history: Default::default(),
                }));
        };
        let start = pos(0);
        let third = pos(2);
        let above_center = LogicalPoint::new(third.x, third.y - 3.0);
        touch(start, TouchPhase::Started);
        advance(100); // The stock Flickable delivers its deferred press.
        advance(220);
        touch(above_center, TouchPhase::Moved);
        touch(above_center, TouchPhase::Ended);
        advance(2);
        assert_eq!(*moves.borrow(), [("rule-0".into(), 1, "4".into())]);

        let card = ElementQuery::from_root(&app)
            .match_inherits("PageRows")
            .find_first()
            .unwrap();
        let top = card.absolute_position().y;
        let start = pos(2);
        let fast_swipe = LogicalPoint::new(start.x, start.y - 90.0);
        touch(start, TouchPhase::Started);
        advance(30);
        touch(fast_swipe, TouchPhase::Moved);
        touch(fast_swipe, TouchPhase::Ended);
        advance(350);
        assert_eq!(moves.borrow().len(), 1);
        assert!(
            card.absolute_position().y < top,
            "an early swipe on a rule must move the entire page"
        );
    }

    #[test]
    fn cancelled_touch_in_scrollable_content_never_releases_or_clicks() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time as advance;
        use i_slint_core::{input::TouchPhase, lengths::LogicalPoint};
        use slint::platform::InternalEvent;

        i_slint_backend_testing::init_no_event_loop();
        let scene = ScrollTouchCancellation::new().unwrap();
        scene.show().unwrap();
        let touch = |id, phase| {
            scene
                .window()
                .dispatch_event(WindowEvent::internal(InternalEvent::Touch {
                    id,
                    position: LogicalPoint::new(40., 30.),
                    phase,
                    event_time: None,
                    history: Default::default(),
                }));
        };
        let counts = || {
            (
                scene.get_releases(),
                scene.get_clicks(),
                scene.get_cancels(),
            )
        };

        touch(0, TouchPhase::Started);
        assert!(
            !scene.get_target_pressed(),
            "Flickable must defer the press"
        );
        touch(0, TouchPhase::Cancelled);
        advance(500);
        assert!(!scene.get_target_pressed());
        assert_eq!(counts(), (0, 0, 0));

        touch(1, TouchPhase::Started);
        advance(200);
        assert!(
            scene.get_target_pressed(),
            "Flickable must forward a held press"
        );
        touch(1, TouchPhase::Cancelled);
        assert!(!scene.get_target_pressed());
        assert_eq!(counts(), (0, 0, 1));

        touch(2, TouchPhase::Started);
        touch(2, TouchPhase::Ended);
        assert!(!scene.get_target_pressed());
        assert_eq!(counts(), (1, 1, 1));
    }

    #[test]
    fn native_rule_dns_workspace_labels_fit_and_keep_rules_separate_at_mobile_width() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 412);
        editable_rule_list(&app, true, 4);
        app.set_routing_section(RoutingSection::Dns);
        app.set_routing_dns_editor_enabled(true);
        for (language, labels) in [
            (2, ["Resolution Rules", "DNS Servers", "Server Groups"]),
            (3, ["Правила разрешения", "DNS-серверы", "Группы серверов"]),
            (4, ["قوانین تفکیک نام", "سرورهای DNS", "گروه‌های سرور"]),
        ] {
            app.set_language(language);
            app.set_routing_dns_labels(ModelRc::new(VecModel::from(
                labels.map(Into::into).to_vec(),
            )));
            for (label, workspace) in labels.into_iter().zip([
                DnsWorkspace::Rules,
                DnsWorkspace::Servers,
                DnsWorkspace::Groups,
            ]) {
                let tab = labeled(&app, label);
                let left = tab.absolute_position().x;
                assert!(
                    tab.size().width >= 60.0 && left >= 0.0 && left + tab.size().width <= 412.0,
                    "{label} is outside the readable workspace at 412px"
                );
                tab.mock_single_click(PointerEventButton::Left);
                assert_eq!(app.get_routing_dns_workspace(), workspace);
                assert_eq!(
                    ElementQuery::from_root(&app)
                        .match_accessible_label("More Rule 0")
                        .find_first()
                        .is_some(),
                    workspace == DnsWorkspace::Rules,
                );
            }
        }
    }

    #[test]
    fn mobile_network_options_arrive_without_resizing_the_selected_control() {
        let app = set_up(1, 390);
        app.set_full_navigation(true);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.0,
            ..Default::default()
        });
        // The window has already received its mobile viewport before the user
        // enters settings. Flush that change separately from the options reply.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let mut row = NetworkSettingRow {
            kind: NetworkSettingKind::Choice,
            field: NetworkSettingField::UtlsPolicy,
            title: "Global uTLS Fingerprint".into(),
            options_pending: true,
            choices: slint::ModelRc::new(slint::VecModel::from(vec!["Follow".into()])),
            ..Default::default()
        };
        let rows = Rc::new(slint::VecModel::from(vec![row.clone()]));
        app.set_network_settings_data(NetworkSettingsModel {
            groups: slint::ModelRc::new(slint::VecModel::from(vec![NetworkSettingGroup {
                section: NetworkSettingsSection::Network,
                rows: rows.clone().into(),
                ..Default::default()
            }])),
            ..Default::default()
        });
        app.set_page(ApplicationPage::Settings);
        labeled(&app, "Network").invoke_accessible_default_action();
        let choice = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Global uTLS Fingerprint")
                .find_all()
                .into_iter()
                .find(|el| el.accessible_value().as_deref() == Some("Follow"))
                .unwrap()
        };
        let before = choice();
        assert_eq!(before.accessible_enabled(), Some(false));
        assert_eq!(before.size().height, 40.0);
        let bounds = (before.absolute_position(), before.size());
        row.enabled = true;
        row.options_pending = false;
        row.choices = slint::ModelRc::new(slint::VecModel::from(vec![
            "Follow".into(),
            "An unselected profile with a longer name".into(),
        ]));
        slint::Model::set_row_data(&*rows, 0, row);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let refreshed = choice();
        assert_eq!(refreshed.accessible_enabled(), Some(true));
        assert_eq!((refreshed.absolute_position(), refreshed.size()), bounds);
    }

    #[test]
    fn desktop_tun_report_keeps_refresh_at_the_trailing_edge_and_separate_from_help() {
        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_network_settings_data(NetworkSettingsModel {
            groups: slint::ModelRc::from([NetworkSettingGroup {
                section: NetworkSettingsSection::Tun,
                show_mesh_evidence: true,
                ..Default::default()
            }]),
            ..Default::default()
        });
        app.set_mesh_route_evidence(MeshEvidenceModel {
            title: "Subnet report".into(),
            refresh_label: "Refresh report".into(),
            scope_help: "How routes are selected".into(),
            ..Default::default()
        });
        let sent = Rc::new(Cell::new(0));
        let calls = sent.clone();
        app.on_mesh_action(move |action, _, _| {
            assert_eq!(action, MeshAction::RefreshRouteEvidence);
            calls.set(calls.get() + 1);
        });
        labeled(&app, "Settings").invoke_accessible_default_action();
        labeled(&app, "TUN").mock_single_click(PointerEventButton::Left);
        let refresh = labeled(&app, "Refresh report");
        let report = ElementQuery::from_root(&app)
            .match_accessible_label("Subnet report")
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Groupbox)
            .find_first()
            .unwrap();
        let end = |item: &ElementHandle| item.absolute_position().x + item.size().width;
        assert!((end(&report) - end(&refresh)).abs() < 1.);
        refresh.mock_single_click(PointerEventButton::Left);
        assert_eq!(sent.get(), 1);
    }

    #[test]
    fn network_switch_reflects_publications_without_reopening_the_pane() {
        let app = set_up(1, 1060);
        app.set_full_navigation(true);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        let mut row = NetworkSettingRow {
            kind: NetworkSettingKind::Toggle,
            field: NetworkSettingField::AutoRoute,
            enabled: true,
            title: "Automatic routes".into(),
            ..Default::default()
        };
        let rows = Rc::new(slint::VecModel::from(vec![row.clone()]));
        app.set_network_settings_data(NetworkSettingsModel {
            groups: slint::ModelRc::new(slint::VecModel::from(vec![NetworkSettingGroup {
                section: NetworkSettingsSection::Tun,
                rows: rows.clone().into(),
                ..Default::default()
            }])),
            ..Default::default()
        });
        let sent = Rc::new(Cell::new(None));
        let request = sent.clone();
        app.on_network_setting_requested(move |field, _, value, submit, discard| {
            assert_eq!(field, NetworkSettingField::AutoRoute);
            assert!(submit && !discard);
            request.set(Some(value));
        });
        labeled(&app, "Settings").invoke_accessible_default_action();
        labeled(&app, "TUN").mock_single_click(PointerEventButton::Left);
        assert_eq!(app.get_selected_setting(), SettingsPane::Tun);
        let control = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Automatic routes")
                .find_all()
                .into_iter()
                .find(|el| el.accessible_checked().is_some())
                .unwrap()
        };
        for next in [true, false] {
            control().mock_single_click(PointerEventButton::Left);
            assert_eq!(
                sent.take().unwrap().as_str(),
                if next { "true" } else { "false" }
            );
            assert_eq!(control().accessible_checked(), Some(!next));
            row.checked = next;
            slint::Model::set_row_data(&*rows, 0, row.clone());
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            assert_eq!(control().accessible_checked(), Some(next));
        }
    }

    #[test]
    fn desktop_custom_dns_discard_does_not_submit_the_focused_draft() {
        check_custom_dns_discard(false);
    }

    #[test]
    fn mobile_custom_dns_discard_does_not_submit_the_focused_draft() {
        check_custom_dns_discard(true);
    }

    fn check_custom_dns_discard(mobile: bool) {
        let app = set_up(1, if mobile { 390 } else { 1060 });
        app.set_full_navigation(true);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(!mobile);
        let title = "Add Custom DNS";
        app.set_network_settings_data(NetworkSettingsModel {
            groups: slint::ModelRc::new(slint::VecModel::from(vec![NetworkSettingGroup {
                section: NetworkSettingsSection::Dns,
                rows: slint::ModelRc::new(slint::VecModel::from(vec![NetworkSettingRow {
                    kind: NetworkSettingKind::Lines,
                    field: NetworkSettingField::NodeResolverAdd,
                    entries: slint::ModelRc::new(slint::VecModel::from(vec![NetworkListEntry {
                        is_new: true,
                        ..Default::default()
                    }])),
                    title: title.into(),
                    enabled: true,
                    ..Default::default()
                }])),
                ..Default::default()
            }])),
            cancel: "Cancel".into(),
            ..Default::default()
        });
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let requests = events.clone();
        app.on_network_list_requested(move |field, action, index, _| {
            if action != NetworkListAction::Edit {
                requests.borrow_mut().push((field, action, index));
            }
        });
        if mobile {
            app.set_viewport(ApplicationViewport {
                mobile: true,
                text_scale: 1.0,
                ..Default::default()
            });
            app.set_page(ApplicationPage::Settings);
        } else {
            labeled(&app, "Settings").invoke_accessible_default_action();
        }
        buttons(&app)
            .into_iter()
            .find(|item| item.accessible_label().as_deref() == Some("DNS"))
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(app.get_selected_setting(), SettingsPane::Dns);

        let input = labeled(&app, &format!("{title} · 1"));
        input.mock_single_click(PointerEventButton::Left);
        input.set_accessible_value("https://1.1.1.1/dns-query");
        let cancel = labeled(&app, &format!("Cancel · {title} · 1"));
        assert_eq!(cancel.size().height, input.size().height);
        assert_eq!(cancel.size().width, input.size().height);
        if mobile {
            assert_eq!(cancel.size().width, 44.);
        }
        cancel.mock_single_click(PointerEventButton::Left);
        assert_eq!(
            *events.borrow(),
            [(
                NetworkSettingField::NodeResolverAdd,
                NetworkListAction::Cancel,
                0
            )]
        );
    }

    #[test]
    fn desktop_home_tailscale_warning_opens_the_acknowledged_node() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = set_up(1, 900);
        let action = "Choose exit node";
        let sign_in = "Finish Tailscale sign-in";
        let generic = "Tailnet peers offline";
        app.set_home_node_controls(HomeNodeControls {
            tunnel_health: generic.into(),
            ..Default::default()
        });
        app.set_home(HomeModel {
            phase: 3,
            exit_kind: 1,
            ..Default::default()
        });
        let visible = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_first()
                .is_some()
        };
        assert!(!visible(sign_in));
        assert!(visible(generic));

        app.set_ts_exit_warning_id("sampled-ts".into());
        app.set_ts_exit_warning_message("Tailscale sign-in is required".into());
        app.set_ts_exit_warning_action(sign_in.into());
        assert!(visible(sign_in));
        assert_eq!(app.get_home().exit_kind, 1);

        app.set_home(HomeModel {
            phase: 3,
            exit_kind: 3,
            exit_name: "Tailnet A".into(),
            ..Default::default()
        });
        app.set_ts_exit_warning_message("No Tailscale exit device selected".into());
        app.set_ts_exit_warning_action(action.into());
        assert!(visible(generic));
        let admit = Rc::new(Cell::new(false));
        let host_admits = admit.clone();
        let weak = app.as_weak();
        app.on_mesh_action(move |action, id, _| {
            let app = weak.upgrade().unwrap();
            if matches!(action, MeshAction::LeaveForm | MeshAction::Close) {
                app.set_mesh_draft(Default::default());
                app.set_mesh_model(Default::default());
                if action == MeshAction::Close {
                    app.set_mesh_editor_open(false);
                }
                return;
            }
            assert_eq!(action, MeshAction::OpenTsWarning);
            assert_eq!(id, "sampled-ts");
            if host_admits.get() {
                app.set_mesh_draft(MeshDraft {
                    id,
                    ..Default::default()
                });
                app.set_mesh_model(MeshModel {
                    form_open: true,
                    ..Default::default()
                });
                app.set_mesh_editor_open(true);
            }
        });
        labeled(&app, action).invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Home);
        admit.set(true);
        labeled(&app, action).invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        assert!(app.get_mesh_editor_open());
        assert_eq!(app.get_mesh_draft().id, "sampled-ts");
        mock_elapsed_time(0);
        assert!(app.invoke_application_back());
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Home);
        assert!(!app.get_mesh_editor_open());

        // The auxiliary Dashboard may open an editor while the main window
        // is on another page. Preparing the form alone must not count as a reveal.
        app.set_mesh_editor_open(true);
        app.set_mesh_draft(MeshDraft {
            id: "from-dashboard".into(),
            ..Default::default()
        });
        assert!(!app.invoke_reveal_mesh_node("stale-target".into()));
        assert_eq!(app.get_page(), ApplicationPage::Home);
        assert!(app.invoke_reveal_mesh_node("from-dashboard".into()));
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        assert!(app.invoke_application_back());
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
        app.invoke_navigate_main(ApplicationPage::Home);
        mock_elapsed_time(0);

        labeled(&app, action).invoke_accessible_default_action();
        mock_elapsed_time(0);
        app.set_mesh_draft(MeshDraft {
            id: "opened-from-dashboard".into(),
            ..Default::default()
        });
        mock_elapsed_time(0);
        assert!(app.invoke_application_back());
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Nodes);
    }

    #[test]
    fn mobile_home_keeps_measurement_feedback_separate_from_network_cooldown() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Home);
        app.set_home(HomeModel {
            phase: 3,
            ..Default::default()
        });
        app.set_mobile_home_layout(HomeLayout {
            ready: true,
            lanes: [HomeLaneView {
                width: 370.0,
                height: 490.0,
                ..Default::default()
            }]
            .into(),
        });
        app.set_action_feedback("Speed test complete".into());
        app.set_home_network_check_feedback("Network check failed".into());
        app.set_home_network_check_notice("Try later".into());
        mock_elapsed_time(0);
        labeled(&app, "Speed test complete");
        labeled(&app, "Network check failed\nTry later");

        // Android withdraws the old geometry before it delivers the rotated viewport.
        let layout = app.get_mobile_home_layout();
        app.set_mobile_home_layout(HomeLayout::default());
        mock_elapsed_time(0);
        assert!(app.get_home_route_active());
        assert!(!app.get_home_context_active());
        app.set_mobile_home_layout(layout);
        mock_elapsed_time(0);
        labeled(&app, "Network check failed\nTry later");

        app.set_home_network_check_feedback("".into());
        mock_elapsed_time(0);
        labeled(&app, "Speed test complete");
        labeled(&app, "Try later");

        app.set_home_network_check_feedback("Network check failed".into());
        app.set_page(ApplicationPage::Nodes);
        mock_elapsed_time(0);
        assert!(!app.get_home_route_active());
        assert!(app.get_home_network_check_feedback().is_empty());
    }

    #[test]
    fn mobile_dns_notice_has_one_action_and_follows_the_current_home_status() {
        let app = set_up(2, 390);
        app.set_settings_enabled(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.25,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Home);
        let flush = || i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let title = "Encrypted DNS lookup failed.";
        let hint = "Choose another encrypted resolver in DNS settings and try again.";
        let message = format!("{title} {hint}");
        let action = "Open DNS settings";
        let count = |label: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .find_all()
                .len()
        };
        let primary = HomeLaneView {
            width: 370.0,
            height: 490.0,
            ..Default::default()
        };
        app.set_mobile_home_layout(HomeLayout {
            ready: true,
            lanes: [primary.clone()].into(),
        });
        app.set_home(HomeModel {
            phase: 3,
            ..Default::default()
        });
        flush();
        assert_eq!(count(&message), 0);

        let mut details = app.get_home_details();
        details.doh_notice = HomeDohNotice {
            title: title.into(),
            hint: hint.into(),
            action: action.into(),
        };
        app.set_home_details(details.clone());
        flush();
        assert_eq!(count(&message), 1);
        assert!(labeled(&app, &message).size().height > 30.0);
        assert!(labeled(&app, action).size().height >= 44.0);

        app.window().set_size(PhysicalSize::new(780, 390));
        app.set_mobile_home_layout(HomeLayout {
            ready: true,
            lanes: [
                HomeLaneView {
                    height: 370.0,
                    ..primary
                },
                HomeLaneView {
                    x: 390.0,
                    width: 370.0,
                    height: 370.0,
                    ..Default::default()
                },
            ]
            .into(),
        });
        flush();
        assert_eq!(count(&message), 1);
        assert_eq!(count(action), 1);

        let connected = app.get_home();
        app.set_home(HomeModel {
            waiting_for_network: true,
            ..connected.clone()
        });
        flush();
        assert_eq!(count(&message), 0);
        for phase in [0, 1, 2] {
            app.set_home(HomeModel {
                phase,
                ..connected.clone()
            });
            flush();
            assert_eq!(count(&message), 0);
        }
        app.set_home(connected);
        let mut recovered = details.clone();
        recovered.doh_notice = HomeDohNotice::default();
        app.set_home_details(recovered);
        flush();
        assert_eq!(count(&message), 0);

        app.set_home_details(details);
        flush();
        labeled(&app, action).mock_single_click(PointerEventButton::Left);
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        assert_eq!(app.get_selected_setting(), SettingsPane::Dns);
        assert_eq!(count(&message), 0);
    }

    #[test]
    fn desktop_home_keeps_both_measurement_receipts_in_the_same_feedback() {
        let app = set_up(1, 1000);
        app.set_page(ApplicationPage::Home);
        let flush = || i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let combined = "Speed test complete\nNetwork check failed";

        app.set_action_feedback("Speed test complete".into());
        app.set_home_network_check_feedback("Network check failed".into());
        flush();
        labeled(&app, combined);

        app.set_action_feedback("".into());
        flush();
        labeled(&app, "Network check failed");
        app.set_action_feedback("Speed test complete".into());
        flush();
        labeled(&app, combined);

        app.set_home_network_check_feedback("".into());
        flush();
        labeled(&app, "Speed test complete");

        app.set_home_network_check_feedback("Network check failed".into());
        app.set_page(ApplicationPage::Nodes);
        flush();
        assert!(app.get_home_network_check_feedback().is_empty());
    }

    #[test]
    fn desktop_home_takeover_uses_the_published_selection_and_network_confirmation() {
        let app = set_up(2, 900);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_home_tun_settings_label("TUN Settings".into());
        let mut data = NetworkSettingsModel {
            takeover: NetworkSettingRow {
                field: NetworkSettingField::Takeover,
                title: "Takeover method".into(),
                choices: slint::ModelRc::new(slint::VecModel::from(vec![
                    "TUN Mode".into(),
                    "System Proxy".into(),
                    "Local Only".into(),
                ])),
                enabled: true,
                selection: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        app.set_network_settings_data(data.clone());
        let requests = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = requests.clone();
        app.on_network_setting_requested(move |field, entry, value, submit, discard| {
            assert!(entry.is_empty() && submit && !discard);
            captured.borrow_mut().push((field, value.to_string()));
        });

        labeled(&app, "TUN Settings").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        assert_eq!(app.get_selected_setting(), SettingsPane::Tun);
        assert!(requests.borrow().is_empty(), "the shortcut only navigates");
        assert!(app.invoke_navigate_main(ApplicationPage::Home));

        labeled(&app, "TUN Mode").invoke_accessible_default_action();
        assert!(
            requests.borrow().is_empty(),
            "the selected mode does not submit"
        );
        labeled(&app, "System Proxy").invoke_accessible_default_action();
        labeled(&app, "Local Only").invoke_accessible_default_action();
        assert_eq!(app.get_network_settings_data().takeover.selection, 0);

        data.takeover.selection = 2;
        app.set_network_settings_data(data.clone());
        labeled(&app, "TUN Mode").invoke_accessible_default_action();
        data.busy = true;
        data.confirmation_title = "Change takeover method?".into();
        data.confirmation_action = "Apply change".into();
        data.cancel = "Cancel change".into();
        app.set_network_settings_data(data);
        labeled(&app, "Apply change").invoke_accessible_default_action();
        assert_eq!(
            *requests.borrow(),
            [
                (NetworkSettingField::Takeover, "1".into()),
                (NetworkSettingField::Takeover, "2".into()),
                (NetworkSettingField::Takeover, "0".into()),
                (NetworkSettingField::Confirm, String::new()),
            ]
        );

        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Takeover method")
            .find_first()
            .is_none());
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("TUN Settings")
            .find_first()
            .is_none());
    }

    #[test]
    fn home_mode_and_rules_back_to_smart_submit_through_the_same_control() {
        use slint::Model;
        let app = set_up(2, 900);
        app.set_settings_enabled(true);
        app.set_desktop_settings_enabled(true);
        app.set_home_network_settings_label("Network Settings".into());
        app.set_traffic_mode_writes_enabled(true);
        let mut mode = TrafficModeModel {
            available: true,
            mode: "smart".into(),
            title: "Routing strategy".into(),
            labels: slint::ModelRc::new(slint::VecModel::from(vec![
                "Smart".into(),
                "Global".into(),
                "Direct".into(),
            ])),
            rule_notice: "Only active in Smart mode".into(),
            smart_label: "Back to Smart".into(),
            saved_revision: "18".into(),
            saved_version: "saved".into(),
            staged_revision: "7".into(),
            ..Default::default()
        };
        app.set_traffic_mode(mode.clone());
        let requests = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = requests.clone();
        app.on_save_routing_entity(move |request| captured.borrow_mut().push(request));
        labeled(&app, "Network Settings").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Settings);
        assert_eq!(app.get_selected_setting(), SettingsPane::Network);
        assert!(requests.borrow().is_empty(), "the shortcut only navigates");
        assert!(app.invoke_navigate_main(ApplicationPage::Home));

        labeled(&app, "Global").invoke_accessible_default_action();
        assert_eq!(
            app.get_traffic_mode().mode.as_str(),
            "smart",
            "wait for the same owner"
        );

        mode.mode = "global".into();
        mode.staged_revision = "8".into();
        app.set_traffic_mode(mode);
        app.set_page(ApplicationPage::Routing);
        labeled(&app, "Back to Smart").invoke_accessible_default_action();
        let requests = requests.borrow();
        assert_eq!(requests.len(), 2);
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(request.kind, RoutingEntityKind::TrafficMode);
            assert_eq!(request.id.as_str(), "proxyMode");
            assert_eq!(request.saved_revision.as_str(), "18");
            assert_eq!(
                request.fields.row_data(0).unwrap().text.as_str(),
                ["global", "smart"][index]
            );
            assert_eq!(
                request.fields.row_data(1).unwrap().text.as_str(),
                ["7", "8"][index]
            );
        }
    }

    #[test]
    fn mobile_routing_announces_precedence_with_the_first_step() {
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_region_routing(RegionRoutingModel {
            available: true,
            priority_description: "First match wins".into(),
            priority: slint::ModelRc::new(slint::VecModel::from(vec![
                "Custom rules".into(),
                "Applications".into(),
            ])),
            ..Default::default()
        });
        // Mobile accessibility exposes text leaves, not their group box.
        for label in ["First match wins · Custom rules", "Applications"] {
            assert_eq!(
                labeled(&app, label).accessible_role(),
                Some(i_slint_backend_testing::AccessibleRole::Text)
            );
        }
    }

    #[test]
    fn manual_takeover_note_is_only_shown_once_on_traffic_rules() {
        let app = set_up(2, 900);
        let note = "Only traffic through the local proxy port is matched by these rules";
        let notes = || {
            ElementQuery::from_root(&app)
                .match_accessible_label(note)
                .find_all()
                .len()
        };
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        assert_eq!(notes(), 0);

        app.set_routing_manual_note(note.into());
        for mode in ["smart", "global", "direct"] {
            app.set_traffic_mode(TrafficModeModel {
                available: true,
                mode: mode.into(),
                ..Default::default()
            });
            assert_eq!(notes(), 1);
        }

        for section in [RoutingSection::Dns, RoutingSection::Applications] {
            app.set_routing_section(section);
            assert_eq!(notes(), 0);
        }
        app.set_routing_section(RoutingSection::Traffic);
        app.set_routing_manual_note("".into());
        assert_eq!(notes(), 0);
    }

    fn open_scene_editor(app: &Dashboard) {
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Networks);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            cancel: "Cancel".into(),
            ..Default::default()
        });
        app.set_routing_entity_draft(RoutingEntityDraft {
            open: true,
            kind: RoutingEntityKind::Network,
            id: "office-profile".into(),
            saved_revision: "8".into(),
            saved_version: "base".into(),
            title: "Edit Network Scene".into(),
            fields: slint::ModelRc::new(slint::VecModel::from(vec![RoutingEntityField {
                id: "name".into(),
                label: "Scene name".into(),
                kind: RoutingFieldKind::Text,
                text: "Office".into(),
                visibility_field: -1,
                ..Default::default()
            }])),
            confirm_label: "Save".into(),
            delete_label: "Delete".into(),
            delete_confirm_label: "Confirm delete?".into(),
            delete_notice: "Two rules use this network scene.".into(),
            ..Default::default()
        });
    }

    #[test]
    fn application_process_warning_switches_in_place_and_forwards_confirmation() {
        let app = set_up(2, 1060);
        app.set_desktop_settings_enabled(true);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_traffic_mode(TrafficModeModel {
            available: true,
            mode: "smart".into(),
            ..Default::default()
        });
        app.set_application_catalog(ApplicationCatalog {
            ready: true,
            master_enabled: true,
            process_notice: "Process rules need a tunnel".into(),
            switch_to_tun: "Switch to TUN".into(),
            ..Default::default()
        });
        let mut data = NetworkSettingsModel::default();
        data.takeover.enabled = true;
        app.set_network_settings_data(data.clone());
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = sent.clone();
        app.on_network_setting_requested(move |field, _, value, submit, discard| {
            assert!(submit && !discard);
            captured.borrow_mut().push((field, value.to_string()));
        });
        assert!(app.get_application_takeover_visible());
        labeled(&app, "Switch to TUN").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Routing);
        assert_eq!(app.get_routing_section(), RoutingSection::Applications);
        assert_eq!(
            *sent.borrow(),
            [(NetworkSettingField::Takeover, "tun".to_string())]
        );
        data.confirmation_title = "Change mode?".into();
        data.confirmation_action = "Confirm switch".into();
        data.cancel = "Cancel".into();
        app.set_network_settings_data(data);
        assert_eq!(
            labeled(&app, "Switch to TUN").accessible_enabled(),
            Some(false)
        );
        labeled(&app, "Confirm switch").invoke_accessible_default_action();
        assert_eq!(
            sent.borrow().last().unwrap().0,
            NetworkSettingField::Confirm
        );
    }

    #[test]
    fn application_condition_tabs_keep_selected_types_and_remove_only_the_chosen_value() {
        use slint::{Model, ModelExt, ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.window().set_size(PhysicalSize::new(1060, 925));
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            match_any: "Any of these conditions".into(),
            remove_condition: "Remove condition".into(),
            ..Default::default()
        });
        app.set_application_catalog(ApplicationCatalog {
            match_note: "Process matching applies only in TUN mode".into(),
            ..Default::default()
        });
        app.on_routing_application_selected_conditions(|draft| {
            let mut selected = Vec::new();
            for source in draft.application_condition_fields.iter() {
                let field = draft.fields.row_data_tracked(source as usize).unwrap();
                selected.extend(field.text.lines().map(|value| RoutingSelectedCondition {
                    source,
                    label: field.label.clone(),
                    value: value.into(),
                }));
            }
            ModelRc::new(VecModel::from(selected))
        });
        app.on_routing_remove_application_condition(|input, value| {
            input
                .lines()
                .filter(|line| *line != value.as_str())
                .collect::<Vec<_>>()
                .join("\n")
                .into()
        });
        app.set_routing_entity_draft(RoutingEntityDraft {
            open: true,
            kind: RoutingEntityKind::Application,
            id: "custom-editor".into(),
            title: "Edit custom app".into(),
            fields: ModelRc::new(VecModel::from(
                [
                    ("processNames", "Process names", "browser"),
                    ("geositeTags", "Domain lists", "media\nprivate"),
                    ("geoipTags", "IP lists", "local"),
                ]
                .map(|(id, label, text)| RoutingEntityField {
                    id: id.into(),
                    label: label.into(),
                    text: text.into(),
                    kind: RoutingFieldKind::Lines,
                    visibility_field: -1,
                    ..Default::default()
                })
                .to_vec(),
            )),
            application_condition_fields: ModelRc::new(VecModel::from(vec![0, 1, 2])),
            application_condition_tabs: ModelRc::new(VecModel::from(vec![
                "Process".into(),
                "Domain".into(),
                "IP".into(),
            ])),
            ..Default::default()
        });

        let process = labeled(&app, "Process");
        let domain = labeled(&app, "Domain");
        let ip = labeled(&app, "IP");
        assert_eq!(process.absolute_position().y, domain.absolute_position().y);
        assert_eq!(domain.absolute_position().y, ip.absolute_position().y);
        assert_eq!(
            labeled(&app, "Remove condition Process names browser")
                .absolute_position()
                .y,
            labeled(&app, "Remove condition Domain lists media")
                .absolute_position()
                .y
        );
        domain.mock_single_click(PointerEventButton::Left);
        labeled(&app, "Process matching applies only in TUN mode");
        labeled(&app, "Remove condition IP lists local")
            .mock_single_click(PointerEventButton::Left);
        let fields = app.get_routing_entity_draft().fields;
        assert_eq!(fields.row_data(0).unwrap().text, "browser");
        assert_eq!(fields.row_data(1).unwrap().text, "media\nprivate");
        assert_eq!(fields.row_data(2).unwrap().text, "");
        labeled(&app, "Remove condition Domain lists private")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(fields.row_data(1).unwrap().text, "media");
        labeled(&app, "Any of these conditions");
    }

    #[test]
    fn application_packages_load_in_the_mobile_form_and_toggle_by_package_id() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 412);
        app.window().set_size(PhysicalSize::new(412, 840));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_package_picker_label("Match by App".into());
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = events.clone();
        app.on_routing_picker_requested(move |action, value| {
            observed.borrow_mut().push((action, value.to_string()));
        });
        app.set_routing_entity_draft(RoutingEntityDraft {
            open: true,
            kind: RoutingEntityKind::Application,
            title: "Edit application".into(),
            confirm_label: "Save application".into(),
            fields: ModelRc::new(VecModel::from(vec![RoutingEntityField {
                id: "packageNames".into(),
                label: "Installed".into(),
                kind: RoutingFieldKind::Lines,
                visibility_field: -1,
                ..Default::default()
            }])),
            application_condition_fields: ModelRc::new(VecModel::from(vec![0])),
            application_condition_tabs: ModelRc::new(VecModel::from(vec!["Apps".into()])),
            ..Default::default()
        });
        labeled(&app, "Save application");
        assert_eq!(
            events.borrow().as_slice(),
            &[(RoutingPickerAction::OpenPackages, "packageNames".to_owned())]
        );
        let rows = ModelRc::new(VecModel::from(vec![RoutingPickerRow {
            label: "Calendar".into(),
            id: "org.example.calendar".into(),
            available: true,
            ..Default::default()
        }]));
        app.set_routing_picker(RoutingPickerData {
            ticket: "inline".into(),
            target: "packageNames".into(),
            inline_packages: true,
            placeholder: "Search packages".into(),
            rows: rows.clone(),
            visible_rows: rows,
            ..Default::default()
        });
        labeled(&app, "Calendar").mock_single_click(PointerEventButton::Left);
        assert_eq!(
            events.borrow().last(),
            Some(&(
                RoutingPickerAction::Toggle,
                "org.example.calendar".to_owned()
            ))
        );
        labeled(&app, "Save application");
    }

    #[test]
    fn application_category_editor_preserves_filter_and_confirms_only_custom_removal() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_writes_enabled(true);
        app.set_routing_entity_editor_enabled(true);
        app.set_category_copy(CategoryCopy {
            title: "Manage".into(),
            categories: "Categories".into(),
            applications: "Move apps".into(),
            add: "New".into(),
            rename: "Rename".into(),
            remove: "Remove".into(),
            cancel: "Cancel".into(),
            close: "Dismiss".into(),
            name: "Group name".into(),
            remove_confirm: "Return apps to their original category?".into(),
            reset_order: "Reset order".into(),
            ..Default::default()
        });
        app.set_application_catalog(ApplicationCatalog {
            ready: true,
            groups: ModelRc::new(VecModel::from(vec![
                ApplicationCatalogGroup {
                    id: "tools".into(),
                    label: "Tools".into(),
                    built_in: true,
                    ..Default::default()
                },
                ApplicationCatalogGroup {
                    id: "g1".into(),
                    label: "Work".into(),
                    ..Default::default()
                },
            ])),
            ..Default::default()
        });
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let requests = sent.clone();
        app.on_category_requested(move |action, id, value| {
            requests
                .borrow_mut()
                .push((action, id.to_string(), value.to_string()));
        });
        for width in [1060, 375] {
            let mobile = width == 375;
            app.window().set_size(PhysicalSize::new(width, 740));
            app.set_viewport(ApplicationViewport {
                mobile,
                text_scale: 1.,
                ..Default::default()
            });
            if !mobile {
                labeled(&app, "展開快捷操作").mock_single_click(PointerEventButton::Left);
            }
            app.set_application_catalog_category("tools".into());
            labeled(&app, "Manage").mock_single_click(PointerEventButton::Left);
            assert!(app.get_category_manager_open());
            assert!(app.get_routing_form_open());
            assert!(ElementQuery::from_root(&app)
                .match_accessible_label("Remove · Tools")
                .find_first()
                .is_none());
            labeled(&app, "Rename · Tools").invoke_accessible_default_action();
            labeled(&app, "Group name");
            assert!(app.invoke_application_back());
            slint::platform::update_timers_and_animations();
            labeled(&app, "Remove · Work").invoke_accessible_default_action();
            labeled(&app, "Return apps to their original category?");
            assert!(sent.borrow().is_empty());
            labeled(&app, "Remove").invoke_accessible_default_action();
            assert_eq!(
                sent.take(),
                vec![(CategoryAction::Remove, "g1".into(), String::new())]
            );
            app.set_category_saved(app.get_category_saved() + 1);
            slint::platform::update_timers_and_animations();
            labeled(&app, "New").invoke_accessible_default_action();
            labeled(&app, "Group name");
            labeled(&app, "Cancel").invoke_accessible_default_action();
            if mobile {
                app.set_node_sheet_hosted(true);
                // The book's trailing status strip becomes the top fold in tabletop.
                for (width, height, top, end) in [(459, 653, 0., 76.), (560, 422, 48., 0.)] {
                    app.window().set_size(PhysicalSize::new(width, height));
                    app.set_viewport(ApplicationViewport {
                        mobile: true,
                        inset_top: top,
                        inset_end: end,
                        text_scale: 1.,
                        ..Default::default()
                    });
                    let close = labeled(&app, "Dismiss");
                    let point = close.absolute_position();
                    assert!(point.y >= top && point.x + close.size().width <= width as f32 - end);
                    assert!(close.size().width >= 44. && close.size().height >= 44.);
                }
            }
            labeled(&app, "Dismiss").invoke_accessible_default_action();
            assert!(!app.get_category_manager_open());
            assert_eq!(app.get_application_catalog_category(), "tools");
        }
    }

    #[test]
    fn application_list_requires_two_clicks_on_the_same_published_custom_row() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_writes_enabled(true);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_rule_copy(RoutingRuleCopy {
            delete: "Delete".into(),
            confirm_delete: "Confirm delete".into(),
            ..Default::default()
        });
        app.set_application_catalog(ApplicationCatalog {
            ready: true,
            cards_label: "Cards".into(),
            list_label: "List".into(),
            policy_label: "Policy".into(),
            ..Default::default()
        });
        app.set_application_catalog_groups(ModelRc::new(VecModel::from(vec![
            ApplicationCatalogGroup {
                label: "Tools".into(),
                rows: ModelRc::new(VecModel::from(vec![
                    ApplicationCatalogRow {
                        row: PageRow {
                            id: "mine".into(),
                            title: "My app".into(),
                            action: "Edit".into(),
                            ..Default::default()
                        },
                        badge: RoutingAppBadge {
                            id: "mine".into(),
                            removable: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ApplicationCatalogRow {
                        row: PageRow {
                            id: "builtin".into(),
                            title: "Built-in app".into(),
                            value: "Follow global".into(),
                            action: "Edit".into(),
                            ..Default::default()
                        },
                        badge: RoutingAppBadge {
                            id: "builtin".into(),
                            policy_editable: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ])),
                ..Default::default()
            },
        ])));
        app.set_routing_pages(RoutingPages {
            saved_revision: "8".into(),
            saved_version: "base".into(),
            staged_revision: "3".into(),
            ..Default::default()
        });
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        app.on_delete_routing_entity(move |draft| {
            assert_eq!(draft.kind, RoutingEntityKind::Application);
            assert_eq!(draft.id, "mine");
            assert_eq!(draft.saved_revision, "8");
            assert_eq!(draft.saved_version, "base");
            assert_eq!(draft.row_stage_revision, "4");
            observed.set(observed.get() + 1);
        });
        labeled(&app, "展開快捷操作").mock_single_click(PointerEventButton::Left);
        labeled(&app, "List").mock_single_click(PointerEventButton::Left);
        assert_eq!(labeled(&app, "List").accessible_checked(), Some(true));
        let text: slint::SharedString = Key::Escape.into();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        assert_eq!(
            labeled(&app, "展開快捷操作").accessible_expanded(),
            Some(false)
        );
        labeled(&app, "Policy Built-in app · Follow global");
        labeled(&app, "Delete My app").mock_single_click(PointerEventButton::Left);
        assert_eq!(count.get(), 0);
        for key in [Key::Return, Key::Space] {
            app.window()
                .dispatch_event(WindowEvent::KeyPressRepeated { text: key.into() });
        }
        assert_eq!(count.get(), 0, "key repeat must not confirm a deletion");
        labeled(&app, "Confirm delete My app");
        let policy = labeled(&app, "Policy Built-in app · Follow global");
        policy.mock_single_click(PointerEventButton::Left);
        assert_eq!(policy.accessible_expanded(), Some(true));
        page_press(&app, &labeled(&app, "Delete My app"));
        assert_eq!(count.get(), 0, "opening policy cancels the prior removal");
        labeled(&app, "Confirm delete My app");
        let mut pages = app.get_routing_pages();
        pages.staged_revision = "4".into();
        app.set_routing_pages(pages);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Confirm delete My app")
            .find_first()
            .is_none());
        labeled(&app, "Delete My app").mock_single_click(PointerEventButton::Left);
        assert_eq!(count.get(), 0);
        labeled(&app, "Confirm delete My app").mock_single_click(PointerEventButton::Left);
        assert_eq!(count.get(), 1);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Delete Built-in app")
            .find_first()
            .is_none());
        app.window().set_size(PhysicalSize::new(360, 775));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            mobile_column_cap: 2,
            text_scale: 1.,
            ..Default::default()
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("List")
            .find_first()
            .is_none());
        labeled(&app, "Edit My app");
    }

    fn choice_trigger(app: &Dashboard, label: &str) -> ElementHandle {
        ElementQuery::from_root(app)
            .match_accessible_label(label)
            .match_predicate(|element| element.accessible_expanded().is_some())
            .find_first()
            .unwrap_or_else(|| panic!("missing picker {label}"))
    }

    #[test]
    fn mobile_device_choices_keep_disabled_peers_and_send_only_the_chosen_id() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use slint::ModelRc;
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Nodes);
        app.set_taildrop_open(true);
        app.set_taildrop_model(TaildropModel {
            ready: true,
            peer_label: "Recipient".into(),
            peer_value: "Choose a device".into(),
            peers: ModelRc::from(["a", "b"].map(|id| TaildropRow {
                name: "Laptop".into(),
                detail: if id == "b" { "Online" } else { "Offline" }.into(),
                id: id.into(),
                enabled: id == "b",
                ..Default::default()
            })),
            ..Default::default()
        });
        let sent = Rc::new(Cell::new(None));
        let event = sent.clone();
        app.on_taildrop_requested(move |action, id, _| {
            assert_eq!(action, TaildropAction::SelectPeer);
            event.set(Some(id));
        });
        mock_elapsed_time(0);
        let trigger = choice_trigger(&app, "Recipient");
        trigger.invoke_accessible_default_action();
        let rows = ElementQuery::from_root(&app)
            .match_accessible_label("Laptop")
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
            .find_all();
        assert_eq!(rows.len(), 2);
        for enabled in [false, true] {
            let row = rows
                .iter()
                .find(|row| row.accessible_enabled() == Some(enabled))
                .unwrap();
            assert_eq!(
                row.accessible_value().as_deref(),
                Some(if enabled { "Online" } else { "Offline" })
            );
            row.invoke_accessible_default_action();
            assert_eq!(trigger.accessible_expanded(), Some(!enabled));
            assert_eq!(sent.take().as_deref(), enabled.then_some("b"));
        }

        app.set_taildrop_open(false);
        app.set_mesh_editor_open(true);
        app.set_mesh_model(MeshModel {
            form_open: true,
            fields: ModelRc::from([MeshField {
                key: "exitNode".into(),
                ..Default::default()
            }]),
            ts_exits: TsExitModel {
                title: "Exit node".into(),
                none: "No exit".into(),
                manual: "Custom".into(),
                current: "No exit".into(),
                no_exit: true,
                rows: ModelRc::from([TsExitChoice {
                    label: "Gateway".into(),
                    detail: "Available".into(),
                    value: "gateway-id".into(),
                    enabled: true,
                    ..Default::default()
                }]),
                ..Default::default()
            },
            ..Default::default()
        });
        let event = sent.clone();
        app.on_mesh_action(move |action, id, _| {
            assert_eq!(action, MeshAction::SelectTsExit);
            event.set(Some(id));
        });
        mock_elapsed_time(0);
        let exit = choice_trigger(&app, "Exit node");
        exit.invoke_accessible_default_action();
        let gateway = ElementQuery::from_root(&app)
            .match_accessible_label("Gateway")
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
            .find_first()
            .unwrap();
        assert_eq!(gateway.accessible_value().as_deref(), Some("Available"));
        gateway.invoke_accessible_default_action();
        assert_eq!(sent.take().as_deref(), Some("gateway-id"));
        assert_eq!(exit.accessible_expanded(), Some(false));
    }

    #[test]
    fn mobile_dns_response_code_keeps_existing_values_until_a_choice() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Dns);
        app.set_routing_rule_copy(RoutingRuleCopy {
            dns_rcode: "Response code".into(),
            ..Default::default()
        });
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Dns,
            target: 1,
            predefined_index: 1,
            rcode: "YXDOMAIN".into(),
            ..Default::default()
        });
        mock_elapsed_time(0);
        // On a short phone the response section is below the first screenful.
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(10., 260.),
            delta_x: 0.,
            delta_y: -150.,
        });
        let trigger = choice_trigger(&app, "Response code");
        assert_eq!(trigger.accessible_value().as_deref(), Some("YXDOMAIN"));
        trigger.invoke_accessible_default_action();
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert_eq!(app.get_routing_rule_draft().rcode, "YXDOMAIN");
        trigger.invoke_accessible_default_action();
        labeled(&app, "NXDOMAIN").invoke_accessible_default_action();
        assert_eq!(app.get_routing_rule_draft().rcode, "NXDOMAIN");

        let press = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        };
        for (edge, arrow, expected) in [
            (Key::Home, Key::UpArrow, "REFUSED"),
            (Key::End, Key::DownArrow, "NOERROR"),
        ] {
            let before = app.get_routing_rule_draft().rcode;
            choice_trigger(&app, "Response code").invoke_accessible_default_action();
            mock_elapsed_time(0);
            press(edge);
            press(arrow);
            assert_eq!(app.get_routing_rule_draft().rcode, before);
            press(Key::Return);
            mock_elapsed_time(0);
            assert_eq!(app.get_routing_rule_draft().rcode, expected);
            press(arrow);
            assert_eq!(app.get_routing_rule_draft().rcode, expected);
        }
    }

    #[test]
    fn dns_defaults_show_unavailable_options_and_submit_the_selected_id() {
        use slint::{Model, ModelRc, VecModel};
        let app = set_up(1, 1060);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Dns);
        app.set_routing_dns_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        let server = |id: &str, detail: &str, disabled| PolicyChoice {
            id: id.into(),
            label: "Resolver".into(),
            detail: detail.into(),
            disabled,
            ..Default::default()
        };
        let current = server("server:before", "Unavailable", true);
        app.set_routing_dns_defaults(ModelRc::new(VecModel::from(vec![DnsDefaultField {
            id: "unmatchedAction".into(),
            label: "Default resolver".into(),
            selected: current.clone(),
            selected_group: "server".into(),
            groups: ModelRc::new(VecModel::from(vec![PolicyGroup {
                id: "server".into(),
                label: "DNS servers".into(),
                choices: ModelRc::new(VecModel::from(vec![
                    current,
                    server("server:after", "DoH · Direct", false),
                ])),
            }])),
            ..Default::default()
        }])));
        let saved = Rc::new(Cell::new(0));
        let observed = saved.clone();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.id, "unmatchedAction");
            assert_eq!(draft.fields.row_data(0).unwrap().text, "server:after");
            assert_eq!(draft.fields.row_data(1).unwrap().text, "server:before");
            observed.set(observed.get() + 1);
        });
        for mobile in [false, true] {
            app.set_viewport(ApplicationViewport {
                mobile,
                text_scale: 1.,
                ..Default::default()
            });
            app.window()
                .set_size(PhysicalSize::new(if mobile { 390 } else { 1060 }, 820));
            let trigger = ElementQuery::from_root(&app)
                .match_accessible_label("Default resolver")
                .match_accessible_role(i_slint_backend_testing::AccessibleRole::Combobox)
                .find_first()
                .unwrap();
            trigger.invoke_accessible_default_action();
            assert_eq!(
                labeled(&app, "DNS servers").accessible_expanded(),
                Some(true)
            );
            let choices = ElementQuery::from_root(&app)
                .match_accessible_label("Resolver")
                .find_all();
            assert_eq!(choices.len(), 2);
            let before = saved.get();
            assert_eq!(
                choices[0].accessible_value().as_deref(),
                Some("Unavailable")
            );
            assert_eq!(choices[0].accessible_checked(), Some(true));
            choices[0].invoke_accessible_default_action();
            assert_eq!(saved.get(), before);
            assert_eq!(
                choices[1].accessible_value().as_deref(),
                Some("DoH · Direct")
            );
            if mobile {
                choices[1].invoke_accessible_default_action();
            } else {
                for key in [Key::DownArrow, Key::DownArrow, Key::Return] {
                    app.window()
                        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
                    app.window()
                        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
                }
            }
            assert_eq!(saved.get(), before + 1);
            assert_eq!(trigger.accessible_expanded(), Some(false));
        }
    }

    #[test]
    fn application_policy_menu_opens_the_selected_group_and_uses_the_choice_id() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        let group = |id: &str, label: &str, choice: &str, choice_label: &str| PolicyGroup {
            id: id.into(),
            label: label.into(),
            choices: ModelRc::new(VecModel::from(vec![PolicyChoice {
                id: choice.into(),
                label: choice_label.into(),
                ..Default::default()
            }])),
        };
        app.set_application_catalog(ApplicationCatalog {
            ready: true,
            policy_label: "Policy".into(),
            policy_groups: ModelRc::new(VecModel::from(vec![
                group("", "", "proxy", "Default proxy"),
                group("auto:manual", "Manual nodes", "node:mine", "Shared name"),
                group(
                    "auto:subscription:feed",
                    "Subscription nodes",
                    "node:feed",
                    "Shared name",
                ),
            ])),
            summary: "1 app · Node 1".into(),
            ..Default::default()
        });
        app.set_application_catalog_groups(ModelRc::new(VecModel::from(vec![
            ApplicationCatalogGroup {
                label: "Tools".into(),
                rows: ModelRc::new(VecModel::from(vec![ApplicationCatalogRow {
                    row: PageRow {
                        id: "app".into(),
                        title: "My app".into(),
                        value: "Shared name".into(),
                        ..Default::default()
                    },
                    badge: RoutingAppBadge {
                        id: "app".into(),
                        policy_editable: true,
                        policy_id: "node:feed".into(),
                        policy_group: "auto:subscription:feed".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }])),
                ..Default::default()
            },
        ])));
        app.set_routing_pages(RoutingPages {
            staged_revision: "3".into(),
            ..Default::default()
        });
        let saved = Rc::new(Cell::new(false));
        let observed = saved.clone();
        app.on_save_routing_entity(move |draft| {
            use slint::Model;
            assert_eq!(draft.id, "app");
            assert_eq!(draft.row_stage_revision, "3");
            let selection = draft.fields.row_data(0).unwrap();
            assert_eq!(selection.id, "policy");
            assert_eq!(selection.text, "node:mine");
            observed.set(true);
        });
        labeled(&app, "1 app · Node 1");
        let trigger = labeled(&app, "Policy My app · Shared name");
        // Finish the page switch before opening the policy menu with the pointer.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        trigger.mock_single_click(PointerEventButton::Left);
        assert_eq!(trigger.accessible_expanded(), Some(true));
        assert_eq!(
            labeled(&app, "Shared name").accessible_checked(),
            Some(true)
        );
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        assert!(!saved.get());
        assert_eq!(trigger.accessible_expanded(), Some(false));
        trigger.invoke_accessible_default_action();
        let manual = labeled(&app, "Manual nodes");
        assert_eq!(manual.accessible_expanded(), Some(false));
        assert_eq!(
            labeled(&app, "Subscription nodes").accessible_expanded(),
            Some(true)
        );
        assert_eq!(
            labeled(&app, "Shared name").accessible_checked(),
            Some(true)
        );
        manual.invoke_accessible_default_action();
        let choices = ElementQuery::from_root(&app)
            .match_accessible_label("Shared name")
            .find_all();
        assert_eq!(choices.len(), 2);
        assert_eq!(
            labeled(&app, "Subscription nodes").accessible_expanded(),
            Some(true)
        );
        choices
            .into_iter()
            .find(|choice| choice.accessible_checked() == Some(false))
            .unwrap()
            .invoke_accessible_default_action();
        assert!(saved.get());
        assert_eq!(trigger.accessible_expanded(), Some(false));

        // A short viewport places this last card at the lower edge. The
        // menu must open above it and leave its own trigger clickable.
        saved.set(false);
        trigger.mock_single_click(PointerEventButton::Left);
        page_press(&app, &trigger);
        assert_eq!(trigger.accessible_expanded(), Some(false));
        assert!(!saved.get());

        app.set_language(1);
        app.window().set_size(PhysicalSize::new(900, 740));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        // Flush the viewport change before opening the popup through accessibility.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let trigger = labeled(&app, "Policy My app · Shared name");
        trigger.invoke_accessible_default_action();
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let choice = labeled(&app, "Default proxy");
        // 640 dp sheet, with the same 16 dp content insets as flat choices.
        assert_eq!(choice.size().width, 608.);
        assert_eq!(choice.absolute_position().x, 146.);
        labeled(&app, "Close").invoke_accessible_default_action();
        assert_eq!(trigger.accessible_expanded(), Some(false));
        assert!(!saved.get());
    }

    #[test]
    fn dns_workspace_row_switch_requests_the_published_state_and_keeps_edit_separate() {
        use slint::{Model, ModelRc, SharedString, VecModel};

        let app = set_up(2, 900);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Dns);
        app.set_routing_dns_workspace(DnsWorkspace::Servers);
        app.set_routing_dns_editor_enabled(true);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_writes_enabled(true);
        app.set_routing_dns_labels(ModelRc::new(VecModel::from(vec![
            "Rules".into(),
            "Servers".into(),
            "Groups".into(),
        ])));
        app.set_routing_dns_edit_label("Edit".into());
        app.set_routing_pages(RoutingPages {
            saved_revision: "8".into(),
            saved_version: "config".into(),
            staged_revision: "3".into(),
            dns_server_references: ModelRc::new(VecModel::from(vec![
                DnsReferences {
                    count: 3,
                    summary: "3 references".into(),
                    details: "3 references\nGroup East\nRule 1\nRule 2".into(),
                    groups: [
                        ReferenceGroup {
                            title: "Groups".into(),
                            entries: [SharedString::from("Group East")].into(),
                        },
                        ReferenceGroup {
                            title: "DNS".into(),
                            entries: [SharedString::from("Rule 1"), "Rule 2".into()].into(),
                        },
                    ]
                    .into(),
                },
                DnsReferences {
                    summary: "Unreferenced".into(),
                    ..Default::default()
                },
            ])),
            dns_servers: PageData {
                status: PageStatus::Ready,
                rows: ModelRc::new(VecModel::from(vec![
                    PageRow {
                        id: "built-in".into(),
                        title: "Built-in".into(),
                        tag: "DoH · H2".into(),
                        checked: true,
                        ..Default::default()
                    },
                    PageRow {
                        id: "custom".into(),
                        title: "Custom".into(),
                        tag: "DoQ".into(),
                        action: "Toggle".into(),
                        checked: true,
                        ..Default::default()
                    },
                ])),
                ..Default::default()
            },
            ..Default::default()
        });
        for (title, tag) in [("Built-in", "DoH · H2"), ("Custom", "DoQ")] {
            let label = labeled(&app, title);
            let protocol = labeled(&app, tag);
            assert!(
                protocol.absolute_position().x >= label.absolute_position().x + label.size().width
            );
        }
        let writes = Rc::new(Cell::new(0));
        let seen = writes.clone();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.kind, RoutingEntityKind::DnsServer);
            assert_eq!(draft.id, "custom");
            assert_eq!(draft.saved_revision, "8");
            assert_eq!(draft.saved_version, "config");
            assert_eq!(draft.row_stage_revision, "3");
            let field = draft.fields.row_data(0).unwrap();
            assert_eq!(field.id, "expectedEnabled");
            assert!(field.checked);
            seen.set(seen.get() + 1);
        });
        let edits = Rc::new(Cell::new(0));
        let seen = edits.clone();
        app.on_open_routing_entity(move |kind, id| {
            assert_eq!(kind, RoutingEntityKind::DnsServer);
            assert_eq!(id, "custom");
            seen.set(seen.get() + 1);
        });
        let inspect = || {
            let refs = labeled(&app, "Built-in · 3 references");
            refs.mock_single_click(PointerEventButton::Left);
            assert_eq!(refs.accessible_expanded(), Some(true));
            if app.get_viewport().mobile {
                let summary = labeled(&app, "3 references");
                let first = labeled(&app, "Rule 1");
                let last = labeled(&app, "Rule 2");
                let bottom = app.window().size().height as f32;
                assert!(
                    summary.absolute_position().y > bottom / 2.,
                    "summary outside the sheet"
                );
                assert!(first.absolute_position().y > summary.absolute_position().y);
                assert!(
                    last.absolute_position().y > first.absolute_position().y + first.size().height
                );
                assert!(last.absolute_position().y + last.size().height <= bottom);
            }
            app.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::Escape.into(),
            });
            app.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::Escape.into(),
            });
            assert_eq!(refs.accessible_expanded(), Some(false));
            assert!(labeled(&app, "Unreferenced").size().width > 0.);
        };
        inspect();
        assert_eq!(edits.get(), 0);
        ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Switch)
            .match_accessible_label("Built-in")
            .find_first()
            .expect("protected DNS switch")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(writes.get(), 0);
        labeled(&app, "Toggle Custom").mock_single_click(PointerEventButton::Left);
        assert_eq!(writes.get(), 1);
        assert_eq!(edits.get(), 0);
        app.set_routing_edit_busy(true);
        labeled(&app, "Toggle Custom").mock_single_click(PointerEventButton::Left);
        assert_eq!(writes.get(), 1);
        app.set_routing_edit_busy(false);
        labeled(&app, "Edit Custom").mock_single_click(PointerEventButton::Left);
        assert_eq!(edits.get(), 1);
        assert_eq!(writes.get(), 1);

        let desktop = app.get_viewport();
        let size = app.window().size();
        app.window().set_size(PhysicalSize::new(412, 825));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        inspect();
        assert_eq!(edits.get(), 1);
        assert_eq!(writes.get(), 1);
        let first = labeled(&app, "Edit Built-in").absolute_position().y;
        let second = labeled(&app, "Edit Custom").absolute_position().y;
        assert!(second - first >= 108.);
        labeled(&app, "Edit Custom").mock_single_click(PointerEventButton::Left);
        assert_eq!(edits.get(), 2);
        assert_eq!(writes.get(), 1);
        app.set_viewport(desktop);
        app.window().set_size(size);

        app.set_routing_resource_delete_label("Delete".into());
        app.set_routing_rule_copy(RoutingRuleCopy {
            more_actions: "More".into(),
            confirm_delete: "Confirm delete?".into(),
            cancel: "Cancel".into(),
            ..Default::default()
        });
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("More Built-in")
            .find_first()
            .is_none());
        let weak = app.as_weak();
        app.on_open_routing_entity(move |kind, id| {
            assert_eq!(kind, RoutingEntityKind::DnsServer);
            assert_eq!(id, "custom");
            weak.upgrade()
                .unwrap()
                .set_routing_entity_draft(RoutingEntityDraft {
                    open: true,
                    kind,
                    id,
                    saved_revision: "8".into(),
                    saved_version: "config".into(),
                    delete_notice: "Referenced by group".into(),
                    ..Default::default()
                });
        });
        app.on_delete_routing_entity(|_| panic!("a referenced DNS server cannot be removed"));
        labeled(&app, "More Custom").invoke_accessible_default_action();
        labeled(&app, "Delete").invoke_accessible_default_action();
        assert!(labeled(&app, "Referenced by group").size().height > 0.);
        let confirm = labeled(&app, "Confirm delete?");
        assert_eq!(confirm.accessible_enabled(), Some(false));
        confirm.invoke_accessible_default_action();
    }

    #[test]
    fn portrait_routing_form_covers_the_dock_but_keeps_save_above_the_gesture_area() {
        let app = set_up(2, 412);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            inset_top: 32.,
            inset_bottom: 84.,
            ..Default::default()
        });
        app.set_mobile_navigation(mobile_bottom_navigation(431.));
        app.set_system_bottom_inset(24.);
        open_scene_editor(&app);
        app.set_routing_section(RoutingSection::Dns);
        app.set_routing_dns_editor_enabled(true);
        use slint::{Model, ModelExt, ModelRc, VecModel};
        let fields = ModelRc::new(VecModel::from(vec![
            RoutingEntityField {
                id: "host".into(),
                label: "Server address".into(),
                text: "1.1.1.1".into(),
                visibility_field: -1,
                ..Default::default()
            },
            RoutingEntityField {
                id: "bootstrap".into(),
                label: "Bootstrap resolver".into(),
                visibility_field: -1,
                ..Default::default()
            },
        ]));
        app.on_routing_dns_needs_bootstrap(|draft| {
            draft.fields.row_data_tracked(0).unwrap().text == "resolver.example"
        });
        app.set_routing_entity_draft(RoutingEntityDraft {
            kind: RoutingEntityKind::DnsServer,
            title: "Add DNS Server".into(),
            confirm_label: "Save DNS".into(),
            fields: fields.clone(),
            ..app.get_routing_entity_draft()
        });
        let bootstrap_visible = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Bootstrap resolver")
                .find_first()
                .is_some_and(|field| field.size().height > 0.)
        };
        assert!(!bootstrap_visible());
        let mut host = fields.row_data(0).unwrap();
        host.text = "resolver.example".into();
        fields.set_row_data(0, host.clone());
        assert!(bootstrap_visible());
        host.text = "2001:db8::1".into();
        fields.set_row_data(0, host);
        assert!(!bootstrap_visible());

        let form = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Groupbox)
            .match_accessible_label("Add DNS Server")
            .find_first()
            .unwrap();
        let save = labeled(&app, "Save DNS");
        assert!(!app.get_mobile_tab_allowed());
        assert_eq!(form.size().width, 412.);
        assert!((form.absolute_position().y + form.size().height - 515.).abs() < 1.);
        assert!(save.absolute_position().y + save.size().height <= 515. - 24.);
        assert!(save.absolute_position().y + save.size().height > 431.);

        // The natural content height excludes the inset UIKit adds, and must
        // not shrink a second time when the keyboard reduces the Metal slot.
        // Deliver Slint's queued content-height change after the last field update.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let measured = app.get_node_sheet_height();
        assert!(
            measured > 0. && measured < 515.,
            "short DNS form: {measured}"
        );
        app.set_node_sheet_hosted(true);
        // The host reports the slot's own viewport, without the old page dock.
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        assert!(app.get_node_sheet_active());
        assert_eq!(form.absolute_position().y, 0.);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(app.get_node_sheet_height(), measured);
        assert_eq!(form.size().height, 515.);
        assert!(save.absolute_position().y + save.size().height > 515. - 24.);
        app.window().set_size(PhysicalSize::new(412, 312));
        assert_eq!(form.size().height, 312.);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(app.get_node_sheet_height(), measured);
        let items = (0..9)
            .map(|i| RoutingPickerRow {
                id: format!("item-{i}").into(),
                label: format!("Example {i}").into(),
                available: true,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        app.set_routing_picker(RoutingPickerData {
            ticket: "choose".into(),
            title: "Select entry".into(),
            placeholder: "Find".into(),
            close_label: "Back to form".into(),
            commit_label: "Apply choices".into(),
            visible_rows: ModelRc::new(VecModel::from(items)),
            ..Default::default()
        });
        let close = labeled(&app, "Back to form");
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(app.get_node_sheet_height() >= measured);
        assert!(close.absolute_position().y + close.size().height <= 312.);
        app.set_viewport(ApplicationViewport {
            inset_top: 48.,
            ..app.get_viewport()
        });
        assert!(close.absolute_position().y >= 48.);
        app.set_routing_picker(Default::default());
        assert!(form.absolute_position().y >= 48.);
        assert_eq!(form.size().height, 312. - 48.);
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(app.get_node_sheet_height(), measured);
        app.set_routing_entity_draft(Default::default());
        assert!(!app.get_node_sheet_active());
        assert_eq!(app.get_node_sheet_height(), 0.);
        assert!(app.get_mobile_tab_allowed());
    }

    #[test]
    fn routing_save_receives_the_typed_draft_and_a_failed_save_keeps_it_until_cancel() {
        use slint::Model;
        let app = set_up(1, 1060);
        open_scene_editor(&app);
        ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::TextInput)
            .match_accessible_label("Scene name")
            .find_first()
            .expect("network scene name field")
            .mock_single_click(PointerEventButton::Left);
        append_to_focused_line(&app, "!");
        let typed = app
            .get_routing_entity_draft()
            .fields
            .row_data(0)
            .unwrap()
            .text;
        assert_eq!(typed, "Office!");

        let received = Rc::new(Cell::new(0));
        let seen = received.clone();
        let view = app.as_weak();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.kind, RoutingEntityKind::Network);
            assert_eq!(draft.id, "office-profile");
            assert_eq!(draft.saved_revision, "8");
            assert_eq!(draft.saved_version, "base");
            assert_eq!(draft.fields.row_data(0).unwrap().text, "Office!");
            seen.set(seen.get() + 1);
            view.unwrap().set_routing_edit_busy(true);
        });

        labeled(&app, "Save").mock_single_click(PointerEventButton::Left);
        assert_eq!(received.get(), 1);
        labeled(&app, "Save").invoke_accessible_default_action();
        assert_eq!(received.get(), 1, "a pending save cannot issue a duplicate");
        app.set_action_feedback("The network scene changed.".into());
        app.set_routing_edit_busy(false);
        assert!(labeled(&app, "The network scene changed.").size().height > 0.0);
        assert!(app.get_routing_entity_draft().open);
        assert_eq!(
            app.get_routing_entity_draft()
                .fields
                .row_data(0)
                .unwrap()
                .text,
            typed
        );

        labeled(&app, "Cancel").mock_single_click(PointerEventButton::Left);
        assert!(!app.get_routing_entity_draft().open);
        assert!(app.get_action_feedback().is_empty());
        assert_eq!(received.get(), 1);
    }

    fn scene_fields(app: &Dashboard, name: &str) {
        use slint::{Model, ModelRc, VecModel};

        let mut draft = app.get_routing_entity_draft();
        draft.fields = ModelRc::new(VecModel::from(vec![
            draft.fields.row_data(0).unwrap(),
            RoutingEntityField {
                id: "enabled".into(),
                label: "Enabled".into(),
                kind: RoutingFieldKind::Toggle,
                checked: true,
                visibility_field: -1,
                ..Default::default()
            },
            RoutingEntityField {
                id: "ssids".into(),
                label: "Wi-Fi names".into(),
                kind: RoutingFieldKind::WifiNames,
                wifi_names: VecModel::from_slice(&[name.into()]),
                visibility_field: -1,
                ..Default::default()
            },
        ]));
        app.set_routing_entity_draft(draft);
    }

    fn wifi_editor(width: u32, height: u32) -> Dashboard {
        use slint::VecModel;

        let app = set_up(1, width);
        app.window().set_size(PhysicalSize::new(width, height));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        open_scene_editor(&app);
        scene_fields(&app, "office");
        app.on_routing_wifi_options(|wifi, _| RoutingWifiOptions {
            connected: VecModel::from_slice(&[RoutingMemberChoice {
                id: " Lab ".into(),
                label: "“ Lab ”".into(),
                checked: false,
            }]),
            saved: RoutingChoices {
                ids: VecModel::from_slice(&["".into(), " Guest ".into()]),
                labels: VecModel::from_slice(&[wifi.saved_label, "“ Guest ”".into()]),
            },
        });
        app.set_routing_wifi(RoutingWifiModel {
            connected_label: "Connected Wi-Fi".into(),
            saved_label: "Saved Wi-Fi".into(),
            refresh_label: "Refresh Wi-Fi list".into(),
            permission_label: "Grant permission".into(),
            settings_label: "Open Settings".into(),
            ..Default::default()
        });
        app
    }

    #[test]
    fn scene_permission_reply_does_not_move_editable_fields() {
        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 850));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        open_scene_editor(&app);
        scene_fields(&app, "office");
        let positions = || {
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
            ["Scene name", "Enabled", "Wi-Fi names", "Save"]
                .map(|label| labeled(&app, label).absolute_position())
        };
        app.set_routing_wifi(RoutingWifiModel {
            messages: slint::ModelRc::from(["Reading Wi-Fi".into()]),
            busy: true,
            ..Default::default()
        });
        let before = positions();
        app.set_routing_wifi(RoutingWifiModel {
            messages: slint::ModelRc::from([
                "Precise location permission is required to read this network.".into(),
                "You can enter a Wi-Fi name manually.".into(),
            ]),
            refresh_label: "Refresh".into(),
            permission_label: "Grant permission".into(),
            ..Default::default()
        });
        assert_eq!(positions(), before);
        assert!(labeled(&app, "Grant permission").absolute_position().y > before[2].y);
    }

    #[test]
    fn network_scene_offers_current_wifi_directly_and_keeps_saved_names_literal() {
        use i_slint_backend_testing::AccessibleRole;

        let app = wifi_editor(320, 810);
        let picked = Rc::new(Cell::new(slint::SharedString::default()));
        let seen = picked.clone();
        app.on_routing_wifi_selected(move |name| seen.set(name));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let current = labeled(&app, "“ Lab ”");
        assert_eq!(current.accessible_role(), Some(AccessibleRole::Button));
        current.mock_single_click(PointerEventButton::Left);
        assert_eq!(picked.take(), " Lab ");
        let saved = labeled(&app, "Saved Wi-Fi");
        assert_eq!(saved.accessible_role(), Some(AccessibleRole::Combobox));
        saved.invoke_accessible_expand_action();
        assert_eq!(saved.accessible_expanded(), Some(true));
        for key in [Key::DownArrow, Key::Return] {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        }
        assert_eq!(picked.take(), " Guest ");
    }

    #[test]
    fn short_network_scene_editor_scrolls_with_save_pinned() {
        use i_slint_backend_testing::AccessibleRole;
        use slint::Model;

        let app = wifi_editor(390, 260);
        let received = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = received.clone();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.kind, RoutingEntityKind::Network);
            assert_eq!(
                draft
                    .fields
                    .row_data(2)
                    .unwrap()
                    .wifi_names
                    .row_data(0)
                    .unwrap(),
                "office"
            );
            captured.borrow_mut().push(draft.id.to_string());
        });
        let save = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Button)
                .match_accessible_label("Save")
                .find_first()
                .expect("save should be visible above the bottom safe area")
        };
        let save_at = save().absolute_position();
        assert!(save_at.y + save().size().height <= 260.);
        let name_field = ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::TextInput)
            .match_accessible_label("Scene name")
            .find_first()
            .expect("network scene name field");
        let position = name_field.absolute_position();
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(position.x - 4.0, position.y + 8.0),
            delta_x: 0.0,
            delta_y: -620.0,
        });
        assert!(name_field.absolute_position().y < position.y);
        assert_eq!(save().absolute_position(), save_at);
        save().mock_single_click(PointerEventButton::Left);
        assert_eq!(*received.borrow(), ["office-profile"]);
    }

    #[test]
    fn scene_overlap_warning_tracks_the_live_ssid_and_enabled_switch() {
        use i_slint_backend_testing::AccessibleRole;
        use slint::{Model, ModelExt};

        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.on_routing_scene_overlap(|_, enabled, names| {
            if enabled && names.row_data_tracked(0).is_some_and(|name| name == "Lab") {
                "Lab is shared".into()
            } else {
                "".into()
            }
        });
        open_scene_editor(&app);
        scene_fields(&app, "");
        let warning = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Lab is shared")
                .find_first()
                .is_some()
        };
        let edit = |value| {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::TextInput)
                .match_accessible_label("Wi-Fi names")
                .find_first()
                .unwrap()
                .set_accessible_value(value)
        };

        assert!(!warning());
        edit("Lab");
        assert!(warning());
        edit("lab");
        assert!(!warning());
        edit("Lab");
        let save_at = labeled(&app, "Save").absolute_position();
        let enabled = ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::Switch)
            .match_accessible_label("Enabled")
            .find_first()
            .expect("enabled switch");
        assert_eq!(enabled.accessible_checked(), Some(true));
        let hit_y = enabled.absolute_position().y + enabled.size().height / 2.0;
        assert!(hit_y > 0.0 && hit_y < save_at.y);
        enabled.mock_single_click(PointerEventButton::Left);
        let draft = app.get_routing_entity_draft();
        assert!(!draft.fields.row_data(1).unwrap().checked);
        assert_eq!(enabled.accessible_checked(), Some(false));
        assert!(!warning());
    }

    #[test]
    fn mobile_empty_lists_match_ended_connections_after_rotation() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 411);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_connection_activity_enabled(true);
        app.set_connection_activity_scope(ConnectionActivityScope::Ended);
        app.set_activity_paging(ActivityPaging {
            empty_hint: "Closed connections appear here".into(),
            ..Default::default()
        });
        app.set_connections(PageData {
            status: PageStatus::Ready,
            empty: "No ended connections".into(),
            ..Default::default()
        });
        app.set_node_status(PageStatus::Ready);
        app.set_node_empty("No nodes".into());
        let mut pages = app.get_routing_pages();
        pages.networks.status = PageStatus::Ready;
        pages.networks.empty = "No scenes".into();
        pages.dns_servers.status = PageStatus::Ready;
        pages.dns_servers.empty = "No DNS servers".into();
        pages.resources.status = PageStatus::Ready;
        pages.resources.empty = "No external resources".into();
        app.set_routing_pages(pages);
        app.set_application_catalog(ApplicationCatalog {
            ready: true,
            empty_label: "No matching applications".into(),
            ..Default::default()
        });
        let card = |label: &str| {
            mock_elapsed_time(0);
            labeled(&app, label);
            let cards = ElementQuery::from_root(&app)
                .match_type_name("MobileEmptyCard")
                .find_all();
            assert_eq!(cards.len(), 1, "{label}");
            cards[0].size()
        };
        for (width, height, expected) in [(411, 923, 250.), (923, 411, 164.)] {
            app.window().set_size(PhysicalSize::new(width, height));
            // Pixel rotates to a side rail. A wide window with a bottom dock
            // deliberately caps the node directory at its reading width.
            let mut nav = mobile_bottom_navigation(height as f32 - 84.);
            if width > height {
                nav.normal.dock = ui_box(864., 120., 52., 250.);
                nav.compact = nav.normal.clone();
            }
            app.set_mobile_navigation(nav);
            app.set_page(ApplicationPage::Connections);
            let ended = card("No ended connections");
            assert!((ended.height - expected).abs() <= 1., "{ended:?}");
            app.set_page(ApplicationPage::Nodes);
            assert_eq!(card("No nodes"), ended);
            app.set_page(ApplicationPage::Routing);
            app.set_routing_section(RoutingSection::Networks);
            assert_eq!(card("No scenes"), ended);
            app.set_routing_section(RoutingSection::Dns);
            app.set_routing_dns_workspace(DnsWorkspace::Servers);
            assert_eq!(card("No DNS servers"), ended);
            app.set_routing_section(RoutingSection::Applications);
            assert_eq!(card("No matching applications"), ended);
            app.set_routing_section(RoutingSection::Resources);
            assert_eq!(card("No external resources"), ended);
        }
    }

    #[test]
    fn scene_list_permission_is_explicit_and_hides_under_the_editor() {
        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_routing_wifi_visible(true);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Networks);
        let mut pages = app.get_routing_pages();
        pages.saved_revision = "8".into();
        app.set_routing_pages(pages);
        let mut permission = RoutingSceneWifiPermission {
            saved_revision: "7".into(),
            message: "Location permission is required".into(),
            permission_label: "Grant location access".into(),
            ..Default::default()
        };
        app.set_routing_scene_wifi_permission(permission.clone());
        assert!(!app.get_routing_scene_wifi_notice_visible());

        let actions = Rc::new(std::cell::RefCell::new(Vec::new()));
        let received = actions.clone();
        app.on_routing_scene_wifi_requested(move |action| received.borrow_mut().push(action));
        permission.saved_revision = "8".into();
        app.set_routing_scene_wifi_permission(permission);
        assert!(app.get_routing_scene_wifi_notice_visible());
        assert!(actions.borrow().is_empty());
        labeled(&app, "Grant location access").invoke_accessible_default_action();
        assert_eq!(&*actions.borrow(), &[RoutingWifiAction::Permission]);

        open_scene_editor(&app);
        assert!(!app.get_routing_scene_wifi_notice_visible());
    }

    #[test]
    fn rtl_mobile_entity_close_confirms_the_current_form_and_can_keep_its_draft() {
        use i_slint_backend_testing::AccessibleRole;
        use slint::{Model, ModelRc, VecModel};

        let app = set_up(4, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        open_scene_editor(&app);
        app.set_routing_rule_copy(RoutingRuleCopy {
            cancel: "Cancel".into(),
            discard_title: "Discard changes?".into(),
            discard_message: "Unsaved changes will be lost.".into(),
            discard: "Discard".into(),
            ..app.get_routing_rule_copy()
        });
        app.on_save_routing_entity(|_| panic!("closing an unsubmitted form cannot save"));
        app.on_delete_routing_entity(|_| {
            panic!("discarding a draft cannot delete the saved entity")
        });
        let confirmation_count = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Groupbox)
                .match_accessible_label("Discard changes?")
                .find_all()
                .len()
        };
        app.on_routing_entity_dirty(|draft| {
            draft
                .fields
                .row_data(0)
                .is_some_and(|field| !field.text.trim().is_empty())
        });
        for (kind, section, mobile) in [
            (RoutingEntityKind::Network, RoutingSection::Networks, true),
            (RoutingEntityKind::DnsServer, RoutingSection::Dns, true),
            (RoutingEntityKind::DnsGroup, RoutingSection::Dns, true),
            (
                RoutingEntityKind::Application,
                RoutingSection::Applications,
                true,
            ),
            (
                RoutingEntityKind::Resource,
                RoutingSection::Resources,
                false,
            ),
        ] {
            app.set_viewport(ApplicationViewport {
                mobile,
                ..Default::default()
            });
            app.set_routing_section(section);
            app.set_routing_entity_draft(RoutingEntityDraft {
                open: true,
                kind,
                title: "Edit entity".into(),
                fields: ModelRc::new(VecModel::from(vec![RoutingEntityField {
                    id: "name".into(),
                    label: "Entity name".into(),
                    kind: RoutingFieldKind::Text,
                    visibility_field: -1,
                    ..Default::default()
                }])),
                ..Default::default()
            });
            assert_eq!(app.get_routing_entity_edge_back_allowed(), mobile);
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::TextInput)
                .match_accessible_label("Entity name")
                .find_first()
                .unwrap()
                .set_accessible_value("Kept draft");
            let draft_name = || {
                app.get_routing_entity_draft()
                    .fields
                    .row_data(0)
                    .unwrap()
                    .text
            };
            assert_eq!(draft_name(), "Kept draft");
            app.set_routing_edit_busy(true);
            assert!(app.invoke_application_back());
            assert_eq!(confirmation_count(), 0);
            assert_eq!(draft_name(), "Kept draft");
            app.set_routing_edit_busy(false);
            assert!(app.invoke_request_routing_entity_close());
            assert_eq!(confirmation_count(), 1);
            assert!(!app.get_routing_entity_edge_back_allowed());

            labeled(&app, "Cancel").invoke_accessible_default_action();
            assert_eq!(confirmation_count(), 0);
            assert_eq!(draft_name(), "Kept draft");
            assert_eq!(app.get_routing_entity_edge_back_allowed(), mobile);

            labeled(&app, "Cancel").invoke_accessible_default_action();
            assert_eq!(confirmation_count(), 1);
            labeled(&app, "Discard").invoke_accessible_default_action();
            assert!(!app.get_routing_entity_draft().open);
            assert!(!app.get_routing_entity_edge_back_allowed());
            assert!(!app.invoke_request_routing_entity_close());
            assert_eq!(app.get_page(), ApplicationPage::Routing);
            assert_eq!(app.get_routing_section(), section);
        }
    }

    #[test]
    fn folded_network_scene_keeps_one_editor_and_blocks_the_background() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};
        use i_slint_core::{
            accessibility::AccessibleStringProperty, item_tree::ParentItemTraversalMode,
            window::WindowInner,
        };
        use slint::{Model, ModelRc, VecModel};

        let app = set_up(1, 860);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        open_scene_editor(&app);
        app.set_routing_pages(RoutingPages {
            networks: PageData {
                status: PageStatus::Ready,
                rows: ModelRc::new(VecModel::from(vec![PageRow {
                    id: "office-profile".into(),
                    title: "Published Office".into(),
                    ..Default::default()
                }])),
                ..Default::default()
            },
            ..Default::default()
        });
        let scene_inputs = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::TextInput)
                .match_accessible_label("Scene name")
                .find_all()
        };
        let scene_input = || {
            let mut inputs = scene_inputs();
            assert_eq!(inputs.len(), 1);
            inputs.pop().unwrap()
        };
        let inline_x = scene_input().absolute_position().x;
        app.set_network_card_pane(ChromeBox {
            x: 440.,
            y: 0.,
            w: 420.,
            h: 515.,
        });
        mock_elapsed_time(0);
        assert!(app.get_network_scene_card_open());
        let card_at = scene_input().absolute_position();
        assert!(card_at.x >= 440.);
        assert!(scene_input().size().width + card_at.x <= 860.);
        labeled(&app, "Published Office");
        labeled(&app, "Routing").mock_single_click(PointerEventButton::Left);
        assert_eq!(app.get_routing_section(), RoutingSection::Networks);

        let save = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Button)
                .match_accessible_label("Save")
                .find_first()
        };
        assert!(save().is_some());
        app.set_external_network_card_actions(true);
        assert!(save().is_none());
        for key in std::iter::repeat_n(Key::Tab, 5).chain(std::iter::repeat_n(Key::Backtab, 5)) {
            let text: slint::SharedString = key.into();
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            let mut focus = WindowInner::from_pub(app.window())
                .focus_item
                .borrow()
                .upgrade();
            while focus.as_ref().is_some_and(|item| {
                item.accessible_string_property(AccessibleStringProperty::Id)
                    .as_deref()
                    != Some("polaris.routing-entity")
            }) {
                focus =
                    focus.and_then(|item| item.parent_item(ParentItemTraversalMode::StopAtPopups));
            }
            assert!(
                focus.is_some(),
                "keyboard focus left the active network scene"
            );
        }

        scene_input().set_accessible_value("Office fold edit");
        let draft = app
            .get_routing_entity_draft()
            .fields
            .row_data(0)
            .unwrap()
            .text;
        assert_eq!(draft, "Office fold edit");
        // A floating keyboard can cover the whole pane while the rest of
        // the routing workspace and the same draft remain available.
        app.set_mobile_keyboard_occlusion(app.get_network_card_pane());
        mock_elapsed_time(0);
        assert!(!app.get_network_scene_card_open());
        let free_pane_end = app.get_network_card_pane().x;
        for field in [
            scene_input(),
            save().expect("save remains available beside the keyboard"),
        ] {
            assert!(field.absolute_position().x >= 0.);
            assert!(field.absolute_position().x + field.size().width <= free_pane_end);
        }
        app.set_mobile_keyboard_occlusion(ChromeBox::default());
        mock_elapsed_time(0);
        assert!(app.get_network_scene_card_open());
        assert!(save().is_none());
        assert_eq!(scene_input().absolute_position().x, card_at.x);
        app.set_network_card_pane(ChromeBox::default());
        mock_elapsed_time(0);
        assert!(!app.get_network_scene_card_open());
        assert_eq!(scene_input().absolute_position().x, inline_x);
        assert_eq!(
            app.get_routing_entity_draft()
                .fields
                .row_data(0)
                .unwrap()
                .text,
            draft
        );
        assert!(save().is_some());
    }

    #[test]
    fn routing_delete_displays_references_before_emitting_the_selected_identity() {
        let app = set_up(1, 1060);
        open_scene_editor(&app);
        let requests = Rc::new(Cell::new(0));
        let seen = requests.clone();
        app.on_delete_routing_entity(move |draft| {
            assert_eq!(draft.id, "office-profile");
            assert_eq!(draft.saved_revision, "8");
            seen.set(seen.get() + 1);
        });
        let reference_notice = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Two rules use this network scene.")
                .find_first()
        };
        assert!(reference_notice().is_none());
        labeled(&app, "Delete").mock_single_click(PointerEventButton::Left);
        assert_eq!(requests.get(), 0);
        assert!(reference_notice().unwrap().size().height > 0.0);
        let confirmation = labeled(&app, "Confirm delete?");
        assert!(confirmation.size().height > 0.0);
        confirmation.invoke_accessible_default_action();
        assert_eq!(requests.get(), 1);
    }

    #[test]
    fn a_rule_keeps_its_draft_when_an_inline_scene_is_cancelled_or_selected() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};
        use slint::{ModelRc, VecModel};

        let app = set_up(1, 412);
        app.window().set_size(PhysicalSize::new(412, 900));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_routing_rule_copy(RoutingRuleCopy {
            network: "Network Profile".into(),
            save: "Save rule".into(),
            cancel: "Cancel".into(),
            discard_title: "Discard rule changes?".into(),
            discard: "Discard".into(),
            ..Default::default()
        });
        app.set_routing_rule_guide(RoutingRuleGuide {
            new_profile: "New Profile…".into(),
            ..Default::default()
        });
        let profiles = || RoutingChoices {
            ids: ModelRc::new(VecModel::from(vec!["".into(), "before".into()])),
            labels: ModelRc::new(VecModel::from(vec!["Any network".into(), "Before".into()])),
        };
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Traffic,
            name: "Unsubmitted rule".into(),
            profile: 1,
            profiles: profiles(),
            dns_answer: "Unsubmitted record".into(),
            ..Default::default()
        });
        let window = app.as_weak();
        app.on_open_routing_entity(move |kind, id| {
            assert_eq!(kind, RoutingEntityKind::Network);
            assert!(id.is_empty());
            window
                .unwrap()
                .set_routing_entity_draft(RoutingEntityDraft {
                    open: true,
                    kind,
                    title: "New scene form".into(),
                    confirm_label: "Save scene".into(),
                    ..Default::default()
                });
        });
        let selected = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Combobox)
                .match_accessible_label("Network Profile")
                .find_first()
                .unwrap()
                .accessible_value()
                .unwrap()
        };
        assert_eq!(selected(), "Before");
        labeled(&app, "New Profile…").invoke_accessible_default_action();
        assert!(app.get_routing_entity_draft().open);
        labeled(&app, "Cancel").invoke_accessible_default_action();
        assert!(!app.get_routing_entity_draft().open);
        assert_eq!(selected(), "Before");

        labeled(&app, "New Profile…").invoke_accessible_default_action();
        let window = app.as_weak();
        app.on_save_routing_entity(move |_| {
            let app = window.unwrap();
            let mut draft = app.get_routing_rule_draft();
            draft.profiles = RoutingChoices {
                ids: ModelRc::new(VecModel::from(vec![
                    "".into(),
                    "before".into(),
                    "new".into(),
                ])),
                labels: ModelRc::new(VecModel::from(vec![
                    "Any network".into(),
                    "Before".into(),
                    "New scene".into(),
                ])),
            };
            draft.profile = 2;
            app.set_routing_rule_draft(draft);
            app.set_routing_entity_draft(Default::default());
        });
        labeled(&app, "Save scene").invoke_accessible_default_action();
        assert_eq!(selected(), "New scene");
        let draft = app.get_routing_rule_draft();
        assert!(draft.open);
        assert_eq!(draft.name, "Unsubmitted rule");
        assert_eq!(draft.dns_answer, "Unsubmitted record");

        app.on_routing_rule_dirty(|draft| draft.profile == 2);
        let window = app.as_weak();
        app.on_routing_picker_requested(move |action, _| {
            let app = window.unwrap();
            match action {
                RoutingPickerAction::Close => app.set_routing_picker(Default::default()),
                RoutingPickerAction::OpenResourcePage => {
                    app.invoke_open_routing_resources_from_picker()
                }
                _ => panic!("unexpected picker action"),
            }
        });
        let picker = || RoutingPickerData {
            ticket: "rule-picker".into(),
            target: "rule:0".into(),
            title: "Select rule resources".into(),
            close_label: "Close picker".into(),
            resources_page_link: true,
            resources_page_label: "Browse resources".into(),
            ..Default::default()
        };
        app.set_routing_picker(picker());
        mock_elapsed_time(0);
        let escape = || {
            let text: slint::SharedString = Key::Escape.into();
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        escape();
        assert!(app.get_routing_picker().ticket.is_empty());
        assert_eq!(selected(), "New scene");
        mock_elapsed_time(0);
        escape();
        labeled(&app, "Discard rule changes?");
        assert!(app.invoke_application_back());
        assert_eq!(selected(), "New scene");
        app.set_routing_picker(picker());
        labeled(&app, "Browse resources").invoke_accessible_default_action();
        labeled(&app, "Discard rule changes?");
        labeled(&app, "Discard").invoke_accessible_default_action();
        assert!(!app.get_routing_rule_draft().open);
        assert_eq!(app.get_routing_section(), RoutingSection::Resources);
    }

    #[test]
    fn removing_the_selected_rule_anchor_blocks_save_and_keeps_the_draft() {
        use slint::{Model, ModelRc, VecModel};

        let app = set_up(2, 1060);
        app.window().set_size(PhysicalSize::new(1060, 900));
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_routing_rule_copy(RoutingRuleCopy {
            save: "Save".into(),
            cancel: "Cancel".into(),
            placement: "Insert position".into(),
            placement_stale: "Choose a remaining rule".into(),
            ..Default::default()
        });
        app.on_routing_placement_stale(|page, placement| {
            placement == "before:anchor" && page.rows.row_count() == 0
        });
        let anchor = PageRow {
            id: "anchor".into(),
            ..Default::default()
        };
        let ready = |rows| PageData {
            status: PageStatus::Ready,
            rows: ModelRc::new(VecModel::from(rows)),
            ..Default::default()
        };
        app.set_routing_pages(RoutingPages {
            traffic: ready(vec![anchor.clone()]),
            dns: ready(vec![anchor.clone()]),
            ..Default::default()
        });
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Traffic,
            name: "Existing draft name".into(),
            placement: 1,
            positions: RoutingChoices {
                ids: ModelRc::new(VecModel::from(vec!["".into(), "before:anchor".into()])),
                labels: ModelRc::new(VecModel::from(vec![
                    "Default".into(),
                    "Before anchor".into(),
                ])),
            },
            ..Default::default()
        });
        let requested = Rc::new(Cell::new(0));
        let requests = requested.clone();
        app.on_save_routing_rule(move |_| requests.set(requests.get() + 1));
        labeled(&app, "Save").invoke_accessible_default_action();
        assert_eq!(requested.get(), 1);

        app.set_routing_pages(RoutingPages {
            traffic: ready(Vec::new()),
            dns: ready(vec![anchor]),
            ..Default::default()
        });
        labeled(&app, "Choose a remaining rule");
        let save = labeled(&app, "Save");
        assert_eq!(save.accessible_enabled(), Some(false));
        save.invoke_accessible_default_action();
        assert_eq!(requested.get(), 1);
        assert_eq!(app.get_routing_rule_draft().name, "Existing draft name");
        assert_eq!(app.get_routing_rule_draft().placement, 1);

        let window = app.as_weak();
        app.on_routing_placement_reselected(move || {
            let app = window.unwrap();
            let mut draft = app.get_routing_rule_draft();
            draft.staged_revision = "2".into();
            app.set_routing_rule_draft(draft);
        });
        // Finish the editor's initial focus change before opening the popup.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let position = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Combobox)
            .match_accessible_label("Insert position")
            .find_first()
            .unwrap();
        position.invoke_accessible_expand_action();
        assert_eq!(position.accessible_expanded(), Some(true));
        for key in [Key::UpArrow, Key::Return] {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        }
        let draft = app.get_routing_rule_draft();
        assert_eq!(draft.name, "Existing draft name");
        assert_eq!(draft.placement, 0);
        assert_eq!(draft.staged_revision, "2");
        labeled(&app, "Save").invoke_accessible_default_action();
        assert_eq!(requested.get(), 2);
        labeled(&app, "Cancel").invoke_accessible_default_action();
        assert!(!app.get_routing_rule_draft().open);
    }

    #[test]
    fn rule_matching_debounces_input_and_preserves_the_manual_request() {
        use i_slint_backend_testing::{testing_backend::mock_elapsed_time, AccessibleRole};

        let app = set_up(2, 1060);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            ..Default::default()
        });
        app.set_routing_rule_guide(RoutingRuleGuide {
            test_label: "Check match".into(),
            ..Default::default()
        });
        let requests = Rc::new(std::cell::RefCell::new(Vec::new()));
        let collected = requests.clone();
        let weak = app.as_weak();
        app.on_routing_rule_test_requested(move || {
            collected
                .borrow_mut()
                .push(weak.unwrap().get_routing_rule_test_input().to_string());
        });

        app.set_routing_rule_test_input("first.example".into());
        mock_elapsed_time(0);
        mock_elapsed_time(150);
        app.set_routing_rule_test_input("second.example".into());
        mock_elapsed_time(0);
        mock_elapsed_time(199);
        assert!(requests.borrow().is_empty());
        mock_elapsed_time(1);
        assert_eq!(*requests.borrow(), ["second.example"]);

        // The preview is at the end of the scrollable form, above the fixed footer.
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(530., 250.),
            delta_x: 0.,
            delta_y: -515.,
        });
        app.set_routing_rule_test_input("manual.example".into());
        mock_elapsed_time(0);
        let check = ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::Button)
            .match_accessible_label("Check match")
            .find_first()
            .expect("manual check must be reachable by scrolling the form");
        page_press(&app, &check);
        assert_eq!(*requests.borrow(), ["second.example", "manual.example"]);
        mock_elapsed_time(200);
        assert_eq!(requests.borrow().len(), 2);

        app.set_routing_rule_test_input("discarded.example".into());
        mock_elapsed_time(0);
        app.set_page(ApplicationPage::Home);
        mock_elapsed_time(200);
        assert_eq!(requests.borrow().len(), 2);
    }

    #[test]
    fn rule_editor_opens_local_resource_choices_for_all_three_types() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 1060);
        // The testing tree omits controls clipped below the dashboard viewport.
        app.window().set_size(PhysicalSize::new(1060, 1440));
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Traffic);
        app.set_routing_sets_picker_label("Choose saved resources".into());
        app.set_routing_rule_draft(RoutingRuleDraft {
            open: true,
            section: RoutingSection::Traffic,
            condition_types: RoutingChoices {
                ids: ModelRc::new(VecModel::from(vec![
                    "domain".into(),
                    "geosite".into(),
                    "geoip".into(),
                    "ruleSet".into(),
                ])),
                labels: ModelRc::new(VecModel::from(vec![
                    "Domain".into(),
                    "Geosite".into(),
                    "GeoIP".into(),
                    "Rule Set".into(),
                ])),
            },
            conditions: ModelRc::new(VecModel::from(
                (0..4)
                    .map(|kind| RoutingConditionDraft {
                        kind,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        });
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = events.clone();
        app.on_routing_picker_requested(move |action, index| {
            observed.borrow_mut().push((action, index.to_string()));
        });
        let options = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Choose saved resources")
                .find_all()
        };
        let all = options();
        assert_eq!(all.len(), 3);
        for option in all {
            option.invoke_accessible_default_action();
        }
        assert_eq!(
            *events.borrow(),
            ["rule:1", "rule:2", "rule:3"]
                .map(|target| (RoutingPickerAction::OpenSets, target.to_owned()))
        );

        app.window().set_size(PhysicalSize::new(1060, 900));
        let before_scroll = options();
        assert!(before_scroll.len() < 3);
        let first_visible = before_scroll
            .first()
            .expect("expected a resource picker before scrolling")
            .absolute_position();
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(first_visible.x + 20.0, first_visible.y + 10.0),
            delta_x: 0.0,
            delta_y: -620.0,
        });
        let rule_set = options()
            .pop()
            .expect("expected a resource picker after scrolling");
        events.borrow_mut().clear();
        rule_set.invoke_accessible_default_action();
        assert_eq!(
            *events.borrow(),
            [(RoutingPickerAction::OpenSets, "rule:3".to_owned())]
        );
    }

    fn resource_menu(mobile: bool) -> Dashboard {
        let app = set_up(1, if mobile { 402 } else { 980 });
        if mobile {
            app.set_viewport(ApplicationViewport {
                mobile: true,
                ..Default::default()
            });
            let mut nav = mobile_bottom_navigation(431.);
            nav.bounds.y = 0.;
            nav.bounds.h = 504.;
            app.set_mobile_navigation(nav);
        }
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Resources);
        app.set_routing_entity_editor_enabled(true);
        app.set_routing_resource_editor_enabled(true);
        app.set_routing_entity_add_labels(slint::ModelRc::from([
            "".into(),
            "".into(),
            "Add".into(),
        ]));
        app.set_routing_library_label("Library".into());
        app.set_routing_resource_download_label("Download".into());
        app.set_routing_resource_url_label("Download from URL".into());
        app.set_routing_update_all_label("Update all".into());
        app.set_routing_reset_builtins_label("Reset".into());
        app.set_routing_resource_reset_all_label("Reset built-ins".into());
        app.set_routing_resource_reset_confirm("Reset built-in resources?".into());
        app.set_routing_resource_reset_impact("Restores bundled versions".into());
        app.set_routing_pages(RoutingPages {
            saved_revision: "123".into(),
            saved_version: "version".into(),
            ..Default::default()
        });
        // Process the page/section change that dismisses any previous menu.
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        app
    }

    #[test]
    fn desktop_resource_menu_pairs_actions_and_times_out_reset_in_place() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = resource_menu(false);
        let writes = Rc::new(Cell::new(0));
        let count = writes.clone();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.id, "builtin:all");
            count.set(count.get() + 1);
        });
        labeled(&app, "Expand quick actions").invoke_accessible_default_action();
        let [library, download, update, reset] = [
            "Library",
            "Download from URL",
            "Update all",
            "Reset built-ins",
        ]
        .map(|name| labeled(&app, name).absolute_position());
        assert!(library.x < download.x && library.y == download.y);
        assert!(update.x < reset.x && update.y == reset.y && update.y > library.y);
        let update_all = labeled(&app, "Update all");
        let mut pages = app.get_routing_pages();
        pages.resources.status = PageStatus::Ready;
        app.set_routing_pages(pages.clone());
        assert_eq!(update_all.accessible_enabled(), Some(false));
        pages.resources.all = slint::ModelRc::from([RoutingResourceRow::default()]);
        for status in [
            PageStatus::Loading,
            PageStatus::Unavailable,
            PageStatus::Ready,
        ] {
            pages.resources.status = status;
            app.set_routing_pages(pages.clone());
            assert_eq!(
                update_all.accessible_enabled(),
                Some(status == PageStatus::Ready)
            );
        }
        let arm = |step: &str| {
            labeled(&app, "Reset built-ins").invoke_accessible_default_action();
            mock_elapsed_time(0);
            assert!(app.get_quick_actions_open(), "{step}");
            assert!(!app.get_routing_entity_draft().open);
            assert_eq!(writes.get(), 0);
        };
        arm("first activation");
        mock_elapsed_time(2599);
        let confirm = labeled(&app, "Reset built-in resources?");
        assert_eq!(confirm.absolute_position().x, reset.x);
        assert_eq!(
            confirm.accessible_description().as_deref(),
            Some("Restores bundled versions")
        );
        mock_elapsed_time(2);
        arm("after timeout");
        let confirm = labeled(&app, "Reset built-in resources?");
        let pos = confirm.absolute_position();
        let left = update_all.absolute_position().x + update_all.size().width;
        assert!(left < pos.x);
        let position =
            LogicalPosition::new((pos.x + left) / 2., pos.y + confirm.size().height / 2.);
        let button = PointerEventButton::Left;
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        mock_elapsed_time(0);
        arm("after clicking the gap");
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        mock_elapsed_time(0);
        assert!(!app.get_quick_actions_open());
        labeled(&app, "Expand quick actions").invoke_accessible_default_action();
        arm("after reopening");
        pages.saved_revision = "124".into();
        app.set_routing_pages(pages);
        mock_elapsed_time(0);
        arm("after a new publication");
        labeled(&app, "Reset built-in resources?").invoke_accessible_default_action();
        assert_eq!(writes.get(), 1);
        assert!(!app.get_quick_actions_open());
    }

    #[test]
    fn mobile_reset_clears_on_navigation_and_submits_the_current_page_once() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = resource_menu(true);
        let writes = Rc::new(Cell::new(0));
        let count = writes.clone();
        app.on_save_routing_entity(move |draft| {
            assert_eq!(draft.kind, RoutingEntityKind::Resource);
            assert_eq!(draft.id, "builtin:all");
            assert!(!draft.open);
            assert_eq!(draft.saved_revision, "123");
            assert_eq!(draft.saved_version, "version");
            count.set(count.get() + 1);
        });
        labeled(&app, "Expand quick actions").invoke_accessible_default_action();
        mock_elapsed_time(200);
        labeled(&app, "Reset built-ins").mock_single_click(PointerEventButton::Left);
        assert!(app.get_quick_actions_open(), "first tap closed the menu");
        assert!(labeled(&app, "Reset built-in resources?").size().height >= 44.);
        app.set_routing_section(RoutingSection::Traffic);
        mock_elapsed_time(0);
        app.set_routing_section(RoutingSection::Resources);
        mock_elapsed_time(0);
        labeled(&app, "Expand quick actions").invoke_accessible_default_action();
        mock_elapsed_time(200);
        let reset = labeled(&app, "Reset built-ins");
        reset.mock_single_click(PointerEventButton::Left);
        assert_eq!(writes.get(), 0);
        assert!(!app.get_routing_entity_draft().open);
        labeled(&app, "Reset built-in resources?").mock_single_click(PointerEventButton::Left);
        assert_eq!(writes.get(), 1);
        assert!(!app.get_quick_actions_open());

        // When the keyboard takes the dock, the same action is available inline.
        app.set_mobile_navigation(MobileNavigation::default());
        app.set_routing_resource_source_labels(slint::ModelRc::from([
            "All".into(),
            "Built-in".into(),
            "External".into(),
        ]));
        mock_elapsed_time(0);
        labeled(&app, "Reset built-ins").invoke_accessible_default_action();
        labeled(&app, "Reset built-in resources?");
        labeled(&app, "All").invoke_accessible_default_action();
        mock_elapsed_time(0);
        labeled(&app, "Reset built-ins").invoke_accessible_default_action();
        assert_eq!(writes.get(), 1);
        labeled(&app, "Reset built-in resources?").invoke_accessible_default_action();
        assert_eq!(writes.get(), 2);
    }

    #[test]
    fn resource_source_filter_and_update_settings_use_the_shared_pages() {
        use slint::{ModelRc, VecModel};

        let app = set_up(2, 390);
        app.window().set_size(PhysicalSize::new(390, 850));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_settings_enabled(true);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Resources);
        app.set_routing_resource_source_labels(ModelRc::new(VecModel::from(vec![
            "All resource sources".into(),
            "Built-in resources".into(),
            "External resources".into(),
        ])));
        app.set_routing_resource_settings_label("Resource update settings".into());
        app.set_routing_resource_auto_label("Auto-update".into());
        app.set_subscription_settings(SubscriptionSettingsModel {
            available: true,
            title: "Shared update settings".into(),
            rule_automatic_enabled: true,
            rule_interval_selected: 0,
            rule_interval_values: ModelRc::new(VecModel::from(vec!["48".into()])),
            rule_status: "Automatic update every 48 hours".into(),
            ..Default::default()
        });
        let builtin = RoutingResourceRow {
            id: "builtin".into(),
            builtin: true,
            title: "Bundled sample".into(),
            ..Default::default()
        };
        let external = RoutingResourceRow {
            id: "outside".into(),
            title: "External sample".into(),
            ..Default::default()
        };
        let list = |rows| ModelRc::new(VecModel::from(rows));
        app.set_routing_resource_loading("Inspecting files".into());
        app.set_resource_refresh_enabled(true);
        app.set_routing_pages(RoutingPages {
            saved_revision: "1".into(),
            resource_count: 2,
            builtin_resource_count: 1,
            resources: RoutingResourcePage {
                status: PageStatus::Loading,
                all: list(vec![builtin.clone(), external.clone()]),
                builtin: list(vec![builtin.clone()]),
                external: list(vec![external.clone()]),
                ..Default::default()
            },
            ..Default::default()
        });
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        // With wider fonts the last tab is outside the clipped row. Find each tab
        // while visible and compare the same scrolled viewport across inspection.
        let all = labeled(&app, "All resource sources");
        let builtin_tab = labeled(&app, "Built-in resources");
        scroll_row_right(&app, &all);
        let external_tab = labeled(&app, "External resources");
        let source_tabs = || {
            [&all, &builtin_tab, &external_tab].map(|tab| {
                (
                    tab.accessible_description(),
                    tab.absolute_position(),
                    tab.size(),
                )
            })
        };
        let before_inspection = source_tabs();
        let row_positions = || {
            ["Bundled sample", "External sample"]
                .map(|label| labeled(&app, label).absolute_position())
        };
        let names_at = row_positions();
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Inspecting files")
            .find_first()
            .is_none());
        assert_eq!(
            labeled(&app, "External sample").accessible_enabled(),
            Some(false)
        );
        app.set_routing_pages(RoutingPages {
            resources: RoutingResourcePage {
                status: PageStatus::Ready,
                all: list(vec![builtin.clone(), external.clone()]),
                builtin: list(vec![builtin]),
                external: list(vec![external]),
                ..Default::default()
            },
            ..Default::default()
        });

        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert_eq!(source_tabs(), before_inspection);
        assert_eq!(row_positions(), names_at);
        assert_eq!(all.accessible_description().as_deref(), Some("2"));
        assert_eq!(builtin_tab.accessible_description().as_deref(), Some("1"));
        let external = labeled(&app, "External resources");
        assert_eq!(external.accessible_description().as_deref(), Some("1"));
        external.invoke_accessible_default_action();
        labeled(&app, "External sample");
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Bundled sample")
            .find_first()
            .is_none());
        labeled(&app, "Built-in resources").invoke_accessible_default_action();
        labeled(&app, "Bundled sample");
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("External sample")
            .find_first()
            .is_none());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        let info = ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
            .match_accessible_label("Auto-update")
            .find_first()
            .expect("resource update policy button");
        assert_eq!(info.accessible_expanded(), Some(false));
        info.invoke_accessible_default_action();
        assert_eq!(info.accessible_expanded(), Some(true));
        labeled(&app, "Automatic update every 48 hours");
        labeled(&app, "Resource update settings").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Update);
        labeled(&app, "Shared update settings");
    }

    #[test]
    fn mobile_update_reflows_without_losing_the_ua_draft_or_opening_the_picker_for_help() {
        use i_slint_backend_testing::AccessibleRole;

        let app = set_up(1, 390);
        app.window().set_size(PhysicalSize::new(390, 1280));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        app.set_settings_enabled(true);
        app.set_subscription_settings(SubscriptionSettingsModel {
            available: true,
            title: "Subscriptions".into(),
            interval_label: "Check interval".into(),
            interval_notice: "Check on this schedule".into(),
            interval_options: slint::ModelRc::from(["24 hours".into(), "Manual".into()]),
            proxy_label: "Mode".into(),
            automatic_label: "Automatic updates".into(),
            rule_automatic_label: "Scheduled rules".into(),
            rule_interval_label: "Rule interval".into(),
            user_agent_label: "Custom UA".into(),
            save: "Save UA".into(),
            ..Default::default()
        });
        let saved = Rc::new(Cell::new(0));
        let calls = saved.clone();
        app.on_subscription_setting_requested(move |kind, value| {
            assert_eq!(kind, SubscriptionSetting::UserAgent);
            assert_eq!(value, "Polaris-UA");
            calls.set(calls.get() + 1);
        });
        app.set_page(ApplicationPage::Update);
        let control = |label: &str, role| {
            ElementQuery::from_root(&app)
                .match_accessible_label(label)
                .match_accessible_role(role)
                .find_first()
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let help = control("Check interval", AccessibleRole::Button);
        let picker = control("Check interval", AccessibleRole::Combobox);
        let ua = || control("Custom UA", AccessibleRole::TextInput);
        let save = || control("Save UA", AccessibleRole::Button);
        assert!(help.size().width >= 44. && help.size().height >= 44.);
        assert!((help.absolute_position().y - picker.absolute_position().y).abs() < 1.);
        assert!(ua().absolute_position().x + ua().size().width <= save().absolute_position().x);
        assert!((ua().absolute_position().y - save().absolute_position().y).abs() < 1.);
        ua().set_accessible_value("Polaris-UA");
        help.mock_single_click(PointerEventButton::Left);
        assert_eq!(help.accessible_expanded(), Some(true));
        assert_eq!(picker.accessible_expanded(), Some(false));
        labeled(&app, "Close").invoke_accessible_default_action();
        assert_eq!(help.accessible_expanded(), Some(false));
        app.window().set_size(PhysicalSize::new(320, 1280));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.5,
            ..Default::default()
        });
        assert!(ua().absolute_position().y + ua().size().height <= save().absolute_position().y);
        assert_eq!(ua().accessible_value().as_deref(), Some("Polaris-UA"));
        save().invoke_accessible_default_action();
        assert_eq!(saved.get(), 1);
    }

    #[test]
    fn desktop_update_details_leave_resources_in_place() {
        let app = resource_menu(false);
        app.set_settings_enabled(true);
        app.set_routing_resource_source_labels(slint::ModelRc::from([
            "All resources".into(),
            "Built-in".into(),
            "External".into(),
        ]));
        app.set_routing_resource_settings_label("Update settings".into());
        app.set_routing_resource_manual_label("Manual updates".into());
        app.set_subscription_settings(SubscriptionSettingsModel {
            available: true,
            rule_status: "Run updates manually".into(),
            ..Default::default()
        });
        app.set_routing_pages(RoutingPages {
            resources: RoutingResourcePage {
                status: PageStatus::Ready,
                all: slint::ModelRc::from([RoutingResourceRow {
                    title: "Current rule".into(),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            ..Default::default()
        });
        let row_y = || labeled(&app, "Current rule").absolute_position().y;
        let before = row_y();
        let info = buttons(&app)
            .into_iter()
            .find(|b| b.accessible_label().as_deref() == Some("Manual updates"))
            .expect("manual update information button");
        info.invoke_accessible_default_action();
        assert_eq!(info.accessible_expanded(), Some(true));
        assert_eq!(before, row_y());
        page_press(&app, &labeled(&app, "External"));
        assert_eq!(info.accessible_expanded(), Some(false));
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Current rule")
            .find_first()
            .is_none());
        info.invoke_accessible_default_action();
        labeled(&app, "Update settings").invoke_accessible_default_action();
        assert_eq!(app.get_page(), ApplicationPage::Update);
    }

    #[test]
    fn rule_library_blocks_owned_items_and_offers_cancel_for_a_live_transfer() {
        let app = set_up(1, 390);
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Resources);
        let rows = slint::ModelRc::new(slint::VecModel::from(vec![
            RoutingPickerRow {
                id: "geosite-bundled".into(),
                label: "Already bundled".into(),
                checked: true,
                ..Default::default()
            },
            RoutingPickerRow {
                id: "geoip-available".into(),
                label: "Available item".into(),
                available: true,
                ..Default::default()
            },
        ]));
        let mut picker = RoutingPickerData {
            ticket: "library-one".into(),
            target: "resource-catalog".into(),
            title: "Resource Library".into(),
            commit_label: "Download".into(),
            close_label: "Close library".into(),
            cancel_label: "Cancel transfer".into(),
            rows: rows.clone(),
            visible_rows: rows,
            ..Default::default()
        };
        app.set_routing_picker(picker.clone());
        let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
        let requests = seen.clone();
        app.on_routing_picker_requested(move |action, id| {
            requests.borrow_mut().push((action, id.to_string()));
        });

        labeled(&app, "✓  Already bundled").invoke_accessible_default_action();
        labeled(&app, "Download").invoke_accessible_default_action();
        assert!(seen.borrow().is_empty());
        labeled(&app, "Available item").invoke_accessible_default_action();
        assert_eq!(
            &*seen.borrow(),
            &[(RoutingPickerAction::Toggle, "geoip-available".into())]
        );

        picker.busy = true;
        picker.transfer = true;
        picker.can_cancel = true;
        picker.progress_id = "geoip-available".into();
        app.set_routing_picker(picker);
        labeled(&app, "Available item").invoke_accessible_default_action();
        labeled(&app, "Close library").invoke_accessible_default_action();
        assert_eq!(seen.borrow().len(), 1);
        labeled(&app, "Cancel transfer").invoke_accessible_default_action();
        assert_eq!(
            seen.borrow().get(1),
            Some(&(RoutingPickerAction::CancelDownload, String::new()))
        );
    }

    #[test]
    fn icon_gallery_requests_only_visible_rows_until_dismissed() {
        use slint::{ModelRc, VecModel};
        use std::time::Duration;

        let app = set_up(1, 390);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Routing);
        app.set_routing_section(RoutingSection::Applications);
        app.set_routing_entity_draft(RoutingEntityDraft {
            open: true,
            kind: RoutingEntityKind::Application,
            ..Default::default()
        });
        app.set_routing_icon_gallery_visible(true);

        let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
        let requests = seen.clone();
        app.on_routing_icon_window(move |ticket, first, end| {
            requests.borrow_mut().push((ticket.to_string(), first, end));
        });
        let advance = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::ZERO);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(90));
        };
        advance();
        assert!(seen.borrow().iter().all(|(ticket, _, _)| ticket.is_empty()));

        let rows = ModelRc::new(VecModel::from(
            (0..25)
                .map(|index| RoutingPickerRow {
                    id: format!("icon-{index}").into(),
                    label: format!("Gallery icon {index}").into(),
                    available: true,
                    thumbnail: true,
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        ));
        app.set_routing_picker(RoutingPickerData {
            ticket: "gallery".into(),
            title: "Online icons".into(),
            placeholder: "Search icons".into(),
            close_label: "Close gallery".into(),
            visible_rows: rows,
            thumbnail_gallery: true,
            ..Default::default()
        });
        let position = labeled(&app, "Gallery icon 0").absolute_position();
        advance();
        assert!(matches!(seen.borrow().last(), Some((ticket, 0, end))
            if ticket == "gallery" && (1..=6).contains(end)));

        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(position.x + 8.0, position.y + 8.0),
            delta_x: 0.0,
            delta_y: -126.0,
        });
        advance();
        assert!(matches!(seen.borrow().last(), Some((ticket, first, end))
            if ticket == "gallery" && *first > 0 && *end - *first <= 6));

        app.set_routing_picker(RoutingPickerData::default());
        advance();
        assert!(matches!(seen.borrow().last(), Some((ticket, 0, 0)) if ticket.is_empty()));
    }

    #[test]
    fn native_book_log_actions_follow_the_rail_and_do_not_take_space_twice() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        let app = set_up(1, 951);
        app.set_external_navigation(true);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            force_single_column: true,
            inset_end: 495.,
            ..Default::default()
        });
        app.set_book_columns(BookColumns {
            left: 0.,
            hinge_start: 456.,
            hinge_end: 496.,
            right: 872.,
        });
        app.set_native_rail_side(1);
        app.set_page(ApplicationPage::Logs);
        app.set_connection_activity_enabled(true);
        app.set_activity_paging(ActivityPaging {
            log_controls_available: true,
            can_clear: true,
            ..Default::default()
        });
        app.set_logs(PageData {
            status: PageStatus::Ready,
            rows: [PageRow {
                title: "Entry".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        });
        let has_pause = || {
            ElementQuery::from_root(&app)
                .match_accessible_label("Pause Follow")
                .find_first()
                .is_some()
        };
        mock_elapsed_time(0);
        assert!(has_pause());
        app.set_native_launcher(ui_box(884., 129., 38., 38.));
        mock_elapsed_time(0);
        assert!(app.get_book_content());
        assert!(!has_pause());
        let search = labeled(&app, "Search logs…");
        assert_eq!(search.accessible_expanded(), Some(false));
        assert!(search.absolute_position().x >= 496.);
        assert!(search.absolute_position().x + search.size().width <= 884.);
        page_press(&app, &search);
        mock_elapsed_time(0);
        assert_eq!(search.accessible_expanded(), Some(true));
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "k".into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: "k".into() });
        assert_eq!(app.get_activity_log_search(), "k");
        assert!(app.invoke_toggle_page_tools("".into()));
        mock_elapsed_time(180);
        let pause = labeled(&app, "Pause Follow");
        assert!(pause.absolute_position().x >= 496.);
        assert!(pause.absolute_position().x + pause.size().width <= 884.);
        let request = Rc::new(Cell::new(None));
        let sent = request.clone();
        app.on_activity_operation_requested(move |op| sent.set(Some(op)));
        page_press(&app, &pause);
        assert_eq!(request.take(), Some(ActivityOperation::ToggleLogFollow));
        assert!(app.invoke_application_back());
        mock_elapsed_time(0);
        assert!(!has_pause());
        assert_eq!(app.get_activity_log_search(), "k");
        assert!(app.invoke_application_back());
        mock_elapsed_time(0);
        assert_eq!(app.get_page(), ApplicationPage::Logs);
        assert!(app.get_activity_log_search().is_empty());
        assert_eq!(search.accessible_expanded(), Some(false));
        let mut paging = app.get_activity_paging();
        paging.log_paused = true;
        paging.log_scroll_label = "Scroll to bottom".into();
        paging.log_pending = 13;
        app.set_activity_paging(paging);
        mock_elapsed_time(0);
        page_press(&app, &labeled(&app, "Scroll to bottom (13)"));
        assert_eq!(request.take(), Some(ActivityOperation::ToggleLogFollow));
        let mut paging = app.get_activity_paging();
        paging.pages = 3;
        app.set_activity_paging(paging);
        page_press(&app, &search);
        mock_elapsed_time(0);
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "m".into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: "m".into() });
        app.set_external_activity_paging(true);
        app.set_native_launcher(Default::default());
        mock_elapsed_time(0);
        labeled(&app, "Scroll to bottom (13)");
        assert_eq!(app.get_activity_log_search(), "m");
        assert_eq!(search.accessible_expanded(), Some(true));
        assert_eq!(
            ElementQuery::from_root(&app)
                .match_accessible_label("Search logs…")
                .find_all()
                .len(),
            1
        );
        let mut paging = app.get_activity_paging();
        paging.log_paused = false;
        app.set_activity_paging(paging);
        mock_elapsed_time(0);
        assert!(has_pause());
    }

    #[test]
    fn desktop_logs_report_capacity_from_the_resized_viewport() {
        let app = set_up(1, 900);
        app.set_connection_activity_enabled(true);
        app.set_page(ApplicationPage::Logs);
        app.set_logs(PageData {
            status: PageStatus::Ready,
            rows: slint::ModelRc::new(slint::VecModel::from(
                (0..60)
                    .map(|n| PageRow {
                        id: n.to_string().into(),
                        title: format!("Log {n}").into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
            ..Default::default()
        });
        app.set_activity_paging(ActivityPaging {
            log_controls_available: true,
            can_clear: true,
            log_paused: true,
            log_scroll_label: "Scroll to bottom".into(),
            log_follow_label: "Auto follow".into(),
            log_redacted: true,
            log_redact_label: "Redact".into(),
            ..Default::default()
        });
        let request = Rc::new(Cell::new(None));
        let sent = request.clone();
        app.on_activity_operation_requested(move |op| {
            assert!(sent.replace(Some(op)).is_none(), "one action per press");
        });
        let log_actions = ElementQuery::from_root(&app)
            .match_predicate(|e| e.accessible_id().as_deref() == Some("polaris.logs.actions"))
            .find_first()
            .expect("desktop log actions");
        assert!(
            log_actions.absolute_position().x > 450.,
            "desktop log actions should stay at the right edge with no row count or pager"
        );
        assert_eq!(log_actions.accessible_expanded(), Some(false));
        labeled(&app, "Scroll to bottom");
        log_actions.invoke_accessible_default_action();
        assert_eq!(log_actions.accessible_expanded(), Some(true));
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Scroll to bottom")
            .find_first()
            .is_none());
        labeled(&app, "Auto follow");
        let mut armed = app.get_activity_paging();
        armed.confirmation = true;
        armed.confirm_operation = ActivityOperation::ClearLogs;
        app.set_activity_paging(armed);
        let weak = app.as_weak();
        app.on_activity_log_search_edited(move |query| {
            weak.unwrap().set_activity_log_search(query)
        });
        tool_press(&app, "Confirm");
        assert_eq!(request.take(), Some(ActivityOperation::ClearLogs));
        tool_press(&app, "Search logs…");
        assert_eq!(request.take(), Some(ActivityOperation::CancelLogClear));
        // The test host does not publish a new snapshot on its own.
        let mut normal = app.get_activity_paging();
        normal.confirmation = false;
        app.set_activity_paging(normal);
        tool_press(&app, "Log Source");
        search_from_tool_menu(&app, "Search logs…");
        assert_eq!(app.get_activity_log_search(), "k");
        assert_eq!(request.take(), None);

        let redact = labeled(&app, "Redact");
        assert_eq!(redact.accessible_checked(), Some(true));
        redact.mock_single_click(PointerEventButton::Left);
        assert_eq!(request.get(), Some(ActivityOperation::ToggleLogRedaction));
        assert!(
            app.get_activity_paging().log_redacted,
            "only the saved preference changes the view"
        );
        let mut saved = app.get_activity_paging();
        saved.log_redacted = false;
        app.set_activity_paging(saved);
        assert_eq!(labeled(&app, "Redact").accessible_checked(), Some(false));
        let cleared = Rc::new(Cell::new(false));
        let sent = cleared.clone();
        app.on_activity_log_search_edited(move |query| sent.set(query.is_empty()));
        app.set_activity_log_search("needle".into());
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Escape.into(),
        });
        assert_eq!(log_actions.accessible_expanded(), Some(false));
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(app.get_activity_log_search().is_empty() && cleared.get());
        request.take();
        labeled(&app, "Scroll to bottom").invoke_accessible_default_action();
        assert_eq!(request.take(), Some(ActivityOperation::ToggleLogFollow));
        let measure = |height| {
            app.window().set_size(PhysicalSize::new(900, height));
            // The test backend does not render. Traverse the visible rows so
            // Slint constructs the conditional list and resolves its geometry.
            let row = labeled(&app, "Log 0");
            assert!(row.size().height > 0.);
            slint::platform::update_timers_and_animations();
            app.get_activity_log_viewport_capacity()
        };

        let normal = measure(515);
        assert!(normal > 0 && normal <= 20, "normal capacity: {normal}");
        let tall = measure(1400);
        assert!(tall > 20, "tall capacity: {tall}");
        assert_eq!(measure(515), normal);
    }

    #[test]
    fn desktop_connection_row_menu_targets_the_selected_ip_without_inspecting() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use std::cell::RefCell;

        let app = set_up(1, 1200);
        app.set_connection_activity_enabled(true);
        app.set_connection_activity_scope(ConnectionActivityScope::Active);
        app.set_page(ApplicationPage::Connections);
        app.set_connections(PageData {
            status: PageStatus::Ready,
            ..Default::default()
        });
        let active_row = |stamp: &str| ConnectionTableRow {
            id: "flow-7".into(),
            stamp: stamp.into(),
            host: "fixture.example".into(),
            close: "Close connection".into(),
            destination: "192.0.2.42:443".into(),
            process: "Example.exe".into(),
            ..Default::default()
        };
        app.set_connection_table_rows([active_row("snapshot-3")].into());
        app.on_activity_row_subjects(|id, stamp| {
            if id != "flow-7" || stamp != "snapshot-3" {
                return Default::default();
            }
            [
                ("domain", "Domain", "fixture.example", "Copy domain"),
                ("ipCidr", "IP", "192.0.2.42", "Copy IP"),
                ("processName", "Process", "Example.exe", "Copy process"),
            ]
            .map(|(id, title, value, detail)| ConnectionSubject {
                id: id.into(),
                title: title.into(),
                value: value.into(),
                commands: {
                    let command = |label: &str, action| ConnectionSubjectCommand {
                        label: label.into(),
                        action,
                    };
                    let mut commands = vec![
                        command(detail, ConnectionSubjectAction::Copy),
                        command("Create Rule", ConnectionSubjectAction::Create),
                        command("Add to Existing Rule…", ConnectionSubjectAction::Append),
                    ];
                    if id == "ipCidr" {
                        commands.push(command("Remove from Rule", ConnectionSubjectAction::Remove));
                    }
                    slint::ModelRc::new(slint::VecModel::from(commands))
                },
            })
            .into()
        });
        let inspected = Rc::new(Cell::new(false));
        let seen = inspected.clone();
        app.on_activity_inspect_requested(move |_| seen.set(true));
        let actions = Rc::new(RefCell::new(Vec::new()));
        let sent = actions.clone();
        app.on_activity_row_action_requested(move |id, stamp, kind, value, action| {
            sent.borrow_mut().push((id, stamp, kind, value, action));
        });

        let choose_ip = |label: &str, action| {
            mock_elapsed_time(0);
            labeled(&app, "IP").mock_single_click(PointerEventButton::Left);
            labeled(&app, "192.0.2.42");
            labeled(&app, label).mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(0);
            let calls = actions.take();
            let [(id, stamp, kind, value, actual)] = calls.as_slice() else {
                panic!("expected one {label} request, got {calls:?}");
            };
            assert_eq!((id.as_str(), stamp.as_str()), ("flow-7", "snapshot-3"));
            assert_eq!((kind.as_str(), value.as_str()), ("ipCidr", "192.0.2.42"));
            assert_eq!(*actual, action);
            assert!(!inspected.get());
            assert!(!app.get_connection_details_open());
            assert!(ElementQuery::from_root(&app)
                .match_accessible_label("Copy IP")
                .find_first()
                .is_none());
        };
        let row = labeled(&app, "Details · fixture.example");
        mock_elapsed_time(0);
        let closes = Rc::new(RefCell::new(Vec::new()));
        let reported = closes.clone();
        app.on_connection_close_requested(move |id| reported.borrow_mut().push(id.to_string()));
        let close = labeled(&app, "Close connection · fixture.example");
        close.mock_single_click(PointerEventButton::Right);
        choose_ip("Copy IP", ConnectionSubjectAction::Copy);

        // The first action must return focus to the source row.
        for key in [Key::Shift, Key::F10] {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        }
        for key in [Key::F10, Key::Shift] {
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        }
        choose_ip("Create Rule", ConnectionSubjectAction::Create);
        row.mock_single_click(PointerEventButton::Right);
        choose_ip("Add to Existing Rule…", ConnectionSubjectAction::Append);
        row.mock_single_click(PointerEventButton::Right);
        choose_ip("Remove from Rule", ConnectionSubjectAction::Remove);

        // Only the domain cell should respond to a left press outside
        // the context menu. The close column must not inherit that press.
        row.mock_single_click(PointerEventButton::Right);
        labeled(&app, "Copy domain");
        page_press(&app, &close);
        assert!(!inspected.get());
        close.mock_single_click(PointerEventButton::Right);
        labeled(&app, "Copy domain");
        page_press(&app, &row);
        assert!(inspected.replace(false));
        assert!(closes.borrow().is_empty());

        row.mock_single_click(PointerEventButton::Right);
        mock_elapsed_time(0);
        labeled(&app, "Close connection").mock_single_click(PointerEventButton::Left);
        mock_elapsed_time(0);
        assert_eq!(closes.take(), vec!["flow-7".to_owned()]);
        close.mock_single_click(PointerEventButton::Left);
        assert_eq!(closes.take(), vec!["flow-7".to_owned()]);

        app.window().set_size(PhysicalSize::new(980, 515));
        mock_elapsed_time(0);
        let host_x = row.absolute_position().x;
        scroll_row_right(&app, &row);
        mock_elapsed_time(0);
        let scrolled = row.absolute_position().x;
        assert!(scrolled < host_x);
        labeled(&app, "Example.exe").mock_single_click(PointerEventButton::Right);
        choose_ip("Copy IP", ConnectionSubjectAction::Copy);
        assert_eq!(row.absolute_position().x, scrolled);

        labeled(&app, "Example.exe").mock_single_click(PointerEventButton::Right);
        mock_elapsed_time(0);
        labeled(&app, "Close connection");
        app.set_connection_table_rows([active_row("snapshot-4")].into());
        mock_elapsed_time(0);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Close connection")
            .find_first()
            .is_none());
        assert!(closes.borrow().is_empty());

        // A refreshed history row can reuse an ID with a different close time.
        app.set_connection_activity_scope(ConnectionActivityScope::Ended);
        let history = |stamp: &str| ConnectionTableRow {
            id: "flow-7".into(),
            stamp: stamp.into(),
            host: "fixture.example".into(),
            close: "Close connection".into(),
            ..Default::default()
        };
        app.set_connection_table_rows([history("snapshot-3")].into());
        mock_elapsed_time(0);
        labeled(&app, "Details · fixture.example").mock_single_click(PointerEventButton::Right);
        mock_elapsed_time(0);
        ElementQuery::from_root(&app)
            .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
            .match_accessible_label("Process")
            .match_predicate(|element| {
                element.accessible_description().as_deref() == Some("Example.exe")
            })
            .find_first()
            .expect("process subject in menu")
            .mock_single_click(PointerEventButton::Left);
        mock_elapsed_time(0);
        labeled(&app, "Copy process");
        let present = |name: &str| {
            ElementQuery::from_root(&app)
                .match_accessible_label(name)
                .find_first()
                .is_some()
        };
        assert!(!present("Close connection"));
        assert!(!present("Remove from Rule"));
        app.set_connection_table_rows([history("snapshot-4")].into());
        mock_elapsed_time(0);
        assert!(!present("Copy process"));
        assert!(actions.borrow().is_empty());
    }

    #[test]
    fn desktop_connection_details_keep_the_table_and_return_to_the_host() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;

        let app = set_up(1, 980);
        app.set_connection_activity_enabled(true);
        app.set_page(ApplicationPage::Connections);
        app.on_connection_close_requested(|_| panic!("background close reached host"));
        app.on_activity_sort_requested(|_| panic!("background header reached host"));
        app.set_activity_paging(ActivityPaging {
            can_copy_subject: true,
            ..Default::default()
        });
        let window = app.as_weak();
        app.on_activity_copy_subject_requested(move |id| {
            assert_eq!(id, "domain");
            window.unwrap().set_action_feedback("Copied fixture".into());
        });
        app.set_connections(PageData {
            status: PageStatus::Ready,
            ..Default::default()
        });
        app.set_connection_details(PageData {
            status: PageStatus::Ready,
            rows: [
                PageRow {
                    title: "Source".into(),
                    detail: "192.0.2.10:9876".into(),
                    ..Default::default()
                },
                PageRow {
                    id: "domain".into(),
                    title: "fixture-7.example".into(),
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        });
        let window = app.as_weak();
        app.on_activity_inspect_requested(move |id| {
            assert_eq!(id, "flow-7");
            window.unwrap().set_connection_details_open(true);
        });
        let window = app.as_weak();
        app.on_activity_dismiss_details_requested(move || {
            window.unwrap().set_connection_details_open(false);
        });
        let key = |key: Key| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
            mock_elapsed_time(0);
        };
        for scope in [
            ConnectionActivityScope::Active,
            ConnectionActivityScope::Ended,
        ] {
            // The repair offer occupies its own row, not a modal layer over the table.
            app.set_builtin_repair_prompt(BuiltinRepairPromptData {
                open: scope == ConnectionActivityScope::Active,
                body: "Some built-in routing rules are unavailable.".into(),
                confirm_label: "Repair".into(),
                dismiss_label: "Cancel".into(),
                ..Default::default()
            });
            app.set_connection_activity_scope(scope);
            app.set_connection_activity_search("example".into());
            app.set_connection_activity_sort(1);
            let rows: Vec<_> = (0..24)
                .map(|i| ConnectionTableRow {
                    id: format!("flow-{i}").into(),
                    host: format!("fixture-{i}.example").into(),
                    stamp: "snapshot-3".into(),
                    close: "Close connection".into(),
                    destination: format!("192.0.2.{}:443", 35 + i).into(),
                    ..Default::default()
                })
                .collect();
            app.set_connection_table_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            mock_elapsed_time(0);
            let first = labeled(&app, "Details · fixture-0.example").absolute_position();
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(first.x + 8.0, first.y + 8.0),
                delta_x: 0.0,
                delta_y: -260.0,
            });
            mock_elapsed_time(0);
            let host = || labeled(&app, "Details · fixture-7.example");
            let pos = host().absolute_position();
            assert!(pos.y > first.y && pos.y < 400.0);
            labeled(&app, "192.0.2.42:443").mock_single_click(PointerEventButton::Left);
            assert!(
                !app.get_connection_details_open(),
                "only the host opens details"
            );
            host().mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(0);
            assert!(app.get_connection_details_open());
            labeled(&app, "192.0.2.10:9876");
            assert_eq!(host().absolute_position(), pos);
            if scope == ConnectionActivityScope::Active {
                labeled(&app, "Close connection · fixture-7.example")
                    .invoke_accessible_default_action();
            }
            labeled(&app, "Destination").invoke_accessible_default_action();
            assert!(app.get_action_feedback().is_empty());
            labeled(&app, "Copy").invoke_accessible_default_action();
            labeled(&app, "Copied fixture");
            key(Key::Escape);
            assert!(!app.get_connection_details_open());
            key(Key::Return);
            assert!(app.get_connection_details_open(), "focus returned to host");
            assert!(
                app.get_action_feedback().is_empty(),
                "old feedback was cleared"
            );
            labeled(&app, "Collapse Details").mock_single_click(PointerEventButton::Left);
            mock_elapsed_time(0);
            assert!(!app.get_connection_details_open());
            assert_eq!(host().absolute_position(), pos);
            assert_eq!(app.get_connection_activity_scope(), scope);
            assert_eq!(app.get_connection_activity_search(), "example");
            assert_eq!(app.get_connection_activity_sort(), 1);
        }
    }

    #[test]
    fn connection_subject_copy_and_escape_preserve_the_connections_page() {
        let app = set_up(1, 480);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        app.set_page(ApplicationPage::Connections);
        app.set_connection_activity_enabled(true);
        app.set_activity_paging(ActivityPaging {
            can_copy_subject: true,
            ..Default::default()
        });
        app.set_connection_details(PageData {
            status: PageStatus::Ready,
            rows: slint::ModelRc::new(slint::VecModel::from(vec![PageRow {
                id: "domain".into(),
                title: "fixture.example".into(),
                action: "Add Rule".into(),
                ..Default::default()
            }])),
            ..Default::default()
        });
        let copies = Rc::new(Cell::new(0));
        let copy_count = copies.clone();
        app.on_activity_copy_subject_requested(move |id| {
            assert_eq!(id, "domain");
            copy_count.set(copy_count.get() + 1);
        });
        let exits = Rc::new(Cell::new(0));
        let exit_count = exits.clone();
        let window = app.as_weak();
        app.on_activity_dismiss_details_requested(move || {
            exit_count.set(exit_count.get() + 1);
            window.unwrap().set_connection_details_open(false);
        });
        app.set_connection_details_open(true);
        labeled(&app, "Copy").invoke_accessible_default_action();
        assert_eq!(copies.get(), 1);
        labeled(&app, "Collapse Details").invoke_accessible_default_action();
        assert_eq!(exits.get(), 1);
        app.set_connection_details_open(true);
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert_eq!(exits.get(), 2);
        assert_eq!(app.get_page(), ApplicationPage::Connections);
        app.set_connection_details_open(true);
        assert!(app.invoke_application_back());
        assert_eq!(exits.get(), 3);
    }

    #[test]
    fn mobile_home_grid_keeps_all_six_cards_inside_the_window_and_in_reading_order() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};

        let app = set_up(1, 412);
        let layout = |w, h, scale| {
            app.window().set_size(PhysicalSize::new(w, h));
            app.set_viewport(ApplicationViewport {
                mobile: true,
                text_scale: scale,
                ..Default::default()
            });
            binding::set_mobile_home_layout(
                &app,
                MobileHomeGeometry::Continuous(Rect {
                    x: 0.,
                    y: 0.,
                    // The side rail and safe margins are outside the reading surface.
                    width: if h < 484 { w as f32 - 78. } else { w as f32 },
                    height: h as f32,
                }),
                scale,
            )
            .unwrap();
            mock_elapsed_time(0);
            let bounds = |id: &str| {
                let item = ElementHandle::find_by_element_id(&app, id)
                    .next()
                    .unwrap_or_else(|| panic!("{id}"));
                let p = item.absolute_position();
                let size = item.size();
                (p.x, p.y, p.x + size.width, p.y + size.height)
            };
            let mut cards = vec![
                bounds("MobileHomeLane::current-block"),
                bounds("MobileHomeLane::network-block"),
                bounds("MobileHomeLane::trend-card"),
            ];
            let summaries = |shift: f32| {
                ElementHandle::find_by_element_id(&app, "MobileHomeLane::metric")
                    .map(|item| {
                        let p = item.absolute_position();
                        let y = p.y + shift;
                        (p.x, y, p.x + item.size().width, y + item.size().height)
                    })
                    .collect::<Vec<_>>()
            };
            let mut visible = summaries(0.);
            if visible.len() < 3 {
                // Items wholly outside the scroll clip are absent from the test tree.
                // Keep the chart partially visible as the coordinate reference.
                let scroll = |dy| {
                    app.window().dispatch_event(WindowEvent::PointerScrolled {
                        position: LogicalPosition::new(120., 180.),
                        delta_x: 0.,
                        delta_y: dy,
                    });
                    mock_elapsed_time(0);
                };
                scroll(44. - cards[2].3);
                let shift = cards[2].1 - bounds("MobileHomeLane::trend-card").1;
                visible = summaries(shift);
                scroll(shift + 10.);
            }
            cards.extend(visible);
            assert_eq!(cards.len(), 6, "{w} × {h} {cards:?}");
            for (i, &(l, t, r, b)) in cards.iter().enumerate() {
                assert!(
                    l >= 0.
                        && t >= 0.
                        && r <= if h < 484 {
                            w as f32 - 77.9
                        } else {
                            w as f32 + 0.1
                        }
                        && l < r
                        && t < b,
                    "{w}×{h} {cards:?}"
                );
                for &(x, y, end, bottom) in &cards[..i] {
                    assert!(
                        end <= l || bottom <= t || x >= r || y >= b,
                        "{w}×{h} {cards:?}"
                    );
                }
            }
            cards
        };
        for (w, h) in [(375, 812), (412, 872), (466, 678), (540, 900)] {
            let cards = layout(w, h, 1.);
            assert!(cards.windows(2).all(|pair| pair[0].3 < pair[1].1));
        }
        let large = layout(670, 900, 1.3);
        assert!(large[0].3 < large[2].1);
        for (w, h) in [
            (912, 412),
            (736, 360),
            (824, 758),
            (1194, 810),
            (951, 669),
            (669, 951),
            (834, 1194),
            (592, 834),
            (1194, 834),
            (1024, 1366),
        ] {
            let first = layout(w, h, 1.);
            let [current, network, chart, outbound, rules, top] = first[..] else {
                unreachable!()
            };
            assert!(
                current.2 < chart.0 && current.1 == chart.1 && current.3 < network.1,
                "{w} {first:?}"
            );
            if h < 484 {
                assert!(chart.3 < top.1 && network.1 == top.1);
                if w >= 800 {
                    assert!(chart.2 < outbound.0 && rules.1 == top.1);
                } else {
                    assert!(top.3 < rules.1 && outbound.2 < rules.0);
                }
            } else if w >= 730 && w > h {
                assert!(outbound.2 < rules.0 && rules.2 < top.0 && top.1 > chart.3);
            } else if w >= 660 && h >= 910 {
                assert!(top.1 > outbound.3 && top.0 == current.0);
            }
            app.set_home(HomeModel {
                phase: 3,
                ..Default::default()
            });
            assert_eq!(first, layout(w, h, 1.), "state must not reflow the grid");
            app.set_home(HomeModel {
                phase: 1,
                ..Default::default()
            });
        }
        app.set_language(4);
        let rtl = layout(912, 412, 1.);
        assert!(rtl[0].0 > rtl[2].2 && rtl[2].0 > rtl[3].2);
    }

    #[test]
    fn mobile_rank_starts_at_the_top_and_only_uses_the_rows_that_fit() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};
        let app = set_up(1, 1120);
        app.window().set_size(PhysicalSize::new(1120, 840));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            text_scale: 1.,
            ..Default::default()
        });
        binding::set_mobile_home_layout(
            &app,
            MobileHomeGeometry::Continuous(Rect {
                x: 0.,
                y: 0.,
                width: 1120.,
                height: 840.,
            }),
            1.,
        )
        .unwrap();
        let mut origin = None;
        for count in [1, 4, 6, 50, 1] {
            app.set_home_details(HomeDetails {
                analysis: HomeAnalysisCopy {
                    search_hosts: "Find hosts".into(),
                    hosts_count: count,
                    hosts_more: "Show full list".into(),
                    ..Default::default()
                },
                host_traffic: PageData {
                    status: PageStatus::Ready,
                    rows: slint::ModelRc::new(slint::VecModel::from(
                        (1..=count)
                            .map(|n| PageRow {
                                title: format!("host-{n}.example").into(),
                                ..Default::default()
                            })
                            .collect::<Vec<_>>(),
                    )),
                    ..Default::default()
                },
                ..Default::default()
            });
            mock_elapsed_time(0);
            let first = labeled(&app, "host-1.example").absolute_position();
            assert_eq!(*origin.get_or_insert(first), first);
            let last_shown = labeled(&app, &format!("host-{}.example", count.min(6)));
            assert!(last_shown.absolute_position().y >= first.y);
            assert!(last_shown.absolute_position().y + last_shown.size().height <= 840.);
            if count == 50 {
                assert!(ElementQuery::from_root(&app)
                    .match_accessible_label("host-50.example")
                    .find_first()
                    .is_none());
                let more = buttons(&app).into_iter().find(|b| {
                    b.accessible_label()
                        .is_some_and(|v| v.contains("Show full list"))
                });
                assert!(more.is_some());
            }
        }
    }

    #[test]
    fn tabletop_scroll_reaches_the_status_area_and_keeps_actions_below_the_fold() {
        use i_slint_backend_testing::testing_backend::mock_elapsed_time;
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};

        let app = set_up(1, 892);
        app.window().set_size(PhysicalSize::new(892, 880));
        app.set_viewport(ApplicationViewport {
            mobile: true,
            tabletop: true,
            text_scale: 1.,
            force_single_column: true,
            ..Default::default()
        });
        app.set_mobile_navigation(MobileNavigation {
            top_fade: ui_box(0., 0., 892., 70.),
            ..Default::default()
        });
        app.set_tabletop_action_pane(ui_box(12., 450., 868., 370.));
        app.set_home_details(HomeDetails {
            analysis: HomeAnalysisCopy {
                close: "Close detail".into(),
                search_hosts: "Find a host".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        binding::set_mobile_home_layout(
            &app,
            MobileHomeGeometry::Continuous(Rect {
                x: 0.,
                y: 46.,
                width: 892.,
                height: 384.,
            }),
            1.,
        )
        .unwrap();
        mock_elapsed_time(0);
        let scroll = ElementHandle::find_by_element_id(&app, "MobileHomeLane::cards-scroll")
            .next()
            .expect("upper pane");
        assert_eq!(scroll.absolute_position().y, 0.);
        assert_eq!(scroll.size().height, 430.);
        let current = labeled(&app, "Current connection");
        assert!(current.absolute_position().y >= 46.);
        let network = ElementHandle::find_by_element_id(&app, "MobileHomeLane::network-block")
            .next()
            .expect("network check stays below current connection");
        assert!(network.size().height > 0. && network.absolute_position().y < 430.);
        let swipe = |dy| {
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(345., 195.),
                delta_x: 0.,
                delta_y: dy,
            })
        };
        swipe(-40.);
        assert!(current.absolute_position().y < 46.);
        swipe(-1500.);
        let open = labeled(&app, "Find a host");
        let top = open.absolute_position().y;
        assert!(top >= 0. && top + open.size().height <= 430.);
        open.invoke_accessible_default_action();
        mock_elapsed_time(0);
        let close = labeled(&app, "Close detail");
        assert!(close.absolute_position().y >= 450.);
        assert_eq!(top, open.absolute_position().y);
        assert!(app.invoke_application_back());
        assert_eq!(app.get_page(), ApplicationPage::Home);
    }

    #[test]
    fn mobile_home_breakdown_keeps_keyboard_focus_when_the_opening_lane_resizes() {
        use i_slint_backend_testing::AccessibleRole;
        use polaris_application_ui::{home_adaptive::MobileHomeGeometry, mobile_chrome::Rect};
        use slint::Model;

        let app = set_up(1, 720);
        app.set_viewport(ApplicationViewport {
            mobile: true,
            force_single_column: true,
            ..Default::default()
        });
        let pane = |x, height| Rect {
            x,
            y: 16.0,
            width: 330.0,
            height,
        };
        let resize_lanes = |height| {
            binding::set_mobile_home_layout(
                &app,
                MobileHomeGeometry::Book {
                    panes: [pane(14.0, height), pane(370.0, height)],
                    qualified_outer_tracks: true,
                },
                1.0,
            )
            .unwrap();
            i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        };
        resize_lanes(440.0);
        app.set_home_details(HomeDetails {
            analysis: HomeAnalysisCopy {
                close: "Close".into(),
                search_hosts: "Search hosts".into(),
                hosts_more: "View All (6)".into(),
                hosts_count: 6,
                ..Default::default()
            },
            host_traffic: PageData {
                status: PageStatus::Ready,
                rows: slint::ModelRc::new(slint::VecModel::from(
                    (1..=6)
                        .map(|index| PageRow {
                            title: format!("host-{index}.example").into(),
                            value: "10 B".into(),
                            ..Default::default()
                        })
                        .collect::<Vec<_>>(),
                )),
                ..Default::default()
            },
            ..Default::default()
        });

        let host_field = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::TextInput)
                .match_accessible_label("Search hosts")
                .find_first()
        };
        let ranking_button = || {
            ElementQuery::from_root(&app)
                .match_accessible_role(AccessibleRole::Button)
                .match_predicate(|item| {
                    item.accessible_label()
                        .is_some_and(|v| v.starts_with("Search hosts"))
                })
                .find_first()
                .expect("ranking search action")
        };
        ranking_button().invoke_accessible_default_action();
        assert!(host_field().is_some());
        labeled(&app, "Close").invoke_accessible_default_action();
        assert!(host_field().is_none());

        let scroll_trailing = |portion: f32| {
            let lane = app.get_mobile_home_layout().lanes.row_data(1).unwrap();
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(
                    lane.x + lane.width / 2.0,
                    lane.y + lane.height / 2.0,
                ),
                delta_x: 0.0,
                delta_y: portion * lane.height,
            });
        };
        let open_ranking = || {
            // Returning from the host search retains the shared page offset.
            scroll_trailing(2.);
            let left_card = labeled(&app, "Current connection");
            let left_y = left_card.absolute_position().y;
            scroll_trailing(-0.5);
            // A scroll on the trailing screen moves both lanes, without moving a card across the hinge.
            assert!(left_card.absolute_position().y < left_y);
            assert!(left_card.absolute_position().x + left_card.size().width <= 344.);
            let open = ranking_button();
            assert!(open.absolute_position().x >= 370.0);
            open.invoke_accessible_default_action();
        };
        open_ranking();
        let dismiss = labeled(&app, "Close");
        let x = dismiss.absolute_position().x;
        assert!(x >= 370.0 && x + dismiss.size().width <= 700.0);

        let type_key = |text: slint::SharedString| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        host_field()
            .expect("ranking search field")
            .mock_single_click(PointerEventButton::Left);
        type_key("a".into());
        assert_eq!(app.get_home_host_query(), "a");

        resize_lanes(240.0);
        assert_eq!(
            app.get_mobile_home_layout()
                .lanes
                .row_data(1)
                .unwrap()
                .height,
            240.0,
        );
        let search = host_field().expect("ranking search survives keyboard resize");
        assert!(search.absolute_position().x >= 370.0);
        type_key("b".into());
        assert_eq!(app.get_home_host_query(), "ab");

        assert!(app.invoke_application_back());
        assert_eq!(app.get_page(), ApplicationPage::Home);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Close")
            .find_first()
            .is_none());

        assert!(app.get_home_host_query().is_empty());
        // Closing the search dismisses the IME and restores the available height.
        resize_lanes(440.0);
        open_ranking();
        labeled(&app, "Close");
        assert!(host_field().is_some());
        app.set_viewport(ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        binding::set_mobile_home_layout(
            &app,
            MobileHomeGeometry::Continuous(pane(14.0, 440.0)),
            1.0,
        )
        .unwrap();
        i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
        assert!(ElementQuery::from_root(&app)
            .match_accessible_label("Close")
            .find_first()
            .is_none());
        // Closing the ranking also clears its filter. No hidden query can
        // restrict the home card or consume a second back gesture.
        assert!(app.get_home_host_query().is_empty());
        assert!(host_field().is_none());
    }
}
