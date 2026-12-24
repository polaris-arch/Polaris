//! The original Home connection-flow geometry over the relay's bounded aggregate.
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use polaris_slint_desktop_surface::{
    Dashboard, HomeFlow, HomeFlowColumn, HomeFlowCopy, HomeFlowLink, HomeFlowNode, HomeFlowRibbon,
    HomeFlowTone, StudyHost, StudyLabels, StudyPhase,
};
use polaris_stats_engine::{
    host_name_of, ConnectionAggOutbound, ConnectionsAggregate, StatsAggregator, TOPOLOGY_OTHERS_KEY,
};
use slint::{ModelRc, VecModel};

use crate::{
    i18n::Lang,
    runtime::{stats::relay::now_ms, AppRuntime},
};

use super::{project_unlocked_ui_view, with_log_view_privacy, ActivityRead, ReadStamp};

use super::super::{activity::observed_host_rule_seed, words};

const BAR: f32 = 8.;
const GAP: f32 = 12.;
const TOP: f32 = 28.;
const BOTTOM: f32 = 14.;
const MAX_THICKNESS: f32 = 36.;

const PROJECTION_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct FlowView {
    read: Option<ConfirmedFlow>,
    next_read: Option<Instant>,
}

#[derive(PartialEq, Eq)]
struct ConfirmedFlow {
    input: FlowInput,
    stamp: ReadStamp,
    data: ActivityRead<FlowProjection>,
}

#[derive(PartialEq, Eq)]
struct FlowProjection {
    aggregate: ConnectionsAggregate,
    observed_hosts: BTreeSet<String>,
}

impl FlowView {
    pub(super) fn hide(&mut self, ui: &Dashboard) {
        if self.read.take().is_some() {
            ui.set_home_flow(HomeFlow {
                phase: StudyPhase::Loading,
                ..Default::default()
            });
        }
        self.next_read = None;
    }

    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &AppRuntime, stamp: ReadStamp) {
        let input = FlowInput {
            query: ui.get_home_flow_query().into(),
            width: ui.get_home_flow_width().round() as i32,
            height: ui.get_home_flow_height().round() as i32,
            rtl: ui.get_home_flow_rtl(),
        };
        let now = Instant::now();
        if self
            .read
            .as_ref()
            .is_some_and(|last| last.stamp == stamp && last.input == input)
            && self.next_read.is_some_and(|next| now < next)
        {
            return;
        }
        self.next_read = Some(now + PROJECTION_INTERVAL);
        if self
            .read
            .as_ref()
            .is_none_or(|last| last.stamp.language != stamp.language)
        {
            ui.set_home_flow_copy(copy(stamp.language));
        }
        let data = if stamp.privacy.is_none() {
            ActivityRead::Unavailable
        } else if stamp.running && !stamp.settling {
            let read = project_unlocked_ui_view(|| {
                owner
                    .stats()
                    .project_desktop_active(owner.proxy(), stamp.generation, |table| {
                        FlowProjection::read(table, &input)
                    })
            });
            ActivityRead::from_projection(read, owner, stamp.generation)
        } else {
            ActivityRead::Loading
        };
        let status = owner.proxy().status();
        if status.main_generation != stamp.generation
            || status.running != stamp.running
            || (status.starting || status.lifecycle_busy) != stamp.settling
            || with_log_view_privacy(|privacy| privacy) != stamp.privacy
        {
            self.hide(ui);
            return;
        }
        let current = ConfirmedFlow { input, stamp, data };
        if self.read.as_ref() != Some(&current) {
            ui.set_home_flow(project(
                &current.input,
                &current.data,
                stamp.language,
                !stamp.running && !stamp.settling,
                stamp.generation,
            ));
            self.read = Some(current);
        }
    }
}

impl FlowProjection {
    fn read(table: &StatsAggregator, input: &FlowInput) -> Self {
        let mut aggregate = table.project_topology(&input.query, now_ms(), input.slots());
        // The UI model ignores sample time. Equal topology frames keep stable
        // model instances and retain the user's focus/hover.
        aggregate.at = 0;
        if input.width <= 0 {
            return Self {
                aggregate,
                observed_hosts: BTreeSet::new(),
            };
        }
        let visible_hosts: BTreeSet<_> = aggregate
            .hosts
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        let observed_hosts = table
            .active_entries()
            .filter_map(|entry| {
                let metadata = entry.metadata.as_ref()?;
                let host = host_name_of(entry);
                (visible_hosts.contains(host.as_str())
                    && (metadata.host.as_deref() == Some(host.as_str())
                        || metadata.destination_ip.as_deref() == Some(host.as_str())))
                .then_some(host)
            })
            .collect();
        Self {
            aggregate,
            observed_hosts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FlowInput {
    pub(super) query: String,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) rtl: bool,
}

impl FlowInput {
    pub(super) fn slots(&self) -> usize {
        match (self.width, self.height) {
            (..=0, _) | (_, ..=0) => 16,
            (_, 1..=340) => ((self.height - 30) / 16).clamp(4, 16) as usize,
            (_, height) => (16 + (height - 340) / 16).min(128) as usize,
        }
    }
}

pub(super) fn copy(lang: Lang) -> HomeFlowCopy {
    let home = |key| words(lang, "home", key).into();
    HomeFlowCopy {
        device: home("topoColDevice"),
        search: home("searchTopology"),
        rule_back: words(lang, "common", "close").into(),
        compact: StudyLabels {
            title: home("connectionFlow"),
            connections: home("connections"),
            active: home("topoColActiveTarget"),
            outbound: home("topoColOutbound"),
            others: home("others"),
            recent: home("recentTarget"),
            loading: words(lang, "connections", "loading").into(),
            unavailable: words(lang, "common", "unknown").into(),
            too_large: ActivityRead::<()>::TooLarge.status_copy(lang).1.into(),
            empty: home("noActiveConnections"),
            no_match: home("searchTopologyNoMatch"),
            stopped: home("stubProxyStopped"),
            stopped_detail: home("stubProxyStoppedDesc"),
        },
    }
}

fn project(
    input: &FlowInput,
    data: &ActivityRead<FlowProjection>,
    lang: Lang,
    stopped: bool,
    generation: u64,
) -> HomeFlow {
    let mut graph = HomeFlow {
        phase: match data {
            ActivityRead::TooLarge => StudyPhase::TooLarge,
            ActivityRead::Unavailable => StudyPhase::Unavailable,
            _ if stopped => StudyPhase::Stopped,
            _ => StudyPhase::Loading,
        },
        width: input.width as f32,
        height: input.height as f32,
        query: input.query.as_str().into(),
        ..Default::default()
    };
    let ActivityRead::Ready(FlowProjection {
        aggregate: source,
        observed_hosts,
    }) = data
    else {
        return graph;
    };
    let query = input.query.trim().to_lowercase();
    if source.total == 0 {
        graph.phase = if query.is_empty() {
            StudyPhase::Empty
        } else {
            StudyPhase::NoMatch
        };
        return graph;
    }
    graph.phase = StudyPhase::Live;
    graph.total = display_count(source.total);
    graph.generation = generation.to_string().into();
    graph.max_host = source
        .hosts
        .iter()
        .map(|row| display_count(row.count))
        .max()
        .unwrap_or(1);
    graph.hosts = model(source.hosts.iter().map(|host| {
        let aggregate = host.name == TOPOLOGY_OTHERS_KEY;
        StudyHost {
            name: if aggregate {
                "".into()
            } else {
                host.name.as_str().into()
            },
            count: display_count(host.count),
            aggregate,
            recent: host.recent,
        }
    }));
    if source.hosts.is_empty() || input.width <= 0 || input.height <= 0 {
        return graph;
    }

    let width = graph.width;
    let available = (graph.height - TOP - BOTTOM).max(0.);
    let center = TOP + available / 2.;
    let total = source.hosts.iter().map(|row| row.count as f32).sum::<f32>();
    let middle_gap = gaps(source.hosts.len());
    let outbound_gap = gaps(source.outbounds.len());
    let middle_scale =
        ((available - middle_gap.max(outbound_gap)).max(0.) * 0.8 / total).min(MAX_THICKNESS);
    let outbound_budget = if source.outbounds.len() == 1 {
        MAX_THICKNESS
    } else {
        MAX_THICKNESS * 2.
    };
    let outbound_scale = (outbound_budget / total).min(MAX_THICKNESS);
    let middle_start = center
        - (middle_gap
            + source
                .hosts
                .iter()
                .map(|row| bar_size(row.count, middle_scale))
                .sum::<f32>())
            / 2.;
    let outbound_start = center
        - (outbound_gap
            + source
                .outbounds
                .iter()
                .map(|row| bar_size(row.count, outbound_scale))
                .sum::<f32>())
            / 2.;
    let device_x = width * 0.12 - BAR / 2.;
    let middle_x = width * 0.5;
    let outbound_x = width * 0.88 - BAR;

    let mut device_cursor = center - MAX_THICKNESS / 2.;
    let mut nodes = vec![HomeFlowNode {
        id: "device".into(),
        title: words(lang, "home", "myDevice").into(),
        count: total.min(i32::MAX as f32) as i32,
        column: HomeFlowColumn::Device,
        tone: HomeFlowTone::Device,
        x: mirror_bar(device_x, width, input.rtl),
        y: device_cursor,
        size: MAX_THICKNESS,
        ..Default::default()
    }];
    let mut outbound_cursor = outbound_start;
    let mut outlets: Vec<_> = source
        .outbounds
        .iter()
        .map(|row| {
            let size = bar_size(row.count, outbound_scale);
            let node = HomeFlowNode {
                id: if row.name == TOPOLOGY_OTHERS_KEY {
                    "aggregate:outbounds".into()
                } else {
                    format!("out-{}", row.name).into()
                },
                title: if row.name == TOPOLOGY_OTHERS_KEY {
                    words(lang, "home", "otherOutbounds").into()
                } else {
                    row.name.as_str().into()
                },
                count: display_count(row.count),
                column: HomeFlowColumn::Outbound,
                tone: outbound_tone(row),
                x: mirror_bar(outbound_x, width, input.rtl),
                y: outbound_cursor,
                size,
                matches_query: !query.is_empty() && row.name.to_lowercase().contains(&query),
                ..Default::default()
            };
            outbound_cursor += size + GAP;
            let y = node.y;
            (row, node, y)
        })
        .collect();
    let mut links = Vec::new();
    let mut middle_cursor = middle_start;
    for host in &source.hosts {
        let other = host.name == TOPOLOGY_OTHERS_KEY;
        let size = bar_size(host.count, middle_scale);
        let node = HomeFlowNode {
            id: host_id(&host.name).into(),
            title: if other {
                words(lang, "home", "others").into()
            } else {
                host.name.as_str().into()
            },
            count: display_count(host.count),
            column: HomeFlowColumn::Host,
            tone: if other {
                HomeFlowTone::Direct
            } else {
                HomeFlowTone::Proxy
            },
            x: mirror_bar(middle_x, width, input.rtl),
            y: middle_cursor,
            size,
            recent: host.recent,
            matches_query: !query.is_empty() && !other && host.name.to_lowercase().contains(&query),
            rule_subject: if !other
                && observed_hosts.contains(&host.name)
                && observed_host_rule_seed(&host.name).is_some()
            {
                host.name.as_str().into()
            } else {
                "".into()
            },
        };
        middle_cursor += size + GAP;
        let source_height = host.count as f32 / total * MAX_THICKNESS;
        let ribbon = |x, y, tx, ty, h, th| {
            let mirror = |x| if input.rtl { width - x } else { x };
            HomeFlowRibbon {
                start_x: mirror(x),
                start_y: y,
                start_height: h,
                end_x: mirror(tx),
                end_y: ty,
                end_height: th,
            }
        };
        let incoming = ribbon(
            device_x + BAR,
            device_cursor,
            middle_x,
            node.y,
            source_height,
            size,
        );
        links.push(HomeFlowLink {
            source: "device".into(),
            target: node.id.clone(),
            incoming: true,
            path: ribbon_path(&incoming).into(),
            count: display_count(host.count),
            ribbon: incoming,
        });
        device_cursor += source_height;
        let mut next_flow_y = node.y;
        for (out, outbound, outbound_y) in &mut outlets {
            let Some(flow) = host.flows.iter().find(|flow| flow.outbound == out.name) else {
                continue;
            };
            let start_height = flow.count as f32 / host.count as f32 * size;
            let end_height = flow.count as f32 / out.count as f32 * outbound.size;
            let outgoing = ribbon(
                middle_x + BAR,
                next_flow_y,
                outbound_x,
                *outbound_y,
                start_height,
                end_height,
            );
            links.push(HomeFlowLink {
                source: node.id.clone(),
                target: outbound.id.clone(),
                incoming: false,
                path: ribbon_path(&outgoing).into(),
                count: display_count(flow.count),
                ribbon: outgoing,
            });
            next_flow_y += start_height;
            *outbound_y += end_height;
        }
        nodes.push(node);
    }
    nodes.extend(outlets.into_iter().map(|(_, node, _)| node));
    graph.nodes = model(nodes);
    graph.links = model(links);
    graph
}

fn host_id(name: &str) -> String {
    if name == TOPOLOGY_OTHERS_KEY {
        "aggregate:hosts".into()
    } else {
        format!("mid-{name}")
    }
}

fn model<T: Clone + 'static>(rows: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows.into_iter().collect::<Vec<_>>()))
}

fn display_count(count: u32) -> i32 {
    count.min(i32::MAX as u32) as i32
}

fn gaps(count: usize) -> f32 {
    count.saturating_sub(1) as f32 * GAP
}

fn bar_size(count: u32, scale: f32) -> f32 {
    (count as f32 * scale).clamp(2., MAX_THICKNESS)
}

fn outbound_tone(row: &ConnectionAggOutbound) -> HomeFlowTone {
    if row.name.eq_ignore_ascii_case("block") {
        HomeFlowTone::Blocked
    } else if row.name == TOPOLOGY_OTHERS_KEY || row.name.eq_ignore_ascii_case("direct") {
        HomeFlowTone::Direct
    } else {
        HomeFlowTone::Proxy
    }
}

fn mirror_bar(x: f32, width: f32, rtl: bool) -> f32 {
    if rtl {
        width - x - BAR
    } else {
        x
    }
}

fn ribbon_path(ribbon: &HomeFlowRibbon) -> String {
    let HomeFlowRibbon {
        start_x: x0,
        start_y: y0,
        start_height: h0,
        end_x: x1,
        end_y: y1,
        end_height: h1,
    } = *ribbon;
    let mid = (x0 + x1) / 2.;
    format!("M {x0:.2} {y0:.2} C {mid:.2} {y0:.2} {mid:.2} {y1:.2} {x1:.2} {y1:.2} L {x1:.2} {end1:.2} C {mid:.2} {end1:.2} {mid:.2} {end0:.2} {x0:.2} {end0:.2} Z",
        end0 = y0 + h0, end1 = y1 + h1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_stats_engine::{ConnectionAggFlow, ConnectionAggHost};
    use slint::Model;

    fn input(query: &str, rtl: bool) -> FlowInput {
        FlowInput {
            query: query.into(),
            width: 760,
            height: 301,
            rtl,
        }
    }

    fn table_receipt() -> ConnectionsAggregate {
        ConnectionsAggregate {
            total: 3,
            hosts: vec![ConnectionAggHost {
                name: "observed.example".into(),
                count: 3,
                recent: true,
                flows: vec![
                    ConnectionAggFlow {
                        outbound: "direct".into(),
                        count: 2,
                    },
                    ConnectionAggFlow {
                        outbound: "block".into(),
                        count: 1,
                    },
                ],
            }],
            outbounds: vec![
                ConnectionAggOutbound {
                    name: "direct".into(),
                    count: 2,
                },
                ConnectionAggOutbound {
                    name: "block".into(),
                    count: 1,
                },
            ],
            at: 0,
        }
    }

    #[test]
    fn published_wide_graph_preserves_link_paths_and_real_rule_subjects() {
        let observed = BTreeSet::from(["observed.example".into()]);
        let aggregate = table_receipt();
        let read = |rtl, seen: &BTreeSet<String>| {
            project(
                &input("", rtl),
                &ActivityRead::Ready(FlowProjection {
                    aggregate: aggregate.clone(),
                    observed_hosts: seen.clone(),
                }),
                Lang::EnUS,
                false,
                42,
            )
        };
        let graph = read(false, &observed);
        let mirrored = read(true, &observed);
        assert_eq!(graph.total, 3);
        assert_eq!(graph.generation, "42");
        assert_eq!(graph.nodes.row_count(), 4);
        assert_eq!(graph.links.row_count(), 3);
        assert_eq!(graph.links.row_data(0).unwrap().source, "device");
        assert_eq!(graph.links.row_data(2).unwrap().target, "out-block");
        let host = graph.nodes.row_data(1).unwrap();
        assert_eq!(host.rule_subject, "observed.example");
        assert!(host.recent);
        let rtl_host = mirrored.nodes.row_data(1).unwrap();
        assert_eq!(rtl_host.x, graph.width - host.x - BAR);
        assert!(read(false, &BTreeSet::new())
            .nodes
            .row_data(1)
            .unwrap()
            .rule_subject
            .is_empty());
    }

    #[test]
    fn only_a_completed_query_can_publish_no_match() {
        let mut empty = table_receipt();
        empty.total = 0;
        empty.hosts.clear();
        empty.outbounds.clear();
        let flow = |results, stopped| {
            project(
                &input(" absent.example ", false),
                &results,
                Lang::EnUS,
                stopped,
                4,
            )
        };
        assert_eq!(flow(ActivityRead::Loading, true).phase, StudyPhase::Stopped);
        assert_eq!(
            flow(ActivityRead::Loading, false).phase,
            StudyPhase::Loading
        );
        assert_eq!(
            flow(ActivityRead::TooLarge, false).phase,
            StudyPhase::TooLarge
        );
        assert_eq!(
            flow(ActivityRead::Unavailable, false).phase,
            StudyPhase::Unavailable
        );
        assert_eq!(
            flow(
                ActivityRead::Ready(FlowProjection {
                    aggregate: empty,
                    observed_hosts: BTreeSet::new(),
                }),
                false
            )
            .phase,
            StudyPhase::NoMatch
        );
        assert_eq!(input("", false).slots(), 16);
    }
}
