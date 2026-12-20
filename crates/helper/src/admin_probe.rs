//! Read-only, privileged install-time probe. Never executes an installed daemon
//! with new CLI flags: legacy daemons may interpret unknown flags as serve mode.
use polaris_helper_client::{HelperClient, InstallPaths};
use polaris_helper_proto::{
    core_manifest::CoreId, core_protocol::CoreStatus, LinuxBirthStatus, NativeBirthStatus,
    Platform, Request, Response, ResponseKind,
};
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Empty,
    Occupied,
    Unknown,
}
impl Slot {
    pub fn token(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Occupied => "occupied",
            Self::Unknown => "unknown",
        }
    }
}

pub fn classify(platform: Platform, response: &Response) -> Slot {
    match (platform, response) {
        (
            Platform::Linux,
            Response::Ok(ResponseKind::LinuxBirthStatus(LinuxBirthStatus::Empty)),
        )
        | (
            Platform::Mac | Platform::Win,
            Response::Ok(ResponseKind::NativeBirthStatus(NativeBirthStatus::Empty)),
        ) => Slot::Empty,
        (
            Platform::Linux,
            Response::Ok(ResponseKind::LinuxBirthStatus(
                LinuxBirthStatus::Running { .. } | LinuxBirthStatus::Stopping { .. },
            )),
        )
        | (
            Platform::Mac | Platform::Win,
            Response::Ok(ResponseKind::NativeBirthStatus(
                NativeBirthStatus::Running { .. } | NativeBirthStatus::Stopping { .. },
            )),
        ) => Slot::Occupied,
        _ => Slot::Unknown,
    }
}

fn legacy_token(support: &Path) -> io::Result<String> {
    let policy = crate::core_store::OwnerPolicy::privileged();
    policy.check(support)?;
    policy.check(&support.join("helper.token"))?;
    let objects = crate::core_objects::PayloadDir::open(support, policy.uid)?;
    let (file, bytes) = objects.open_regular("helper.token")?;
    if bytes > 128 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "legacy token too large",
        ));
    }
    let mut raw = String::new();
    file.take(129).read_to_string(&mut raw)?;
    Ok(raw)
}

fn client(platform: Platform, token: &str) -> io::Result<HelperClient> {
    let paths = InstallPaths::for_platform(platform);
    // Root's and the administrators' private endpoints first: a flooded shared endpoint must not
    // hold up install, repair or upgrade. Old helpers have none; the shared one is used then.
    #[cfg(unix)]
    let connector: Box<dyn polaris_helper_client::Connector> =
        Box::new(polaris_helper_client::UnixConnector::for_user(paths.socket));
    #[cfg(windows)]
    let connector: Box<dyn polaris_helper_client::Connector> = Box::new(
        polaris_helper_client::PipeConnector::for_user(paths.socket.to_string_lossy().as_ref()),
    );
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (paths, token);
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native helper unavailable",
        ));
    }
    #[cfg(any(unix, windows))]
    {
        Ok(HelperClient::new(connector, platform, token))
    }
}

fn authenticated(support: &Path) -> io::Result<(HelperClient, polaris_helper_proto::Pong)> {
    let platform = Platform::current();
    let mut transport = client(platform, "")?;
    let mut ping = transport.send_with_timeout(&Request::Ping, Duration::from_secs(5));
    if !matches!(ping, Ok(Response::Ok(ResponseKind::Pong(_))))
        && matches!(platform, Platform::Mac | Platform::Win)
    {
        transport = client(platform, &legacy_token(support)?)?;
        ping = transport.send_with_timeout(&Request::Ping, Duration::from_secs(5));
    }
    match ping {
        Ok(Response::Ok(ResponseKind::Pong(pong))) => Ok((transport, pong)),
        _ => Err(io::Error::other("native helper handshake unavailable")),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn installed_linux_client() -> io::Result<(HelperClient, u32)> {
    let client = HelperClient::new(
        Box::new(polaris_helper_client::connector::RootConnector),
        Platform::current(),
        "",
    );
    match client.send_with_timeout(&Request::Ping, Duration::from_secs(5)) {
        Ok(Response::Ok(ResponseKind::Pong(pong))) => Ok((client, pong.proto_version)),
        _ => Err(io::Error::other(
            "installed root helper handshake unavailable",
        )),
    }
}

/// Atomic close/empty admission. Legacy helpers reject; an empty snapshot is
/// deliberately insufficient because a start could race a service replacement.
pub fn upgrade_admission(support: &Path, close: bool) -> io::Result<()> {
    let (client, _) = authenticated(support)?;
    let request = if close {
        Request::PrepareHelperUpgrade
    } else {
        Request::CancelHelperUpgrade
    };
    let response = client
        .send_with_timeout(&request, Duration::from_secs(5))
        .map_err(|_| io::Error::other("upgrade admission unavailable"))?;
    match (close, response) {
        (true, Response::Ok(ResponseKind::HelperUpgradeAdmitted))
        | (false, Response::Ok(ResponseKind::HelperUpgradeCancelled)) => Ok(()),
        // Every helper ERR reply precedes the admission write (all platforms), so
        // carrying the wire error lets the CLI report a definite non-admission.
        (_, Response::Err(error)) => Err(io::Error::other(error)),
        _ => Err(io::Error::other(
            "helper busy, unknown or legacy upgrade admission unsupported",
        )),
    }
}

/// A compatible retained service must actually attest the new selected id;
/// disk metadata alone cannot establish which daemon owns the live endpoint.
pub fn retained_ready(support: &Path, id: &CoreId) -> io::Result<()> {
    let (client, pong) = authenticated(support)?;
    retained_ready_with_client(&client, pong.proto_version, id)
}

fn retained_ready_with_client(client: &HelperClient, protocol: u32, id: &CoreId) -> io::Result<()> {
    if matches!(
        retained_core_status(client, protocol, id)?,
        CoreStatus::Present { .. }
    ) {
        Ok(())
    } else {
        Err(io::Error::other(
            "retained helper did not attest selected content",
        ))
    }
}

pub(crate) fn retained_core_status(
    client: &HelperClient,
    protocol: u32,
    id: &CoreId,
) -> io::Result<CoreStatus> {
    // Admitting the App-recorded Core does not change how a retained service reads it.
    #[cfg(target_os = "linux")]
    let required = polaris_helper_proto::proto_version::LINUX_BUNDLED_CORE;
    #[cfg(target_os = "macos")]
    let required = polaris_helper_proto::proto_version::MACOS_TRUSTED_RELEASE;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let required = polaris_helper_proto::proto_version::WINDOWS_TRUSTED_RELEASE;
    if protocol < required {
        return Err(io::Error::other("retained helper protocol incompatible"));
    }
    let response = client
        .send_with_timeout(
            &Request::CoreStatus { id: id.clone() },
            Duration::from_secs(5),
        )
        .map_err(|_| io::Error::other("retained helper content status unavailable"))?;
    match response {
        Response::Ok(ResponseKind::CoreStatus(status)) => match &status {
            CoreStatus::Present { id: actual, .. }
            | CoreStatus::Absent { id: actual }
            | CoreStatus::Invalid { id: actual, .. }
                if actual == id =>
            {
                Ok(status)
            }
            _ => Err(io::Error::other("retained helper content identity differs")),
        },
        _ => Err(io::Error::other(
            "retained helper content status unconfirmed",
        )),
    }
}

fn slot_and_protocol(support: &Path) -> io::Result<(Slot, u32)> {
    let platform = Platform::current();
    let (client, pong) = authenticated(support)?;
    let request = match platform {
        Platform::Linux => Request::LinuxStatusBirth,
        Platform::Mac | Platform::Win => Request::NativeStatusBirth,
        Platform::Other | Platform::Android | Platform::Ios => {
            return Err(io::Error::other("native helper unavailable"));
        }
    };
    let response = client
        .send_with_timeout(&request, Duration::from_secs(5))
        .map_err(|_| io::Error::other("native helper custody unavailable"))?;
    Ok((classify(platform, &response), pong.proto_version))
}

pub fn probe_slot(support: &Path) -> io::Result<Slot> {
    slot_and_protocol(support).map(|(slot, _)| slot)
}

pub fn probe(support: &Path) -> io::Result<String> {
    let (slot, protocol) = slot_and_protocol(support)?;
    Ok(format!("helper-slot {} proto={}", slot.token(), protocol))
}

#[cfg(test)]
mod tests;
