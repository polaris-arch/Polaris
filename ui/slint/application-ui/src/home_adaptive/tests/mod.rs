use super::{MobileHomeGeometry::*, *};

fn pane(x: f32, width: f32) -> Rect {
    Rect {
        x,
        y: 24.,
        width,
        height: 600.,
    }
}

#[test]
fn continuous_home_has_one_scroll_surface_at_every_width() {
    for width in [320., 540., 740.25, 1160.] {
        let area = pane(12., width);
        assert_eq!(
            place_in_viewport(Continuous(area), 1., true).unwrap(),
            [area]
        );
    }
}

#[test]
fn book_respects_the_actual_folding_line_and_reading_direction() {
    let left = pane(8., 315.);
    let right = pane(343., 340.);
    let book = Book {
        panes: [right, left],
        qualified_outer_tracks: false,
    };
    assert_eq!(place_in_viewport(book, 1., true).unwrap(), [right, left]);
    assert_eq!(place_in_viewport(book, 1., false), Err(InvalidGeometry));
    assert_eq!(place_in_viewport(book, 1.25, true).unwrap(), [right]);
    let qualified = Book {
        panes: [right, left],
        qualified_outer_tracks: true,
    };
    assert_eq!(
        place_in_viewport(qualified, 1.25, true).unwrap(),
        [right, left]
    );
}

#[test]
fn triple_folds_fill_the_middle_only_if_unobstructed() {
    let a = pane(9., 315.);
    let b = pane(324., 280.);
    let c = pane(604., 342.);
    let resolve = |panes, rtl| {
        place_in_viewport(
            ConfirmedThree {
                panes,
                qualified_outer_tracks: true,
            },
            1.,
            rtl,
        )
        .unwrap()
    };
    assert_eq!(resolve([a, b, c], false), [pane(9., 937.)]);
    assert_eq!(resolve([c, b, a], true), [pane(9., 937.)]);
    assert_eq!(resolve([a, pane(326., 278.), c], false), [a, c]);
    assert_eq!(resolve([a, Rect { height: 520., ..b }, c], false), [a, c]);
}

#[test]
fn unconfirmed_fold_uses_only_the_supplied_reading_pane() {
    let upper = pane(0., 712.);
    let fold = |safe_pane| UnconfirmedFold { safe_pane };
    assert_eq!(
        place_in_viewport(fold(Some(upper)), 1., false).unwrap(),
        [upper]
    );
    assert!(place_in_viewport(fold(None), 1., false).unwrap().is_empty());
}

#[test]
fn reject_invalid_or_overlapping_measurements() {
    assert_eq!(
        place_in_viewport(Continuous(pane(0., f32::NAN)), 1., false),
        Err(InvalidGeometry)
    );
    assert_eq!(
        place_in_viewport(Continuous(pane(0., 390.)), 0., false),
        Err(InvalidGeometry)
    );
    assert_eq!(
        place_in_viewport(
            Book {
                panes: [pane(0., 340.), pane(310., 330.)],
                qualified_outer_tracks: true
            },
            1.,
            false
        ),
        Err(InvalidGeometry)
    );
}
