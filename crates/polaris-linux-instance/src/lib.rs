// Extracted from the vendored Tauri single-instance Linux adapter.
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Single authority and unchanged D-Bus wire for both Linux desktop entrypoints.
//! Does not admit a profile, run a UI, or interpret secondary-process arguments.
#![cfg(target_os = "linux")]

use std::time::Duration;

use zbus::{connection, fdo, interface, names::WellKnownName, Connection, ObjectPath};

/// The identifier of the formally installed Polaris desktop app.
pub const POLARIS_ID: &str =
    include_str!("../../../packaging/desktop-product-identifier.txt").trim_ascii();
const INTERFACE: &str = "org.SingleInstance.DBus";
const METHOD: &str = "ExecuteCallback";

pub struct Launch {
    pub argv: Vec<String>,
    pub cwd: String,
}

impl Launch {
    pub fn current_process() -> Self {
        Self {
            argv: std::env::args_os()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cwd: std::env::current_dir()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        }
    }

    /// The application's old entry ignores argv and cwd. Do not forward actual
    /// arguments from the native entry; keep the D-Bus argument types unchanged.
    pub fn recall_only() -> Self {
        Self {
            argv: Vec::new(),
            cwd: String::new(),
        }
    }
}

struct Receiver(Box<dyn FnMut(Launch) -> fdo::Result<()> + Send + Sync>);

#[interface(name = "org.SingleInstance.DBus")]
impl Receiver {
    fn execute_callback(&mut self, argv: Vec<String>, cwd: String) -> fdo::Result<()> {
        (self.0)(Launch { argv, cwd })
    }
}

/// Keeps the exact D-Bus name alive through display close/reopen and runtime cleanup.
pub struct Lease {
    connection: Connection,
    name: WellKnownName<'static>,
}

impl Lease {
    pub async fn release(self) {
        let _ = self.connection.release_name(&self.name).await;
    }
}

pub enum Admission {
    Primary(Lease),
    Forwarded,
}

#[derive(Debug)]
pub enum AdmissionError {
    Address(zbus::Error),
    Listen(zbus::Error),
    Forward(zbus::Error),
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (operation, error) = match self {
            Self::Address(error) => ("instance address", error),
            Self::Listen(error) => ("instance listener", error),
            Self::Forward(error) => ("recall delivery", error),
        };
        write!(f, "{operation} unavailable: {error}")
    }
}

impl std::error::Error for AdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Address(error) | Self::Listen(error) | Self::Forward(error) => Some(error),
        }
    }
}

fn address(
    identifier: &str,
    suffix: Option<&str>,
) -> Result<(WellKnownName<'static>, ObjectPath<'static>), AdmissionError> {
    let name = if let Some(suffix) = suffix {
        format!("{identifier}.SingleInstance_{suffix}")
    } else {
        format!("{identifier}.SingleInstance")
    };
    let path = format!("/{}", name.replace('.', "/").replace('-', "_"));
    Ok((
        WellKnownName::try_from(name).map_err(|error| AdmissionError::Address(error.into()))?,
        ObjectPath::try_from(path).map_err(|error| AdmissionError::Address(error.into()))?,
    ))
}

/// Publishes the listener before claiming the name. A claim conflict is allowed
/// only to forward: if the original owner vanishes or does not have a receiver,
/// the caller MUST NOT create another runtime. An OK forward means acceptance,
/// not that a window has already been painted.
pub async fn admit(
    identifier: &str,
    suffix: Option<&str>,
    on_launch: impl FnMut(Launch) -> fdo::Result<()> + Send + Sync + 'static,
    secondary_payload: impl FnOnce() -> Launch,
    timeout: Option<Duration>,
) -> Result<Admission, AdmissionError> {
    let (name, path) = address(identifier, suffix)?;
    let mut builder = connection::Builder::session()
        .name(&name)
        .replace_existing_names(false)
        .allow_name_replacements(false)
        .serve_at(&path, Receiver(Box::new(on_launch)));
    if let Some(timeout) = timeout {
        builder = builder.method_timeout(timeout);
    }

    match builder.build().await {
        Ok(connection) => Ok(Admission::Primary(Lease { connection, name })),
        Err(zbus::Error::NameTaken) => {
            let mut builder = connection::Builder::session();
            if let Some(timeout) = timeout {
                builder = builder.method_timeout(timeout);
            }
            let connection = builder.build().await.map_err(AdmissionError::Forward)?;
            let launch = secondary_payload();
            connection
                .call_method(
                    Some(&name),
                    &path,
                    Some(INTERFACE),
                    METHOD,
                    &(launch.argv, launch.cwd),
                )
                .await
                .map_err(AdmissionError::Forward)?;
            Ok(Admission::Forwarded)
        }
        Err(error) => Err(AdmissionError::Listen(error)),
    }
}

/// The installed launch policy distinguishes a real primary lease from the
/// existing fallback when a listener could not be created. A forwarded launch
/// cannot construct a profile, runtime, or second host.
pub enum InstalledAdmission {
    Primary(Lease),
    Forwarded,
    WithoutListener(zbus::Error),
}

#[derive(Debug)]
pub enum InstalledAdmissionError {
    Address(zbus::Error),
    Forward(zbus::Error),
}

impl std::fmt::Display for InstalledAdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Address(error) => write!(f, "{error}"),
            Self::Forward(error) => {
                write!(
                    f,
                    "failed to forward arguments to the running instance: {error}"
                )
            }
        }
    }
}

impl std::error::Error for InstalledAdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Address(error) | Self::Forward(error) => Some(error),
        }
    }
}

/// The shipping desktop launcher forwards actual argv/cwd, with the existing
/// method-timeout default. Only failure to establish the listener preserves
/// the installed fallback; neither an address error nor an ambiguous delivery
/// to a primary authorizes launch. Private proofs must call the strict
/// transport, not this policy.
pub async fn admit_installed(
    identifier: &str,
    suffix: Option<&str>,
    on_launch: impl FnMut(Launch) -> fdo::Result<()> + Send + Sync + 'static,
) -> Result<InstalledAdmission, InstalledAdmissionError> {
    resolve_installed(admit(identifier, suffix, on_launch, Launch::current_process, None).await)
}

fn resolve_installed(
    admission: Result<Admission, AdmissionError>,
) -> Result<InstalledAdmission, InstalledAdmissionError> {
    match admission {
        Ok(Admission::Primary(lease)) => Ok(InstalledAdmission::Primary(lease)),
        Ok(Admission::Forwarded) => Ok(InstalledAdmission::Forwarded),
        Err(AdmissionError::Listen(error)) => Ok(InstalledAdmission::WithoutListener(error)),
        Err(AdmissionError::Address(error)) => Err(InstalledAdmissionError::Address(error)),
        Err(AdmissionError::Forward(error)) => Err(InstalledAdmissionError::Forward(error)),
    }
}

/// A queued recall can coalesce further clicks. Disconnect is a negative
/// acknowledgement, never a silent success once the owning window loop stops.
pub fn offer_recall(sender: &std::sync::mpsc::SyncSender<()>) -> fdo::Result<()> {
    use std::sync::mpsc::TrySendError;
    match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(())) => Ok(()),
        Err(TrySendError::Disconnected(())) => {
            Err(fdo::Error::Failed("recall receiver unavailable".to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_formal_and_semver_addresses() {
        let (name, path) = address(POLARIS_ID, None).unwrap();
        assert_eq!(name.as_str(), "com.polarisarch.polaris.SingleInstance");
        assert_eq!(path.as_str(), "/com/polarisarch/polaris/SingleInstance");
        let (name, path) = address("org.test.hyphen-demo", Some("v2")).unwrap();
        assert_eq!(name.as_str(), "org.test.hyphen-demo.SingleInstance_v2");
        assert_eq!(path.as_str(), "/org/test/hyphen_demo/SingleInstance_v2");
        assert!(matches!(
            address("not a name", None),
            Err(AdmissionError::Address(_))
        ));
    }

    #[test]
    fn installed_listener_failure_is_distinct_from_a_lease_or_a_forward() {
        let failure = zbus::Error::Failure("fixture: no session listener".to_owned());
        assert!(matches!(
            resolve_installed(Err(AdmissionError::Listen(failure))),
            Ok(InstalledAdmission::WithoutListener(error))
                if error.to_string().contains("fixture: no session listener")
        ));
        assert!(matches!(
            resolve_installed(Ok(Admission::Forwarded)),
            Ok(InstalledAdmission::Forwarded)
        ));
    }

    #[test]
    fn installed_address_and_forward_failures_never_authorize_startup() {
        let malformed = zbus::Error::Failure("fixture: invalid address".to_owned());
        assert!(matches!(
            resolve_installed(Err(AdmissionError::Address(malformed))),
            Err(InstalledAdmissionError::Address(error))
                if error.to_string().contains("fixture: invalid address")
        ));
        let no_delivery = zbus::Error::Failure("fixture: no acknowledgement".to_owned());
        assert!(matches!(
            resolve_installed(Err(AdmissionError::Forward(no_delivery))),
            Err(error @ InstalledAdmissionError::Forward(_))
                if error.to_string().starts_with("failed to forward arguments to the running instance:")
                    && error.to_string().ends_with("fixture: no acknowledgement")
        ));
    }

    #[test]
    fn accepted_when_queued_even_while_ui_does_not_receive() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        offer_recall(&tx).unwrap();
        offer_recall(&tx).unwrap();
        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
        drop(rx);
        assert!(offer_recall(&tx).is_err());
    }
}
