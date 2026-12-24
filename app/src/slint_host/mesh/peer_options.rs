//! Tailscale exit chooser backed by the existing STATUS owner. Observed iOS
//! receipts supply display facts only; the form continues to save through MeshEdit.
use std::collections::{HashMap, HashSet};

use polaris_slint_desktop_surface::{TsExitChoice, TsExitModel, TsStatusRow};
use slint::{ModelRc, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{runtime, Form, MeshProtocol, Owner};
use crate::{
    i18n::Lang,
    runtime::{
        tailscale_status::{peer_listing_rank, TailscaleStatusEvent, TailscaleStatusPeer},
        AppRuntime,
    },
    slint_host::words,
};

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Managed,
    Cached,
    #[cfg(target_os = "ios")]
    Observed(polaris_ios_services::ObservedSessionReceipt),
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    id: String,
    revision: u64,
    generation: u64,
    started_at: Option<u64>,
    source: Source,
}

impl Target {
    fn capture(owner: &AppRuntime, form: &Form) -> Option<Self> {
        let revision = owner.config().saved_revision();
        if form.protocol != MeshProtocol::Tailscale
            || form.id.is_empty()
            || form.subscription_managed()
            || form.revision != revision
        {
            return None;
        }
        let proxy = owner.proxy();
        let status = proxy.status();
        if status.starting || proxy.core_lifecycle_busy() {
            return None;
        }
        let source = if status.running {
            Source::Managed
        } else {
            #[cfg(target_os = "ios")]
            {
                proxy
                    .observed_ios_tailnet_owner(status.main_generation)
                    .map_or(Source::Cached, Source::Observed)
            }
            #[cfg(not(target_os = "ios"))]
            Source::Cached
        };
        Some(Self {
            id: form.id.clone(),
            revision,
            generation: status.main_generation,
            started_at: status.start_time,
            source,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    value: String,
    label: String,
    online: bool,
    in_use: bool,
    eligible: bool,
    enabled: bool,
}

fn choices(peers: &[TailscaleStatusPeer], saved: &str) -> Vec<Choice> {
    let mut names = HashMap::new();
    for peer in peers {
        let value = names
            .entry(peer.host_name.as_str())
            .or_insert(Some(peer.ip.as_str()));
        if *value != Some(peer.ip.as_str()) {
            *value = None;
        }
    }
    let mut sorted = peers.iter().collect::<Vec<_>>();
    sorted.sort_by_cached_key(|peer| peer_listing_rank(peer, peer.exit_node_option));
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for peer in sorted {
        let unique_name = !peer.host_name.is_empty() && names[peer.host_name.as_str()].is_some();
        let value = if unique_name && (peer.host_name == saved || peer.ip.is_empty()) {
            &peer.host_name
        } else {
            &peer.ip
        };
        if value.is_empty() || !seen.insert(value) {
            continue;
        }
        result.push(Choice {
            value: value.clone(),
            label: peer_label(peer),
            online: peer.online,
            in_use: peer.exit_node,
            eligible: peer.exit_node_option,
            enabled: peer.exit_node_option || value == saved,
        });
    }
    result
}

fn peer_label(peer: &TailscaleStatusPeer) -> String {
    [peer.host_name.as_str(), peer.ip.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone, Default)]
struct ReportedTailnet {
    addresses: String,
    active_exit: String,
    peers_online: Option<(usize, usize)>,
}

impl ReportedTailnet {
    fn new(addresses: &[String], peers: &[TailscaleStatusPeer]) -> Self {
        Self {
            addresses: addresses.join(" · "),
            active_exit: peers
                .iter()
                .find(|peer| peer.exit_node)
                .map_or_else(String::new, peer_label),
            peers_online: (!peers.is_empty())
                .then(|| (peers.iter().filter(|peer| peer.online).count(), peers.len())),
        }
    }

    fn rows(&self, lang: Lang) -> ModelRc<TsStatusRow> {
        let row = |key, value: &str| TsStatusRow {
            label: words(lang, "nodes", key).into(),
            value: value.into(),
        };
        let mut rows = vec![
            row(
                "meshInfoIntranetIp",
                if self.addresses.is_empty() {
                    words(lang, "nodes", "meshInfoIpUnavailable")
                } else {
                    &self.addresses
                },
            ),
            row(
                "meshInfoActiveExit",
                if self.active_exit.is_empty() {
                    words(lang, "nodes", "meshInfoNone")
                } else {
                    &self.active_exit
                },
            ),
        ];
        if let Some((online, total)) = self.peers_online {
            rows.push(row("meshInfoPeers", &format!("{online}/{total}")));
        }
        ModelRc::new(VecModel::from(rows))
    }
}

#[derive(Default)]
struct Frame {
    logged_in: bool,
    choices: Vec<Choice>,
    reported: ReportedTailnet,
}

impl Frame {
    fn new(event: &TailscaleStatusEvent, saved: &str) -> Self {
        Self {
            logged_in: event.logged_in,
            choices: choices(&event.peers, saved),
            reported: ReportedTailnet::new(&event.tailscale_ips, &event.peers),
        }
    }
}

enum CachedAuth {
    Reading(Target, oneshot::Receiver<Option<bool>>),
    Observed(Target, Option<bool>),
}

#[derive(Default)]
pub(super) struct PeerOptions {
    target: Option<Target>,
    frame: Option<Frame>,
    last_report: Option<(String, u64, ReportedTailnet)>,
    cached_auth: Option<CachedAuth>,
    #[cfg(target_os = "ios")]
    pending: Option<(Target, oneshot::Receiver<Option<Frame>>)>,
    #[cfg(target_os = "ios")]
    requested: Option<Target>,
}

impl PeerOptions {
    pub(super) fn refresh(
        &mut self,
        state: &AppRuntime,
        _owner: &Owner,
        _executor: &Handle,
        form: Option<&Form>,
    ) {
        if self.last_report.as_ref().is_some_and(|(id, revision, _)| {
            form.is_none_or(|form| {
                form.protocol != MeshProtocol::Tailscale
                    || &form.id != id
                    || form.revision != *revision
                    || state.config().saved_revision() != *revision
            })
        }) {
            self.last_report = None;
        }
        let target = form.and_then(|form| Target::capture(state, form));
        if self.target != target {
            self.frame = None;
            self.target = target.clone();
        }
        let (Some(target), Some(form)) = (target, form) else {
            #[cfg(target_os = "ios")]
            {
                self.requested = None;
            }
            return;
        };
        match &target.source {
            Source::Managed => self.frame = Self::managed_frame(state, &target, form.saved_exit()),
            #[cfg(target_os = "ios")]
            Source::Observed(_) => {
                self.refresh_observed(_owner, _executor, target.clone(), form.saved_exit())
            }
            Source::Cached => {}
        }
        if self.frame.is_none() {
            self.refresh_cached(_owner, _executor, &target);
        }
        if let Some(frame) = self.frame.as_ref() {
            self.last_report = Some((form.id.clone(), form.revision, frame.reported.clone()));
        }
    }

    fn refresh_cached(&mut self, owner: &Owner, executor: &Handle, target: &Target) {
        if let Some(CachedAuth::Reading(pending, result)) = self.cached_auth.as_mut() {
            match result.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                result => {
                    self.cached_auth =
                        Some(CachedAuth::Observed(pending.clone(), result.ok().flatten()))
                }
            }
        }
        if matches!(&self.cached_auth, Some(CachedAuth::Observed(observed, _)) if observed == target)
        {
            return;
        }
        let owner = owner.clone();
        let expected = target.clone();
        let (send, receive) = oneshot::channel();
        self.cached_auth = Some(CachedAuth::Reading(target.clone(), receive));
        executor.spawn_blocking(move || {
            let state = runtime(&owner);
            let cached = super::mesh_native::cached_authorizations(
                &state,
                expected.revision,
                std::slice::from_ref(&expected.id),
            )
            .and_then(|values| values.get(&expected.id).copied());
            let _ = send.send(cached);
        });
    }

    fn managed_frame(state: &AppRuntime, target: &Target, saved: &str) -> Option<Frame> {
        let proxy = state.proxy();
        let event = proxy.with_idle_core_generation(target.generation, || {
            state.mesh().ts_status_event(&target.id)
        })??;
        let status = proxy.status();
        (status.running
            && !status.starting
            && status.main_generation == target.generation
            && status.start_time == target.started_at
            && !proxy.core_lifecycle_busy()
            && state.config().saved_revision() == target.revision)
            .then(|| Frame::new(&event, saved))
    }

    #[cfg(target_os = "ios")]
    fn refresh_observed(&mut self, owner: &Owner, executor: &Handle, target: Target, saved: &str) {
        if let Some((requested, receiver)) = self.pending.as_mut() {
            match receiver.try_recv() {
                Ok(frame) => {
                    if *requested == target && self.requested.as_ref() == Some(&target) {
                        self.frame = frame;
                    }
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => self.pending = None,
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if self.pending.is_some() || self.requested.as_ref() == Some(&target) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.pending = Some((target.clone(), rx));
        self.requested = Some(target.clone());
        let saved = saved.to_owned();
        let owner = owner.clone();
        executor.spawn(async move {
            let state = runtime(&owner);
            let snapshot = state.proxy().tailscale_status_snapshot().await;
            let frame = if snapshot.connected
                && snapshot.observed_main_generation == Some(target.generation)
                && snapshot.observed_config_digest.is_some()
                && state.config().saved_revision() == target.revision
                && matches!(&target.source, Source::Observed(expected)
                    if state.proxy().observed_ios_tailnet_owner(target.generation).as_ref() == Some(expected))
            {
                snapshot.statuses.iter().find(|event| event.server_id == target.id)
                    .map(|event| Frame::new(event, &saved))
            } else {
                None
            };
            let _ = tx.send(frame);
        });
    }

    pub(super) fn request_refresh(&mut self) {
        if matches!(self.cached_auth, Some(CachedAuth::Observed(..))) {
            self.cached_auth = None;
        }
        #[cfg(target_os = "ios")]
        {
            self.requested = None;
            if self.observed_target() {
                self.frame = None;
            }
        }
    }

    pub(super) fn managed_logged_in(&self, id: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| target.source == Source::Managed && target.id == id)
            && self.frame.as_ref().is_some_and(|frame| frame.logged_in)
    }

    pub(super) fn allows(&self, state: &AppRuntime, form: &Form, value: &str) -> bool {
        if value.is_empty() {
            return form.protocol == MeshProtocol::Tailscale;
        }
        let Some(target) =
            Target::capture(state, form).filter(|target| self.target.as_ref() == Some(target))
        else {
            return false;
        };
        if target.source == Source::Managed {
            return Self::managed_frame(state, &target, form.saved_exit()).is_some_and(|frame| {
                frame
                    .choices
                    .iter()
                    .any(|choice| choice.enabled && choice.value == value)
            });
        }
        self.frame.as_ref().is_some_and(|frame| {
            frame
                .choices
                .iter()
                .any(|choice| choice.enabled && choice.value == value)
        })
    }

    pub(super) fn model(&self, lang: Lang, form: Option<&Form>) -> TsExitModel {
        let Some(form) = form.filter(|form| form.protocol == MeshProtocol::Tailscale) else {
            return TsExitModel::default();
        };
        let tr = |key| words(lang, "ts", key);
        let target_matches = self
            .target
            .as_ref()
            .is_some_and(|target| target.id == form.id && target.revision == form.revision);
        let frame = self.frame.as_ref().filter(|_| target_matches);
        // Last-known UI data must never enable an exit choice or an account action.
        let last_known = || {
            self.last_report
                .as_ref()
                .filter(|(id, revision, _)| id == &form.id && *revision == form.revision)
                .map(|(_, _, report)| {
                    (
                        words(lang, "nodes", "meshInfoStale").into(),
                        report.rows(lang),
                    )
                })
        };
        let (status_heading, status_rows) = frame
            .map(|frame| {
                let status = if self
                    .target
                    .as_ref()
                    .is_some_and(|target| target.source == Source::Managed)
                {
                    "meshInfoRuntime"
                } else {
                    "meshInfoStale"
                };
                (
                    words(lang, "nodes", status).into(),
                    frame.reported.rows(lang),
                )
            })
            .or_else(last_known)
            .or_else(|| {
                let Some(CachedAuth::Observed(target, Some(true))) = self.cached_auth.as_ref()
                else {
                    return None;
                };
                (self.target.as_ref() == Some(target) && target_matches).then(|| {
                    (
                        format!(
                            "{} · {}",
                            words(lang, "nodes", "meshInfoStale"),
                            tr("authorizationComplete")
                        )
                        .into(),
                        ModelRc::default(),
                    )
                })
            })
            .unwrap_or_default();
        let rows = frame
            .into_iter()
            .flat_map(|frame| &frame.choices)
            .map(|choice| {
                let mut state = vec![
                    tr(if choice.online {
                        "peerOnline"
                    } else {
                        "exitOffline"
                    }),
                    tr(if choice.eligible {
                        "exitAvailable"
                    } else {
                        "exitNotAdvertised"
                    }),
                ];
                if choice.in_use {
                    state.push(tr("exitInUse"));
                }
                TsExitChoice {
                    value: choice.value.as_str().into(),
                    label: choice.label.as_str().into(),
                    detail: state.join(" · ").into(),
                    enabled: choice.enabled,
                    selected: form.current_exit() == choice.value,
                }
            })
            .collect::<Vec<_>>();
        let no_exit = form.current_exit().is_empty();
        let selected = rows.iter().find(|row| row.selected);
        TsExitModel {
            context: format!("{}:{}", form.revision, form.id).into(),
            title: tr("exitNode").into(),
            none: tr("exitNone").into(),
            manual: words(lang, "common", "customEllipsis").into(),
            current: if no_exit {
                tr("exitNone").into()
            } else {
                selected.map_or_else(|| form.current_exit().into(), |row| row.label.clone())
            },
            editing_manual: !no_exit && selected.is_none(),
            empty: if frame.is_none() {
                tr("exitEmptyHint")
            } else {
                ""
            }
            .into(),
            refresh: if target_matches {
                self.refresh_label(lang)
            } else {
                ""
            }
            .into(),
            rows: ModelRc::new(VecModel::from(rows)),
            no_exit,
            status_heading,
            status_rows,
        }
    }

    fn refresh_label(&self, _lang: Lang) -> &str {
        #[cfg(target_os = "ios")]
        if self.observed_target() && self.pending.is_none() {
            return words(_lang, "common", "refresh");
        }
        ""
    }

    #[cfg(target_os = "ios")]
    fn observed_target(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| matches!(&target.source, Source::Observed(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_authorization_describes_history_without_exposing_peer_choices() {
        use slint::Model as _;
        let saved = serde_json::json!({
            "id": "node", "name": "Tailnet", "protocol": "tailscale",
        });
        let form = Form::new(3, MeshProtocol::Tailscale, Some(&saved));
        let target = Target {
            id: "node".into(),
            revision: 3,
            generation: 1,
            started_at: None,
            source: Source::Cached,
        };
        let mut options = PeerOptions {
            target: Some(target.clone()),
            cached_auth: Some(CachedAuth::Observed(target.clone(), Some(true))),
            ..Default::default()
        };
        let report = options.model(Lang::EnUS, Some(&form));
        assert!(report.status_heading.as_str().contains("last known"));
        assert_eq!(report.rows.row_count(), 0);
        assert!(!options.managed_logged_in("node"));
        options.cached_auth = Some(CachedAuth::Observed(target, None));
        assert!(options
            .model(Lang::EnUS, Some(&form))
            .status_heading
            .is_empty());
    }

    fn peer(name: &str, ip: &str, online: bool, eligible: bool) -> TailscaleStatusPeer {
        TailscaleStatusPeer {
            host_name: name.into(),
            ip: ip.into(),
            online,
            exit_node: false,
            exit_node_option: eligible,
            active: false,
            stable_id: None,
            details: Default::default(),
        }
    }

    #[test]
    fn exit_chooser_keeps_live_order_and_disables_non_exit_peers() {
        let peers = [
            peer("Alpha", "100.64.0.1", false, true),
            peer("Alpha", "100.64.0.2", true, false),
            peer("Zebra", "100.64.0.3", true, true),
            peer("beta", "100.64.0.4", true, true),
        ];
        let options = choices(&peers, "100.64.0.2");
        assert_eq!(
            options
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            ["100.64.0.4", "100.64.0.3", "100.64.0.2", "100.64.0.1"]
        );
        assert!(options[2].enabled);
        assert!(!choices(&peers, "")[2].enabled);
    }

    #[test]
    fn ambiguous_saved_name_never_redirects_to_a_peer_with_the_same_name() {
        let peers = [
            peer("office", "100.64.0.1", false, true),
            peer("office", "100.64.0.2", true, true),
            peer("office", "100.64.0.2", true, true),
        ];
        let options = choices(&peers, "office");
        assert_eq!(options.len(), 2);
        assert!(options.iter().all(|option| option.value != "office"));
        assert_eq!(choices(&peers[..1], "office")[0].value, "office");
    }

    #[test]
    fn runtime_report_separates_local_addresses_and_active_exit_from_capability() {
        let mut active = peer("remote", "100.64.0.3", false, true);
        active.exit_node = true;
        let capable = peer("available", "100.64.0.7", true, true);
        let addresses = ["100.64.0.1".to_owned(), "fd7a::1".to_owned()];
        let report = ReportedTailnet::new(&addresses, &[capable, active]);
        assert_eq!(report.addresses, "100.64.0.1 · fd7a::1");
        assert_eq!(report.active_exit, "remote · 100.64.0.3");
        assert_eq!(report.peers_online, Some((1, 2)));
        let empty = ReportedTailnet::new(&[], &[]);
        assert!(empty.addresses.is_empty());
        assert!(empty.active_exit.is_empty());
        assert_eq!(empty.peers_online, None);
    }
}
