//! Canonical TS route files and local writer admission. Disk-only host routes are
//! weak LastKnown planning hints, never control-plane identity or membership.
//! A qualified current frame replaces weak legacy history. A complete current
//! roster can withdraw addresses learned by the same writer. File writes do not attest
//! core reload or reconfigure the already-applied physical TUN.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::PathBuf;
#[cfg(any(target_os = "android", target_os = "ios", test))]
use std::sync::atomic::Ordering;
use std::sync::PoisonError;

use polaris_config_engine::builder::endpoint_routes::{
    tailnet_rule_file_base, tailscale_forced_route_cidrs, ObservedTailnetAddresses,
    TAILNET_MAGICDNS_V4, TAILNET_MAGICDNS_V6, TAILNET_RULES_DIR_NAME,
};
pub(super) use polaris_config_engine::builder::endpoint_routes::{
    tailnet_rule_file_json, MAX_TAILNET_RULE_BYTES,
};
use polaris_config_engine::builder::tailnet_membership::{
    complete_roster_addresses, normalize_source_hosts as valid_hosts, source_addresses_fit,
    PeerObservation, TailnetIdentity,
};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::cidr::normalize_cidr;
use polaris_config_engine::user_config::collections::dedupe_trim;
use polaris_config_engine::user_config::server_config::{Protocol, ServerConfig};

use super::startup::atomic_write_custom_rule;
use super::ProxyRuntime;
use crate::runtime::tailscale_status::TailscaleStatusEvent;
use polaris_config_engine::singbox::SingBoxConfig;
use polaris_config_engine::user_config::effective_view::tailscale_control_authority;
use polaris_config_engine::user_config::mesh_route_state::{MeshBindingState, MeshRouteState};
use serde_json::Value;

#[cfg(any(target_os = "android", target_os = "ios", test))]
mod mobile_routes;

pub(super) fn notify_tailnet_reconnect_changed() {
    #[cfg(target_os = "android")]
    super::android_bridge::publish_status_invalidation();
    #[cfg(target_os = "ios")]
    polaris_ios_services::notify_vpn_status_changed();
}

/// 读回文件声明的全部 `ip_cidr`（遍历所有 rule，不假设只有一条）。
///
/// 解析不出 → `None`，由调用方当作「没有上次已知集合」。**不保留一个解析不出的文件**：
/// `NewLocalRuleSet` 起核时首次 `reloadFile` 失败即整个核起不来，而这个文件是上一次会话
/// 写的、可能被断电/外部工具弄坏 —— 起核前腿按配置期段重写它，是这条链上唯一的修复点。
#[must_use]
pub(super) fn parse_tailnet_rule_file_cidrs(content: &str) -> Option<Vec<String>> {
    if content.len() > MAX_TAILNET_RULE_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(content).ok()?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let rules = value.get("rules")?.as_array()?;
    let mut out = Vec::new();
    for rule in rules {
        let Some(value) = rule.get("ip_cidr") else {
            continue;
        };
        let list = value.as_array()?;
        for cidr in list {
            let text = cidr.as_str()?;
            normalize_cidr(text)?;
            out.push(text.to_owned());
        }
    }
    Some(out)
}

// Mounted sources may be rewritten only if they retain the App's generated
// shape. Typed deserialization rejects duplicate keys and extra conditions.
#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum MountedTailnetSource {
    Object {
        version: u8,
        rules: Vec<MountedTailnetRule>,
    },
}

#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum MountedTailnetRule {
    Object { ip_cidr: Vec<String> },
}

fn is_rewritable_tailnet_source(content: &str) -> bool {
    let Ok(MountedTailnetSource::Object { version: 1, rules }) =
        serde_json::from_str::<MountedTailnetSource>(content)
    else {
        return false;
    };
    match rules.as_slice() {
        [] => true,
        [MountedTailnetRule::Object { ip_cidr }] => {
            !ip_cidr.is_empty() && ip_cidr.iter().all(|cidr| normalize_cidr(cidr).is_some())
        }
        _ => false,
    }
}

/// 主机位 CIDR（`/32` / `/128`）→ 裸地址；其余（`100.64.0.0/10` 这类段）→ `None`。
///
/// 仅供恢复历史主机地址。MagicDNS 和显式声明由各自的生成路径恢复。
#[must_use]
pub(super) fn bare_addr_of_host_cidr(cidr: &str) -> Option<&str> {
    let (addr, mask) = cidr.trim().rsplit_once('/')?;
    match (addr.parse::<IpAddr>().ok()?, mask) {
        (IpAddr::V4(_), "32") | (IpAddr::V6(_), "128") => Some(addr),
        _ => None,
    }
}

/// 一帧里某 endpoint 的全部 tailnet 地址 = self ∪ 全部 peer。
///
/// **离线 peer 也算**：`online: bool` 这个字段存在本身就证明离线 peer 仍在 netmap 里，漏掉
/// 它们会让那台机器上线的那一刻路由不到（而那正是用户会去按的时候）。
///
/// 取 `details.user_groups[].peers[]` **与**顶层 `peers[]` 的并集：顶层那份是摊平后**按
/// hostName 去重**的 UI lean 投影，同名两台机器会被吃掉一台；`user_groups` 是未去重的全量。
/// 并集对「漏掉一台机器」这个风险单调更安全，成本是几次 clone。
#[must_use]
pub(super) fn observed_addresses_of_event(event: &TailscaleStatusEvent) -> Vec<String> {
    let mut out: Vec<String> = event.tailscale_ips.clone();
    for group in &event.details.user_groups {
        for peer in &group.peers {
            out.extend(peer.details.tailscale_ips.iter().cloned());
        }
    }
    for peer in &event.peers {
        out.extend(peer.details.tailscale_ips.iter().cloned());
    }
    dedupe_trim(out)
}

fn configured_identity(raw: &Value, server: &ServerConfig) -> Option<TailnetIdentity> {
    let authority = tailscale_control_authority(&serde_json::to_value(server).ok()?).ok()?;
    let mut result = TailnetIdentity {
        authority,
        epoch: None,
        stable_id: None,
        retired: false,
    };
    if let Some(value) = raw.get("meshRouteState").filter(|value| !value.is_null()) {
        let ledger: MeshRouteState = serde_json::from_value(value.clone()).ok()?;
        // Match mesh_identity_reconcile::current_identity: retired epochs remain
        // in the ledger after retire+append and are not duplicate current owners.
        let mut identities = ledger.identities.iter().filter(|item| {
            item.server_id == server.id
                && matches!(
                    item.binding_state,
                    MeshBindingState::Bound | MeshBindingState::Unbound
                )
        });
        if let Some(identity) = identities.next() {
            if identities.next().is_some() {
                return None;
            }
            let canonical = polaris_config_engine::user_config::mesh_identity_reconcile::canonical_control_authority(&identity.control_authority).ok()?;
            if canonical != result.authority {
                return None;
            }
            result.epoch = Some(identity.identity_epoch.clone());
            result.stable_id = identity.self_stable_id.clone().filter(|id| !id.is_empty());
        } else {
            result.retired = ledger.identities.iter().any(|item| {
                item.server_id == server.id
                    && matches!(
                        item.binding_state,
                        MeshBindingState::Retiring | MeshBindingState::Retired
                    )
            });
        }
    }
    Some(result)
}

/// A selected-only append leaves the running identity ledger intact.
pub(super) fn selected_tailnet_identity_matches(
    running: &Value,
    saved: &Value,
    server: &ServerConfig,
) -> bool {
    let managed = polaris_store::mesh_guard::has_managed_fields(saved)
        || polaris_store::mesh_guard::has_managed_fields(running);
    configured_identity(saved, server)
        .filter(|identity| !identity.retired && (!managed || identity.epoch.is_some()))
        .is_some_and(|identity| configured_identity(running, server) == Some(identity))
}

/// The raw generation axis omitted by UserConfig's typed norm. Reuse the same
/// identity resolution as planning; ledger revision, observations and transaction
/// metadata are not generation inputs. This carries no hosts or current evidence.
pub(super) fn tailnet_generation_identity(
    raw: &Value,
) -> Option<BTreeMap<String, Option<TailnetIdentity>>> {
    let user: UserConfig = serde_json::from_value(raw.clone()).ok()?;
    let mut result = BTreeMap::new();
    for server in &user.servers {
        if server.protocol != Protocol::Tailscale {
            continue;
        }
        if result.contains_key(&server.id) {
            return None;
        }
        result.insert(server.id.clone(), configured_identity(raw, server));
    }
    Some(result)
}

#[derive(Clone)]
pub(super) struct TailnetRouteBinding {
    id: String,
    tag: String,
    locator: Option<String>,
    descriptor: polaris_config_engine::singbox::Endpoint,
    identity: TailnetIdentity,
}
impl TailnetRouteBinding {
    fn confirms_status_self(&self, event: &TailscaleStatusEvent) -> bool {
        !event.tailscale_ips.is_empty()
            && event
                .details
                .self_peer
                .as_ref()
                .and_then(|peer| peer.stable_id.as_deref())
                .filter(|id| !id.is_empty())
                .is_some_and(|id| Some(id) == self.identity.stable_id.as_deref())
    }

    fn same_writer(&self, other: &Self) -> bool {
        self.tag == other.tag
            && self.locator == other.locator
            && self.descriptor == other.descriptor
            && self.identity.compatible(&other.identity)
    }
}

#[derive(Clone)]
pub(super) struct TailnetRouteContext {
    pub(super) generation: u64,
    pub(super) token: u64,
    pub(super) bindings: BTreeMap<String, TailnetRouteBinding>,
    pub(super) suspended: bool,
}
impl TailnetRouteContext {
    pub(super) fn tag_to_id(&self) -> BTreeMap<String, String> {
        self.bindings
            .iter()
            .map(|(id, binding)| (binding.tag.clone(), id.clone()))
            .collect()
    }
}
#[derive(Clone, Default)]
struct TailnetHistory {
    // None means legacy disk data: do not stamp the current authority onto it.
    identity: Option<TailnetIdentity>,
    // Negative knowledge from an actual admitted context, not provenance of H.
    // In particular this does NOT turn a disk-only identity=None into observed
    // membership. Keep it across Stop so an in-process target change cannot
    // erase known incompatibility by first withdrawing writer authority.
    last_binding_identity: Option<TailnetIdentity>,
    hosts: Vec<String>,
    fresh_token: Option<u64>,
    fresh_hosts: Vec<String>,
}
impl TailnetHistory {
    fn accepts_target(&self, target: &TailnetIdentity) -> bool {
        self.identity
            .as_ref()
            .is_none_or(|known| known.compatible(target))
            && self
                .last_binding_identity
                .as_ref()
                .is_none_or(|known| known.compatible(target))
    }

    fn withdraw_missing_observations(&mut self, hosts: &[String]) -> bool {
        let current: std::collections::BTreeSet<_> = hosts.iter().map(String::as_str).collect();
        let previous = self.hosts.len();
        self.hosts.retain(|host| current.contains(host.as_str()));
        self.fresh_hosts
            .retain(|host| current.contains(host.as_str()));
        self.hosts.len() != previous
    }
}
#[derive(Clone, Default)]
pub(super) struct TailnetRouteState {
    next_token: u64,
    pub(super) limited: bool,
    source_rejection_epoch: u64,
    pub(super) active: Option<TailnetRouteContext>,
    history: BTreeMap<String, TailnetHistory>,
    // Once an IPC may have reached the extension, the host no longer owns
    // publication for this generation until an acknowledged pause or Stop.
    #[cfg(any(target_os = "ios", test))]
    ios_writer: Option<(u64, u64, u64)>,
    #[cfg(any(target_os = "ios", test))]
    ios_writer_sequence: u64,
    #[cfg(any(target_os = "ios", test))]
    ios_writer_pause: Option<IosWriterPause>,
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    reconnect: Option<TailnetReconnect>,
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    mobile_routes: mobile_routes::MobileTailnetRoutes,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum IosWriterPause {
    Scoped(u64),
    // The native table may have changed even when activation was retained.
    Submitted((u64, u64, u64)),
}

#[cfg(any(target_os = "ios", test))]
impl IosWriterPause {
    fn generation(self) -> u64 {
        match self {
            Self::Scoped(generation) | Self::Submitted((generation, _, _)) => generation,
        }
    }
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
#[derive(Clone)]
struct TailnetReconnect {
    config_generation: u64,
    graph: Option<polaris_singbox_grpc::daemon::RuntimeIdentity>,
    token: u64,
    peer_gaps: std::sync::Arc<BTreeMap<String, BTreeSet<IpAddr>>>,
}

impl TailnetRouteState {
    fn host_owns_writes(&self, _generation: u64) -> bool {
        match _generation {
            #[cfg(any(target_os = "ios", test))]
            generation
                if self
                    .ios_writer
                    .is_some_and(|(owner, _, _)| owner == generation)
                    || self
                        .ios_writer_pause
                        .is_some_and(|pause| pause.generation() == generation) =>
            {
                false
            }
            _ => true,
        }
    }

    pub(super) fn reject_sources(&mut self) {
        self.limited = true;
        self.source_rejection_epoch = self.source_rejection_epoch.wrapping_add(1);
    }

    fn active_binding_accepts_target(&self, id: &str, target: &TailnetIdentity) -> bool {
        self.active
            .as_ref()
            .and_then(|context| context.bindings.get(id))
            .is_none_or(|binding| binding.identity.compatible(target))
    }
    fn compatible_history(&self, id: &str, target: &TailnetIdentity) -> Option<&TailnetHistory> {
        self.history.get(id).filter(|history| {
            history.accepts_target(target) && self.active_binding_accepts_target(id, target)
        })
    }

    #[cfg(any(target_os = "ios", test))]
    pub(in crate::runtime::proxy) fn ios_handoff_hosts(
        &self,
        raw: &Value,
        mesh: &crate::runtime::mesh::MeshRuntime,
    ) -> Option<ObservedTailnetAddresses> {
        let context = self
            .active
            .as_ref()
            .filter(|ctx| !ctx.bindings.is_empty())?;
        let collect_hosts = |events: &[TailscaleStatusEvent]| {
            let statuses = events
                .iter()
                .map(|event| (event.server_id.as_str(), event))
                .collect::<BTreeMap<_, _>>();
            context
                .bindings
                .iter()
                .map(|(id, binding)| {
                    let identity = &binding.identity;
                    let history = self.compatible_history(id, identity)?;
                    if identity.stable_id.as_deref().is_none_or(str::is_empty) {
                        return None;
                    }
                    if identity.epoch.is_none() {
                        // The active binding already matches the emitted control authority.
                        // Its current token and a qualified Running self prove a legacy node.
                        let event = statuses.get(id.as_str())?;
                        if !event.exit_ready()
                            || !binding.confirms_status_self(event)
                            || !complete_roster_addresses(
                                &event.tailscale_ips,
                                user_group_peers(event),
                            )
                            || history.fresh_token != Some(context.token)
                            || history.identity.as_ref() != Some(identity)
                        {
                            return None;
                        }
                    }
                    Some((id.clone(), history.hosts.clone()))
                })
                .collect()
        };
        if context
            .bindings
            .values()
            .all(|binding| binding.identity.epoch.is_some())
        {
            return collect_hosts(&[]);
        }
        // Managed documents can contain nodes without an identity record.
        // Their missing epoch cannot confer the legacy writer authority.
        if polaris_store::mesh_guard::has_managed_fields(raw) {
            return None;
        }
        mesh.with_ts_status(collect_hosts)
    }
    /// Seal the builder observations from the same published history.
    #[cfg(desktop)]
    fn exclusion_observation_key(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};

        let mut key = DefaultHasher::new();
        for (id, history) in &self.history {
            id.hash(&mut key);
            history.hosts.hash(&mut key);
            history.identity.hash(&mut key);
            history.last_binding_identity.hash(&mut key);
            self.active
                .as_ref()
                .and_then(|context| context.bindings.get(id))
                .map(|binding| &binding.identity)
                .hash(&mut key);
        }
        key.finish()
    }

    fn observed_for_config(&self, raw: &Value, user: &UserConfig) -> ObservedTailnetAddresses {
        let mut result = BTreeMap::new();
        let mut ids = std::collections::BTreeSet::new();
        for server in &user.servers {
            if !ids.insert(&server.id) {
                return BTreeMap::new();
            }
            if server.protocol != Protocol::Tailscale {
                continue;
            }
            let Some(target) =
                configured_identity(raw, server).filter(|identity| !identity.retired)
            else {
                continue;
            };
            if let Some(history) = self.compatible_history(&server.id, &target) {
                result.insert(server.id.clone(), history.hosts.clone());
            }
        }
        result
    }
}

// 成员文件的整条匹配规则按主机优先级挂载，不能混入用户声明的子网。
pub(super) fn canonical_content(hosts: &[String]) -> Result<String, String> {
    let content = tailnet_rule_file_json(&tailscale_forced_route_cidrs(hosts, &[]));
    if content.len() > MAX_TAILNET_RULE_BYTES {
        return Err("tailnet source exceeds functional byte limit".into());
    }
    Ok(content)
}

// Count the complete decoded address input, including invalid/duplicate strings,
// before normalization. No prefix is silently accepted at the expense of its tail.
fn event_input_within_limit(event: &TailscaleStatusEvent) -> bool {
    source_addresses_fit(
        event
            .tailscale_ips
            .iter()
            .chain(
                event
                    .details
                    .user_groups
                    .iter()
                    .flat_map(|group| &group.peers)
                    .flat_map(|peer| &peer.details.tailscale_ips),
            )
            .chain(
                event
                    .peers
                    .iter()
                    .flat_map(|peer| &peer.details.tailscale_ips),
            ),
    )
}

fn user_group_peers(
    event: &TailscaleStatusEvent,
) -> impl Clone + Iterator<Item = PeerObservation<'_>> {
    event
        .details
        .user_groups
        .iter()
        .flat_map(|group| &group.peers)
        .map(|peer| PeerObservation {
            id: peer.stable_id.as_deref(),
            addresses: &peer.details.tailscale_ips,
            expired: peer.details.expired,
            online: peer.online,
        })
}

impl ProxyRuntime {
    /// Capture only final emitted TS descriptors. Duplicate IDs/tags or an
    /// authority disagreement fail closed; configured-but-peeled nodes have no writer.
    pub(super) fn tailnet_bindings(
        &self,
        raw: &Value,
        generated: &SingBoxConfig,
    ) -> BTreeMap<String, TailnetRouteBinding> {
        let Ok(user) = serde_json::from_value::<UserConfig>(raw.clone()) else {
            return BTreeMap::new();
        };
        let mut bindings = BTreeMap::new();
        let mut tags = std::collections::BTreeSet::new();
        let mut ids = std::collections::BTreeSet::new();
        for server in &user.servers {
            if server.id.is_empty() || !ids.insert(server.id.clone()) {
                return BTreeMap::new();
            }
            if server.protocol != Protocol::Tailscale {
                continue;
            }
            let tag = Self::endpoint_tag_to_id(&user)
                .into_iter()
                .find_map(|(tag, id)| (id == server.id).then_some(tag));
            let Some(tag) = tag else {
                return BTreeMap::new();
            };
            let emitted: Vec<_> = generated
                .endpoints
                .iter()
                .flatten()
                .filter(|endpoint| endpoint.type_field == "tailscale" && endpoint.tag == tag)
                .collect();
            let [endpoint] = emitted.as_slice() else {
                if emitted.is_empty() {
                    continue;
                }
                return BTreeMap::new();
            };
            if !tags.insert(tag.clone()) {
                return BTreeMap::new();
            }
            let Some(identity) =
                configured_identity(raw, server).filter(|identity| !identity.retired)
            else {
                continue;
            };
            let emitted_authority = polaris_config_engine::user_config::mesh_identity_reconcile::canonical_control_authority(endpoint.control_url.as_deref().filter(|url| !url.is_empty()).unwrap_or("https://controlplane.tailscale.com")).ok();
            if emitted_authority.as_deref() != Some(identity.authority.as_str()) {
                continue;
            }
            let mut descriptor = (**endpoint).clone();
            descriptor.control_url = Some(identity.authority.clone());
            bindings.insert(
                server.id.clone(),
                TailnetRouteBinding {
                    id: server.id.clone(),
                    tag,
                    locator: endpoint.state_directory.clone(),
                    descriptor,
                    identity,
                },
            );
        }
        bindings
    }

    /// Caller holds publication; no gate reentry or async work inside the state lock.
    pub(super) fn activate_tailnet_context(
        &self,
        generation: u64,
        mut bindings: BTreeMap<String, TailnetRouteBinding>,
    ) -> bool {
        let mut state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.active.as_ref().is_some_and(|active| {
            active.generation == generation
                && !active.suspended
                && active.bindings.len() == bindings.len()
                && active.bindings.iter().all(|(id, binding)| {
                    bindings
                        .get(id)
                        .is_some_and(|next| binding.same_writer(next))
                })
        }) {
            return false;
        }
        #[cfg(target_os = "macos")]
        self.mesh.clear_ts_status();
        self.clear_tailnet_reconnect();
        let mut next = state.clone();
        for (id, binding) in &mut bindings {
            if let Some(prior) = next
                .history
                .get(id)
                .and_then(|history| history.identity.as_ref())
                .filter(|prior| prior.compatible(&binding.identity))
            {
                if binding.identity.stable_id.is_none() {
                    binding.identity.stable_id = prior.stable_id.clone();
                }
                if binding.identity.epoch.is_none() {
                    binding.identity.epoch = prior.epoch.clone();
                }
            }
            if next.history.contains_key(id)
                && next.compatible_history(id, &binding.identity).is_none()
            {
                next.history.remove(id);
            }
        }
        for history in next.history.values_mut() {
            history.fresh_token = None;
            history.fresh_hosts.clear();
        }
        next.next_token = next.next_token.wrapping_add(1).max(1);
        let token = next.next_token;
        let context = TailnetRouteContext {
            generation,
            token,
            bindings,
            suspended: false,
        };
        next.limited = false;
        let mut writes = Vec::new();
        for (id, binding) in &context.bindings {
            if let Some(history) = next.history.get_mut(id) {
                history.last_binding_identity = Some(binding.identity.clone());
            }
            let hosts = next
                .history
                .get(id)
                .map(|history| history.hosts.clone())
                .unwrap_or_default();
            if !next.host_owns_writes(generation) {
                continue;
            }
            match self.prepare_tailnet_binding(binding, &hosts, context.generation) {
                Ok(Some(write)) => writes.push(write),
                Ok(None) => {}
                Err(error) => {
                    // A committed graph must never keep its previous writer if
                    // this final defensive preflight fails. Preserve H/files;
                    // revoke writing and report Unknown instead of partial writes.
                    state.reject_sources();
                    let token = state
                        .active
                        .as_ref()
                        .filter(|active| active.generation == generation)
                        .map(|active| active.token);
                    self.invalidate_tailnet_route_ack(generation, token);
                    state.active = None;
                    log::warn!("tailnet activation refused: {error}");
                    return true;
                }
            }
        }
        for (path, content) in writes {
            self.commit_tailnet_write(&path, &content);
        }
        next.active = Some(context);
        *state = next;
        true
    }
    pub(super) fn tailnet_context(&self) -> Option<TailnetRouteContext> {
        self.tailnet_routes.lock().ok()?.active.clone()
    }
    pub(super) fn revoke_tailnet_before_generation(&self, generation: u64) {
        let mut state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.generation < generation)
        {
            state.active = None;
            self.clear_tailnet_reconnect();
            #[cfg(any(target_os = "android", target_os = "ios", test))]
            {
                state.reconnect = None;
            }
            for history in state.history.values_mut() {
                history.fresh_token = None;
                history.fresh_hosts.clear();
            }
        }
    }
    pub(super) fn revoke_tailnet_context(&self) {
        let mut state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.active = None;
        self.clear_tailnet_reconnect();
        #[cfg(any(target_os = "android", target_os = "ios", test))]
        {
            state.reconnect = None;
        }
        for history in state.history.values_mut() {
            history.fresh_token = None;
            history.fresh_hosts.clear();
        }
    }
    pub(super) fn suspend_tailnet_context(
        &self,
        next: &BTreeMap<String, TailnetRouteBinding>,
    ) -> Option<(u64, bool)> {
        let mut state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let active = state.active.as_mut()?;
        if active.bindings.len() == next.len()
            && active
                .bindings
                .iter()
                .all(|(id, binding)| next.get(id).is_some_and(|item| binding.same_writer(item)))
        {
            return None;
        }
        active.suspended = true;
        let notice_revoked = self.clear_tailnet_reconnect();
        Some((active.token, notice_revoked))
    }
    pub(super) fn resume_tailnet_context(&self, generation: u64, token: u64) {
        if let Ok(mut state) = self.tailnet_routes.lock() {
            if let Some(active) = state
                .active
                .as_mut()
                .filter(|active| active.generation == generation && active.token == token)
            {
                active.suspended = false;
                #[cfg(target_os = "ios")]
                state.release_ios_writer_pause(generation);
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn observed_tailnet_snapshot(&self) -> ObservedTailnetAddresses {
        self.tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .history
            .iter()
            .map(|(id, history)| (id.clone(), history.hosts.clone()))
            .collect()
    }
    /// Target D/next-start projection. Known incompatible identity is excluded;
    /// unknown legacy remains a weak planning hint and is never made fresh here.
    pub(crate) fn observed_tailnet_for_config(&self, raw: &Value) -> ObservedTailnetAddresses {
        let Ok(user) = serde_json::from_value::<UserConfig>(raw.clone()) else {
            return BTreeMap::new();
        };
        self.tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observed_for_config(raw, &user)
    }
    #[cfg(desktop)]
    pub(crate) fn tun_exclusion_observation_key(&self) -> Option<u64> {
        Some(
            self.tailnet_routes
                .try_lock()
                .ok()?
                .exclusion_observation_key(),
        )
    }

    #[cfg(desktop)]
    pub(crate) fn tun_exclusion_inputs(
        &self,
        raw: &Value,
        config: &UserConfig,
    ) -> Option<(u64, ObservedTailnetAddresses)> {
        let state = self.tailnet_routes.try_lock().ok()?;
        Some((
            state.exclusion_observation_key(),
            state.observed_for_config(raw, config),
        ))
    }

    /// Ordinary edits can only subtract incompatible accepted planning hosts.
    /// Only a host reconciliation can advance the running TUN to its own writer's
    /// latest roster. Keep warm hosts until a complete frame confirms withdrawal.
    pub(super) fn accepted_tailnet_for_config(
        &self,
        accepted: &Value,
        target: &Value,
        hosts: &ObservedTailnetAddresses,
        refresh_generation: Option<u64>,
    ) -> ObservedTailnetAddresses {
        let (Ok(previous), Ok(next)) = (
            serde_json::from_value::<UserConfig>(accepted.clone()),
            serde_json::from_value::<UserConfig>(target.clone()),
        ) else {
            return BTreeMap::new();
        };
        let state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let writer = state.active.as_ref().filter(|context| {
            Some(context.generation) == refresh_generation && !context.suspended && !state.limited
        });
        let mut ids = std::collections::BTreeSet::new();
        let mut result = BTreeMap::new();
        for server in &next.servers {
            if !ids.insert(&server.id) {
                return BTreeMap::new();
            }
            if server.protocol != Protocol::Tailscale {
                continue;
            }
            let Some(identity) =
                configured_identity(target, server).filter(|identity| !identity.retired)
            else {
                continue;
            };
            let mut owners = previous
                .servers
                .iter()
                .filter(|old| old.id == server.id && old.protocol == Protocol::Tailscale);
            let old = owners.next();
            if owners.next().is_some() {
                return BTreeMap::new();
            }
            if !old
                .and_then(|old| configured_identity(accepted, old))
                .is_some_and(|old| old.compatible(&identity))
            {
                continue;
            }
            if !state.active_binding_accepts_target(&server.id, &identity)
                || (state.history.contains_key(&server.id)
                    && state.compatible_history(&server.id, &identity).is_none())
            {
                continue;
            }
            let current = writer
                .filter(|context| context.bindings.contains_key(&server.id))
                .and_then(|context| {
                    state
                        .history
                        .get(&server.id)
                        .filter(|history| history.fresh_token == Some(context.token))
                })
                .map(|history| &history.hosts);
            if let Some(hosts) = current.or_else(|| hosts.get(&server.id)) {
                result.insert(server.id.clone(), hosts.clone());
            }
        }
        result
    }
    pub(super) fn tailnet_bindings_within_limit(
        &self,
        bindings: &BTreeMap<String, TailnetRouteBinding>,
    ) -> bool {
        let state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        bindings.iter().all(|(id, binding)| {
            let hosts = state
                .compatible_history(id, &binding.identity)
                .map(|history| history.hosts.as_slice())
                .unwrap_or_default();
            canonical_content(hosts).is_ok()
        })
    }
    pub(super) fn tailnet_routes_limited(&self) -> bool {
        self.tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .limited
    }
    pub(super) fn fresh_tailnet_snapshot(&self, generation: u64) -> ObservedTailnetAddresses {
        let state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(active) = state
            .active
            .as_ref()
            .filter(|active| active.generation == generation && !active.suspended)
        else {
            return BTreeMap::new();
        };
        state
            .history
            .iter()
            .filter(|(id, history)| {
                active.bindings.contains_key(*id) && history.fresh_token == Some(active.token)
            })
            .map(|(id, history)| (id.clone(), history.fresh_hosts.clone()))
            .collect()
    }

    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn tailnet_reconnect_required(&self, generation: u64) -> bool {
        let config = self.tailnet_reconnect_config.load(Ordering::SeqCst);
        config != 0
            && self.gate.generation() == generation
            && self.coex.accepted_config_generation() == Some(config)
    }

    pub(super) fn clear_tailnet_reconnect(&self) -> bool {
        #[cfg(any(target_os = "android", target_os = "ios", test))]
        return self.tailnet_reconnect_config.swap(0, Ordering::SeqCst) != 0;
        #[cfg(not(any(target_os = "android", target_os = "ios", test)))]
        false
    }

    /// Match a live peer from the current STATUS against the accepted TUN exclusions.
    /// Advice does not require the watched rule file to have reloaded yet.
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn refresh_tailnet_reconnect(
        &self,
        state: &mut TailnetRouteState,
        context: &TailnetRouteContext,
        events: &[TailscaleStatusEvent],
    ) -> bool {
        if !state.host_owns_writes(context.generation) {
            return false;
        }
        let gap = (!state.limited)
            .then(|| self.tailnet_peer_gap(state, context, events))
            .flatten();
        // A failed removal still needs a next step if the affected endpoint
        // no longer has a STATUS row.
        let config = gap
            .or_else(|| {
                state
                    .mobile_routes
                    .restore_failed(context.generation)
                    .then(|| self.coex.accepted_config_generation())
                    .flatten()
            })
            .unwrap_or(0);
        let previous = self.tailnet_reconnect_config.swap(config, Ordering::SeqCst);
        previous != config
    }

    #[cfg(any(target_os = "android", target_os = "ios", test))]
    fn tailnet_peer_gap(
        &self,
        state: &mut TailnetRouteState,
        context: &TailnetRouteContext,
        events: &[TailscaleStatusEvent],
    ) -> Option<u64> {
        // Keep the accepted config and its COEX stamp together.
        let current = self.current_config.read().ok()?;
        let raw = current.as_ref()?;
        let baseline = self.runtime_config_baseline.read().ok()?;
        let baseline = baseline
            .as_ref()
            .filter(|entry| entry.generation == context.generation)?;
        let config_generation = self.coex.accepted_config_generation()?;
        if state.reconnect.as_ref().is_none_or(|cache| {
            cache.token != context.token
                || cache.config_generation != config_generation
                || cache.graph != baseline.observed_active
        }) {
            let gaps = Self::tailnet_route_gaps(state, context, raw, baseline).unwrap_or_default();
            state.reconnect = Some(TailnetReconnect {
                config_generation,
                token: context.token,
                graph: baseline.observed_active.clone(),
                peer_gaps: std::sync::Arc::new(gaps),
            });
        }
        let gaps = &state.reconnect.as_ref()?.peer_gaps;
        let is_ios = matches!(self.helper.platform(), polaris_helper_proto::Platform::Ios);
        state
            .mobile_routes
            .observe(context, events, gaps, is_ios)
            .then_some(config_generation)
    }

    /// Preclassify only hosts whose coverage changes on a normal reconnect.
    /// STATUS still decides whether a classified peer is live in the current binding.
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    fn tailnet_route_gaps(
        state: &TailnetRouteState,
        context: &TailnetRouteContext,
        raw: &Value,
        baseline: &super::runtime_config::RuntimeConfigBaseline,
    ) -> Option<BTreeMap<String, BTreeSet<IpAddr>>> {
        use polaris_config_engine::builder::mesh_mode::selected_mode;
        use polaris_config_engine::builder::tun_exclusion_preview::preview_tun_exclusion;
        use polaris_config_engine::user_config::cidr::cidr_contains;

        let (tun, platform, own_lan) = baseline.mobile_tun_for_tailnet_notice()?;
        let excluded = tun
            .route_exclude_address
            .as_ref()
            .filter(|cidrs| !cidrs.is_empty())?;
        let config = serde_json::from_value::<UserConfig>(raw.clone()).ok()?;
        let mode = selected_mode(&config);
        let observed = state.observed_for_config(raw, &config);
        let mut gaps = BTreeMap::new();
        for (id, hosts) in &observed {
            let Some(binding) = context.bindings.get(id) else {
                continue;
            };
            let participates = mobile_routes::participates(&baseline.generated, mode, id, binding);
            if !participates {
                continue;
            }
            let hosts: BTreeSet<IpAddr> = hosts
                .iter()
                .filter(|ip| {
                    tun.address
                        .iter()
                        .flatten()
                        .any(|address| address.contains(':') == ip.contains(':'))
                        && excluded.iter().any(|cidr| cidr_contains(cidr, ip))
                })
                .filter_map(|ip| ip.parse().ok())
                .collect();
            if !hosts.is_empty() {
                gaps.insert(id.clone(), hosts);
            }
        }
        if gaps.is_empty() {
            return Some(gaps);
        }
        let preview = preview_tun_exclusion(&config, platform, own_lan.to_vec(), observed);
        if !preview.tun_active {
            return None;
        }
        gaps.retain(|_, hosts| {
            hosts.retain(|ip| {
                let ip = ip.to_string();
                !preview
                    .effective
                    .iter()
                    .any(|cidr| cidr_contains(cidr, &ip))
            });
            !hosts.is_empty()
        });
        Some(gaps)
    }

    /// 写入前进入奇数、结束后回偶数。诊断和 Windows 路由观察共用这个变化信号，
    /// 写入完成本身不代表 Core 已接收文件或系统路由已更新。
    pub(super) fn write_tailnet_file_with_epoch(
        &self,
        path: &std::path::Path,
        content: &str,
        remove_on_error: bool,
    ) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let _guard = self
            .tailnet_file_write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.tailnet_file_write_epoch.fetch_add(1, Ordering::SeqCst);
        let result = atomic_write_custom_rule(path, content);
        if result.is_err() && remove_on_error {
            let _ = std::fs::remove_file(path);
        }
        self.tailnet_file_write_epoch.fetch_add(1, Ordering::SeqCst);
        result
    }

    /// tailnet rule-set 目录（`<configDir>/tailnet-rules`）。
    ///
    /// 落盘侧与 `generate_deps` 注入给 config-engine 的 `tailnet_rules_dir` **同源**（单一真值，
    /// 同 [`custom_rules_dir`](Self::custom_rules_dir) 的理由）：目录名取 config-engine 导出的
    /// [`TAILNET_RULES_DIR_NAME`]，读侧（`builder::route` 判 rule-set 文件是否存在）用的是同一个常量。
    ///
    /// **为什么不各拼一次字符串**：写的和找的一旦分家，那条腿会静默 100% 不可达 —— 报告端会把
    /// 每个 Tailscale 节点都读成 inline 腿、系统性说反，而且两侧单独看都自洽、不会红。
    pub(super) fn tailnet_rules_dir(&self) -> PathBuf {
        self.config.dir().join(TAILNET_RULES_DIR_NAME)
    }

    /// Preparation before generate; the captured generation is checked at every
    /// synchronous disk/history commit. Legacy hosts remain unqualified history.
    #[cfg(any(not(target_os = "android"), test))]
    pub(super) async fn write_tailnet_rule_files_for_generation(
        &self,
        config: &UserConfig,
        raw: &Value,
        generation: u64,
    ) -> Result<(), String> {
        let directory = self.tailnet_rules_dir();
        self.prepare_tailnet_rule_files(
            config,
            raw,
            generation,
            &directory,
            |name| Some(directory.join(name)),
            false,
        )
    }

    pub(super) fn prepare_tailnet_rule_files(
        &self,
        config: &UserConfig,
        raw: &Value,
        generation: u64,
        directory: &std::path::Path,
        history_file: impl Fn(&str) -> Option<PathBuf>,
        private_stage: bool,
    ) -> Result<(), String> {
        if !config
            .servers
            .iter()
            .any(|server| server.protocol == Protocol::Tailscale)
        {
            return Ok(());
        }
        let _publication = self.gate.lock_generation_publication();
        let mut state = self
            .tailnet_routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut capacity_refused = false;
        let result = self
            .gate
            .with_current_generation(generation, |_live| {
                let mut next = state.clone();
                let mut writes = Vec::new();
                for server in config
                    .servers
                    .iter()
                    .filter(|server| server.protocol == Protocol::Tailscale)
                {
                    let target = configured_identity(raw, server)
                        .ok_or("ambiguous or invalid current tailnet identity")?;
                    let incompatible = target.retired
                        || !next.active_binding_accepts_target(&server.id, &target)
                        || (next.history.contains_key(&server.id)
                            && next.compatible_history(&server.id, &target).is_none());
                    if incompatible {
                        next.history.remove(&server.id);
                    }
                    let file = format!("{}.json", tailnet_rule_file_base(&server.id));
                    let path = directory.join(&file);
                    if !incompatible && !next.history.contains_key(&server.id) {
                        if let Some(cidrs) = history_file(&file)
                            .and_then(|path| read_tailnet_file(&path))
                            .and_then(|text| parse_tailnet_rule_file_cidrs(&text))
                        {
                            // 旧文件的显式主机路由不能作为成员保留到用户删除声明之后。
                            let mut excluded: BTreeSet<_> = server
                                .tailscale_settings
                                .iter()
                                .flat_map(|settings| &settings.routes)
                                .filter_map(|cidr| normalize_cidr(cidr))
                                .collect();
                            excluded.extend([
                                TAILNET_MAGICDNS_V4.to_owned(),
                                TAILNET_MAGICDNS_V6.to_owned(),
                            ]);
                            let hosts = valid_hosts(
                                cidrs
                                    .iter()
                                    .filter_map(|cidr| normalize_cidr(cidr))
                                    .filter(|cidr| !excluded.contains(cidr))
                                    .filter_map(|cidr| {
                                        bare_addr_of_host_cidr(&cidr).map(str::to_owned)
                                    }),
                            );
                            if !hosts.is_empty() {
                                let last_binding_identity = next
                                    .active
                                    .as_ref()
                                    .and_then(|context| context.bindings.get(&server.id))
                                    .map(|binding| binding.identity.clone());
                                next.history.insert(
                                    server.id.clone(),
                                    TailnetHistory {
                                        hosts,
                                        last_binding_identity,
                                        ..Default::default()
                                    },
                                );
                            }
                        }
                    }
                    let hosts = next
                        .history
                        .get(&server.id)
                        .map(|history| history.hosts.as_slice())
                        .unwrap_or_default();
                    // 老文件可能混有手填子网，挂载前必须换成成员地址。
                    let content = match canonical_content(hosts) {
                        Ok(content) => content,
                        Err(error) => {
                            state.reject_sources();
                            capacity_refused = true;
                            return Err(error);
                        }
                    };
                    if read_tailnet_file(&path).as_deref() != Some(content.as_str()) {
                        writes.push((path, content));
                    }
                }
                // All sources fit before any file or retained-history commit.
                if private_stage {
                    for (path, content) in writes {
                        super::startup::write_private_runtime_config(&path, &content)?;
                    }
                    next.limited = false;
                    *state = next;
                    return Ok(());
                }
                if std::fs::create_dir_all(directory).is_err() {
                    if writes.iter().any(|(path, _)| path.exists()) {
                        return Err("cannot replace stale tailnet source".into());
                    }
                    next.limited = false;
                    *state = next;
                    return Ok(()); // original missing-file inline fallback.
                }
                for (path, content) in writes {
                    if let Err(error) = self.write_tailnet_file_with_epoch(&path, &content, true) {
                        log::warn!("tailnet preparation failed: {} ({error})", path.display());
                        if path.exists() {
                            return Err(
                                "stale tailnet source could not be replaced or removed".into()
                            );
                        }
                    }
                }
                next.limited = false;
                *state = next;
                Ok(())
            })
            .unwrap_or(Ok(()));
        if capacity_refused {
            let token = state
                .active
                .as_ref()
                .filter(|active| active.generation == generation)
                .map(|active| active.token);
            self.invalidate_tailnet_route_ack(generation, token);
        }
        result
    }

    fn prepare_tailnet_binding(
        &self,
        binding: &TailnetRouteBinding,
        hosts: &[String],
        generation: u64,
    ) -> Result<Option<(PathBuf, String)>, String> {
        let content = canonical_content(hosts)?;
        #[cfg(target_os = "android")]
        let Some((_, directory)) = self.live_rule_directories(generation) else {
            return Ok(None);
        };
        #[cfg(not(target_os = "android"))]
        let directory = {
            let _ = generation;
            self.tailnet_rules_dir()
        };
        let path = directory.join(format!("{}.json", tailnet_rule_file_base(&binding.id)));
        let Some(current) = read_tailnet_file(&path) else {
            return Ok(None);
        };
        if current == content || !is_rewritable_tailnet_source(&current) {
            return Ok(None);
        }
        Ok(Some((path, content)))
    }
    fn commit_tailnet_write(&self, path: &std::path::Path, content: &str) {
        if let Err(error) = self.write_tailnet_file_with_epoch(path, content, false) {
            log::warn!("tailnet hot write failed: {} ({error})", path.display());
        }
    }

    /// Actual changed selfStableID rotates only the TS token. Missing identity
    /// is Unknown and cannot log out, clear history or change the writer.
    pub(super) fn learn_tailnet_identity(
        &self,
        state: &mut TailnetRouteState,
        events: &[TailscaleStatusEvent],
    ) -> bool {
        let Some(mut context) = state.active.clone() else {
            return false;
        };
        let mut changed = false;
        for event in events {
            let Some(binding) = context.bindings.get_mut(&event.server_id) else {
                continue;
            };
            #[cfg(any(target_os = "ios", test))]
            if binding.identity.epoch.is_none()
                && self.helper.platform() == polaris_helper_proto::Platform::Ios
                && crate::runtime::tailscale_status::is_definitive_logged_out(event)
            {
                // Revoke the live proof. The installed route may still need
                // its previous binding and source digest to attest withdrawal.
                changed |= state
                    .history
                    .get(&event.server_id)
                    .is_some_and(|history| history.fresh_token == Some(context.token));
                continue;
            }
            if valid_hosts(observed_addresses_of_event(event)).is_empty() {
                continue;
            }
            let Some(stable) = event
                .details
                .self_peer
                .as_ref()
                .and_then(|peer| peer.stable_id.as_ref())
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            if binding.identity.stable_id.as_ref() == Some(stable) {
                continue;
            }
            if binding.identity.stable_id.is_some() {
                state.history.remove(&event.server_id);
            }
            binding.identity.stable_id = Some(stable.clone());
            changed = true;
        }
        if changed {
            state.next_token = state.next_token.wrapping_add(1).max(1);
            context.token = state.next_token;
            for history in state.history.values_mut() {
                history.fresh_token = None;
                history.fresh_hosts.clear();
            }
            state.active = Some(context);
        }
        changed
    }

    /// Only the admitted relay calls this while holding publication/state/gate.
    /// Recompute from captured declarations, never union current file CIDRs.
    pub(super) fn commit_tailnet_events(
        &self,
        state: &mut TailnetRouteState,
        context: &TailnetRouteContext,
        events: &[TailscaleStatusEvent],
    ) -> Result<(), String> {
        let mut writes = Vec::new();
        let mut accepted_hosts = false;
        let host_writes = state.host_owns_writes(context.generation);
        for event in events {
            let Some(binding) = context.bindings.get(&event.server_id) else {
                continue;
            };
            #[cfg(any(target_os = "ios", test))]
            if binding.identity.epoch.is_none()
                && self.helper.platform() == polaris_helper_proto::Platform::Ios
                && crate::runtime::tailscale_status::is_definitive_logged_out(event)
            {
                continue;
            }
            if !event_input_within_limit(event) {
                return Err("tailnet input exceeds functional byte limit".into());
            }
            let hosts = valid_hosts(observed_addresses_of_event(event));
            if hosts.is_empty() {
                continue;
            }
            accepted_hosts = true;
            let mut identity = binding.identity.clone();
            let stable = event
                .details
                .self_peer
                .as_ref()
                .and_then(|peer| peer.stable_id.clone())
                .filter(|id| !id.is_empty());
            if let Some(stable) = stable {
                identity.stable_id = Some(stable);
            }
            let history = state.history.entry(event.server_id.clone()).or_default();
            #[cfg(any(target_os = "android", target_os = "ios", test))]
            let previous_host_count = history.hosts.len();
            // Preserve warm observations until this writer has a full roster
            // for the same identity, including the legitimately self-only case.
            let _withdrew = history
                .identity
                .as_ref()
                .is_some_and(|prior| prior.compatible(&identity))
                && history.hosts != hosts
                && event.logged_in
                && event.exit_ready()
                && binding.confirms_status_self(event)
                && complete_roster_addresses(&event.tailscale_ips, user_group_peers(event))
                && history.withdraw_missing_observations(&hosts);
            if history
                .identity
                .as_ref()
                .is_none_or(|prior| !prior.compatible(&identity))
            {
                history.hosts.clear(); // first qualified frame cannot promote weak legacy hosts.
                #[cfg(any(target_os = "android", target_os = "ios", test))]
                {
                    state.reconnect = None;
                }
            }
            if history.fresh_token != Some(context.token) {
                history.fresh_hosts.clear();
            }
            history.fresh_hosts.extend(hosts.iter().cloned());
            history.fresh_hosts = valid_hosts(std::mem::take(&mut history.fresh_hosts));
            history.hosts.extend(hosts);
            history.hosts = valid_hosts(std::mem::take(&mut history.hosts));
            #[cfg(any(target_os = "android", target_os = "ios", test))]
            if _withdrew || history.hosts.len() != previous_host_count {
                state.reconnect = None;
            }
            history.last_binding_identity = Some(binding.identity.clone());
            history.identity = Some(identity);
            history.fresh_token = Some(context.token);
            if host_writes {
                if let Some(write) =
                    self.prepare_tailnet_binding(binding, &history.hosts, context.generation)?
                {
                    writes.push(write);
                }
            }
        }
        // Preflight the entire frame, including declaration/MagicDNS overhead,
        // before changing any file. Caller publishes this staged state only on Ok.
        for (path, content) in writes {
            self.commit_tailnet_write(&path, &content);
        }
        if accepted_hosts {
            state.limited = false;
        }
        Ok(())
    }
}

// Read exactly the same functional byte boundary used before startup/hot writes.
fn read_tailnet_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_TAILNET_RULE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_TAILNET_RULE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}
