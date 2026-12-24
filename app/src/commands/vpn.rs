//! Replies to interactive OpenConnect and OpenVPN challenges from the active Core.
use std::collections::HashMap;

use polaris_singbox_grpc::daemon::{self, open_connect_auth_response_submission::Response};

use crate::runtime::AppRuntime;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum VpnProtocol {
    OpenConnect,
    OpenVpn,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct VpnChallengeKey {
    pub protocol: VpnProtocol,
    pub generation: u64,
    pub server_id: String,
    pub challenge_id: String,
}

impl VpnChallengeKey {
    pub(crate) fn is_current(&self, runtime: &AppRuntime) -> bool {
        if runtime.proxy().core_generation() != self.generation {
            return false;
        }
        match self.protocol {
            VpnProtocol::OpenConnect => runtime
                .mesh()
                .has_openconnect_challenge(&self.server_id, &self.challenge_id),
            VpnProtocol::OpenVpn => runtime
                .mesh()
                .has_openvpn_challenge(&self.server_id, &self.challenge_id),
        }
    }
}

pub(crate) enum VpnAuthReply {
    Cancel,
    OpenConnectForm(HashMap<String, String>),
    OpenConnectBrowser(daemon::OpenConnectBrowserResult),
    OpenVpn {
        username: String,
        password: String,
        secret: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VpnAuthFailure {
    Stale,
    EndpointUnavailable,
    ManagementApi,
}

// The endpoint tag belongs to the running snapshot, never to the UI or saved
// configuration. Errors may contain credentials and must stay out of logs/UI.
pub(crate) async fn reply(
    runtime: &AppRuntime,
    key: &VpnChallengeKey,
    reply: VpnAuthReply,
) -> Result<(), VpnAuthFailure> {
    let proxy = runtime.proxy();
    if !key.is_current(runtime) {
        return Err(VpnAuthFailure::Stale);
    }
    let (port, _, endpoint_tag) = proxy
        .management_target_for(&key.server_id)
        .ok_or(VpnAuthFailure::EndpointUnavailable)?;
    let client = proxy
        .current_management_client(port)
        .await
        .map_err(|_| VpnAuthFailure::ManagementApi)?;
    if !key.is_current(runtime)
        || !proxy
            .management_target_for(&key.server_id)
            .is_some_and(|(current_port, _, tag)| current_port == port && tag == endpoint_tag)
    {
        return Err(VpnAuthFailure::Stale);
    }

    let challenge_id = key.challenge_id.clone();
    match (key.protocol, reply) {
        (VpnProtocol::OpenConnect, VpnAuthReply::Cancel) => {
            client
                .cancel_openconnect_auth_challenge(daemon::OpenConnectAuthChallengeCancel {
                    endpoint_tag,
                    challenge_id,
                })
                .await
        }
        (VpnProtocol::OpenVpn, VpnAuthReply::Cancel) => {
            client
                .cancel_openvpn_challenge(daemon::OpenVpnChallengeCancel {
                    endpoint_tag,
                    challenge_id,
                })
                .await
        }
        (VpnProtocol::OpenConnect, VpnAuthReply::OpenConnectForm(values)) => {
            submit_openconnect(
                client,
                endpoint_tag,
                challenge_id,
                Response::Form(daemon::OpenConnectAuthFormResponse { values }),
            )
            .await
        }
        (VpnProtocol::OpenConnect, VpnAuthReply::OpenConnectBrowser(result)) => {
            submit_openconnect(
                client,
                endpoint_tag,
                challenge_id,
                Response::Browser(result),
            )
            .await
        }
        (
            VpnProtocol::OpenVpn,
            VpnAuthReply::OpenVpn {
                username,
                password,
                secret,
            },
        ) => {
            client
                .submit_openvpn_challenge_response(daemon::OpenVpnChallengeSubmission {
                    endpoint_tag,
                    challenge_id,
                    username,
                    password,
                    secret,
                })
                .await
        }
        _ => return Err(VpnAuthFailure::Stale),
    }
    .map(|_| ())
    .map_err(|_| VpnAuthFailure::ManagementApi)
}

async fn submit_openconnect(
    client: polaris_singbox_grpc::SingBoxApiClient,
    endpoint_tag: String,
    challenge_id: String,
    response: Response,
) -> Result<(), polaris_singbox_grpc::ClientError> {
    client
        .submit_openconnect_auth_response(daemon::OpenConnectAuthResponseSubmission {
            endpoint_tag,
            challenge_id,
            response: Some(response),
        })
        .await
        .map(|_| ())
}
