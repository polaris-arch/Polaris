//! Only the Nodes page uses this projection. The Home picker and tray retain
//! their shared Name/Latency preference and are never filtered by this page.
use crate::runtime::view_preferences::{compare_nodes, NodeSort};
use polaris_slint_desktop_surface::NodeScope;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::slint_host) enum NodeListSort {
    Default,
    #[default]
    Name,
    Latency,
    Protocol,
}

impl NodeListSort {
    pub(super) const OPTIONS: [Self; 4] =
        [Self::Default, Self::Name, Self::Latency, Self::Protocol];

    pub(in crate::slint_host) fn from_id(id: &str) -> Option<Self> {
        Self::OPTIONS.into_iter().find(|sort| sort.id() == id)
    }

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Name => "name",
            Self::Latency => "lat",
            Self::Protocol => "proto",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Name => "nameDefault",
            Self::Latency => "latency",
            Self::Protocol => "protocol",
        }
    }

    pub(super) fn compare(
        self,
        (left_name, left_protocol, left_ms): (&str, &str, Option<u32>),
        (right_name, right_protocol, right_ms): (&str, &str, Option<u32>),
    ) -> Ordering {
        match self {
            Self::Default => Ordering::Equal,
            Self::Name => {
                compare_nodes(NodeSort::Name, (left_name, left_ms), (right_name, right_ms))
            }
            Self::Latency => compare_nodes(
                NodeSort::Latency,
                (left_name, left_ms),
                (right_name, right_ms),
            ),
            Self::Protocol => left_protocol
                .bytes()
                .map(|byte| byte.to_ascii_lowercase())
                .cmp(right_protocol.bytes().map(|byte| byte.to_ascii_lowercase())),
        }
    }
}

pub(super) fn matches(
    query: &str,
    protocol_filter: &str,
    name: &str,
    protocol: &str,
    source: Option<&str>,
    address_matches: bool,
) -> bool {
    (protocol_filter.is_empty() || protocol.eq_ignore_ascii_case(protocol_filter))
        && (query.is_empty()
            || address_matches
            || name.to_lowercase().contains(query)
            || source.is_some_and(|name| name.to_lowercase().contains(query)))
}

pub(super) fn display_scope<'a>(
    current: &'a str,
    scopes: &'a [NodeScope],
    exit_group: Option<(&'a str, bool)>,
    automatic: bool,
    locate: bool,
) -> &'a str {
    if let Some((target, changed)) = exit_group {
        if locate || current.is_empty() || (changed && !automatic) {
            return target;
        }
    }
    if scopes.iter().any(|scope| scope.id.as_str() == current) {
        current
    } else {
        "all"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_exit_changes_leave_the_browsed_group_until_explicit_locate() {
        let scopes = ["all", "manual", "mesh", "sub:one"].map(|id| NodeScope {
            id: id.into(),
            ..Default::default()
        });
        let changed = Some(("sub:one", true));
        assert_eq!(display_scope("", &scopes, changed, true, false), "sub:one");
        assert_eq!(display_scope("mesh", &scopes, changed, true, false), "mesh");
        assert_eq!(
            display_scope("mesh", &scopes, changed, true, true),
            "sub:one"
        );
        assert_eq!(
            display_scope("mesh", &scopes, changed, false, false),
            "sub:one"
        );
        assert_eq!(
            display_scope("sub:gone", &scopes, changed, true, false),
            "all"
        );
    }

    #[test]
    fn page_orders_are_ascending_and_keep_the_original_order_of_ties() {
        let nodes = [
            ("JP10", "vless", Some(200)),
            ("Jp01-MASQUE", "masque", Some(20)),
            ("JP02", "VMESS", None),
            ("JP01-H3", "vless", Some(20)),
            ("JP01", "vmess", None),
        ];
        let names = |sort| {
            let mut nodes = nodes;
            nodes.sort_by(|left, right| NodeListSort::compare(sort, *left, *right));
            nodes.map(|(name, _, _)| name)
        };
        assert_eq!(names(NodeListSort::Default), nodes.map(|(name, _, _)| name));
        assert_eq!(
            names(NodeListSort::Name),
            ["JP01", "JP01-H3", "Jp01-MASQUE", "JP02", "JP10"]
        );
        assert_eq!(
            names(NodeListSort::Latency),
            ["Jp01-MASQUE", "JP01-H3", "JP10", "JP01", "JP02"]
        );
        assert_eq!(
            names(NodeListSort::Protocol),
            ["Jp01-MASQUE", "JP10", "JP01-H3", "JP02", "JP01"]
        );
        for sort in NodeListSort::OPTIONS {
            assert_eq!(NodeListSort::from_id(sort.id()), Some(sort));
        }
        assert_eq!(NodeListSort::from_id("descending"), None);
    }

    #[test]
    fn protocol_is_an_and_filter_over_name_address_or_source_matches() {
        assert!(matches("beta", "vless", "BEta Node", "VLESS", None, false));
        assert!(matches(
            "team",
            "vless",
            "Beta",
            "VLESS",
            Some("Team EU"),
            false
        ));
        assert!(matches("192.0.2.", "vless", "Beta", "VLESS", None, true));
        assert!(!matches("beta", "vmess", "Beta", "vless", None, true));
        assert!(!matches("vless", "", "Beta", "vless", None, false));
        assert!(!matches("team", "vless", "Beta", "VLESS", None, false));
        assert!(matches("", "", "Beta", "vless", None, false));
    }
}
