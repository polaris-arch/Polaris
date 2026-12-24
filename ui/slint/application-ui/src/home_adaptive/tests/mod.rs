use super::{Arrangement::*, Card::*, Geometry::*, *};

fn area(inline: f32, block: f32) -> SafeArea {
    SafeArea { inline, block }
}
fn pane(id: u8, inline: f32, block: f32) -> SafePane {
    SafePane {
        id,
        area: area(inline, block),
    }
}
fn lanes(geometry: Geometry, arrangement: Arrangement) -> (Vec<Lane>, bool) {
    ready(plan(geometry, 16.0, 10.0, arrangement).unwrap())
}
fn ready(input: Plan) -> (Vec<Lane>, bool) {
    match input {
        Plan::Ready { lanes, short } => {
            let mut cards = lanes
                .iter()
                .flat_map(|l| l.cards.clone())
                .collect::<Vec<_>>();
            cards.sort_unstable();
            assert_eq!(cards, READING_ORDER, "every real card occurs exactly once");
            assert!(lanes
                .iter()
                .all(|lane| lane.cards.windows(2).all(|pair| pair[0] < pair[1])));
            (lanes, short)
        }
        _ => panic!("expected confirmed safe layout"),
    }
}
fn ids(lanes: &[Lane]) -> Vec<u8> {
    lanes
        .iter()
        .map(|l| match l.placement {
            Placement::Pane { id } => id,
            _ => panic!("expected native pane identity"),
        })
        .collect()
}

#[test]
fn normal_portrait_preserves_the_full_canonical_order() {
    let (rows, short) = lanes(Continuous(area(390.0, 780.0)), ActiveOrRetained);
    assert!(!short);
    assert_eq!(rows[0].cards, READING_ORDER);
}

#[test]
fn width_means_usable_content_and_two_lane_threshold_is_font_relative() {
    assert_eq!(lanes(Continuous(area(529.9, 785.0)), Inactive).0.len(), 1);
    assert_eq!(lanes(Continuous(area(530.0, 785.0)), Inactive).0.len(), 2);
    let input = plan(Continuous(area(620.0, 740.0)), 20.0, 10.0, Inactive).unwrap();
    assert_eq!(ready(input).0.len(), 1); // 650 + actual gap required.
}

#[test]
fn short_landscape_reuses_existing_detail_cards_to_fill_lanes() {
    let geometry = Continuous(area(720.0, 335.0));
    let (rows, short) = lanes(geometry, Inactive);
    assert!(short);
    assert_eq!(rows[0].cards, [Current, UnlockDetection, RuleHits]);
    assert_eq!(
        rows[1].cards,
        [TrafficChart, TrafficComposition, HostTrafficTop]
    );
    let (rows, _) = lanes(geometry, ActiveOrRetained);
    assert_eq!(
        rows[0].cards,
        [Current, UnlockDetection, TrafficComposition, RuleHits]
    );
    assert_eq!(rows[1].cards, [TrafficChart, HostTrafficTop]);
    // Extra horizontal space alone never buys a third short lane.
    assert_eq!(lanes(Continuous(area(1100.0, 360.0)), Inactive).0.len(), 2);
}

#[test]
fn stock_contiguous_lane_rounding_keeps_the_trailing_content_edge() {
    let (rows, _) = lanes(Continuous(area(731.25, 740.0)), Inactive);
    assert_eq!(
        rows[0].placement,
        Placement::Continuous {
            logical_start: 0.0,
            inline: 361.0
        }
    );
    assert_eq!(
        rows[1].placement,
        Placement::Continuous {
            logical_start: 371.0,
            inline: 360.25
        }
    );
}

#[test]
fn confirmed_books_keep_host_reading_order_and_can_fall_back_to_the_wider_pane() {
    let (rows, _) = lanes(
        Book {
            panes: [pane(8, 395.0, 745.0), pane(3, 403.0, 745.0)],
            qualified_outer_tracks: false,
        },
        ActiveOrRetained,
    );
    assert_eq!(ids(&rows), [8, 3]); // Host may already have reversed physical order for RTL.
    let (one, _) = lanes(
        Book {
            panes: [pane(1, 190.0, 890.0), pane(4, 278.0, 890.0)],
            qualified_outer_tracks: false,
        },
        Inactive,
    );
    assert_eq!(ids(&one), [4]);
    assert_eq!(one[0].cards, READING_ORDER);
}

#[test]
fn already_qualified_outer_tracks_do_not_pay_a_second_width_gate() {
    let (rows, _) = lanes(
        Book {
            panes: [pane(1, 265.0, 650.0), pane(2, 277.0, 650.0)],
            qualified_outer_tracks: true,
        },
        ActiveOrRetained,
    );
    assert_eq!(ids(&rows), [1, 2]);
}

#[test]
fn confirmed_three_keeps_current_app_outer_panes_and_current_card_order() {
    let geometry = ConfirmedThree {
        panes: [
            pane(1, 320.0, 750.0),
            pane(2, 380.0, 750.0),
            pane(3, 340.0, 750.0),
        ],
        qualified_outer_tracks: true,
    };
    for arrangement in [Inactive, ActiveOrRetained] {
        let (folded, _) = lanes(geometry, arrangement);
        let (wide, _) = lanes(Continuous(area(940.0, 700.0)), arrangement);
        assert_eq!(ids(&folded), [1, 3]);
        assert_eq!(wide.len(), 2);
        for (native, continuous) in folded.iter().zip(wide.iter()) {
            assert_eq!(native.cards, continuous.cards);
        }
        assert_eq!(folded[1].cards.last(), Some(&HostTrafficTop));
    }
}

#[test]
fn three_pane_insufficiency_and_large_text_degrade_without_using_unfit_panes() {
    let narrow_middle = ConfirmedThree {
        panes: [
            pane(1, 320.0, 760.0),
            pane(2, 212.0, 760.0),
            pane(3, 340.0, 760.0),
        ],
        qualified_outer_tracks: false,
    };
    assert_eq!(ids(&lanes(narrow_middle, Inactive).0), [1, 3]);
    let large_text = ConfirmedThree {
        panes: [
            pane(1, 315.0, 760.0),
            pane(2, 250.0, 760.0),
            pane(3, 325.0, 760.0),
        ],
        qualified_outer_tracks: false,
    };
    let (one, _) = ready(plan(large_text, 20.0, 10.0, Inactive).unwrap());
    assert_eq!(ids(&one), [3]);
    let short = ConfirmedThree {
        panes: [
            pane(1, 320.0, 760.0),
            pane(2, 320.0, 320.0),
            pane(3, 340.0, 760.0),
        ],
        qualified_outer_tracks: false,
    };
    assert_eq!(ids(&lanes(short, Inactive).0), [1, 3]);
}

#[test]
fn an_unconfirmed_fold_cannot_infer_extra_panes_from_wide_fallback_geometry() {
    let (one, _) = lanes(
        UnconfirmedFold {
            safe_pane: Some(pane(22, 1100.0, 760.0)),
        },
        ActiveOrRetained,
    );
    assert_eq!(ids(&one), [22]);
    assert_eq!(one[0].cards, READING_ORDER);
    assert_eq!(
        plan(UnconfirmedFold { safe_pane: None }, 16.0, 10.0, Inactive),
        Ok(Plan::AwaitingSafeGeometry)
    );
}

#[test]
fn rejects_invalid_measurements_and_ambiguous_native_ids() {
    assert_eq!(
        plan(Continuous(area(f32::NAN, 600.0)), 16.0, 10.0, Inactive),
        Err(InvalidGeometry)
    );
    assert_eq!(
        plan(Continuous(area(390.0, 600.0)), 0.0, 10.0, Inactive),
        Err(InvalidGeometry)
    );
    assert_eq!(
        plan(Continuous(area(390.0, 600.0)), 16.0, -1.0, Inactive),
        Err(InvalidGeometry)
    );
    assert_eq!(
        plan(
            Book {
                panes: [pane(1, 320.0, 720.0), pane(1, 390.0, 720.0)],
                qualified_outer_tracks: true
            },
            16.0,
            10.0,
            Inactive
        ),
        Err(InvalidGeometry)
    );
}

#[test]
fn viewport_places_rtl_lanes_in_confirmed_panes_without_crossing_the_hinge() {
    let leading = Rect {
        x: 420.0,
        y: 16.0,
        width: 340.0,
        height: 480.0,
    };
    let trailing = Rect {
        x: 16.0,
        y: 20.0,
        width: 340.0,
        height: 470.0,
    };
    let geometry = MobileHomeGeometry::Book {
        panes: [leading, trailing],
        qualified_outer_tracks: false,
    };
    let lanes = place_in_viewport(geometry, 1.0, true, true)
        .unwrap()
        .unwrap();
    assert_eq!(lanes[0].bounds, leading);
    assert_eq!(lanes[1].bounds, trailing);
    assert_eq!(lanes[0].cards[0], Card::Current);
    assert_eq!(lanes[1].cards[0], Card::TrafficChart);
    assert_eq!(
        place_in_viewport(geometry, 1.0, false, true),
        Err(InvalidGeometry)
    );
}

#[test]
fn viewport_does_not_reuse_old_continuous_geometry_for_an_unconfirmed_fold() {
    let continuous = MobileHomeGeometry::Continuous(Rect {
        x: 20.0,
        y: 16.0,
        width: 570.0,
        height: 510.0,
    });
    let lanes = place_in_viewport(continuous, 1.0, true, false)
        .unwrap()
        .unwrap();
    assert_eq!(lanes[0].bounds.x, 311.0);
    assert_eq!(lanes[1].bounds.x, 20.0);
    assert_eq!(lanes[0].bounds.width, 279.0);
    assert_eq!(
        place_in_viewport(
            MobileHomeGeometry::UnconfirmedFold { safe_pane: None },
            1.0,
            true,
            false
        ),
        Ok(None),
    );
}
