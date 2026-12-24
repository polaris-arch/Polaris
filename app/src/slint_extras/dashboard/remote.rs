//! Dashboard-only server records. The mounted window owns this list and its
//! credentials. An active selection is an object identity, never a host/port
//! comparison with the managed Core.

mod auth;
mod connections;
mod logs;
mod reading;
mod status;
mod taildrop;
mod transport;
mod window;

use std::{sync::Arc, time::Duration};

pub(super) use auth::{Auth, Challenge};
pub(super) use connections::{Connections, Tables};
pub(super) use logs::{LogClock, LogView, Logs};
pub(super) use reading::{read, ToolsCache};
pub(super) use status::{Status, StatusFrame};
pub(super) use taildrop::Inbox as TaildropInbox;
pub(super) use transport::{Error, SshReader, SshWriter, Stream, Target};

pub(super) const LOCAL_ID: i32 = 0;
pub(super) const NEW_ID: i32 = -1;
pub(super) const CLOSED_EDITOR: i32 = -2;
const STREAM_RETRY_DELAY: Duration = Duration::from_secs(2);

pub(super) struct Server {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) target: Target,
}

impl Server {
    pub(super) fn label(&self) -> &str {
        if self.name.is_empty() {
            self.target.address()
        } else {
            self.name.as_str()
        }
    }
}

#[derive(Default)]
pub(super) struct Servers {
    entries: Vec<Arc<Server>>,
    selected: i32,
    next_id: i32,
}

impl Servers {
    pub(super) fn entries(&self) -> &[Arc<Server>] {
        &self.entries
    }

    pub(super) fn selected(&self) -> i32 {
        self.selected
    }

    pub(super) fn active(&self) -> Option<&Arc<Server>> {
        self.get(self.selected)
    }

    pub(super) fn get(&self, id: i32) -> Option<&Arc<Server>> {
        self.entries.iter().find(|server| server.id == id)
    }

    pub(super) fn select(&mut self, id: i32) -> bool {
        if self.selected == id || (id != LOCAL_ID && self.get(id).is_none()) {
            return false;
        }
        self.selected = id;
        true
    }

    pub(super) fn draft_target(
        &self,
        id: i32,
        address: &str,
        secret: &str,
        keep_secret: bool,
    ) -> Result<Target, Error> {
        let mut target = Target::parse(address, secret)?;
        if id != NEW_ID {
            let old = self.get(id).ok_or(Error::Address)?;
            if secret.is_empty()
                && keep_secret
                && !target.retain_secret_at_same_address(&old.target)
            {
                return Err(Error::Credential);
            }
        }
        Ok(target)
    }

    pub(super) fn save(&mut self, id: i32, name: &str, target: Target) -> bool {
        let name = name.trim().to_string();
        if id == NEW_ID {
            let Some(id) = self.next_id.checked_add(1) else {
                return false;
            };
            self.next_id = id;
            self.entries.push(Arc::new(Server { id, name, target }));
            return true;
        }
        let Some(entry) = self.entries.iter_mut().find(|server| server.id == id) else {
            return false;
        };
        *entry = Arc::new(Server { id, name, target });
        true
    }

    pub(super) fn delete(&mut self, id: i32) -> bool {
        let Some(index) = self.entries.iter().position(|server| server.id == id) else {
            return false;
        };
        self.entries.remove(index);
        if self.selected == id {
            self.selected = LOCAL_ID;
        }
        true
    }
}

pub(super) struct Client {
    pub(super) server: Arc<Server>,
    pub(super) http: reqwest::Client,
    pub(super) language: &'static str,
}

impl Client {
    pub(super) async fn first<R: polaris_singbox_grpc::Message + Default>(
        &self,
        method: &'static str,
        message: impl polaris_singbox_grpc::Message,
    ) -> Result<R, Error> {
        self.server
            .target
            .first(&self.http, self.language, method, message)
            .await
    }

    pub(super) async fn unary<R: polaris_singbox_grpc::Message + Default>(
        &self,
        method: &'static str,
        message: impl polaris_singbox_grpc::Message,
    ) -> Result<R, Error> {
        self.server
            .target
            .unary(&self.http, self.language, method, message)
            .await
    }

    pub(super) async fn open<R: polaris_singbox_grpc::Message + Default>(
        &self,
        method: &'static str,
        message: impl polaris_singbox_grpc::Message,
    ) -> Result<Stream<R>, Error> {
        self.server
            .target
            .open(&self.http, self.language, method, message)
            .await
    }

    pub(super) async fn acknowledge(
        &self,
        method: &'static str,
        message: impl polaris_singbox_grpc::Message,
    ) -> Result<(), ()> {
        self.unary::<polaris_singbox_grpc::daemon::Empty>(method, message)
            .await
            .map(|_| ())
            .map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_credential_epochs_within_the_same_window_and_never_reuses_an_id() {
        let mut servers = Servers::default();
        let first = Target::parse("https://first.example.test/core/", "abc").unwrap();
        assert!(servers.save(NEW_ID, "First", first));
        let second = Target::parse("second.example.test", "").unwrap();
        assert!(servers.save(NEW_ID, "", second));
        assert!(servers.select(1));
        let old = Arc::clone(servers.active().unwrap());
        assert!(servers.select(2));
        assert!(servers.select(1));
        assert!(Arc::ptr_eq(&old, servers.active().unwrap()));
        let edit = servers
            .draft_target(1, "https://first.example.test/core/", "", true)
            .unwrap();
        assert!(edit.has_secret());
        assert!(servers.save(1, "renamed", edit));
        assert!(!Arc::ptr_eq(&old, servers.active().unwrap()));
        assert_eq!(servers.active().unwrap().label(), "renamed");
        assert!(servers.delete(1));
        assert_eq!(servers.selected(), LOCAL_ID);
        assert!(!servers.select(1));
        assert!(servers.save(
            NEW_ID,
            "fresh",
            Target::parse("new.example.test", "").unwrap()
        ));
        assert_eq!(servers.entries().last().unwrap().id, 3);
        assert!(Servers::default().active().is_none());
    }

    #[test]
    fn changing_the_url_cannot_reuse_a_previous_bearer_by_accident() {
        let mut servers = Servers::default();
        let original = Target::parse("https://first.example.test/core/", "private").unwrap();
        assert!(servers.save(NEW_ID, "", original));
        assert!(matches!(
            servers.draft_target(1, "https://second.example.test/core/", "", true),
            Err(Error::Credential)
        ));
        let cleared = servers
            .draft_target(1, "https://second.example.test/core/", "", false)
            .unwrap();
        assert!(!cleared.has_secret());
        let explicit = servers
            .draft_target(1, "https://second.example.test/core/", "new", true)
            .unwrap();
        assert!(explicit.has_secret());
    }
}
