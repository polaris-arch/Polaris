use std::sync::{Arc, Mutex};

use polaris_singbox_grpc::{daemon, SNAPSHOT_TIMEOUT};

use crate::slint_desktop::SlintDesktopHost;

use super::super::Presentation;
use super::{Client, Server, STREAM_RETRY_DELAY};

#[derive(Clone)]
pub(in crate::slint_extras::dashboard) struct StatusFrame {
    pub(in crate::slint_extras::dashboard) frame: daemon::Status,
    pub(in crate::slint_extras::dashboard) observed_at_ms: u64,
    pub(in crate::slint_extras::dashboard) measured: Option<(u64, u64)>,
}

impl StatusFrame {
    fn new(frame: daemon::Status, first: bool, observed_at_ms: u64) -> Self {
        // The daemon's first response establishes cumulative totals. It
        // inserts the per-second rates starting at the first ticker event.
        let measured = if !first && frame.traffic_available {
            u64::try_from(frame.uplink)
                .ok()
                .zip(u64::try_from(frame.downlink).ok())
        } else {
            None
        };
        Self {
            frame,
            observed_at_ms,
            measured,
        }
    }
}

pub(in crate::slint_extras::dashboard) struct Status {
    pub(in crate::slint_extras::dashboard) server: Arc<Server>,
    pub(in crate::slint_extras::dashboard) latest: Arc<Mutex<Option<StatusFrame>>>,
    lifetime: Presentation,
}

impl Status {
    pub(in crate::slint_extras::dashboard) fn attach(
        client: Client,
        executor: &tokio::runtime::Handle,
    ) -> Self {
        let attachment = Self {
            server: Arc::clone(&client.server),
            latest: Arc::default(),
            lifetime: Presentation::new(),
        };
        let lifetime = attachment.lifetime.clone();
        let latest = Arc::clone(&attachment.latest);
        drop(executor.spawn(async move {
            lifetime.while_current(run(client, latest)).await;
        }));
        attachment
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

async fn run(client: Client, latest: Arc<Mutex<Option<StatusFrame>>>) {
    loop {
        receive(&client, &latest).await;
        *latest.lock().unwrap_or_else(|error| error.into_inner()) = None;
        tokio::time::sleep(STREAM_RETRY_DELAY).await;
    }
}

async fn receive(client: &Client, latest: &Mutex<Option<StatusFrame>>) {
    let Ok(mut stream) = client
        .open(
            "SubscribeStatus",
            daemon::SubscribeStatusRequest {
                interval: 1_000_000_000,
            },
        )
        .await
    else {
        return;
    };
    let publish = |frame, first| {
        let observation = StatusFrame::new(frame, first, SlintDesktopHost::home_traffic_now_ms());
        *latest.lock().unwrap_or_else(|error| error.into_inner()) = Some(observation);
    };
    let Ok(Ok(Some(initial))) = tokio::time::timeout(SNAPSHOT_TIMEOUT, stream.next()).await else {
        return;
    };
    publish(initial, true);
    while let Ok(Ok(Some(frame))) = tokio::time::timeout(SNAPSHOT_TIMEOUT, stream.next()).await {
        publish(frame, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_status_is_only_a_baseline_and_a_measured_zero_remains_a_real_rate() {
        let frame = daemon::Status {
            traffic_available: true,
            ..Default::default()
        };
        assert_eq!(StatusFrame::new(frame, true, 10).measured, None);
        assert_eq!(StatusFrame::new(frame, false, 11).measured, Some((0, 0)));
        let frame = daemon::Status {
            uplink: 20,
            downlink: -1,
            ..frame
        };
        assert_eq!(StatusFrame::new(frame, false, 12).measured, None);
        let frame = daemon::Status {
            downlink: 30,
            ..frame
        };
        let next = StatusFrame::new(frame, false, 13);
        assert_eq!(next.measured, Some((20, 30)));
        assert_eq!(next.observed_at_ms, 13);
    }
}
