//! Produce exact route and source changes for one authenticated iOS TUN.
//!
//! The provider owns persistence, Core readback and Network Extension
//! publication. Planning keeps the original exclusions as its only baseline.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::endpoint_routes::{
    mesh_force_routed_servers, tailnet_rule_file_base, tailnet_rule_file_json,
    tailscale_forced_route_cidrs, ObservedTailnetAddresses, MAX_TAILNET_RULE_BYTES,
};
use super::inbounds::tun_rule_targeted_servers;
use super::tailnet_membership::{
    complete_roster_addresses, normalize_source_hosts, source_addresses_fit, EndpointRoster,
    PeerObservation, PeerOwner, Peers, RouteMembership, TailnetIdentity,
};
use super::tun_route_exclude::{
    bypass_carve_guard_contains, mobile_tailnet_route_carve, normalize_tun_exclude_cidr,
};
use crate::singbox::Inbound;
use crate::user_config::app_config::UserConfig;
use crate::user_config::cidr::{cidr_contains, normalize_cidr, subtract_cidrs_bounded};
use crate::user_config::server_config::Protocol;

const MAX_NATIVE_EXCLUSIONS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IosNativeRoutePolicy {
    pub(super) ipv4: bool,
    pub(super) ipv6: bool,
    pub(super) own_lan: Vec<String>,
    pub(super) explicit: Vec<String>,
    pub(super) engaged: BTreeSet<String>,
}

impl IosNativeRoutePolicy {
    pub fn capture(config: &UserConfig, tun: &Inbound, own_lan: &[String]) -> Option<Self> {
        let addresses = tun
            .address
            .as_deref()
            .filter(|addresses| !addresses.is_empty())?;
        let engaged = mesh_force_routed_servers(
            &config.servers,
            config.effective_selected_server_id(),
            &tun_rule_targeted_servers(config),
        )
        .into_iter()
        .filter(|node| node.protocol == Protocol::Tailscale)
        .map(|node| node.id)
        .collect();
        Some(Self {
            ipv4: addresses.iter().any(|address| !address.contains(':')),
            ipv6: addresses.iter().any(|address| address.contains(':')),
            explicit: config
                .tun_config
                .as_ref()
                .and_then(|tun| tun.inbound_exclude_cidrs.as_deref())
                .unwrap_or_default()
                .iter()
                .filter_map(|prefix| normalize_tun_exclude_cidr(prefix))
                .collect(),
            own_lan: own_lan
                .iter()
                .filter_map(|prefix| normalize_cidr(prefix))
                .collect(),
            engaged,
        })
    }

    fn carve(&self, base: &[String], member: IpAddr) -> Option<String> {
        let address = member.to_string();
        let enabled = if member.is_ipv6() {
            self.ipv6
        } else {
            self.ipv4
        };
        if !enabled
            || bypass_carve_guard_contains(&address)
            || self
                .own_lan
                .iter()
                .any(|prefix| cidr_contains(prefix, &address))
        {
            return None;
        }
        mobile_tailnet_route_carve(base, &self.explicit, member)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IosTailnetRouteIntent {
    pub exclusions: IosNativeRoutePolicy,
    pub base: Vec<String>,
    pub endpoints: BTreeMap<String, BoundTailnet>,
    pub initial_hosts: ObservedTailnetAddresses,
    pub initial_applied: BTreeMap<IpAddr, PeerOwner>,
}

impl IosTailnetRouteIntent {
    /// Verify that the handed-off claims reproduce the host's exact table.
    pub fn handoff_exclusions(&self) -> Option<Vec<String>> {
        if self.endpoints.values().any(|binding| {
            binding.identity.retired
                || binding
                    .identity
                    .stable_id
                    .as_deref()
                    .is_none_or(str::is_empty)
        }) {
            return None;
        }
        for (ip, owner) in &self.initial_applied {
            let binding = self
                .endpoints
                .values()
                .find(|binding| binding.id == owner.endpoint)?;
            if !binding.participates
                || !self.exclusions.engaged.contains(&binding.id)
                || binding.identity != owner.identity
                || !self
                    .initial_hosts
                    .get(&binding.id)?
                    .contains(&ip.to_string())
            {
                return None;
            }
            self.exclusions.carve(&self.base, *ip)?;
        }
        self.exclusions_for(&self.initial_applied)
    }

    fn exclusions_for(&self, members: &BTreeMap<IpAddr, PeerOwner>) -> Option<Vec<String>> {
        let carve = members
            .keys()
            .filter_map(|address| self.exclusions.carve(&self.base, *address))
            .collect::<Vec<_>>();
        if carve.is_empty() && self.base.len() <= MAX_NATIVE_EXCLUSIONS {
            Some(self.base.clone())
        } else {
            subtract_cidrs_bounded(&self.base, &carve, MAX_NATIVE_EXCLUSIONS)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundTailnet {
    pub id: String,
    pub identity: TailnetIdentity,
    pub explicit_routes: Vec<String>,
    pub participates: bool,
}

#[derive(Deserialize)]
pub struct IosTailnetStatus {
    pub tag: String,
    pub running: bool,
    pub logged_out: bool,
    pub self_id: Option<String>,
    pub addresses: Vec<String>,
    pub peers: Vec<Peer>,
}

#[derive(Deserialize)]
pub struct Peer {
    pub id: Option<String>,
    pub addresses: Vec<String>,
    pub expired: bool,
    pub online: bool,
}

impl IosTailnetStatus {
    fn peers(&self) -> impl Clone + Iterator<Item = PeerObservation<'_>> {
        self.peers.iter().map(|peer| PeerObservation {
            id: peer.id.as_deref(),
            addresses: &peer.addresses,
            expired: peer.expired,
            online: peer.online,
        })
    }

    fn addresses(&self) -> impl Iterator<Item = &String> {
        self.addresses
            .iter()
            .chain(self.peers.iter().flat_map(|peer| &peer.addresses))
    }
}

pub struct IosTailnetPlanner {
    intent: Arc<IosTailnetRouteIntent>,
    hosts: ObservedTailnetAddresses,
    membership: RouteMembership,
    applied: Peers,
    retired: Arc<BTreeSet<String>>,
}

pub struct IosTailnetPlan {
    next: IosTailnetPlanner,
    pub sources: BTreeMap<String, IosRuleSource>,
    pub exclusions: Vec<String>,
}

#[derive(Serialize)]
pub struct IosRuleSource {
    pub content: String,
    pub write: bool,
}

impl IosTailnetPlanner {
    #[must_use]
    pub fn new(mut intent: IosTailnetRouteIntent) -> Self {
        let hosts = std::mem::take(&mut intent.initial_hosts);
        let applied = Arc::new(std::mem::take(&mut intent.initial_applied));
        Self {
            intent: Arc::new(intent),
            hosts,
            membership: RouteMembership {
                desired: applied.clone(),
                ..RouteMembership::default()
            },
            applied,
            retired: Arc::default(),
        }
    }

    /// Invalid or ambiguous identity is an error. An incomplete projection is
    /// omitted from this frame and leaves the previously accepted membership.
    pub fn plan(&self, frames: &[IosTailnetStatus]) -> Result<IosTailnetPlan, &'static str> {
        let mut accepted = Vec::new();
        let mut seen = BTreeSet::new();
        let mut hosts = self.hosts.clone();
        let mut retired = Arc::clone(&self.retired);
        for frame in frames {
            let Some(binding) = self.intent.endpoints.get(&frame.tag) else {
                continue;
            };
            let identity = &binding.identity;
            if !seen.insert(&binding.id) {
                return Err("tailnet route authority changed");
            }
            if identity.retired || retired.contains(&binding.id) {
                continue;
            }
            let self_id = frame.self_id.as_deref().filter(|id| !id.is_empty());
            let changed_self =
                frame.running && self_id.is_some() && self_id != identity.stable_id.as_deref();
            if frame.logged_out || changed_self {
                Arc::make_mut(&mut retired).insert(binding.id.clone());
                accepted.push((
                    binding.id.as_str(),
                    EndpointRoster {
                        self_id: None,
                        self_addresses: &[],
                        running: false,
                        logged_out: true,
                        peers: frame.peers(),
                    },
                ));
                continue;
            }
            if !frame.running || self_id.is_none() {
                continue;
            }
            if !source_addresses_fit(frame.addresses()) {
                return Err("tailnet input exceeds functional byte limit");
            }
            if !complete_roster_addresses(&frame.addresses, frame.peers()) {
                continue;
            }
            let observed = normalize_source_hosts(frame.addresses().cloned());
            let retained = hosts.entry(binding.id.clone()).or_default();
            let active: BTreeSet<_> = observed.iter().map(String::as_str).collect();
            retained.retain(|address| active.contains(address.as_str()));
            retained.extend(observed);
            *retained = normalize_source_hosts(std::mem::take(retained));
            accepted.push((
                binding.id.as_str(),
                EndpointRoster {
                    self_id,
                    self_addresses: &frame.addresses,
                    running: true,
                    logged_out: false,
                    peers: frame.peers(),
                },
            ));
        }

        let mut gaps = BTreeMap::new();
        for binding in self.intent.endpoints.values().filter(|binding| {
            binding.participates && self.intent.exclusions.engaged.contains(&binding.id)
        }) {
            let Some(addresses) = hosts.get(&binding.id) else {
                continue;
            };
            let gaps_for_node = addresses
                .iter()
                .filter_map(|address| address.parse::<IpAddr>().ok())
                .filter(|address| {
                    self.intent
                        .exclusions
                        .carve(&self.intent.base, *address)
                        .is_some()
                })
                .collect();
            gaps.insert(binding.id.clone(), gaps_for_node);
        }
        let mut membership = self.membership.clone();
        let bindings = self
            .intent
            .endpoints
            .values()
            .map(|binding| (binding.id.as_str(), &binding.identity))
            .collect::<BTreeMap<_, _>>();
        membership.reconcile(
            accepted,
            |id| bindings.get(id).copied(),
            &gaps,
            &self.applied,
            true,
        );
        let mut required_sources = BTreeSet::new();
        for (ip, owner) in membership.desired.iter().chain(self.applied.iter()) {
            if membership.desired.get(ip) != self.applied.get(ip) {
                required_sources.insert(tailnet_rule_file_base(&owner.endpoint));
            }
        }
        let exclusions = self
            .intent
            .exclusions_for(&membership.desired)
            .ok_or("tailnet native exclusion table exceeds its bound")?;
        let mut sources = BTreeMap::new();
        let mut total = 0;
        for binding in self.intent.endpoints.values() {
            let before = self.hosts.get(&binding.id);
            let after = hosts.get(&binding.id);
            let tag = tailnet_rule_file_base(&binding.id);
            let write = before != after;
            if !write && !required_sources.contains(&tag) {
                continue;
            }
            let bytes = tailnet_rule_file_json(&tailscale_forced_route_cidrs(
                after.map_or(&[], Vec::as_slice),
                &binding.explicit_routes,
            ));
            total += bytes.len();
            if total > MAX_TAILNET_RULE_BYTES
                || sources
                    .insert(
                        tag,
                        IosRuleSource {
                            content: bytes,
                            write,
                        },
                    )
                    .is_some()
            {
                return Err("tailnet source transaction exceeds its bound");
            }
        }
        Ok(IosTailnetPlan {
            next: Self {
                intent: self.intent.clone(),
                hosts,
                applied: membership.desired.clone(),
                membership,
                retired,
            },
            sources,
            exclusions,
        })
    }
}

impl IosTailnetPlan {
    /// Use only after the same-generation provider confirms both readbacks.
    pub fn confirm(self, planner: &mut IosTailnetPlanner) {
        *planner = self.next;
    }
}
