//! OpenConnect / OpenVPN 原生状态 relay（第三方 VPN 协议 STATUS 帧接线）。

use std::collections::BTreeMap;
use std::sync::Arc;

use polaris_singbox_grpc::ReconnectConfig;

use crate::runtime::vpn_status::{decode_openconnect_status, decode_openvpn_status};

use super::ProxyRuntime;

impl ProxyRuntime {
    /// Cache the latest OpenConnect frame for the native status and challenge views.
    pub(super) fn apply_openconnect_status_frame(
        &self,
        update: &polaris_singbox_grpc::daemon::OpenConnectStatusUpdate,
        tag_to_id: &BTreeMap<String, String>,
        generation: u64,
    ) {
        let events = decode_openconnect_status(update, tag_to_id);
        let _ = self.gate.with_current_generation(generation, |_| {
            self.mesh.update_openconnect_status(events);
        });
    }

    pub(super) fn apply_openvpn_status_frame(
        &self,
        update: &polaris_singbox_grpc::daemon::OpenVpnStatusUpdate,
        tag_to_id: &BTreeMap<String, String>,
        generation: u64,
    ) {
        let events = decode_openvpn_status(update, tag_to_id);
        let _ = self.gate.with_current_generation(generation, |_| {
            self.mesh.update_openvpn_status(events);
        });
    }

    /// OpenConnect rc.2 原生状态 relay。日志只记录 endpoint/state/challengeID，绝不展开浏览器 URL、
    /// cookie/header 名值或表单初值；具体认证材料只进入供原生认证读取的内存快照。
    pub(super) fn spawn_openconnect_status_relay(
        self: &Arc<Self>,
        my_gen: u64,
        api_port: u16,
        tag_to_id: Arc<BTreeMap<String, String>>,
    ) {
        let me = Arc::clone(self);
        self.spawn_runtime_api_relay(async move {
            let client = match me.current_management_client(api_port).await {
                Ok(client) => client,
                Err(error) => {
                    log::warn!(
                        "OpenConnect STATUS relay 连接管理 API 失败（apiPort={api_port}）: {error}"
                    );
                    return;
                }
            };
            let mut stream = client.subscribe_openconnect_status(ReconnectConfig::default());
            let mut last: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
            log::info!("OpenConnect STATUS relay 起（世代 {my_gen}，apiPort={api_port}）");
            loop {
                if me.gate.generation() != my_gen {
                    return;
                }
                let Some(Some(update)) = me.receive_current_api_frame(my_gen, stream.recv()).await
                else {
                    return;
                };
                if me.gate.generation() != my_gen {
                    return;
                }
                for endpoint in &update.endpoints {
                    let challenge_id = endpoint
                        .auth_challenge
                        .as_ref()
                        .map(|challenge| challenge.id.clone());
                    let current = (endpoint.state.clone(), challenge_id);
                    if last.get(&endpoint.endpoint_tag) != Some(&current) {
                        log::info!(
                            "OpenConnect 端点状态：tag={} state={} challengeID={}",
                            endpoint.endpoint_tag,
                            endpoint.state,
                            current.1.as_deref().unwrap_or("-")
                        );
                        last.insert(endpoint.endpoint_tag.clone(), current);
                    }
                }
                me.apply_openconnect_status_frame(&update, &tag_to_id, my_gen);
            }
        });
    }

    /// OpenVPN rc.2 原生状态 relay。与 OpenConnect 同样只记状态与 challengeID，challenge URL/消息
    /// 不进入日志；WireGuard 没有等价结构化 RPC，继续由统一核日志 relay 覆盖。
    pub(super) fn spawn_openvpn_status_relay(
        self: &Arc<Self>,
        my_gen: u64,
        api_port: u16,
        tag_to_id: Arc<BTreeMap<String, String>>,
    ) {
        let me = Arc::clone(self);
        self.spawn_runtime_api_relay(async move {
            let client = match me.current_management_client(api_port).await {
                Ok(client) => client,
                Err(error) => {
                    log::warn!(
                        "OpenVPN STATUS relay 连接管理 API 失败（apiPort={api_port}）: {error}"
                    );
                    return;
                }
            };
            let mut stream = client.subscribe_openvpn_status(ReconnectConfig::default());
            let mut last: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
            log::info!("OpenVPN STATUS relay 起（世代 {my_gen}，apiPort={api_port}）");
            loop {
                if me.gate.generation() != my_gen {
                    return;
                }
                let Some(Some(update)) = me.receive_current_api_frame(my_gen, stream.recv()).await
                else {
                    return;
                };
                if me.gate.generation() != my_gen {
                    return;
                }
                for endpoint in &update.endpoints {
                    let challenge_id = endpoint
                        .challenge
                        .as_ref()
                        .map(|challenge| challenge.id.clone());
                    let current = (endpoint.state.clone(), challenge_id);
                    if last.get(&endpoint.endpoint_tag) != Some(&current) {
                        log::info!(
                            "OpenVPN 端点状态：tag={} state={} challengeID={}",
                            endpoint.endpoint_tag,
                            endpoint.state,
                            current.1.as_deref().unwrap_or("-")
                        );
                        last.insert(endpoint.endpoint_tag.clone(), current);
                    }
                }
                me.apply_openvpn_status_frame(&update, &tag_to_id, my_gen);
            }
        });
    }
}
