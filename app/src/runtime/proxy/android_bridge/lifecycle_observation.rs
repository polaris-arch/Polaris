//! Availability observations, never native retirement/custody evidence.
use std::sync::Mutex;

#[cfg(target_os = "android")]
use std::sync::OnceLock;

use polaris_config_engine::user_config::ProxyMode;

use super::AndroidExactTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum TerminalState {
    Unavailable,
    Closed,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TerminalEvent {
    pub run_id: String,
    pub birth_nonce: String,
    pub state: TerminalState,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SystemStatusEvent {
    SystemStartChanged,
    /// 小组件上点的分流策略（Kotlin `VpnBridge.requestRouting`）。
    SetRouting(ProxyMode),
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum LifecycleEvent {
    SystemStatus(SystemStatusEvent),
    Terminal(TerminalEvent),
}

/// One process ledger used by both current bridge commands and incoming
/// lifecycle receipts. The renderer/transport does not get a private copy.
#[cfg(target_os = "android")]
static PROCESS_OBSERVATION: OnceLock<Mutex<Observation>> = OnceLock::new();

#[cfg(target_os = "android")]
pub(super) fn process_observation() -> &'static Mutex<Observation> {
    PROCESS_OBSERVATION.get_or_init(|| Mutex::new(Observation::default()))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LifecycleEffect {
    Ignore,
    FollowSystemAndInvalidate,
    SetRouting(ProxyMode),
}

/// Interpret one receipt against the existing process ledger. Neither routing
/// mutation nor adoption runs here; the current host executes those effects.
#[cfg(target_os = "android")]
pub(in crate::runtime::proxy) fn no_running_core_for_exit() -> bool {
    process_observation()
        .lock()
        .is_ok_and(|observation| !observation.running())
}

#[cfg(target_os = "android")]
pub(super) fn receive_process_event(json: &str) -> LifecycleEffect {
    event_effect(json, process_observation())
}

fn event_effect(json: &str, observation: &Mutex<Observation>) -> LifecycleEffect {
    match serde_json::from_str::<LifecycleEvent>(json) {
        Ok(LifecycleEvent::SystemStatus(SystemStatusEvent::SystemStartChanged)) => {
            LifecycleEffect::FollowSystemAndInvalidate
        }
        Ok(LifecycleEvent::SystemStatus(SystemStatusEvent::SetRouting(mode))) => {
            LifecycleEffect::SetRouting(mode)
        }
        Ok(LifecycleEvent::Terminal(event)) => {
            if observation
                .lock()
                .is_ok_and(|mut state| state.observe(event))
            {
                LifecycleEffect::FollowSystemAndInvalidate
            } else {
                LifecycleEffect::Ignore
            }
        }
        Err(_) => LifecycleEffect::Ignore,
    }
}

#[derive(Default)]
pub(super) struct Observation {
    current: Option<Run>,
    pending: Option<Run>,
}

struct Run {
    id: String,
    birth: Option<String>,
    terminal: Option<TerminalState>,
}

impl Observation {
    pub fn begin(&mut self, id: &str) {
        self.pending = Some(Run {
            id: id.into(),
            birth: None,
            terminal: None,
        });
    }

    pub fn abort(&mut self, id: &str) {
        if self.pending.as_ref().is_some_and(|r| r.id == id) {
            self.pending = None;
        }
    }

    pub fn confirm(&mut self, target: AndroidExactTarget) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if !target.is_valid()
            || pending.id != target.run_id
            || pending
                .birth
                .as_ref()
                .is_some_and(|b| b != &target.birth_nonce)
        {
            return false;
        }
        let mut run = self.pending.take().expect("checked pending run");
        run.birth = Some(target.birth_nonce);
        self.current = Some(run); // A terminal arriving before the start ACK stays terminal.
        true
    }

    /// Returns whether the confirmed current run advanced to another terminal state.
    pub fn observe(&mut self, event: TerminalEvent) -> bool {
        let target = AndroidExactTarget {
            run_id: event.run_id,
            birth_nonce: event.birth_nonce,
        };
        if !target.is_valid() {
            return false;
        }
        let previous = self.current.as_ref().and_then(|run| run.terminal);
        for run in [&mut self.current, &mut self.pending].into_iter().flatten() {
            if run.id != target.run_id
                || run.birth.as_ref().is_some_and(|b| b != &target.birth_nonce)
            {
                continue;
            }
            run.birth = Some(target.birth_nonce.clone());
            if run.terminal != Some(TerminalState::Closed) {
                run.terminal = Some(event.state);
            }
        }
        self.current.as_ref().and_then(|run| run.terminal) != previous
    }

    pub fn target(&self) -> Option<AndroidExactTarget> {
        let run = self.current.as_ref()?;
        Some(AndroidExactTarget {
            run_id: run.id.clone(),
            birth_nonce: run.birth.clone()?,
        })
    }

    pub fn clear_exact(&mut self, target: Option<&AndroidExactTarget>) {
        if target.is_some() && self.target().as_ref() == target {
            self.current = None;
        }
    }

    pub fn running(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|r| r.birth.is_some() && r.terminal.is_none())
    }
}

#[cfg(test)]
mod tests;
