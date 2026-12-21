use crate::receipt::{
    project, Availability, CompactProjection, Inspection, Phase, ProjectionError, Receipt, Request,
    RouteKind,
};
use polaris_stats_engine::{
    project_connections_topology, ConnectionEntry, ConnectionMetadata, ConnectionsAggregate,
    TOPOLOGY_OTHERS_KEY,
};

pub(crate) fn sample(host: &str, outbound: &str) -> ConnectionEntry {
    ConnectionEntry {
        id: "synthetic-only".into(),
        chains: vec![outbound.into()],
        metadata: Some(ConnectionMetadata {
            host: Some(host.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(crate) fn request(query: &str, slots: usize) -> Request<'_> {
    Request {
        generation: 7,
        query,
        slots,
        sequence: 13,
    }
}

fn bind(expected: Request<'_>, source: &ConnectionsAggregate) -> CompactProjection {
    project(
        Availability::Awaiting(expected),
        Some(Receipt {
            request: expected,
            aggregate: Some(source),
        }),
        None,
    )
    .unwrap()
}

#[test]
fn existing_aggregate_counts_and_route_identity_pass_through_without_reaggregation() {
    let synthetic = [
        sample("docs.example.test", "Direct"),
        sample("docs.example.test", "Direct"),
        sample("docs.example.test", "Block"),
        sample("docs.example.test", "SG · Fixture"),
        sample("docs.example.test", "Direct fallback"),
        sample("", "Direct"), // A real stats-engine branch: no name, still counted.
    ];
    let receipt = project_connections_topology(&synthetic, "", 10, 4);
    let mut vm = bind(request("", 4), &receipt);
    assert_eq!(vm.phase, Phase::Live);
    assert_eq!(vm.total, receipt.total as i32);
    assert_eq!(vm.total, 6);
    assert_eq!(vm.hosts.len(), 1);
    let doc = &vm.hosts[0];
    assert_eq!(doc.name, receipt.hosts[0].name);
    assert_eq!(doc.count, 5);
    assert_eq!(doc.routes.len(), 4);
    assert_eq!(
        doc.routes
            .iter()
            .map(|r| (r.name.as_str(), r.count as u32))
            .collect::<Vec<_>>(),
        receipt.hosts[0]
            .flows
            .iter()
            .map(|r| (r.outbound.as_str(), r.count))
            .collect::<Vec<_>>()
    );
    assert!(doc
        .routes
        .iter()
        .any(|r| r.kind == RouteKind::Direct && r.count == 2));
    assert!(doc
        .routes
        .iter()
        .any(|r| r.kind == RouteKind::Blocked && r.count == 1));
    assert!(doc
        .routes
        .iter()
        .any(|r| r.kind == RouteKind::Proxy && r.name == "Direct fallback"));

    assert!(!vm.toggle_inspection("nonexistent"));
    assert!(vm.toggle_inspection("host:docs.example.test"));
    assert_eq!(vm.selected_id.as_deref(), Some("host:docs.example.test"));
    assert!(vm.toggle_inspection("host:docs.example.test"));
    assert!(vm.selected_id.is_none());
}

#[test]
fn source_top_n_and_recent_are_preserved_and_sentinels_are_not_interactive_hosts() {
    let slots = 4;
    let mut synthetic = vec![sample("primary.example.test", "Direct"); 6];
    for i in 1..10 {
        let mut item = sample(&format!("r{i}.example.test"), &format!("Route {i}"));
        item.start = Some(format!("2026-12-01T00:00:0{i}Z"));
        synthetic.push(item);
    }
    let receipt = project_connections_topology(&synthetic, "", 10, slots);
    let mut vm = bind(request("", slots), &receipt);
    assert_eq!(vm.hosts.len(), slots);
    assert_eq!(vm.total, synthetic.len() as i32);
    for (row, source) in vm.hosts.iter().zip(&receipt.hosts) {
        assert_eq!(row.count as u32, source.count);
        assert_eq!(row.recent, source.recent);
        if source.name == TOPOLOGY_OTHERS_KEY {
            assert!(row.aggregate && row.name.is_empty() && row.routes.is_empty());
        } else {
            assert_eq!(row.name, source.name);
            assert_eq!(row.routes.iter().map(|r| r.count).sum::<i32>(), row.count);
            for (r, src) in row.routes.iter().zip(&source.flows) {
                assert_eq!(r.count as u32, src.count);
                if src.outbound == TOPOLOGY_OTHERS_KEY {
                    assert_eq!(r.kind, RouteKind::Aggregate);
                    assert!(r.name.is_empty());
                }
            }
        }
    }
    assert!(vm.hosts.iter().any(|h| h.aggregate));
    assert!(vm.hosts.iter().any(|h| h.recent));
    assert!(vm
        .hosts
        .iter()
        .flat_map(|h| &h.routes)
        .any(|r| r.kind == RouteKind::Aggregate));
    assert!(!vm.toggle_inspection("aggregate:hosts"));
}

#[test]
fn only_a_current_empty_projection_can_confirm_no_match_or_no_connections() {
    let no_match = project_connections_topology(&[], "example", 10, 8);
    let expected = request("example", 8);
    for stale in [
        Request {
            generation: 8,
            ..expected
        },
        Request {
            query: "different",
            ..expected
        },
        Request {
            slots: 9,
            ..expected
        },
        Request {
            sequence: 12,
            ..expected
        },
    ] {
        let view = project(
            Availability::Awaiting(expected),
            Some(Receipt {
                request: stale,
                aggregate: Some(&no_match),
            }),
            None,
        )
        .unwrap();
        assert_eq!(view.phase, Phase::Loading);
        assert!(view.hosts.is_empty() && view.selected_id.is_none());
    }
    let missing = project(
        Availability::Awaiting(expected),
        Some(Receipt {
            request: expected,
            aggregate: None,
        }),
        None,
    )
    .unwrap();
    assert_eq!(missing.phase, Phase::Loading);
    assert_eq!(bind(expected, &no_match).phase, Phase::NoMatch);
    assert_eq!(bind(request("", 8), &no_match).phase, Phase::Empty);
}

#[test]
fn hidden_and_stopped_never_surface_rows_even_with_an_existing_receipt() {
    let source =
        project_connections_topology(&[sample("private.example.test", "Direct")], "", 10, 4);
    let ready = Receipt {
        request: request("", 4),
        aggregate: Some(&source),
    };
    let inspection = Some(Inspection {
        generation: 7,
        query: "",
        id: "host:private.example.test",
    });
    for (status, expected) in [
        (Availability::Hidden, Phase::Hidden),
        (Availability::Stopped, Phase::Stopped),
        (Availability::Loading, Phase::Loading),
    ] {
        let vm = project(status, Some(ready), inspection).unwrap();
        assert_eq!(vm.phase, expected);
        assert_eq!(vm.total, 0);
        assert!(vm.hosts.is_empty() && vm.selected_id.is_none());
    }
}

#[test]
fn unnamed_live_connections_do_not_become_a_fake_host_or_zero() {
    let source = project_connections_topology(&[sample("", "")], "", 10, 4);
    assert!(source.hosts.is_empty() && source.total == 1);
    let vm = bind(request("", 4), &source);
    assert!(vm.hosts.is_empty());
    assert_eq!(vm.phase, Phase::Live);
    assert_eq!(vm.total, 1);
}

#[test]
fn existing_inspection_uses_host_identity_and_stays_with_generation_and_query() {
    let expected = request("", 4);
    let mut source = project_connections_topology(
        &[
            sample("docs.example.test", "Direct"),
            sample("assets.example.test", "Block"),
        ],
        "",
        10,
        4,
    );
    source.hosts.reverse(); // A valid different ordering does not change a key.
    let receipt = Receipt {
        request: expected,
        aggregate: Some(&source),
    };
    let f = |i| project(Availability::Awaiting(expected), Some(receipt), Some(i)).unwrap();
    let selected = Inspection {
        generation: 7,
        query: "",
        id: "host:docs.example.test",
    };
    let vm = f(selected);
    assert_eq!(vm.selected_id.as_deref(), Some(selected.id));
    assert_eq!(vm.hosts[0].name, source.hosts[0].name);
    assert!(f(Inspection {
        query: "changed",
        ..selected
    })
    .selected_id
    .is_none());
    assert!(f(Inspection {
        generation: 6,
        ..selected
    })
    .selected_id
    .is_none());
}

#[test]
fn invalid_count_route_or_slot_budget_never_produces_plausible_fake_data() {
    let valid = project_connections_topology(&[sample("docs.example.test", "Direct")], "", 10, 4);
    let f = |source: &_, slots| {
        let req = request("", slots);
        project(
            Availability::Awaiting(req),
            Some(Receipt {
                request: req,
                aggregate: Some(source),
            }),
            None,
        )
    };
    let mut bad = valid.clone();
    bad.hosts[0].flows[0].count += 1;
    assert_eq!(f(&bad, 4), Err(ProjectionError::InconsistentCounts));
    bad = valid.clone();
    bad.hosts[0].flows[0].outbound = "unreported".into();
    assert_eq!(f(&bad, 4), Err(ProjectionError::InvalidKey));
    bad = valid.clone();
    bad.total = u32::MAX;
    assert_eq!(f(&bad, 4), Err(ProjectionError::CountOutsideSlintInt));
    bad = valid.clone();
    bad.outbounds[0].count = 2; // Invalid global aggregate.
    assert_eq!(f(&bad, 4), Err(ProjectionError::InconsistentCounts));
    assert_eq!(f(&valid, 3), Err(ProjectionError::InvalidBudget));
    assert_eq!(f(&valid, 129), Err(ProjectionError::InvalidBudget));
}
