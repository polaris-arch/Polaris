//! Admission for native activity and Status workers.

use std::sync::{Arc, Mutex};

use polaris_stats_engine::{SubscriptionRegistry, Topic};
use tokio::sync::watch;

use super::PARK_RECHECK_INTERVAL;

pub(super) struct StreamGateState {
    pub(super) registry: Mutex<SubscriptionRegistry>,
    pub(super) epoch: watch::Sender<u64>,
    /// The iOS scene can leave the foreground while its UIWindow stays visible.
    #[cfg(any(target_os = "ios", test))]
    pub(super) ios_stats_foreground: watch::Sender<bool>,
}

impl StreamGateState {
    pub(super) fn new() -> Self {
        Self {
            registry: Mutex::new(SubscriptionRegistry::new()),
            epoch: watch::channel(0).0,
            #[cfg(any(target_os = "ios", test))]
            ios_stats_foreground: watch::channel(true).0,
        }
    }

    pub(super) fn bump(&self) {
        self.epoch
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    #[cfg(any(target_os = "ios", test))]
    pub(super) fn set_ios_stats_foreground(&self, foreground: bool) {
        if self.ios_stats_foreground.send_if_modified(|visible| {
            let changed = *visible != foreground;
            *visible = foreground;
            changed
        }) {
            self.bump();
        }
    }
}

pub(super) struct StreamGate {
    pub(super) state: Arc<StreamGateState>,
    epoch: watch::Receiver<u64>,
    topic: Topic,
    host_visible: bool,
}

impl StreamGate {
    fn new(state: Arc<StreamGateState>, topic: Topic) -> Self {
        Self {
            epoch: state.epoch.subscribe(),
            state,
            topic,
            host_visible: false,
        }
    }

    pub(super) fn desktop_stats(state: Arc<StreamGateState>) -> Self {
        Self::new(state, Topic::Stats)
    }

    pub(super) fn desktop_activity(state: Arc<StreamGateState>) -> Self {
        Self::new(state, Topic::Topology)
    }

    pub(super) fn is_open(&self) -> bool {
        self.state
            .registry
            .lock()
            .map(|registry| registry.should_stream_with_visibility(self.topic, self.host_visible))
            .unwrap_or(false)
    }

    /// Wake when native demand changes. The bounded recheck covers missed
    /// platform lifecycle notifications. A closing gate drops the source.
    pub(super) async fn wait_until<V: Fn() -> bool>(&mut self, want: bool, visible: &V) {
        loop {
            self.epoch.borrow_and_update();
            self.host_visible = visible();
            if self.is_open() == want {
                return;
            }
            match tokio::time::timeout(PARK_RECHECK_INTERVAL, self.epoch.changed()).await {
                Ok(Ok(())) | Err(_) => {}
                Ok(Err(_)) => tokio::time::sleep(PARK_RECHECK_INTERVAL).await,
            }
        }
    }
}
