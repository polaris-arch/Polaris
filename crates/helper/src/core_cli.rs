//! Core content installation. Only administrator custody or independently
//! verified official release identity can authorize protected Core bytes.
use crate::{
    core_objects::PayloadDir,
    core_store::{CoreStore, OwnerPolicy},
};
use polaris_helper_proto::core_manifest::{CoreId, InstalledCoreManifest};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct InstallArgs {
    pub root: PathBuf,
    pub source: PathBuf,
    pub manifest: PathBuf,
    pub source_owner: Option<polaris_helper_proto::core_protocol::CallerIdentity>,
    /// Migration preserves every previous payload; no repair-in-place or GC.
    pub preserve_existing: bool,
}

impl InstallArgs {
    pub fn parse(args: &[String]) -> Result<Self, &'static str> {
        let preserve_existing = args.last().map(String::as_str) == Some("--preserve-existing");
        let args = if preserve_existing {
            &args[..args.len() - 1]
        } else {
            args
        };
        if !matches!(args.len(), 7 | 9) || args[0] != "core-install" {
            return Err("invalid core-install arguments");
        }
        let mut root = None;
        let mut source = None;
        let mut manifest = None;
        for pair in args[1..7].as_chunks::<2>().0 {
            let value = PathBuf::from(&pair[1]);
            if !value.is_absolute() || pair[1].contains(['\n', '\r', '\0']) {
                return Err("absolute path required");
            }
            let slot = match pair[0].as_str() {
                "--root" => &mut root,
                "--source" => &mut source,
                "--manifest" => &mut manifest,
                _ => return Err("unknown core-install argument"),
            };
            if slot.replace(value).is_some() {
                return Err("duplicate core-install argument");
            }
        }
        let value = Self {
            preserve_existing,
            root: root.ok_or("missing root")?,
            source: source.ok_or("missing source")?,
            manifest: manifest.ok_or("missing manifest")?,
            source_owner: if args.len() == 9 {
                if args[7] != "--source-owner" {
                    return Err("unknown source owner argument");
                }
                Some(crate::user_control::parse_identity(&args[8]).ok_or("invalid source owner")?)
            } else {
                None
            },
        };
        if value.manifest.file_name().and_then(|name| name.to_str()) != Some("core-manifest.json") {
            return Err("manifest basename must be core-manifest.json");
        }
        Ok(value)
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn require_compiled_selection(manifest: &InstalledCoreManifest, platform: &str) -> io::Result<()> {
    let selected = polaris_core_supervisor::selected_core::selected_installer_id(platform)
        .map_err(io::Error::other)?;
    if manifest.id != selected.as_str() {
        return Err(invalid("installation differs from compiled selected core"));
    }
    Ok(())
}

pub(crate) fn install(args: &InstallArgs) -> io::Result<String> {
    if !privileged()? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "administrator required",
        ));
    }
    #[cfg(unix)]
    let source_uid = {
        use std::os::unix::fs::MetadataExt;
        let observed = std::fs::symlink_metadata(&args.source)?.uid();
        match &args.source_owner {
            Some(polaris_helper_proto::core_protocol::CallerIdentity::Unix(uid))
                if *uid == observed =>
            {
                Some(*uid)
            }
            None => Some(observed),
            _ => return Err(invalid("source owner differs")),
        }
    };
    #[cfg(not(unix))]
    let source_uid = None;
    #[cfg(windows)]
    {
        if let Some(polaris_helper_proto::core_protocol::CallerIdentity::Windows(sid)) =
            &args.source_owner
        {
            use crate::platform::windows::{ops::ProcOps, winproc::WinProcOps};
            let security = WinProcOps::default()
                .read_object_security(&args.source.to_string_lossy())
                .map_err(|_| invalid("source owner unavailable"))?;
            if security.owner_sid.as_deref() != Some(sid.as_str()) {
                return Err(invalid("source owner differs"));
            }
        } else if args.source_owner.is_some() {
            return Err(invalid("invalid native source owner"));
        }
    }
    install_from(args, OwnerPolicy::privileged(), source_uid, None)
}

/// Administrator-owned directory shipped with this platform's package. Windows
/// currentUser installs have none, so the client keeps its administrator path.
/// Tests inject their own directory and never read the host package.
#[cfg(all(target_os = "linux", not(test)))]
pub(crate) const BUNDLED_CORE_DIR: Option<&str> = Some("/usr/lib/Polaris/_up_/resources/linux");
#[cfg(all(target_os = "macos", target_arch = "aarch64", not(test)))]
pub(crate) const BUNDLED_CORE_DIR: Option<&str> =
    Some("/Applications/Polaris.app/Contents/Resources/_up_/resources/mac-arm64");
#[cfg(all(target_os = "macos", target_arch = "x86_64", not(test)))]
pub(crate) const BUNDLED_CORE_DIR: Option<&str> =
    Some("/Applications/Polaris.app/Contents/Resources/_up_/resources/mac-x64");
#[cfg(any(test, target_os = "windows"))]
pub(crate) const BUNDLED_CORE_DIR: Option<&str> = None;

/// The Debian configure hook only seeds an existing compatible Helper's store.
#[cfg(target_os = "linux")]
fn install_from_system_package() -> io::Result<Option<String>> {
    use crate::{admin_probe, core_store::object_present, protected_install_path::ProtectedPath};
    use polaris_helper_client::InstallPaths;
    use polaris_helper_proto::core_protocol::CoreStatus;
    use std::os::fd::AsRawFd;

    if !privileged()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let paths = InstallPaths::linux();
    match ProtectedPath::open(&paths.binary, false) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }

    // Use the same lease as manual Helper installation, removal and CoreOnly.
    // An absent lease is not evidence of an intact compatible installation.
    let support = Path::new("/var/lib/polaris");
    let lease = ProtectedPath::open(&support.join("helper-install.lease"), false)?;
    crate::process_lease::apply(&lease.path, lease.file.as_raw_fd(), false)?;
    if object_present(&support.join("helper-install.lock"))? {
        return Err(io::Error::other("helper installation recovery required"));
    }
    for entry in std::fs::read_dir(support)? {
        if entry?
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"helper-upgrade.")
        {
            return Err(io::Error::other("helper installation recovery required"));
        }
    }

    let id = polaris_core_supervisor::selected_core::selected_installer_id(current_platform()?)
        .map_err(io::Error::other)?;
    let (client, protocol) = admin_probe::installed_linux_client()?;
    match admin_probe::retained_core_status(&client, protocol, &id)? {
        CoreStatus::Present { version, .. } => {
            return Ok(Some(format!("core-present {} {version}", id.as_str())));
        }
        CoreStatus::Absent { .. } => {}
        CoreStatus::Invalid { .. } => return Err(invalid("selected core store entry is invalid")),
    }

    let source =
        PathBuf::from(BUNDLED_CORE_DIR.ok_or_else(|| invalid("no system package source"))?);
    let _package = ProtectedPath::open(&source, true)?;
    let _root = ProtectedPath::open(&paths.core_dir, true)?;
    CoreStore::open(&paths.core_dir, OwnerPolicy::privileged())?;
    let installed = install(&InstallArgs {
        root: paths.core_dir,
        manifest: source.join("core-manifest.json"),
        source,
        source_owner: Some(polaris_helper_proto::core_protocol::CallerIdentity::Unix(0)),
        preserve_existing: true,
    })?;
    if !matches!(
        admin_probe::retained_core_status(&client, protocol, &id)?,
        CoreStatus::Present { .. }
    ) {
        return Err(io::Error::other(
            "selected core written but helper readback unconfirmed",
        ));
    }
    Ok(Some(installed))
}

/// IPC installation. Path and hashes never come from the client: only bytes below
/// a directory whose every ancestor is administrator-owned and not group/other
/// writable are admitted, under a self-verifying manifest naming the requested id.
/// Gated to the union of its platform handlers, like `elapsed_ms`: Android builds no handler.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub(crate) fn install_bundled(
    root: &Path,
    source: Option<&str>,
    id: &CoreId,
    owner: OwnerPolicy,
) -> io::Result<String> {
    let result = install_bundled_with_preservation(root, source, id, owner, false);
    match &result {
        Ok(line) => log::info!("install-bundled-core -> {line}"),
        Err(error) => log::warn!("install-bundled-core -> fallback: {error}"),
    }
    result
}

#[cfg(any(target_os = "macos", windows, target_os = "linux", test))]
fn install_bundled_with_preservation(
    root: &Path,
    source: Option<&str>,
    id: &CoreId,
    owner: OwnerPolicy,
    preserve_existing: bool,
) -> io::Result<String> {
    let source = Path::new(source.ok_or_else(|| {
        io::Error::new(io::ErrorKind::Unsupported, "no administrator installation")
    })?);
    // Only an Absent id is loaded: repair and re-verification stay with the
    // administrator path; a fresh load still applies the shared retention.
    for stored in [
        root.join("manifests").join(format!("{}.json", id.as_str())),
        root.join("versions").join(id.as_str()),
    ] {
        if crate::core_store::object_present(&stored)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "core already stored",
            ));
        }
    }
    #[cfg(target_os = "macos")]
    let _protected_manifest = if preserve_existing {
        Some(crate::protected_install_path::ProtectedPath::open(
            &source.join("core-manifest.json"),
            false,
        )?)
    } else {
        None
    };
    for directory in source.ancestors() {
        owner.check(directory)?;
    }
    let args = InstallArgs {
        root: root.to_path_buf(),
        source: source.to_path_buf(),
        manifest: source.join("core-manifest.json"),
        source_owner: None,
        preserve_existing,
    };
    install_from(&args, owner, owner.uid, Some(id))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
pub(crate) fn install_trusted_release_response(
    root: &Path,
    support: &Path,
    caller: &polaris_helper_proto::core_protocol::CallerIdentity,
    id: &CoreId,
    stage_nonce: &str,
) -> polaris_helper_proto::Response {
    use polaris_helper_proto::{Error, ErrorCode, Response, ResponseKind};

    match install_trusted_release(root, support, caller, id, stage_nonce) {
        Ok(()) => Response::Ok(ResponseKind::Installed),
        Err(error) => {
            log::debug!("trusted Core registration deferred: {error}");
            Response::Err(Error::with_detail(
                ErrorCode::Other,
                "trusted-release-core-unavailable",
            ))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn install_trusted_release(
    root: &Path,
    support: &Path,
    caller: &polaris_helper_proto::core_protocol::CallerIdentity,
    id: &CoreId,
    stage_nonce: &str,
) -> io::Result<()> {
    use polaris_helper_proto::core_protocol::{CallerIdentity, CoreStatus};
    static ADMISSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // A separate admission lock prevents concurrent installs without holding
    // Start, Stop or network-control locks during the release lookup.
    let _admission = ADMISSION
        .try_lock()
        .map_err(|_| io::ErrorKind::WouldBlock)?;
    let owner = OwnerPolicy::privileged();
    match crate::pinned_core::status(Some(root), id) {
        CoreStatus::Present { .. } => return Ok(()),
        CoreStatus::Absent { .. } => {}
        CoreStatus::Invalid { .. } => return Err(invalid("protected Core entry is invalid")),
    }
    if BUNDLED_CORE_DIR.is_some()
        && install_bundled_with_preservation(root, BUNDLED_CORE_DIR, id, owner, true).is_ok()
    {
        return Ok(());
    }

    let store = CoreStore::open(root, owner)?;
    let source = crate::user_control::open_registered_config(support, caller)?
        .open_trusted_release_stage(id, stage_nonce)?;
    let source_sid = match caller {
        CallerIdentity::Windows(sid) => Some(sid.as_str()),
        _ => None,
    };
    let (file, bytes) = source.open_regular("core-manifest.json")?;
    #[cfg(windows)]
    if let Some(sid) = source_sid {
        use crate::platform::windows::{coreacl, winproc};
        if !coreacl::is_private_user_config(&source.security()?, sid)
            || winproc::file_owner(&file)? != sid
        {
            return Err(invalid("release stage owner or isolation differs"));
        }
    }
    let mut staged = read_install_manifest(file, bytes)?;
    let platform = current_platform()?;
    if staged.id != id.as_str() || staged.core.platform != platform {
        return Err(invalid("release stage identity differs"));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(18);
    staged.core = official_core(id, platform, &staged.core.version, |source| {
        fetch_official_release_source(source, deadline)
    })?;
    store.install_trusted_release(&staged, source, source_sid)?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReleaseSource<'a> {
    Main,
    History,
    Commit(&'a str),
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn official_core(
    id: &CoreId,
    platform: &str,
    staged_version: &str,
    mut fetch: impl FnMut(ReleaseSource<'_>) -> io::Result<String>,
) -> io::Result<polaris_helper_proto::core_manifest::CoreManifest> {
    use crate::core_hash::sha256_hex;
    use polaris_core_supervisor::selected_core;

    #[derive(serde::Deserialize)]
    struct Change {
        sha: String,
        commit: CommitMessage,
    }

    #[derive(serde::Deserialize)]
    struct CommitMessage {
        message: String,
    }

    let compiled = selected_core::formal_manifest(platform).map_err(io::Error::other)?;
    if compiled.id(sha256_hex).map_err(invalid)? == *id {
        return Ok(compiled);
    }
    let check = |raw: &str| {
        let expected = selected_core::formal_manifest_from_contract(raw, platform)
            .map_err(io::Error::other)?;
        Ok::<_, io::Error>((expected.id(sha256_hex).map_err(invalid)? == *id).then_some(expected))
    };
    if let Some(expected) = check(&fetch(ReleaseSource::Main)?)? {
        return Ok(expected);
    }

    // Release titles use the short number, alpha suffix, version or tag.
    // These words only narrow the search; admission still requires the full ID.
    let short_version = staged_version
        .split_once("-polaris-alpha.")
        .map(|(_, version)| version);
    let history = fetch(ReleaseSource::History)?;
    let changes: Vec<Change> =
        serde_json::from_str(&history).map_err(|_| invalid("invalid official release history"))?;
    for change in changes
        .iter()
        .filter(|change| {
            change
                .commit
                .message
                .lines()
                .next()
                .unwrap_or_default()
                .split_ascii_whitespace()
                .any(|word| {
                    word == staged_version
                        || word.strip_prefix('v') == Some(staged_version)
                        || short_version.is_some_and(|version| {
                            word == version || word.strip_prefix("alpha.") == Some(version)
                        })
                })
        })
        .take(2)
    {
        if change.sha.len() != 40 || !change.sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid("invalid official release commit SHA"));
        }
        if let Some(expected) = check(&fetch(ReleaseSource::Commit(&change.sha))?)? {
            return Ok(expected);
        }
    }
    Err(invalid("Core is not selected by the official release"))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn fetch_official_release_source(
    source: ReleaseSource<'_>,
    deadline: std::time::Instant,
) -> io::Result<String> {
    const REPO: &str = "https://api.github.com/repositories/1347028220";
    const CONTRACT: &str = "scripts/desktop-core/release-contract.json";
    const MAIN: &str = "refs%2Fheads%2Fmain";
    let (url, media_type, limit) = match source {
        ReleaseSource::History => (
            format!("{REPO}/commits?sha={MAIN}&path={CONTRACT}&per_page=12"),
            "Accept: application/vnd.github+json",
            128 * 1024,
        ),
        ReleaseSource::Main | ReleaseSource::Commit(_) => {
            let reference = match source {
                ReleaseSource::Commit(sha) => sha,
                _ => MAIN,
            };
            (
                format!("{REPO}/contents/{CONTRACT}?ref={reference}"),
                "Accept: application/vnd.github.raw+json",
                4 * 1024 * 1024,
            )
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (url, media_type, limit, deadline);
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        use std::{process::Command, time::Duration};

        let timeout = deadline
            .saturating_duration_since(std::time::Instant::now())
            .min(Duration::from_secs(7));
        let transfer = timeout.saturating_sub(Duration::from_secs(1));
        if transfer < Duration::from_millis(100) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let mut command = {
            let mut command = Command::new("/usr/bin/curl");
            command.current_dir("/").env_clear();
            command
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let root = crate::legacy_use::native_windows_root()?;
            let system = root.join("System32");
            let mut command = Command::new(system.join("curl.exe"));
            command
                .current_dir(&system)
                .env_clear()
                .env("SystemRoot", root)
                .creation_flags(0x0800_0000);
            command
        };
        // The privileged system's HTTPS implementation authenticates the fixed
        // origin. No App-supplied CA, path, redirect, proxy, .curlrc or credential.
        command.args([
            "-q",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--connect-timeout",
            "3",
            "--max-time",
            &format!("{:.3}", transfer.as_secs_f64()),
            "--max-filesize",
            &limit.to_string(),
            "--header",
            media_type,
            "--user-agent",
            "Polaris-Helper",
            "--write-out",
            "\n%{http_code}",
            &url,
        ]);
        let (code, mut body, _) =
            crate::legacy_use::observe_command_bounded(&mut command, limit + 4, timeout)?;
        if code != 0 || !body.ends_with(b"\n200") {
            return Err(invalid("official release source unavailable"));
        }
        body.truncate(body.len() - 4);
        String::from_utf8(body).map_err(|_| invalid("invalid release source encoding"))
    }
}

/// Shared body. `bundled` binds the IPC request id; otherwise the administrator
/// utility must match its compiled selection and its own manifest hash.
fn install_from(
    args: &InstallArgs,
    owner: OwnerPolicy,
    source_uid: Option<u32>,
    bundled: Option<&CoreId>,
) -> io::Result<String> {
    let manifest_parent = args
        .manifest
        .parent()
        .ok_or_else(|| invalid("manifest parent unavailable"))?;
    owner.check(manifest_parent)?;
    owner.check(&args.manifest)?;
    let objects = PayloadDir::open(manifest_parent, owner.uid)?;
    let (file, bytes) = objects.open_regular("core-manifest.json")?;
    let manifest = read_install_manifest(file, bytes)?;
    if manifest.core.platform != current_platform()? {
        return Err(invalid("core platform differs from installer"));
    }
    if let Some(id) = bundled {
        if manifest.id != id.as_str() {
            return Err(invalid("bundled core differs from requested id"));
        }
    } else {
        require_compiled_selection(&manifest, current_platform()?)?;
        // Check the actual utility bytes, not its filename, a version string, or the
        // helper installed by another App. The staged manifest hash is mandatory here.
        let helper = manifest
            .core
            .helper_sha256
            .as_deref()
            .ok_or_else(|| invalid("missing helper hash"))?;
        if hash_file(&std::env::current_exe()?)? != helper {
            return Err(invalid("installer helper hash differs"));
        }
    }
    let store = CoreStore::initialize(&args.root, owner)?;
    let source_sid = match &args.source_owner {
        Some(polaris_helper_proto::core_protocol::CallerIdentity::Windows(sid)) => {
            Some(sid.as_str())
        }
        _ => None,
    };
    if args.preserve_existing {
        store.install_preserving(&manifest, &args.source, source_uid, source_sid)?;
    } else {
        store.install(&manifest, &args.source, source_uid, source_sid)?;
        store.retain_latest_three(&[])?;
    }
    Ok(format!(
        "core-installed {} {}",
        manifest.id, manifest.core.version
    ))
}

fn read_install_manifest(file: std::fs::File, bytes: u64) -> io::Result<InstalledCoreManifest> {
    const LIMIT: u64 = 64 * 1024;
    if bytes > LIMIT {
        return Err(invalid("manifest too large"));
    }
    let mut raw = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut raw)?;
    InstalledCoreManifest::parse(&raw, crate::core_hash::sha256_hex).map_err(invalid)
}

fn hash_file(path: &Path) -> io::Result<String> {
    use sha2::Digest;
    let mut file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("invalid helper object"));
    }
    let mut hash = sha2::Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn current_platform() -> io::Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux"),
        ("windows", "x86_64") => Ok("win"),
        ("macos", "x86_64") => Ok("mac-x64"),
        ("macos", "aarch64") => Ok("mac-arm64"),
        _ => Err(invalid("unsupported desktop platform")),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn privileged() -> io::Result<bool> {
    Ok(nix::unistd::Uid::effective().is_root())
}

#[cfg(windows)]
#[allow(unsafe_code, reason = "read-only process token elevation check")]
fn privileged() -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let mut token = std::ptr::null_mut();
    // SAFETY: current-process pseudo handle and live output pointer; no impersonation or writes.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut value = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut bytes = 0;
    // SAFETY: buffer has exactly the requested native structure size; token is owned until CloseHandle.
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut value as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut bytes,
        )
    };
    let error = (result == 0).then(io::Error::last_os_error);
    // SAFETY: token is the successful OpenProcessToken handle, closed exactly once.
    unsafe { CloseHandle(token) };
    if let Some(error) = error {
        return Err(error);
    }
    Ok(value.TokenIsElevated != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn privileged() -> io::Result<bool> {
    Ok(false)
}

/// Return None for daemon argv. Administrative argv never falls through to daemon mode.
/// Invoke from the single-threaded executable entry before daemon/runtime startup;
/// macOS migration probes require no concurrent spawn/exec during fd setup.
pub fn run(args: &[String]) -> Option<std::process::ExitCode> {
    #[cfg(target_os = "linux")]
    if let Some(result) = crate::linux_legacy_maintenance::run(args) {
        return Some(result);
    }
    #[cfg(not(target_os = "linux"))]
    if args
        .first()
        .is_some_and(|verb| verb.starts_with("linux-legacy-"))
    {
        eprintln!("Linux legacy maintenance requires Linux");
        return Some(std::process::ExitCode::FAILURE);
    }
    #[cfg(target_os = "macos")]
    if let Some(result) = crate::mac_migration_guard::run(args) {
        return Some(result);
    }
    #[cfg(not(target_os = "macos"))]
    if args.first().is_some_and(|verb| {
        matches!(
            verb.as_str(),
            "migration-stop"
                | "migration-recheck"
                | "migration-candidate"
                | "migration-rollback"
                | "migration-uninstall-preflight-unchanged"
        )
    }) {
        eprintln!("migration administration requires macOS");
        return Some(std::process::ExitCode::FAILURE);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(
        args.first().map(String::as_str),
        Some("sync-install-path" | "validate-install-path")
    ) {
        let result = (|| {
            if !privileged()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "administrator required",
                ));
            }
            if args.len() != 3 || args[1] != "--path" {
                return Err(invalid("invalid journal sync arguments"));
            }
            let path = Path::new(&args[2]);
            let metadata = std::fs::symlink_metadata(path)?;
            let held = crate::protected_install_path::ProtectedPath::open(path, metadata.is_dir())?;
            if args[0] == "sync-install-path" {
                held.file.sync_all()?;
            }
            held.unchanged()
        })();
        return Some(match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("installation sync: {error}");
                std::process::ExitCode::FAILURE
            }
        });
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(
        args.first().map(String::as_str),
        Some("snapshot-user" | "restore-user")
    ) {
        let result = (|| {
            if !privileged()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "administrator required",
                ));
            }
            if args.len() != 7
                || args[1] != "--support"
                || args[3] != "--identity"
                || args[5] != "--backup"
            {
                return Err(invalid("invalid registration transaction arguments"));
            }
            let caller = crate::user_control::parse_identity(&args[4])
                .ok_or_else(|| invalid("invalid user identity"))?;
            let support = Path::new(&args[2]);
            let backup = Path::new(&args[6]);
            if !support.is_absolute() || !backup.is_absolute() {
                return Err(invalid("absolute transaction paths required"));
            }
            if args[0] == "snapshot-user" {
                crate::user_control::snapshot_registration(support, &caller, backup)
            } else {
                crate::user_control::restore_registration(support, &caller, backup)
            }
        })();
        return Some(match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("registration transaction: {error}");
                std::process::ExitCode::FAILURE
            }
        });
    }
    if args.first().map(String::as_str) == Some("register-user") {
        let result = (|| {
            if !privileged()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "administrator required",
                ));
            }
            if args.len() != 9
                || args[1] != "--support"
                || args[3] != "--identity"
                || args[5] != "--confdir"
                || args[7] != "--token-file"
            {
                return Err(invalid("invalid user registration arguments"));
            }
            let caller = crate::user_control::parse_identity(&args[4])
                .ok_or_else(|| invalid("invalid user identity"))?;
            if !Path::new(&args[2]).is_absolute()
                || !Path::new(&args[6]).is_absolute()
                || !Path::new(&args[8]).is_absolute()
            {
                return Err(invalid("absolute registration paths required"));
            }
            crate::user_control::register(
                Path::new(&args[2]),
                &caller,
                Path::new(&args[6]),
                Path::new(&args[8]),
            )
        })();
        return Some(match result {
            Ok(()) => {
                println!("user-registration-written");
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("user registration: {error}");
                std::process::ExitCode::FAILURE
            }
        });
    }
    if args.first().is_some_and(|name| {
        matches!(
            name.as_str(),
            "helper-policy"
                | "helper-record"
                | "prepare-upgrade"
                | "cancel-upgrade"
                | "retain-probe"
        )
    }) {
        let result = (|| {
            if !privileged()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "administrator required",
                ));
            }
            match args[0].as_str() {
                "retain-probe" => {
                    if args.len() != 5
                        || args[1] != "--support"
                        || args[3] != "--id"
                        || !Path::new(&args[2]).is_absolute()
                    {
                        return Err(invalid("invalid retained helper arguments"));
                    }
                    let id = polaris_helper_proto::core_manifest::CoreId::parse(&args[4])
                        .map_err(invalid)?;
                    crate::admin_probe::retained_ready(Path::new(&args[2]), &id)?;
                    Ok("helper-retain-ready".to_owned())
                }
                "prepare-upgrade" | "cancel-upgrade" => {
                    if args.len() != 3
                        || args[1] != "--support"
                        || !Path::new(&args[2]).is_absolute()
                    {
                        return Err(invalid("invalid upgrade arguments"));
                    }
                    crate::admin_probe::upgrade_admission(
                        Path::new(&args[2]),
                        args[0] == "prepare-upgrade",
                    )?;
                    Ok("helper-upgrade-admission-confirmed".to_owned())
                }
                "helper-policy" | "helper-record" => {
                    if args.len() != 5
                        || args[1] != "--binary"
                        || args[3] != "--metadata"
                        || !Path::new(&args[2]).is_absolute()
                        || !Path::new(&args[4]).is_absolute()
                    {
                        return Err(invalid("invalid helper receipt arguments"));
                    }
                    if args[0] == "helper-policy" {
                        Ok(format!(
                            "helper-policy {}",
                            crate::helper_policy::policy(Path::new(&args[2]), Path::new(&args[4]))?
                        ))
                    } else {
                        let json =
                            crate::helper_policy::record(Path::new(&args[2]), Path::new(&args[4]))?;
                        // Windows 由安装器在本进程退出后原子发布这份回执（stdout 即 JSON）。
                        if cfg!(windows) {
                            String::from_utf8(json).map_err(io::Error::other)
                        } else {
                            Ok("helper-record-written".to_owned())
                        }
                    }
                }
                _ => unreachable!(),
            }
        })();
        return Some(match result {
            Ok(line) => {
                println!("{line}");
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("helper administration: {error}");
                // 75 = helper replied ERR, so Prepare definitely did not admit; any
                // other failure (transport, timeout, odd reply) has unknown outcome.
                if args[0] == "prepare-upgrade"
                    && error
                        .get_ref()
                        .is_some_and(|e| e.is::<polaris_helper_proto::Error>())
                {
                    std::process::ExitCode::from(75)
                } else {
                    std::process::ExitCode::FAILURE
                }
            }
        });
    }
    if args.first().map(String::as_str) == Some("admin-probe") {
        let result = (|| {
            if args.len() != 3 || args[1] != "--support" || !Path::new(&args[2]).is_absolute() {
                return Err(invalid("invalid admin-probe arguments"));
            }
            if !privileged()? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "administrator required",
                ));
            }
            crate::admin_probe::probe(Path::new(&args[2]))
        })();
        return Some(match result {
            Ok(line) => {
                println!("{line}");
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("admin-probe: {error}");
                std::process::ExitCode::FAILURE
            }
        });
    }
    if args == ["--print-version"] {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Some(std::process::ExitCode::SUCCESS);
    }
    if args.first().map(String::as_str) != Some("core-install") {
        if args.first().is_some_and(|name| !name.starts_with('-')) {
            eprintln!("unknown helper subcommand");
            return Some(std::process::ExitCode::FAILURE);
        }
        return None;
    }
    let result = match args {
        #[cfg(target_os = "linux")]
        [_, mode] if mode == "--from-system-package" => install_from_system_package(),
        _ => InstallArgs::parse(args)
            .map_err(invalid)
            .and_then(|args| install(&args))
            .map(Some),
    };
    Some(match result {
        Ok(Some(line)) => {
            println!("OK {line}");
            std::process::ExitCode::SUCCESS
        }
        Ok(None) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("core-install: {error}");
            std::process::ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests;
