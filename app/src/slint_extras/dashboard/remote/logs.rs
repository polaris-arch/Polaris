use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use polaris_singbox_grpc::{daemon, SNAPSHOT_TIMEOUT};
use tokio::sync::watch;

use super::super::{
    log_projection::{LogLine, LogRows, REMOTE_LOG_CAPACITY},
    Presentation,
};
use super::{Client, Server, STREAM_RETRY_DELAY};

#[derive(Clone, Copy, Default)]
pub(in crate::slint_extras::dashboard) struct LogClock {
    pub(in crate::slint_extras::dashboard) revision: u64,
    pub(in crate::slint_extras::dashboard) empty_reset: u64,
}

#[derive(Default)]
pub(in crate::slint_extras::dashboard) struct LogView {
    ready: bool,
    revision: u64,
    lines: VecDeque<LogLine>,
    snapshot: Option<LogRows>,
}

impl LogView {
    pub(in crate::slint_extras::dashboard) fn rows(&mut self) -> Option<(u64, LogRows)> {
        if !self.ready {
            return None;
        }
        let rows = self.snapshot.get_or_insert_with(|| LogRows {
            capacity: REMOTE_LOG_CAPACITY,
            lines: self.lines.iter().cloned().collect(),
        });
        Some((self.revision, rows.clone()))
    }

    fn accept(&mut self, log: daemon::Log, clock: &watch::Sender<LogClock>) -> bool {
        if !self.ready && !log.reset {
            return false;
        }
        if log.reset {
            let empty = log.messages.is_empty();
            let was_ready = self.ready;
            clock.send_modify(|value| {
                value.revision = value.revision.wrapping_add(1);
                if empty && was_ready {
                    value.empty_reset = value.empty_reset.wrapping_add(1);
                }
            });
            self.revision = clock.borrow().revision;
            self.lines.clear();
            self.snapshot = None;
            self.ready = true;
        }
        let keep_from = log.messages.len().saturating_sub(REMOTE_LOG_CAPACITY);
        for line in log.messages.into_iter().skip(keep_from) {
            let Ok(level) = daemon::LogLevel::try_from(line.level) else {
                continue;
            };
            let level = match level {
                daemon::LogLevel::Panic | daemon::LogLevel::Fatal | daemon::LogLevel::Error => {
                    "error"
                }
                daemon::LogLevel::Warn => "warn",
                daemon::LogLevel::Info => "info",
                daemon::LogLevel::Debug => "debug",
                daemon::LogLevel::Trace => "trace",
            };
            let Some(line) = LogLine::masked(&line.message, level) else {
                continue;
            };
            if self.lines.len() == REMOTE_LOG_CAPACITY {
                self.lines.pop_front();
            }
            self.lines.push_back(line);
            self.snapshot = None;
        }
        true
    }

    fn disconnect(&mut self, clock: &watch::Sender<LogClock>) {
        if self.ready {
            clock.send_modify(|value| value.revision = value.revision.wrapping_add(1));
        }
        self.ready = false;
        self.lines.clear();
        self.snapshot = None;
    }
}

pub(in crate::slint_extras::dashboard) struct Logs {
    pub(in crate::slint_extras::dashboard) server: Arc<Server>,
    pub(in crate::slint_extras::dashboard) view: Arc<Mutex<LogView>>,
    pub(in crate::slint_extras::dashboard) clock: watch::Receiver<LogClock>,
    lifetime: Presentation,
}

impl Logs {
    pub(in crate::slint_extras::dashboard) fn attach(
        client: Client,
        executor: &tokio::runtime::Handle,
    ) -> Self {
        let (clock, receiver) = watch::channel(LogClock::default());
        let attachment = Self {
            clock: receiver,
            server: Arc::clone(&client.server),
            view: Arc::default(),
            lifetime: Presentation::new(),
        };
        let lifetime = attachment.lifetime.clone();
        let view = Arc::clone(&attachment.view);
        drop(executor.spawn(async move {
            lifetime.while_current(run(client, view, clock)).await;
        }));
        attachment
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

async fn run(client: Client, view: Arc<Mutex<LogView>>, clock: watch::Sender<LogClock>) {
    loop {
        receive(&client, &view, &clock).await;
        view.lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect(&clock);
        tokio::time::sleep(STREAM_RETRY_DELAY).await;
    }
}

async fn receive(client: &Client, view: &Mutex<LogView>, clock: &watch::Sender<LogClock>) {
    let Ok(mut response) = client.open("SubscribeLog", daemon::Empty {}).await else {
        return;
    };
    let Ok(Ok(Some(snapshot))) = tokio::time::timeout(SNAPSHOT_TIMEOUT, response.next()).await
    else {
        return;
    };
    let project = |frame| {
        view.lock()
            .unwrap_or_else(|error| error.into_inner())
            .accept(frame, clock)
    };
    if !project(snapshot) {
        return;
    }
    while let Ok(Some(frame)) = response.next().await {
        if !project(frame) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_log_frames_keep_the_original_bound_and_share_unchanged_text() {
        let clock = watch::channel(LogClock::default()).0;
        let mut view = LogView::default();
        assert!(view.accept(
            daemon::Log {
                reset: true,
                messages: (0..3100)
                    .map(|index| daemon::log::Message {
                        message: format!("test row {index}"),
                        level: daemon::LogLevel::Info as i32,
                    })
                    .collect(),
            },
            &clock
        ));
        let (_, before) = view.rows().unwrap();
        assert_eq!(before.capacity, REMOTE_LOG_CAPACITY);
        assert_eq!(before.lines.len(), REMOTE_LOG_CAPACITY);
        assert_eq!(before.lines[0].title.as_ref(), "test row 100");
        assert!(Arc::ptr_eq(&before.lines, &view.rows().unwrap().1.lines));

        assert!(view.accept(
            daemon::Log {
                reset: false,
                messages: vec![daemon::log::Message {
                    message: "test row 3100".into(),
                    level: daemon::LogLevel::Info as i32,
                }],
            },
            &clock
        ));
        let (_, after) = view.rows().unwrap();
        assert!(Arc::ptr_eq(&before.lines[1].title, &after.lines[0].title));
        assert_eq!(after.lines.last().unwrap().title.as_ref(), "test row 3100");
    }

    #[test]
    fn only_an_empty_reset_on_an_established_stream_can_confirm_clear() {
        let clock = watch::channel(LogClock::default()).0;
        let empty = || daemon::Log {
            reset: true,
            messages: Vec::new(),
        };
        let delta = || daemon::Log {
            reset: false,
            messages: vec![daemon::log::Message {
                level: 4,
                message: "synthetic log".into(),
            }],
        };
        let mut view = LogView::default();
        assert!(!view.accept(delta(), &clock));
        assert!(view.accept(empty(), &clock));
        assert_eq!(clock.borrow().empty_reset, 0);
        assert!(view.accept(delta(), &clock));
        assert_eq!(view.rows().unwrap().1.lines.len(), 1);
        assert!(view.accept(empty(), &clock));
        assert_eq!(clock.borrow().empty_reset, 1);
        assert!(view.rows().unwrap().1.lines.is_empty());
        view.disconnect(&clock);
        assert!(view.rows().is_none());
        assert!(view.accept(empty(), &clock));
        assert_eq!(clock.borrow().empty_reset, 1);
    }
}
