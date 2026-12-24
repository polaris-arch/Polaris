use std::sync::atomic::Ordering;

use polaris_config_engine::{
    builder::endpoint_routes::mesh_allows_internet,
    user_config::server_config::{Protocol, ServerConfig},
};
use serde::Deserialize;
use serde_json::Value;

use super::ProxyRuntime;
use crate::runtime::{tailscale_status::TailscaleStatusEvent, vpn_status::OpenVpnStatusEvent};

impl ProxyRuntime {
    pub(crate) fn home_mesh_tunnel_health(&self, generation: u64) -> Option<&'static str> {
        self.with_idle_core_generation(generation, || {
            let ready = self.status.read().ok()?;
            if !ready.running
                || ready.main_generation != generation
                || self.start_inflight.load(Ordering::SeqCst) != 0
            {
                return None;
            }
            let running = self.current_config.read().ok()?;
            // A local-only selection uses Direct for internet traffic. Read the
            // applied selection for the tunnel, independent of the TCP leaf.
            let server = selected_local_tunnel(running.as_ref()?)?;
            self.mesh
                .project_dashboard_endpoints(|tailscale, _, openvpn| match server.protocol {
                    Protocol::Tailscale => tailscale
                        .iter()
                        .find(|state| state.server_id == server.id)
                        .and_then(tailscale_health),
                    Protocol::OpenvpnClient => openvpn
                        .iter()
                        .find(|state| state.server_id == server.id)
                        .and_then(openvpn_health),
                    _ => None,
                })
        })
        .flatten()
    }
}

fn selected_local_tunnel(config: &Value) -> Option<ServerConfig> {
    if config["selectionIntent"]["mode"].as_str() == Some("auto") {
        return None;
    }
    let selected = config["selectedServerId"]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let row = config["servers"].as_array()?.iter().find(|row| {
        row["id"].as_str() == Some(selected)
            && matches!(
                row["protocol"].as_str(),
                Some("tailscale" | "openvpn-client")
            )
    })?;
    let server = ServerConfig::deserialize(row).ok()?;
    (!mesh_allows_internet(&server)).then_some(server)
}

fn tailscale_health(state: &TailscaleStatusEvent) -> Option<&'static str> {
    if state.expired {
        Some("meshTunnelTsExpired")
    } else if !state.exit_ready() {
        Some("meshTunnelTsNotReady")
    } else if !state.peers.is_empty() && state.peers.iter().all(|peer| !peer.online) {
        Some("meshTunnelTsPeersOffline")
    } else {
        None
    }
}

fn openvpn_health(state: &OpenVpnStatusEvent) -> Option<&'static str> {
    if state
        .error
        .as_ref()
        .is_some_and(|error| !error.trim().is_empty())
    {
        Some("meshTunnelVpnError")
    } else if state.tunnel_info.is_none() {
        Some("meshTunnelVpnDisconnected")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::proxy::tests::test_runtime_recording;
    use crate::runtime::tailscale_status::TailscaleStatusPeer;
    use serde_json::json;

    #[test]
    fn home_mesh_health_uses_applied_local_tunnel_and_drops_stale_or_empty_frames() {
        let (runtime, _dir, _) = test_runtime_recording();
        let generation = runtime.core_generation();
        {
            let mut status = runtime.status.write().unwrap();
            status.running = true;
            status.main_generation = generation;
        }
        let config = json!({
            "selectedServerId": "vpn",
            "servers": [{
                "id": "vpn", "name": "Office", "protocol": "openvpn-client",
                "openvpnClientSettings": {"redirect_gateway": false}
            }]
        });
        *runtime.current_config.write().unwrap() = Some(config.clone());
        assert_eq!(runtime.home_mesh_tunnel_health(generation), None);

        runtime.mesh.update_openvpn_status(vec![OpenVpnStatusEvent {
            server_id: "vpn".into(),
            state: "ignored".into(),
            state_text: String::new(),
            challenge: None,
            error: None,
            tunnel_info: None,
        }]);
        assert_eq!(
            runtime.home_mesh_tunnel_health(generation),
            Some("meshTunnelVpnDisconnected")
        );
        *runtime.current_config.write().unwrap() = Some(json!({
            "selectedServerId": "another", "servers": config["servers"],
        }));
        assert_eq!(runtime.home_mesh_tunnel_health(generation), None);
        *runtime.current_config.write().unwrap() = Some(config);
        runtime.mesh.update_openvpn_status(Vec::new());
        assert_eq!(runtime.home_mesh_tunnel_health(generation), None);
        let next = runtime.gate.bump_generation();
        assert_eq!(runtime.home_mesh_tunnel_health(next), None);
    }

    #[test]
    fn home_mesh_health_distinguishes_tailscale_status_from_missing_peers() {
        let mut state = TailscaleStatusEvent {
            server_id: "tailnet".into(),
            backend_state: "Running".into(),
            logged_in: true,
            auth_url: None,
            tailscale_ips: Vec::new(),
            expired: false,
            peers: Vec::new(),
            details: Default::default(),
            can_share_files: false,
            waiting_file_count: 0,
            receiving_file_count: 0,
            unread_file_count: 0,
        };
        assert_eq!(tailscale_health(&state), None);
        state.peers.push(TailscaleStatusPeer {
            host_name: "sample".into(),
            ip: String::new(),
            online: false,
            exit_node: false,
            exit_node_option: false,
            active: false,
            stable_id: None,
            details: Default::default(),
        });
        assert_eq!(tailscale_health(&state), Some("meshTunnelTsPeersOffline"));
        state.peers[0].online = true;
        assert_eq!(tailscale_health(&state), None);
        state.backend_state = "Starting".into();
        assert_eq!(tailscale_health(&state), Some("meshTunnelTsNotReady"));
        state.expired = true;
        assert_eq!(tailscale_health(&state), Some("meshTunnelTsExpired"));
    }
}
