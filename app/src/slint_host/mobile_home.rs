//! Mobile Home borrows the process owner through the existing window tick.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, PendingApplication,
    RateSample,
};
use polaris_config_engine::user_config::dns_constants::{is_block_selection, is_direct_selection};
use polaris_slint_desktop_surface::{
    binding, ConnectionAction, Dashboard, HomeActions, HomeDetails, PageData,
};
#[cfg(target_os = "ios")]
use polaris_unlock::detector::unix_millis;
use polaris_unlock::UnlockSnapshot;
use tokio::sync::oneshot::{self, error::TryRecvError};

#[cfg(target_os = "android")]
use crate::runtime::proxy::AndroidSystemVpnPhase;

use super::{
    catalog::{runtime_exit_label, saved_home_exit},
    home_details::{detection_page, format_bytes, home_doh_notice, ActivitySummary, HomeActivity},
    view::{runtime, Owner},
};
use crate::{
    commands::{
        config::project_unlocked_ui_view,
        misc::{peek_home_proxy_ip, HomeProxyIp},
    },
    i18n::{self, Lang},
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        proxy::{code, ProxyStatus},
        stats::{NativeMobileActivityLease, NativeMobileStatsLease},
        AppRuntime,
    },
    ui_read::{pending::SlintPendingSnapshot, UiReadDispatch},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// The native session proof is already held by ProxyRuntime. The window only
/// keeps projected display facts from that proof until its next observation.
struct HomeReceipt {
    generation: u64,
    phase: CorePhase,
    exit: ExitLabel,
    exit_id: Option<String>,
    network_offline: bool,
    connection: ConnectionAction,
    startup_failed: bool,
    managed: bool,
    pending: Option<SlintPendingSnapshot>,
    detection: Option<(u64, UnlockSnapshot)>,
    exit_ip: Option<HomeProxyIp>,
    activity: HomeActivity,
    #[cfg(target_os = "android")]
    home_tab_fault: bool,
    #[cfg(target_os = "android")]
    quick_connect: Option<(u64, QuickConnectDisposition)>,
    #[cfg(target_os = "android")]
    android_system_observation: Option<AndroidSystemObservation>,
    #[cfg(target_os = "ios")]
    observed_epoch: Option<String>,
    #[cfg(target_os = "ios")]
    ios_status: ProxyStatus,
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy)]
pub(super) struct AndroidSystemObservation {
    generation: u64,
    phase: Option<AndroidSystemVpnPhase>,
}

#[cfg(target_os = "android")]
impl AndroidSystemObservation {
    pub(super) fn phase_for(self, status: &ProxyStatus) -> Option<Option<AndroidSystemVpnPhase>> {
        (self.generation == status.main_generation
            && crate::commands::manual_network::android_direct_check_candidate(status))
        .then_some(self.phase)
    }
}

#[derive(Default)]
pub(super) struct MobileHome {
    view: HomeApplicationState,
    cursor: HomeViewCursor,
    connection: Option<ConnectionAction>,
    saved_exit_cursor: ConfigPublicationCursor,
    saved_exit: Option<(u64, ExitLabel)>,
    rendered_detection: Option<(Lang, Option<UnlockSnapshot>, Option<HomeProxyIp>, u64)>,
    rendered_activity: Option<(Lang, HomeActivity, Option<u64>)>,
    receipt: Option<HomeReceipt>,
    pending_read: Option<oneshot::Receiver<(u64, Option<HomeReceipt>)>>,
    next_read: Option<Instant>,
    visibility_epoch: u64,
    visible: bool,
    home_active: bool,
    host_query: String,
    stats: Option<NativeMobileStatsLease>,
    activity: Option<NativeMobileActivityLease>,
    #[cfg(target_os = "android")]
    traffic_totals: Option<(u64, u64, u64)>,
    #[cfg(target_os = "ios")]
    provider: ProviderTraffic,
}

// The service catalogue is local. It must occupy its normal row even when
// there is no system observation yet. Never carry an old IP or test result.
pub(super) fn reset_details(ui: &Dashboard, owner: &AppRuntime) {
    ui.set_home_details(detection_page(i18n::runtime_lang(Some(owner)), None, None));
}

impl MobileHome {
    pub(super) fn pending_selection_nodes(
        &self,
        owner: &AppRuntime,
    ) -> Option<Arc<HashSet<String>>> {
        self.receipt
            .as_ref()?
            .pending
            .as_ref()?
            .selection_nodes(owner)
    }

    #[cfg(target_os = "ios")]
    pub(super) fn ios_unmanaged_status(&self, current: &ProxyStatus) -> Option<&ProxyStatus> {
        let status = &self.receipt.as_ref()?.ios_status;
        (status.main_generation == current.main_generation
            && !status.running
            && !status.starting
            && !status.lifecycle_busy
            && !current.running
            && !current.starting
            && !current.lifecycle_busy)
            .then_some(status)
    }

    #[cfg(target_os = "android")]
    pub(super) fn android_system_observation(&self) -> Option<AndroidSystemObservation> {
        self.receipt.as_ref()?.android_system_observation
    }

    #[cfg(target_os = "android")]
    pub(super) fn quick_connect_disposition(
        &self,
        owner: &AppRuntime,
    ) -> Option<QuickConnectDisposition> {
        let receipt = self.receipt.as_ref()?;
        let (revision, disposition) = receipt.quick_connect?;
        let proxy = owner.proxy();
        if receipt.generation != proxy.core_generation()
            || revision != owner.config().saved_revision()
        {
            return None;
        }
        if proxy.core_lifecycle_busy() || owner.config().has_staged_pending() {
            return Some(QuickConnectDisposition::Consume);
        }
        Some(disposition)
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &tokio::runtime::Handle,
        visible: bool,
    ) {
        let visible = visible && !ui.get_privacy_covered();
        if self.visible != visible {
            self.visible = visible;
            self.visibility_epoch = self.visibility_epoch.wrapping_add(1);
            self.next_read = None;
            self.receipt = None;
            self.view = HomeApplicationState::default();
            self.cursor = HomeViewCursor::default();
            self.saved_exit_cursor = ConfigPublicationCursor::default();
            self.saved_exit = None;
            self.rendered_detection = None;
            self.rendered_activity = None;
            #[cfg(target_os = "ios")]
            {
                // The discarded chart needs a fresh provider window, including
                // its baseline. A parked lease would resume with deltas only.
                self.stats = None;
                self.provider = ProviderTraffic::default();
            }
            self.park_stats();
            if !visible {
                reset_details(ui, owner);
            }
            self.publish(ui, ConnectionAction::Unavailable, false);
        }
        if !visible {
            return;
        }

        let current = runtime(owner);
        let proxy = current.proxy();
        let generation = proxy.core_generation();
        // A pending or superseded receipt does not establish a tunnel fault.
        let mut observed = self.receipt.is_some();
        if let Some(read) = self.pending_read.as_mut() {
            match read.try_recv() {
                Ok((visibility_epoch, candidate)) => {
                    self.pending_read = None;
                    if visibility_epoch == self.visibility_epoch {
                        observed = true;
                        self.receipt = candidate.filter(|receipt| receipt.generation == generation);
                    }
                }
                Err(TryRecvError::Closed) => {
                    observed = true;
                    self.pending_read = None;
                    self.receipt = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.receipt = self
            .receipt
            .take()
            .filter(|receipt| receipt.generation == generation);
        let home_active = ui.get_home_route_active();
        if self.home_active != home_active {
            self.home_active = home_active;
            self.next_read = None;
            if let Some(receipt) = self.receipt.as_mut() {
                receipt.activity = HomeActivity::Loading;
            }
        }
        let mut can_apply = false;
        let mut connection = ConnectionAction::Unavailable;
        let lifecycle_busy = proxy.core_lifecycle_busy();
        let ready_receipt = self.receipt.as_ref().filter(|receipt| {
            !lifecycle_busy || !matches!(receipt.phase, CorePhase::Stopped | CorePhase::Running(_))
        });
        #[cfg(target_os = "ios")]
        let mut closing = ((lifecycle_busy || ready_receipt.is_none())
            && proxy.core_stop_claimed())
            || ready_receipt.is_some_and(|r| {
                r.ios_status.ios_system_vpn
                    == Some(crate::runtime::proxy::IosSystemVpnPhase::Closing)
            });
        match ready_receipt {
            Some(receipt) => {
                let exit = if receipt.exit_is_current(&current) {
                    receipt.exit.clone()
                } else {
                    self.next_read = None;
                    #[cfg(target_os = "ios")]
                    if let Some(epoch) = receipt.observed_epoch.as_deref() {
                        closing |= proxy.ios_observation_closing(epoch);
                    }
                    ExitLabel::Unknown
                };
                if receipt.phase == CorePhase::Stopped {
                    self.view.observe_owned_stopped(receipt.generation);
                } else {
                    self.view
                        .observe_core_status(receipt.phase, exit, receipt.network_offline);
                }
                connection = receipt.connection.clone();
                if let Some(pending) = receipt
                    .pending
                    .as_ref()
                    .and_then(|p| p.mobile_view(&current))
                {
                    self.view.observe_pending(pending);
                    can_apply = receipt.managed
                        && matches!(connection, ConnectionAction::Disconnect)
                        && matches!(
                            pending,
                            PendingApplication::SavedNodes(_) | PendingApplication::SavedConfig
                        )
                        && !current.config().has_staged_pending();
                } else {
                    self.view.invalidate_pending();
                }
            }
            None if observed || lifecycle_busy => {
                self.view
                    .observe_core(CorePhase::Loading, ExitLabel::Unknown);
                self.view.invalidate_pending();
            }
            None => {}
        }
        #[cfg(target_os = "ios")]
        update_closing_caption(ui, self.home_active && closing);
        self.observe_saved_exit(&current);
        let query = ui.get_home_host_query().trim().to_lowercase();
        if self.host_query != query {
            self.host_query = query;
            self.rendered_activity = None;
        }
        self.refresh_stats(&current, executor);
        self.publish_detection(ui, &current);
        self.publish_activity(ui, &current);
        self.publish_card_readings(ui, &current);
        self.publish(ui, connection, can_apply);

        let now = Instant::now();
        if self.pending_read.is_none() && self.next_read.is_none_or(|due| due <= now) {
            self.next_read = Some(now + REFRESH_INTERVAL);
            let owner = owner.clone();
            let visibility_epoch = self.visibility_epoch;
            let read_activity = self.activity.is_some();
            let previous = self
                .receipt
                .as_ref()
                .and_then(|receipt| receipt.pending.clone());
            let host_query = self.host_query.clone();
            let (send, receive) = oneshot::channel();
            self.pending_read = Some(receive);
            // Android's bridge waiter must outlive the window. Drop only the
            // receiver on teardown; there is no independent polling loop.
            executor.spawn(async move {
                let receipt = read_home(&owner, read_activity, &host_query, previous).await;
                let _ = send.send((visibility_epoch, receipt));
            });
        }
    }

    fn observe_saved_exit(&mut self, owner: &AppRuntime) {
        let config = owner.config();
        // This cache-only read can finish before the asynchronous system status.
        // The saved choice belongs to the config publication, not the Core run.
        let published = project_unlocked_ui_view(|| {
            Ok::<_, std::convert::Infallible>(Some(
                config.observe_published_projection(&mut self.saved_exit_cursor, saved_home_exit),
            ))
        })
        .ok()
        .flatten();
        match published {
            Some(ConfigPublicationRead::Snapshot { revision, value }) => {
                self.saved_exit = Some((revision, value));
            }
            Some(ConfigPublicationRead::Unchanged) => {}
            Some(ConfigPublicationRead::Unavailable) => self.saved_exit = None,
            None => {
                self.saved_exit_cursor = ConfigPublicationCursor::default();
                self.saved_exit = None;
            }
        }
        self.view.observe_saved_config_exit(
            self.saved_exit
                .as_ref()
                .filter(|(revision, _)| *revision == config.saved_revision())
                .map_or(&ExitLabel::Unknown, |(_, exit)| exit),
        );
    }

    fn publish(&mut self, ui: &Dashboard, connection: ConnectionAction, can_apply: bool) {
        #[cfg(target_os = "android")]
        {
            let fault = self
                .receipt
                .as_ref()
                .is_some_and(|receipt| receipt.home_tab_fault);
            if ui.get_mobile_home_tab_fault() != fault {
                ui.set_mobile_home_tab_fault(fault);
            }
        }
        let now_ms = traffic_now_ms(self);
        if let Some(view) = self.view.view_mobile_since_at(&mut self.cursor, now_ms) {
            ui.set_home(binding::model(&view));
        }
        let can_reset = ui.get_home().pending_kind != 0;
        if self.connection.as_ref() != Some(&connection)
            || ui.get_home_actions().can_reset != can_reset
            || ui.get_home_actions().can_apply != can_apply
        {
            self.connection = Some(connection.clone());
            ui.set_home_actions(HomeActions {
                connection,
                can_apply,
                can_reset,
            });
        }
    }

    fn publish_detection(&mut self, ui: &Dashboard, current: &AppRuntime) {
        let candidate = self.home_active.then(|| {
            let receipt = self
                .receipt
                .as_ref()
                .filter(|receipt| receipt.exit_is_current(current));
            let snapshot = receipt
                .and_then(|receipt| receipt.detection.as_ref())
                .filter(|(epoch, _)| *epoch == current.unlock().epoch())
                .map(|(_, snapshot)| snapshot.clone());
            let age_minutes = snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.checked_at)
                .map_or(0, |at| {
                    crate::runtime::subscription_scheduler::now_ms().saturating_sub(at) / 60_000
                });
            (
                i18n::runtime_lang(Some(current)),
                snapshot,
                receipt.and_then(|receipt| receipt.exit_ip.clone()),
                age_minutes,
            )
        });
        if candidate == self.rendered_detection {
            return;
        }
        let mut details = ui.get_home_details();
        let detected = candidate
            .as_ref()
            .map_or_else(HomeDetails::default, |(lang, snapshot, ip, _)| {
                detection_page(*lang, snapshot.as_ref(), ip.as_ref())
            });
        details.detection = detected.detection;
        details.exit_flag = detected.exit_flag;
        details.services = detected.services;
        details.last_check = detected.last_check;
        self.rendered_detection = candidate;
        ui.set_home_details(details);
    }

    #[cfg(target_os = "android")]
    pub(super) fn park_for_background(&mut self) {
        self.park_stats();
        self.next_read = None;
        // Keep the last displayed values, but never authorize a new shortcut
        // from an observation made before the activity left the screen.
        self.visibility_epoch = self.visibility_epoch.wrapping_add(1);
        if let Some(receipt) = &mut self.receipt {
            receipt.quick_connect = None;
        }
    }

    fn park_stats(&mut self) {
        if let Some(stats) = self.stats.as_ref() {
            stats.set_visible(false);
        }
        self.activity = None;
    }

    fn refresh_stats(&mut self, owner: &AppRuntime, executor: &tokio::runtime::Handle) {
        let Some(_receipt) = self
            .receipt
            .as_ref()
            .filter(|receipt| self.home_active && receipt.data_available(owner))
        else {
            #[cfg(target_os = "android")]
            {
                self.traffic_totals = None;
            }
            self.park_stats();
            return;
        };
        let relay = &owner.stats;
        if self.activity.is_none() {
            self.activity = relay
                .attach_native_mobile_activity(executor, owner.proxy.clone(), owner.config.clone())
                .ok();
        }
        if self.stats.is_none() {
            self.stats = relay
                .attach_native_mobile_stats(executor, owner.proxy.clone(), owner.config.clone())
                .ok();
        }
        let Some(stats) = &self.stats else {
            return;
        };
        stats.set_visible(true);
        #[cfg(target_os = "android")]
        {
            use crate::runtime::stats::NativeRateObservation;
            match stats.take_rate_observation(owner.proxy()) {
                Some(NativeRateObservation::Timed {
                    generation,
                    observed_at_ms,
                    measured,
                    boundary_before,
                    clear_history,
                    traffic_totals,
                    ..
                }) => {
                    self.traffic_totals =
                        traffic_totals.map(|(upload, download)| (generation, upload, download));
                    self.view.observe_rates_with_discontinuity(
                        RateSample {
                            generation,
                            observed_at_ms,
                            measured,
                        },
                        boundary_before,
                        clear_history,
                    );
                }
                Some(NativeRateObservation::Unmeasured) => {
                    self.traffic_totals = None;
                    self.view.clear_unmeasured();
                }
                None => {}
            }
        }
        #[cfg(target_os = "ios")]
        if let Some(update) = stats.take_ios_history(owner.proxy()) {
            if _receipt.generation == update.traffic_history.generation {
                let exit = if _receipt.exit_is_current(owner) {
                    _receipt.exit.clone()
                } else {
                    ExitLabel::Unknown
                };
                self.provider
                    .observe(&mut self.view, _receipt, exit, update.traffic_history);
            }
        }
    }

    fn publish_card_readings(&self, ui: &Dashboard, current: &AppRuntime) {
        let receipt = self.receipt.as_ref().filter(|_| self.home_active);
        let lang = i18n::runtime_lang(Some(current));
        let notice = if receipt.is_some_and(|receipt| receipt.startup_failed) {
            super::words(lang, "errors", "startupFailed")
        } else {
            ""
        };
        let dns_issue = receipt.and_then(|receipt| {
            let proxy = current.proxy();
            if !matches!(receipt.phase, CorePhase::Running(_)) || receipt.network_offline {
                return None;
            }
            let issue = proxy.encrypted_dns_issue()?;
            let status = proxy.status();
            ((!receipt.managed || status.running)
                && !status.starting
                && !status.network_offline
                && receipt.data_available(current))
            .then_some(issue)
        });
        let dns_notice = home_doh_notice(lang, dns_issue);
        #[cfg(target_os = "android")]
        let totals = self.traffic_totals;
        #[cfg(target_os = "ios")]
        let totals = self.provider.traffic_totals;
        let (upload, download) = totals
            .filter(|(generation, _, _)| {
                receipt.is_some_and(|receipt| {
                    receipt.generation == *generation && receipt.data_available(current)
                })
            })
            .map_or_else(Default::default, |(_, upload, download)| {
                (format_bytes(upload.into()), format_bytes(download.into()))
            });
        let mut details = ui.get_home_details();
        if details.mobile_connection_notice.as_str() != notice
            || details.mobile_upload_total.as_str() != upload
            || details.mobile_download_total.as_str() != download
            || details.doh_notice.title != dns_notice.title
            || details.doh_notice.hint != dns_notice.hint
            || details.doh_notice.action != dns_notice.action
        {
            details.mobile_connection_notice = notice.into();
            details.mobile_upload_total = upload.into();
            details.mobile_download_total = download.into();
            details.doh_notice = dns_notice;
            ui.set_home_details(details);
        }
    }

    fn publish_activity(&mut self, ui: &Dashboard, current: &AppRuntime) {
        let candidate = self.home_active.then(|| {
            let snapshot = match self.receipt.as_ref() {
                Some(receipt) if receipt.phase == CorePhase::Stopped => {
                    HomeActivity::Ready(Default::default())
                }
                Some(receipt) if receipt.data_available(current) => {
                    if self.activity.is_some() {
                        receipt.activity.clone()
                    } else {
                        HomeActivity::Unavailable
                    }
                }
                // A failed iOS status read leaves the connection unconfirmed,
                // but the statistics have no live source to wait for.
                #[cfg(target_os = "ios")]
                Some(receipt)
                    if crate::slint_ios::vpn_read_unavailable(&receipt.ios_status)
                        && !current.proxy().core_lifecycle_busy() =>
                {
                    HomeActivity::Unavailable
                }
                Some(receipt)
                    if matches!(
                        receipt.phase,
                        CorePhase::Loading | CorePhase::Starting | CorePhase::Running(_)
                    ) =>
                {
                    HomeActivity::Loading
                }
                Some(_) => HomeActivity::Unavailable,
                None => HomeActivity::Loading,
            };
            let rule_generation = self
                .receipt
                .as_ref()
                .filter(|receipt| {
                    receipt.managed && receipt.data_available(current) && self.activity.is_some()
                })
                .map(|receipt| receipt.generation);
            (i18n::runtime_lang(Some(current)), snapshot, rule_generation)
        });
        if candidate == self.rendered_activity {
            return;
        }
        let mut details = ui.get_home_details();
        if let Some((lang, activity, rule_generation)) = &candidate {
            [details.composition, details.rule_hits, details.host_traffic] = activity.pages(*lang);
            details.analysis = activity.analysis(*lang);
            details.host_rule_generation = rule_generation
                .map(|generation| generation.to_string().into())
                .unwrap_or_default();
            if matches!(activity, HomeActivity::Ready(_))
                && !activity.has_host_query(&self.host_query)
                && !self
                    .receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.phase == CorePhase::Stopped)
            {
                details.host_traffic = PageData {
                    status: polaris_slint_desktop_surface::PageStatus::Loading,
                    ..Default::default()
                };
                details.analysis.hosts_count = 0;
                details.analysis.hosts_more = Default::default();
                details.analysis.host_shares = Default::default();
                details.analysis.host_preview_totals = Default::default();
                details.analysis.hosts_ranked = "".into();
            }
        } else {
            details.composition = PageData::default();
            details.host_traffic = PageData::default();
            details.rule_hits = PageData::default();
            details.analysis = Default::default();
            details.host_rule_generation = "".into();
        }
        self.rendered_activity = candidate;
        ui.set_home_details(details);
    }
}

// The old model and controls still describe the last frame on screen. Keep
// only its label and name-derived flag while iOS revokes the tunnel proof.
#[cfg(target_os = "ios")]
fn update_closing_caption(ui: &Dashboard, closing: bool) {
    let mut details = ui.get_home_details();
    if closing {
        let previous = ui.get_home();
        if previous.phase != 3 || previous.exit_kind != 3 || previous.exit_name.is_empty() {
            return;
        }
        let nodes = ui.get_home_node_controls();
        if previous.exit_name != nodes.current_display_name {
            return;
        }
        details.closing_name = previous.exit_name;
        details.closing_protocol = nodes.current_display_protocol;
        details.closing_flag = nodes.current_display_flag;
    } else if !details.closing_name.is_empty() {
        details.closing_name = Default::default();
        details.closing_protocol = Default::default();
        details.closing_flag = Default::default();
    } else {
        return;
    }
    ui.set_home_details(details);
}

fn traffic_now_ms(home: &MobileHome) -> u64 {
    #[cfg(target_os = "ios")]
    return home.provider.now_ms();
    #[cfg(target_os = "android")]
    {
        let _ = home;
        crate::runtime::stats::native_mobile_rate_now_ms().unwrap_or_default()
    }
}

#[cfg(target_os = "ios")]
#[derive(Default)]
struct ProviderTraffic {
    source_epoch: Option<String>,
    traffic_totals: Option<(u64, u64, u64)>,
    clock: Option<(u64, Instant)>,
    baseline: Option<(u64, u64, u64)>,
    previous: Option<(u64, u64)>,
}

#[cfg(target_os = "ios")]
impl ProviderTraffic {
    fn now_ms(&self) -> u64 {
        self.clock.map_or(0, |(provider_ms, received)| {
            provider_ms
                .saturating_add(u64::try_from(received.elapsed().as_millis()).unwrap_or(u64::MAX))
        })
    }

    fn observe(
        &mut self,
        view: &mut HomeApplicationState,
        receipt: &HomeReceipt,
        exit: ExitLabel,
        history: polaris_stats_engine::ios_traffic_presentation::IosTrafficChartWindow,
    ) {
        let same_source = self.source_epoch.as_deref() == Some(history.source_epoch.as_str());
        if self.clock.is_some_and(|(clock, _)| {
            history.now_monotonic_ms < clock || (!same_source && history.now_monotonic_ms == clock)
        }) {
            return;
        }
        if !same_source {
            *self = Self {
                source_epoch: Some(history.source_epoch),
                ..Self::default()
            };
            view.observe_core(CorePhase::Unavailable, ExitLabel::Unknown);
            view.observe_core_status(receipt.phase, exit, receipt.network_offline);
        }
        if self
            .clock
            .is_none_or(|(previous, _)| history.now_monotonic_ms > previous)
        {
            self.clock = Some((history.now_monotonic_ms, Instant::now()));
        }

        for point in history.samples {
            let at = point.monotonic_ms;
            if self
                .previous
                .is_some_and(|(sequence, time)| point.sequence <= sequence || at <= time)
            {
                continue;
            }
            let break_before = point.reprime
                || self.previous.is_some_and(|(sequence, time)| {
                    point.sequence != sequence.saturating_add(1) || at.saturating_sub(time) > 2_000
                });
            self.previous = Some((point.sequence, at));
            self.traffic_totals =
                Some((history.generation, point.total_upload, point.total_download));
            let totals = (at, point.total_upload, point.total_download);
            let Some((base_at, base_upload, base_download)) = self.baseline else {
                self.baseline = Some(totals);
                continue;
            };
            let clear_history =
                point.total_upload < base_upload || point.total_download < base_download;
            let delta_ms = at.saturating_sub(base_at);
            if !clear_history && !break_before && delta_ms < 750 {
                continue;
            }
            self.baseline = Some(totals);
            let measured = (!clear_history && !break_before).then(|| {
                let rate = |bytes: u64| {
                    u64::try_from(u128::from(bytes) * 1_000 / u128::from(delta_ms))
                        .unwrap_or(u64::MAX)
                };
                (
                    rate(point.total_upload - base_upload),
                    rate(point.total_download - base_download),
                )
            });
            view.observe_rates_with_discontinuity(
                RateSample {
                    generation: history.generation,
                    observed_at_ms: at,
                    measured,
                },
                break_before,
                clear_history,
            );
        }
    }
}

impl HomeReceipt {
    fn exit_is_current(&self, current: &AppRuntime) -> bool {
        let proxy = current.proxy();
        if proxy.core_generation() != self.generation || proxy.core_lifecycle_busy() {
            return false;
        }
        #[cfg(target_os = "android")]
        if self.phase == CorePhase::Stopped {
            return self
                .android_system_observation
                .and_then(|observation| observation.phase_for(&proxy.status()))
                == Some(None);
        }
        #[cfg(target_os = "ios")]
        if let Some(epoch) = self.observed_epoch.as_ref() {
            return current
                .proxy()
                .ios_measurement_status(self.generation)
                .is_some_and(|proof| &proof.epoch == epoch && proof.server_id == self.exit_id);
        }
        !self.managed || proxy.status().actual_server_id == self.exit_id
    }

    fn activity_epoch_current(&self, owner: &AppRuntime) -> bool {
        #[cfg(target_os = "ios")]
        if let Some(epoch) = self.observed_epoch.as_ref() {
            return owner
                .proxy()
                .ios_measurement_status(self.generation)
                .is_some_and(|proof| &proof.epoch == epoch);
        }
        let _ = owner;
        true
    }

    fn data_available(&self, owner: &AppRuntime) -> bool {
        #[cfg(target_os = "ios")]
        let verified = self.managed || self.observed_epoch.is_some();
        #[cfg(target_os = "android")]
        let verified = self.managed;
        let proxy = owner.proxy();
        verified
            && proxy.core_generation() == self.generation
            && !proxy.core_lifecycle_busy()
            && self.activity_epoch_current(owner)
    }
}

async fn read_home(
    owner: &Owner,
    read_activity: bool,
    host_query: &str,
    previous: Option<SlintPendingSnapshot>,
) -> Option<HomeReceipt> {
    let current = runtime(owner);
    let proxy = current.proxy();
    #[cfg(target_os = "ios")]
    let status = read_status(&current).await?;
    #[cfg(target_os = "android")]
    let (status, android_system_observation) = read_status(&current).await?;
    let generation = status.main_generation;
    #[cfg(target_os = "android")]
    let saved_revision = current.config().saved_revision();
    #[cfg(target_os = "ios")]
    let (phase, observed) = connection_phase(&status);
    #[cfg(target_os = "android")]
    let system_phase_known =
        status.running || status.starting || android_system_observation.is_some();
    #[cfg(target_os = "android")]
    let (phase, observed) = connection_phase(&status, system_phase_known);
    project_unlocked_ui_view(|| -> Result<_, std::convert::Infallible> {
        let (exit_id, exit) = confirmed_exit(&current, &status, observed);
        #[cfg(target_os = "android")]
        let quick_connect = {
            let loaded = system_phase_known && current.config().with_current(|_| ()).is_ok();
            quick_connect_disposition(&status, system_phase_known, loaded)
                .map(|value| (saved_revision, value))
        };
        #[cfg(target_os = "ios")]
        let detection = read_detection(&current, &status);
        #[cfg(target_os = "android")]
        let detection = system_phase_known
            .then(|| read_detection(&current, &status))
            .flatten();
        #[cfg(target_os = "ios")]
        let measured_epoch = status
            .ios_measurement
            .as_ref()
            .map(|proof| proof.epoch.as_str());
        #[cfg(not(target_os = "ios"))]
        let measured_epoch = None;
        let exit_ip = (!status.lifecycle_busy && (status.running || measured_epoch.is_some()))
            .then(|| peek_home_proxy_ip(generation, measured_epoch))
            .flatten();
        #[cfg(target_os = "android")]
        let exit_ip = if phase == CorePhase::Stopped {
            crate::commands::misc::peek_android_home_direct_ip(generation)
        } else {
            exit_ip
        };
        let activity = if read_activity {
            let activity =
                current
                    .stats()
                    .project_native_mobile_active(proxy, generation, |table| {
                        ActivitySummary::filtered(table, host_query)
                    });
            HomeActivity::from_projection(activity, &current, generation)
        } else {
            HomeActivity::Loading
        };
        let pending = if status.lifecycle_busy {
            None
        } else {
            UiReadDispatch::from_owner(&current).pending_banner(previous)
        };
        Ok(
            (proxy.core_generation() == generation).then(|| HomeReceipt {
                generation,
                phase,
                exit,
                exit_id,
                network_offline: status.network_offline,
                startup_failed: phase == CorePhase::Stopped
                    && !status.starting
                    && !status.lifecycle_busy
                    && status.error_code.as_deref() == Some(code::STARTUP_FAILED),
                managed: status.running && matches!(phase, CorePhase::Running(_)),
                pending,
                detection,
                exit_ip,
                activity,
                #[cfg(target_os = "android")]
                home_tab_fault: system_phase_known
                    && !status.running
                    && !status.starting
                    && !status.lifecycle_busy
                    && match status.android_system_vpn {
                        Some(phase) => phase == AndroidSystemVpnPhase::Unavailable,
                        None => status.error_code.is_some(),
                    },
                #[cfg(target_os = "android")]
                quick_connect,
                #[cfg(target_os = "android")]
                android_system_observation,
                #[cfg(target_os = "ios")]
                observed_epoch: status
                    .ios_measurement
                    .as_ref()
                    .map(|proof| proof.epoch.clone()),
                connection: connection_action(&status, phase, observed),
                #[cfg(target_os = "ios")]
                ios_status: ProxyStatus {
                    ios_measurement: None,
                    ..status
                },
            }),
        )
    })
    .ok()
    .flatten()
}

#[cfg(target_os = "ios")]
async fn read_status(current: &AppRuntime) -> Option<ProxyStatus> {
    let read = UiReadDispatch::from_owner(current);
    read.ios_runtime_snapshot(|generation| {
        current.proxy.activate_observed_ios_reads(generation);
    })
    .await
    .data
}

#[cfg(target_os = "android")]
async fn read_status(
    current: &AppRuntime,
) -> Option<(ProxyStatus, Option<AndroidSystemObservation>)> {
    use crate::runtime::proxy::android_bridge;
    use crate::ui_read::android_system_start::AndroidSystemStartUi;
    use crate::ui_read::proxy_status_response;
    let mut status = UiReadDispatch::from_owner(current)
        .runtime_snapshot()
        .await
        .data?;
    let Some(observation) = AndroidSystemStartUi::capture(&mut status) else {
        return Some((status, None));
    };
    let system = android_bridge::read_system_start_phase().await;
    let phase = system.flatten();
    if phase == Some(AndroidSystemVpnPhase::Ready) && current.proxy.adopt_system_core().await {
        current.proxy().refresh_native_auto_observation().await;
        return proxy_status_response(current.proxy())
            .data
            .map(|value| (value, None));
    }
    let live_generation = current.proxy().core_generation();
    observation.publish(phase, live_generation);
    let system = system
        .filter(|_| status.main_generation == live_generation)
        .map(|phase| AndroidSystemObservation {
            generation: live_generation,
            phase,
        });
    Some((status, system))
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuickConnectDisposition {
    Connect,
    Consume,
}

#[cfg(target_os = "android")]
fn quick_connect_disposition(
    status: &ProxyStatus,
    system_phase_known: bool,
    config_loaded: bool,
) -> Option<QuickConnectDisposition> {
    (system_phase_known && config_loaded).then(|| {
        if status.running
            || status.starting
            || status.lifecycle_busy
            || status.android_system_vpn.is_some()
        {
            QuickConnectDisposition::Consume
        } else {
            QuickConnectDisposition::Connect
        }
    })
}

/// Cache hydration uses the existing detector and its own invalidation epoch.
/// Cold iOS additionally matches the measured extension and never takes an
/// ordinary main-run snapshot as evidence for that session.
fn read_detection(current: &AppRuntime, _status: &ProxyStatus) -> Option<(u64, UnlockSnapshot)> {
    let unlock = current.unlock();
    let epoch = unlock.epoch();
    #[cfg(target_os = "ios")]
    let snapshot = if let Some(proof) = &_status.ios_measurement {
        unlock.display_snapshot(unix_millis()).filter(|snapshot| {
            snapshot.ios_measurement_epoch.as_deref() == Some(proof.epoch.as_str())
        })
    } else {
        UiReadDispatch::from_owner(current).network_detection_snapshot()
    };
    #[cfg(target_os = "android")]
    let snapshot = UiReadDispatch::from_owner(current).network_detection_snapshot();
    snapshot
        .filter(|_| unlock.epoch() == epoch)
        .map(|snapshot| (epoch, snapshot))
}

fn connection_phase(
    status: &ProxyStatus,
    #[cfg(target_os = "android")] system_phase_known: bool,
) -> (CorePhase, bool) {
    if status.running && !status.lifecycle_busy {
        return (
            CorePhase::Running(CoreRun {
                generation: status.main_generation,
                pid: u64::from(status.pid),
                started_at: status.start_time.unwrap_or_default(),
            }),
            false,
        );
    }
    if !status.running && status.starting {
        return (CorePhase::Starting, false);
    }
    #[cfg(target_os = "android")]
    use crate::runtime::proxy::AndroidSystemVpnPhase as NativeVpnPhase;
    #[cfg(target_os = "ios")]
    use crate::runtime::proxy::IosSystemVpnPhase as NativeVpnPhase;

    #[cfg(target_os = "android")]
    let system = status.android_system_vpn;
    #[cfg(target_os = "ios")]
    let system = status.ios_system_vpn;

    match system {
        // The iOS read adapter uses Unavailable when it cannot read NE status
        // or verify the reported session's identity. That does not prove a fault.
        #[cfg(target_os = "ios")]
        Some(NativeVpnPhase::Unavailable)
            if matches!(
                status.error_code.as_deref(),
                Some(code::STARTUP_FAILED | code::IOS_SESSION_ACTIVE)
            ) =>
        {
            (CorePhase::Loading, true)
        }
        Some(NativeVpnPhase::Unavailable) => (CorePhase::Unavailable, true),
        _ if status.lifecycle_busy => (CorePhase::Loading, false),
        Some(NativeVpnPhase::Ready) => (
            CorePhase::Running(CoreRun {
                generation: status.main_generation,
                // The confirmed system tunnel receipt does not carry a process PID
                // or a start time. Those fields are never included in HomeModel.
                pid: 0,
                started_at: 0,
            }),
            true,
        ),
        Some(NativeVpnPhase::Starting) => (CorePhase::Starting, true),
        Some(NativeVpnPhase::Closing) => (CorePhase::Loading, true),
        #[cfg(target_os = "android")]
        None if !system_phase_known => (
            if status.error_code.is_some() {
                CorePhase::Unavailable
            } else {
                CorePhase::Loading
            },
            false,
        ),
        None => (CorePhase::Stopped, false),
    }
}

fn connection_action(status: &ProxyStatus, phase: CorePhase, observed: bool) -> ConnectionAction {
    if observed {
        if !status.lifecycle_busy && matches!(phase, CorePhase::Running(_)) {
            #[cfg(target_os = "android")]
            return ConnectionAction::Reconnect;
            #[cfg(target_os = "ios")]
            return ConnectionAction::Disconnect;
        }
        return ConnectionAction::Unavailable;
    }
    if status.starting && !status.running {
        ConnectionAction::CancelConnect
    } else if status.lifecycle_busy {
        ConnectionAction::Unavailable
    } else if matches!(phase, CorePhase::Running(_)) {
        ConnectionAction::Disconnect
    } else if phase == CorePhase::Stopped {
        ConnectionAction::Connect
    } else {
        ConnectionAction::Unavailable
    }
}

fn confirmed_exit(
    owner: &AppRuntime,
    status: &ProxyStatus,
    observed: bool,
) -> (Option<String>, ExitLabel) {
    #[cfg(target_os = "ios")]
    if observed {
        let id = status
            .ios_measurement
            .as_ref()
            .and_then(|proof| proof.server_id.clone());
        let label = owner
            .config()
            .with_current(|config| runtime_exit_label(id.as_deref(), Some(config)))
            .unwrap_or_default();
        return (id, label);
    }
    if status.running && !observed && !status.lifecycle_busy {
        let id = status.actual_server_id.clone();
        let config = id
            .as_deref()
            .filter(|actual| {
                !is_direct_selection(Some(actual)) && !is_block_selection(Some(actual))
            })
            .and_then(|_| owner.proxy().current_config_snapshot());
        let label = runtime_exit_label(id.as_deref(), config.as_ref());
        return (id, label);
    }
    (None, ExitLabel::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "ios")]
    #[test]
    fn ios_home_distinguishes_start_close_and_unconfirmed_reads_from_a_fault() {
        use crate::runtime::proxy::IosSystemVpnPhase;

        for (native, phase) in [
            (IosSystemVpnPhase::Starting, CorePhase::Starting),
            (IosSystemVpnPhase::Closing, CorePhase::Loading),
            (IosSystemVpnPhase::Unavailable, CorePhase::Unavailable),
        ] {
            let status = ProxyStatus {
                ios_system_vpn: Some(native),
                ..Default::default()
            };
            assert_eq!(
                crate::slint_ios::vpn_read_unavailable(&status),
                native == IosSystemVpnPhase::Unavailable
            );
            assert_eq!(connection_phase(&status), (phase, true));
            assert_eq!(
                connection_action(&status, phase, true),
                ConnectionAction::Unavailable
            );
        }

        for code in [code::STARTUP_FAILED, code::IOS_SESSION_ACTIVE] {
            let mut status = ProxyStatus {
                error_code: Some(code.into()),
                ios_system_vpn: Some(IosSystemVpnPhase::Unavailable),
                ..Default::default()
            };
            assert_eq!(connection_phase(&status), (CorePhase::Loading, true));
            assert!(crate::slint_ios::vpn_read_unavailable(&status));
            status.lifecycle_busy = true;
            assert!(!crate::slint_ios::vpn_read_unavailable(&status));
        }

        // The managed running bit may still be set while its stop is in flight.
        let closing = ProxyStatus {
            running: true,
            lifecycle_busy: true,
            ..Default::default()
        };
        assert_eq!(connection_phase(&closing), (CorePhase::Loading, false));
        let stopped = ProxyStatus {
            error_code: Some(code::STARTUP_FAILED.into()),
            ..Default::default()
        };
        assert_eq!(connection_phase(&stopped), (CorePhase::Stopped, false));
    }

    #[cfg(target_os = "android")]
    #[test]
    fn observed_android_vpn_can_only_reconnect_from_confirmed_ready() {
        use crate::runtime::proxy::AndroidSystemVpnPhase;

        let action_for = |status: ProxyStatus| {
            let (phase, observed) = connection_phase(&status, true);
            connection_action(&status, phase, observed)
        };
        for (phase, action) in [
            (
                AndroidSystemVpnPhase::Starting,
                ConnectionAction::Unavailable,
            ),
            (AndroidSystemVpnPhase::Ready, ConnectionAction::Reconnect),
            (
                AndroidSystemVpnPhase::Closing,
                ConnectionAction::Unavailable,
            ),
            (
                AndroidSystemVpnPhase::Unavailable,
                ConnectionAction::Unavailable,
            ),
        ] {
            assert_eq!(
                action_for(ProxyStatus {
                    android_system_vpn: Some(phase),
                    ..Default::default()
                }),
                action
            );
        }
        let ready = ProxyStatus {
            android_system_vpn: Some(AndroidSystemVpnPhase::Ready),
            ..Default::default()
        };
        assert_eq!(
            action_for(ProxyStatus {
                lifecycle_busy: true,
                ..ready.clone()
            }),
            ConnectionAction::Unavailable
        );
        assert_eq!(
            action_for(ProxyStatus {
                running: true,
                ..ready.clone()
            }),
            ConnectionAction::Disconnect
        );
        assert_eq!(
            action_for(ProxyStatus {
                starting: true,
                ..ready
            }),
            ConnectionAction::CancelConnect
        );
        assert_eq!(
            action_for(ProxyStatus::default()),
            ConnectionAction::Connect
        );
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_unknown_system_status_does_not_confirm_stop_or_direct_checks() {
        let idle = ProxyStatus {
            main_generation: 7,
            ..Default::default()
        };
        let (phase, observed) = connection_phase(&idle, false);
        assert_eq!(phase, CorePhase::Loading);
        assert_eq!(
            connection_action(&idle, phase, observed),
            ConnectionAction::Unavailable
        );
        assert_eq!(connection_phase(&idle, true), (CorePhase::Stopped, false));

        let confirmed = AndroidSystemObservation {
            generation: 7,
            phase: None,
        };
        assert_eq!(confirmed.phase_for(&idle), Some(None));
        for changed in [
            ProxyStatus {
                main_generation: 8,
                ..idle.clone()
            },
            ProxyStatus {
                starting: true,
                ..idle.clone()
            },
            ProxyStatus {
                running: true,
                ..idle.clone()
            },
            ProxyStatus {
                lifecycle_busy: true,
                ..idle
            },
        ] {
            assert_eq!(confirmed.phase_for(&changed), None);
        }
    }

    #[cfg(target_os = "android")]
    #[test]
    fn quick_connect_waits_then_consumes_only_the_confirmed_disposition() {
        use crate::runtime::proxy::AndroidSystemVpnPhase;
        use QuickConnectDisposition::{Connect, Consume};

        let idle = ProxyStatus::default();
        assert_eq!(quick_connect_disposition(&idle, false, true), None);
        assert_eq!(quick_connect_disposition(&idle, true, false), None);
        assert_eq!(quick_connect_disposition(&idle, true, true), Some(Connect));
        let running = ProxyStatus {
            running: true,
            ..idle.clone()
        };
        let starting = ProxyStatus {
            starting: true,
            ..idle.clone()
        };
        let stopping = ProxyStatus {
            lifecycle_busy: true,
            ..idle.clone()
        };
        for status in [running, starting, stopping] {
            assert_eq!(
                quick_connect_disposition(&status, true, true),
                Some(Consume)
            );
        }
        for phase in [
            AndroidSystemVpnPhase::Starting,
            AndroidSystemVpnPhase::Ready,
            AndroidSystemVpnPhase::Closing,
            AndroidSystemVpnPhase::Unavailable,
        ] {
            let status = ProxyStatus {
                android_system_vpn: Some(phase),
                ..idle.clone()
            };
            assert_eq!(
                quick_connect_disposition(&status, true, true),
                Some(Consume)
            );
        }
    }

    #[cfg(target_os = "ios")]
    fn observed_home_receipt(ios_status: ProxyStatus) -> HomeReceipt {
        HomeReceipt {
            generation: ios_status.main_generation,
            phase: CorePhase::Running(CoreRun {
                generation: ios_status.main_generation,
                pid: 0,
                started_at: 0,
            }),
            exit: ExitLabel::Unknown,
            exit_id: None,
            network_offline: false,
            managed: false,
            pending: None,
            detection: None,
            exit_ip: None,
            activity: HomeActivity::Loading,
            observed_epoch: Some("confirmed-provider".into()),
            connection: ConnectionAction::Unavailable,
            ios_status,
            startup_failed: false,
        }
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn native_observation_requires_current_idle_generation() {
        use crate::runtime::proxy::IosSystemVpnPhase;

        let current = ProxyStatus {
            main_generation: 8,
            ..Default::default()
        };
        let mut home = MobileHome::default();
        assert!(home.ios_unmanaged_status(&current).is_none());
        home.receipt = Some(observed_home_receipt(ProxyStatus {
            ios_system_vpn: Some(IosSystemVpnPhase::Ready),
            ..current.clone()
        }));
        assert!(matches!(
            home.ios_unmanaged_status(&current).unwrap().ios_system_vpn,
            Some(IosSystemVpnPhase::Ready)
        ));
        let mut newer = current.clone();
        newer.main_generation += 1;
        assert!(home.ios_unmanaged_status(&newer).is_none());
        let busy = ProxyStatus {
            lifecycle_busy: true,
            ..current.clone()
        };
        assert!(home.ios_unmanaged_status(&busy).is_none());
        let owned = ProxyStatus {
            running: true,
            ..current
        };
        assert!(home.ios_unmanaged_status(&owned).is_none());
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn provider_generation_zero_recovers_history_without_cross_epoch_deltas() {
        use polaris_stats_engine::ios_traffic_presentation::{
            IosTrafficChartPoint, IosTrafficChartWindow,
        };

        let receipt = observed_home_receipt(ProxyStatus::default());
        let mut source = ProviderTraffic::default();
        let mut view = HomeApplicationState::default();
        let point = |sequence, time, total| IosTrafficChartPoint {
            sequence,
            monotonic_ms: time,
            observed_at_ms: 0,
            total_upload: total,
            total_download: total,
            active_connections: 0,
            reprime: false,
        };
        let frame = |epoch: &str, now, samples| IosTrafficChartWindow {
            generation: 0,
            source_epoch: epoch.into(),
            now_monotonic_ms: now,
            samples,
        };
        source.observe(
            &mut view,
            &receipt,
            ExitLabel::Unknown,
            frame(
                "before",
                2000,
                vec![point(1, 1000, 10), point(2, 2000, 510)],
            ),
        );
        assert_eq!(view.view().upload_text, "500 B/s");
        source.observe(
            &mut view,
            &receipt,
            ExitLabel::Unknown,
            frame("after", 3000, vec![point(1, 3000, 4000)]),
        );
        assert_eq!(view.view().upload_text, "—");
        source.observe(
            &mut view,
            &receipt,
            ExitLabel::Unknown,
            frame("after", 4000, vec![point(2, 4000, 4000)]),
        );
        assert_eq!(view.view().upload_text, "0 B/s");
        source.observe(
            &mut view,
            &receipt,
            ExitLabel::Unknown,
            frame("after", 5000, vec![point(3, 5000, 0)]),
        );
        assert_eq!(view.view().upload_text, "—");
        assert!(view.view().upload_path.is_empty());
    }
}
