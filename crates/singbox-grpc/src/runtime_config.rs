//! Optional additive API: RPC support is not evidence of full-schema hot support.
//! Callers must inspect capabilities, plan errors and returned operation state.
use crate::{daemon, ClientError, SingBoxApiClient, UNARY_DEADLINE};
use daemon::runtime_config_service_client::RuntimeConfigServiceClient;
use std::time::Duration;
use tonic::{transport::Channel, Request};

/// Bounded request and response envelopes, including effective configuration text.
pub const RUNTIME_CONFIG_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
// Core v1 bounds trace_body at 8 KiB and the identity/tag at 2 KiB combined.
const EXIT_IP_PROBE_MAX_RESPONSE_BYTES: usize = 12 * 1024;
const PUBLIC_DNS_MAX_RESPONSE_BYTES: usize = 8 * 1024;

// Plan validates the full candidate and may fetch remote rule sources, even
// for a small edit. This budget applies only to preparation.
const RUNTIME_CONFIG_PLAN_DEADLINE: Duration = Duration::from_secs(12);
// Apply prepares the candidate graph before publication. Even a log-only
// change with a large live ruleset can take longer than Plan.
const RUNTIME_CONFIG_APPLY_DEADLINE: Duration = Duration::from_secs(20);

#[derive(Debug, thiserror::Error)]
pub enum RuntimeConfigError {
    /// An older kernel or missing method explicitly returned Unimplemented.
    #[error("runtime configuration RPC is unsupported: {0}")]
    Unsupported(tonic::Status),
    /// Authentication, transport, timeout and other RPC errors remain distinguishable.
    #[error(transparent)]
    Call(#[from] ClientError),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExitIpProbeError {
    /// The caller stopped before invoking Core.
    NotAttempted,
    /// Core rejected dispatch. This does not establish ordinary route readiness.
    RejectedBeforeDial(tonic::Code),
    CompletedFailure,
    Unknown,
}

fn classify(error: ClientError) -> RuntimeConfigError {
    match error {
        ClientError::Status(status) if status.code() == tonic::Code::Unimplemented => {
            RuntimeConfigError::Unsupported(status)
        }
        other => RuntimeConfigError::Call(other),
    }
}

impl SingBoxApiClient {
    fn runtime_config_client(&self) -> RuntimeConfigServiceClient<Channel> {
        RuntimeConfigServiceClient::new(self.channel.clone())
            .max_encoding_message_size(RUNTIME_CONFIG_MAX_MESSAGE_BYTES)
            .max_decoding_message_size(RUNTIME_CONFIG_MAX_MESSAGE_BYTES)
    }

    fn runtime_config_request<T>(&self, value: T, deadline: Duration) -> Request<T> {
        let mut request = self.with_auth(Request::new(value));
        request.set_timeout(deadline);
        request
    }

    /// Reconcile the scoped default on the authenticated desktop Core.
    pub async fn set_tailscale_scoped_exit(
        &self,
        endpoint_tag: String,
        ipv6: bool,
    ) -> Result<(), RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        self.unary(
            client.set_tailscale_scoped_exit(self.runtime_config_request(
                daemon::SetTailscaleScopedExitRequest { endpoint_tag, ipv6 },
                UNARY_DEADLINE,
            )),
        )
        .await
        .map_err(classify)?;
        Ok(())
    }

    /// Query this runtime; an absent additive service is unsupported, never success.
    pub async fn get_runtime_capabilities(
        &self,
    ) -> Result<daemon::RuntimeCapabilities, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        Ok(self
            .unary(client.get_runtime_capabilities(self.runtime_config_request((), UNARY_DEADLINE)))
            .await
            .map_err(classify)?
            .into_inner())
    }

    /// None is the authenticated server's explicit permission to use graph-bound legacy selection.
    pub async fn authorize_pool_probe(
        &self,
        request: daemon::AuthorizePoolProbeRequest,
    ) -> Result<Option<String>, RuntimeConfigError> {
        if self.authorization.is_none() || !self.captured_transport_live() {
            return Err(ClientError::Status(tonic::Status::failed_precondition(
                "pool ticket requires an authenticated captured management channel",
            ))
            .into());
        }
        let mut client = self.runtime_config_client();
        match self
            .unary(
                client.authorize_pool_probe(self.runtime_config_request(request, UNARY_DEADLINE)),
            )
            .await
        {
            Ok(response) => Ok(Some(response.into_inner().ticket)),
            Err(ClientError::Status(status)) if status.code() == tonic::Code::Unimplemented => {
                let markers = status.metadata().get_all("x-polaris-pool-probe");
                let mut markers = markers.iter();
                if markers
                    .next()
                    .is_some_and(|marker| marker == "legacy-member")
                    && markers.next().is_none()
                {
                    Ok(None)
                } else {
                    Err(RuntimeConfigError::Unsupported(status))
                }
            }
            Err(error) => Err(classify(error)),
        }
    }

    /// Resolve real addresses using the active Core's DNS rules.
    pub async fn lookup_public_dns(
        &self,
        domain: &str,
        budget: Duration,
    ) -> Result<daemon::LookupPublicDnsResponse, RuntimeConfigError> {
        let mut client = self
            .runtime_config_client()
            .max_decoding_message_size(PUBLIC_DNS_MAX_RESPONSE_BYTES);
        let request = self.runtime_config_request(
            daemon::LookupPublicDnsRequest {
                domain: domain.to_owned(),
            },
            budget,
        );
        Ok(self
            .unary_with_deadline(budget, client.lookup_public_dns(request))
            .await
            .map_err(classify)?
            .into_inner())
    }

    pub async fn probe_exit_ip(
        &self,
        request: daemon::ProbeExitIpRequest,
        budget: Duration,
    ) -> Result<daemon::ProbeExitIpResponse, ExitIpProbeError> {
        let mut client = self
            .runtime_config_client()
            .max_decoding_message_size(EXIT_IP_PROBE_MAX_RESPONSE_BYTES);
        let request = self.runtime_config_request(request, budget);
        match self
            .unary_with_deadline(budget, client.probe_exit_ip(request))
            .await
        {
            Ok(value) => Ok(value.into_inner()),
            Err(ClientError::Status(status)) => match status.code() {
                tonic::Code::Unimplemented | tonic::Code::FailedPrecondition => {
                    Err(ExitIpProbeError::RejectedBeforeDial(status.code()))
                }
                tonic::Code::Unavailable | tonic::Code::Aborted
                    if status
                        .metadata()
                        .get("polaris-exit-ip-result")
                        .is_some_and(|v| v == "drained") =>
                {
                    Err(ExitIpProbeError::CompletedFailure)
                }
                _ => Err(ExitIpProbeError::Unknown),
            },
            Err(_) => Err(ExitIpProbeError::Unknown),
        }
    }

    /// Forward the exact effective configuration, overrides and optimistic identity.
    pub async fn plan_runtime_config(
        &self,
        request: daemon::PlanRuntimeConfigRequest,
    ) -> Result<daemon::RuntimeConfigPlan, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        let request = self.runtime_config_request(request, RUNTIME_CONFIG_PLAN_DEADLINE);
        Ok(self
            .unary_with_deadline(
                RUNTIME_CONFIG_PLAN_DEADLINE,
                client.plan_runtime_config(request),
            )
            .await
            .map_err(classify)?
            .into_inner())
    }

    /// Submit once. A timeout/transport failure is an unknown outcome, not proof of
    /// rollback. Reconcile using the same transaction ID via status; never auto-retry.
    pub async fn apply_runtime_config(
        &self,
        request: daemon::ApplyRuntimeConfigRequest,
    ) -> Result<daemon::RuntimeConfigOperation, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        let request = self.runtime_config_request(request, RUNTIME_CONFIG_APPLY_DEADLINE);
        Ok(self
            .unary_with_deadline(
                RUNTIME_CONFIG_APPLY_DEADLINE,
                client.apply_runtime_config(request),
            )
            .await
            .map_err(classify)?
            .into_inner())
    }

    /// Retry only the original transaction's persistence tail once. Never resend
    /// graph Apply or replace its identity after an ambiguous response.
    pub async fn retry_runtime_persistence(
        &self,
        request: daemon::RuntimePersistenceRetryRequest,
    ) -> Result<daemon::RuntimeConfigOperation, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        Ok(self
            .unary(
                client.retry_runtime_persistence(
                    self.runtime_config_request(request, UNARY_DEADLINE),
                ),
            )
            .await
            .map_err(classify)?
            .into_inner())
    }

    /// Forward the original owner's durable desired-state acknowledgement once.
    /// A missing method remains unsupported; errors never imply durable completion.
    pub async fn acknowledge_runtime_persistence(
        &self,
        request: daemon::RuntimePersistenceAcknowledgementRequest,
    ) -> Result<daemon::RuntimeConfigOperation, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        Ok(self
            .unary(client.acknowledge_runtime_persistence(
                self.runtime_config_request(request, UNARY_DEADLINE),
            ))
            .await
            .map_err(classify)?
            .into_inner())
    }

    /// Preserve lookup state, incarnation, operation and durability evidence verbatim.
    pub async fn get_runtime_config_status(
        &self,
        request: daemon::RuntimeConfigStatusRequest,
    ) -> Result<daemon::RuntimeConfigStatus, RuntimeConfigError> {
        Ok(self
            .runtime_config_status_response(request)
            .await?
            .into_inner())
    }

    /// Read the graph-selection capability on the same channel and status response
    /// as the active graph identity.
    pub async fn get_runtime_config_status_with_probe_selection(
        &self,
        request: daemon::RuntimeConfigStatusRequest,
    ) -> Result<(daemon::RuntimeConfigStatus, bool), RuntimeConfigError> {
        let response = self.runtime_config_status_response(request).await?;
        let values = response
            .metadata()
            .get_all("x-polaris-probe-select-condition");
        let mut values = values.iter();
        let can_select =
            values.next().is_some_and(|value| value.as_bytes() == b"1") && values.next().is_none();
        Ok((response.into_inner(), can_select))
    }

    async fn runtime_config_status_response(
        &self,
        request: daemon::RuntimeConfigStatusRequest,
    ) -> Result<tonic::Response<daemon::RuntimeConfigStatus>, RuntimeConfigError> {
        let mut client = self.runtime_config_client();
        self.unary(
            client.get_runtime_config_status(self.runtime_config_request(request, UNARY_DEADLINE)),
        )
        .await
        .map_err(classify)
    }
}

/// API-only listener handoff observation. The key is sensitive and is only
/// meaningful when received through the caller's already trusted old channel.
/// This type deliberately has no Debug/Serialize implementation.
pub struct ApiHandoffMetadata {
    pub protocol: String,
    pub generation: String,
    pub endpoint: String,
    pub key: Option<String>,
    pub proof: Option<String>,
    pub acknowledged: bool,
}

pub struct RuntimeStatusEnvelope {
    pub status: daemon::RuntimeConfigStatus,
    pub status_wire: Vec<u8>,
    pub handoff: Option<ApiHandoffMetadata>,
}

impl SingBoxApiClient {
    /// Use the existing Status RPC; never resend Apply. Challenge and ack are
    /// bounded API-handoff metadata, not actor declarations or credentials.
    pub async fn get_runtime_config_status_handoff(
        &self,
        status: daemon::RuntimeConfigStatusRequest,
        challenge: Option<&str>,
        ack: Option<&str>,
    ) -> Result<RuntimeStatusEnvelope, RuntimeConfigError> {
        let invalid = || {
            classify(ClientError::Status(tonic::Status::data_loss(
                "invalid API handoff metadata",
            )))
        };
        let mut request = self.runtime_config_request(status, UNARY_DEADLINE);
        for (name, value) in [
            ("x-polaris-api-challenge", challenge),
            ("x-polaris-api-ack", ack),
        ] {
            if let Some(value) = value {
                if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid());
                }
                request
                    .metadata_mut()
                    .insert(name, value.parse().map_err(|_| invalid())?);
            }
        }
        let mut client = tonic::client::Grpc::new(self.channel.clone())
            .max_encoding_message_size(RUNTIME_CONFIG_MAX_MESSAGE_BYTES)
            .max_decoding_message_size(RUNTIME_CONFIG_MAX_MESSAGE_BYTES);
        client.ready().await.map_err(|_| {
            classify(ClientError::Status(tonic::Status::unavailable(
                "API transport unavailable",
            )))
        })?;
        let response = self
            .unary(client.unary(
                request,
                http::uri::PathAndQuery::from_static(
                    "/daemon.RuntimeConfigService/GetRuntimeConfigStatus",
                ),
                RawStatusCodec,
            ))
            .await
            .map_err(classify)?;
        let metadata = response.metadata();
        let field = |name: &str, max: usize| -> Result<Option<String>, RuntimeConfigError> {
            let mut values = metadata.get_all(name).iter();
            let value = values.next();
            if values.next().is_some() {
                return Err(invalid());
            }
            match value {
                None => Ok(None),
                Some(v) => {
                    let v = v.to_str().map_err(|_| invalid())?;
                    if v.is_empty() || v.len() > max {
                        return Err(invalid());
                    }
                    Ok(Some(v.to_owned()))
                }
            }
        };
        let handoff = match field("x-polaris-api-protocol", 40)? {
            None => None,
            Some(protocol) => Some(ApiHandoffMetadata {
                protocol,
                generation: field("x-polaris-api-generation", 32)?.ok_or_else(invalid)?,
                endpoint: field("x-polaris-api-endpoint", 64)?.ok_or_else(invalid)?,
                key: field("x-polaris-api-key", 64)?,
                proof: field("x-polaris-api-proof", 64)?,
                acknowledged: field("x-polaris-api-acknowledged", 5)?.as_deref() == Some("true"),
            }),
        };
        let raw = response.into_inner();
        Ok(RuntimeStatusEnvelope {
            status: raw.status,
            status_wire: raw.wire,
            handoff,
        })
    }
}

// Decode only this Status response with exact-wire retention. Unknown fields,
// legal field ordering and explicit defaults must not disappear before MAC
// verification. Tonic applies the same 4MiB receive bound before this decoder.
struct RawRuntimeStatus {
    status: daemon::RuntimeConfigStatus,
    wire: Vec<u8>,
}
struct RawStatusCodec;
struct RawStatusDecoder;
impl tonic::codec::Codec for RawStatusCodec {
    type Encode = daemon::RuntimeConfigStatusRequest;
    type Decode = RawRuntimeStatus;
    type Encoder=<tonic_prost::ProstCodec<Self::Encode,daemon::RuntimeConfigStatus> as tonic::codec::Codec>::Encoder;
    type Decoder = RawStatusDecoder;
    fn encoder(&mut self) -> Self::Encoder {
        tonic::codec::Codec::encoder(&mut tonic_prost::ProstCodec::<
            Self::Encode,
            daemon::RuntimeConfigStatus,
        >::default())
    }
    fn decoder(&mut self) -> Self::Decoder {
        RawStatusDecoder
    }
}
fn decode_raw_status(wire: Vec<u8>) -> Result<RawRuntimeStatus, tonic::Status> {
    let status = <daemon::RuntimeConfigStatus as prost::Message>::decode(wire.as_slice())
        .map_err(|_| tonic::Status::data_loss("invalid API status protobuf"))?;
    Ok(RawRuntimeStatus { status, wire })
}
impl tonic::codec::Decoder for RawStatusDecoder {
    type Item = RawRuntimeStatus;
    type Error = tonic::Status;
    fn decode(
        &mut self,
        buf: &mut tonic::codec::DecodeBuf<'_>,
    ) -> Result<Option<Self::Item>, Self::Error> {
        use prost::bytes::Buf;
        let wire = buf.copy_to_bytes(buf.remaining()).to_vec();
        decode_raw_status(wire).map(Some)
    }
}

#[cfg(test)]
mod tests;
