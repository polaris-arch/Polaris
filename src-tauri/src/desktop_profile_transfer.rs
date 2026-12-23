//! First launch after the desktop bundle identifier change.
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use tauri::Manager;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) mod desktop_paths;
mod startup;
pub(crate) mod startup_block;
pub(crate) use startup::{InstalledDesktopWorkspace, StartupProfileNotice};
#[cfg(feature = "slint-desktop-host")]
pub(crate) use startup::StagingDesktopWorkspace;

const OLD_ID: &str = "com.polaris.app";
const NEW_ID: &str = include_str!("../../packaging/desktop-product-identifier.txt").trim_ascii();
const CONFIG: &str = "config.json";
const PROFILE: &str = crate::runtime::uninstall::CONFIG_DIR_LEAF;
const TAKEOVER_MARKERS: &[&str] = &[
    polaris_system_integration::PROXY_MARKER_FILENAME,
    polaris_system_integration::DNS_MARKER_FILENAME,
    polaris_system_integration::LINUX_RESOLVED_MARKER_FILENAME,
];
const WINDOWS_TAILSCALE: &str = "tailscale-windows-v1";
const DIRECTORY_INCARNATION: &str = ".polaris-directory-incarnation";
const DATA_DIRS: &[&str] = &[
    "rules",
    "custom-rules",
    "rule-resource",
    "tailnet-rules",
    "icons",
    polaris_config_engine::builder::endpoints::TAILDROP_SUBDIR,
];
const DATA_FILES: &[&str] = &[
    polaris_store::mesh_guard::REQUIRED_MARKER_FILE,
    polaris_store::privacy_lock::LOCK_FILE_NAME,
    "warp-deregister-queue.json",
    "measurements.json",
    "update-state.json",
];
const RETIRED_FILES: &[&str] = &[
    "helper-client.token",
    "clean-exit.marker",
    "staged-config.pending",
    "native-reconnect-required",
    "singbox-runtime.json",
    "singbox-check-cache.json",
    "quick-connect.json",
    "quick-connect-applied.json",
    "cache.db",
];
const RETIRED_STARTUP_LOGS: &[&str] = &["singbox-startup.log", "singbox-startup.log.1"];

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn pending_takeover(legacy: &Path) -> io::Result<bool> {
    for marker in TAKEOVER_MARKERS {
        if present(&legacy.join(marker))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn require_released(legacy: &Path) -> io::Result<()> {
    if pending_takeover(legacy)? {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "old Polaris system settings still need recovery",
        ));
    }
    Ok(())
}

fn legacy_path(config_base: &Path, current: &Path) -> Option<PathBuf> {
    (config_base.is_absolute() && current == config_base.join(NEW_ID).join(PROFILE))
        .then(|| config_base.join(OLD_ID).join(PROFILE))
}

fn platform_legacy_path(
    identifier: &str,
    config_dir: impl FnOnce() -> Option<PathBuf>,
    current: &Path,
) -> Option<PathBuf> {
    if identifier != NEW_ID {
        return None;
    }
    legacy_path(&config_dir()?, current)
}

fn legacy_source_at(legacy: Option<PathBuf>) -> io::Result<Option<PathBuf>> {
    let Some(legacy) = legacy else {
        return Ok(None);
    };
    Ok(legacy_config(&legacy)?.map(|_| legacy))
}

/// Keep configured directory overrides on the existing host resolver. The
/// normal Linux, macOS and Windows paths share the same native config lookup.
pub(crate) fn installed_app_config_dir<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::Result<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        desktop_paths::with_host_override(
            app.config().app.app_directories_override.is_some(),
            || {
                desktop_paths::default_app_config_dir(&app.config().identifier)
                    .ok_or(tauri::Error::UnknownPath)
            },
            || app.path().app_config_dir(),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        app.path().app_config_dir()
    }
}

pub(crate) fn installed_config_dir(_app: &tauri::AppHandle) -> Option<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        desktop_paths::config_base()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        _app.path().config_dir().ok()
    }
}

/// Discover a candidate for voluntary import using the real installed host path.
/// A failed host lookup is not permission to substitute the startup fallback.
fn installed_legacy_import_path<'a>(
    installed_app_dir: impl FnOnce() -> Option<PathBuf>,
    identifier: impl FnOnce() -> &'a str,
    config_base: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let current = installed_app_dir()?.join(PROFILE);
    platform_legacy_path(identifier(), config_base, &current)
}

/// Finds the old profile for the existing category import. This never creates or
/// removes files, and intentionally also works when both profiles contain config.
pub(crate) fn legacy_profile_source(app: &tauri::AppHandle) -> io::Result<Option<PathBuf>> {
    legacy_source_at(installed_legacy_import_path(
        || installed_app_config_dir(app).ok(),
        || &app.config().identifier,
        || installed_config_dir(app),
    ))
}

/// Select the destination used for this startup, not a source of import authority.
/// Keep the original installed directory resolver for the later lazy lookup.
pub(crate) fn startup_config_root<E>(
    resolved: Result<PathBuf, E>,
    report_fallback: impl FnOnce(E),
) -> PathBuf {
    resolved.map(|path| path.join(PROFILE)).unwrap_or_else(|error| {
        report_fallback(error);
        PathBuf::from("./polaris")
    })
}

/// Prepare the one production profile before the runtime constructs stores.
/// The host supplies its platform config paths, not a caller-chosen old
/// directory. Resolve the installed app path again only when offering import:
/// a fallback startup path does not acquire legacy-transfer authority.
pub(crate) fn prepare_on_start(
    identifier: &str,
    current: PathBuf,
    config_dir: impl Fn() -> Option<PathBuf>,
    installed_config_dir: impl FnOnce() -> Option<PathBuf>,
) -> io::Result<InstalledDesktopWorkspace> {
    InstalledDesktopWorkspace::admit(current, |current| {
        startup::classify(
            || {
                let Some(legacy) = platform_legacy_path(identifier, &config_dir, current) else {
                    return Ok(false);
                };
                transfer_from(&legacy, current)
            },
            || {
                legacy_source_at(installed_legacy_import_path(
                    installed_config_dir,
                    || identifier,
                    &config_dir,
                ))
            },
            pending_takeover,
        )
    })
}

/// Returns true when the transferred profile still has managed Tailscale data
/// at the old path, or its old Windows custody directory cannot be inspected.
fn transfer_from(legacy: &Path, current: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    if !present(&current.join(CONFIG))? && present(&legacy.join(CONFIG))? {
        polaris_helper::platform::windows::native_caller::require_non_elevated_process()?;
    }
    let transfer = transfer_profile(legacy, current);
    #[cfg(windows)]
    let transfer = match transfer {
        // The worker changes ownership only. Continue the import in this
        // original, non-elevated process, with no restart or extra dialog.
        Err(ref error)
            if error.kind() == ErrorKind::PermissionDenied
                && !present(&current.join(CONFIG))?
                && !pending_takeover(legacy)?
                && polaris_helper_client::repair_previous_profile(legacy) =>
        {
            transfer_profile(legacy, current)
        }
        other => other,
    };
    transfer.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Polaris desktop profile transfer failed: {error}"),
        )
    })
}

struct ProfileUser {
    identity: polaris_helper_proto::core_protocol::CallerIdentity,
    #[cfg(windows)]
    legacy: PathBuf,
}

impl ProfileUser {
    fn current(_legacy: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let uid = nix::unistd::getuid();
            if uid.is_root() || uid != nix::unistd::geteuid() {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "open Polaris as the desktop user",
                ));
            }
            Ok(Self {
                identity: polaris_helper_proto::core_protocol::CallerIdentity::Unix(uid.as_raw()),
            })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                identity: polaris_helper::platform::windows::native_caller::current_user()?,
                legacy: _legacy.to_owned(),
            })
        }
    }

    fn open(&self, path: &Path, directory: bool) -> io::Result<File> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let metadata = fs::symlink_metadata(path)?;
            if !matches_kind(&metadata, directory) || (!directory && metadata.nlink() != 1) {
                return Err(invalid("profile entry is linked or has the wrong type"));
            }
            let mut options = fs::OpenOptions::new();
            options.read(true);
            let mut flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
            if directory {
                flags |= nix::libc::O_DIRECTORY;
            }
            options.custom_flags(flags);
            let file = options.open(path)?;
            let opened = file.metadata()?;
            if metadata.dev() != opened.dev()
                || metadata.ino() != opened.ino()
                || (!directory && opened.nlink() != 1)
            {
                return Err(invalid("profile entry changed during lookup"));
            }
            if !matches!(self.identity, polaris_helper_proto::core_protocol::CallerIdentity::Unix(uid) if uid == opened.uid())
            {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "profile entry has another owner",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            use polaris_helper::platform::windows::{coreacl, winproc};
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT,
            };
            let backup = if directory {
                FILE_FLAG_BACKUP_SEMANTICS
            } else {
                0
            };
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | backup)
                .open(path)?;
            let metadata = file.metadata()?;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || !matches_kind(&metadata, directory)
                || (!directory && !crate::windows_file_id::has_single_link(&file)?)
            {
                return Err(invalid("profile entry is linked or has the wrong type"));
            }
            let security = winproc::file_security(&file)?;
            // Once the two roots and config.json belong to this user, copy
            // private old assets with ordinary access. Never chown a subtree.
            let asset = path.strip_prefix(&self.legacy).is_ok_and(|relative| {
                !relative.as_os_str().is_empty() && relative != Path::new(CONFIG)
            });
            let polaris_helper_proto::core_protocol::CallerIdentity::Windows(sid) = &self.identity
            else {
                return Err(invalid("missing Windows profile identity"));
            };
            if !(coreacl::is_private_user_config(&security, sid)
                || asset && coreacl::is_private_legacy_asset(&security, sid))
            {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "profile entry is not private to the desktop user",
                ));
            }
            Ok(file)
        }
    }

    fn ensure_dir(&self, path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        let result = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)
        };
        #[cfg(windows)]
        let result = fs::create_dir(path);
        match result {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        self.open(path, true).map(drop)
    }
}

fn matches_kind(metadata: &fs::Metadata, directory: bool) -> bool {
    if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    }
}

fn legacy_config(legacy: &Path) -> io::Result<Option<ProfileUser>> {
    let config = legacy.join(CONFIG);
    if !present(&config)? {
        return Ok(None);
    }
    let user = legacy_owner(legacy)?;
    user.open(&config, false)?;
    Ok(Some(user))
}

fn legacy_owner(legacy: &Path) -> io::Result<ProfileUser> {
    let user = ProfileUser::current(legacy)?;
    user.open(legacy.parent().expect("legacy bundle directory"), true)?;
    user.open(legacy, true)?;
    Ok(user)
}

fn inbox_files(dir: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let filename = entry.file_name();
        let label = filename.to_string_lossy();
        if entry.file_type()?.is_file()
            && !label.ends_with(".deleted")
            && !label.ends_with(".partial")
            && !present(&dir.join(format!("{label}.deleted")))?
        {
            files.push(relative.join(filename));
        }
    }
    Ok(())
}

fn tailscale_payload(
    user: &ProfileUser,
    legacy: &Path,
    relative: &Path,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    use polaris_config_engine::builder::endpoints::TAILDROP_SUBDIR;
    let state = legacy.join(relative);
    user.open(&state, true)?;
    if present(&state.join("tailscaled.state"))? {
        files.push(relative.join("tailscaled.state"));
    }
    let inbox = state.join(TAILDROP_SUBDIR);
    if present(&inbox)? {
        user.open(&inbox, true)?;
        inbox_files(&inbox, &relative.join(TAILDROP_SUBDIR), files)?;
    }
    Ok(())
}

fn tailscale_root_data(
    user: &ProfileUser,
    legacy: &Path,
    root: &str,
    mut copy: Option<&mut Vec<PathBuf>>,
) -> io::Result<bool> {
    let dir = legacy.join(root);
    if !present(&dir)? {
        return Ok(false);
    }
    user.open(&dir, true)?;
    let mut retained = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let child = entry.file_name();
        let Some(id) = child.to_str() else { continue };
        if polaris_mesh::tailscale_state::tailscale_state_dir(legacy, id).is_err() {
            continue;
        }
        let relative = Path::new(root).join(child);
        if root == WINDOWS_TAILSCALE
            || present(&legacy.join(&relative).join(DIRECTORY_INCARNATION))?
        {
            let mut payload = Vec::new();
            let result = tailscale_payload(user, legacy, &relative, &mut payload);
            if root == WINDOWS_TAILSCALE {
                result?;
            }
            retained |= !payload.is_empty();
        } else if let Some(files) = copy.as_deref_mut() {
            tailscale_payload(user, legacy, &relative, files)?;
        }
    }
    Ok(retained)
}

fn retained_windows_tailscale(user: &ProfileUser, legacy: &Path) -> bool {
    cfg!(windows) && tailscale_root_data(user, legacy, WINDOWS_TAILSCALE, None).unwrap_or(true)
}

fn data_files(user: &ProfileUser, legacy: &Path) -> io::Result<(Vec<PathBuf>, bool)> {
    let mut files = Vec::new();
    for name in DATA_FILES {
        if present(&legacy.join(name))? {
            files.push(PathBuf::from(name));
        }
    }
    use polaris_config_engine::builder::endpoints::TAILDROP_SUBDIR;
    for &name in DATA_DIRS {
        let dir = legacy.join(name);
        if !present(&dir)? {
            continue;
        }
        user.open(&dir, true)?;
        if name == TAILDROP_SUBDIR {
            inbox_files(&dir, Path::new(TAILDROP_SUBDIR), &mut files)?;
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let child = entry.file_name();
            let relative = Path::new(name).join(&child);
            match name {
                "rules" | "custom-rules" | "rule-resource" | "tailnet-rules"
                    if relative
                        .extension()
                        .is_some_and(|ext| ext == "srs" || ext == "json") =>
                {
                    files.push(relative);
                }
                "icons"
                    if relative
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .and_then(crate::icon_cache::mime_for_ext)
                        .is_some() =>
                {
                    files.push(relative);
                }
                _ => {}
            }
        }
    }
    let retained = tailscale_root_data(user, legacy, "tailscale", Some(&mut files))?
        || retained_windows_tailscale(user, legacy);
    Ok((files, retained))
}

fn digest_file(mut file: impl Read, mut copy: impl Write) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buffer[..count]);
        copy.write_all(&buffer[..count])?;
    }
}

#[derive(PartialEq, Eq)]
struct FileVersion {
    identity: (u64, u128),
    size: u64,
    modified: SystemTime,
}

fn file_version(file: &File) -> io::Result<FileVersion> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino().into())
    };
    #[cfg(windows)]
    let identity = {
        let (volume, id) = crate::windows_file_id::identity(file)?;
        (volume, u128::from_le_bytes(id))
    };
    Ok(FileVersion {
        identity,
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

fn publish_file(
    user: &ProfileUser,
    src: &Path,
    dst: &Path,
    config: bool,
) -> io::Result<FileVersion> {
    let mut source = user.open(src, false)?;
    let version = file_version(&source)?;
    let parent = dst.parent().expect("profile destination parent");
    let expected = if config || !present(dst)? {
        let config_stage = config.then(|| tempfile::tempdir_in(parent)).transpose()?;
        let stage_parent = config_stage.as_ref().map_or(parent, |dir| dir.path());
        let mut stage = tempfile::NamedTempFile::new_in(stage_parent)?;
        let expected = digest_file(&mut source, &mut stage)?;
        stage.as_file().sync_all()?;
        if config {
            let raw: serde_json::Value = serde_json::from_reader(File::open(stage.path())?)
                .map_err(|_| invalid("old Polaris configuration cannot be read"))?;
            crate::runtime::config::validate_server_identities(&raw)
                .map_err(|_| invalid("old Polaris server identities require repair"))?;
            let loaded = polaris_store::ConfigStore::load(&polaris_store::StdFs, stage.path());
            if !loaded.loaded_from_disk || loaded.error.is_some() {
                return Err(invalid("new Polaris configuration did not load from disk"));
            }
            crate::runtime::config::ConfigManager::validate_profile_transfer(
                parent,
                &loaded.config,
            )
            .map_err(|_| invalid("new Polaris managed configuration did not validate"))?;
            require_released(src.parent().expect("legacy profile"))?;
        }
        if file_version(&source)? != version {
            return Err(invalid("old Polaris data changed during transfer"));
        }
        stage.persist_noclobber(dst).map_err(|error| error.error)?;
        expected
    } else {
        let digest = digest_file(&mut source, io::sink())?;
        if file_version(&source)? != version {
            return Err(invalid("old Polaris data changed during transfer"));
        }
        digest
    };
    if expected != digest_file(user.open(dst, false)?, io::sink())? {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "different data exists at the new Polaris path",
        ));
    }
    Ok(version)
}

fn current_factory_rule(
    user: &ProfileUser,
    current: &Path,
    relative: &Path,
    updated_tags: &BTreeSet<String>,
) -> io::Result<bool> {
    use polaris_config_engine::user_config::builtin_geo_rulesets::builtin_geo_rulesets;
    if relative.parent() != Some(Path::new("rules")) {
        return Ok(false);
    }
    let Some(entry) = builtin_geo_rulesets()
        .into_iter()
        .find(|entry| relative.file_name() == Some(std::ffi::OsStr::new(&entry.file_name)))
    else {
        return Ok(false);
    };
    if updated_tags.contains(&entry.tag) {
        return Ok(false);
    }
    let Ok(bundled) = crate::runtime::geo_seed::bundled_rule_set_bytes(&entry.file_name) else {
        return Ok(false);
    };
    Ok(
        digest_file(user.open(&current.join(relative), false)?, io::sink())?
            == <[u8; 32]>::from(Sha256::digest(&bundled)),
    )
}

fn directory_synced(path: &Path) -> io::Result<bool> {
    use polaris_store::fs::{sync_parent_after_publish, DurableWriteGuarantee};
    let guarantee = sync_parent_after_publish(path).map_err(io::Error::other)?;
    // The Windows implementation offers the already verified file sync. On Unix
    // FileOnly is evidence that the attempted directory sync actually failed.
    Ok(cfg!(windows) || guarantee == DurableWriteGuarantee::FileAndDirectory)
}

fn transfer_profile(legacy: &Path, current: &Path) -> io::Result<bool> {
    if present(&current.join(CONFIG))? {
        if !matches!(present(&legacy.join(CONFIG)), Ok(false)) {
            return Ok(false);
        }
        return Ok(legacy_owner(legacy).is_ok_and(|user| {
            tailscale_root_data(&user, legacy, "tailscale", None).unwrap_or(false)
                || retained_windows_tailscale(&user, legacy)
        }));
    }
    if !present(&legacy.join(CONFIG))? {
        return Ok(false);
    }
    require_released(legacy)?;
    let user = legacy_owner(legacy)?;
    user.open(&legacy.join(CONFIG), false)?;
    let old_bundle = legacy.parent().expect("legacy bundle directory");
    let new_bundle = current.parent().expect("current bundle directory");
    let (files, retained_mesh) = data_files(&user, legacy)?;
    let mut parents = files
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .filter(|path| !path.as_os_str().is_empty())
        .collect::<Vec<_>>();
    parents.sort_unstable();
    parents.dedup();
    user.ensure_dir(new_bundle)?;
    // Most first starts can publish the verified profile in one directory rename.
    // If a previous launch already seeded rules/logs, keep them and publish config last.
    let stage = if !present(current)? {
        Some(tempfile::tempdir_in(new_bundle)?)
    } else {
        user.open(current, true)?;
        fs::read_dir(current)?
            .next()
            .is_none()
            .then(|| tempfile::tempdir_in(new_bundle))
            .transpose()?
    };
    let destination = stage.as_ref().map_or(current, |stage| stage.path());
    let mut old_config = String::new();
    if stage.is_none() {
        user.open(&legacy.join(CONFIG), false)?
            .read_to_string(&mut old_config)?;
    }
    let updated_tags = crate::runtime::geo_seed::network_updated_tags_from_raw(Some(&old_config));
    for parent in &parents {
        user.ensure_dir(&destination.join(parent))?;
    }
    let mut written = Vec::new();
    for relative in &files {
        let src = legacy.join(relative);
        match publish_file(&user, &src, &destination.join(relative), false) {
            Ok(version) => written.push((src, version)),
            Err(error)
                if stage.is_none()
                    && error.kind() == ErrorKind::AlreadyExists
                    && current_factory_rule(&user, current, relative, &updated_tags)? => {}
            Err(error) => return Err(error),
        }
    }
    let window_state = tauri_plugin_window_state::DEFAULT_FILENAME;
    let old_window = old_bundle.join(window_state);
    let new_window = new_bundle.join(window_state);
    let old_config = legacy.join(CONFIG);
    let version = publish_file(&user, &old_config, &destination.join(CONFIG), true)?;
    let mut durable = true;
    for directory in parents
        .iter()
        .map(|p| destination.join(p))
        .chain([destination.to_path_buf()])
    {
        durable &= directory_synced(&directory)?;
    }
    if let Some(stage) = stage {
        let expected = file_version(&user.open(&stage.path().join(CONFIG), false)?)?;
        require_released(legacy)?;
        if present(current)? {
            user.open(current, true)?;
            fs::remove_dir(current)?; // Never replace a populated profile on any platform.
        }
        fs::rename(stage.path(), current)?;
        let _ = stage.keep();
        if file_version(&user.open(&current.join(CONFIG), false)?)? != expected {
            return Err(invalid(
                "published Polaris configuration could not be read back",
            ));
        }
    }
    if present(&old_window).unwrap_or(false) && matches!(present(&new_window), Ok(false)) {
        match publish_file(&user, &old_window, &new_window, false) {
            Ok(version) => written.push((old_window, version)),
            Err(error) => eprintln!("Polaris retained the old window state: {error}"),
        }
    }
    durable &= directory_synced(new_bundle)?;
    if !durable {
        eprintln!("Polaris kept the old profile after the new directory could not be synced");
        return Ok(retained_mesh);
    }
    if let Err(error) = retire_profile(&user, legacy, &parents, old_config, version, written) {
        if error.kind() == ErrorKind::WouldBlock {
            return Err(error);
        }
        eprintln!("Polaris loaded the transferred profile but could not finish old-profile cleanup: {error}");
    }
    Ok(retained_mesh)
}

fn retire_profile(
    user: &ProfileUser,
    legacy: &Path,
    parents: &[&Path],
    config: PathBuf,
    config_version: FileVersion,
    written: Vec<(PathBuf, FileVersion)>,
) -> io::Result<()> {
    fn verify(user: &ProfileUser, path: &Path, expected: &FileVersion) -> io::Result<()> {
        if &file_version(&user.open(path, false)?)? != expected {
            return Err(invalid("old Polaris data changed during transfer"));
        }
        Ok(())
    }

    for (path, version) in &written {
        verify(user, path, version)?;
    }
    verify(user, &config, &config_version)?;
    require_released(legacy)?;
    fs::remove_file(config)?;
    let logs = legacy.join("logs");
    let old_core = legacy.join("core_update");
    let mut retired = RETIRED_FILES
        .iter()
        .map(|name| legacy.join(name))
        .collect::<Vec<_>>();
    #[cfg(windows)]
    retired.extend(RETIRED_STARTUP_LOGS.iter().map(|name| legacy.join(name)));
    if user.open(&logs, true).is_ok() {
        retired.extend(["polaris.log", "singbox.log", "singbox.log.1"].map(|name| logs.join(name)));
    }
    if user.open(&old_core, true).is_ok() {
        use crate::runtime::core_paths::{core_filename, core_sidecar_filename_for};
        retired.extend(
            [".core-seed.json", core_filename()]
                .into_iter()
                .chain(core_sidecar_filename_for(std::env::consts::OS))
                .map(|name| old_core.join(name)),
        );
    }
    let mut cleanup = Ok(());
    for path in written.into_iter().map(|(path, _)| path).chain(retired) {
        if user.open(&path, false).is_ok() {
            if let Err(error) = fs::remove_file(path) {
                cleanup = Err(error);
            }
        }
    }
    #[cfg(unix)]
    if let Ok(dir) = user.open(legacy, true) {
        use nix::fcntl::AtFlags;
        use nix::sys::stat::{fstatat, SFlag};
        use nix::unistd::{getuid, unlinkat, UnlinkatFlags};

        // The Helper may own its startup logs. The verified old user directory
        // authorizes unlinking these two names without reading their contents.
        let uid = getuid().as_raw();
        for &name in RETIRED_STARTUP_LOGS {
            if fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG
                    && stat.st_nlink == 1
                    && (stat.st_uid == 0 || stat.st_uid == uid)
            }) {
                if let Err(error) = unlinkat(&dir, name, UnlinkatFlags::NoRemoveDir) {
                    cleanup = Err(error.into());
                }
            }
        }
    }
    for marker in TAKEOVER_MARKERS {
        if matches!(present(&legacy.join(marker)), Ok(false)) {
            let lock = legacy.join(format!("{marker}.lock"));
            if let Ok(file) = user.open(&lock, false) {
                if file.try_lock().is_ok() {
                    let _ = fs::remove_file(lock);
                }
            }
        }
    }
    let rules = legacy.join("rules");
    let rules_update = rules.join(".update");
    let owned_rules = user.open(&rules, true).is_ok();
    if owned_rules && user.open(&rules_update, true).is_ok() {
        if let Ok(entries) = fs::read_dir(&rules_update) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name
                    .to_str()
                    .and_then(|name| name.strip_prefix("pol-"))
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                    && user.open(&entry.path(), true).is_ok()
                {
                    let _ = fs::remove_dir(entry.path());
                }
            }
        }
    }
    // Only empty known directories can be removed. Old takeover markers are preserved.
    for dir in parents
        .iter()
        .rev()
        .map(|dir| legacy.join(dir))
        .chain(DATA_DIRS.iter().map(|dir| legacy.join(dir)))
        .chain([logs, old_core, legacy.join("helper-install-stage")])
        .chain(owned_rules.then_some(rules_update))
        .chain([
            rules,
            legacy.to_path_buf(),
            legacy.parent().unwrap().to_path_buf(),
        ])
    {
        if user.open(&dir, true).is_ok() {
            let _ = fs::remove_dir(dir);
        }
    }
    cleanup
}

#[cfg(test)]
mod tests;
