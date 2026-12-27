//! 日志、备份、系统支持与出口 IP 的命令入口。

pub(crate) mod backup;
mod ipinfo;
mod logs;
mod support;

pub(crate) use ipinfo::ipinfo_probe_is_current;
#[cfg(target_os = "android")]
pub(crate) use ipinfo::peek_android_home_direct_ip;
#[cfg(target_os = "android")]
pub(super) use ipinfo::run_android_direct_ipinfo;
pub(super) use ipinfo::run_runtime_bound_ipinfo;
#[cfg(target_os = "ios")]
pub(crate) use ipinfo::schedule_native_observed_ios_ipinfo;
#[cfg(target_os = "ios")]
pub(super) use ipinfo::ObservedIosRead;
pub use ipinfo::IPINFO_SETTLE_DELAY_MS;
pub(crate) use ipinfo::{
    mark_native_ipinfo_proxy_blocked, schedule_native_ipinfo_refresh, NativeIpinfoEvent,
    NativeIpinfoPublisher,
};
#[cfg(desktop)]
pub(crate) use ipinfo::{
    peek_desktop_direct_exit, peek_native_exit_ip, schedule_native_network_recovery_refresh,
};
pub(crate) use ipinfo::{peek_home_proxy_ip, HomeProxyIp};
pub(crate) use logs::{
    clear_runtime_logs, finish_activity_log_export, prepare_activity_log_export,
    ActivityLogExportKind,
};
#[cfg(desktop)]
pub(crate) use logs::{manage_activity_legacy_log, open_runtime_log_dir, ActivityLegacyLog};
pub(crate) use logs::{read_runtime_log_level, REASON_NOT_RUNNING};
