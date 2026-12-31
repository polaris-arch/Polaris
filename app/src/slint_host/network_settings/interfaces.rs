use tokio::{runtime::Handle, sync::oneshot};

use super::{choice_row, replace, words, Feedback, Field, Lang, NetworkSettingGroup, Row, Value};
use crate::commands::system::{list_network_interfaces, NetworkInterfaceInfo};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    visit: u64,
    network: Option<u64>,
}

type Read = Result<Vec<NetworkInterfaceInfo>, String>;

#[derive(Default)]
pub(super) struct View {
    visit: u64,
    requested: Option<Scope>,
    pending: Option<(Scope, oneshot::Receiver<Read>)>,
    read: Option<Read>,
}

impl View {
    pub(super) fn leave(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.pending = None;
        if self.read.as_ref().is_some_and(Result::is_err) {
            self.read = None;
        }
    }

    pub(super) fn refresh(&mut self, network: Option<u64>, executor: &Handle) -> bool {
        let scope = Scope {
            visit: self.visit,
            network,
        };
        let mut changed = false;
        // Revalidate on every visit, but don't blank a settled selection on
        // the same network. An unknown or changed network has no such proof.
        if self.requested != Some(scope)
            && (network.is_none() || self.requested.and_then(|s| s.network) != network)
        {
            changed = self.read.take().is_some();
        }
        if let Some((requested, receiver)) = self.pending.as_mut() {
            match receiver.try_recv() {
                Ok(read) if *requested == scope => {
                    self.read = Some(read);
                    changed = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => return changed,
                Err(oneshot::error::TryRecvError::Closed) if *requested == scope => {
                    self.read = Some(Err("network_interface_list_failed".into()));
                    changed = true;
                }
                _ => {}
            }
            self.pending = None;
        }
        if self.requested != Some(scope) {
            let (publish, receiver) = oneshot::channel();
            self.pending = Some((scope, receiver));
            self.requested = Some(scope);
            executor.spawn(async move {
                let _ = publish.send(list_network_interfaces().await);
            });
        }
        changed
    }

    fn options(&self, lang: Lang) -> Vec<(String, String)> {
        let available = self.read.as_ref().and_then(|read| read.as_ref().ok());
        let available = available
            .into_iter()
            .flatten()
            .filter(|entry| entry.is_up)
            .cloned()
            .collect::<Vec<_>>();
        let mut options = crate::slint_host::node_editor::interface_options(
            &available,
            text(lang, "interfaceAuto"),
        );
        for (name, label) in &mut options {
            if !name.is_empty() && name != label {
                *label = format!("{label} · \u{2066}{name}\u{2069}");
            }
        }
        options
    }

    pub(super) fn resolve(
        &self,
        network: Option<u64>,
        lang: Lang,
        selection: &str,
    ) -> Option<String> {
        if self.requested
            != Some(Scope {
                visit: self.visit,
                network,
            })
        {
            return None;
        }
        self.options(lang)
            .into_iter()
            .nth(selection.parse().ok()?)
            .map(|(name, _)| name)
    }

    pub(super) fn group(&self, lang: Lang, saved: &Value) -> NetworkSettingGroup {
        let options = self.options(lang);
        let labels = options
            .iter()
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>();
        let row = |field: Field, key: &str, title: &str, description: &str| {
            let name = saved["networkInterfaces"][key]
                .as_str()
                .unwrap_or_default()
                .trim();
            let index = options.iter().position(|(value, _)| value == name);
            let (title, description) = (text(lang, title), text(lang, description));
            #[cfg(mobile)]
            if self.read.is_none() {
                return super::pending_choice(
                    field,
                    title,
                    description,
                    index.map_or(name, |i| labels[i]),
                );
            }
            let row = choice_row(
                field,
                title,
                description,
                index.map_or(-1, |index| index as i32),
                &labels,
                self.read.is_some(),
            );
            let notice = match &self.read {
                Some(Ok(entries)) if index.is_none() => {
                    match entries.iter().find(|entry| entry.name == name) {
                        Some(entry) => format!("{} · {}", entry.name, text(lang, "interfaceDown")),
                        None => text(lang, "interfaceUnavailable").replace("{{name}}", name),
                    }
                }
                Some(Err(_)) if name.is_empty() => text(lang, "interfaceListFailed").to_owned(),
                Some(Err(_)) => format!("{name} · {}", text(lang, "interfaceListFailed")),
                None if index.is_none() => name.to_owned(),
                _ => String::new(),
            };
            Row {
                notice: notice.into(),
                ..row
            }
        };
        super::group(
            text(lang, "interfaceBlock"),
            vec![
                row(
                    Field::DirectInterface,
                    "direct",
                    "directInterface",
                    "directInterfaceDesc",
                ),
                row(
                    Field::ProxyInterface,
                    "proxy",
                    "proxyInterface",
                    "proxyInterfaceDesc",
                ),
            ],
        )
    }
}

pub(super) fn set_preference(
    config: &mut Value,
    field: Field,
    name: &str,
) -> Result<bool, Feedback> {
    let key = match field {
        Field::DirectInterface => "direct",
        Field::ProxyInterface => "proxy",
        _ => return Err(Feedback::Invalid(field)),
    };
    let current = &config["networkInterfaces"];
    if name.is_empty() && current.get(key).is_none() {
        return Ok(false);
    }
    let value = (!name.is_empty()).then(|| Value::from(name));
    let changed = replace(config, &["networkInterfaces", key], value)?;
    if config["networkInterfaces"]
        .as_object()
        .is_some_and(|fields| fields.is_empty())
    {
        replace(config, &["networkInterfaces"], None)?;
    }
    Ok(changed)
}

fn text(lang: Lang, key: &str) -> &'static str {
    words(lang, &["settings", "network", key])
}
