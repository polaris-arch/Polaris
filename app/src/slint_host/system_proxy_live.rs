//! One OS proxy observation shared by the main window and the open tray.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use polaris_config_engine::user_config::ProxyModeType;
use polaris_slint_desktop_surface::Dashboard;
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    i18n::Lang,
    runtime::{
        proxy::{code, ProxyStatus},
        AppRuntime,
    },
    ui_read::UiReadDispatch,
};

const POLL_INTERVAL: Duration = Duration::from_secs(15);
const RECENT_READ: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scope {
    generation: u64,
    mixed_port: u16,
}

impl Scope {
    pub(crate) fn read(status: &ProxyStatus) -> Option<Self> {
        (status.running
            && !status.starting
            && status.mixed_port != 0
            && status.applied_proxy_mode_type == Some(ProxyModeType::SystemProxy))
        .then_some(Self {
            generation: status.main_generation,
            mixed_port: status.mixed_port,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Demand {
    VisibleWindow,
    Revealed,
    Observe,
}

#[derive(Default)]
pub(crate) struct SystemProxyLive {
    read: Mutex<Read>,
}

#[derive(Default)]
struct Read {
    scope: Option<Scope>,
    reading: Option<(Scope, oneshot::Receiver<Option<bool>>)>,
    last_finished: Option<Instant>,
    points_to_us: Option<bool>,
    requested: bool,
}

impl Read {
    fn observe(&mut self, scope: Option<Scope>, now: Instant, demand: Demand) {
        if self.scope != scope {
            self.scope = scope;
            self.last_finished = None;
            self.points_to_us = None;
            self.requested = false;
        }
        if let Some((scope, response)) = self.reading.as_mut() {
            let result = match response.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Closed) => Some(None),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                if Some(*scope) == self.scope {
                    self.last_finished = Some(now);
                    self.points_to_us = result;
                }
                self.reading = None;
            }
        }
        if scope.is_none()
            || self
                .reading
                .as_ref()
                .is_some_and(|(reading, _)| Some(*reading) == scope)
        {
            return;
        }
        let interval = match demand {
            Demand::VisibleWindow => POLL_INTERVAL,
            Demand::Revealed => RECENT_READ,
            Demand::Observe => return,
        };
        self.requested |= self
            .last_finished
            .is_none_or(|at| now.duration_since(at) >= interval);
    }
}

impl SystemProxyLive {
    pub(crate) fn refresh(
        &self,
        owner: &Arc<AppRuntime>,
        executor: &Handle,
        status: &ProxyStatus,
        demand: Demand,
    ) {
        let Ok(mut read) = self.read.lock() else {
            return;
        };
        let scope = Scope::read(status);
        read.observe(scope, Instant::now(), demand);
        if !read.requested || read.reading.is_some() {
            return;
        }
        let Some(scope) = scope else {
            return;
        };
        let (sender, receiver) = oneshot::channel();
        read.reading = Some((scope, receiver));
        read.requested = false;
        let owner = owner.clone();
        drop(executor.spawn(async move {
            if Scope::read(&owner.proxy().status()) != Some(scope) {
                let _ = sender.send(None);
                return;
            }
            let result = UiReadDispatch::from_owner(&owner)
                .system_proxy_live()
                .await
                .ok()
                .map(|live| live.points_to_us);
            let current = Scope::read(&owner.proxy().status()) == Some(scope);
            let _ = sender.send(result.filter(|_| current));
        }));
    }

    pub(crate) fn degraded(&self, status: &ProxyStatus) -> bool {
        let scope = Scope::read(status);
        if scope.is_none() {
            return false;
        }
        let live = self.read.lock().ok().and_then(|read| {
            if read.scope == scope {
                read.points_to_us
            } else {
                None
            }
        });
        live.map_or_else(
            || status.error_code.as_deref() == Some(code::SYSTEM_PROXY_FAILED),
            |points_to_us| !points_to_us,
        )
    }
}

pub(super) fn paint_window(ui: &Dashboard, degraded: bool, lang: Lang) {
    let (status, hint) = if degraded {
        (
            super::words(lang, "home", "statusProxyDegraded"),
            super::words(lang, "home", "statusProxyDegradedHint"),
        )
    } else {
        ("", "")
    };
    if ui.get_desktop_proxy_warning().as_str() != status {
        ui.set_desktop_proxy_warning(status.into());
    }
    if ui.get_desktop_proxy_warning_hint().as_str() != hint {
        ui.set_desktop_proxy_warning_hint(hint.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(generation: u64, mixed_port: u16) -> ProxyStatus {
        ProxyStatus {
            running: true,
            applied_proxy_mode_type: Some(ProxyModeType::SystemProxy),
            main_generation: generation,
            mixed_port,
            ..Default::default()
        }
    }

    #[test]
    fn visible_consumers_share_the_read_and_interval() {
        let scope = Scope::read(&active(2, 7890));
        let now = Instant::now();
        let mut read = Read::default();
        read.observe(scope, now, Demand::Revealed);
        assert!(read.requested);
        read.requested = false;
        let (send, receive) = oneshot::channel();
        read.reading = Some((scope.unwrap(), receive));

        read.observe(scope, now, Demand::VisibleWindow);
        read.observe(scope, now, Demand::Revealed);
        assert!(!read.requested);

        send.send(Some(false)).unwrap();
        read.observe(scope, now, Demand::Observe);
        assert_eq!(read.points_to_us, Some(false));
        read.observe(scope, now + Duration::from_millis(999), Demand::Revealed);
        read.observe(scope, now + Duration::from_secs(14), Demand::VisibleWindow);
        assert!(!read.requested);
        read.observe(scope, now + Duration::from_secs(16), Demand::Observe);
        assert!(!read.requested);
        read.observe(scope, now + Duration::from_secs(16), Demand::VisibleWindow);
        assert!(read.requested);
    }

    #[test]
    fn a_reply_for_an_old_generation_or_port_is_discarded() {
        let start = Scope::read(&active(2, 7890));
        let now = Instant::now();
        for next in [
            Scope::read(&active(3, 7890)),
            Scope::read(&active(2, 7891)),
            None,
        ] {
            let (send, receive) = oneshot::channel();
            let mut read = Read {
                scope: start,
                reading: Some((start.unwrap(), receive)),
                ..Default::default()
            };
            send.send(Some(false)).unwrap();
            read.observe(next, now, Demand::VisibleWindow);
            assert_eq!(read.points_to_us, None);
            assert_eq!(read.requested, next.is_some());
        }
    }

    #[test]
    fn live_evidence_precedes_the_startup_error_but_has_an_applied_scope() {
        let reader = SystemProxyLive::default();
        let mut status = active(2, 7890);
        assert!(!reader.degraded(&status));
        status.error_code = Some(code::SYSTEM_PROXY_FAILED.into());
        assert!(reader.degraded(&status));
        {
            let mut read = reader.read.lock().unwrap();
            read.scope = Scope::read(&status);
            read.points_to_us = Some(true);
        }
        assert!(!reader.degraded(&status));
        status.applied_proxy_mode_type = Some(ProxyModeType::Tun);
        assert!(!reader.degraded(&status));
    }
}
