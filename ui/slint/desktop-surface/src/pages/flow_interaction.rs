//! Hit-test the same ribbons that Home draws, with no runtime or routing access.
use std::collections::BTreeSet;

use slint::{Model, ModelRc, VecModel};

use crate::{HomeFlow, HomeFlowHighlight, HomeFlowRibbon};

pub(super) fn highlight(
    graph: HomeFlow,
    node: slint::SharedString,
    x: f32,
    y: f32,
    has_pointer: bool,
) -> HomeFlowHighlight {
    let links = &graph.links;
    let nodes = &graph.nodes;
    let focused = nodes.iter().find(|item| item.id == node);
    let hovered_link = if focused.is_none() && has_pointer {
        links.iter().find(|link| contains(&link.ribbon, x, y))
    } else {
        None
    };
    let mut selection = BTreeSet::new();
    let mut output = HomeFlowHighlight::default();
    if let Some(row) = focused {
        selection.insert(row.id);
        output.tooltip = format!("{} · {}", row.title, row.count).into();
        output.recent = row.recent;
    } else if let Some(link) = hovered_link {
        // The device is incident to every ribbon. Selecting it when the
        // pointer is on one incoming ribbon would emphasize the entire graph.
        selection.insert(if link.incoming {
            link.target.clone()
        } else {
            link.source.clone()
        });
        let label = |id| {
            nodes
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.title)
                .unwrap_or_default()
        };
        output.tooltip = format!(
            "{} → {} · {}",
            label(link.source),
            label(link.target),
            link.count
        )
        .into();
    } else {
        selection.extend(
            nodes
                .iter()
                .filter(|row| row.matches_query)
                .map(|row| row.id),
        );
    }
    output.active = !selection.is_empty();
    if output.active {
        let mut forward = selection.clone();
        let mut backward = selection;
        // The graph has three columns. Two passes cover either direction,
        // even when independently ranked columns change the ribbon order.
        for _ in 0..2 {
            for link in links.iter() {
                if forward.contains(&link.source) {
                    forward.insert(link.target.clone());
                }
                if backward.contains(&link.target) {
                    backward.insert(link.source);
                }
            }
        }
        forward.append(&mut backward);
        output.nodes = bool_model(nodes.iter().map(|row| forward.contains(&row.id)));
        output.links = bool_model(
            links
                .iter()
                .map(|row| forward.contains(&row.source) && forward.contains(&row.target)),
        );
    }
    output
}

fn bool_model(iterator: impl Iterator<Item = bool>) -> ModelRc<bool> {
    ModelRc::new(VecModel::from(iterator.collect::<Vec<_>>()))
}

fn contains(ribbon: &HomeFlowRibbon, x: f32, y: f32) -> bool {
    let fraction = (x - ribbon.start_x) / (ribbon.end_x - ribbon.start_x);
    if !(0. ..=1.).contains(&fraction)
        || y < ribbon.start_y.min(ribbon.end_y)
        || y > (ribbon.start_y + ribbon.start_height).max(ribbon.end_y + ribbon.end_height)
    {
        return false;
    }

    // The path uses two control points at the horizontal midpoint. Invert
    // that monotonic axis; both the top and bottom use the same parameter.
    let mut low = 0.;
    let mut high = 1.;
    for _ in 0..12 {
        let t = (low + high) / 2.;
        let curve = t * (1.5 - t * (1.5 - t));
        if curve < fraction {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) / 2.;
    let weight = t * t * (3. - 2. * t);
    let top = ribbon.start_y + (ribbon.end_y - ribbon.start_y) * weight;
    let height = ribbon.start_height + (ribbon.end_height - ribbon.start_height) * weight;
    (top..=top + height).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_an_incoming_ribbon_only_emphasizes_its_target_branch() {
        use crate::{HomeFlowLink, HomeFlowNode};

        let nodes = ["device", "one", "two", "direct", "proxy"]
            .into_iter()
            .map(|id| HomeFlowNode {
                id: id.into(),
                title: id.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let flow = |source: &str, target: &str, start_y, incoming| HomeFlowLink {
            source: source.into(),
            target: target.into(),
            incoming,
            count: 1,
            ribbon: HomeFlowRibbon {
                start_x: 0.,
                end_x: 100.,
                start_y,
                end_y: start_y,
                start_height: 10.,
                end_height: 10.,
            },
            ..Default::default()
        };
        let graph = HomeFlow {
            nodes: ModelRc::new(VecModel::from(nodes)),
            links: ModelRc::new(VecModel::from(vec![
                flow("device", "one", 20., true),
                flow("device", "two", 50., true),
                flow("one", "direct", 20., false),
                flow("two", "proxy", 50., false),
            ])),
            ..Default::default()
        };
        let result = highlight(graph, "".into(), 50., 25., true);
        assert_eq!(result.tooltip, "device → one · 1");
        assert_eq!(
            result.nodes.iter().collect::<Vec<_>>(),
            [true, true, false, true, false]
        );
        assert_eq!(
            result.links.iter().collect::<Vec<_>>(),
            [true, false, true, false]
        );
    }

    #[test]
    fn a_ribbon_hit_uses_its_curved_area_and_supports_rtl() {
        let mut path = HomeFlowRibbon {
            start_x: 100.,
            end_x: 300.,
            start_y: 10.,
            end_y: 90.,
            start_height: 16.,
            end_height: 8.,
        };
        assert!(contains(&path, 200., 54.));
        assert!(!contains(&path, 200., 42.));
        assert!(!contains(&path, 301., 94.));
        path.start_x = 300.;
        path.end_x = 100.;
        assert!(contains(&path, 200., 54.));
        assert!(contains(&path, 105., 93.));
    }
}
