//! A traffic rule may precede a reported mesh range. Only the admitted
//! running report supplies ranges, and the visible row must match the save.
use polaris_config_engine::{
    builder::endpoint_routes::MeshRouteReport,
    user_config::{
        cidr::cidrs_overlap,
        rule::{Rule, RuleType},
        server_config::{is_mesh_node, ServerConfig},
    },
};
use polaris_slint_desktop_surface::{RoutingMeshWarning, RoutingMeshWarnings};
use serde_json::Value;
use slint::{ModelRc, VecModel};

use crate::{commands::rules::configured_rules_in_order, i18n::Lang, slint_host::words};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Warning {
    Overlap,
    PossibleOverlap,
    Unknown,
}

pub(super) struct RuleWarnings {
    revision: u64,
    rows: Vec<(String, Option<Warning>)>,
}

impl RuleWarnings {
    pub(super) fn classify(
        revision: u64,
        saved: Option<&Value>,
        report: &MeshRouteReport,
        matches_saved: bool,
    ) -> Option<Self> {
        let saved =
            saved.filter(|saved| saved["proxyMode"].as_str().unwrap_or("smart") == "smart")?;
        // The previous mobile presentation shows these hints only if a mesh
        // node participates in the saved topology.
        if cfg!(mobile)
            && !saved["servers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|server| serde_json::from_value::<ServerConfig>(server.clone()).ok())
                .any(|server| is_mesh_node(&server))
        {
            return None;
        }
        let known_ranges: Vec<&str> = if !matches_saved {
            Vec::new()
        } else if cfg!(mobile) {
            report
                .results
                .iter()
                .flat_map(|row| row.requested.iter().map(|range| range.cidr.as_str()))
                .collect()
        } else {
            report
                .results
                .iter()
                .flat_map(|row| row.effective.iter().flatten().map(String::as_str))
                .collect()
        };
        let incomplete = !matches_saved
            || report.total_candidate_count != report.snapshot.candidates.len()
            || report.results.len() != report.snapshot.candidates.len()
            || !report.unknown_reasons.is_empty()
            || report
                .snapshot
                .candidates
                .iter()
                .any(|node| node.match_cidrs.is_none() || !node.unknown_reasons.is_empty())
            || report
                .results
                .iter()
                .any(|row| row.effective.is_none() || !row.unknown_reasons.is_empty());
        let rules = configured_rules_in_order(saved, "route")?;
        let rows: Option<Vec<_>> = rules
            .into_iter()
            .map(|rule| {
                let rule: Rule = serde_json::from_value(rule.clone()).ok()?;
                let warning = match (
                    classify_rule(&rule, &known_ranges, incomplete),
                    cfg!(mobile),
                ) {
                    (Some(Warning::Overlap), true) if incomplete => Some(Warning::PossibleOverlap),
                    (Some(Warning::Unknown), true) => None,
                    (warning, _) => warning,
                };
                Some((rule.id, warning))
            })
            .collect();
        Some(Self {
            revision,
            rows: rows?,
        })
    }

    pub(super) fn model(&self, lang: Lang) -> RoutingMeshWarnings {
        let rows = self
            .rows
            .iter()
            .map(|(id, warning)| {
                let (label, explanation) = match warning {
                    Some(Warning::Overlap) if cfg!(mobile) => (
                        words(lang, "mobileMeshRouteEvidence", "possibleRuleOverlap"),
                        words(lang, "mobileMeshRouteEvidence", "possibleRuleOverlapKnown"),
                    ),
                    Some(Warning::PossibleOverlap) => (
                        words(lang, "mobileMeshRouteEvidence", "possibleRuleOverlap"),
                        words(
                            lang,
                            "mobileMeshRouteEvidence",
                            "possibleRuleOverlapUnknown",
                        ),
                    ),
                    Some(Warning::Overlap) => (
                        words(lang, "rules", "meshEvidenceOverlap"),
                        words(lang, "rules", "meshEvidenceOverlapTip"),
                    ),
                    Some(Warning::Unknown) => (
                        words(lang, "rules", "meshEvidenceUnknown"),
                        words(lang, "rules", "meshEvidenceUnknownTip"),
                    ),
                    None => ("", ""),
                };
                RoutingMeshWarning {
                    id: id.as_str().into(),
                    label: label.into(),
                    explanation: explanation.into(),
                    confirmed: *warning == Some(Warning::Overlap),
                }
            })
            .collect::<Vec<_>>();
        RoutingMeshWarnings {
            saved_revision: self.revision.to_string().into(),
            rows: ModelRc::new(VecModel::from(rows)),
        }
    }
}

fn classify_rule(rule: &Rule, known_ranges: &[&str], incomplete: bool) -> Option<Warning> {
    if !rule.enabled || rule.route_action().is_none() {
        return None;
    }
    let ranges: Vec<&str> = match rule.conditions.as_ref().filter(|items| !items.is_empty()) {
        Some(items) => items
            .iter()
            .filter(|item| item.type_field == RuleType::IpCidr)
            .flat_map(|item| item.values.iter().map(String::as_str))
            .collect(),
        None if rule.type_field == RuleType::IpCidr => {
            rule.values.iter().map(String::as_str).collect()
        }
        None => return None,
    };
    let mut ranges = ranges
        .into_iter()
        .map(str::trim)
        .filter(|range| !range.is_empty())
        .peekable();
    ranges.peek()?;
    if ranges.any(|range| {
        known_ranges
            .iter()
            .any(|prefix| cidrs_overlap(range, prefix))
    }) {
        return Some(Warning::Overlap);
    }
    incomplete.then_some(Warning::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_range_intersection_remains_a_hinted_overlap() {
        let rule: Rule = serde_json::from_value(serde_json::json!({
            "id": "rule", "type": "domain", "values": ["example.test"], "enabled": true, "action": "direct",
            "conditions": [
                {"type": "domain", "values": ["example.test"]},
                {"type": "sourceIpCidr", "values": ["192.0.2.0/24"]},
                {"type": "ipCidr", "values": ["2001:db8:1::/48"]}
            ]
        })).unwrap();
        assert_eq!(
            classify_rule(&rule, &["2001:db8:1:1::/64"], true),
            Some(Warning::Overlap)
        );
        assert_eq!(
            classify_rule(&rule, &["192.0.2.0/24"], true),
            Some(Warning::Unknown)
        );
        assert_eq!(classify_rule(&rule, &["192.0.2.0/24"], false), None);
        assert_eq!(classify_rule(&rule, &[], true), Some(Warning::Unknown));
    }
}
