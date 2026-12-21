use super::*;

pub(super) fn node(id: &str) -> NodeSnapshot<'_> {
    NodeSnapshot {
        id,
        name: "Duplicate name",
        protocol: "test-only",
        source_label: None,
        pending_save: false,
        probe_admission: ProbeAdmission::Unknown,
        probe: ProbeObservation::NotMeasured,
    }
}

fn render_all() -> RenderWindow {
    RenderWindow {
        offset: 0,
        limit: usize::MAX,
    }
}

pub(super) fn snapshot<'a>(nodes: &'a [NodeSnapshot<'a>], ids: &'a [&'a str]) -> NodesSnapshot<'a> {
    NodesSnapshot {
        nodes,
        ordered_visible_ids: ids,
        scope: Scope::Group,
        saved_exit_id: None,
        runtime_exit: RuntimeExit::Unknown,
        batch_selected_ids: &[],
    }
}

#[test]
fn saved_choice_is_not_a_runtime_exit_when_unconfirmed_or_inactive() {
    let nodes = [node("a")];
    let mut view = snapshot(&nodes, &["a"]);
    view.saved_exit_id = Some("a");
    for runtime_exit in [RuntimeExit::Unknown, RuntimeExit::Inactive] {
        view.runtime_exit = runtime_exit;
        let projection = project_nodes(&view, render_all()).unwrap();
        assert!(projection.rows[0].is_saved_exit);
        assert!(!projection.rows[0].is_confirmed_runtime_exit);
    }
}

#[test]
fn selection_axes_and_owner_order_are_keyed_by_id_not_name() {
    let nodes = [node("saved"), node("runtime"), node("hidden")];
    let mut view = snapshot(&nodes, &["runtime", "saved"]);
    view.saved_exit_id = Some("saved");
    view.runtime_exit = RuntimeExit::Confirmed("runtime");
    view.batch_selected_ids = &["saved", "hidden", "gone", "saved"];
    let projection = project_nodes(&view, render_all()).unwrap();
    assert_eq!(projection.visible_count, 2);
    assert_eq!(projection.selected_visible_count, 1);
    assert_eq!(projection.rows[0].node.id, "runtime");
    assert!(projection.rows[0].is_confirmed_runtime_exit);
    assert!(!projection.rows[0].batch_selected);
    assert_eq!(projection.rows[1].node.id, "saved");
    assert!(projection.rows[1].is_saved_exit);
    assert!(projection.rows[1].batch_selected);
    assert!(!projection.rows[1].is_confirmed_runtime_exit);
}

#[test]
fn render_batch_does_not_change_logical_scope_counts() {
    let nodes = [node("a"), node("b"), node("c")];
    let mut view = snapshot(&nodes, &["c", "a", "b"]);
    view.batch_selected_ids = &["b"];
    let result = project_nodes(
        &view,
        RenderWindow {
            offset: 0,
            limit: 1,
        },
    )
    .unwrap();
    assert_eq!(result.rows[0].node.id, "c");
    assert_eq!(result.visible_count, 3);
    assert_eq!(result.selected_visible_count, 1);
}

#[test]
fn empty_group_filter_and_render_window_are_distinct() {
    let nodes = [node("a")];
    let mut view = snapshot(&nodes, &[]);
    assert_eq!(
        project_nodes(&view, render_all()).unwrap().empty,
        Some(EmptyReason::Group)
    );
    view.scope = Scope::Filtered;
    assert_eq!(
        project_nodes(&view, render_all()).unwrap().empty,
        Some(EmptyReason::Filtered)
    );
    view.ordered_visible_ids = &["a"];
    let result = project_nodes(
        &view,
        RenderWindow {
            offset: usize::MAX,
            limit: usize::MAX,
        },
    )
    .unwrap();
    assert_eq!(result.empty, Some(EmptyReason::Window));
    assert_eq!(result.visible_count, 1);
}

#[test]
fn duplicate_or_missing_ids_fail_even_outside_render_batch() {
    let nodes = [node("a"), node("b")];
    let mut view = snapshot(&nodes, &["a", "a"]);
    let window = RenderWindow {
        offset: 0,
        limit: 1,
    };
    assert_eq!(
        project_nodes(&view, window),
        Err(ProjectionError::DuplicateVisibleId("a".into()))
    );
    view.ordered_visible_ids = &["a", "missing"];
    assert_eq!(
        project_nodes(&view, window),
        Err(ProjectionError::UnknownVisibleId("missing".into()))
    );
    let duplicated = [node("a"), node("a")];
    assert_eq!(
        project_nodes(&snapshot(&duplicated, &["a"]), window),
        Err(ProjectionError::DuplicateNodeId("a".into()))
    );
}

#[test]
fn probe_truth_is_carried_without_inferring_failure_or_eligibility() {
    let prior = ProbeResult::MeasuredMs(75);
    let timeout = ProbeResult::Failed {
        phase: FailurePhase::Connect,
        kind: FailureKind::Timeout,
    };
    let mut nodes = [node("a"), node("b"), node("c"), node("d")];
    nodes[0].probe = ProbeObservation::Interrupted { prior: Some(prior) };
    nodes[1].probe = ProbeObservation::Finished(timeout);
    nodes[2].probe = ProbeObservation::Checking { prior: None };
    nodes[3].probe_admission = ProbeAdmission::Blocked;
    nodes[3].pending_save = true;
    let view = snapshot(&nodes, &["a", "b", "c", "d"]);
    let projection = project_nodes(&view, render_all()).unwrap();
    for (expected, projected) in nodes.iter().zip(projection.rows) {
        assert_eq!(&projected.node, &expected);
    }
    assert_eq!(nodes[3].probe, ProbeObservation::NotMeasured);
}
