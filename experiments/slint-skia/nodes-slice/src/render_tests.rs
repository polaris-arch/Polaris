//! Actual component from Rust-projected synthetic rows. No network/OS input.
use super::contract_tests::{node, snapshot};
use super::slint_panel::{bind_row, NodeRowView, NodesPanel, RowCopy, StatusTone};
use super::{project_nodes, ProbeObservation, ProbeResult, RenderWindow, RuntimeExit};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, ModelRc, PhysicalSize, VecModel};

fn set_size(panel: &NodesPanel, width: u32) {
    panel.window().set_size(PhysicalSize::new(width, 600));
}

fn demo(panel: &NodesPanel) {
    let mut nodes = [node("saved-a"), node("runtime-b"), node("draft-c")];
    nodes[0].probe = ProbeObservation::Interrupted {
        prior: Some(ProbeResult::MeasuredMs(76)),
    };
    nodes[1].probe = ProbeObservation::Finished(ProbeResult::MeasuredMs(142));
    nodes[2].pending_save = true;
    nodes[2].name = "SupercalifragilisticexpialidociousNeverTrimTheAccessibleName";
    let mut fixture = snapshot(&nodes, &["runtime-b", "saved-a", "draft-c"]);
    fixture.saved_exit_id = Some("saved-a");
    fixture.runtime_exit = RuntimeExit::Confirmed("runtime-b");
    fixture.batch_selected_ids = &["saved-a"];
    let projection = project_nodes(
        &fixture,
        RenderWindow {
            offset: 0,
            limit: 8,
        },
    )
    .unwrap();
    let rows: Vec<_> = projection
        .rows
        .iter()
        .map(|row| {
            let (status, tone) = match row.node.probe {
                ProbeObservation::Finished(ProbeResult::MeasuredMs(142)) => {
                    ("142 ms", StatusTone::Positive)
                }
                ProbeObservation::Interrupted {
                    prior: Some(ProbeResult::MeasuredMs(76)),
                } => ("Interrupted; last: 76 ms", StatusTone::Caution),
                _ => (
                    "A very long localized measurement state that cannot fit beside a short name lane at any minimum card width",
                    StatusTone::Quiet,
                ),
            };
            bind_row(
                row,
                RowCopy {
                    source: "Fixture",
                    protocol: "WireGuard",
                    status,
                    current: "Current Exit",
                    saved: "Saved exit",
                    pending: "Unsaved",
                    batch: "Selected",
                    status_tone: tone,
                },
            )
        })
        .collect();
    panel.set_rows(ModelRc::new(VecModel::from(rows)));
}

#[test]
fn responsive_panel_keeps_stable_reading_order_and_separate_exit_states() {
    i_slint_backend_testing::init_no_event_loop();
    let panel = NodesPanel::new().unwrap();
    panel.set_preview_label("Synthetic fixture · no live Core data".into());
    panel.set_heading("Nodes".into());
    panel.set_scope_summary("3 visible nodes".into());
    set_size(&panel, 390);
    panel.set_mobile(true);
    demo(&panel);
    panel.show().unwrap();

    assert!(panel.get_list_mode());
    assert_eq!(panel.get_columns(), 1);
    let ready = row(&panel, "runtime-b");
    let saved = row(&panel, "saved-a");
    assert!(ready.absolute_position().y < saved.absolute_position().y);
    assert_eq!(ready.accessible_role(), Some(AccessibleRole::ListItem));
    assert!(ready
        .accessible_label()
        .unwrap()
        .as_str()
        .contains("142 ms / Current Exit"));
    assert!(saved
        .accessible_label()
        .unwrap()
        .as_str()
        .contains("Interrupted; last: 76 ms / Saved exit / Selected"));
    assert!(!saved
        .accessible_label()
        .unwrap()
        .as_str()
        .contains("Current Exit"));
    assert!(node_by_id(&panel, "saved-a-current").is_none());

    set_size(&panel, 620);
    assert!(!panel.get_list_mode());
    assert_eq!(panel.get_columns(), 2);
    let ready = row(&panel, "runtime-b");
    let saved = row(&panel, "saved-a");
    assert_eq!(ready.absolute_position().y, saved.absolute_position().y);
    assert!(ready.absolute_position().x < saved.absolute_position().x);
    panel.set_force_single_column(true);
    assert_eq!(panel.get_columns(), 1);
    assert!(panel.get_list_mode());

    panel.set_mobile(false);
    panel.set_force_single_column(false);
    set_size(&panel, 920);
    assert_eq!(panel.get_columns(), 4);
    panel.set_preferred_list(true);
    assert_eq!(panel.get_columns(), 1);
    panel.set_preferred_list(false);
    set_size(&panel, 502); // 470px content: exact production single-column breakpoint.
    assert_eq!(panel.get_columns(), 1);
    set_size(&panel, 503); // First content size above 470px.
    assert_eq!(panel.get_columns(), 2);
}

#[test]
fn rtl_mirrors_cards_and_pills_and_moves_overlong_status_below_name() {
    i_slint_backend_testing::init_no_event_loop();
    let panel = NodesPanel::new().unwrap();
    panel.set_mobile(true);
    panel.set_dark(true);
    panel.set_right_to_left(true);
    panel.set_mobile_column_cap(2);
    set_size(&panel, 620);
    demo(&panel);
    panel.show().unwrap();

    assert_eq!(panel.get_columns(), 2);
    assert!(
        row(&panel, "runtime-b").absolute_position().x
            > row(&panel, "saved-a").absolute_position().x
    );
    let protocol = row(&panel, "runtime-b-protocol");
    let current = row(&panel, "runtime-b-current");
    assert!(protocol.absolute_position().x > current.absolute_position().x);
    let name = row(&panel, "draft-c-name");
    let status = row(&panel, "draft-c-status");
    let card = row(&panel, "draft-c");
    assert!(status.absolute_position().y > name.absolute_position().y);
    assert!(name
        .accessible_label()
        .unwrap()
        .as_str()
        .contains("NeverTrimTheAccessibleName"));
    assert!(status
        .accessible_label()
        .unwrap()
        .as_str()
        .ends_with("minimum card width"));
    for child in [name, status, row(&panel, "draft-c-pending")] {
        assert!(child.absolute_position().x >= card.absolute_position().x);
        assert!(
            child.absolute_position().x + child.size().width
                <= card.absolute_position().x + card.size().width
        );
        assert!(child.absolute_position().y >= card.absolute_position().y);
        assert!(
            child.absolute_position().y + child.size().height
                <= card.absolute_position().y + card.size().height
        );
    }
}

fn row(panel: &NodesPanel, id: &str) -> ElementHandle {
    node_by_id(panel, id).unwrap_or_else(|| panic!("missing rendered element: {id}"))
}

fn node_by_id(panel: &NodesPanel, id: &str) -> Option<ElementHandle> {
    let id = id.to_owned();
    ElementQuery::from_root(panel)
        .match_predicate(move |e| e.accessible_id().is_some_and(|x| x.as_str() == id))
        .find_first()
}

#[test]
fn pane_columns_do_not_shrink_saved_grid_preference() {
    i_slint_backend_testing::init_no_event_loop();
    let panel = NodesPanel::new().unwrap();
    panel.set_mobile(true);
    panel.set_rows(ModelRc::new(VecModel::from(Vec::<NodeRowView>::new())));
    panel.set_tabletop(true);
    set_size(&panel, 480); // 448 content = 28 rem from production tabletop pane.
    panel.show().unwrap();
    assert_eq!(panel.get_columns(), 2);
    set_size(&panel, 479);
    assert!(panel.get_list_mode());
    assert!(!panel.get_preferred_list());
    set_size(&panel, 721); // 689 content > 43 rem.
    assert_eq!(panel.get_columns(), 3);
    panel.set_mobile_column_cap(2);
    assert_eq!(panel.get_columns(), 2);
}
