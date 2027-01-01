//! The primary Home view borrows a completed activity census and the existing
//! network detection cache. Neither projection runs a measurement.

#[cfg(desktop)]
mod topology;

use std::collections::{BTreeMap, BTreeSet};
#[cfg(desktop)]
use std::time::{Duration, Instant};

#[cfg(desktop)]
use crate::commands::misc::peek_home_proxy_ip;
#[cfg(mobile)]
use polaris_slint_desktop_surface::HomeAnalysisCopy;
use polaris_slint_desktop_surface::{
    Dashboard, HomeDetails, HomeDohNotice, HomeServiceBadge, PageData, PageRow, PageStatus,
    ServiceTone,
};
use polaris_stats_engine::{host_name_of, outbound_of, StatsAggregator};
use polaris_unlock::{ServiceId, UnlockSnapshot, UnlockStatus};
#[cfg(desktop)]
use slint::Model;
use slint::{ModelRc, VecModel};

use super::{
    activity::{observed_host_rule_seed, ActivityRuleGroup},
    locale_catalog, words,
};
#[cfg(desktop)]
use crate::{
    commands::config::{project_unlocked_ui_view, with_log_view_privacy},
    logging::ui_lease::LogPrivacyStamp,
    runtime::stats::DesktopActivityLease,
    ui_read::UiReadDispatch,
};
use crate::{
    commands::misc::HomeProxyIp,
    i18n::{runtime_lang, Lang},
    runtime::{proxy::runtime_config::EncryptedDnsIssue, AppRuntime},
};

#[cfg(desktop)]
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// The status bar survives page changes. A direct result never supplies the proxy card.
#[cfg(desktop)]
pub(super) fn publish_direct_exit(ui: &Dashboard, stopped: bool) {
    let exit = if stopped {
        project_unlocked_ui_view(|| {
            Ok::<_, std::convert::Infallible>(crate::commands::misc::peek_desktop_direct_exit())
        })
        .unwrap()
    } else {
        None
    };
    let (text, flag) = match exit {
        Some(exit) => {
            let region = exit.region.as_deref().unwrap_or_default();
            let flag = super::node_presentation::exit_flag(region);
            let text = if flag.is_none() && !region.is_empty() {
                format!("{} {region}", exit.ip)
            } else {
                exit.ip.to_string()
            };
            (text, flag.unwrap_or_default())
        }
        None => Default::default(),
    };
    if ui.get_desktop_direct_address().as_str() != text {
        ui.set_desktop_direct_address(text.into());
    }
    if ui.get_desktop_direct_flag() != flag {
        ui.set_desktop_direct_flag(flag);
    }
}

pub(super) fn publish_check_availability(ui: &Dashboard, owner: &AppRuntime, ready: bool) {
    let cooling = ready && manual_check_in_cooldown(owner);
    ui.set_home_network_check_enabled(ready);
    ui.set_home_network_check_cooling(cooling);
    let lang = runtime_lang(Some(owner));
    let notice = if cooling {
        words(lang, "home", "unlockCooldown")
    } else {
        ""
    };
    ui.set_home_network_check_notice(notice.into());
}

pub(super) fn manual_check_in_cooldown(owner: &AppRuntime) -> bool {
    owner
        .unlock()
        .manual_force_delay_ms(polaris_unlock::detector::unix_millis())
        > 0
}

const HOST_RANK_LIMIT: usize = 50;

#[cfg(desktop)]
#[derive(Default)]
pub(crate) struct HomeDetailsView {
    activity: Option<DesktopActivityLease>,
    flow: topology::FlowView,
    last_read: Option<ReadStamp>,
    next_read: Option<Instant>,
}

#[cfg(desktop)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct ReadStamp {
    running: bool,
    settling: bool,
    generation: u64,
    detection_epoch: u64,
    privacy: Option<LogPrivacyStamp>,
    language: Lang,
}

#[cfg(desktop)]
impl ReadStamp {
    fn can_reuse(self, next_read: Option<Instant>, now: Instant) -> bool {
        // A stopped Core has no live census, exit IP or detection snapshot.
        // A missing deadline still requests a retry after an invalidated read.
        next_read.is_some_and(|next| !self.running || now < next)
    }
}

#[cfg(desktop)]
impl HomeDetailsView {
    /// The main window releases its Connections lease before entering Home,
    /// and refreshes Home with visible=false before entering Connections.
    pub(crate) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
        visible: bool,
    ) {
        if !visible {
            self.activity.take();
            self.flow.hide(ui);
            if self.last_read.take().is_some() {
                ui.set_home_details(HomeDetails::default());
            }
            self.next_read = None;
            return;
        }

        let status = owner.proxy().status();
        let stamp = ReadStamp {
            running: status.running,
            settling: status.starting || status.lifecycle_busy,
            generation: status.main_generation,
            detection_epoch: owner.unlock().epoch(),
            privacy: with_log_view_privacy(|stamp| stamp),
            language: runtime_lang(Some(owner)),
        };
        self.flow.refresh(ui, owner, stamp);
        let now = Instant::now();
        let same_stamp = self.last_read == Some(stamp);
        if same_stamp && stamp.can_reuse(self.next_read, now) {
            return;
        }
        self.last_read = Some(stamp);
        self.next_read = Some(now + REFRESH_INTERVAL);
        if !stamp.running || stamp.settling {
            self.activity.take();
        }

        let read = project_unlocked_ui_view(|| {
            let detection = (!stamp.settling)
                .then(|| UiReadDispatch::from_owner(owner).network_detection_snapshot())
                .flatten();
            let exit_ip = (stamp.running && !stamp.settling)
                .then(|| peek_home_proxy_ip(stamp.generation, None))
                .flatten();
            let doh_issue = if stamp.running && !stamp.settling {
                owner.proxy().encrypted_dns_issue()
            } else {
                None
            };
            let activity = self.read_activity(owner, executor, stamp);
            Ok::<_, std::convert::Infallible>(Some((detection, exit_ip, doh_issue, activity)))
        })
        .unwrap();

        let (mut detection, doh_notice, mut composition, mut rule_hits, mut host_traffic) =
            if let Some((detection, exit_ip, doh_issue, activity)) = read {
                let [composition, rule_hits, host_traffic] =
                    HomeActivity::from_projection(activity, owner, stamp.generation)
                        .pages(stamp.language);
                (
                    detection_page(stamp.language, detection.as_ref(), exit_ip.as_ref()),
                    home_doh_notice(stamp.language, doh_issue),
                    composition,
                    rule_hits,
                    host_traffic,
                )
            } else {
                self.activity.take();
                ui.set_home_details(HomeDetails::default());
                return;
            };
        let published = ui.get_home_details();
        if same_stamp {
            reuse_equal_model(&mut detection.services, &published.services);
            reuse_equal_model(&mut detection.detection.rows, &published.detection.rows);
            reuse_equal_model(&mut composition.rows, &published.composition.rows);
            reuse_equal_model(&mut rule_hits.rows, &published.rule_hits.rows);
            reuse_equal_model(&mut host_traffic.rows, &published.host_traffic.rows);
        }
        // The lease/census can become stale while labels are being formatted.
        let current = owner.proxy().status();
        if current.main_generation != stamp.generation
            || current.running != stamp.running
            || current.actual_server_id != status.actual_server_id
            || (current.starting || current.lifecycle_busy) != stamp.settling
            || with_log_view_privacy(|stamp| stamp) != stamp.privacy
        {
            ui.set_home_details(HomeDetails::default());
            self.next_read = None;
            return;
        }
        if owner.unlock().epoch() != stamp.detection_epoch {
            detection = detection_page(stamp.language, None, None);
            self.next_read = None;
        }
        let details = HomeDetails {
            available: true,
            doh_notice,
            composition,
            rule_hits,
            host_traffic,
            ..detection
        };
        if details != published {
            ui.set_home_details(details);
        }
    }
    fn read_activity(
        &mut self,
        owner: &AppRuntime,
        executor: &tokio::runtime::Handle,
        stamp: ReadStamp,
    ) -> Result<Option<ActivitySummary>, String> {
        if stamp.settling {
            return Ok(None);
        }
        if !stamp.running {
            return Ok(Some(ActivitySummary::default()));
        }
        if self.activity.is_none() {
            self.activity = Some(owner.stats.attach_desktop_activity(
                executor,
                owner.proxy.clone(),
                owner.config.clone(),
            )?);
        }
        owner
            .stats()
            .project_desktop_active(owner.proxy(), stamp.generation, ActivitySummary::read)
    }
}

#[cfg(desktop)]
fn reuse_equal_model<T: Clone + PartialEq>(next: &mut ModelRc<T>, published: &ModelRc<T>) {
    // Slint compares model handles by identity, so keep the live repeater model
    // when the projection produced the same rows in the same order.
    if next.row_count() == published.row_count() && next.iter().eq(published.iter()) {
        *next = published.clone();
    }
}

pub(super) fn home_doh_notice(lang: Lang, issue: Option<EncryptedDnsIssue>) -> HomeDohNotice {
    let (title, hint) = match issue {
        None => return HomeDohNotice::default(),
        Some(EncryptedDnsIssue::Failed) => ("encryptedDnsFailed", "encryptedDnsFailedHint"),
        Some(EncryptedDnsIssue::FakeIpFallback) => ("encryptedDnsFakeIp", "encryptedDnsFakeIpHint"),
    };
    HomeDohNotice {
        title: words(lang, "home", title).into(),
        hint: words(lang, "home", hint).into(),
        action: locale_catalog(lang)["settings"]["section"]["dns"]
            .as_str()
            .unwrap_or_default()
            .into(),
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum ActivityRead<T> {
    #[default]
    Loading,
    TooLarge,
    Unavailable,
    Ready(T),
}

pub(super) type HomeActivity = ActivityRead<ActivitySummary>;

impl<T> ActivityRead<T> {
    pub(crate) fn from_projection(
        read: Result<Option<T>, String>,
        owner: &AppRuntime,
        generation: u64,
    ) -> Self {
        match read {
            Ok(Some(summary)) => Self::Ready(summary),
            Ok(None)
                if owner
                    .stats()
                    .activity_snapshot_too_large(owner.proxy(), generation) =>
            {
                Self::TooLarge
            }
            Ok(None) => Self::Loading,
            Err(_) => Self::Unavailable,
        }
    }

    pub(crate) fn status_copy(&self, lang: Lang) -> (PageStatus, &'static str) {
        match self {
            Self::Ready(_) => (PageStatus::Ready, ""),
            Self::TooLarge => (
                PageStatus::Ready,
                words(lang, "connections", "snapshotTooLarge"),
            ),
            Self::Loading => (PageStatus::Loading, ""),
            Self::Unavailable => (PageStatus::Unavailable, ""),
        }
    }
}

impl ActivityRead<ActivitySummary> {
    #[cfg(mobile)]
    pub(super) fn analysis(&self, lang: Lang) -> HomeAnalysisCopy {
        let mut copy = HomeAnalysisCopy {
            direct_description: words(lang, "home", "directExitAddr").into(),
            sentinel_latency_reason: words(lang, "nodes", "speedTestSentinelExit").into(),
            close: words(lang, "common", "close").into(),
            back: words(lang, "mobileRules", "back").into(),
            search_hosts: words(lang, "home", "searchTopology").into(),
            ..Default::default()
        };
        let Self::Ready(summary) = self else {
            return copy;
        };
        let text = |key, count: usize| {
            words(lang, "mobileHome", key).replace("{{count}}", &count.to_string())
        };
        let more = |count| {
            if count == 0 {
                String::new()
            } else {
                text("ruleHitsViewAll", count)
            }
        };
        copy.outbounds_more = more(summary.composition.len()).into();
        copy.rules_more = more(summary.rules.len()).into();
        let outbound_total = sum_traffic(&summary.composition);
        if let Some(total) = outbound_total {
            if !summary.composition.is_empty() {
                copy.outbounds_total = format_bytes(total).into();
            }
            if total > 0 {
                copy.outbound_shares = ModelRc::new(VecModel::from(
                    summary
                        .composition
                        .iter()
                        .map(|(_, bytes)| chart_share(bytes.unwrap_or_default(), total))
                        .collect::<Vec<_>>(),
                ));
            }
        }
        let rule_total: u128 = summary
            .rules
            .iter()
            .map(|(_, count)| u128::from(*count))
            .sum();
        if rule_total > 0 {
            copy.rule_shares = ModelRc::new(VecModel::from(
                summary
                    .rules
                    .iter()
                    .map(|(_, count)| chart_share(u128::from(*count), rule_total))
                    .collect::<Vec<_>>(),
            ));
        }
        if summary.host_count > 0 {
            let ranked = summary.hosts.len();
            copy.hosts_count = summary.host_count as i32;
            copy.hosts_more = if summary.host_count > ranked {
                text("hostTrafficViewTop", ranked).into()
            } else {
                more(ranked).into()
            };
            copy.hosts_ranked = words(lang, "mobileHome", "hostTrafficCount")
                .replace("{{shown}}", &ranked.to_string())
                .replace("{{total}}", &summary.host_count.to_string())
                .into();
            let largest = summary
                .hosts
                .first()
                .and_then(|(_, bytes)| *bytes)
                .unwrap_or(0);
            copy.host_shares = ModelRc::new(VecModel::from(
                summary
                    .hosts
                    .iter()
                    .map(|(_, bytes)| chart_share(bytes.unwrap_or_default(), largest))
                    .collect::<Vec<_>>(),
            ));
            let listed_traffic = words(lang, "mobileHome", "listedHostsTotal");
            copy.host_preview_totals = ModelRc::new(VecModel::from(
                summary
                    .hosts
                    .iter()
                    .scan(Some(0u128), |total, (_, bytes)| {
                        *total = total
                            .zip(*bytes)
                            .map(|(sum, bytes)| sum.saturating_add(bytes));
                        let shown = total.map(format_bytes).unwrap_or_else(|| "—".into());
                        Some(format!("{listed_traffic} {shown}").into())
                    })
                    .collect::<Vec<_>>(),
            ));
        }
        copy
    }

    #[cfg(mobile)]
    pub(super) fn has_host_query(&self, query: &str) -> bool {
        matches!(self, Self::Ready(summary) if summary.host_query == query)
    }

    pub(super) fn pages(&self, lang: Lang) -> [PageData; 3] {
        if let Self::Ready(summary) = self {
            return summary.pages(lang);
        }
        let (status, message) = self.status_copy(lang);
        std::array::from_fn(|_| PageData {
            status,
            empty: message.into(),
            ..Default::default()
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ActivitySummary {
    composition: Vec<(String, Option<u128>)>,
    hosts: Vec<(String, Option<u128>)>,
    ruleable_hosts: BTreeSet<String>,
    #[cfg(any(mobile, test))]
    host_count: usize,
    host_query: String,
    rules: Vec<(ActivityRuleGroup, u64)>,
}

impl ActivitySummary {
    #[cfg(desktop)]
    pub(super) fn read(table: &StatsAggregator) -> Self {
        Self::filtered(table, "")
    }

    pub(super) fn filtered(table: &StatsAggregator, query: &str) -> Self {
        let mut composition = BTreeMap::new();
        let mut hosts = BTreeMap::new();
        let mut ruleable_hosts = BTreeSet::new();
        let mut rules = BTreeMap::<ActivityRuleGroup, u64>::new();
        for entry in table.active_entries() {
            let bytes = entry
                .upload
                .zip(entry.download)
                .map(|(upload, download)| u128::from(upload) + u128::from(download));
            let outbound = outbound_of(entry);
            let host = host_name_of(entry);
            if !host.trim().is_empty()
                && (query.is_empty()
                    || host.to_lowercase().contains(query)
                    || outbound.to_lowercase().contains(query))
            {
                if entry.metadata.as_ref().is_some_and(|metadata| {
                    metadata.host.as_deref().is_some_and(|value| value == host)
                        || metadata
                            .destination_ip
                            .as_deref()
                            .is_some_and(|value| value == host)
                }) && observed_host_rule_seed(&host).is_some()
                {
                    ruleable_hosts.insert(host.clone());
                }
                add_bytes(&mut hosts, host, bytes);
            }
            add_bytes(&mut composition, outbound, bytes);
            let count = rules
                .entry(ActivityRuleGroup::from_entry(entry))
                .or_default();
            *count = count.saturating_add(1);
        }
        let mut hosts = rank(hosts);
        #[cfg(any(mobile, test))]
        let host_count = hosts.len();
        hosts.truncate(HOST_RANK_LIMIT);
        let ruleable_hosts = hosts
            .iter()
            .map(|(host, _)| host)
            .filter(|host| ruleable_hosts.contains(*host))
            .cloned()
            .collect();
        Self {
            composition: rank(composition),
            hosts,
            ruleable_hosts,
            #[cfg(any(mobile, test))]
            host_count,
            host_query: query.to_owned(),
            rules: rank(rules),
        }
    }

    pub(super) fn pages(&self, lang: Lang) -> [PageData; 3] {
        let group_total = sum_traffic(&self.composition);
        let composition = page_rows(
            lang,
            self.composition.iter().map(|(outbound, bytes)| {
                let label = if outbound == "Direct" {
                    words(lang, "home", "routingDirect")
                } else {
                    outbound.as_str()
                };
                PageRow {
                    id: outbound.as_str().into(),
                    title: label.into(),
                    detail: bytes.map(format_bytes).unwrap_or_else(|| "—".into()).into(),
                    value: bytes
                        .zip(group_total)
                        .map(|(bytes, total)| format_share(bytes, total))
                        .unwrap_or_else(|| "—".into())
                        .into(),
                    ..Default::default()
                }
            }),
        );
        let host_traffic = self.hosts.iter().map(|(host, bytes)| PageRow {
            id: if self.ruleable_hosts.contains(host) {
                host.as_str().into()
            } else {
                "".into()
            },
            title: host.as_str().into(),
            value: bytes.map(format_bytes).unwrap_or_else(|| "—".into()).into(),
            ..Default::default()
        });
        let mut host_traffic = page_rows(lang, host_traffic);
        if !self.host_query.is_empty() {
            host_traffic.empty = words(lang, "home", "searchTopologyNoMatch").into();
        }
        let rule_hits = PageData {
            status: PageStatus::Ready,
            empty: words(lang, "connections", "noActive").into(),
            summary: if cfg!(mobile) {
                Default::default()
            } else {
                words(lang, "connections", "active").into()
            },
            rows: ModelRc::new(VecModel::from(
                self.rules
                    .iter()
                    .map(|(rule, count)| PageRow {
                        id: rule.key().into(),
                        title: rule.label(lang).into(),
                        value: count.to_string().into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )),
        };
        [composition, rule_hits, host_traffic]
    }
}

fn sum_traffic(rows: &[(String, Option<u128>)]) -> Option<u128> {
    rows.iter().try_fold(0u128, |total, (_, bytes)| {
        bytes.map(|bytes| total.saturating_add(bytes))
    })
}

#[cfg(mobile)]
fn chart_share(value: u128, total: u128) -> f32 {
    if total == 0 {
        0.0
    } else {
        (value as f64 / total as f64) as f32
    }
}

fn add_bytes(rows: &mut BTreeMap<String, Option<u128>>, key: String, bytes: Option<u128>) {
    let sum = rows.entry(key).or_insert(Some(0));
    *sum = sum.zip(bytes).map(|(sum, bytes)| sum.saturating_add(bytes));
}

fn rank<K: Ord, V: Ord>(rows: BTreeMap<K, V>) -> Vec<(K, V)> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    rows.sort_by(|(a, av), (b, bv)| bv.cmp(av).then_with(|| a.cmp(b)));
    rows
}

fn page_rows(lang: Lang, rows: impl Iterator<Item = PageRow>) -> PageData {
    PageData {
        status: PageStatus::Ready,
        empty: words(lang, "connections", "noActive").into(),
        rows: ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())),
        ..Default::default()
    }
}

fn format_share(bytes: u128, total: u128) -> String {
    let tenths = if total == 0 {
        0
    } else {
        ((bytes as f64 / total as f64) * 1_000.0).round() as u32
    };
    if tenths % 10 == 0 {
        format!("{}%", tenths / 10)
    } else {
        format!("{}.{}%", tenths / 10, tenths % 10)
    }
}

pub(super) fn format_bytes(bytes: u128) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    let mut divisor = 1;
    while unit + 1 < UNITS.len() && bytes / divisor >= 1024 {
        unit += 1;
        divisor *= 1024;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        let whole = bytes / divisor;
        let (precision, factor) = if whole >= 100 {
            (0, 1)
        } else if whole >= 10 {
            (1, 10)
        } else {
            (2, 100)
        };
        let rounded = whole * factor + ((bytes % divisor) * factor + divisor / 2) / divisor;
        if precision == 0 {
            format!("{} {}", rounded, UNITS[unit])
        } else {
            format!(
                "{}.{:0precision$} {}",
                rounded / factor,
                rounded % factor,
                UNITS[unit]
            )
        }
    }
}

const HOME_SERVICES: [(ServiceId, &str, &str); 7] = [
    (
        ServiceId::Chatgpt,
        "ChatGPT",
        include_str!("../../../assets/branding/apps/chatgpt.svg"),
    ),
    (
        ServiceId::Claude,
        "Claude",
        include_str!("../../../assets/branding/apps/claude.svg"),
    ),
    (
        ServiceId::Gemini,
        "Gemini",
        include_str!("../../../assets/branding/apps/gemini.svg"),
    ),
    (
        ServiceId::Netflix,
        "Netflix",
        include_str!("../../../assets/branding/apps/netflix.svg"),
    ),
    (
        ServiceId::Disney,
        "Disney+",
        include_str!("../../../assets/branding/apps/disney.svg"),
    ),
    (
        ServiceId::Tiktok,
        "TikTok",
        include_str!("../../../assets/branding/apps/tiktok.svg"),
    ),
    (
        ServiceId::Spotify,
        "Spotify",
        include_str!("../../../assets/branding/apps/spotify.svg"),
    ),
];

thread_local! {
    static MUTED_SERVICE_ICONS: [slint::Image; HOME_SERVICES.len()] =
        HOME_SERVICES.map(|(_, _, asset)| muted_service_icon(asset));
}

fn muted_service_icon(asset: &str) -> slint::Image {
    // Render the existing multicolor logo with the same saturation-only filter
    // as the original service tile, preserving transparency and internal detail.
    let Some(open) = asset.find('>') else {
        return slint::Image::default();
    };
    let Some(close) = asset.rfind("</svg>") else {
        return slint::Image::default();
    };
    let svg = format!(
        r#"{0}<defs><filter id="muted-service" color-interpolation-filters="sRGB"><feColorMatrix type="saturate" values="0"/></filter></defs><g filter="url(#muted-service)">{1}</g></svg>"#,
        &asset[..=open],
        &asset[open + 1..close],
    );
    slint::Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default()
}

pub(super) fn detection_page(
    lang: Lang,
    snapshot: Option<&UnlockSnapshot>,
    ip: Option<&HomeProxyIp>,
) -> HomeDetails {
    let unavailable = words(lang, "mobileHome", "noSamples");
    let mut rows = Vec::new();
    let mut services = Vec::with_capacity(ServiceId::ALL.len());
    let exit = ip
        .map(|ip| (ip.ip.to_string(), ip.region.as_deref()))
        .or_else(|| {
            let egress = snapshot?
                .egress
                .as_ref()
                .filter(|egress| !egress.ip.is_empty())?;
            Some((egress.ip.clone(), egress.region.as_deref()))
        });
    #[cfg(mobile)]
    let exit_flag = exit
        .as_ref()
        .and_then(|(_, region)| region.and_then(super::node_presentation::exit_flag))
        .unwrap_or_default();
    if let Some((address, region)) = exit {
        rows.push(PageRow {
            id: "exit-ip".into(),
            title: words(lang, "mobileHome", "exitIp").into(),
            detail: address.into(),
            value: region.unwrap_or_default().into(),
            ..Default::default()
        });
    }
    let home = &locale_catalog(lang)["home"];
    let labels = &home["unlockStatus"];
    for (index, (id, name, _)) in HOME_SERVICES.into_iter().enumerate() {
        let result = snapshot.and_then(|snapshot| snapshot.results.get(id.as_str()));
        let status = result.map_or(UnlockStatus::Idle, |r| r.status);
        let (key, tone) = match status {
            UnlockStatus::Idle => ("idle", ServiceTone::Idle),
            UnlockStatus::Checking => ("checking", ServiceTone::Checking),
            UnlockStatus::Ok => ("ok", ServiceTone::Available),
            UnlockStatus::Partial => ("partial", ServiceTone::Partial),
            UnlockStatus::Blocked => ("blocked", ServiceTone::Blocked),
            UnlockStatus::Restricted => ("restricted", ServiceTone::Restricted),
            UnlockStatus::Timeout => ("timeout", ServiceTone::Timeout),
        };
        let value = labels[key].as_str().unwrap_or(unavailable);
        let region = result
            .filter(|_| !matches!(status, UnlockStatus::Idle | UnlockStatus::Checking))
            .and_then(|result| result.region.as_deref())
            .filter(|region| !region.is_empty());
        services.push(HomeServiceBadge {
            id: id.as_str().into(),
            name: name.into(),
            status: match region {
                Some(region) => format!("{value} · {}", region.to_uppercase()).into(),
                None => value.into(),
            },
            reason: home["unlockStatusReason"][key]
                .as_str()
                .unwrap_or_default()
                .into(),
            muted_icon: if matches!(
                status,
                UnlockStatus::Idle | UnlockStatus::Timeout | UnlockStatus::Blocked
            ) {
                MUTED_SERVICE_ICONS.with(|icons| icons[index].clone())
            } else {
                slint::Image::default()
            },
            tone,
        });
        let Some(result) = result else { continue };
        rows.push(PageRow {
            id: id.as_str().into(),
            title: name.into(),
            detail: result.region.as_deref().unwrap_or_default().into(),
            value: value.into(),
            ..Default::default()
        });
    }
    let detection = PageData {
        status: PageStatus::Ready,
        empty: if snapshot.is_some() {
            unavailable
        } else {
            labels["idle"].as_str().unwrap_or(unavailable)
        }
        .into(),
        rows: ModelRc::new(VecModel::from(rows)),
        ..Default::default()
    };
    HomeDetails {
        detection,
        #[cfg(mobile)]
        exit_flag,
        services: ModelRc::new(VecModel::from(services)),
        last_check: snapshot
            .and_then(|s| s.checked_at)
            .map_or_else(Default::default, |checked| {
                super::relative_update(
                    lang,
                    checked,
                    crate::runtime::subscription_scheduler::now_ms(),
                )
                .into()
            }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[cfg(desktop)]
    #[test]
    fn idle_home_reuses_a_confirmed_read_but_retries_invalidations_and_live_data() {
        let stopped = ReadStamp {
            running: false,
            settling: false,
            generation: 1,
            detection_epoch: 1,
            privacy: Some(LogPrivacyStamp::new(0, false)),
            language: Lang::EnUS,
        };
        let live = ReadStamp {
            running: true,
            ..stopped
        };
        let now = Instant::now();
        assert!(stopped.can_reuse(Some(now), now));
        assert!(!stopped.can_reuse(None, now));
        assert!(live.can_reuse(Some(now + REFRESH_INTERVAL), now));
        assert!(!live.can_reuse(Some(now), now));
    }

    #[cfg(desktop)]
    #[test]
    fn home_keeps_equal_models_while_check_age_and_changed_rows_refresh() {
        let now = crate::runtime::subscription_scheduler::now_ms();
        let mut snapshot = UnlockSnapshot {
            checked_at: Some(now),
            ..Default::default()
        };
        snapshot.results.insert(
            ServiceId::Chatgpt.as_str().into(),
            polaris_unlock::UnlockResult::with_region(UnlockStatus::Blocked, Some("us".into())),
        );
        let published = detection_page(Lang::EnUS, Some(&snapshot), None);

        snapshot.checked_at = Some(now.saturating_sub(120_000));
        let mut aged = detection_page(Lang::EnUS, Some(&snapshot), None);
        reuse_equal_model(&mut aged.services, &published.services);
        reuse_equal_model(&mut aged.detection.rows, &published.detection.rows);
        assert_eq!(aged.services, published.services);
        assert_eq!(aged.detection.rows, published.detection.rows);
        assert_ne!(aged.last_check, published.last_check);

        snapshot.results.clear();
        let mut changed = detection_page(Lang::EnUS, Some(&snapshot), None);
        reuse_equal_model(&mut changed.services, &published.services);
        reuse_equal_model(&mut changed.detection.rows, &published.detection.rows);
        assert_ne!(changed.services, published.services);
        assert_eq!(changed.detection.rows.row_count(), 0);
    }

    #[test]
    fn encrypted_dns_notices_have_distinct_copy_and_share_the_settings_action() {
        for lang in [Lang::ZhCN, Lang::ZhTW, Lang::EnUS, Lang::Ru, Lang::Fa] {
            assert!(home_doh_notice(lang, None).title.is_empty());
            let failed = home_doh_notice(lang, Some(EncryptedDnsIssue::Failed));
            let fallback = home_doh_notice(lang, Some(EncryptedDnsIssue::FakeIpFallback));
            assert!(!failed.title.is_empty() && !failed.hint.is_empty());
            assert!(fallback.title.contains("FakeIP") && !fallback.hint.is_empty());
            assert_ne!(failed.title, fallback.title);
            assert_ne!(failed.hint, fallback.hint);
            assert!(!fallback.action.is_empty());
            assert_eq!(failed.action, fallback.action);
        }
    }

    #[test]
    fn an_independent_ip_receipt_remains_visible_without_a_service_receipt() {
        let ip = HomeProxyIp {
            ip: "2001:db8::11".parse().unwrap(),
            region: Some("TW".into()),
        };
        let view = detection_page(Lang::EnUS, None, Some(&ip)).detection;
        assert_eq!(view.rows.row_count(), 1);
        let rendered = view.rows.row_data(0).unwrap();
        assert_eq!(rendered.detail.as_str(), "2001:db8::11");
        assert_eq!(rendered.value.as_str(), "TW");
    }

    #[test]
    fn service_badges_distinguish_failure_reasons_and_hide_region_while_checking() {
        let mut snapshot = UnlockSnapshot::default();
        for (service, status) in [
            (ServiceId::Chatgpt, UnlockStatus::Blocked),
            (ServiceId::Claude, UnlockStatus::Restricted),
            (ServiceId::Gemini, UnlockStatus::Timeout),
            (ServiceId::Netflix, UnlockStatus::Checking),
        ] {
            snapshot.results.insert(
                service.as_str().into(),
                polaris_unlock::UnlockResult::with_region(status, Some("us".into())),
            );
        }
        let view = detection_page(Lang::EnUS, Some(&snapshot), None);
        let home = &locale_catalog(Lang::EnUS)["home"];
        for (index, (tone, reason)) in [
            (ServiceTone::Blocked, "blocked"),
            (ServiceTone::Restricted, "restricted"),
            (ServiceTone::Timeout, "timeout"),
        ]
        .into_iter()
        .enumerate()
        {
            let badge = view.services.row_data(index).unwrap();
            assert_eq!(badge.tone, tone);
            assert_eq!(
                badge.reason.as_str(),
                home["unlockStatusReason"][reason].as_str().unwrap()
            );
            assert!(badge.status.ends_with(" · US"));
        }
        let checking = view.services.row_data(3).unwrap();
        assert_eq!(checking.tone, ServiceTone::Checking);
        assert!(checking.reason.is_empty());
        assert_eq!(
            checking.status.as_str(),
            home["unlockStatus"]["checking"].as_str().unwrap()
        );
    }

    #[test]
    fn outbound_share_uses_the_complete_census_and_preserves_unknown_denominators() {
        let mut activity = ActivitySummary {
            composition: vec![("node".into(), Some(50)), ("Direct".into(), Some(150))],
            ..Default::default()
        };
        let [composition, ..] = activity.pages(Lang::EnUS);
        let rows: Vec<_> = composition.rows.iter().collect();
        assert_eq!(rows[0].value.as_str(), "25%");
        assert_eq!(rows[1].value.as_str(), "75%");
        activity.composition[1].1 = None;
        let [composition, ..] = activity.pages(Lang::EnUS);
        let measured = composition.rows.row_data(0).unwrap();
        assert_eq!(measured.detail.as_str(), "50 B");
        assert_eq!(measured.value.as_str(), "—");
        assert!(HomeActivity::Loading
            .pages(Lang::EnUS)
            .iter()
            .all(|data| data.status == PageStatus::Loading));
        let limit = words(Lang::EnUS, "connections", "snapshotTooLarge");
        assert!(!limit.is_empty());
        for page in HomeActivity::TooLarge.pages(Lang::EnUS) {
            assert_eq!(page.status, PageStatus::Ready);
            assert_eq!(page.empty.as_str(), limit);
            assert_eq!(page.rows.row_count(), 0);
        }
        assert!(HomeActivity::Ready(Default::default())
            .pages(Lang::EnUS)
            .iter()
            .all(|data| data.status == PageStatus::Ready && data.rows.row_count() == 0));
    }

    #[test]
    fn hosts_are_filtered_before_the_full_ranking_is_truncated() {
        use polaris_stats_engine::{
            ConnectionEventType, SingBoxConnection, SingBoxConnectionEvent, SingBoxConnectionEvents,
        };
        let events = (0..55)
            .map(|index| {
                let id = index.to_string();
                SingBoxConnectionEvent {
                    kind: ConnectionEventType::New,
                    id: id.clone(),
                    connection: Some(SingBoxConnection {
                        id,
                        domain: format!("host-{index}.example"),
                        chain_list: vec![if index == 54 {
                            "matching-outbound"
                        } else {
                            "other"
                        }
                        .into()],
                        uplink_total: i64::from(55 - index),
                        ..Default::default()
                    }),
                    ..Default::default()
                }
            })
            .collect();
        let mut table = StatsAggregator::new();
        table.on_connection_events(
            &SingBoxConnectionEvents {
                reset: true,
                events,
            },
            0,
        );

        let all = ActivitySummary::filtered(&table, "");
        assert_eq!(all.host_count, 55);
        assert_eq!(all.hosts.len(), HOST_RANK_LIMIT);
        assert!(!all.hosts.iter().any(|(host, _)| host == "host-54.example"));
        let filtered = ActivitySummary::filtered(&table, "matching-outbound");
        assert_eq!(filtered.host_count, 1);
        assert_eq!(filtered.hosts[0].0, "host-54.example");
        assert_eq!(filtered.composition, all.composition);
        assert!(filtered.rules == all.rules);
    }

    #[test]
    fn a_rule_named_like_a_domain_cannot_mint_a_home_host_action() {
        use polaris_stats_engine::{
            SingBoxConnection, SingBoxConnectionEvent, SingBoxConnectionEvents,
        };

        let mut table = StatsAggregator::new();
        table.on_connection_events(
            &SingBoxConnectionEvents {
                reset: true,
                events: vec![
                    SingBoxConnectionEvent {
                        id: "observed".into(),
                        connection: Some(SingBoxConnection {
                            id: "observed".into(),
                            domain: "real.example".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    SingBoxConnectionEvent {
                        id: "fallback".into(),
                        connection: Some(SingBoxConnection {
                            id: "fallback".into(),
                            rule: "looks-like-a-host.example".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                ],
            },
            0,
        );
        let summary = ActivitySummary::filtered(&table, "");
        assert!(summary.ruleable_hosts.contains("real.example"));
        assert!(!summary.ruleable_hosts.contains("looks-like-a-host.example"));
    }

    #[test]
    fn partial_byte_counters_do_not_render_as_measured_zero() {
        let mut rows = BTreeMap::new();
        add_bytes(&mut rows, "partial".into(), Some(42));
        add_bytes(&mut rows, "zero".into(), Some(0));
        add_bytes(&mut rows, "partial".into(), None);
        add_bytes(&mut rows, "partial".into(), Some(0));
        assert_eq!(
            rank(rows),
            vec![("zero".to_string(), Some(0)), ("partial".to_string(), None)]
        );
    }
}
