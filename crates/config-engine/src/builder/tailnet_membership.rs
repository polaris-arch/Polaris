//! Reconcile authenticated tailnet membership into exact mobile route claims.
//!
//! The caller proves the active endpoint binding, chooses which addresses need
//! the physical TUN, and submits the resulting routes to the current owner.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;

use super::endpoint_routes::MAX_TAILNET_RULE_BYTES;
use crate::user_config::collections::dedupe_trim;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TailnetIdentity {
    pub authority: String,
    pub epoch: Option<String>,
    pub stable_id: Option<String>,
    pub retired: bool,
}

impl TailnetIdentity {
    pub fn compatible(&self, other: &Self) -> bool {
        !self.retired
            && !other.retired
            && self.authority == other.authority
            && !matches!((&self.epoch, &other.epoch), (Some(a), Some(b)) if a != b)
            && !matches!((&self.stable_id, &other.stable_id), (Some(a), Some(b)) if a != b)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PeerOwner {
    pub endpoint: String,
    pub identity: TailnetIdentity,
    pub peer: String,
}

pub type Peers = Arc<BTreeMap<IpAddr, PeerOwner>>;
type PeerConflicts = Arc<BTreeMap<IpAddr, Vec<PeerOwner>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct PeerClaim<'a> {
    endpoint: &'a str,
    identity: &'a TailnetIdentity,
    peer: &'a str,
}

impl PeerOwner {
    fn claim(&self) -> PeerClaim<'_> {
        PeerClaim {
            endpoint: &self.endpoint,
            identity: &self.identity,
            peer: &self.peer,
        }
    }
}

impl PeerClaim<'_> {
    fn to_owner(self) -> PeerOwner {
        PeerOwner {
            endpoint: self.endpoint.to_owned(),
            identity: self.identity.clone(),
            peer: self.peer.to_owned(),
        }
    }
}

/// Only the fields used by mobile route membership.
#[derive(Clone, Copy)]
pub struct PeerObservation<'a> {
    pub id: Option<&'a str>,
    pub addresses: &'a [String],
    pub expired: bool,
    pub online: bool,
}

/// Count raw input, including duplicates or invalid values, before parsing.
#[must_use]
pub fn source_addresses_fit<'a>(addresses: impl IntoIterator<Item = &'a String>) -> bool {
    addresses
        .into_iter()
        .try_fold(0usize, |bytes, address| {
            bytes
                .checked_add(address.len())
                .filter(|bytes| *bytes <= MAX_TAILNET_RULE_BYTES)
        })
        .is_some()
}

pub fn normalize_source_hosts(addresses: impl IntoIterator<Item = String>) -> Vec<String> {
    dedupe_trim(
        addresses
            .into_iter()
            .filter_map(|address| {
                address
                    .trim()
                    .parse::<IpAddr>()
                    .ok()
                    .map(|ip| ip.to_string())
            })
            .collect::<Vec<_>>(),
    )
}

/// No malformed or unowned addresses may authorize withdrawal.
#[must_use]
pub fn complete_roster_addresses<'a>(
    self_addresses: &[String],
    peers: impl IntoIterator<Item = PeerObservation<'a>>,
) -> bool {
    let valid = |addresses: &[String]| {
        !addresses.is_empty()
            && addresses
                .iter()
                .all(|address| address.parse::<IpAddr>().is_ok())
    };
    valid(self_addresses)
        && peers.into_iter().all(|peer| {
            if peer.id.is_some_and(|id| !id.is_empty()) {
                valid(peer.addresses)
            } else {
                // Core can publish a statistics-only row without a netmap identity.
                peer.addresses.is_empty()
            }
        })
}

pub struct EndpointRoster<'a, P> {
    pub self_id: Option<&'a str>,
    pub self_addresses: &'a [String],
    pub running: bool,
    pub logged_out: bool,
    pub peers: P,
}

#[derive(Clone, Default)]
pub struct RouteMembership {
    pub desired: Peers,
    pub conflicts: PeerConflicts,
}

#[derive(Default)]
pub struct MembershipChanges {
    pub desired_changed: bool,
    pub has_route_warning: bool,
    pub unapplied: bool,
}

impl RouteMembership {
    pub fn reconcile<'a, P>(
        &mut self,
        events: impl IntoIterator<Item = (&'a str, EndpointRoster<'a, P>)>,
        binding: impl Fn(&str) -> Option<&'a TailnetIdentity>,
        gaps: &BTreeMap<String, BTreeSet<IpAddr>>,
        applied: &Peers,
        require_self_proof: bool,
    ) -> MembershipChanges
    where
        P: Clone + Iterator<Item = PeerObservation<'a>>,
    {
        if self.desired.is_empty() && self.conflicts.is_empty() && gaps.is_empty() {
            return MembershipChanges::default();
        }
        let mut complete = BTreeSet::new();
        let mut claims = BTreeMap::<IpAddr, (PeerClaim<'_>, bool, Vec<PeerClaim<'_>>)>::new();
        let mut fallback = false;
        let mut unknown = BTreeSet::new();
        for (id, event) in events {
            let Some(identity) = binding(id) else {
                continue;
            };
            if event.logged_out {
                complete.insert(id);
                continue;
            }
            let self_confirmed = !event.self_addresses.is_empty()
                && event
                    .self_id
                    .is_some_and(|stable_id| Some(stable_id) == identity.stable_id.as_deref());
            if !event.running || (require_self_proof && !self_confirmed) {
                continue;
            }
            if self_confirmed {
                // The admitted Running endpoint carries its full peer roster.
                // An omitted endpoint or a snapshot without confirmed self does not.
                complete.insert(id);
            }
            let Some(gaps) = gaps.get(id) else {
                continue;
            };
            let peers = event.peers;
            let expired: BTreeSet<&str> = peers
                .clone()
                .filter(|peer| peer.expired)
                .filter_map(|peer| peer.id)
                .collect();
            for peer in peers.filter(|peer| !peer.expired) {
                let peer_id = peer.id.filter(|id| !id.is_empty());
                if peer_id.is_some_and(|id| Some(id) == event.self_id || expired.contains(id)) {
                    continue;
                }
                for text in peer.addresses {
                    let Ok(ip) = text.parse::<IpAddr>() else {
                        continue;
                    };
                    if !gaps.contains(&ip) || event.self_addresses.contains(text) {
                        continue;
                    }
                    if let Some(peer_id) = peer_id.filter(|_| self_confirmed) {
                        Self::record_claim(
                            &mut claims,
                            ip,
                            PeerClaim {
                                endpoint: id,
                                identity,
                                peer: peer_id,
                            },
                            peer.online,
                        );
                    } else {
                        if self_confirmed {
                            unknown.insert(ip);
                        }
                        fallback |=
                            peer.online && (self_confirmed || !self.desired.contains_key(&ip));
                    }
                }
            }
        }

        let still_bound = |owner: &PeerOwner| binding(&owner.endpoint) == Some(&owner.identity);
        for (ip, owner) in self.desired.iter().chain(
            self.conflicts
                .iter()
                .flat_map(|(ip, owners)| owners.iter().map(move |owner| (ip, owner))),
        ) {
            if still_bound(owner) && !complete.contains(owner.endpoint.as_str()) {
                Self::record_claim(&mut claims, *ip, owner.claim(), false);
            }
        }

        let mut desired = Arc::clone(&self.desired);
        let retain = |ip: &IpAddr, owner: &PeerOwner| {
            !unknown.contains(ip)
                && claims
                    .get(ip)
                    .is_some_and(|(first, _, others)| others.is_empty() && *first == owner.claim())
        };
        if desired.iter().any(|(ip, owner)| !retain(ip, owner)) {
            Arc::make_mut(&mut desired).retain(|ip, owner| retain(ip, owner));
        }
        let mut conflicts = Arc::clone(&self.conflicts);
        let keep_conflict = |ip: &IpAddr| {
            claims.get(ip).is_some_and(|(_, online, others)| {
                !others.is_empty() || !online || unknown.contains(ip)
            })
        };
        if conflicts.keys().any(|ip| !keep_conflict(ip)) {
            Arc::make_mut(&mut conflicts).retain(|ip, _| keep_conflict(ip));
        }
        let mut unapplied = false;
        for (ip, (first, online, mut others)) in claims {
            if !others.is_empty() || conflicts.contains_key(&ip) {
                others.push(first);
                others.sort_unstable_by_key(|owner| (owner.endpoint, owner.peer));
                if !conflicts.get(&ip).is_some_and(|previous| {
                    previous
                        .iter()
                        .map(PeerOwner::claim)
                        .eq(others.iter().copied())
                }) {
                    Arc::make_mut(&mut conflicts)
                        .insert(ip, others.into_iter().map(PeerClaim::to_owner).collect());
                }
            } else if online && !unknown.contains(&ip) {
                if !desired.contains_key(&ip) {
                    Arc::make_mut(&mut desired).insert(ip, first.to_owner());
                }
                unapplied |= applied.get(&ip) != desired.get(&ip);
            }
        }
        let desired_changed = self.desired != desired;
        self.desired = desired;
        self.conflicts = conflicts;
        MembershipChanges {
            desired_changed,
            has_route_warning: fallback || self.conflicts.values().any(|owners| owners.len() > 1),
            unapplied,
        }
    }

    fn record_claim<'a>(
        claims: &mut BTreeMap<IpAddr, (PeerClaim<'a>, bool, Vec<PeerClaim<'a>>)>,
        ip: IpAddr,
        claim: PeerClaim<'a>,
        online: bool,
    ) {
        let (first, live, others) = claims.entry(ip).or_insert((claim, false, Vec::new()));
        if *first == claim {
            *live |= online;
        } else if !others.contains(&claim) {
            others.push(claim);
        }
    }
}
