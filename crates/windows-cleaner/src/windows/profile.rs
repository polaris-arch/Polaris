//! The elevated process repairs ownership only. The desktop user still reads,
//! validates, publishes and retires the old profile through the normal importer.
use super::*;

pub(super) const LEGACY: &[&str] = &["com.polaris.app", "polaris", "config.json"];
const CURRENT: &[&str] = &["com.polarisarch.polaris", "polaris"];

fn roaming() -> io::Result<PathBuf> {
    let token = process_token()?;
    let mut size = 0;
    // Derive the local profile from this token, never from an environment
    // variable, a caller-selected path or a redirected shell folder.
    unsafe { GetUserProfileDirectoryW(token.0, null_mut(), &mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u16; size as usize];
    bool_ok(unsafe { GetUserProfileDirectoryW(token.0, buf.as_mut_ptr(), &mut size) })?;
    Ok(PathBuf::from(OsString::from_wide(&buf[..size as usize - 1])).join(r"AppData\Roaming"))
}

fn targets(base: &Path, sid: &str, parts: &[&str]) -> io::Result<(Chain, Vec<usize>)> {
    let mut chain = Chain::open(base, Some(sid))?;
    let mut repair = Vec::new();
    for (index, &name) in parts.iter().enumerate() {
        let file = child(chain.last(), OsStr::new(name), false, false, null_mut())?;
        let directory = info(&file)?.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if directory != (name != "config.json") {
            return Err(error("unexpected profile entry type"));
        }
        let (owner, aces) = file_acl(&file)?;
        if !crate::private_profile(&owner, &aces, sid) {
            return Err(error("profile is not private to the requesting account"));
        }
        if owner == crate::ADMINS {
            repair.push(index);
        }
        chain.dirs.push(file);
    }
    Ok((chain, repair))
}

pub fn repair_previous_profile(legacy: &Path) -> bool {
    let (Ok((sid, false)), Ok(base)) = (token_info(), roaming()) else {
        return false;
    };
    if base.join(LEGACY[0]).join(LEGACY[1]) != legacy {
        return false;
    }
    match repair(&base, &sid, LEGACY) {
        Ok(Outcome::Success) => true,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            launch_bundled_worker(&format!("--repair-profile-owner {sid}")) == Outcome::Success
        }
        _ => false,
    }
}

pub fn repair_profile_owner(expected_sid: &str) -> Outcome {
    let Ok((sid, true)) = token_info() else {
        return Outcome::Refused;
    };
    // An over-the-shoulder UAC prompt may have used a different account.
    if sid != expected_sid {
        return Outcome::Refused;
    }
    let Ok(base) = roaming() else {
        return Outcome::Refused;
    };
    repair(&base, &sid, LEGACY).unwrap_or(Outcome::Refused)
}

/// Registration already has UAC consent. Only the fixed local App directories
/// can be repaired here, and only under the requesting user's own elevated token.
/// All other cases keep the original register-user checks.
pub(super) fn prepare_registration(config: &Path, sid: &str) {
    if let Ok(base) = roaming() {
        prepare_registration_at(&base, config, sid);
    }
}

pub(super) fn prepare_registration_at(base: &Path, config: &Path, sid: &str) {
    if base.join(CURRENT[0]).join(CURRENT[1]) == config {
        // register-user remains the authority, including for redirected profiles.
        let _ = repair(base, sid, CURRENT);
    }
}

pub(super) fn repair(base: &Path, sid: &str, parts: &[&str]) -> io::Result<Outcome> {
    let Ok((chain, entries)) = targets(base, sid, parts) else {
        return Ok(Outcome::Refused);
    };
    if entries.is_empty() {
        return Ok(Outcome::Refused);
    }
    // Parents and children stay pinned. Ask for WRITE_OWNER only where needed,
    // and obtain every handle before changing the first owner.
    let base_index = chain.dirs.len() - parts.len() - 1;
    let files = entries
        .into_iter()
        .map(|i| {
            child_with_access(
                &chain.dirs[base_index + i],
                OsStr::new(parts[i]),
                WRITE_OWNER,
                false,
                null_mut(),
            )
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut owner = null_mut();
    // SAFETY: the canonical TokenUser SID is NUL-terminated. LocalMem owns
    // the allocated SID until all writes to the previously checked handles end.
    if unsafe { ConvertStringSidToSidW(wide(OsStr::new(sid)).as_ptr(), &mut owner) } == 0 {
        return Ok(Outcome::Refused);
    }
    let _owner = LocalMem(owner);
    for file in files {
        // Set only the owner. Keep the original DACL and all inherited rights.
        let status = unsafe {
            SetSecurityInfo(
                handle(&file),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                owner,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status != 0 || !file_acl(&file).is_ok_and(|(actual, _)| actual == sid) {
            return Ok(Outcome::Partial);
        }
    }
    Ok(Outcome::Success)
}
