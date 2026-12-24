// Extracted from the vendored Tauri single-instance Linux adapter.
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! D-Bus admission for the installed Linux application.
//! Does not admit a profile, run a UI, or interpret secondary-process arguments.
#![cfg(target_os = "linux")]

use zbus::{connection, fdo, interface, names::WellKnownName, Connection, ObjectPath};

const INTERFACE: &str = "org.SingleInstance.DBus";
const METHOD: &str = "ExecuteCallback";

struct Receiver(Box<dyn Fn() -> bool + Send + Sync>);

#[interface(name = "org.SingleInstance.DBus")]
impl Receiver {
    fn execute_callback(&self, _argv: Vec<String>, _cwd: String) -> fdo::Result<()> {
        if (self.0)() {
            Ok(())
        } else {
            Err(fdo::Error::Failed("recall receiver unavailable".into()))
        }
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
) -> Result<(WellKnownName<'static>, ObjectPath<'static>), AdmissionError> {
    let name = format!("{identifier}.SingleInstance");
    let path = format!("/{}", name.replace('.', "/").replace('-', "_"));
    Ok((
        WellKnownName::try_from(name).map_err(AdmissionError::Address)?,
        ObjectPath::try_from(path).map_err(AdmissionError::Address)?,
    ))
}

/// Publishes the listener before claiming the name. A claim conflict is allowed
/// only to forward: if the original owner vanishes or does not have a receiver,
/// the caller MUST NOT create another runtime. An OK forward means acceptance,
/// not that a window has already been painted.
pub async fn admit(
    identifier: &str,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Admission, AdmissionError> {
    let (name, path) = address(identifier)?;
    let builder = connection::Builder::session()
        .name(&name)
        .replace_existing_names(false)
        .allow_name_replacements(false)
        .serve_at(&path, Receiver(Box::new(recall)));

    match builder.build().await {
        Ok(connection) => Ok(Admission::Primary(Lease { connection, name })),
        Err(zbus::Error::NameTaken) => {
            // The owner may hold the bus name after its receiver has stopped.
            let connection = connection::Builder::session()
                .method_timeout(std::time::Duration::from_secs(2))
                .build()
                .await
                .map_err(AdmissionError::Forward)?;
            // Keep the installed (as, s) wire. A receiver only wakes its existing window.
            let argv: Vec<_> = std::env::args_os()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            let cwd = std::env::current_dir().unwrap_or_default();
            connection
                .call_method(
                    Some(&name),
                    &path,
                    Some(INTERFACE),
                    METHOD,
                    &(argv, cwd.to_string_lossy().as_ref()),
                )
                .await
                .map_err(AdmissionError::Forward)?;
            Ok(Admission::Forwarded)
        }
        Err(error) => Err(AdmissionError::Listen(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_dbus_address_matches_the_shared_identifier() {
        let identifier =
            include_str!("../../../packaging/desktop-product-identifier.txt").trim_ascii();
        let (name, path) = address(identifier).unwrap();
        assert_eq!(name.as_str(), "com.polarisarch.polaris.SingleInstance");
        assert_eq!(path.as_str(), "/com/polarisarch/polaris/SingleInstance");
        let (name, path) = address("org.test.hyphen-demo").unwrap();
        assert_eq!(name.as_str(), "org.test.hyphen-demo.SingleInstance");
        assert_eq!(path.as_str(), "/org/test/hyphen_demo/SingleInstance");
        assert!(matches!(
            address("not a name"),
            Err(AdmissionError::Address(_))
        ));
    }
}
