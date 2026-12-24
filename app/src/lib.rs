//! Polaris process entry points. Desktop owns a single-instance lease. Android
//! starts from NativeActivity and UIKit starts from UIApplicationDelegate.
//! A surface attaches to the process AppRuntime and never starts a second one.

#[cfg(any(target_os = "android", test))]
mod android_product_init;
#[cfg(target_os = "android")]
mod android_tls;
#[cfg(target_os = "android")]
mod android_ui;
#[cfg(any(target_os = "macos", test))]
mod app_language;
#[cfg(desktop)]
mod app_tray;
mod clean_exit;
mod commands;
#[cfg(target_os = "linux")]
mod deb_removal;
#[cfg(desktop)]
mod desktop_instance;
#[cfg(desktop)]
mod desktop_profile_transfer;
#[cfg(desktop)]
mod desktop_runtime_init;
mod events;
#[cfg(any(desktop, target_os = "android", test))]
mod exit_lifecycle;
mod i18n;
mod icon_cache;
#[cfg(target_os = "ios")]
mod ios_product;
#[cfg(target_os = "ios")]
mod ios_quick_routing;
#[cfg(any(target_os = "ios", test))]
mod ios_startup_profile;
#[cfg(target_os = "linux")]
mod linux_session_end;
mod logging;
mod response;
mod runtime;
#[cfg(any(windows, test))]
mod session_restore;
#[cfg(desktop)]
mod slint_desktop;
#[cfg(desktop)]
mod slint_extras;
mod slint_host;
#[cfg(target_os = "ios")]
mod slint_ios;
#[cfg(any(desktop, test))]
mod startup;
#[cfg(test)]
mod test_support;
mod tray;
mod ui_read;
#[cfg(windows)]
mod windows_file_id;
#[cfg(windows)]
mod windows_session_end;
#[cfg(target_os = "windows")]
mod windows_single_instance;

#[cfg(desktop)]
use crate::startup::{cli_help_text, resolve_startup, StartupAction};

#[cfg(all(desktop, target_os = "windows"))]
fn system_dark_bg() -> Option<bool> {
    windows_dark_preference("SystemUsesLightTheme")
        .or_else(|| windows_dark_preference("AppsUseLightTheme"))
}

#[cfg(target_os = "windows")]
fn windows_dark_preference(value: &str) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey = wide(PERSONALIZE);
    let val = wide(value);
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    // SAFETY: subkey/value 是调用期间存活且 NUL 终止的 UTF-16；RRF_RT_REG_DWORD 把成功结果
    // 限定为 4 字节 DWORD，data/size 都是可写本栈对象且长度精确。
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut std::ffi::c_void,
            &mut size,
        )
    };
    (rc == ERROR_SUCCESS).then_some(data != 1)
}

/// Linux 没有独立任务栏探测，使用调用方的窗口外观回退。
#[cfg(all(desktop, not(target_os = "windows"), not(target_os = "macos")))]
fn system_dark_bg() -> Option<bool> {
    None
}

/// Resolve CLI-only actions before admitting the desktop instance.
#[cfg(desktop)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|arg| arg == deb_removal::CHECK_ARG) {
        std::process::exit(i32::from(
            args.len() != 2 || deb_removal::prepare().is_err(),
        ));
    }
    #[cfg(target_os = "linux")]
    let has_display =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    #[cfg(not(target_os = "linux"))]
    let has_display = true;
    let arg_hidden = match resolve_startup(&args, has_display) {
        StartupAction::Version => {
            println!("{}", startup::desktop_cli_version_line());
            return;
        }
        StartupAction::Help => {
            print!("{}", cli_help_text());
            return;
        }
        StartupAction::HeadlessExit => {
            eprintln!(
                "Polaris requires a graphical display (no DISPLAY/WAYLAND_DISPLAY found). Start it from a desktop session."
            );
            std::process::exit(1);
        }
        StartupAction::Run { hidden } => hidden,
    };

    if let Err(error) = slint_host::desktop::run(arg_hidden) {
        eprintln!("Polaris: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;

/// Explicit acceptance-only carrier; absent from default and release builds.
#[cfg(desktop)]
#[cfg(feature = "native-production-verification")]
#[cfg(debug_assertions)]
pub async fn run_native_production_verification(case: &str) -> Result<(), String> {
    runtime::proxy::native_verification::run_case(case).await
}

/// Closed ordinary preparation/retention holder; never installs or authorizes a provider.
#[cfg(desktop)]
#[cfg(feature = "native-production-verification")]
#[cfg(debug_assertions)]
pub fn hold_native_production_verification_session() -> Result<(), String> {
    runtime::proxy::native_verification::hold_session()
}
