use crate::{exit_lifecycle::ExitKind, slint_host::desktop::Product};

#[cfg(target_os = "linux")]
#[must_use]
pub(crate) struct NativeSession(
    tokio::task::JoinHandle<()>,
    Option<tokio::task::JoinHandle<()>>,
);

#[cfg(target_os = "linux")]
impl Drop for NativeSession {
    fn drop(&mut self) {
        self.0.abort();
        if let Some(task) = &self.1 {
            task.abort();
        }
    }
}

#[cfg(target_os = "linux")]
impl crate::linux_session_end::SessionExit for Product {
    fn is_committed(&self) -> bool {
        self.cleanup.is_finished()
    }

    async fn request_quit(&self) -> Result<(), String> {
        self.exit(ExitKind::Quit).await
    }

    fn finish_committed_exit(&self) {
        quit_window_loop();
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn install_session(product: &Product) -> Result<NativeSession, String> {
    let owner = product.clone();
    let session = product.executor.spawn(async move {
        crate::linux_session_end::run_linux_session_exit(super::PRODUCT_ID, &owner).await;
    });
    let owner = product.clone();
    let removal = crate::deb_removal::installed_exit_listener(
        move || {
            let owner = owner.clone();
            async move { owner.exit(ExitKind::Final).await }
        },
        quit_window_loop,
    )
    .map(|task| product.executor.spawn(task));
    Ok(NativeSession(session, removal))
}

#[cfg(target_os = "windows")]
pub(crate) fn install_session(
    product: &Product,
) -> Result<crate::windows_session_end::NativeSessionWindow, String> {
    use crate::i18n::{key, runtime_lang, t};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};

    let reason = t(
        runtime_lang(Some(&product.runtime)),
        key::NATIVE_SESSION_PROXY_PENDING,
    );
    let notices = product.clone();
    let final_exit = product.clone();
    crate::windows_session_end::install_native(
        product.runtime.proxy.clone(),
        product.executor.clone(),
        reason,
        move |key| {
            let owner = notices.clone();
            if let Err(error) = slint::invoke_from_event_loop(move || {
                if owner.cleanup.is_committed() {
                    return;
                }
                owner.recall_window();
                let body = crate::windows_single_instance::wide(&t(
                    runtime_lang(Some(&owner.runtime)),
                    key,
                ));
                let title = windows_sys::core::w!("Polaris");
                // This callback is on the window thread and both strings
                // stay alive for the native dialog's synchronous call.
                unsafe {
                    MessageBoxW(
                        std::ptr::null_mut(),
                        body.as_ptr(),
                        title,
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }) {
                log::error!("cannot show session cleanup outcome: {error}");
            }
        },
        move || {
            if final_exit.cleanup.is_finished() {
                return;
            }
            match final_exit
                .executor
                .block_on(final_exit.exit(ExitKind::Final))
            {
                Ok(()) => quit_window_loop(),
                Err(error) => log::error!("platform exit cleanup unconfirmed: {error}"),
            }
        },
    )
    .map_err(|error| error.to_string())
}

fn quit_window_loop() {
    if let Err(error) = slint::quit_event_loop() {
        log::error!("could not stop the desktop window loop after exit: {error}");
    }
}
