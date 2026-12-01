//! The native TUN can stay alive while a watched Tailnet rule set learns peers.
//! Keep its acknowledged exclusions separate from the accepted Core graph.

use super::super::startup::RuleContentAck;
use super::*;
use polaris_singbox_grpc::daemon::RuntimeIdentity;
use polaris_singbox_grpc::SingBoxApiClient;
use std::sync::{Arc, Weak};

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerOwner {
    endpoint: String,
    identity: TailnetIdentity,
    peer: String,
}

type Peers = Arc<BTreeMap<IpAddr, PeerOwner>>;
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

enum RouteFailure {
    BeforeNative(String),
    PendingSource(Arc<PendingRouteSource>),
    SourceRevoked,
    Unconfirmed(String),
}

struct PendingRouteSource {
    transport: Weak<SingBoxApiClient>,
    accepted: RuntimeIdentity,
    expected: BTreeMap<String, String>,
    scope: MobileRouteScope,
    instance: i64,
    revision: u64,
}

#[derive(Clone, Copy)]
struct MobileRouteScope {
    generation: u64,
    token: Option<u64>,
    rejection_epoch: u64,
}

impl MobileRouteScope {
    fn is_current(self, state: &TailnetRouteState) -> bool {
        !state.limited
            && state.source_rejection_epoch == self.rejection_epoch
            && state.mobile_routes.generation == self.generation
            && state
                .active
                .as_ref()
                .filter(|context| context.generation == self.generation && !context.suspended)
                .map(|context| context.token)
                == self.token
    }
}

impl From<String> for RouteFailure {
    fn from(message: String) -> Self {
        Self::BeforeNative(message)
    }
}

impl From<&str> for RouteFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl RuleContentAck {
    pub(in crate::runtime::proxy) fn matches_route_graph(
        receipt: Option<Self>,
        accepted: &RuntimeIdentity,
        observed: &RuntimeIdentity,
    ) -> bool {
        match receipt {
            Some(Self::ManagedSource { revision, .. }) => {
                observed.incarnation == accepted.incarnation
                    && observed.effective_digest == accepted.effective_digest
                    && observed.applied_revision == revision
                    && revision >= accepted.applied_revision
            }
            _ => observed == accepted,
        }
    }
}

fn route_change_rule_sets(
    state: &TailnetRouteState,
    context: Option<&TailnetRouteContext>,
    peers: &BTreeMap<IpAddr, PeerOwner>,
) -> Result<BTreeMap<String, String>, RouteFailure> {
    let applied = &state.mobile_routes.applied;
    let added = peers
        .iter()
        .filter(|(ip, owner)| applied.get(*ip) != Some(*owner))
        .map(|(_, owner)| (owner, true));
    let removed = applied
        .iter()
        .filter(|(ip, owner)| peers.get(*ip) != Some(*owner))
        .map(|(_, owner)| (owner, false));
    let mut rule_sets = BTreeMap::new();
    // Include still-bound removals, even when no peer remains. Their source
    // receipt lets us restore exclusions on the newly published managed graph.
    for (owner, added) in added.chain(removed) {
        let Some((context, binding)) = context.and_then(|context| {
            context
                .bindings
                .get(&owner.endpoint)
                .map(|binding| (context, binding))
        }) else {
            if added {
                return Err("Tailnet route binding changed".into());
            }
            continue;
        };
        let current = &binding.identity;
        let rotated = current != &owner.identity;
        if rotated {
            if added {
                return Err("Tailnet route binding changed".into());
            }
            // A newly observed self on the same source tag can withdraw the
            // old owner's carve. It cannot certify an addition for that owner.
            if current.retired
                || owner.identity.retired
                || current.authority != owner.identity.authority
                || current.epoch != owner.identity.epoch
                || current.stable_id.is_none()
                || owner.identity.stable_id.is_none()
            {
                continue;
            }
        }
        let Some(history) = state.history.get(&owner.endpoint).filter(|history| {
            history.identity.as_ref() == Some(current)
                && (!rotated || history.fresh_token == Some(context.token))
        }) else {
            if added {
                return Err("Tailnet route history changed".into());
            }
            continue;
        };
        let tag = tailnet_rule_file_base(&owner.endpoint);
        if let std::collections::btree_map::Entry::Vacant(entry) = rule_sets.entry(tag) {
            let source = canonical_content(&binding.server, &history.hosts)?;
            entry.insert(polaris_updater::sha256_hex(source.as_bytes()));
        }
    }
    Ok(rule_sets)
}

pub(super) fn participates(
    graph: &SingBoxConfig,
    mode: &str,
    id: &str,
    binding: &TailnetRouteBinding,
) -> bool {
    use polaris_config_engine::singbox::OneOrMany;

    let tag = tailnet_rule_file_base(id);
    graph.route.as_ref().is_some_and(|route| {
        route.rules.iter().any(|rule| {
            matches!(&rule.rule_set, Some(OneOrMany::One(value)) if value == &tag)
                && rule.clash_mode.as_deref().is_none_or(|value| value == mode)
                && rule.action.as_deref() == Some("route")
                && rule.outbound.as_deref() == Some(binding.tag.as_str())
        })
    })
}

#[derive(Clone, Default)]
pub(super) struct MobileTailnetRoutes {
    generation: u64,
    desired: Peers,
    conflicts: PeerConflicts,
    applied: Peers,
    exclusions: Option<Arc<Vec<String>>>,
    attempted: Option<Peers>,
    pending_source: Option<Arc<PendingRouteSource>>,
    source_read_requested: bool,
    next_source_read_at: Option<tokio::time::Instant>,
    source_rechecked_through: Option<(i64, u64)>,
    updating: bool,
    native_unconfirmed: bool,
}

impl MobileTailnetRoutes {
    pub(super) fn observe(
        &mut self,
        context: &TailnetRouteContext,
        events: &[TailscaleStatusEvent],
        gaps: &BTreeMap<String, BTreeSet<IpAddr>>,
        require_self_proof: bool,
    ) -> bool {
        if self.generation != context.generation {
            *self = Self {
                generation: context.generation,
                ..Self::default()
            };
        }
        if self.desired.is_empty() && self.conflicts.is_empty() && gaps.is_empty() {
            return false;
        }
        let mut complete = BTreeSet::new();
        let mut claims = BTreeMap::<IpAddr, (PeerClaim<'_>, bool, Vec<PeerClaim<'_>>)>::new();
        let mut fallback = false;
        let mut unknown = BTreeSet::new();
        for event in events {
            let Some(binding) = context.bindings.get(&event.server_id) else {
                continue;
            };
            if crate::runtime::tailscale_status::is_definitive_logged_out(event) {
                complete.insert(event.server_id.as_str());
                continue;
            }
            let own_stable_id = event
                .details
                .self_peer
                .as_ref()
                .and_then(|peer| peer.stable_id.as_deref().filter(|id| !id.is_empty()));
            let self_confirmed = !event.tailscale_ips.is_empty()
                && own_stable_id.is_some()
                && own_stable_id == binding.identity.stable_id.as_deref();
            if !event.logged_in || !event.exit_ready() || (require_self_proof && !self_confirmed) {
                continue;
            }
            if self_confirmed {
                // The admitted Running endpoint carries its full peer roster.
                // An omitted endpoint or a snapshot without confirmed self does not.
                complete.insert(event.server_id.as_str());
            }
            let Some(gaps) = gaps.get(&event.server_id) else {
                continue;
            };
            let peers = event
                .details
                .user_groups
                .iter()
                .flat_map(|group| &group.peers);
            let expired: BTreeSet<&str> = peers
                .clone()
                .filter(|peer| peer.details.expired)
                .filter_map(|peer| peer.stable_id.as_deref())
                .collect();
            for peer in peers.filter(|peer| !peer.details.expired) {
                let peer_id = peer.stable_id.as_deref().filter(|id| !id.is_empty());
                if peer_id.is_some_and(|id| Some(id) == own_stable_id || expired.contains(id)) {
                    continue;
                }
                for text in &peer.details.tailscale_ips {
                    let Ok(ip) = text.parse::<IpAddr>() else {
                        continue;
                    };
                    if !gaps.contains(&ip) || event.tailscale_ips.contains(text) {
                        continue;
                    }
                    if let Some(peer_id) = peer_id.filter(|_| self_confirmed) {
                        Self::record_claim(
                            &mut claims,
                            ip,
                            PeerClaim {
                                endpoint: &event.server_id,
                                identity: &binding.identity,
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

        let still_bound = |owner: &PeerOwner| {
            context
                .bindings
                .get(&owner.endpoint)
                .is_some_and(|binding| binding.identity == owner.identity)
        };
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
                unapplied |= self.applied.get(&ip) != desired.get(&ip);
            }
        }
        if self.desired != desired {
            self.attempted = None;
            self.pending_source = None;
            self.source_rechecked_through = None;
            self.desired = desired;
        }
        self.conflicts = conflicts;
        // Defer advice until the qualified native update settles. A Core that
        // does not provide exact peer identity retains the existing notice.
        fallback
            || self.conflicts.values().any(|owners| owners.len() > 1)
            || (unapplied && self.attempted.as_ref() == Some(&self.desired))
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

    pub(super) fn restore_failed(&self, generation: u64) -> bool {
        self.generation == generation
            && (self.native_unconfirmed
                || (self.attempted.as_ref() == Some(&self.desired)
                    && self
                        .applied
                        .iter()
                        .any(|(ip, owner)| self.desired.get(ip) != Some(owner))))
    }

    fn needs_update(&self, generation: u64) -> bool {
        self.generation == generation
            && (self.applied != self.desired || self.native_unconfirmed)
            && self.attempted.as_ref() != Some(&self.desired)
    }

    fn submit(&self, generation: u64) -> Option<Peers> {
        self.needs_update(generation)
            .then(|| Arc::clone(&self.desired))
    }

    fn has_pending_source(&self) -> bool {
        self.pending_source.is_some()
            && !self.native_unconfirmed
            && self.attempted.as_ref() == Some(&self.desired)
    }

    fn observe_source_publication(&mut self) {
        self.source_read_requested |= self.updating || self.has_pending_source();
    }

    fn source_read_ready(&self) -> bool {
        self.source_read_requested && self.has_pending_source()
    }

    fn take_source_read(&mut self) -> Option<(Arc<PendingRouteSource>, tokio::time::Instant)> {
        if !self.source_read_ready() {
            return None;
        }
        self.source_read_requested = false;
        let now = tokio::time::Instant::now();
        let due = self.next_source_read_at.map_or(now, |next| next.max(now));
        self.next_source_read_at = Some(due + std::time::Duration::from_secs(1));
        Some((self.pending_source.as_ref()?.clone(), due))
    }

    fn settle_published_source(
        &mut self,
        transport: *const SingBoxApiClient,
        active: &RuntimeIdentity,
        receipt: RuleContentAck,
        observed_sources: &BTreeMap<String, String>,
    ) -> bool {
        let Some(pending) = self.pending_source.as_deref() else {
            return false;
        };
        let RuleContentAck::ManagedSource { instance, revision } = receipt else {
            return false;
        };
        if self.native_unconfirmed
            || !std::ptr::eq(pending.transport.as_ptr(), transport)
            || self.attempted.as_ref() != Some(&self.desired)
            || instance != pending.instance
            || revision < pending.revision
            || self.source_rechecked_through.is_some_and(
                |(previous_instance, previous_revision)| {
                    previous_instance == instance && previous_revision >= revision
                },
            )
            || !RuleContentAck::matches_route_graph(Some(receipt), &pending.accepted, active)
            || !pending
                .expected
                .iter()
                .all(|(tag, digest)| observed_sources.get(tag) == Some(digest))
        {
            return false;
        }
        self.pending_source = None;
        self.source_read_requested = false;
        self.attempted = None;
        self.source_rechecked_through = Some((instance, revision));
        true
    }

    fn finish(&mut self, submitted: Peers, result: Result<(Peers, Vec<String>), RouteFailure>) {
        self.pending_source = None;
        let publication_observed = std::mem::take(&mut self.source_read_requested);
        match result {
            Ok((applied, exclusions)) => {
                self.exclusions = (!applied.is_empty()).then(|| Arc::new(exclusions));
                self.applied = if applied == submitted {
                    Arc::clone(&submitted)
                } else {
                    applied
                };
                self.native_unconfirmed = false;
            }
            Err(error) => {
                let message = match error {
                    RouteFailure::BeforeNative(message) => message,
                    RouteFailure::PendingSource(source) => {
                        if self.desired == submitted && !self.native_unconfirmed {
                            // Read once after registration so a replay received during the
                            // first ACK wait cannot be lost.
                            self.source_read_requested = publication_observed
                                || self.source_rechecked_through.is_none_or(
                                    |(instance, revision)| {
                                        instance != source.instance || revision < source.revision
                                    },
                                );
                            self.pending_source = Some(source);
                        }
                        "Tailnet rule-set update not acknowledged by Core".into()
                    }
                    RouteFailure::SourceRevoked => {
                        self.attempted = None;
                        return;
                    }
                    RouteFailure::Unconfirmed(message) => {
                        // A generic failure does not attest which table the OS
                        // retained. Keep the visible fallback until we receive
                        // a new exact native receipt or this tunnel stops.
                        self.native_unconfirmed = true;
                        message
                    }
                };
                log::warn!("Mobile Tailnet route update not confirmed: {message}");
            }
        }
        self.attempted = Some(submitted);
    }
}

impl ProxyRuntime {
    fn finish_mobile_tailnet_routes(
        &self,
        generation: u64,
        submitted: Peers,
        result: Result<(Peers, Vec<String>), RouteFailure>,
    ) -> bool {
        let _publication = self.gate.lock_generation_publication();
        let Ok(mut state) = self.tailnet_routes.lock() else {
            return false;
        };
        if state.mobile_routes.generation != generation || self.gate.generation() != generation {
            return false;
        }
        let result = match result {
            Err(RouteFailure::PendingSource(ref source)) if !source.scope.is_current(&state) => {
                Err(RouteFailure::SourceRevoked)
            }
            result => result,
        };
        state.mobile_routes.finish(submitted, result);
        let current = state.active.clone().filter(|context| !context.suspended);
        if let Some(context) = current {
            let status = self.mesh.tailscale_status_snapshot(true).statuses;
            self.refresh_tailnet_reconnect(&mut state, &context, &status)
        } else {
            let stamp = if state.mobile_routes.restore_failed(generation) {
                self.coex.accepted_config_generation().unwrap_or(0)
            } else {
                0
            };
            self.tailnet_reconnect_config.swap(stamp, Ordering::SeqCst) != stamp
        }
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn mobile_tailnet_rule_sets_for_test(
        &self,
        generation: u64,
    ) -> Option<BTreeMap<String, String>> {
        let state = self.tailnet_routes.lock().unwrap();
        let submitted = state.mobile_routes.submit(generation)?;
        route_change_rule_sets(&state, state.active.as_ref(), &submitted).ok()
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn settle_mobile_tailnet_for_test(
        &self,
        generation: u64,
        confirmed: Option<bool>,
    ) -> bool {
        let submitted = {
            let state = self.tailnet_routes.lock().unwrap();
            assert!(!state.mobile_routes.updating);
            state.mobile_routes.submit(generation)
        };
        let Some(submitted) = submitted else {
            return false;
        };
        let result = match confirmed {
            Some(true) => Ok((Arc::clone(&submitted), Vec::new())),
            Some(false) => Err(RouteFailure::BeforeNative("fixture retained".into())),
            None => Err(RouteFailure::Unconfirmed("fixture unconfirmed".into())),
        };
        self.finish_mobile_tailnet_routes(generation, submitted, result);
        true
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl ProxyRuntime {
    pub(in crate::runtime::proxy) fn retain_mobile_tailnet_routes(
        &self,
        generation: u64,
        typed: &UserConfig,
        generated: &SingBoxConfig,
    ) {
        use polaris_config_engine::builder::mesh_mode::selected_mode;
        use polaris_config_engine::builder::tun_route_exclude::normalize_tun_exclude_cidr;
        use polaris_config_engine::user_config::cidr::cidr_contains;

        let Ok(mut state) = self.tailnet_routes.lock() else {
            return;
        };
        let TailnetRouteState {
            active,
            mobile_routes,
            ..
        } = &mut *state;
        if mobile_routes.generation != generation
            || (mobile_routes.desired.is_empty() && mobile_routes.conflicts.is_empty())
        {
            return;
        }
        let mode = selected_mode(typed);
        let explicit = typed
            .tun_config
            .as_ref()
            .and_then(|tun| tun.inbound_exclude_cidrs.as_deref())
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| normalize_tun_exclude_cidr(entry))
            .collect::<Vec<_>>();
        let retain = |ip: &IpAddr, owner: &PeerOwner| {
            active
                .as_ref()
                .and_then(|context| context.bindings.get(&owner.endpoint))
                .is_some_and(|binding| {
                    binding.identity == owner.identity
                        && participates(generated, mode, &owner.endpoint, binding)
                })
                && !explicit
                    .iter()
                    .any(|entry| cidr_contains(entry, &ip.to_string()))
        };
        Arc::make_mut(&mut mobile_routes.desired).retain(|ip, owner| retain(ip, owner));
        Arc::make_mut(&mut mobile_routes.conflicts).retain(|ip, owners| {
            owners.retain(|owner| retain(ip, owner));
            !owners.is_empty()
        });
    }

    pub(in crate::runtime::proxy) async fn restore_mobile_tailnet_before_tun_change(
        self: &Arc<Self>,
        generation: u64,
        next: &SingBoxConfig,
    ) -> bool {
        let needs_restore = {
            let Ok(state) = self.tailnet_routes.lock() else {
                return false;
            };
            let routes = &state.mobile_routes;
            if routes.generation != generation
                || (routes.applied.is_empty() && !routes.native_unconfirmed)
            {
                return true;
            }
            let Ok(baseline) = self.runtime_config_baseline.read() else {
                return false;
            };
            let Some(baseline) = baseline
                .as_ref()
                .filter(|entry| entry.generation == generation)
            else {
                return false;
            };
            let tun = |config: &SingBoxConfig| {
                config
                    .inbounds
                    .iter()
                    .filter(|entry| entry.type_field == "tun")
                    .cloned()
                    .collect::<Vec<_>>()
            };
            tun(&baseline.generated) != tun(next)
        };
        if !needs_restore {
            return true;
        }
        let restored = self
            .apply_mobile_tailnet_routes(generation, Peers::default(), true)
            .await;
        if restored {
            if let Ok(mut state) = self.tailnet_routes.lock() {
                if state.mobile_routes.generation == generation {
                    state.mobile_routes.attempted = None;
                }
            }
            self.schedule_mobile_tailnet_routes(generation);
        }
        restored
    }

    pub(in crate::runtime::proxy) fn schedule_mobile_tailnet_routes(
        self: &Arc<Self>,
        generation: u64,
    ) {
        self.schedule_mobile_tailnet_work(generation, false);
    }

    pub(in crate::runtime::proxy) fn mobile_tailnet_status_received(
        self: &Arc<Self>,
        generation: u64,
    ) {
        self.schedule_mobile_tailnet_work(generation, true);
    }

    fn schedule_mobile_tailnet_work(self: &Arc<Self>, generation: u64, status_received: bool) {
        let apply_pending = self.mobile_tailnet_core_apply_pending();
        let Ok(mut state) = self.tailnet_routes.lock() else {
            return;
        };
        if state.limited
            || state.mobile_routes.generation != generation
            || self.gate.generation() != generation
        {
            return;
        }
        if state
            .mobile_routes
            .pending_source
            .as_ref()
            .is_some_and(|pending| !pending.scope.is_current(&state))
        {
            state.mobile_routes.pending_source = None;
            state.mobile_routes.source_read_requested = false;
            state.mobile_routes.attempted = None;
        }
        let routes = &mut state.mobile_routes;
        if status_received {
            routes.observe_source_publication();
        }
        if apply_pending
            || routes.updating
            || !(routes.needs_update(generation) || routes.source_read_ready())
        {
            return;
        }
        routes.updating = true;
        drop(state);
        let runtime = Arc::clone(self);
        // Unlike a read-only relay, a native apply has to settle even if the
        // old management API epoch is retired while its receipt is in flight.
        tokio::spawn(async move {
            runtime.update_mobile_tailnet_routes(generation).await;
        });
    }

    pub(in crate::runtime::proxy) fn reconsider_mobile_tailnet_sources(
        self: &Arc<Self>,
        generation: u64,
        client: &Arc<SingBoxApiClient>,
        active: &RuntimeIdentity,
        receipt: RuleContentAck,
        observed_sources: &BTreeMap<String, String>,
    ) {
        if self.gate.generation() != generation || !client.captured_transport_live() {
            return;
        }
        let retry = self.tailnet_routes.lock().is_ok_and(|mut state| {
            state
                .mobile_routes
                .pending_source
                .as_ref()
                .is_some_and(|pending| {
                    pending.scope.generation == generation && pending.scope.is_current(&state)
                })
                && state.mobile_routes.settle_published_source(
                    Arc::as_ptr(client),
                    active,
                    receipt,
                    observed_sources,
                )
        });
        if retry {
            self.schedule_mobile_tailnet_routes(generation);
        }
    }

    async fn update_mobile_tailnet_routes(self: &Arc<Self>, generation: u64) {
        loop {
            let apply_pending = self.mobile_tailnet_core_apply_pending();
            let source_read = {
                let Ok(mut state) = self.tailnet_routes.lock() else {
                    return;
                };
                let limited = state.limited
                    || state
                        .active
                        .as_ref()
                        .is_some_and(|context| context.suspended);
                let routes = &mut state.mobile_routes;
                if routes.generation != generation {
                    return;
                }
                if self.gate.generation() != generation
                    || self.coex.accepted_config_generation().is_none()
                    || apply_pending
                    || limited
                {
                    routes.updating = false;
                    return;
                }
                if routes.needs_update(generation) {
                    None
                } else if let Some(read) = routes.take_source_read() {
                    Some(read)
                } else {
                    routes.updating = false;
                    return;
                }
            };
            if let Some((pending, due)) = source_read {
                tokio::time::sleep_until(due).await;
                self.recheck_mobile_tailnet_source(&pending).await;
                continue;
            }

            let _switch = self.switch_serial.lock().await;
            if self.gate.generation() != generation || self.mobile_tailnet_core_apply_pending() {
                continue;
            }
            let submitted = self.tailnet_routes.lock().ok().and_then(|state| {
                if state.limited
                    || state
                        .active
                        .as_ref()
                        .is_some_and(|context| context.suspended)
                {
                    return None;
                }
                state.mobile_routes.submit(generation)
            });
            if let Some(submitted) = submitted {
                self.apply_mobile_tailnet_routes(generation, submitted, false)
                    .await;
            }
        }
    }

    fn same_config_newer_graph(
        accepted: &RuntimeIdentity,
        previous_revision: u64,
        observed: &RuntimeIdentity,
    ) -> bool {
        observed.applied_revision > previous_revision
            && observed.applied_revision >= accepted.applied_revision
            && observed.incarnation == accepted.incarnation
            && observed.effective_digest == accepted.effective_digest
    }

    async fn recheck_mobile_tailnet_source(self: &Arc<Self>, pending: &Arc<PendingRouteSource>) {
        use super::super::startup::rule_content_ack_response;

        let Some(client) = pending.transport.upgrade() else {
            return;
        };
        let current = || {
            self.gate.generation() == pending.scope.generation
                && client.captured_transport_live()
                && !self.mobile_tailnet_core_apply_pending()
                && self.tailnet_routes.lock().is_ok_and(|state| {
                    pending.scope.is_current(&state)
                        && state.mobile_routes.has_pending_source()
                        && state
                            .mobile_routes
                            .pending_source
                            .as_ref()
                            .is_some_and(|source| Arc::ptr_eq(source, pending))
                })
        };
        // Only STATUS, or the handoff from the initial wait, requests
        // a read. A failed RPC or an overtaking graph gets one retry.
        for retry in [false, true] {
            if retry {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            if !current() {
                return;
            }
            let Ok(status) = client
                .get_rule_set_status(pending.expected.keys().cloned().collect())
                .await
            else {
                continue;
            };
            if !current() {
                return;
            }
            let Some(receipt @ RuleContentAck::ManagedSource { revision, .. }) =
                rule_content_ack_response(&pending.expected, &status, pending.instance, true)
            else {
                return;
            };
            if revision < pending.revision {
                return;
            }
            let Ok(caps) = client.get_runtime_capabilities().await else {
                continue;
            };
            let Some(active) = caps.active.as_ref().filter(|_| current()) else {
                return;
            };
            if RuleContentAck::matches_route_graph(Some(receipt), &pending.accepted, active) {
                self.reconsider_mobile_tailnet_sources(
                    pending.scope.generation,
                    &client,
                    active,
                    receipt,
                    &pending.expected,
                );
                return;
            }
            if !Self::same_config_newer_graph(&pending.accepted, revision, active) {
                if let Ok(mut state) = self.tailnet_routes.lock() {
                    let routes = &mut state.mobile_routes;
                    if routes
                        .pending_source
                        .as_ref()
                        .is_some_and(|source| Arc::ptr_eq(source, pending))
                    {
                        routes.pending_source = None;
                        routes.source_read_requested = false;
                    }
                }
                return;
            }
        }
    }

    async fn apply_mobile_tailnet_routes(
        &self,
        generation: u64,
        submitted: Peers,
        restore_baseline: bool,
    ) -> bool {
        let result = self
            .dispatch_mobile_tailnet_routes(generation, &submitted, restore_baseline)
            .await;
        let confirmed = result.is_ok();
        if self.finish_mobile_tailnet_routes(generation, submitted, result) {
            notify_tailnet_reconnect_changed();
        }
        confirmed
    }

    async fn dispatch_mobile_tailnet_routes(
        &self,
        generation: u64,
        submitted: &Peers,
        restore_baseline: bool,
    ) -> Result<(Peers, Vec<String>), RouteFailure> {
        use super::super::startup::{poll_rule_content_ack, RuleContentProgress};
        use polaris_config_engine::builder::helpers::host_to_exclude_cidr;
        use polaris_config_engine::builder::tun_route_exclude::normalize_tun_exclude_cidr;
        use polaris_config_engine::user_config::cidr::{cidr_contains, subtract_cidrs};
        use std::time::Duration;

        let (active, expected, base, carve, peers, rule_sets, unconfirmed, scope) = {
            // Keep publication outside the network waits. The native CAS below
            // also authenticates the current Core graph and original VPN owner.
            let _publication = self.gate.lock_generation_publication();
            let state = self
                .tailnet_routes
                .lock()
                .map_err(|_| "Tailnet route state poisoned")?;
            // Before a TUN change the old binding is suspended for writes,
            // but its source still belongs to the graph being restored.
            let context = state.active.as_ref().filter(|context| {
                context.generation == generation && (!context.suspended || restore_baseline)
            });
            let current = self
                .current_config
                .read()
                .map_err(|_| "Missing accepted config")?;
            let baseline = self
                .runtime_config_baseline
                .read()
                .map_err(|_| "Missing Core graph")?;
            let baseline = baseline
                .as_ref()
                .filter(|baseline| baseline.generation == generation)
                .ok_or("Tailnet route generation changed")?;
            let (tun, _, _) = baseline
                .mobile_tun_for_tailnet_notice()
                .ok_or("Mobile TUN unavailable")?;
            let base = tun.route_exclude_address.as_deref().unwrap_or_default();
            let explicit = current
                .as_ref()
                .and_then(|value| value.pointer("/tunConfig/inboundExcludeCidrs"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|value| normalize_tun_exclude_cidr(value.as_str()?))
                .collect::<Vec<_>>();
            let mut peers = BTreeMap::new();
            let mut carve = Vec::new();
            for (ip, owner) in submitted.iter() {
                let ip_text = ip.to_string();
                if !base.iter().any(|prefix| cidr_contains(prefix, &ip_text))
                    || explicit
                        .iter()
                        .any(|prefix| cidr_contains(prefix, &ip_text))
                {
                    continue;
                }
                if let Some(host) = host_to_exclude_cidr(&ip_text) {
                    carve.push(host);
                    peers.insert(*ip, owner.clone());
                }
            }
            let rule_sets = route_change_rule_sets(&state, context, &peers)?;
            let active = baseline
                .observed_active
                .clone()
                .ok_or("Core graph not acknowledged")?;
            let expected = state
                .mobile_routes
                .exclusions
                .as_deref()
                .map_or_else(|| base.to_vec(), Vec::clone);
            (
                active,
                expected,
                base.to_vec(),
                carve,
                Arc::new(peers),
                rule_sets,
                state.mobile_routes.native_unconfirmed,
                MobileRouteScope {
                    generation,
                    token: context.map(|context| context.token),
                    rejection_epoch: state.source_rejection_epoch,
                },
            )
        };
        let target = if carve.is_empty() {
            base
        } else {
            subtract_cidrs(&base, &carve)
        };
        let scope_current = || {
            restore_baseline
                || self.tailnet_routes.lock().is_ok_and(|state| {
                    scope.is_current(&state) && state.mobile_routes.desired == *submitted
                })
        };
        if !scope_current() {
            return Err(RouteFailure::SourceRevoked);
        }
        if expected == target && unconfirmed {
            return Err("Previously submitted native route settings remain unconfirmed".into());
        }
        if expected == target && rule_sets.is_empty() {
            return Ok((peers, target));
        }
        let client = self
            .runtime_management_client(generation)
            .await
            .map_err(|()| "Captured Core transport unavailable")?;
        if !client.captured_transport_live() {
            return Err("Captured Core transport unavailable".into());
        }
        let transport = &client;
        let client = transport.as_ref();
        let is_current = || {
            self.gate.generation() == generation
                && client.captured_transport_live()
                && scope_current()
        };
        let defer = |instance, revision| {
            RouteFailure::PendingSource(Arc::new(PendingRouteSource {
                transport: Arc::downgrade(transport),
                accepted: active.clone(),
                expected: rule_sets.clone(),
                scope,
                instance,
                revision,
            }))
        };
        let ack = if rule_sets.is_empty() {
            None
        } else {
            let progress = poll_rule_content_ack(
                &rule_sets,
                None,
                true,
                |tags| client.get_rule_set_status(tags),
                is_current,
                Duration::from_millis(50),
            )
            .await;
            if !scope_current() {
                return Err(RouteFailure::SourceRevoked);
            }
            match progress {
                RuleContentProgress::Acknowledged(receipt) => Some(receipt),
                RuleContentProgress::Pending { instance, revision } if !restore_baseline => {
                    return Err(defer(instance, revision));
                }
                _ => return Err("Tailnet rule-set update not acknowledged by Core".into()),
            }
        };
        let retryable = match ack {
            Some(RuleContentAck::ManagedSource { instance, revision }) if !restore_baseline => {
                Some((instance, revision))
            }
            _ => None,
        };
        let caps = client.get_runtime_capabilities().await.map_err(|error| {
            if !scope_current() {
                RouteFailure::SourceRevoked
            } else if let Some((instance, revision)) = retryable.filter(|_| is_current()) {
                defer(instance, revision)
            } else {
                error.to_string().into()
            }
        })?;
        if !scope_current() {
            return Err(RouteFailure::SourceRevoked);
        }
        if !is_current() {
            return Err("Core graph changed before route update".into());
        }
        let observed = caps
            .active
            .as_ref()
            .ok_or("Core graph changed before route update")?;
        if !RuleContentAck::matches_route_graph(ack, &active, observed) {
            if let Some((instance, revision)) = retryable
                .filter(|(_, revision)| Self::same_config_newer_graph(&active, *revision, observed))
            {
                return Err(defer(instance, revision));
            }
            return Err("Core graph changed before route update".into());
        }
        self.apply_bound_mobile_routes(
            generation,
            observed,
            caps.control_revision,
            &expected,
            &target,
        )
        .await?;
        Ok((peers, target))
    }

    async fn apply_bound_mobile_routes(
        &self,
        generation: u64,
        active: &polaris_singbox_grpc::daemon::RuntimeIdentity,
        control_revision: u64,
        expected: &[String],
        target: &[String],
    ) -> Result<(), RouteFailure> {
        #[cfg(target_os = "ios")]
        {
            let receipt = self
                .ios_ready_session
                .read()
                .ok()
                .and_then(|state| {
                    state
                        .as_ref()
                        .filter(|owner| owner.generation == generation && owner.stopped.is_none())
                        .and_then(|owner| owner.ready.clone())
                })
                .ok_or("Original iOS provider no longer ready")?;
            let graph = tauri_plugin_polaris_ios::TailnetRouteGraph {
                incarnation: active.incarnation.clone(),
                applied_revision: active.applied_revision,
                effective_digest: active.effective_digest.clone(),
                control_revision,
            };
            use tauri_plugin_polaris_ios::TailnetRouteOutcome;
            match tauri_plugin_polaris_ios::apply_tailnet_route_exclusions(
                &receipt, &graph, expected, target,
            )
            .await
            {
                TailnetRouteOutcome::Applied => Ok(()),
                TailnetRouteOutcome::Retained(message) => Err(message.into()),
                TailnetRouteOutcome::Unconfirmed(message) => {
                    Err(RouteFailure::Unconfirmed(message))
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            let owner = self
                .android_main_token
                .lock()
                .ok()
                .and_then(|state| {
                    state
                        .as_ref()
                        .filter(|owner| {
                            owner.start_confirmed
                                && !owner.stop_only
                                && !owner.historic_unknown
                                && owner.stop_inflight.is_none()
                        })
                        .and_then(|owner| owner.exact_target.clone())
                })
                .filter(|_| self.gate.generation() == generation)
                .ok_or("Original Android VPN no longer ready")?;
            use super::super::android_bridge::AndroidTailnetRouteOutcome;
            match super::super::android_bridge::apply_tailnet_route_exclusions(
                &owner,
                &active.incarnation,
                active.applied_revision,
                &active.effective_digest,
                control_revision,
                expected,
                target,
            )
            .await
            {
                AndroidTailnetRouteOutcome::Applied => Ok(()),
                AndroidTailnetRouteOutcome::Retained(message) => Err(message.into()),
                AndroidTailnetRouteOutcome::Unconfirmed(message) => {
                    Err(RouteFailure::Unconfirmed(message))
                }
            }
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn mobile_tailnet_pending_sources_can_reopen_only_on_new_exact_proof() {
    let accepted = RuntimeIdentity {
        incarnation: "same-core".into(),
        applied_revision: 1,
        effective_digest: "same-config".into(),
    };
    let sources = BTreeMap::from([("tailnet-a".into(), "exact-source".into())]);
    let transport = Weak::new();
    let pending = Arc::new(PendingRouteSource {
        transport: transport.clone(),
        accepted: accepted.clone(),
        expected: sources.clone(),
        scope: MobileRouteScope {
            generation: 0,
            token: None,
            rejection_epoch: 0,
        },
        instance: 42,
        revision: 2,
    });
    let mut routes = MobileTailnetRoutes::default();
    routes.observe_source_publication();
    assert!(routes.take_source_read().is_none());
    routes.finish(
        routes.desired.clone(),
        Err(RouteFailure::PendingSource(pending.clone())),
    );
    assert!(
        routes.take_source_read().is_some(),
        "initial registration closes the early replay race"
    );
    tokio::time::advance(std::time::Duration::from_secs(7)).await;
    assert!(
        routes.take_source_read().is_none(),
        "no periodic read without a publication replay"
    );
    routes.observe_source_publication();
    routes.observe_source_publication();
    let (scheduled, due) = routes
        .take_source_read()
        .expect("late replay for unchanged peers");
    assert!(Arc::ptr_eq(&scheduled, &pending));
    assert!(due <= tokio::time::Instant::now());
    assert!(
        routes.take_source_read().is_none(),
        "duplicate frames coalesce"
    );
    let ack = |instance, revision| RuleContentAck::ManagedSource { instance, revision };
    let mut active = accepted;
    active.applied_revision = 2;
    assert!(!routes.settle_published_source(transport.as_ptr(), &active, ack(43, 2), &sources));
    assert!(!routes.settle_published_source(
        transport.as_ptr(),
        &active,
        ack(42, 2),
        &BTreeMap::new()
    ));
    assert!(routes.settle_published_source(transport.as_ptr(), &active, ack(42, 2), &sources));
    assert!(routes.attempted.is_none());

    routes.updating = true;
    routes.observe_source_publication();
    assert!(routes.take_source_read().is_none());
    routes.finish(
        routes.desired.clone(),
        Err(RouteFailure::PendingSource(pending)),
    );
    assert!(
        routes.take_source_read().is_some(),
        "retain replay across a new pending record"
    );
    assert!(routes.take_source_read().is_none());
    assert!(!routes.settle_published_source(transport.as_ptr(), &active, ack(42, 2), &sources));
    active.applied_revision = 3;
    assert!(routes.settle_published_source(transport.as_ptr(), &active, ack(42, 3), &sources));
    routes.finish(
        routes.desired.clone(),
        Err(RouteFailure::Unconfirmed("native".into())),
    );
    routes.observe_source_publication();
    assert!(routes.take_source_read().is_none());
    assert!(!routes.settle_published_source(transport.as_ptr(), &active, ack(42, 3), &sources));
}

#[cfg(test)]
#[test]
fn mobile_tailnet_source_scope_cannot_survive_a_rejected_frame() {
    let mut state = TailnetRouteState::default();
    let scope = MobileRouteScope {
        generation: 0,
        token: None,
        rejection_epoch: 0,
    };
    assert!(scope.is_current(&state));
    state.reject_sources();
    assert!(!scope.is_current(&state));
    state.limited = false;
    assert!(!scope.is_current(&state));
}
