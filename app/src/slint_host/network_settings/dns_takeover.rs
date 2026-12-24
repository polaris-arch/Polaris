use tokio::{runtime::Handle, sync::oneshot};

use crate::runtime::AppRuntime;

use super::Owner;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    generation: u64,
    saved_revision: u64,
    pending_publication: u64,
    accepted: Option<bool>,
}

impl Stamp {
    fn read(runtime: &AppRuntime) -> Option<Self> {
        let proxy = runtime.proxy();
        let generation = proxy.core_generation();
        let accepted = proxy.accepted_host_dns_takeover();
        if !proxy.core_running() || accepted == Some(false) {
            return None;
        }
        Some(Self {
            generation,
            saved_revision: runtime.config().saved_revision(),
            pending_publication: proxy.slint_pending_publication(),
            accepted,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    visit: u64,
    stamp: Stamp,
}

#[derive(Default)]
pub(super) struct DnsTakeoverRead {
    visit: u64,
    displayed: Option<Request>,
    addresses: Vec<String>,
    pending: Option<(Request, oneshot::Receiver<Option<Vec<String>>>)>,
}

impl DnsTakeoverRead {
    pub(super) fn leave(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.displayed = None;
        self.addresses.clear();
    }

    pub(super) fn addresses(&self) -> &[String] {
        &self.addresses
    }

    pub(super) fn refresh(&mut self, runtime: &Owner, executor: &Handle) -> bool {
        let expected = Stamp::read(runtime).map(|stamp| Request {
            visit: self.visit,
            stamp,
        });
        let mut changed = false;
        if self.displayed.is_some_and(|old| {
            expected.is_none_or(|new| old.stamp.generation != new.stamp.generation)
        }) {
            changed = !self.addresses.is_empty();
            self.displayed = None;
            self.addresses.clear();
        }
        if let Some((request, receiver)) = self.pending.as_mut() {
            let addresses = match receiver.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Closed) => Some(Vec::new()),
                Err(oneshot::error::TryRecvError::Empty) => return changed,
            };
            if Some(*request) == expected {
                if let Some(addresses) = addresses {
                    self.displayed = Some(*request);
                    changed |= self.addresses != addresses;
                    self.addresses = addresses;
                }
            }
            self.pending = None;
        }
        if let Some(request) = expected.filter(|expected| Some(*expected) != self.displayed) {
            let (sender, receiver) = oneshot::channel();
            self.pending = Some((request, receiver));
            let runtime = runtime.clone();
            drop(executor.spawn_blocking(move || {
                // The controller may hold its lock across a system DNS operation.
                let displaced = runtime.proxy().displaced_dns_resolvers();
                let current = (Stamp::read(&runtime) == Some(request.stamp)).then_some(displaced);
                let _ = sender.send(current);
            }));
        }
        changed
    }
}
