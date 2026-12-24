use std::pin::Pin;

use futures::{Stream, StreamExt};
use polaris_singbox_grpc::{daemon, tonic, Message, SingBoxApiClient};

use super::remote;

/// The two dashboard origins share controls and wire messages. Local native
/// calls keep their captured transport and can never be used as a fallback.
pub(super) enum Client {
    Local(SingBoxApiClient),
    Remote(remote::Client),
}

type Updates<T> = Pin<Box<dyn Stream<Item = Result<T, ()>> + Send>>;

pub(super) enum Groups {
    Local(tonic::Streaming<daemon::Groups>),
    Remote(remote::Stream<daemon::Groups>),
}

impl Groups {
    pub(super) async fn message(&mut self) -> Result<Option<daemon::Groups>, ()> {
        match self {
            Self::Local(stream) => stream.message().await.map_err(|_| ()),
            Self::Remote(stream) => stream.next().await.map_err(|_| ()),
        }
    }
}

impl Client {
    pub(super) async fn first_groups_snapshot(&self) -> Result<Vec<daemon::Group>, ()> {
        match self {
            Self::Local(client) => client.first_groups_snapshot().await.map_err(|_| ()),
            Self::Remote(client) => client
                .first::<daemon::Groups>("SubscribeGroups", daemon::Empty {})
                .await
                .map(|groups| groups.group)
                .map_err(|_| ()),
        }
    }

    pub(super) async fn open_groups(&self) -> Result<Groups, ()> {
        match self {
            Self::Local(client) => client
                .open_groups()
                .await
                .map(Groups::Local)
                .map_err(|_| ()),
            Self::Remote(client) => client
                .open("SubscribeGroups", daemon::Empty {})
                .await
                .map(Groups::Remote)
                .map_err(|_| ()),
        }
    }

    pub(super) async fn get_clash_mode_status(&self) -> Result<daemon::ClashModeStatus, ()> {
        match self {
            Self::Local(client) => client.get_clash_mode_status().await.map_err(|_| ()),
            Self::Remote(client) => client
                .unary("GetClashModeStatus", daemon::Empty {})
                .await
                .map_err(|_| ()),
        }
    }

    pub(super) async fn close_connection(&self, id: String) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.close_connection(id).await.map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge("CloseConnection", daemon::CloseConnectionRequest { id })
                    .await
            }
        }
    }

    pub(super) async fn close_all_connections(&self) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.close_all_connections().await.map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge("CloseAllConnections", daemon::Empty {})
                    .await
            }
        }
    }

    pub(super) async fn clear_logs(&self) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.clear_logs().await.map_err(|_| ()),
            Self::Remote(client) => client.acknowledge("ClearLogs", daemon::Empty {}).await,
        }
    }

    pub(super) async fn select_outbound(&self, group: String, tag: String) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.select_outbound(group, tag).await.map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge(
                        "SelectOutbound",
                        daemon::SelectOutboundRequest {
                            group_tag: group,
                            outbound_tag: tag,
                        },
                    )
                    .await
            }
        }
    }

    pub(super) async fn set_clash_mode(&self, mode: String) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.set_clash_mode(mode).await.map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge("SetClashMode", daemon::ClashMode { mode })
                    .await
            }
        }
    }

    pub(super) async fn set_group_expanded(&self, tag: String, expanded: bool) -> Result<(), ()> {
        match self {
            Self::Local(client) => client
                .set_group_expanded(tag, expanded)
                .await
                .map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge(
                        "SetGroupExpand",
                        daemon::SetGroupExpandRequest {
                            group_tag: tag,
                            is_expand: expanded,
                        },
                    )
                    .await
            }
        }
    }

    pub(super) async fn url_test(&self, tag: &str) -> Result<(), ()> {
        match self {
            Self::Local(client) => client.url_test(tag).await.map_err(|_| ()),
            Self::Remote(client) => {
                client
                    .acknowledge(
                        "URLTest",
                        daemon::UrlTestRequest {
                            outbound_tag: tag.into(),
                        },
                    )
                    .await
            }
        }
    }

    pub(super) async fn start_tailscale_ping(
        &self,
        request: daemon::TailscalePingRequest,
    ) -> Result<Updates<daemon::TailscalePingResponse>, ()> {
        match self {
            Self::Local(client) => client
                .start_tailscale_ping(request)
                .await
                .map(|stream| Box::pin(stream.map(|frame| frame.map_err(|_| ()))) as Updates<_>)
                .map_err(|_| ()),
            Self::Remote(client) => remote_updates(client, "StartTailscalePing", request).await,
        }
    }

    pub(super) async fn start_network_quality_test(
        &self,
        request: daemon::NetworkQualityTestRequest,
    ) -> Result<Updates<daemon::NetworkQualityTestProgress>, ()> {
        match self {
            Self::Local(client) => client
                .start_network_quality_test(request)
                .await
                .map(|stream| Box::pin(stream.map(|frame| frame.map_err(|_| ()))) as Updates<_>)
                .map_err(|_| ()),
            Self::Remote(client) => {
                remote_updates(client, "StartNetworkQualityTest", request).await
            }
        }
    }

    pub(super) async fn start_stun_test(
        &self,
        request: daemon::StunTestRequest,
    ) -> Result<Updates<daemon::StunTestProgress>, ()> {
        match self {
            Self::Local(client) => client
                .start_stun_test(request)
                .await
                .map(|stream| Box::pin(stream.map(|frame| frame.map_err(|_| ()))) as Updates<_>)
                .map_err(|_| ()),
            Self::Remote(client) => remote_updates(client, "StartSTUNTest", request).await,
        }
    }
}

async fn remote_updates<T: Message + Default + Send + 'static>(
    client: &remote::Client,
    method: &'static str,
    request: impl Message,
) -> Result<Updates<T>, ()> {
    let stream = client.open(method, request).await.map_err(|_| ())?;
    Ok(Box::pin(futures::stream::unfold(
        Some(stream),
        |stream| async {
            let mut stream = stream?;
            match stream.next().await {
                Ok(Some(frame)) => Some((Ok(frame), Some(stream))),
                Ok(None) => None,
                Err(_) => Some((Err(()), None)),
            }
        },
    )))
}
