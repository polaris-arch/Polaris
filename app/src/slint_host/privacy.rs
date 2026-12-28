//! Desktop curtain delegates all authorization and lock transitions to the
//! same command-layer owner used by the OS and installed runtime.
mod settings;
use super::words;
use crate::{
    commands::{
        config::{self, Method},
        privacy_auth,
    },
    i18n,
    response::ApiResponse,
    runtime::{subscription_scheduler::now_ms, AppRuntime},
    slint_extras::{dashboard::DashboardHost, DesktopExtras},
};
use polaris_slint_desktop_surface::{window::tools::prepare_tool_press, Dashboard};
use slint::{
    winit_030::{
        winit::{
            dpi::PhysicalPosition,
            event::{ElementState, MouseButton, TouchPhase, WindowEvent},
        },
        EventResult, WinitWindowAccessor,
    },
    ComponentHandle,
};
use std::rc::Rc;
use tokio::runtime::Handle;

pub(super) fn refresh(
    ui: &Dashboard,
    owner: &AppRuntime,
    executor: &Handle,
    extras: &DesktopExtras,
) {
    let locked = read_cover(owner);
    if locked != ui.get_privacy_covered() {
        if locked {
            extras.dashboard.close();
            configure_unlock(ui, owner, executor);
        } else {
            ui.set_privacy_feedback("".into());
            ui.set_privacy_system_prompted(false);
        }
        ui.apply_privacy_cover(locked);
    }
    if locked
        && ui.get_privacy_system_enabled()
        && !ui.get_privacy_system_prompted()
        && ui.window().with_winit_window(|window| window.has_focus()) == Some(true)
    {
        ui.set_privacy_system_prompted(true);
        ui.invoke_privacy_unlock_system();
    }
}

fn read_cover(owner: &AppRuntime) -> bool {
    covered(config::read_runtime_privacy_mode(owner.config()).0)
}

fn covered(reply: ApiResponse<bool>) -> bool {
    !matches!(reply.data, Some(false)) || !reply.success
}

fn configure_unlock(ui: &Dashboard, owner: &AppRuntime, executor: &Handle) {
    let availability = privacy_auth::desktop_availability();
    let method =
        config::resolve_runtime_privacy_method(owner.config(), availability, |_| {}, || {});
    ui.set_privacy_password_enabled(matches!(method, Ok(Method::Password)));
    ui.set_privacy_system_enabled(matches!(method, Ok(Method::System)));
    let lang = i18n::runtime_lang(Some(owner));
    ui.set_privacy_system_label("".into());
    if matches!(method, Ok(Method::System)) {
        let window = ui.as_weak();
        executor.spawn(async move {
            if let Some(label) = privacy_auth::desktop_biometry().await {
                let _ = window.upgrade_in_event_loop(move |ui| {
                    if ui.get_privacy_covered() && ui.get_privacy_system_enabled() {
                        ui.set_privacy_system_label(words(lang, "privacy", label).into());
                    }
                });
            }
        });
    }
    ui.set_privacy_system_retry(
        if availability == privacy_auth::Availability::Environment
            && matches!(method, Ok(Method::Password))
        {
            words(lang, "privacy", "useSystemAuth").into()
        } else {
            "".into()
        },
    );
    if method.is_err() && availability == privacy_auth::Availability::Environment {
        ui.set_privacy_feedback(words(lang, "privacy", "systemAuthEnvironment").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn password_and_system_receipts_distinguish_authentication_from_delivery() {
        assert_eq!(
            Unlock::password(ApiResponse::ok(json!({ "ok": false }))),
            Unlock::WrongPassword
        );
        assert_eq!(
            Unlock::password(ApiResponse::ok(json!({ "ok": true }))),
            Unlock::Authenticated
        );
        assert_eq!(Unlock::password(ApiResponse::ok(json!({}))), Unlock::Failed);
        assert_eq!(
            Unlock::system(Err(("", "PRIVACY_AUTH_CANCELED"))),
            Unlock::Canceled
        );
        assert_eq!(
            Unlock::system(Err(("", "PRIVACY_AUTH_FAILED"))),
            Unlock::Failed
        );
        assert_eq!(Unlock::system(Ok(())), Unlock::Authenticated);
    }

    #[test]
    fn only_a_fresh_unlocked_owner_read_removes_the_cover() {
        assert!(covered(ApiResponse::ok(true)));
        assert!(covered(ApiResponse::err("privacy state unavailable")));
        assert!(!covered(ApiResponse::ok(false)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unlock {
    Authenticated,
    Canceled,
    WrongPassword,
    SystemUnavailable,
    Failed,
}

impl Unlock {
    fn password(reply: ApiResponse<serde_json::Value>) -> Self {
        if !reply.success {
            return Self::Failed;
        }
        match reply.data.and_then(|data| data["ok"].as_bool()) {
            Some(true) => Self::Authenticated,
            Some(false) => Self::WrongPassword,
            None => Self::Failed,
        }
    }

    fn system(reply: Result<(), (&'static str, &'static str)>) -> Self {
        match reply {
            Ok(()) => Self::Authenticated,
            Err((_, "PRIVACY_AUTH_CANCELED")) => Self::Canceled,
            Err((_, "PRIVACY_SYSTEM_AUTH_UNAVAILABLE")) => Self::SystemUnavailable,
            Err(_) => Self::Failed,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Authenticated | Self::Canceled => "",
            Self::WrongPassword => "wrongPassword",
            Self::SystemUnavailable => "systemAuthUnavailable",
            Self::Failed => "unlockFailed",
        }
    }
}

fn finish_unlock(
    ui: &Dashboard,
    owner: &AppRuntime,
    receipt: Unlock,
    dashboard: &DashboardHost,
    executor: &Handle,
) {
    // An old completion must not reopen the surface after a new lock.
    let locked = read_cover(owner);
    if !locked {
        ui.set_privacy_feedback("".into());
        ui.set_privacy_system_prompted(false);
        ui.apply_privacy_cover(false);
        return;
    }
    dashboard.close();
    configure_unlock(ui, owner, executor);
    ui.apply_privacy_cover(true);
    let message = receipt.message();
    let lang = i18n::runtime_lang(Some(owner));
    ui.set_privacy_feedback(
        if message.is_empty() {
            ""
        } else {
            words(lang, "privacy", message)
        }
        .into(),
    );
}

pub(super) fn bind(
    ui: &Dashboard,
    product: &super::desktop::Product,
    extras: Rc<DesktopExtras>,
    geometry: Rc<super::desktop_settings::WindowGeometry>,
    dropped_file: impl Fn(&Dashboard, &std::path::Path) -> bool + 'static,
) {
    let owner = &product.runtime;
    let executor = &product.executor;
    settings::bind(ui, owner, executor);
    let activity = ui.as_weak();
    #[cfg(target_os = "macos")]
    let mut window_was_away = false;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let (quit, mut quit_shortcut) = (
        product.clone(),
        super::desktop::frame::QuitShortcut::default(),
    );
    let mut cursor = None;
    ui.window().on_winit_window_event(move |window, event| {
        let Some(ui) = activity.upgrade() else {
            return EventResult::Propagate;
        };
        geometry.on_event(&ui, event);
        // Winit mouse presses carry no position. Match Slint's logical coordinates.
        let logical = |p: PhysicalPosition<f64>| {
            let p = p.to_logical::<f32>(window.scale_factor().into());
            slint::LogicalPosition::new(p.x, p.y)
        };
        let press = match event {
            WindowEvent::CursorMoved { position, .. } => {
                cursor = Some(logical(*position));
                None
            }
            WindowEvent::Focused(false)
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::ScaleFactorChanged { .. } => {
                cursor = None;
                None
            }
            WindowEvent::MouseInput {
                button,
                state: ElementState::Pressed,
                ..
            } => cursor.map(|at| (at, *button == MouseButton::Left)),
            WindowEvent::Touch(touch) if touch.phase == TouchPhase::Started => {
                Some((logical(touch.location), true))
            }
            _ => None,
        };
        if let Some((at, primary)) = press {
            prepare_tool_press(&ui, at, primary);
        }
        #[cfg(target_os = "macos")]
        match event {
            WindowEvent::Focused(false) => window_was_away = true,
            WindowEvent::Focused(true) if std::mem::take(&mut window_was_away) => {
                super::desktop::graphics::sync_motion();
                ui.set_routing_scene_wifi_resume(
                    ui.get_routing_scene_wifi_resume().wrapping_add(1),
                );
            }
            _ => {}
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if quit_shortcut.on_event(event) {
            quit.queue_quit(ui.as_weak());
            return EventResult::PreventDefault;
        }
        if let WindowEvent::DroppedFile(path) = event {
            if dropped_file(&ui, path) {
                return EventResult::PreventDefault;
            }
        }
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::Touch(_)
        ) && !ui.get_privacy_covered()
        {
            config::privacy_touch(now_ms());
        }
        EventResult::Propagate
    });
    let (reader, handle, window) = (owner.clone(), executor.clone(), ui.as_weak());
    let dashboard = extras.dashboard.clone();
    ui.on_privacy_unlock_password(move |password| {
        let Some(ui) = window
            .upgrade()
            .filter(|ui| ui.get_privacy_password_enabled())
        else {
            return;
        };
        ui.set_privacy_password_enabled(false);
        ui.set_privacy_system_retry("".into());
        let (reader, window) = (reader.clone(), window.clone());
        let dashboard = dashboard.clone();
        let executor = handle.clone();
        handle.spawn(async move {
            let reply = config::unlock_runtime_with_password(
                reader.config(),
                privacy_auth::desktop_availability(),
                password.as_str(),
                || {},
            )
            .await;
            let _ = window.upgrade_in_event_loop(move |ui| {
                finish_unlock(&ui, &reader, Unlock::password(reply), &dashboard, &executor);
            });
        });
    });
    let (reader, handle, window) = (owner.clone(), executor.clone(), ui.as_weak());
    let dashboard = extras.dashboard.clone();
    ui.on_privacy_unlock_system(move || {
        let Some(ui) = window.upgrade().filter(|ui| {
            ui.get_privacy_system_enabled() || !ui.get_privacy_system_retry().is_empty()
        }) else {
            return;
        };
        ui.set_privacy_system_enabled(false);
        ui.set_privacy_password_enabled(false);
        ui.set_privacy_system_retry("".into());
        let (reader, window) = (reader.clone(), window.clone());
        let dashboard = dashboard.clone();
        let executor = handle.clone();
        let reason = words(
            i18n::runtime_lang(Some(&reader)),
            "privacy",
            "authReasonUnlock",
        );
        let hwnd = auth_window(&ui);
        handle.spawn(async move {
            let result = config::system_unlock_core(
                privacy_auth::desktop_availability(),
                async {
                    privacy_auth::remember(privacy_auth::authenticate_desktop(hwnd, reason).await)
                },
                || {},
            )
            .await;
            let _ = window.upgrade_in_event_loop(move |ui| {
                finish_unlock(&ui, &reader, Unlock::system(result), &dashboard, &executor);
            });
        });
    });
    refresh(ui, owner, executor, &extras);
}

fn auth_window(ui: &Dashboard) -> Option<isize> {
    #[cfg(windows)]
    {
        ui.window()
            .with_winit_window(|w| {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                match w.window_handle().ok()?.as_raw() {
                    RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
                    _ => None,
                }
            })
            .flatten()
    }
    #[cfg(not(windows))]
    {
        let _ = ui;
        None
    }
}
