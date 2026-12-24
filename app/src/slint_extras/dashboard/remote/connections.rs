use std::sync::{Arc, Mutex};

use polaris_singbox_grpc::{daemon, SNAPSHOT_TIMEOUT};
use polaris_stats_engine::StatsAggregator;

use crate::runtime::stats::{relay::daemon_events_to_engine, DashboardClosedHistory};

use super::super::Presentation;
use super::{Client, Server, STREAM_RETRY_DELAY};

#[derive(Default)]
pub(in crate::slint_extras::dashboard) struct Tables {
    pub(in crate::slint_extras::dashboard) active: StatsAggregator,
    pub(in crate::slint_extras::dashboard) ended: DashboardClosedHistory,
    pub(in crate::slint_extras::dashboard) synchronized: bool,
}

impl Tables {
    fn apply(&mut self, frame: daemon::ConnectionEvents) -> bool {
        // The original Dashboard negotiates the unbatched snapshot. Do not
        // publish deltas without a complete image from this same HTTP stream.
        if frame.snapshot_complete.is_some() || (!frame.reset && !self.synchronized) {
            return false;
        }
        let events = daemon_events_to_engine(&frame);
        self.ended.apply_events(&events, &self.active);
        self.active.on_connection_events(&events, 0);
        self.synchronized = true;
        true
    }
}

pub(in crate::slint_extras::dashboard) struct Connections {
    pub(in crate::slint_extras::dashboard) server: Arc<Server>,
    pub(in crate::slint_extras::dashboard) tables: Arc<Mutex<Tables>>,
    lifetime: Presentation,
}

impl Connections {
    pub(in crate::slint_extras::dashboard) fn attach(
        client: Client,
        executor: &tokio::runtime::Handle,
    ) -> Self {
        let attachment = Self {
            server: Arc::clone(&client.server),
            tables: Arc::default(),
            lifetime: Presentation::new(),
        };
        let lifetime = attachment.lifetime.clone();
        let tables = Arc::clone(&attachment.tables);
        drop(executor.spawn(async move {
            lifetime.while_current(run(client, tables)).await;
        }));
        attachment
    }
}

impl Drop for Connections {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

async fn run(client: Client, tables: Arc<Mutex<Tables>>) {
    loop {
        receive(&client, &tables).await;
        {
            let mut state = tables.lock().unwrap_or_else(|error| error.into_inner());
            // Closed rows are bounded and came from this server. Clear the live
            // image so that a reconnect never authorizes stale connection IDs.
            state.active = StatsAggregator::default();
            state.synchronized = false;
        }
        tokio::time::sleep(STREAM_RETRY_DELAY).await;
    }
}

async fn receive(client: &Client, tables: &Mutex<Tables>) {
    let Ok(mut response) = client
        .open(
            "SubscribeConnections",
            daemon::SubscribeConnectionsRequest {
                interval: 1_000_000_000,
                batch_frames: false,
            },
        )
        .await
    else {
        return;
    };
    let Ok(Ok(Some(snapshot))) = tokio::time::timeout(SNAPSHOT_TIMEOUT, response.next()).await
    else {
        return;
    };
    if !tables
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .apply(snapshot)
    {
        return;
    }
    while let Ok(Some(frame)) = response.next().await {
        if !tables
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .apply(frame)
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_reset_is_required_before_live_connections_can_be_closed() {
        let mut tables = Tables::default();
        let event = daemon::ConnectionEvent {
            id: "a".into(),
            connection: Some(daemon::Connection {
                id: "a".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!tables.apply(daemon::ConnectionEvents {
            events: vec![event.clone()],
            reset: false,
            snapshot_complete: None,
        }));
        assert!(tables.apply(daemon::ConnectionEvents {
            events: vec![event],
            reset: true,
            snapshot_complete: None,
        }));
        assert!(tables.active.entry("a").is_some());
        assert!(tables.apply(daemon::ConnectionEvents {
            events: vec![daemon::ConnectionEvent {
                r#type: daemon::ConnectionEventType::Closed as i32,
                id: "a".into(),
                closed_at: 10,
                ..Default::default()
            }],
            reset: false,
            snapshot_complete: None,
        }));
        assert!(tables.active.entry("a").is_none());
        assert_eq!(tables.ended.entries()[0].entry.id, "a");
    }
}
