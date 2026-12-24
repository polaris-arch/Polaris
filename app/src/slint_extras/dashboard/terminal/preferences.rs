//! Dashboard-local preferences. Remote origins have only a window-owned store.
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

use polaris_store::{ConfigFs, StdFs};
use serde::{Deserialize, Serialize};

use super::{
    super::{overview::Layout, panel_appearance::PanelAppearance, remote, ConnectionPreferences},
    theme::{self, CustomTheme},
    valid_option,
};

const FILE: &str = ".dashboard-terminal.json";
const MAX_LOGINS: usize = 64;
const MAX_FILE_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Identity {
    pub endpoint: String,
    pub self_id: String,
    pub peer_id: String,
    pub address: IpAddr,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Login {
    pub username: String,
    pub terminal: String,
}

impl Login {
    fn valid(&self) -> bool {
        valid_option(&self.username, 128) && valid_option(&self.terminal, 64)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct Style {
    pub font: String,
    pub size: u8,
    pub key_bar: bool,
    pub light: CustomTheme,
    pub dark: CustomTheme,
    #[serde(default)]
    pub light_name: Option<String>,
    #[serde(default)]
    pub dark_name: Option<String>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font: String::new(),
            size: 13,
            key_bar: false,
            light: CustomTheme::default(),
            dark: CustomTheme::default(),
            light_name: None,
            dark_name: None,
        }
    }
}

impl Style {
    pub(crate) fn validated(
        font: &str,
        size: i32,
        key_bar: bool,
        light: &str,
        dark: &str,
    ) -> Option<Self> {
        let font = font.trim();
        if font.len() > 128 || font.chars().any(char::is_control) || !(8..=32).contains(&size) {
            return None;
        }
        Some(Self {
            font: font.to_owned(),
            size: size as u8,
            key_bar,
            light: CustomTheme::validated(light)?,
            dark: CustomTheme::validated(dark)?,
            light_name: None,
            dark_name: None,
        })
    }

    fn custom_theme(&self, dark: bool) -> &CustomTheme {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }

    pub(crate) fn theme_name(&self, dark: bool) -> &str {
        let saved = if dark {
            &self.dark_name
        } else {
            &self.light_name
        };
        if let Some(name) = saved
            .as_deref()
            .filter(|name| name.is_empty() || theme::preset(name, dark).is_some())
        {
            return name;
        }
        if self.custom_theme(dark) == &CustomTheme::default() {
            theme::default_name(dark)
        } else {
            ""
        }
    }

    pub(crate) fn paint(&self, dark: bool) -> theme::Paint {
        theme::preset(self.theme_name(dark), dark)
            .map(theme::Preset::paint)
            .unwrap_or_else(|| self.custom_theme(dark).paint(dark))
    }

    pub(crate) fn set_theme_indices(&mut self, light: i32, dark: i32) -> Option<()> {
        let find = |index, dark| match index {
            0 => Some(String::new()),
            index => {
                let offset = usize::try_from(index).ok()?.checked_sub(1)?;
                theme::presets(dark)
                    .nth(offset)
                    .map(|preset| preset.name().to_owned())
            }
        };
        let light = find(light, false)?;
        let dark = find(dark, true)?;
        self.light_name = Some(light);
        self.dark_name = Some(dark);
        Some(())
    }
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct Saved {
    local: Vec<(Identity, Login)>,
    style: Style,
    panel: PanelAppearance,
    connections: ConnectionPreferences,
    overview: Layout,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

pub(crate) struct Preferences {
    path: Option<PathBuf>,
    value: Mutex<Saved>,
}

impl Preferences {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        let path = dir.map(|dir| dir.join(FILE));
        let value = path
            .as_ref()
            .and_then(|path| {
                let metadata = std::fs::symlink_metadata(path).ok()?;
                if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
                    return None;
                }
                let text = std::fs::read_to_string(path).ok()?;
                serde_json::from_str::<Saved>(&text).ok()
            })
            .map(|mut saved| {
                saved.local.retain(|(id, login)| {
                    login.valid()
                        && !id.self_id.is_empty()
                        && !id.endpoint.is_empty()
                        && !id.peer_id.is_empty()
                });
                saved.local.truncate(MAX_LOGINS);
                let mut style = Style::validated(
                    &saved.style.font,
                    saved.style.size.into(),
                    saved.style.key_bar,
                    &saved.style.light.editor(),
                    &saved.style.dark.editor(),
                )
                .unwrap_or_default();
                style.light_name = saved
                    .style
                    .light_name
                    .filter(|name| name.is_empty() || theme::preset(name, false).is_some());
                style.dark_name = saved
                    .style
                    .dark_name
                    .filter(|name| name.is_empty() || theme::preset(name, true).is_some());
                saved.style = style;
                saved.panel.sanitize();
                saved
            })
            .unwrap_or_default();
        Self {
            path,
            value: Mutex::new(value),
        }
    }

    pub(crate) fn login(&self, identity: &Identity) -> Option<Login> {
        self.value
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .local
            .iter()
            .find(|(key, _)| key == identity)
            .map(|(_, login)| login.clone())
    }

    pub(crate) fn remember(&self, identity: &Identity, login: Option<Login>) -> bool {
        self.update(|saved| {
            if saved
                .local
                .iter()
                .find(|(key, _)| key == identity)
                .map(|(_, current)| current)
                == login.as_ref()
            {
                return;
            }
            saved.local.retain(|(key, _)| key != identity);
            if let Some(login) = login.filter(Login::valid) {
                saved.local.insert(0, (identity.clone(), login));
                saved.local.truncate(MAX_LOGINS);
            }
        })
    }

    pub(crate) fn style(&self) -> Style {
        self.value
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .style
            .clone()
    }

    pub(crate) fn set_style(&self, style: Style) -> bool {
        self.update(|saved| saved.style = style)
    }

    pub(in crate::slint_extras::dashboard) fn panel(&self) -> PanelAppearance {
        self.value
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .panel
            .clone()
    }

    pub(in crate::slint_extras::dashboard) fn set_panel(&self, panel: PanelAppearance) -> bool {
        self.update(|saved| saved.panel = panel)
    }

    pub(in crate::slint_extras::dashboard) fn connections(&self) -> ConnectionPreferences {
        self.value
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .connections
    }

    pub(in crate::slint_extras::dashboard) fn set_connections(
        &self,
        connections: ConnectionPreferences,
    ) -> bool {
        self.update(|saved| saved.connections = connections)
    }

    pub(in crate::slint_extras::dashboard) fn overview(&self) -> Layout {
        self.value
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .overview
            .clone()
    }

    pub(in crate::slint_extras::dashboard) fn update_overview(
        &self,
        change: impl FnOnce(&mut Layout),
    ) -> bool {
        self.update(|saved| change(&mut saved.overview))
    }

    pub(crate) fn reset(&self) -> bool {
        let Some(path) = &self.path else { return false };
        let mut value = self.value.lock().unwrap_or_else(|error| error.into_inner());
        if value.panel != PanelAppearance::default()
            || value.connections != ConnectionPreferences::default()
            || value.overview != Layout::default()
            || !value.extra.is_empty()
        {
            let next = Saved {
                panel: value.panel.clone(),
                connections: value.connections,
                overview: value.overview.clone(),
                extra: value.extra.clone(),
                ..Saved::default()
            };
            return Self::persist(path, &mut value, next);
        }
        if matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
            || StdFs.remove(path).is_ok()
        {
            *value = Saved::default();
            true
        } else {
            false
        }
    }

    fn update(&self, change: impl FnOnce(&mut Saved)) -> bool {
        let Some(path) = &self.path else { return false };
        let mut value = self.value.lock().unwrap_or_else(|error| error.into_inner());
        let mut next = value.clone();
        change(&mut next);
        Self::persist(path, &mut value, next)
    }

    fn persist(path: &std::path::Path, value: &mut Saved, next: Saved) -> bool {
        if *value == next {
            return true;
        }
        let Ok(content) = serde_json::to_string(&next) else {
            return false;
        };
        if content.len() > MAX_FILE_BYTES || StdFs.write_atomic(path, &content).is_err() {
            return false;
        }
        *value = next;
        true
    }
}

#[derive(Default)]
pub(crate) struct RemoteLogins(Vec<(Weak<remote::Server>, Identity, Login)>);

impl RemoteLogins {
    pub(crate) fn login(&self, server: &Arc<remote::Server>, key: &Identity) -> Option<Login> {
        let server = Arc::downgrade(server);
        self.0
            .iter()
            .find(|(owner, identity, _)| owner.ptr_eq(&server) && identity == key)
            .map(|(_, _, login)| login.clone())
    }

    pub(crate) fn remember(
        &mut self,
        server: &Arc<remote::Server>,
        key: &Identity,
        value: Option<Login>,
    ) {
        let server = Arc::downgrade(server);
        self.0.retain(|(owner, identity, _)| {
            owner.strong_count() != 0 && !(owner.ptr_eq(&server) && identity == key)
        });
        if let Some(value) = value.filter(Login::valid) {
            self.0.insert(0, (server, key.clone(), value));
            self.0.truncate(MAX_LOGINS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> Identity {
        Identity {
            endpoint: "tailscale/saved-local-node".into(),
            self_id: name.into(),
            peer_id: "peer-stable-id".into(),
            address: "100.64.0.5".parse().unwrap(),
        }
    }

    fn login() -> Login {
        Login {
            username: "operator".into(),
            terminal: "xterm-256color".into(),
        }
    }

    #[test]
    fn persists_only_confirmed_local_options_and_reset_clears_them() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_owned();
        let preferred = identity("self-id-a");
        let unmatched = identity("self-id-b");
        let style = Style::validated("monospace", 16, true, "", "").unwrap();
        let first = Preferences::new(Some(path.clone()));
        assert!(first.remember(&preferred, Some(login())));
        assert!(first.set_style(style.clone()));

        let second = Preferences::new(Some(path.clone()));
        assert_eq!(second.login(&preferred), Some(login()));
        assert_eq!(second.login(&unmatched), None);
        assert_eq!(second.style(), style);
        assert!(second.remember(&preferred, None));
        assert_eq!(Preferences::new(Some(path.clone())).login(&preferred), None);
        assert!(second.reset());
        assert_eq!(
            Preferences::new(Some(path.clone())).style(),
            Style::default()
        );
        assert!(!path.join(FILE).exists());
    }

    #[test]
    fn resetting_the_terminal_preserves_the_independent_panel_preferences() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_owned();
        let owner = Preferences::new(Some(path.clone()));
        let mut panel = PanelAppearance::default();
        panel.set_mode(2).unwrap();
        panel.set_language(4).unwrap();
        panel.set_custom("#abc").unwrap();
        assert!(owner.set_panel(panel.clone()));
        let connections =
            serde_json::from_str::<ConnectionPreferences>(r#"{"scope":"closed","order":"total"}"#)
                .unwrap();
        assert!(owner.set_connections(connections));
        let saved = path.join(FILE);
        let mut contents: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
        contents["futureOption"] = serde_json::json!({ "kept": true });
        std::fs::write(&saved, contents.to_string()).unwrap();
        let owner = Preferences::new(Some(path.clone()));
        let layout: Layout = serde_json::from_value(serde_json::json!({
            "order": ["upload", "connections", "download", "status", "mode"],
            "hidden": ["connections"]
        }))
        .unwrap();
        assert!(owner.update_overview(|current| *current = layout.clone()));
        assert!(owner.remember(&identity("local-node"), Some(login())));
        assert!(owner.set_style(Style::validated("monospace", 16, true, "", "").unwrap()));
        assert!(owner.reset());

        let fresh = Preferences::new(Some(path));
        assert!(fresh.panel() == panel);
        assert!(fresh.connections() == connections);
        assert_eq!(fresh.connections().scope.index(), 1);
        assert_eq!(fresh.connections().order.index(), 1);
        assert_eq!(fresh.overview(), layout);
        assert!(fresh.login(&identity("local-node")).is_none());
        assert_eq!(fresh.style(), Style::default());
        let contents: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(saved).unwrap()).unwrap();
        assert_eq!(contents["futureOption"]["kept"], true);
    }

    #[test]
    fn preserves_selected_named_palettes_and_existing_custom_preferences() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_owned();
        let mut style =
            Style::validated("monospace", 13, false, r##"{"cursor":"#123456"}"##, "").unwrap();
        assert_eq!(style.paint(false).cursor, 0x123456);
        let amber = theme::presets(true)
            .position(|preset| preset.name() == "0x96f")
            .unwrap();
        let light = theme::presets(false)
            .position(|preset| preset.name() == "Alabaster")
            .unwrap();
        assert!(style
            .set_theme_indices(light as i32 + 1, amber as i32 + 1)
            .is_some());
        assert!(style.set_theme_indices(-1, amber as i32 + 1).is_none());
        assert!(Preferences::new(Some(path.clone())).set_style(style));
        let reloaded = Preferences::new(Some(path));
        let mut style = reloaded.style();
        assert_eq!(style.theme_name(false), "Alabaster");
        assert_eq!(style.theme_name(true), "0x96f");
        assert_eq!(style.paint(false).cursor, 0x007acc);
        assert_eq!(style.paint(true).background, 0x262427);
        assert!(style.set_theme_indices(0, amber as i32 + 1).is_some());
        assert_eq!(style.paint(false).cursor, 0x123456);
    }

    #[test]
    fn remote_options_do_not_follow_a_replaced_server_record() {
        fn remote_server() -> Arc<remote::Server> {
            Arc::new(remote::Server {
                id: 8,
                name: String::new(),
                target: remote::Target::parse("https://example.test/api", "").unwrap(),
            })
        }

        let first = remote_server();
        let replacement = remote_server();
        let key = identity("self-id-a");
        let mut logins = RemoteLogins::default();
        logins.remember(&first, &key, Some(login()));
        assert_eq!(logins.login(&first, &key), Some(login()));
        assert_eq!(logins.login(&first, &identity("self-id-b")), None);
        assert_eq!(logins.login(&replacement, &key), None);
    }
}
