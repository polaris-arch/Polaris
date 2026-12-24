//! Read models for the explicitly selected remote server.

use polaris_singbox_grpc::daemon::{self, LogLevel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::super::{
    connection_rows, endpoints, group_reading, rule_reading, tools, uptime_seconds,
    ConnectionRates, DashboardCoreStatus, OverviewReading, ReadQuery, Reading, RemoteRate,
    OVERVIEW_PAGE,
};
use super::{Client, LogView, Server, StatusFrame, Tables};

#[derive(Default)]
pub(in crate::slint_extras::dashboard) struct ToolsCache {
    found: Option<Discovered>,
}

struct Discovered {
    server: Weak<Server>,
    selected: String,
    read_at: Instant,
    endpoints: Vec<endpoints::Endpoint>,
}

impl ToolsCache {
    async fn endpoints(&mut self, client: &Client, selected: &str) -> Vec<endpoints::Endpoint> {
        let server = Arc::downgrade(&client.server);
        let interval = if selected.is_empty() {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(3)
        };
        if let Some(last) = self.found.as_ref().filter(|last| {
            last.server.ptr_eq(&server)
                && last.selected == selected
                && last.read_at.elapsed() < interval
        }) {
            return last.endpoints.clone();
        }
        let endpoints = endpoints::remote(client, selected).await;
        self.found = Some(Discovered {
            server,
            selected: selected.into(),
            read_at: Instant::now(),
            endpoints: endpoints.clone(),
        });
        endpoints
    }
}

pub(in crate::slint_extras::dashboard) async fn read(
    client: &Client,
    query: &ReadQuery,
    connection_rates: &Mutex<ConnectionRates>,
    tables: Option<&Mutex<Tables>>,
    logs: Option<&Mutex<LogView>>,
    status: Option<&Mutex<Option<StatusFrame>>>,
    cache: &mut ToolsCache,
) -> Option<Reading> {
    let page = query.page;
    let empty = daemon::Empty {};
    match page {
        0 | 1 => {
            let tables = tables?.lock().unwrap_or_else(|error| error.into_inner());
            if !tables.synchronized {
                return None;
            }
            let mut rates = connection_rates
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let page = if page == 0 {
                rates.sample(Instant::now(), tables.active.active_entries());
                connection_rows(
                    tables
                        .active
                        .active_entries()
                        .rev()
                        .map(|entry| (entry, None))
                        .chain(
                            tables
                                .ended
                                .entries()
                                .iter()
                                .filter(|_| query.connections.include_ended)
                                .map(|row| (&row.entry, Some(row.closed_at))),
                        ),
                    &query.connections,
                    &rates,
                )
            } else {
                connection_rows(
                    tables
                        .ended
                        .entries()
                        .iter()
                        .map(|row| (&row.entry, Some(row.closed_at))),
                    &query.connections,
                    &rates,
                )
            };
            Some(Reading {
                active: tables.active.snapshot().active_connections.to_string(),
                rows: page.rows,
                connection_matched: page.matched,
                ..Reading::default()
            })
        }
        2 => {
            let (mode, groups) = tokio::try_join!(
                client.unary("GetClashModeStatus", empty),
                client.first::<daemon::Groups>("SubscribeGroups", empty),
            )
            .ok()?;
            Some(group_reading(mode, groups.group))
        }
        3 => {
            let sets = client
                .unary(
                    "GetRuleSetStatus",
                    daemon::RuleSetStatusRequest { tags: Vec::new() },
                )
                .await
                .ok()?;
            Some(rule_reading(sets))
        }
        4 => {
            let (revision, log_rows) = logs?
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .rows()?;
            let default_level = client
                .unary::<daemon::DefaultLogLevel>("GetDefaultLogLevel", empty)
                .await
                .ok()
                .and_then(|level| LogLevel::try_from(level.level).ok());
            Some(Reading {
                log_rows,
                log_revision: revision,
                default_log_level: default_level,
                ..Reading::default()
            })
        }
        OVERVIEW_PAGE => {
            let StatusFrame {
                frame,
                observed_at_ms,
                measured,
            } = status?
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()?;
            let (version, start, mode) = tokio::join!(
                client.unary::<daemon::Version>("GetVersion", empty),
                client.unary::<daemon::StartedAt>("GetStartedAt", empty),
                client.unary::<daemon::ClashModeStatus>("GetClashModeStatus", empty),
            );
            let mode = mode.unwrap_or_default();
            let version = version
                .ok()
                .map(|reply| reply.version)
                .filter(|value| !value.is_empty());
            let start = start
                .ok()
                .and_then(|reply| u64::try_from(reply.started_at).ok());
            let uptime = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|duration| u64::try_from(duration.as_millis()).ok())
                .zip(start)
                .and_then(|(now, start)| uptime_seconds(now, start));
            let total = |value: i64| {
                frame
                    .traffic_available
                    .then(|| u64::try_from(value).ok())
                    .flatten()
            };
            Some(Reading {
                mode: mode.current_mode,
                modes: mode.mode_list,
                remote_rate: start.filter(|at| *at > 0).map(|started_at| RemoteRate {
                    started_at,
                    observed_at_ms,
                    measured,
                }),
                overview: Some(OverviewReading {
                    status: DashboardCoreStatus {
                        memory: frame.memory,
                        goroutines: frame.goroutines,
                        inbound_connections: frame
                            .traffic_available
                            .then_some(frame.connections_in),
                        outbound_connections: frame.connections_out,
                        total_upload: total(frame.uplink_total),
                        total_download: total(frame.downlink_total),
                    },
                    version,
                    uptime,
                }),
                ..Reading::default()
            })
        }
        tools::PAGE => {
            let outbounds = client
                .first::<daemon::OutboundList>("SubscribeOutbounds", empty)
                .await
                .ok()?;
            Some(Reading {
                endpoints: cache.endpoints(client, &query.endpoint).await,
                tool_outbounds: Some(tools::Outbound::from_core(outbounds.outbounds)),
                ..Reading::default()
            })
        }
        _ => None,
    }
}
