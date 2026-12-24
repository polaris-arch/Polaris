//! User-requested measurements on the dashboard's admitted Core listener.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use futures::{Stream, StreamExt};

use polaris_singbox_grpc::daemon::{
    GroupItem, NetworkQualityTestProgress, NetworkQualityTestRequest, StunTestProgress,
    StunTestRequest, TailscalePingRequest, TailscalePingResponse,
};
use polaris_slint_desktop_update_window::{
    DashboardDetail, DashboardToolOutbound, DashboardToolResult, SingBoxDashboard,
};
use polaris_stats_engine::log_presentation::{project_masked_log_text, LogMaskPolicy};
use slint::{ModelRc, VecModel};

use crate::i18n::Lang;
use crate::slint_host::words;

pub(super) const PAGE: i32 = 6;

#[derive(PartialEq, Eq)]
pub(super) struct Outbound {
    pub(super) tag: String,
    kind: String,
    delay: i32,
}

impl Outbound {
    pub(super) fn from_core(items: Vec<GroupItem>) -> Arc<[Self]> {
        items
            .into_iter()
            .filter(|item| !item.tag.is_empty())
            .map(|item| Self {
                tag: item.tag,
                kind: item.r#type,
                delay: item.url_test_delay,
            })
            .collect()
    }

    pub(super) fn choices(items: &[Self], lang: Lang) -> ModelRc<DashboardToolOutbound> {
        let default = DashboardToolOutbound {
            label: words(lang, "common", "default").into(),
            ..DashboardToolOutbound::default()
        };
        ModelRc::new(VecModel::from(
            std::iter::once(default)
                .chain(items.iter().map(|outbound| DashboardToolOutbound {
                    label: outbound.tag.as_str().into(),
                    protocol: outbound.kind.as_str().into(),
                    delay: if outbound.delay > 0 {
                        format!("{} ms", outbound.delay).into()
                    } else {
                        "".into()
                    },
                    tag: outbound.tag.as_str().into(),
                }))
                .collect::<Vec<_>>(),
        ))
    }

    fn selected_tag(items: &[Self], selected: &str) -> Result<String, Failure> {
        if selected.is_empty() || items.iter().any(|item| item.tag == selected) {
            return Ok(selected.to_owned());
        }
        Err(Failure::InvalidInput)
    }
}

pub(super) fn filter_outbounds(
    options: ModelRc<DashboardToolOutbound>,
    query: slint::SharedString,
) -> ModelRc<DashboardToolOutbound> {
    use slint::Model;
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return options;
    }
    ModelRc::new(VecModel::from(
        options
            .iter()
            .filter(|row| {
                row.tag.is_empty()
                    || row.label.to_lowercase().contains(&query)
                    || row.protocol.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>(),
    ))
}

pub(super) enum Request {
    Quality(NetworkQualityTestRequest),
    Stun(StunTestRequest),
    Ping(TailscalePingRequest),
}

pub(super) enum Progress {
    Quality(NetworkQualityTestProgress),
    Stun(StunTestProgress),
    Ping(PingProgress),
}

pub(super) struct PingProgress {
    frame: TailscalePingResponse,
    recent_ms: VecDeque<f64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    InvalidInput,
    Unavailable,
    Interrupted,
    TimedOut,
}

impl Request {
    pub(super) fn from_window(
        window: &SingBoxDashboard,
        outbounds: &[Outbound],
    ) -> Result<Self, Failure> {
        let outbound = Outbound::selected_tag(outbounds, window.get_tool_outbound_tag().as_str())?;
        Self::validated(
            window.get_tool_type(),
            window.get_tool_config_url().as_str(),
            window.get_tool_stun_server().as_str(),
            outbound,
            window.get_tool_runtime_index(),
            window.get_tool_serial(),
            window.get_tool_http3(),
        )
    }

    fn validated(
        tool: i32,
        config_url: &str,
        server: &str,
        outbound: String,
        runtime: i32,
        serial: bool,
        http3: bool,
    ) -> Result<Self, Failure> {
        match tool {
            0 => {
                let config_url = config_url.trim();
                polaris_config_engine::user_config::auto_select::validate_test_url(Some(
                    config_url,
                ))
                .map_err(|_| Failure::InvalidInput)?;
                let max_runtime_seconds = match runtime {
                    0 => 20,
                    1 => 30,
                    2 => 60,
                    _ => return Err(Failure::InvalidInput),
                };
                Ok(Self::Quality(NetworkQualityTestRequest {
                    config_url: config_url.into(),
                    outbound_tag: outbound,
                    serial,
                    http3,
                    max_runtime_seconds,
                }))
            }
            1 => {
                let server = server.trim();
                if server
                    .chars()
                    .any(|character| character.is_control() || character.is_whitespace())
                {
                    return Err(Failure::InvalidInput);
                }
                Ok(Self::Stun(StunTestRequest {
                    server: server.into(),
                    outbound_tag: outbound,
                }))
            }
            _ => Err(Failure::InvalidInput),
        }
    }

    pub(super) async fn run(
        self,
        client: &super::management::Client,
        progress: impl Fn(Progress),
    ) -> Result<Progress, Failure> {
        let limit = match &self {
            Self::Quality(request) => {
                Some(Duration::from_secs(request.max_runtime_seconds as u64 + 15))
            }
            Self::Stun(_) => Some(Duration::from_secs(45)),
            Self::Ping(_) => None,
        };
        let run = async {
            match self {
                Self::Quality(request) => {
                    let stream = client
                        .start_network_quality_test(request)
                        .await
                        .map_err(|_| Failure::Unavailable)?;
                    read_progress(stream, Progress::Quality, progress).await
                }
                Self::Stun(request) => {
                    let stream = client
                        .start_stun_test(request)
                        .await
                        .map_err(|_| Failure::Unavailable)?;
                    read_progress(stream, Progress::Stun, progress).await
                }
                Self::Ping(request) => {
                    let stream = client
                        .start_tailscale_ping(request)
                        .await
                        .map_err(|_| Failure::Unavailable)?;
                    read_ping(stream, progress).await
                }
            }
        };
        if let Some(limit) = limit {
            tokio::time::timeout(limit, run)
                .await
                .map_err(|_| Failure::TimedOut)?
        } else {
            run.await
        }
    }
}

async fn read_progress<T, E>(
    mut stream: impl Stream<Item = Result<T, E>> + Unpin,
    map: fn(T) -> Progress,
    publish: impl Fn(Progress),
) -> Result<Progress, Failure> {
    while let Some(frame) = stream.next().await {
        let progress = map(frame.map_err(|_| Failure::Interrupted)?);
        if progress.is_terminal() {
            return Ok(progress);
        }
        publish(progress);
    }
    Err(Failure::Interrupted)
}

async fn read_ping(
    mut stream: impl Stream<Item = Result<TailscalePingResponse, ()>> + Unpin,
    publish: impl Fn(Progress),
) -> Result<Progress, Failure> {
    let mut recent_ms = VecDeque::with_capacity(30);
    let mut latest = None;
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|_| Failure::Interrupted)?;
        if frame.error.is_empty() && frame.latency_ms.is_finite() && frame.latency_ms >= 0.0 {
            if recent_ms.len() == 30 {
                recent_ms.pop_front();
            }
            recent_ms.push_back(frame.latency_ms);
        }
        publish(Progress::Ping(PingProgress {
            frame: frame.clone(),
            recent_ms: recent_ms.clone(),
        }));
        latest = Some(frame);
    }
    latest
        .map(|frame| Progress::Ping(PingProgress { frame, recent_ms }))
        .ok_or(Failure::Interrupted)
}

pub(super) fn initial(lang: Lang, kind: i32) -> DashboardToolResult {
    DashboardToolResult {
        status: words(
            lang,
            "dashboardTools",
            match kind {
                1 => "binding",
                2 => "running",
                _ => "fetching",
            },
        )
        .into(),
        running: true,
        ..DashboardToolResult::default()
    }
}

pub(super) fn failed(lang: Lang, failure: Failure) -> DashboardToolResult {
    let key = match failure {
        Failure::InvalidInput => "invalid",
        Failure::Unavailable => "unavailable",
        Failure::Interrupted => "interrupted",
        Failure::TimedOut => "timedOut",
    };
    DashboardToolResult {
        status: words(lang, "dashboardTools", key).into(),
        failed: true,
        ..DashboardToolResult::default()
    }
}

pub(super) fn canceled(lang: Lang) -> DashboardToolResult {
    DashboardToolResult {
        status: words(lang, "dashboardTools", "canceled").into(),
        ..DashboardToolResult::default()
    }
}

fn nat_behavior(lang: Lang, value: i32) -> String {
    match value {
        2 => words(lang, "dashboardTools", "natEndpointIndependent").into(),
        3 => words(lang, "dashboardTools", "natAddressDependent").into(),
        4 => words(lang, "dashboardTools", "natAddressPortDependent").into(),
        _ => "—".into(),
    }
}

impl Progress {
    fn is_terminal(&self) -> bool {
        match self {
            Self::Quality(frame) => frame.is_final || !frame.error.is_empty(),
            Self::Stun(frame) => frame.is_final || !frame.error.is_empty(),
            Self::Ping(_) => false,
        }
    }

    pub(super) fn display(self, lang: Lang, running: bool) -> DashboardToolResult {
        let text = |key| words(lang, "dashboardTools", key);
        let item = |label, value: String| DashboardDetail {
            label: text(label).into(),
            value: value.into(),
        };
        let latency = |value| {
            if value > 0 {
                format!("{value} ms")
            } else {
                "—".into()
            }
        };
        let capacity = |value: i64| {
            if value > 0 {
                format!("{:.2} Mbps", value as f64 / 1_000_000.0)
            } else {
                "—".into()
            }
        };
        let rpm = |value: i32| {
            if value > 0 {
                value.to_string()
            } else {
                "—".into()
            }
        };
        let (error, rows) = match self {
            Self::Quality(frame) => {
                let accuracy = |value, reading: String| {
                    if running || reading == "—" {
                        return reading;
                    }
                    let name = match value {
                        2 => "accuracyHigh",
                        1 => "accuracyMedium",
                        _ => "accuracyLow",
                    };
                    format!("{reading} · {}", text(name))
                };
                let rows = vec![
                    item("idleLatency", latency(frame.idle_latency_ms)),
                    item(
                        "download",
                        accuracy(
                            frame.download_capacity_accuracy,
                            capacity(frame.download_capacity),
                        ),
                    ),
                    item(
                        "upload",
                        accuracy(
                            frame.upload_capacity_accuracy,
                            capacity(frame.upload_capacity),
                        ),
                    ),
                    item(
                        "downloadRpm",
                        accuracy(frame.download_rpm_accuracy, rpm(frame.download_rpm)),
                    ),
                    item(
                        "uploadRpm",
                        accuracy(frame.upload_rpm_accuracy, rpm(frame.upload_rpm)),
                    ),
                    item(
                        "elapsed",
                        format!("{:.1} s", frame.elapsed_ms.max(0) as f64 / 1000.0),
                    ),
                ];
                (frame.error, rows)
            }
            Self::Stun(frame) => {
                let address = if frame.external_addr.is_empty() {
                    "—".into()
                } else {
                    frame.external_addr
                };
                let mut rows = vec![
                    item("externalAddress", address),
                    item("latency", latency(frame.latency_ms)),
                ];
                if !running && frame.is_final && !frame.nat_type_supported && frame.error.is_empty()
                {
                    rows.push(item("natDetection", text("natUnsupported").into()));
                } else {
                    rows.push(item("natMapping", nat_behavior(lang, frame.nat_mapping)));
                    rows.push(item(
                        "natFiltering",
                        nat_behavior(lang, frame.nat_filtering),
                    ));
                }
                (frame.error, rows)
            }
            Self::Ping(progress) => {
                let frame = progress.frame;
                let mut rows = Vec::new();
                if frame.error.is_empty() {
                    if let Some(value) = progress.recent_ms.back() {
                        rows.push(item("latency", format!("{value:.1} ms")));
                    }
                    if frame.is_direct {
                        rows.push(item("endpoint", frame.endpoint));
                    } else if !frame.peer_relay.is_empty() {
                        rows.push(item("endpoint", frame.peer_relay));
                    } else if !frame.derp_region_code.is_empty() {
                        rows.push(item("endpoint", frame.derp_region_code));
                    }
                }
                if !progress.recent_ms.is_empty() {
                    rows.push(item(
                        "recentPing",
                        progress
                            .recent_ms
                            .iter()
                            .map(|value| format!("{value:.1}"))
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ));
                }
                (frame.error, rows)
            }
        };
        let error = error.trim();
        let failed = !error.is_empty();
        let status = if failed {
            project_masked_log_text(error, LogMaskPolicy::AlwaysMask)
                .map(|message| message.as_str().to_owned())
                .unwrap_or_else(|| text("failed").into())
        } else {
            text(if running { "running" } else { "finished" }).into()
        };
        DashboardToolResult {
            status: status.into(),
            failed,
            running,
            rows: ModelRc::new(VecModel::from(rows)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbound_search_keeps_default_and_the_original_outbound_tag() {
        use slint::Model;

        let snapshot = Outbound::from_core(vec![
            GroupItem {
                tag: "First".into(),
                r#type: "direct".into(),
                ..GroupItem::default()
            },
            GroupItem {
                tag: "Second".into(),
                r#type: "wireguard".into(),
                url_test_delay: 23,
                ..GroupItem::default()
            },
        ]);
        let choices = Outbound::choices(&snapshot, Lang::EnUS);
        let filtered = filter_outbounds(choices.clone(), " WIREguard ".into());
        assert_eq!(
            filtered
                .iter()
                .map(|option| option.tag.to_string())
                .collect::<Vec<_>>(),
            ["", "Second"]
        );
        assert_eq!(filtered.row_data(1).unwrap().delay, "23 ms");
        let matched_by_name = filter_outbounds(choices, "first".into());
        assert_eq!(
            matched_by_name
                .iter()
                .map(|option| option.tag.to_string())
                .collect::<Vec<_>>(),
            ["", "First"]
        );
    }

    #[test]
    fn outbound_refresh_retains_the_selected_tag_or_requires_a_new_choice() {
        let mut outbounds = Outbound::from_core(vec![
            GroupItem {
                tag: "First".into(),
                ..GroupItem::default()
            },
            GroupItem {
                tag: "Second".into(),
                ..GroupItem::default()
            },
        ]);
        assert_eq!(
            Outbound::selected_tag(&outbounds, "Second"),
            Ok("Second".into())
        );
        Arc::get_mut(&mut outbounds).unwrap().swap(0, 1);
        assert_eq!(Outbound::selected_tag(&outbounds, ""), Ok(String::new()));
        assert_eq!(
            Outbound::selected_tag(&outbounds, "Second"),
            Ok("Second".into())
        );
        assert_eq!(
            Outbound::selected_tag(&outbounds[1..], "Second"),
            Err(Failure::InvalidInput)
        );
        assert_eq!(
            Outbound::selected_tag(&[], "Second"),
            Err(Failure::InvalidInput)
        );
    }

    #[tokio::test]
    async fn peer_ping_retains_the_latest_thirty_real_samples() {
        let frames = (0..35).map(|value| {
            Ok(TailscalePingResponse {
                latency_ms: f64::from(value),
                ..TailscalePingResponse::default()
            })
        });
        let Progress::Ping(result) = read_ping(futures::stream::iter(frames), |_| {})
            .await
            .unwrap()
        else {
            panic!("expected the peer result");
        };
        assert_eq!(result.recent_ms.len(), 30);
        assert_eq!(result.recent_ms.front(), Some(&5.0));
        assert_eq!(result.recent_ms.back(), Some(&34.0));
    }

    #[tokio::test]
    async fn only_an_explicit_core_terminal_frame_finishes_a_measurement() {
        let interim = StunTestProgress {
            phase: 1,
            ..Default::default()
        };
        let count = std::cell::Cell::new(0);
        let incomplete = futures::stream::iter([Ok::<_, ()>(interim.clone())]);
        let error = read_progress(incomplete, Progress::Stun, |_| count.set(count.get() + 1))
            .await
            .err();
        assert_eq!(error, Some(Failure::Interrupted));
        assert_eq!(count.get(), 1);

        let terminal = StunTestProgress {
            is_final: true,
            external_addr: "203.0.113.8:3478".into(),
            ..Default::default()
        };
        let complete = futures::stream::iter([Ok::<_, ()>(interim), Ok(terminal)]);
        let result = read_progress(complete, Progress::Stun, |_| {})
            .await
            .unwrap();
        let Progress::Stun(result) = result else {
            panic!("expected STUN response");
        };
        assert_eq!(result.external_addr, "203.0.113.8:3478");
    }

    #[test]
    fn measurement_options_preserve_the_selected_target_and_protocol_controls() {
        let target = "observed-outbound".to_string();
        let Request::Quality(request) = Request::validated(
            0,
            "https://config.example.test/a",
            "",
            target.clone(),
            2,
            true,
            true,
        )
        .unwrap() else {
            panic!("expected Network Quality");
        };
        assert_eq!(request.outbound_tag, target);
        assert_eq!(request.max_runtime_seconds, 60);
        assert!(request.serial && request.http3);
        assert!(
            Request::validated(0, "file:///config", "", String::new(), 0, false, false).is_err()
        );
        let Request::Stun(request) =
            Request::validated(1, "", "[2001:db8::1]:3478", target, 0, false, false).unwrap()
        else {
            panic!("expected STUN");
        };
        assert_eq!(request.server, "[2001:db8::1]:3478");
        assert_eq!(request.outbound_tag, "observed-outbound");
    }
}
