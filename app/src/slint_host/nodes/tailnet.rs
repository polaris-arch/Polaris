//! Card badges project the existing STATUS owner and the saved account evidence.
use super::{words, Dashboard, Lang, Owner};
use crate::{
    commands::server::mesh_native::cached_authorizations,
    runtime::{proxy::ProxyStatus, tailscale_status::TailscaleStatusEvent, AppRuntime},
};
use polaris_slint_desktop_surface::ApplicationPage;
use std::collections::BTreeMap;
use tokio::{runtime::Handle, sync::oneshot};

type Auth = BTreeMap<String, bool>;

#[derive(Clone, PartialEq, Eq)]
struct Context {
    revision: u64,
    generation: u64,
    running: bool,
    #[cfg(target_os = "ios")]
    observed: Option<polaris_ios_services::ObservedSessionReceipt>,
}

#[derive(Default)]
struct Readback {
    cached: Auth,
    #[cfg(target_os = "ios")]
    observed: Auth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Badge {
    Live(bool),
    Cached(bool),
    Unknown,
}

#[derive(Default)]
pub(super) struct TailnetBadges {
    interactive: Vec<String>,
    context: Option<Context>,
    request: Option<(Context, oneshot::Receiver<Readback>)>,
    readback: Readback,
    managed: Auth,
    badges: BTreeMap<String, Badge>,
}

impl TailnetBadges {
    pub(super) fn bind_saved(&mut self, saved: &serde_json::Value) {
        self.clear();
        self.interactive = saved["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row["protocol"] == "tailscale"
                    && row["tailscaleSettings"]["authKey"]
                        .as_str()
                        .is_none_or(|key| key.trim().is_empty())
            })
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
    }

    pub(super) fn clear(&mut self) {
        self.context = None;
        self.managed.clear();
        self.readback = Readback::default();
        self.badges.clear();
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        state: &AppRuntime,
        status: &ProxyStatus,
        revision: u64,
    ) -> bool {
        if ui.get_page() != ApplicationPage::Nodes
            || ui.get_privacy_covered()
            || ui.get_mesh_editor_open()
            || ui.get_node_identity_conflicted()
            || self.interactive.is_empty()
            || state.config().saved_revision() != revision
        {
            let changed = !self.badges.is_empty();
            self.clear();
            return changed;
        }
        let ready = !status.starting && !status.lifecycle_busy;
        let context = Context {
            revision,
            generation: status.main_generation,
            running: status.running && ready,
            #[cfg(target_os = "ios")]
            observed: (!status.running && ready)
                .then(|| {
                    state
                        .proxy()
                        .observed_ios_tailnet_owner(status.main_generation)
                })
                .flatten(),
        };
        let new_context = self.context.as_ref() != Some(&context);
        if new_context {
            self.context = Some(context.clone());
            self.managed.clear();
            self.readback = Readback::default();
        }
        let mut read_needed = new_context;
        if let Some((requested, receiver)) = self.request.as_mut() {
            match receiver.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {}
                result => {
                    read_needed = *requested != context;
                    if *requested == context {
                        self.readback = result.unwrap_or_default();
                    }
                    self.request = None;
                }
            }
        }
        if read_needed && self.request.is_none() {
            let (send, receiver) = oneshot::channel();
            self.request = Some((context.clone(), receiver));
            let owner = owner.clone();
            let ids = self.interactive.clone();
            let expected = context.clone();
            executor.spawn(async move {
                let _ = send.send(read_history(owner, expected, ids).await);
            });
        }
        if context.running {
            let live = state
                .proxy()
                .with_idle_core_generation(context.generation, || {
                    self.interactive
                        .iter()
                        .filter_map(|id| {
                            let frame = state.mesh().ts_status_event(id)?;
                            definitive(&frame).map(|authorized| (id.clone(), authorized))
                        })
                        .collect::<Auth>()
                });
            if let Some(live) = live {
                self.managed.extend(live);
            } else {
                self.managed.clear();
            }
        } else {
            self.managed.clear();
        }
        let next = self
            .interactive
            .iter()
            .map(|id| {
                let live = self.managed.get(id).copied();
                #[cfg(target_os = "ios")]
                let live = live.or_else(|| self.readback.observed.get(id).copied());
                (
                    id.clone(),
                    project(live, self.readback.cached.get(id).copied()),
                )
            })
            .collect();
        if self.badges == next {
            return false;
        }
        self.badges = next;
        true
    }

    pub(super) fn label(&self, id: &str, lang: Lang) -> (String, bool) {
        let Some(badge) = self.badges.get(id) else {
            return (String::new(), false);
        };
        let (prefix, authorized) = match *badge {
            Badge::Live(authorized) => (words(lang, "nodes", "meshInfoRuntime"), authorized),
            Badge::Cached(authorized) => (words(lang, "nodes", "meshInfoStale"), authorized),
            Badge::Unknown => return (words(lang, "common", "unknown").into(), false),
        };
        let status = words(
            lang,
            "ts",
            if authorized {
                "authorizationComplete"
            } else {
                "signIn"
            },
        );
        (format!("{prefix} · {status}"), *badge == Badge::Live(true))
    }
}

fn project(live: Option<bool>, cached: Option<bool>) -> Badge {
    live.map(Badge::Live)
        .or_else(|| cached.map(Badge::Cached))
        .unwrap_or(Badge::Unknown)
}

fn definitive(frame: &TailscaleStatusEvent) -> Option<bool> {
    if frame.logged_in {
        Some(true)
    } else {
        (frame.expired
            || matches!(
                frame.backend_state.as_str(),
                "NeedsLogin" | "NeedsMachineAuth"
            ))
        .then_some(false)
    }
}

async fn read_history(owner: Owner, context: Context, ids: Vec<String>) -> Readback {
    use crate::slint_host::view::runtime;
    #[cfg(target_os = "ios")]
    let observed = if let Some(expected) = context.observed.as_ref() {
        let state = runtime(&owner);
        let snapshot = state.proxy().tailscale_status_snapshot().await;
        if snapshot.connected
            && snapshot.observed_main_generation == Some(context.generation)
            && snapshot.observed_config_digest.is_some()
            && state.config().saved_revision() == context.revision
            && state
                .proxy()
                .observed_ios_tailnet_owner(context.generation)
                .as_ref()
                == Some(expected)
        {
            snapshot
                .statuses
                .iter()
                .filter(|event| ids.contains(&event.server_id))
                .filter_map(|event| definitive(event).map(|value| (event.server_id.clone(), value)))
                .collect()
        } else {
            Auth::default()
        }
    } else {
        Auth::default()
    };
    let cached = tokio::task::spawn_blocking(move || {
        cached_authorizations(&runtime(&owner), context.revision, &ids)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    Readback {
        cached,
        #[cfg(target_os = "ios")]
        observed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_negative_takes_priority_and_history_stays_distinct() {
        assert_eq!(project(Some(false), Some(true)), Badge::Live(false));
        assert_eq!(project(None, Some(true)), Badge::Cached(true));
        assert_eq!(project(None, Some(false)), Badge::Cached(false));
        assert_eq!(project(None, None), Badge::Unknown);
    }
}
