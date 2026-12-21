//! Mapping to generated Slint rows only; no aggregator or lifecycle state.
use crate::{
    receipt::{CompactProjection, Phase, RouteKind},
    StudyHost, StudyPhase, StudyRoute, StudyRouteKind, StudyTopologySnapshot,
};
use slint::{ModelRc, VecModel};

pub fn model(view: &CompactProjection) -> StudyTopologySnapshot {
    StudyTopologySnapshot {
        phase: match view.phase {
            Phase::Hidden => StudyPhase::Hidden,
            Phase::Stopped => StudyPhase::Stopped,
            Phase::Loading => StudyPhase::Loading,
            Phase::Empty => StudyPhase::Empty,
            Phase::NoMatch => StudyPhase::NoMatch,
            Phase::Live => StudyPhase::Live,
        },
        total: view.total,
        max_host: view.max_host,
        selected_id: view.selected_id.as_deref().unwrap_or_default().into(),
        hosts: ModelRc::new(VecModel::from(
            view.hosts
                .iter()
                .map(|row| StudyHost {
                    id: row.id.as_str().into(),
                    name: row.name.as_str().into(),
                    count: row.count,
                    recent: row.recent,
                    aggregate: row.aggregate,
                    routes: ModelRc::new(VecModel::from(
                        row.routes
                            .iter()
                            .map(|route| StudyRoute {
                                name: route.name.as_str().into(),
                                kind: match route.kind {
                                    RouteKind::Proxy => StudyRouteKind::Proxy,
                                    RouteKind::Direct => StudyRouteKind::Direct,
                                    RouteKind::Blocked => StudyRouteKind::Blocked,
                                    RouteKind::Aggregate => StudyRouteKind::Aggregate,
                                },
                                count: route.count,
                            })
                            .collect::<Vec<_>>(),
                    )),
                })
                .collect::<Vec<_>>(),
        )),
    }
}
