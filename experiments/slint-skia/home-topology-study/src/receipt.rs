//! Adapt the existing bounded stats-engine aggregate, never a full connection table.
use polaris_stats_engine::{ConnectionsAggregate, TOPOLOGY_OTHERS_KEY};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub generation: u64,
    /// The caller's canonical query as sent to the stats owner.
    pub query: &'a str,
    pub slots: usize,
    /// The caller pins its newest issued request to reject late replies.
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability<'a> {
    Hidden,
    Stopped,
    Loading,
    Awaiting(Request<'a>),
}

#[derive(Debug, Clone, Copy)]
pub struct Receipt<'a> {
    pub request: Request<'a>,
    /// A missing aggregate is unconfirmed, never proof of zero connections.
    pub aggregate: Option<&'a ConnectionsAggregate>,
}

#[derive(Debug, Clone, Copy)]
pub struct Inspection<'a> {
    pub generation: u64,
    pub query: &'a str,
    pub id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Hidden,
    Stopped,
    Loading,
    Empty,
    NoMatch,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Proxy,
    Direct,
    Blocked,
    Aggregate,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Route {
    pub name: String,
    pub kind: RouteKind,
    pub count: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Host {
    pub id: String,
    pub name: String,
    pub count: i32,
    pub recent: bool,
    pub aggregate: bool,
    pub routes: Vec<Route>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CompactProjection {
    pub phase: Phase,
    pub total: i32,
    pub max_host: i32,
    pub hosts: Vec<Host>,
    pub selected_id: Option<String>,
}

impl CompactProjection {
    fn inactive(phase: Phase) -> Self {
        Self {
            phase,
            total: 0,
            max_host: 1,
            hosts: Vec::new(),
            selected_id: None,
        }
    }

    /// One read-only disclosure at a time; unknown/stale/aggregate keys have no action.
    pub fn toggle_inspection(&mut self, id: &str) -> bool {
        if self.phase != Phase::Live || !self.hosts.iter().any(|h| !h.aggregate && h.id == id) {
            return false;
        }
        self.selected_id = (self.selected_id.as_deref() != Some(id)).then(|| id.to_owned());
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionError {
    InvalidBudget,
    InvalidKey,
    InconsistentCounts,
    CountOutsideSlintInt,
}

pub fn project(
    availability: Availability<'_>,
    receipt: Option<Receipt<'_>>,
    inspection: Option<Inspection<'_>>,
) -> Result<CompactProjection, ProjectionError> {
    let expected = match availability {
        Availability::Hidden => return Ok(CompactProjection::inactive(Phase::Hidden)),
        Availability::Stopped => return Ok(CompactProjection::inactive(Phase::Stopped)),
        Availability::Loading => return Ok(CompactProjection::inactive(Phase::Loading)),
        Availability::Awaiting(r) => r,
    };
    if !(4..=128).contains(&expected.slots) {
        return Err(ProjectionError::InvalidBudget);
    }
    let Some(a) = receipt
        .filter(|r| r.request == expected)
        .and_then(|r| r.aggregate)
    else {
        return Ok(CompactProjection::inactive(Phase::Loading));
    };
    if a.hosts.len() > expected.slots || a.outbounds.len() > expected.slots {
        return Err(ProjectionError::InvalidBudget);
    }
    let total = count(a.total)?;
    if a.total == 0 {
        if !a.hosts.is_empty() || !a.outbounds.is_empty() {
            return Err(ProjectionError::InconsistentCounts);
        }
        return Ok(CompactProjection::inactive(
            if expected.query.trim().is_empty() {
                Phase::Empty
            } else {
                Phase::NoMatch
            },
        ));
    }

    let mut remaining = BTreeMap::new();
    let mut outbound_total = 0u64;
    for row in &a.outbounds {
        if !valid_key(&row.name) || remaining.insert(row.name.as_str(), row.count).is_some() {
            return Err(ProjectionError::InvalidKey);
        }
        if row.count == 0 {
            return Err(ProjectionError::InconsistentCounts);
        }
        outbound_total += u64::from(row.count);
    }
    if outbound_total != u64::from(a.total) {
        return Err(ProjectionError::InconsistentCounts);
    }
    let mut projected = CompactProjection {
        phase: Phase::Live,
        total,
        max_host: 1,
        hosts: Vec::with_capacity(a.hosts.len()),
        selected_id: None,
    };
    let mut host_keys = BTreeSet::new();
    for row in &a.hosts {
        let aggregate = row.name == TOPOLOGY_OTHERS_KEY;
        if row.name.trim().is_empty()
            || !valid_key(&row.name)
            || !host_keys.insert(row.name.as_str())
            || (aggregate && row.recent)
        {
            return Err(ProjectionError::InvalidKey);
        }
        let host_count = count(row.count)?;
        if row.count == 0 || row.flows.len() > expected.slots {
            return Err(ProjectionError::InconsistentCounts);
        }
        let mut route_total = 0u64;
        let mut seen = BTreeSet::new();
        let mut routes = Vec::with_capacity(row.flows.len());
        for route in &row.flows {
            if !seen.insert(route.outbound.as_str()) {
                return Err(ProjectionError::InvalidKey);
            }
            let allowed = remaining
                .get_mut(route.outbound.as_str())
                .ok_or(ProjectionError::InvalidKey)?;
            if route.count == 0 || route.count > *allowed {
                return Err(ProjectionError::InconsistentCounts);
            }
            *allowed -= route.count;
            route_total += u64::from(route.count);
            if !aggregate {
                let kind = route_kind(&route.outbound);
                routes.push(Route {
                    name: if kind == RouteKind::Aggregate {
                        String::new()
                    } else {
                        route.outbound.clone()
                    },
                    kind,
                    count: count(route.count)?,
                });
            }
        }
        if route_total != u64::from(row.count) {
            return Err(ProjectionError::InconsistentCounts);
        }

        // Section labels and clipping are the renderer's job. Preserve source
        // order, real keys and counts; do not turn unnamed traffic into a host.
        let id = if aggregate {
            "aggregate:hosts".into()
        } else {
            format!("host:{}", row.name)
        };
        if !aggregate
            && inspection.is_some_and(|i| {
                i.generation == expected.generation && i.query == expected.query && i.id == id
            })
        {
            projected.selected_id = Some(id.clone());
        }
        projected.max_host = projected.max_host.max(host_count);
        projected.hosts.push(Host {
            id,
            name: if aggregate {
                String::new()
            } else {
                row.name.clone()
            },
            count: host_count,
            recent: row.recent,
            aggregate,
            routes,
        });
    }
    // A genuine remainder is allowed: unnamed connections participate in
    // global/outbound totals but do not have a host row (stats-engine contract).
    Ok(projected)
}

fn valid_key(key: &str) -> bool {
    key == TOPOLOGY_OTHERS_KEY || (!key.is_empty() && !key.contains('\0'))
}

fn count(n: u32) -> Result<i32, ProjectionError> {
    i32::try_from(n).map_err(|_| ProjectionError::CountOutsideSlintInt)
}

fn route_kind(name: &str) -> RouteKind {
    if name == TOPOLOGY_OTHERS_KEY {
        return RouteKind::Aggregate;
    }
    match name.to_lowercase().as_str() {
        "direct" => RouteKind::Direct,
        "block" => RouteKind::Blocked,
        _ => RouteKind::Proxy,
    }
}
