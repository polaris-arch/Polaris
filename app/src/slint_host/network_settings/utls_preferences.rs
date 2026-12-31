use super::{choice_row, words, AppRuntime, Field, Lang, Row, Value};

#[derive(Clone, Copy)]
struct Inventory<'a> {
    enabled: bool,
    profiles: &'a [(String, String)],
}

#[cfg(mobile)]
use crate::slint_host::view::Owner;
#[cfg(mobile)]
use tokio::{runtime::Handle, sync::oneshot};

#[cfg(mobile)]
#[derive(Clone, PartialEq, Eq)]
struct Scope {
    visit: u64,
    generation: u64,
    ready: Option<u64>,
    #[cfg(target_os = "ios")]
    observed: Option<String>,
}

#[cfg(mobile)]
impl Scope {
    fn read(owner: &AppRuntime, visit: u64) -> Self {
        let proxy = owner.proxy();
        let status = proxy.status();
        Self {
            visit,
            generation: proxy.core_generation(),
            ready: status.start_time,
            #[cfg(target_os = "ios")]
            observed: status.ios_measurement.map(|proof| proof.epoch),
        }
    }
}

#[cfg(mobile)]
struct Document {
    enabled: bool,
    profiles: Vec<(String, String)>,
}

#[derive(Default)]
pub(super) struct View {
    #[cfg(mobile)]
    visit: u64,
    #[cfg(mobile)]
    requested: Option<Scope>,
    #[cfg(mobile)]
    pending: Option<(Scope, oneshot::Receiver<Option<Document>>)>,
    #[cfg(mobile)]
    document: Option<Document>,
}

#[cfg(mobile)]
impl View {
    pub(super) fn leave(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.pending = None;
    }

    pub(super) fn refresh(&mut self, owner: &Owner, executor: &Handle) -> bool {
        let scope = Scope::read(owner, self.visit);
        let mut changed = false;
        // A new visit rechecks the profiles. Only a different running Core
        // invalidates the last complete menu before the reply arrives.
        if self.requested.as_ref().is_some_and(|last| {
            scope
                != Scope {
                    visit: self.visit,
                    ..last.clone()
                }
        }) {
            changed = self.document.take().is_some();
        }
        if let Some((requested, receiver)) = self.pending.as_mut() {
            match receiver.try_recv() {
                Ok(document) if requested == &scope => {
                    self.document = document;
                    changed = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => return changed,
                Err(oneshot::error::TryRecvError::Closed) if requested == &scope => {
                    changed = true;
                }
                _ => {}
            }
            self.pending = None;
        }
        if self.requested.as_ref() != Some(&scope) {
            let (send, receive) = oneshot::channel();
            self.requested = Some(scope.clone());
            self.pending = Some((scope.clone(), receive));
            let owner = owner.clone();
            executor.spawn(async move {
                let snapshot = owner.proxy().tls_fingerprint_capabilities().await;
                let document = if Scope::read(&owner, scope.visit) == scope
                    && snapshot.identity.is_some()
                    && snapshot.unavailable_reason.is_none()
                {
                    snapshot.document.map(|document| Document {
                        enabled: document.enabled,
                        profiles: document
                            .profiles
                            .into_iter()
                            .map(|profile| {
                                let label = if profile.selection == "profile"
                                    && !profile.template_version.is_empty()
                                {
                                    format!(
                                        "{} ({})",
                                        profile.display_name, profile.template_version
                                    )
                                } else {
                                    profile.display_name
                                };
                                (profile.id, label)
                            })
                            .collect(),
                    })
                } else {
                    None
                };
                let _ = send.send(document);
            });
            changed = true;
        }
        changed
    }

    fn inventory(&self) -> Option<Inventory<'_>> {
        self.document.as_ref().map(|document| Inventory {
            enabled: document.enabled,
            profiles: &document.profiles,
        })
    }

    fn same_runtime(&self, owner: &AppRuntime) -> bool {
        self.requested.as_ref() == Some(&Scope::read(owner, self.visit))
    }
}

impl View {
    pub(super) fn row(&self, lang: Lang, view: &Value) -> Row {
        let current = view["utlsPolicy"].as_str().unwrap_or("follow");
        let (options, mut status) = self.options(lang);
        let index = options.iter().position(|(value, _)| value == current);
        let title = words(lang, &["settings", "utls", "label"]);
        let description = words(lang, &["settings", "utls", "description"]);
        #[cfg(mobile)]
        if self.document.is_none() && self.pending.is_some() {
            return super::pending_choice(
                Field::UtlsPolicy,
                title,
                description,
                index.map_or(current, |i| options[i].1.as_str()),
            );
        }
        if index.is_none() {
            if !status.is_empty() {
                status.push(' ');
            }
            let label = match current {
                "@default" => text(lang, "savedCoreDefault"),
                "randomized" => text(lang, "savedRandomized"),
                _ => current,
            };
            status.push_str(&format!("{label} · {}", text(lang, "savedHint")));
        }
        let labels = options
            .iter()
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>();
        let row = choice_row(
            Field::UtlsPolicy,
            title,
            description,
            index.map_or(-1, |index| index as i32),
            &labels,
            true,
        );
        Row {
            notice: status.into(),
            ..row
        }
    }

    pub(super) fn resolve(&self, owner: &AppRuntime, lang: Lang, selected: &str) -> Option<String> {
        #[cfg(mobile)]
        if !self.same_runtime(owner) {
            return None;
        }
        #[cfg(desktop)]
        let _ = owner;
        self.options(lang)
            .0
            .into_iter()
            .nth(selected.parse().ok()?)
            .map(|(id, _)| id)
    }

    fn options(&self, lang: Lang) -> (Vec<(String, String)>, String) {
        #[cfg(desktop)]
        let selected = crate::runtime::core_identity::expected_tls_support().ui_profiles();
        #[cfg(desktop)]
        let profiles = selected.map(|(enabled, profiles)| {
            (
                enabled,
                profiles
                    .map(|(id, title)| (id.to_owned(), title.to_owned()))
                    .collect::<Vec<_>>(),
            )
        });
        #[cfg(desktop)]
        let inventory = profiles.as_ref().map(|(enabled, profiles)| Inventory {
            enabled: *enabled,
            profiles,
        });
        #[cfg(mobile)]
        let inventory = self.inventory();
        let status = if inventory.is_none() {
            text(lang, "unavailable")
        } else if cfg!(desktop) {
            text(lang, "selectedSupport")
        } else {
            ""
        };
        (options(lang, inventory), status.into())
    }
}

fn options(lang: Lang, inventory: Option<Inventory<'_>>) -> Vec<(String, String)> {
    let mut options = vec![(
        "follow".into(),
        words(lang, &["settings", "utls", "follow"]).into(),
    )];
    if inventory.is_none_or(|available| available.enabled) {
        options.push(("default".into(), text(lang, "default").into()));
    }
    if let Some(inventory) = inventory.filter(|available| available.enabled) {
        let mut profiles = inventory
            .profiles
            .iter()
            .filter(|(id, _)| id != "randomized")
            .map(|(id, name)| {
                (
                    id.clone(),
                    if id == "random" {
                        text(lang, "random").into()
                    } else {
                        name.clone()
                    },
                )
            })
            .collect::<Vec<_>>();
        profiles.sort_by(|a, b| {
            (a.0 != "random", a.1.to_lowercase(), &a.0).cmp(&(
                b.0 != "random",
                b.1.to_lowercase(),
                &b.0,
            ))
        });
        options.extend(profiles);
    }
    options
}

fn text(lang: Lang, key: &str) -> &'static str {
    words(lang, &["node", "utls", key])
}
