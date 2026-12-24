//! Dashboard projection from the App's existing endpoint observers.

use std::{collections::BTreeMap, net::IpAddr};

use polaris_singbox_grpc::daemon;
use polaris_stats_engine::log_presentation::{project_masked_log_text, LogMaskPolicy};

use crate::{
    commands::vpn::{VpnChallengeKey, VpnProtocol},
    runtime::{
        tailscale_status::{decode_tailscale_status, TailscaleStatusEvent},
        vpn_status::{
            decode_openconnect_status, decode_openvpn_status, OpenConnectStatusEvent,
            OpenVpnStatusEvent,
        },
        AppRuntime,
    },
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub key: String,
    pub server_id: String,
    pub protocol: &'static str,
    pub tag: String,
    pub state: String,
    pub facts: Vec<(&'static str, String)>,
    pub challenge: Option<VpnChallengeKey>,
    pub self_addresses: Vec<(&'static str, String)>,
    pub self_details: Option<DeviceDetails>,
    pub peers: Vec<Peer>,
    pub remote_tailnet: Option<RemoteTailnet>,
    pub endpoint_auth: Option<super::remote::Challenge>,
    pub manage_local_tailscale: bool,
    pub taildrop_available: bool,
    pub taildrop_unread: i32,
    pub ssh_identity: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Peer {
    pub id: String,
    pub label: String,
    pub address: Option<IpAddr>,
    pub online: bool,
    pub addresses: Vec<(&'static str, String)>,
    pub details: DeviceDetails,
    pub ssh_id: Option<String>,
    pub taildrop_id: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DeviceDetails {
    pub os: String,
    pub key_expiry: i64,
    pub expired: bool,
    pub last_seen: Option<i64>,
    pub exit_node: Option<bool>,
    pub shared_in: bool,
}

impl DeviceDetails {
    fn from_peer(peer: &crate::runtime::tailscale_status::TailscaleStatusPeer) -> Self {
        Self {
            os: peer.details.os.clone(),
            key_expiry: peer.details.key_expiry,
            expired: peer.details.expired,
            last_seen: (!peer.online).then_some(peer.details.last_seen),
            exit_node: peer.exit_node_option.then_some(peer.exit_node),
            shared_in: peer.details.sharee_node,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RemoteTailnet {
    pub exits: Vec<(String, String)>,
    pub selected: Option<String>,
    pub can_logout: bool,
}

impl Endpoint {
    fn new(kind: &'static str, protocol: &'static str, id: &str, state: String) -> Self {
        Self {
            key: format!("{kind}/{id}"),
            server_id: id.into(),
            protocol,
            tag: String::new(),
            state,
            facts: Vec::new(),
            challenge: None,
            self_addresses: Vec::new(),
            self_details: None,
            peers: Vec::new(),
            remote_tailnet: None,
            endpoint_auth: None,
            manage_local_tailscale: false,
            taildrop_available: false,
            taildrop_unread: 0,
            ssh_identity: None,
        }
    }

    fn fact(&mut self, key: &'static str, value: String) {
        if !value.trim().is_empty() {
            self.facts.push((key, value));
        }
    }

    fn warning(&mut self, value: Option<&str>) {
        if let Some(message) =
            value.and_then(|value| project_masked_log_text(value, LogMaskPolicy::AlwaysMask))
        {
            self.fact("error", message.as_str().into());
        }
    }

    fn addresses(&mut self, ipv4: &[String], ipv6: &[String], dns: &[String], mtu: u32) {
        self.fact("ipv4", ipv4.join(" · "));
        self.fact("ipv6", ipv6.join(" · "));
        self.fact("dns", dns.join(" · "));
        if mtu > 0 {
            self.fact("mtu", mtu.to_string());
        }
    }
}

pub(super) fn current(runtime: &AppRuntime, port: u16, selected: &str) -> Vec<Endpoint> {
    let proxy = runtime.proxy();
    let generation = proxy.core_generation();
    if !proxy.status().running {
        return Vec::new();
    }
    let mut endpoints = runtime
        .mesh()
        .project_dashboard_endpoints(|tailscale_status, oc, ovpn| {
            tailscale_status
                .iter()
                .map(|status| tailscale(status, selected))
                .chain(
                    oc.iter()
                        .map(|status| openconnect(status, selected, Some(generation))),
                )
                .chain(
                    ovpn.iter()
                        .map(|status| openvpn(status, selected, Some(generation))),
                )
                .collect::<Vec<_>>()
        });
    endpoints.retain_mut(|endpoint| {
        let Some((running_port, _, tag)) = proxy.management_target_for(&endpoint.server_id) else {
            return false;
        };
        if running_port != port {
            return false;
        }
        endpoint.tag = tag;
        endpoint.manage_local_tailscale = endpoint.protocol == "Tailscale";
        true
    });
    if proxy.core_generation() == generation {
        endpoints
    } else {
        Vec::new()
    }
}

pub(super) async fn remote(client: &super::remote::Client, selected: &str) -> Vec<Endpoint> {
    let status = client
        .first::<daemon::ServiceStatus>("SubscribeServiceStatus", daemon::Empty {})
        .await;
    if !status.is_ok_and(|status| status.status == daemon::service_status::Type::Started as i32) {
        return Vec::new();
    }
    let (tailscale_snapshot, version) = tokio::join!(
        client.first::<daemon::TailscaleStatusUpdate>("SubscribeTailscaleStatus", daemon::Empty {}),
        client.unary::<daemon::Version>("GetVersion", daemon::Empty {}),
    );
    let api_version = version.ok().map_or(0, |version| version.api_version);
    let mut endpoints = Vec::new();
    if let Ok(snapshot) = tailscale_snapshot {
        let tags = remote_tags(
            snapshot
                .endpoints
                .iter()
                .map(|endpoint| &endpoint.endpoint_tag),
        );
        endpoints.extend(
            decode_tailscale_status(&snapshot, &tags)
                .iter()
                .map(|status| {
                    let mut endpoint = tailscale(status, selected);
                    endpoint.tag.clone_from(&status.server_id);
                    endpoint.taildrop_available &= api_version >= 4;
                    if endpoint.key == selected {
                        endpoint.remote_tailnet = Some(remote_tailnet(status));
                    }
                    endpoint
                }),
        );
    }
    if api_version >= 3 {
        let (openconnect_snapshot, openvpn_snapshot) = tokio::join!(
            client.first::<daemon::OpenConnectStatusUpdate>(
                "SubscribeOpenConnectStatus",
                daemon::Empty {}
            ),
            client.first::<daemon::OpenVpnStatusUpdate>("SubscribeOpenVPNStatus", daemon::Empty {}),
        );
        if let Ok(snapshot) = openconnect_snapshot {
            let tags = remote_tags(
                snapshot
                    .endpoints
                    .iter()
                    .map(|endpoint| &endpoint.endpoint_tag),
            );
            endpoints.extend(
                decode_openconnect_status(&snapshot, &tags)
                    .iter()
                    .map(|status| {
                        let mut endpoint = openconnect(status, selected, None);
                        endpoint.tag.clone_from(&status.server_id);
                        if endpoint.key == selected {
                            endpoint.endpoint_auth = status
                                .auth_challenge
                                .as_ref()
                                .and_then(super::remote::Challenge::openconnect);
                        }
                        endpoint
                    }),
            );
        }
        if let Ok(snapshot) = openvpn_snapshot {
            let tags = remote_tags(
                snapshot
                    .endpoints
                    .iter()
                    .map(|endpoint| &endpoint.endpoint_tag),
            );
            endpoints.extend(
                decode_openvpn_status(&snapshot, &tags)
                    .iter()
                    .map(|status| {
                        let mut endpoint = openvpn(status, selected, None);
                        endpoint.tag.clone_from(&status.server_id);
                        if endpoint.key == selected {
                            endpoint.endpoint_auth = status
                                .challenge
                                .as_ref()
                                .and_then(super::remote::Challenge::openvpn);
                        }
                        endpoint
                    }),
            );
        }
    }
    endpoints
}

fn remote_tailnet(status: &TailscaleStatusEvent) -> RemoteTailnet {
    let exits = if status.exit_ready() {
        status
            .peers
            .iter()
            .filter(|peer| peer.exit_node_option)
            .filter_map(|peer| {
                let id = peer.stable_id.clone()?;
                let label = if peer.host_name.is_empty() {
                    peer.ip.clone()
                } else {
                    peer.host_name.clone()
                };
                (!id.is_empty()).then_some((id, label))
            })
            .collect()
    } else {
        Vec::new()
    };
    RemoteTailnet {
        exits,
        selected: status
            .exit_ready()
            .then(|| {
                status
                    .details
                    .exit_node
                    .as_ref()
                    .and_then(|peer| peer.stable_id.clone())
            })
            .flatten(),
        can_logout: status.logged_in && status.details.self_peer.is_some(),
    }
}

#[derive(Clone)]
pub(super) enum RemoteTailAction {
    Exit { endpoint: String, stable_id: String },
    Logout { endpoint: String },
}

impl RemoteTailAction {
    pub(super) fn is_offered(&self, endpoint: &Endpoint) -> bool {
        if endpoint.tag != self.tag() {
            return false;
        }
        let Some(tailnet) = &endpoint.remote_tailnet else {
            return false;
        };
        match self {
            Self::Exit { stable_id, .. } => {
                if stable_id.is_empty() {
                    tailnet.selected.is_some()
                } else {
                    tailnet.selected.as_ref() != Some(stable_id)
                        && tailnet.exits.iter().any(|option| &option.0 == stable_id)
                }
            }
            Self::Logout { .. } => tailnet.can_logout,
        }
    }

    fn tag(&self) -> &str {
        match self {
            Self::Exit { endpoint, .. } | Self::Logout { endpoint } => endpoint,
        }
    }

    pub(super) async fn run(
        &self,
        client: &super::remote::Client,
        current: impl Fn() -> bool,
    ) -> bool {
        let snapshot = client
            .first::<daemon::TailscaleStatusUpdate>("SubscribeTailscaleStatus", daemon::Empty {})
            .await;
        let Ok(snapshot) = snapshot else {
            return false;
        };
        let tags = remote_tags(
            snapshot
                .endpoints
                .iter()
                .map(|endpoint| &endpoint.endpoint_tag),
        );
        let offered = decode_tailscale_status(&snapshot, &tags)
            .iter()
            .any(|status| {
                status.server_id == self.tag() && {
                    let mut entry = tailscale(status, "");
                    entry.tag.clone_from(&status.server_id);
                    entry.remote_tailnet = Some(remote_tailnet(status));
                    self.is_offered(&entry)
                }
            });
        if !offered || !current() {
            return false;
        }
        let accepted = match self {
            Self::Exit {
                endpoint,
                stable_id,
            } => {
                client
                    .acknowledge(
                        "SetTailscaleExitNode",
                        daemon::SetTailscaleExitNodeRequest {
                            endpoint_tag: endpoint.clone(),
                            stable_id: stable_id.clone(),
                        },
                    )
                    .await
            }
            Self::Logout { endpoint } => {
                client
                    .acknowledge(
                        "TailscaleLogout",
                        daemon::TailscaleLogoutRequest {
                            endpoint_tag: endpoint.clone(),
                        },
                    )
                    .await
            }
        };
        if accepted.is_err() || !current() {
            return false;
        }
        tokio::time::timeout(polaris_singbox_grpc::SNAPSHOT_TIMEOUT, async {
            let Ok(mut stream) = client
                .open::<daemon::TailscaleStatusUpdate>("SubscribeTailscaleStatus", daemon::Empty {})
                .await
            else {
                return false;
            };
            while current() {
                let Ok(Some(update)) = stream.next().await else {
                    return false;
                };
                let matched = update
                    .endpoints
                    .iter()
                    .find(|item| item.endpoint_tag == self.tag());
                if matched.is_some_and(|endpoint| self.confirmed(endpoint)) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    fn confirmed(&self, actual: &daemon::TailscaleEndpointStatus) -> bool {
        if actual.endpoint_tag != self.tag() {
            return false;
        }
        match self {
            Self::Exit { stable_id, .. } => {
                actual
                    .exit_node
                    .as_ref()
                    .map_or("", |peer| peer.stable_id.as_str())
                    == stable_id
            }
            Self::Logout { .. } => {
                matches!(actual.backend_state.as_str(), "NeedsLogin" | "NoState")
            }
        }
    }
}

pub(super) fn local_peer_exists(
    runtime: &AppRuntime,
    port: u16,
    request: &daemon::TailscalePingRequest,
) -> bool {
    let Ok(address) = request.peer_ip.parse::<IpAddr>() else {
        return false;
    };
    let candidates = runtime
        .mesh()
        .project_dashboard_endpoints(|statuses, _, _| {
            statuses
                .iter()
                .filter(|status| {
                    status
                        .peers
                        .iter()
                        .any(|peer| first_address(&peer.details.tailscale_ips) == Some(address))
                })
                .map(|status| status.server_id.clone())
                .collect::<Vec<_>>()
        });
    candidates.into_iter().any(|id| {
        runtime
            .proxy()
            .management_target_for(&id)
            .is_some_and(|(target_port, _, tag)| target_port == port && tag == request.endpoint_tag)
    })
}

pub(super) async fn remote_peer_exists(
    client: &super::remote::Client,
    request: &daemon::TailscalePingRequest,
) -> bool {
    let Ok(address) = request.peer_ip.parse::<IpAddr>() else {
        return false;
    };
    client
        .first::<daemon::TailscaleStatusUpdate>("SubscribeTailscaleStatus", daemon::Empty {})
        .await
        .is_ok_and(|frame| {
            frame.endpoints.iter().any(|endpoint| {
                endpoint.endpoint_tag == request.endpoint_tag
                    && endpoint
                        .user_groups
                        .iter()
                        .flat_map(|group| &group.peers)
                        .any(|peer| first_address(&peer.tailscale_i_ps) == Some(address))
            })
        })
}

fn ssh_id<'a>(online: bool, stable_id: Option<&'a str>, keys: &[String]) -> Option<&'a str> {
    stable_id.filter(|id| online && !id.is_empty() && keys.iter().any(|key| !key.trim().is_empty()))
}

pub(super) async fn ssh_host_keys(
    authority: &super::ConnectionAuthority,
    runtime: &AppRuntime,
    client: &super::management::Client,
    endpoint_tag: &str,
    stable_id: &str,
    address: IpAddr,
    identity: Option<&str>,
) -> Option<Vec<String>> {
    match &authority.source {
        super::DashboardSource::Local { port, .. } => {
            let candidates = runtime
                .mesh()
                .project_dashboard_endpoints(|statuses, _, _| {
                    statuses
                        .iter()
                        .filter(|status| {
                            identity.is_none_or(|id| {
                                status
                                    .details
                                    .self_peer
                                    .as_ref()
                                    .and_then(|peer| peer.stable_id.as_deref())
                                    == Some(id)
                            })
                        })
                        .filter_map(|status| {
                            status.peers.iter().find_map(|peer| {
                                let keys = &peer.details.ssh_host_keys;
                                (first_address(&peer.details.tailscale_ips) == Some(address)
                                    && ssh_id(peer.online, peer.stable_id.as_deref(), keys)
                                        == Some(stable_id))
                                .then(|| (status.server_id.clone(), keys.clone()))
                            })
                        })
                        .collect::<Vec<_>>()
                });
            candidates.into_iter().find_map(|(id, keys)| {
                runtime
                    .proxy()
                    .management_target_for(&id)
                    .is_some_and(|(current_port, _, current_tag)| {
                        current_port == *port && current_tag == endpoint_tag
                    })
                    .then_some(keys)
            })
        }
        super::DashboardSource::Remote(_) => {
            let super::management::Client::Remote(client) = client else {
                return None;
            };
            let status = client
                .first::<daemon::TailscaleStatusUpdate>(
                    "SubscribeTailscaleStatus",
                    daemon::Empty {},
                )
                .await
                .ok()?;
            status
                .endpoints
                .into_iter()
                .find(|endpoint| {
                    endpoint.endpoint_tag == endpoint_tag
                        && identity.is_none_or(|id| {
                            endpoint
                                .self_
                                .as_ref()
                                .is_some_and(|peer| peer.stable_id == id)
                        })
                })?
                .user_groups
                .into_iter()
                .flat_map(|group| group.peers)
                .find_map(|peer| {
                    (first_address(&peer.tailscale_i_ps) == Some(address)
                        && ssh_id(peer.online, Some(&peer.stable_id), &peer.ssh_host_keys)
                            == Some(stable_id))
                    .then_some(peer.ssh_host_keys)
                })
        }
    }
}

fn first_address(addresses: &[String]) -> Option<IpAddr> {
    addresses.first()?.parse().ok()
}

fn remote_tags<'a>(tags: impl Iterator<Item = &'a String>) -> BTreeMap<String, String> {
    tags.filter(|tag| !tag.is_empty())
        .map(|tag| (tag.clone(), tag.clone()))
        .collect()
}

fn tailscale(status: &TailscaleStatusEvent, selected: &str) -> Endpoint {
    let details = &status.details;
    let mut endpoint = Endpoint::new(
        "tailscale",
        "Tailscale",
        &status.server_id,
        state_text(&details.state_text, &status.backend_state),
    );
    if endpoint.key != selected {
        return endpoint;
    }
    endpoint.endpoint_auth = status
        .auth_url
        .as_deref()
        .and_then(super::remote::Challenge::tailscale);
    endpoint.ssh_identity = details
        .self_peer
        .as_ref()
        .and_then(|peer| peer.stable_id.clone());
    endpoint.taildrop_available = status.logged_in && status.can_share_files;
    if endpoint.taildrop_available {
        endpoint.taildrop_unread = status.unread_file_count.max(0);
    }
    endpoint.fact("network", details.network_name.clone());
    endpoint.fact("addresses", status.tailscale_ips.join(" · "));
    endpoint.fact("magicDns", details.magic_dns_suffix.clone());
    if let Some(peer) = &details.self_peer {
        endpoint.fact("host", peer.host_name.clone());
        endpoint.self_addresses = peer_addresses(peer);
        endpoint.self_details = Some(DeviceDetails::from_peer(peer));
    }
    if let Some(peer) = &details.exit_node {
        endpoint.fact("exit", peer.host_name.clone());
    }
    if !status.peers.is_empty() {
        endpoint.fact("peers", status.peers.len().to_string());
    }
    endpoint.peers = status
        .peers
        .iter()
        .filter_map(|peer| {
            let address = first_address(&peer.details.tailscale_ips);
            let stable_id = peer.stable_id.as_deref();
            let id = match stable_id {
                Some(id) => format!("stable/{id}"),
                None => format!("address/{}", address?),
            };
            let label = if !peer.host_name.is_empty() {
                peer.host_name.clone()
            } else if let Some(address) = address {
                address.to_string()
            } else {
                stable_id.unwrap_or_default().into()
            };
            let ssh_id = address
                .and_then(|_| ssh_id(peer.online, stable_id, &peer.details.ssh_host_keys))
                .map(str::to_owned);
            Some(Peer {
                id,
                label,
                address,
                online: peer.online,
                addresses: peer_addresses(peer),
                details: DeviceDetails::from_peer(peer),
                ssh_id,
                taildrop_id: peer
                    .stable_id
                    .as_ref()
                    .filter(|id| {
                        endpoint.taildrop_available
                            && peer.online
                            && peer.details.can_receive_files
                            && !id.is_empty()
                    })
                    .cloned(),
            })
        })
        .collect();
    endpoint
}

fn peer_addresses(
    peer: &crate::runtime::tailscale_status::TailscaleStatusPeer,
) -> Vec<(&'static str, String)> {
    let dns = peer
        .details
        .dns_name
        .strip_suffix('.')
        .unwrap_or(&peer.details.dns_name);
    let ips = || {
        peer.details
            .tailscale_ips
            .iter()
            .filter_map(|value| value.parse::<IpAddr>().ok())
    };
    [
        ("peerMagicDns", dns.to_owned()),
        ("host", peer.host_name.clone()),
        (
            "ipv4",
            ips()
                .find(IpAddr::is_ipv4)
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
        ),
        (
            "ipv6",
            ips()
                .find(IpAddr::is_ipv6)
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
        ),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .collect()
}

fn openconnect(
    status: &OpenConnectStatusEvent,
    selected: &str,
    generation: Option<u64>,
) -> Endpoint {
    let mut endpoint = Endpoint::new(
        "openconnect",
        "OpenConnect",
        &status.server_id,
        state_text(&status.state_text, &status.state),
    );
    if endpoint.key != selected {
        return endpoint;
    }
    if let Some(info) = &status.tunnel_info {
        endpoint.fact("server", info.server.clone());
        endpoint.fact("protocol", info.flavor.clone());
        endpoint.fact("transport", info.transport.clone());
        endpoint.addresses(&info.ipv4, &info.ipv6, &info.dns, info.mtu);
    }
    endpoint.warning(status.error.as_deref());
    // The old hosted dashboard could submit the Core form. Its browser
    // authentication depends on a host bridge which Polaris did not inject.
    if let Some(challenge) = status
        .auth_challenge
        .as_ref()
        .filter(|challenge| challenge.kind == "form")
    {
        endpoint.challenge = generation.and_then(|generation| {
            vpn_challenge(
                VpnProtocol::OpenConnect,
                generation,
                status.server_id.clone(),
                challenge.id.clone(),
            )
        });
    }
    endpoint
}

fn openvpn(status: &OpenVpnStatusEvent, selected: &str, generation: Option<u64>) -> Endpoint {
    let mut endpoint = Endpoint::new(
        "openvpn",
        "OpenVPN",
        &status.server_id,
        state_text(&status.state_text, &status.state),
    );
    if endpoint.key != selected {
        return endpoint;
    }
    if let Some(info) = &status.tunnel_info {
        endpoint.fact("server", info.server.clone());
        endpoint.fact("network", info.network.clone());
        endpoint.fact("cipher", info.cipher.clone());
        endpoint.addresses(&info.ipv4, &info.ipv6, &info.dns, info.mtu);
    }
    endpoint.warning(status.error.as_deref());
    if let Some(challenge) = status.challenge.as_ref().filter(|challenge| {
        matches!(
            challenge.kind.as_str(),
            "credentials" | "secret" | "open-url"
        )
    }) {
        endpoint.challenge = generation.and_then(|generation| {
            vpn_challenge(
                VpnProtocol::OpenVpn,
                generation,
                status.server_id.clone(),
                challenge.id.clone(),
            )
        });
    }
    endpoint
}

fn vpn_challenge(
    protocol: VpnProtocol,
    generation: u64,
    server_id: String,
    challenge_id: String,
) -> Option<VpnChallengeKey> {
    (!challenge_id.is_empty()).then_some(VpnChallengeKey {
        protocol,
        generation,
        server_id,
        challenge_id,
    })
}

fn state_text(description: &str, code: &str) -> String {
    if description.trim().is_empty() {
        code.into()
    } else {
        description.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::vpn_status::OpenConnectAuthChallenge;

    #[test]
    fn tailnet_peer_details_keep_the_reported_host_and_each_address_family() {
        use crate::runtime::tailscale_status::{TailscalePeerDetails, TailscaleStatusPeer};

        let facts = peer_addresses(&TailscaleStatusPeer {
            host_name: "gateway".into(),
            ip: "100.64.0.1".into(),
            online: true,
            exit_node: false,
            exit_node_option: false,
            active: false,
            stable_id: None,
            details: TailscalePeerDetails {
                dns_name: "gateway.example.test.".into(),
                tailscale_ips: vec![
                    "fd7a:115c:a1e0::1".into(),
                    "invalid".into(),
                    "100.64.0.1".into(),
                    "100.64.0.2".into(),
                ],
                ..Default::default()
            },
        });
        assert_eq!(
            facts,
            [
                ("peerMagicDns", "gateway.example.test".into()),
                ("host", "gateway".into()),
                ("ipv4", "100.64.0.1".into()),
                ("ipv6", "fd7a:115c:a1e0::1".into()),
            ]
        );
    }

    #[test]
    fn an_observed_tailnet_device_without_an_address_stays_visible() {
        let snapshot = daemon::TailscaleStatusUpdate {
            endpoints: vec![daemon::TailscaleEndpointStatus {
                endpoint_tag: "entry".into(),
                backend_state: "Running".into(),
                user_groups: vec![daemon::TailscaleUserGroup {
                    peers: vec![
                        daemon::TailscalePeer {
                            stable_id: "workstation".into(),
                            host_name: "Workstation".into(),
                            ssh_host_keys: vec!["observed-host-key".into()],
                            os: "linux".into(),
                            sharee_node: true,
                            online: true,
                            ..Default::default()
                        },
                        daemon::TailscalePeer {
                            stable_id: "laptop".into(),
                            host_name: "Laptop".into(),
                            tailscale_i_ps: vec!["100.64.0.2".into()],
                            last_seen: 1_767_225_600,
                            exit_node_option: true,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let tags = BTreeMap::from([("entry".into(), "node".into())]);
        let statuses = decode_tailscale_status(&snapshot, &tags);
        let endpoint = tailscale(&statuses[0], "tailscale/node");
        let [workstation, laptop] = endpoint.peers.as_slice() else {
            panic!("expected both observed devices");
        };
        assert_eq!(workstation.id, "stable/workstation");
        assert_eq!(workstation.label, "Workstation");
        assert!(workstation.online);
        assert_eq!(workstation.address, None);
        assert_eq!(workstation.ssh_id, None);
        assert_eq!(workstation.details.os, "linux");
        assert_eq!(workstation.details.last_seen, None);
        assert!(workstation.details.shared_in);
        assert!(!laptop.online);
        assert_eq!(laptop.address, Some("100.64.0.2".parse().unwrap()));
        assert_eq!(laptop.details.last_seen, Some(1_767_225_600));
        assert_eq!(laptop.details.exit_node, Some(false));
    }

    #[test]
    fn local_taildrop_requires_current_file_sharing_and_the_exact_receiving_peer() {
        use super::super::LocalTailnetView;

        let reading = |sharing, online| {
            let snapshot = daemon::TailscaleStatusUpdate {
                endpoints: vec![daemon::TailscaleEndpointStatus {
                    endpoint_tag: "entry".into(),
                    backend_state: "Running".into(),
                    can_share_files: sharing,
                    user_groups: vec![daemon::TailscaleUserGroup {
                        peers: vec![daemon::TailscalePeer {
                            host_name: "Workstation".into(),
                            tailscale_i_ps: vec!["100.64.0.1".into()],
                            stable_id: "peer".into(),
                            can_receive_files: true,
                            online,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
            };
            let tags = BTreeMap::from([("entry".into(), "node".into())]);
            let status = decode_tailscale_status(&snapshot, &tags).pop().unwrap();
            tailscale(&status, "tailscale/node")
        };

        let mut local = reading(true, true);
        // The same frame from a remote server has no authority over the main window.
        assert!(!LocalTailnetView::Inbox.is_offered(&local));
        assert!(!LocalTailnetView::Send("peer").is_offered(&local));
        local.manage_local_tailscale = true;
        assert!(LocalTailnetView::Inbox.is_offered(&local));
        assert!(LocalTailnetView::Send("peer").is_offered(&local));
        assert!(!LocalTailnetView::Send("other").is_offered(&local));
        assert!(local.peers[0].ssh_id.is_none());

        let mut offline = reading(true, false);
        offline.manage_local_tailscale = true;
        assert!(LocalTailnetView::Inbox.is_offered(&offline));
        assert!(!LocalTailnetView::Send("peer").is_offered(&offline));

        let mut denied = reading(false, true);
        denied.manage_local_tailscale = true;
        assert!(!LocalTailnetView::Inbox.is_offered(&denied));
        assert!(!LocalTailnetView::Send("peer").is_offered(&denied));
    }

    #[test]
    fn only_the_selected_tailscale_endpoint_offers_the_authentication_url() {
        let mut snapshot = daemon::TailscaleStatusUpdate {
            endpoints: vec![daemon::TailscaleEndpointStatus {
                endpoint_tag: "entry".into(),
                backend_state: "NeedsLogin".into(),
                auth_url: "https://login.example.test/auth?id=fixture".into(),
                ..Default::default()
            }],
        };
        let tags = BTreeMap::from([("entry".into(), "node".into())]);
        let status = decode_tailscale_status(&snapshot, &tags).pop().unwrap();
        assert!(tailscale(&status, "tailscale/other")
            .endpoint_auth
            .is_none());
        let selected = tailscale(&status, "tailscale/node");
        assert!(matches!(
            selected.endpoint_auth,
            Some(super::super::remote::Challenge::Tailscale(url))
                if url.as_str() == "https://login.example.test/auth?id=fixture"
        ));
        assert!(selected
            .facts
            .iter()
            .all(|(_, value)| !value.contains("fixture")));

        snapshot.endpoints[0].auth_url = "file:///tmp/invalid".into();
        let status = decode_tailscale_status(&snapshot, &tags).pop().unwrap();
        assert!(tailscale(&status, "tailscale/node").endpoint_auth.is_none());
    }

    #[test]
    fn only_the_selected_openconnect_form_claims_the_current_authentication() {
        let mut status = OpenConnectStatusEvent {
            server_id: "node-id".into(),
            state: "auth-pending".into(),
            state_text: "Awaiting credentials".into(),
            auth_challenge: Some(OpenConnectAuthChallenge {
                id: "current-challenge".into(),
                banner: None,
                message: None,
                error: None,
                kind: "form".into(),
                fields: Vec::new(),
                browser: None,
            }),
            error: None,
            tunnel_info: None,
        };
        assert!(openconnect(&status, "", Some(17)).challenge.is_none());
        let form = openconnect(&status, "openconnect/node-id", Some(17))
            .challenge
            .unwrap();
        assert!(form.protocol == VpnProtocol::OpenConnect);
        assert_eq!(form.generation, 17);
        assert_eq!(form.server_id, "node-id");
        assert_eq!(form.challenge_id, "current-challenge");

        status.auth_challenge.as_mut().unwrap().kind = "browser".into();
        assert!(openconnect(&status, "openconnect/node-id", Some(17))
            .challenge
            .is_none());
    }

    #[test]
    fn remote_tailscale_actions_require_current_tag_and_peer_or_logout_state() {
        let mut endpoint = Endpoint::new("tailscale", "Tailscale", "same", "Running".into());
        endpoint.tag = "same".into();
        let change = RemoteTailAction::Exit {
            endpoint: "same".into(),
            stable_id: "exit".into(),
        };
        let clear = RemoteTailAction::Exit {
            endpoint: "same".into(),
            stable_id: "".into(),
        };
        let logout = RemoteTailAction::Logout {
            endpoint: "same".into(),
        };
        assert!(!change.is_offered(&endpoint));
        endpoint.remote_tailnet = Some(RemoteTailnet {
            exits: vec![("exit".into(), "Peer".into())],
            selected: None,
            can_logout: true,
        });
        assert!(change.is_offered(&endpoint));
        assert!(!clear.is_offered(&endpoint));
        assert!(logout.is_offered(&endpoint));

        let mut core = daemon::TailscaleEndpointStatus {
            endpoint_tag: "other".into(),
            backend_state: "NeedsLogin".into(),
            exit_node: Some(daemon::TailscalePeer {
                stable_id: "exit".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!change.confirmed(&core));
        assert!(!logout.confirmed(&core));
        core.endpoint_tag = "same".into();
        core.backend_state = "Running".into();
        assert!(change.confirmed(&core));
        assert!(!clear.confirmed(&core));
        assert!(!logout.confirmed(&core));
        core.exit_node = None;
        core.backend_state = "NeedsLogin".into();
        assert!(clear.confirmed(&core));
        assert!(logout.confirmed(&core));
    }

    #[test]
    fn openvpn_summary_and_address_details_come_from_the_same_observed_endpoint() {
        let status: OpenVpnStatusEvent = serde_json::from_value(serde_json::json!({
            "serverId": "Node A",
            "state": "connected",
            "stateText": "",
            "tunnelInfo": {
                "server": "vpn.example.test",
                "network": "udp",
                "ipv4": ["192.0.2.15"],
                "ipv6": [],
                "dns": ["192.0.2.53"],
                "mtu": 1420,
                "connectedSince": 0,
                "cipher": "reported-cipher"
            }
        }))
        .unwrap();
        let summary = openvpn(&status, "", Some(17));
        assert!(summary.facts.is_empty());
        assert_eq!(summary.state, "connected");
        let details = openvpn(&status, "openvpn/Node A", Some(17));
        assert!(details.facts.contains(&("ipv4", "192.0.2.15".into())));
        assert!(details.facts.contains(&("dns", "192.0.2.53".into())));
        assert!(!details.facts.iter().any(|(key, _)| *key == "ipv6"));
        assert!(details.challenge.is_none());
    }
}
