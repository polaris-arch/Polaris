use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use polaris_config_engine::builder::endpoint_routes::{
    tailnet_rule_file_base, TAILNET_RULES_DIR_NAME,
};
use polaris_config_engine::builder::GenerateConfigDeps;
use polaris_config_engine::singbox::SingBoxConfig;
use polaris_config_engine::user_config::server_config::Protocol;
use polaris_config_engine::user_config::UserConfig;
use serde_json::Value;

const GENERATIONS_DIR: &str = "android-rule-generations";
const CUSTOM_RULES_DIR: &str = "custom-rules";
const MAX_SAVED_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

pub(super) struct AndroidRuleAssets {
    directory: PathBuf,
    pub(super) custom: PathBuf,
    pub(super) tailnet: PathBuf,
    tailnet_history: BTreeSet<PathBuf>,
    dispatched: bool,
}

/// The candidate owns a newly created source until it sends Apply. Once sent,
/// keep the source until the transaction is proven unapplied.
pub(super) struct AndroidHotTailnetSource {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    directory: fs::Metadata,
    file: fs::File,
    submitted: AtomicBool,
}

impl AndroidHotTailnetSource {
    pub(super) fn submitted(&self) {
        self.submitted.store(true, Ordering::Relaxed);
    }

    pub(super) fn remove_unapplied(&self) {
        self.submitted.store(true, Ordering::Relaxed);
        #[cfg(unix)]
        {
            let same = |original: &fs::Metadata, current: &fs::Metadata| {
                use std::os::unix::fs::MetadataExt;
                (original.dev(), original.ino()) == (current.dev(), current.ino())
            };
            let unchanged = self
                .path
                .parent()
                .and_then(|dir| fs::symlink_metadata(dir).ok())
                .is_some_and(|dir| dir.is_dir() && same(&self.directory, &dir))
                && self.file.metadata().is_ok_and(|original| {
                    fs::symlink_metadata(&self.path)
                        .is_ok_and(|current| current.is_file() && same(&original, &current))
                });
            if unchanged {
                if let Err(error) = fs::remove_file(&self.path) {
                    log::warn!("could not remove unpublished Android tailnet source: {error}");
                }
            }
        }
    }
}

impl Drop for AndroidHotTailnetSource {
    fn drop(&mut self) {
        if !*self.submitted.get_mut() {
            self.remove_unapplied();
        }
    }
}

impl AndroidRuleAssets {
    /// The caller holds the exclusive, unlaunched Android main reservation.
    pub(super) fn new(config_dir: &Path, saved: &Path, run_id: &str) -> io::Result<Self> {
        if !valid_run_id(OsStr::new(run_id)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Android generation",
            ));
        }
        let generations = config_dir.join(GENERATIONS_DIR);
        let mkdir = fs::DirBuilder::new();
        #[cfg(unix)]
        let mkdir = {
            use std::os::unix::fs::DirBuilderExt;
            let mut mkdir = mkdir;
            mkdir.mode(0o700);
            mkdir
        };
        match mkdir.create(&generations) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&generations)?.is_dir() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
        let directory = generations.join(run_id);
        mkdir.create(&directory)?;
        let tailnet_history = saved_rule_sources(saved, &generations)
            .map(|sources| sources.tailnet_files)
            .unwrap_or_default();
        Ok(Self {
            custom: directory.join(CUSTOM_RULES_DIR),
            tailnet: directory.join(TAILNET_RULES_DIR_NAME),
            directory,
            tailnet_history,
            dispatched: false,
        })
    }

    pub(super) fn tailnet_history_file(&self, name: &str) -> Option<PathBuf> {
        let directory = self.tailnet_history.first()?.parent()?;
        let file = self.tailnet_history.get(&directory.join(name))?;
        (real_directory(directory)
            && directory.parent().is_some_and(real_directory)
            && fs::symlink_metadata(file).is_ok_and(|entry| entry.is_file()))
        .then(|| file.clone())
    }

    /// Called under generation publication for a source absent from the active graph.
    pub(super) fn stage_hot_tailnet_source(
        config_dir: &Path,
        run_id: &str,
        deps: &GenerateConfigDeps,
        candidate: &UserConfig,
        active: &SingBoxConfig,
        endpoint_tag: &str,
        replaces_drained_source: bool,
    ) -> Result<Option<AndroidHotTailnetSource>, String> {
        let ids = super::ProxyRuntime::endpoint_tag_to_id(candidate);
        let Some(server) = ids.get(endpoint_tag).and_then(|id| {
            candidate
                .servers
                .iter()
                .find(|server| &server.id == id && server.protocol == Protocol::Tailscale)
        }) else {
            return Ok(None);
        };
        let tag = tailnet_rule_file_base(&server.id);
        if active
            .route
            .as_ref()
            .and_then(|route| route.rule_set.as_deref())
            .is_some_and(|sets| {
                sets.iter()
                    .any(|set| set.tag == tag && set.type_field == "local")
            })
        {
            return Ok(None);
        }
        let generations = config_dir.join(GENERATIONS_DIR);
        if !valid_run_id(OsStr::new(run_id)) {
            return Err("invalid Android tailnet rule generation".into());
        }
        let run = generations.join(run_id);
        let tailnet_dir = run.join(TAILNET_RULES_DIR_NAME);
        if tailnet_dir != Path::new(&deps.tailnet_rules_dir)
            || !real_directory(&generations)
            || !real_directory(&run)
        {
            return Err("invalid Android tailnet rule generation".into());
        }
        let hosts = deps
            .observed_tailnet_addresses
            .get(&server.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let content = super::tailnet_rules::canonical_content(server, hosts)?;
        let mkdir = fs::DirBuilder::new();
        let mut open = fs::OpenOptions::new();
        #[cfg(unix)]
        let mkdir = {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            let mut mkdir = mkdir;
            mkdir.mode(0o700);
            open.mode(0o600);
            mkdir
        };
        let created_dir = match mkdir.create(&tailnet_dir) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error.to_string()),
        };
        let directory = fs::symlink_metadata(&tailnet_dir).map_err(|error| error.to_string())?;
        if !directory.is_dir() {
            return Err("invalid Android tailnet rule directory".into());
        }
        let path = tailnet_dir.join(format!("{tag}.json"));
        if replaces_drained_source {
            // The exact writer retired, and the live graph no longer references
            // this file. A newly added writer must use the new saved policy.
            match fs::symlink_metadata(&path) {
                Ok(entry) if entry.is_file() => {
                    fs::remove_file(&path).map_err(|error| error.to_string())?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                _ => return Err("invalid retired Android tailnet rule source".into()),
            }
        }
        let file = open
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| error.to_string())?;
        let mut source = AndroidHotTailnetSource {
            #[cfg(unix)]
            path,
            #[cfg(unix)]
            directory,
            file,
            submitted: AtomicBool::new(false),
        };
        source
            .file
            .write_all(content.as_bytes())
            .and_then(|()| source.file.sync_all())
            .map_err(|error| error.to_string())?;
        polaris_store::fs::sync_parent_after_publish(&tailnet_dir)
            .map_err(|error| error.to_string())?;
        if created_dir {
            polaris_store::fs::sync_parent_after_publish(&run)
                .map_err(|error| error.to_string())?;
        }
        Ok(Some(source))
    }

    pub(super) fn sync_directories(&self) -> io::Result<()> {
        // Atomic file writes sync their own directories. Make the new ancestors
        // durable before the Kotlin owner publishes JSON that refers to them.
        #[cfg(unix)]
        for directory in self.directory.ancestors().take(3) {
            fs::File::open(directory)?.sync_all()?;
        }
        Ok(())
    }

    pub(super) fn set_dispatched(&mut self, dispatched: bool) {
        self.dispatched = dispatched;
    }

    /// Call only after the exact Android Ready receipt; uncertain JSON retains all.
    pub(super) fn reclaim_retired(&self, saved: &Path) -> io::Result<()> {
        let generations = self
            .directory
            .parent()
            .expect("rule generation has a parent");
        if !fs::symlink_metadata(generations)?.is_dir() {
            return Ok(());
        }
        let Some(sources) = saved_rule_sources(saved, generations) else {
            return Ok(());
        };
        for entry in fs::read_dir(generations)? {
            let entry = entry?;
            let name = entry.file_name();
            if self.directory.file_name() != Some(name.as_os_str())
                && valid_run_id(&name)
                && !sources.generations.contains(&name)
                && entry.file_type()?.is_dir()
            {
                // remove_dir_all does not follow symlinks. This direct child
                // was created in the private generation directory namespace.
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }
}

impl Drop for AndroidRuleAssets {
    fn drop(&mut self) {
        if !self.dispatched
            && self.directory.parent().is_some_and(real_directory)
            && real_directory(&self.directory)
        {
            // This exact directory was created exclusively for a request that
            // never reached native launch. The bridge preparation is still held.
            if let Err(error) = fs::remove_dir_all(&self.directory) {
                log::warn!("Android 未启动的规则目录清理失败：{error}");
            }
        }
    }
}

fn real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
}

fn valid_run_id(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("legacy-"))
        .is_some_and(|suffix| {
            suffix.len() == 24
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
}

#[derive(Default)]
struct SavedRuleSources {
    generations: BTreeSet<OsString>,
    tailnet_files: BTreeSet<PathBuf>,
}

fn saved_rule_sources(saved: &Path, generations: &Path) -> Option<SavedRuleSources> {
    let legacy_tailnet = generations.parent()?.join(TAILNET_RULES_DIR_NAME);
    let metadata = fs::symlink_metadata(saved).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SAVED_CONFIG_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(saved)
        .ok()?
        .take(MAX_SAVED_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SAVED_CONFIG_BYTES {
        return None;
    }
    let config: Value = serde_json::from_slice(&bytes).ok()?;
    let mut sources = SavedRuleSources::default();
    let Some(route) = config.as_object()?.get("route") else {
        return Some(sources);
    };
    let Some(rule_sets) = route.as_object()?.get("rule_set") else {
        return Some(sources);
    };
    for set in rule_sets.as_array()? {
        if set.as_object()?.get("type")?.as_str()? != "local" {
            continue;
        }
        let path = Path::new(set.get("path")?.as_str()?);
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        let Ok(relative) = path.strip_prefix(generations) else {
            if path.parent() == Some(legacy_tailnet.as_path()) {
                sources.tailnet_files.insert(path.to_path_buf());
            }
            continue;
        };
        let mut parts = relative.components();
        let (
            Some(Component::Normal(id)),
            Some(Component::Normal(kind)),
            Some(Component::Normal(_)),
            None,
        ) = (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        if !valid_run_id(id) || (kind != CUSTOM_RULES_DIR && kind != TAILNET_RULES_DIR_NAME) {
            return None;
        }
        sources.generations.insert(id.to_owned());
        if kind == TAILNET_RULES_DIR_NAME {
            sources.tailnet_files.insert(path.to_path_buf());
        }
    }
    // Current runtime JSON can name many Tailnet files, all from one directory.
    let mut tailnet = sources.tailnet_files.iter();
    if let Some(first) = tailnet.next() {
        if tailnet.any(|file| file.parent() != first.parent()) {
            return None;
        }
    }
    Some(sources)
}
