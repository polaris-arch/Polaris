use super::*;

const fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn bottom_marker_and_all_glyphs_follow_actual_tap_box_measurements() {
    let dock = rect(12.0, 740.0, 366.0, 60.0);
    let tabs = [
        Some(rect(30.0, 745.0, 48.0, 48.0)),
        Some(rect(94.0, 746.0, 58.0, 46.0)),
        Some(rect(166.0, 742.0, 57.0, 53.0)),
        Some(rect(235.0, 746.0, 52.0, 46.0)),
        Some(rect(300.0, 747.0, 45.0, 40.0)),
    ];
    assert_eq!(
        navigation(NavigationInput::AppOwned {
            edge: DockEdge::Bottom,
            dock,
            tabs,
            active: Some(2),
        }),
        Ok(NavigationPlan::AppOwned {
            edge: DockEdge::Bottom,
            dock,
            marker: Some(rect(170.0, 744.0, 49.0, 49.0)),
            glyph_size: Some(20),
        })
    );
}

#[test]
fn bottom_companion_reserves_the_trailing_slot_inside_the_lower_pane() {
    let (portrait, centered) = bottom_dock(rect(0.0, 62.0, 412.0, 738.0), true, 0.0);
    assert_eq!(portrait, rect(8.0, 62.0, 396.0, 738.0));
    assert_eq!(centered, rect(82.0, 748.0, 248.0, 52.0));
    let targets = dock_targets(DockEdge::Bottom, centered, false);
    assert_eq!(targets[0].unwrap().x, 90.0);
    assert_eq!(targets[4].unwrap().right(), 322.0);
    assert!(targets
        .iter()
        .flatten()
        .all(|r| { r.y == 752.0 && r.height == NAVIGATION_TAP && r.width >= NAVIGATION_TAP }));
    assert_eq!(
        dock_targets(DockEdge::Bottom, centered, true)[0],
        targets[4]
    );
    let (size, y, left) = if cfg!(target_os = "ios") {
        (52.0, 748.0, 22.0)
    } else {
        (48.0, 750.0, 26.0)
    };
    for (rtl, button_x) in [(false, 338.0), (true, left)] {
        let pair = companion_dock(DockEdge::Bottom, portrait, centered, rtl).unwrap();
        assert_eq!(pair, (centered, rect(button_x, y, size, size)));
        let (bounds, dock) = bottom_dock(rect(0.0, 0.0, 320.0, 600.0), true, 0.0);
        let (tabs, button) = companion_dock(DockEdge::Bottom, bounds, dock, rtl).unwrap();
        assert_eq!(tabs.width, 248.0);
        assert_eq!(button.width, size);
        assert_eq!(button.y + size / 2.0, dock.y + dock.height / 2.0);
        assert_eq!(
            if rtl {
                tabs.x - button.right()
            } else {
                button.x - tabs.right()
            },
            8.0
        );
    }
    let (wide, centered) = bottom_dock(rect(52.0, 52.0, 831.0, 776.0), false, 0.0);
    assert_eq!((centered.width, centered.height), (500., 52.));
    for rtl in [false, true] {
        let (tabs, action) = companion_dock(DockEdge::Bottom, wide, centered, rtl).unwrap();
        assert_eq!(action.height, bottom_launcher_size(52.));
        assert_eq!(tabs.y + tabs.height / 2., action.y + action.height / 2.);
        assert!(tabs.right() <= action.x || action.right() <= tabs.x);
    }
    let pane = rect(16.0, 288.0, 292.0, 150.0);
    let normal = rect(16.0, 366.0, 292.0, 64.0);
    for (rtl, expected_dock_x, expected_launcher_x, expected_first_x) in
        [(false, 16.0, 244.0, 16.0), (true, 88.0, 16.0, 264.0)]
    {
        let (compact, launcher) = companion_dock(DockEdge::Bottom, pane, normal, rtl).unwrap();
        assert_eq!(compact, rect(expected_dock_x, 366.0, 220.0, 64.0));
        assert_eq!(launcher, rect(expected_launcher_x, 366.0, 64.0, 64.0));
        let tabs = dock_targets(DockEdge::Bottom, compact, rtl);
        assert_eq!(tabs[0], Some(rect(expected_first_x, 366.0, 44.0, 64.0)));
        assert!(tabs.iter().flatten().all(|target| {
            target.width >= NAVIGATION_TAP
                && target.height >= NAVIGATION_TAP
                && pane.contains(*target)
        }));
        assert!(companion_dock(
            DockEdge::Bottom,
            Rect {
                width: 291.0,
                ..pane
            },
            Rect {
                width: 291.0,
                ..normal
            },
            rtl,
        )
        .is_none());
    }
}

#[test]
fn side_companion_holds_five_targets_above_the_safe_bottom_margin() {
    let pane = rect(12.0, 20.0, 320.0, 300.0);
    for (edge, x) in [(DockEdge::Left, 12.0), (DockEdge::Right, 268.0)] {
        let normal = rect(x, 20.0, 64.0, 292.0);
        let (compact, launcher) = companion_dock(edge, pane, normal, true).unwrap();
        assert_eq!(compact, rect(x, 92.0, 64.0, 220.0));
        assert_eq!(launcher, rect(x, 20.0, 64.0, 64.0));
        let tabs = dock_targets(edge, compact, true);
        assert_eq!(tabs[0], Some(rect(x, 92.0, 64.0, 44.0)));
        assert!(tabs.iter().flatten().all(|target| {
            target.width >= NAVIGATION_TAP
                && target.height >= NAVIGATION_TAP
                && pane.contains(*target)
        }));
        assert!(companion_dock(
            edge,
            Rect {
                height: 299.0,
                ..pane
            },
            Rect {
                height: 291.0,
                ..normal
            },
            true,
        )
        .is_none());
    }
}

#[test]
fn tall_side_capsule_centers_the_tab_group_and_selection_ring() {
    let dock = rect(812., 20., 54., 264.);
    for edge in [DockEdge::Right, DockEdge::Left] {
        let tabs = dock_targets(edge, dock, false);
        assert_eq!(tabs[0], Some(rect(812., 28., 54., 48.)));
        assert_eq!(tabs[4], Some(rect(812., 228., 54., 48.)));
        let plan = navigation(NavigationInput::AppOwned {
            edge,
            dock,
            tabs,
            active: Some(0),
        })
        .unwrap();
        assert_eq!(
            plan,
            NavigationPlan::AppOwned {
                edge,
                dock,
                marker: Some(rect(817., 30., 44., 44.)),
                glyph_size: Some(24),
            }
        );
    }
}

#[test]
fn ios_landscape_uses_the_physical_safe_edge_and_keeps_a_separate_launcher() {
    let safe = rect(62.0, 12.0, 832.0, 407.0);
    for (edge, expected_x, reading_x) in [
        (DockEdge::Left, 78.0, 142.0),
        (DockEdge::Right, 830.0, 62.0),
    ] {
        let (reading, normal) = ios_side_dock(safe, edge).unwrap();
        assert_eq!(reading, rect(reading_x, 12.0, 752.0, 407.0));
        assert_eq!(normal, rect(expected_x, 163.0, 48.0, 256.0));
        for rtl in [false, true] {
            let (compact, launcher) = companion_dock(edge, safe, normal, rtl).unwrap();
            assert_eq!(compact, normal);
            assert_eq!(launcher, rect(expected_x, 107.0, 48.0, 48.0));
            for (index, tab) in dock_targets(edge, compact, rtl).into_iter().enumerate() {
                let tab = tab.unwrap();
                assert!(safe.contains(tab));
                assert_eq!(tab.x, expected_x);
                assert_eq!(tab.y, 163.0 + index as f32 * 52.0);
                assert_eq!(tab.height, 48.0);
            }
        }
    }
    let small = rect(0., 0., 384., 320.);
    let (reading, _) = ios_side_dock(small, DockEdge::Right).unwrap();
    assert_eq!(reading.width, 320.);
    // A short floating iPad window still keeps its rail to the right.
    let narrow = rect(0., 0., 350., 320.);
    let (reading, dock) = ios_side_dock(narrow, DockEdge::Right).unwrap();
    assert_eq!(reading.width, 286.);
    assert!(dock_targets(DockEdge::Right, dock, false)
        .into_iter()
        .all(|tab| {
            let tab = tab.unwrap();
            narrow.contains(tab) && tab.x >= reading.right() && tab.height >= NAVIGATION_TAP
        }));
    // A docked keyboard can take the available height without rotating the window.
    let short = rect(safe.x, safe.y, safe.width, 210.0);
    assert_eq!(ios_side_dock(short, DockEdge::Left), None);
}

#[test]
fn preserves_both_resolved_physical_rails_without_mirroring_or_reselecting() {
    for (edge, x) in [(DockEdge::Left, 12.0), (DockEdge::Right, 772.0)] {
        let dock = rect(x, 16.0, 52.0, 370.0);
        let tabs = [
            Some(rect(x + 1.0, 84.0, 50.0, 60.0)),
            None,
            None,
            None,
            None,
        ];
        assert_eq!(
            navigation(NavigationInput::AppOwned {
                edge,
                dock,
                tabs,
                active: Some(0),
            }),
            Ok(NavigationPlan::AppOwned {
                edge,
                dock,
                marker: Some(rect(x + 3.0, 91.0, 46.0, 46.0)),
                glyph_size: Some(25),
            })
        );
    }
}

#[test]
fn native_hidden_and_unmeasured_chrome_do_not_make_app_markers() {
    for state in [UnmountedNavigation::Hidden, UnmountedNavigation::UIKitOwned] {
        assert_eq!(
            navigation(NavigationInput::Unmounted(state)),
            Ok(NavigationPlan::Unmounted(state))
        );
    }
    let dock = rect(10.0, 20.0, 60.0, 350.0);
    assert_eq!(
        navigation(NavigationInput::AppOwned {
            edge: DockEdge::Right,
            dock,
            tabs: [None; 5],
            active: Some(0),
        }),
        Ok(NavigationPlan::AppOwned {
            edge: DockEdge::Right,
            dock,
            marker: None,
            glyph_size: None,
        })
    );
}

#[test]
fn malformed_frames_and_unknown_slot_do_not_create_a_nav_projection() {
    let dock = rect(0.0, 300.0, 380.0, 52.0);
    let input = |d, tab, active| NavigationInput::AppOwned {
        edge: DockEdge::Bottom,
        dock: d,
        tabs: [tab, None, None, None, None],
        active,
    };
    assert_eq!(
        navigation(input(rect(0.0, f32::INFINITY, 10.0, 20.0), None, None)),
        Err(GeometryError::InvalidRect)
    );
    assert_eq!(
        navigation(input(dock, Some(rect(360.0, 300.0, 30.0, 48.0)), Some(0))),
        Err(GeometryError::TabOutsideDock)
    );
    assert_eq!(
        navigation(input(dock, None, Some(5))),
        Err(GeometryError::UnmappedTab)
    );
}

#[test]
fn only_measured_vertical_underlap_produces_a_content_strip() {
    let page = rect(20.0, 56.0, 390.0, 600.0);
    let bands = content_fades(
        page,
        VerticalUnderlays {
            top: Some(rect(8.0, 0.0, 404.0, 80.0)),
            bottom: Some(rect(24.0, 630.0, 380.0, 60.0)),
        },
    )
    .unwrap();
    assert_eq!(
        bands,
        [
            Some(ContentFade {
                from_edge: VerticalEdge::Top,
                strip: rect(20.0, 56.0, 390.0, 48.0)
            }),
            Some(ContentFade {
                from_edge: VerticalEdge::Bottom,
                strip: rect(24.0, 618.0, 380.0, 38.0)
            }),
        ]
    );
}

#[test]
fn docked_content_does_not_fade_when_it_just_touches_chrome() {
    let page = rect(0.0, 46.0, 390.0, 700.0);
    assert_eq!(
        content_fades(
            page,
            VerticalUnderlays {
                top: Some(rect(0.0, 0.0, 390.0, 46.0)),
                bottom: Some(rect(0.0, 746.0, 390.0, 64.0)),
            }
        ),
        Ok([None, None])
    );
    assert_eq!(
        content_fades(page, VerticalUnderlays::default()),
        Ok([None, None])
    );
}

#[test]
fn a_side_rail_or_internal_overlay_does_not_pretend_to_be_an_edge_cover() {
    let pane = rect(82.0, 14.0, 360.0, 450.0); // Host already resolved rail and pane.
    assert_eq!(
        content_fades(
            pane,
            VerticalUnderlays {
                top: Some(rect(12.0, 12.0, 60.0, 454.0)),
                bottom: Some(rect(330.0, 368.0, 65.0, 64.0)),
            }
        ),
        Ok([None, None])
    );
    assert_eq!(
        content_fades(
            pane,
            VerticalUnderlays {
                top: Some(rect(780.0, 0.0, 320.0, 44.0)), // Opposite fold pane.
                bottom: None,
            }
        ),
        Ok([None, None])
    );
}

#[test]
fn short_fades_have_bounded_depth_and_never_cross_the_pane_or_eat_content() {
    let page = rect(100.0, 20.0, 360.0, 335.0);
    let bands = content_fades(
        page,
        VerticalUnderlays {
            top: Some(rect(0.0, 0.0, 1100.0, 120.0)),
            bottom: Some(rect(0.0, 250.0, 1100.0, 130.0)),
        },
    )
    .unwrap();
    let [Some(top), Some(bottom)] = bands else {
        panic!("missing measured fades")
    };
    assert_eq!(top.strip, rect(100.0, 20.0, 360.0, 53.0));
    assert_eq!(bottom.strip, rect(100.0, 295.0, 360.0, 60.0));
    assert!(top.strip.bottom() < bottom.strip.y);
    assert_eq!(
        content_fades(
            page,
            VerticalUnderlays {
                top: Some(rect(0.0, 5.0, 99.0, f32::NAN)),
                bottom: None,
            }
        ),
        Err(GeometryError::InvalidRect)
    );
}

#[test]
fn mobile_backplate_keeps_uikit_and_requires_real_backdrop_plus_permission() {
    use BackdropEvidence::*;
    use BackingOwner::*;
    use ChromeBacking::*;
    use Transparency::*;
    for evidence in [Supported, UnsupportedOrUnknown] {
        for access in [Allowed, ReducedOrUnknown] {
            assert_eq!(chrome_backing(UIKit, evidence, access), ManagedByUIKit);
            assert_eq!(
                chrome_backing(App, evidence, access),
                if evidence == Supported && access == Allowed {
                    RealBackdrop
                } else {
                    SolidCurrentToken
                }
            );
        }
    }
}
