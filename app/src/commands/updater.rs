//! 应用更新、内置 Core 信息和卸载。
//!
//! 更新检查按渠道筛选版本，下载前解析预期摘要。
//! 桌面端按 `install_advisory` 决定是否需要安装前确认。
//! 恢复 Core 只使用当前可信的随包数据，恢复本身不授予执行权限、不重连、不安装助手。

mod app_update;
mod app_update_policy;
#[cfg(desktop)]
mod core_info;
mod shared;
#[cfg(desktop)]
#[path = "updater/uninstall.rs"]
mod uninstall_command;

#[cfg(desktop)]
pub(crate) use core_info::{read_core_version_info, CoreRefusal, CoreVersionInfo};
#[cfg(desktop)]
pub(crate) use uninstall_command::uninstall_desktop;

// 仅供同 crate 的启动任务复用。
#[cfg(desktop)]
pub(crate) use app_update::github_app_updates_supported;
#[cfg(any(desktop, test))]
pub(crate) use app_update::is_portable_layout;
#[cfg(any(desktop, target_os = "android"))]
pub(crate) use app_update::run_app_update_download;
#[cfg(desktop)]
pub(crate) use app_update::{dispatch_popup_input, install_desktop_update};
#[cfg(target_os = "android")]
pub(crate) use app_update::{install_android_update, skip_app_update};
pub(crate) use app_update::{
    run_app_update_check, AppUpdateCheckRequest, GITHUB_FETCH_TIMEOUT_MS, MAX_GITHUB_JSON_BYTES,
};
pub(crate) use app_update_policy::app_update_channel_is_prerelease;
use shared::fetch_releases_json;
#[cfg(test)]
use shared::github_status_error;
pub(crate) use shared::updater_downloader;

#[cfg(test)]
mod tests;
