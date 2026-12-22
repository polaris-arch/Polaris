// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT

#[cfg(feature = "semver")]
use crate::semver_compat::semver_compat_string;

use std::{future::Future, thread};

use crate::{SingleInstanceCallback, manage_instance_lock};
use polaris_linux_instance::{Admission, AdmissionError, Launch, Lease};
use tauri::{
    Resource, Runtime,
    plugin::{self, TauriPlugin},
};
use tokio::runtime::{Handle, RuntimeFlavor};

/// Runs `future` on Tauri's async runtime. A connection built in it keeps being served after this
/// returns: on Tauri's runtime when zbus's `tokio` feature is enabled anywhere in the app, and on
/// zbus's own runtime otherwise. Unlike `zbus::block_on`, this works with either feature. The
/// short-lived thread is there because [`tauri::async_runtime::block_on`] panics on a thread that
/// is already inside a Tokio runtime.
fn block_on<F: Future + Send>(future: F) -> F::Output
where
    F::Output: Send,
{
    thread::scope(|scope| {
        let thread = scope.spawn(|| tauri::async_runtime::block_on(future));
        // The future may need the runtime's workers, such as for the task that reads the
        // connection's replies, while this thread could be the only one.
        block_in_place(|| thread.join()).unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Tells Tokio that `f` may block when this thread is a worker of a multi-thread runtime, which
/// hands the worker's other duties, such as polling for I/O, to another thread in the meantime.
fn block_in_place<T>(f: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Preserve the legacy Tauri resource/exit custody for the shared name lease.
struct InstanceLock(Option<Lease>);

impl Resource for InstanceLock {}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        if let Some(lease) = self.0.take() {
            block_on(lease.release());
        }
    }
}

pub fn init<R: Runtime>(
    mut callback: Box<SingleInstanceCallback<R>>,
    dbus_id: Option<String>,
) -> TauriPlugin<R> {
    plugin::Builder::new("single-instance")
        .setup(move |app, _api| {
            let identifier = dbus_id.as_deref().unwrap_or(&app.config().identifier);
            #[cfg(feature = "semver")]
            let suffix = Some(semver_compat_string(&app.package_info().version));
            #[cfg(not(feature = "semver"))]
            let suffix: Option<String> = None;

            let app_handle = app.clone();
            match block_on(polaris_linux_instance::admit(
                identifier,
                suffix.as_deref(),
                move |Launch { argv, cwd }| {
                    block_in_place(|| callback(&app_handle, argv, cwd));
                    Ok(())
                },
                Launch::current_process,
                None,
            )) {
                Ok(Admission::Primary(lease)) => {
                    manage_instance_lock(app, InstanceLock(Some(lease)));
                }
                Ok(Admission::Forwarded) => {
                    app.cleanup_before_exit();
                    std::process::exit(0);
                }
                Err(AdmissionError::Address(error)) => return Err(error.into()),
                Err(AdmissionError::Forward(error)) => {
                    return Err(format!("failed to forward arguments to the running instance: {error}").into());
                }
                Err(AdmissionError::Listen(error)) => {
                    // Preserve legacy fallback only here, not in the native launcher.
                    tracing::warn!(
                        "single-instance: D-Bus session bus unavailable, launching normally: {error}"
                    );
                }
            }

            Ok(())
        })
        .build()
}
