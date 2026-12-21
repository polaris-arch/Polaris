// The product-facing component lives in design-system/mobile-chrome.slint.
// This isolated consumer runs the actual Rust-to-Slint path without a host.
#[cfg(test)]
mod tests {
    use i_slint_backend_testing::ElementHandle;
    use polaris_application_ui::mobile_chrome::{
        self, BackdropEvidence, BackingOwner, ChromeBacking, DockEdge, GeometryError,
        NavigationInput, NavigationPlan, Rect, Transparency, UnmountedNavigation,
    };
    use slint::{
        platform::{Key, PointerEventButton, WindowEvent},
        ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, SharedString, VecModel,
    };
    use std::{cell::RefCell, rc::Rc, time::Duration};

    slint::include_modules!();

    const DESTINATIONS: [MobileDestination; 5] = [
        MobileDestination::Home,
        MobileDestination::Nodes,
        MobileDestination::Rules,
        MobileDestination::Connections,
        MobileDestination::Settings,
    ];

    fn slint_box(rect: Rect) -> ChromeBox {
        ChromeBox {
            x: rect.x,
            y: rect.y,
            w: rect.width,
            h: rect.height,
        }
    }

    fn valid(rect: Rect) -> bool {
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;
        [rect.x, rect.y, right, bottom]
            .into_iter()
            .all(f32::is_finite)
            && right > rect.x
            && bottom > rect.y
    }

    fn project(
        app: &MobileChromeProbe,
        geometry: NavigationInput,
        labels: [SharedString; 5],
        fab: Option<(Rect, SharedString)>,
        transparency: Transparency,
    ) -> Result<(), GeometryError> {
        // Clear prior controls first; missing/malformed measurements must not
        // leave active targets behind on a new surface.
        app.set_mounted(false);
        let (tabs, active) = match &geometry {
            NavigationInput::AppOwned { tabs, active, .. } => (*tabs, *active),
            NavigationInput::Unmounted(_) => return Ok(()),
        };
        let NavigationPlan::AppOwned {
            dock,
            marker,
            glyph_size,
            ..
        } = mobile_chrome::navigation(geometry)?
        else {
            unreachable!()
        };
        let backing = mobile_chrome::chrome_backing(
            BackingOwner::App,
            BackdropEvidence::UnsupportedOrUnknown,
            transparency,
        );
        // This foreground owns no renderer backdrop. Native UIKit never
        // enters this path; retain the caller's opaque current-token ink.
        assert_eq!(backing, ChromeBacking::SolidCurrentToken);
        let launcher = fab
            .filter(|(r, _)| valid(*r))
            .map(|(r, label)| MobileLauncher {
                target: slint_box(r),
                label,
                ..Default::default()
            })
            .unwrap_or_default();
        let model = tabs
            .into_iter()
            .zip(labels)
            .enumerate()
            .filter_map(|(i, (rect, label))| {
                Some(MobileTab {
                    destination: DESTINATIONS[i],
                    label,
                    target: slint_box(rect?),
                    selected: active == Some(i),
                })
            })
            .collect::<Vec<_>>();
        app.set_dock(slint_box(dock));
        app.set_marker(marker.map(slint_box).unwrap_or_default());
        app.set_glyph_size(f32::from(glyph_size.unwrap_or(0)));
        app.set_tabs(ModelRc::from(Rc::new(VecModel::from(model))));
        app.set_launcher(launcher);
        app.set_mounted(true);
        Ok(())
    }

    fn app() -> MobileChromeProbe {
        i_slint_backend_testing::init_no_event_loop();
        let app = MobileChromeProbe::new().unwrap();
        app.window().set_size(PhysicalSize::new(390, 760));
        app.show().unwrap();
        let src = include_str!("../../../../ui/src/i18n/locales/zh-CN.json");
        let label = src
            .split_once("\"primaryNav\"")
            .unwrap()
            .1
            .split('"')
            .nth(1)
            .unwrap();
        app.set_nav_label(label.into());
        app
    }

    fn labels() -> [SharedString; 5] {
        // Load the actual source labels; no new locale table or desktop
        // substitutions. The Web file uses simple JSON strings on these rows.
        let src = include_str!("../../../../ui/src/i18n/locales/zh-CN.json");
        let rows = src
            .split_once("\"mobileNav\"")
            .unwrap()
            .1
            .split('}')
            .next()
            .unwrap();
        ["home", "nodes", "rules", "connections", "settings"].map(|id| {
            rows.split_once(&format!("\"{id}\""))
                .unwrap()
                .1
                .split('"')
                .nth(1)
                .unwrap()
                .into()
        })
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn geometry(edge: DockEdge, active: Option<usize>) -> NavigationInput {
        let dock = match edge {
            DockEdge::Bottom => rect(66., 693., 248., 52.),
            DockEdge::Left => rect(8., 172., 52., 248.),
            DockEdge::Right => rect(330., 172., 52., 248.),
        };
        let tabs = std::array::from_fn(|i| {
            Some(match edge {
                DockEdge::Bottom => rect(dock.x + 4. + 48. * i as f32, dock.y + 2., 48., 48.),
                _ => rect(dock.x + 2., dock.y + 4. + 48. * i as f32, 48., 48.),
            })
        });
        NavigationInput::AppOwned {
            edge,
            dock,
            tabs,
            active,
        }
    }

    fn fab() -> Option<(Rect, SharedString)> {
        let src = include_str!("../../../../ui/src/i18n/locales/zh-CN.json");
        let label = src
            .split_once("\"expandActions\"")
            .unwrap()
            .1
            .split('"')
            .nth(1)
            .unwrap();
        Some((rect(326., 693., 52., 52.), label.into()))
    }

    fn by_label(app: &MobileChromeProbe, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(app, label).next()
    }

    fn handle_rect(element: ElementHandle) -> (f32, f32, f32, f32) {
        let p = element.absolute_position();
        let s = element.size();
        (p.x, p.y, s.width, s.height)
    }

    fn mount(app: &MobileChromeProbe, edge: DockEdge, active: usize) {
        project(
            app,
            geometry(edge, Some(active)),
            labels(),
            fab(),
            Transparency::ReducedOrUnknown,
        )
        .unwrap();
    }

    #[test]
    fn app_destinations_and_glyphs_do_not_drift() {
        let entry = include_str!("../../../../ui/src/mobile/destinations.ts");
        let mut entries = entry.split_once("export const DESTINATIONS").unwrap().1;
        let icons = include_str!("../../../../ui/src/components/Icons.tsx");
        let fab = include_str!("../../../../ui/src/shared/FloatingActions.tsx");
        let rules = icons
            .split_once("const rulesPath = '")
            .unwrap()
            .1
            .split('\'')
            .next()
            .unwrap();
        for (key, source, name, asset) in [
            (
                "home",
                icons,
                "NavHomeIcon",
                include_str!("../../design-system/mobile-glyphs/home.svg"),
            ),
            (
                "nodes",
                icons,
                "NavNodesIcon",
                include_str!("../../design-system/mobile-glyphs/nodes.svg"),
            ),
            (
                "rules",
                icons,
                "NavRulesIcon",
                include_str!("../../design-system/mobile-glyphs/rules.svg"),
            ),
            (
                "connections",
                icons,
                "NavConnectionsIcon",
                include_str!("../../design-system/mobile-glyphs/connections.svg"),
            ),
            (
                "settings",
                icons,
                "NavSettingsIcon",
                include_str!("../../design-system/mobile-glyphs/settings.svg"),
            ),
            (
                "",
                fab,
                "FloatingActionsMoreIcon",
                include_str!("../../design-system/mobile-glyphs/more.svg"),
            ),
        ] {
            if !key.is_empty() {
                entries = entries
                    .split_once(&format!("{{ id: '{key}', labelKey: 'mobileNav.{key}' }}"))
                    .unwrap()
                    .1;
            }
            let svg = source
                .split_once(name)
                .unwrap()
                .1
                .split_once("<svg")
                .unwrap()
                .1;
            let (header, body) = svg.split_once('>').unwrap();
            assert!(header.contains("strokeWidth={1.8}"));
            let body = body
                .split_once("</svg>")
                .unwrap()
                .0
                .lines()
                .map(str::trim)
                .collect::<String>()
                .replace("{rulesPath}", &format!("\"{rules}\""));
            let (header, actual) = asset.split_once('>').unwrap();
            assert!(header.contains("stroke-width=\"1.8\""));
            assert_eq!(
                actual.split_once("</svg>").unwrap().0,
                body,
                "glyph changed: {name}"
            );
        }
    }

    #[test]
    fn owner_measured_boxes_are_preserved_on_bottom_left_and_right() {
        let app = app();
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            mount(&app, edge, 3);
            let NavigationInput::AppOwned { tabs, .. } = geometry(edge, Some(3)) else {
                unreachable!()
            };
            for (label, target) in labels().into_iter().zip(tabs) {
                let r = target.unwrap();
                assert_eq!(
                    handle_rect(by_label(&app, label.as_str()).unwrap()),
                    (r.x, r.y, r.width, r.height)
                );
            }
            assert_eq!(app.get_glyph_size(), 24.);
            let marker = app.get_marker();
            let selected = tabs[3].unwrap();
            assert_eq!(
                (marker.x, marker.y, marker.w, marker.h),
                (selected.x + 2., selected.y + 2., 44., 44.)
            );
        }
    }

    #[test]
    fn tab_clicks_reselect_and_fab_emit_owner_intents_without_changing_local_selection() {
        let app = app();
        mount(&app, DockEdge::Bottom, 0);
        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        app.on_select(move |d| sink.borrow_mut().push(Some(d)));
        let sink = received.clone();
        app.on_launch(move || sink.borrow_mut().push(None));
        let click = |label: &str| {
            by_label(&app, label)
                .unwrap()
                .mock_single_click(PointerEventButton::Left)
        };
        let labels = labels();
        click(labels[0].as_str());
        click(labels[3].as_str());
        click(fab().unwrap().1.as_str());
        let got = received.borrow();
        assert!(matches!(
            got.as_slice(),
            [
                Some(MobileDestination::Home),
                Some(MobileDestination::Connections),
                None
            ]
        ));
        assert_eq!(app.get_marker().x, 72.);
        mount(&app, DockEdge::Bottom, 3);
        assert_eq!(app.get_marker().x, 216.);
    }

    #[test]
    fn keyboard_and_accessibility_report_the_same_owner_selected_tab() {
        let app = app();
        mount(&app, DockEdge::Bottom, 0);
        let names = labels();
        let home = by_label(&app, names[0].as_str()).unwrap();
        let rules = by_label(&app, names[2].as_str()).unwrap();
        assert_eq!(home.accessible_item_selected(), Some(true));
        assert_eq!(rules.accessible_item_selected(), Some(false));

        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        app.on_select(move |d| sink.borrow_mut().push(d));
        rules.mock_single_click(PointerEventButton::Left);
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        home.invoke_accessible_default_action();
        assert!(matches!(
            received.borrow().as_slice(),
            [
                MobileDestination::Rules,
                MobileDestination::Rules,
                MobileDestination::Home
            ]
        ));
        assert_eq!(home.accessible_item_selected(), Some(true));
        assert_eq!(rules.accessible_item_selected(), Some(false));
    }

    #[test]
    fn scrolling_under_the_foreground_moves_content_not_controls_or_status() {
        let app = app();
        mount(&app, DockEdge::Right, 0);
        let home = labels()[0].clone();
        let before = handle_rect(by_label(&app, home.as_str()).unwrap());
        let launcher = fab().unwrap().1;
        let before_fab = handle_rect(by_label(&app, launcher.as_str()).unwrap());
        let status = handle_rect(by_label(&app, "Status boundary").unwrap());
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(130., 240.),
            delta_x: 0.,
            delta_y: -120.,
        });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(250));
        assert!(app.get_content_y() < 0.);
        assert_eq!(handle_rect(by_label(&app, home.as_str()).unwrap()), before);
        assert_eq!(
            handle_rect(by_label(&app, launcher.as_str()).unwrap()),
            before_fab
        );
        assert_eq!(
            handle_rect(by_label(&app, "Status boundary").unwrap()),
            status
        );
    }

    #[test]
    fn uikit_hidden_and_malformed_snapshots_never_leave_stale_click_targets() {
        let app = app();
        let home = labels()[0].clone();
        let launcher = fab().unwrap().1;
        for owner in [UnmountedNavigation::UIKitOwned, UnmountedNavigation::Hidden] {
            mount(&app, DockEdge::Left, 0);
            project(
                &app,
                NavigationInput::Unmounted(owner),
                labels(),
                fab(),
                Transparency::Allowed,
            )
            .unwrap();
            assert!(by_label(&app, home.as_str()).is_none());
            assert!(by_label(&app, launcher.as_str()).is_none());
        }
        mount(&app, DockEdge::Left, 0);
        let NavigationInput::AppOwned {
            edge,
            dock,
            mut tabs,
            active,
        } = geometry(DockEdge::Left, Some(0))
        else {
            unreachable!()
        };
        tabs[0] = Some(rect(175., 19., 45., 45.));
        assert_eq!(
            project(
                &app,
                NavigationInput::AppOwned {
                    edge,
                    dock,
                    tabs,
                    active
                },
                labels(),
                fab(),
                Transparency::Allowed
            ),
            Err(GeometryError::TabOutsideDock)
        );
        assert!(by_label(&app, home.as_str()).is_none());
        assert!(by_label(&app, launcher.as_str()).is_none());
    }
}
