//! A native in-process reader of the live sing-box Dashboard capability.
//! The component receives display fields only. Its control transport and
//! credentials stay with the admitted Core management epoch.

mod appearance_view;
mod deprecation;
mod endpoints;
mod log_projection;
mod management;
mod overview;
mod panel_appearance;
mod remote;
mod terminal;
mod tools;
mod usbip;

use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{cell::RefCell, future::Future};

use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeViewCursor, RateSample,
};
use polaris_singbox_grpc::{
    daemon::{self, Group, LogLevel},
    SNAPSHOT_TIMEOUT,
};
use polaris_slint_desktop_update_window::{
    DashboardDetail, DashboardEndpoint, DashboardFrame, DashboardPeer, DashboardRow,
    DashboardSample, DashboardToolResult, HomeModel, SingBoxDashboard, TaildropModel, VpnAuthModel,
};
use polaris_stats_engine::{created_at_to_rfc3339, ClosedConnectionEntry, ConnectionEntry};
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel,
};

use crate::commands::config::{project_unlocked_ui_view, with_log_view_privacy};
use crate::commands::vpn::VpnChallengeKey;
use crate::i18n::{self, Lang};
use crate::runtime::management_api::{SelectorWriteFence, SELECTOR_WRITE_FENCE};
use crate::runtime::proxy::runtime_config::api_handoff::ApiRelayEpoch;
use crate::runtime::proxy::ProxyRuntime;
use crate::runtime::{
    stats::{DashboardCoreStatus, DesktopActivityLease, DesktopStatsLease},
    AppRuntime,
};
use crate::slint_desktop::{projection::observe_rate, SlintDesktopHost};
use crate::slint_host::connection_display::{self, ConnectionRates};
use crate::slint_host::{retain_rows, ActivityRead};
use log_projection::{visible_log_tail, LocalLogs, LogLine, LogRows};

thread_local! {
    static MOUNTED: RefCell<Option<Mounted>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Default)]
struct CoreLogReset {
    cursor: u64,
    revision: u64,
}

static CORE_LOG_RESET: LazyLock<tokio::sync::watch::Sender<CoreLogReset>> =
    LazyLock::new(|| tokio::sync::watch::channel(CoreLogReset::default()).0);

pub(crate) fn observe_core_log_reset() {
    let (_, cursor) = crate::logging::snapshot_with_cursor(Some(0));
    CORE_LOG_RESET.send_modify(|boundary| {
        boundary.cursor = boundary.cursor.max(cursor);
        boundary.revision = boundary.revision.wrapping_add(1);
    });
    DashboardHost::endpoint_changed();
}

struct Mounted {
    window: SingBoxDashboard,
    _refresh: Timer,
    activity: Arc<Mutex<ActivityView>>,
    traffic_state: Option<Arc<Mutex<HomeApplicationState>>>,
}

// Existing page identifiers are shared with the action admission checks.
const OVERVIEW_PAGE: i32 = 5;
const SERVERS_PAGE: i32 = 7;

#[derive(Default, PartialEq, Eq)]
struct Reading {
    overview: Option<OverviewReading>,
    remote_rate: Option<RemoteRate>,
    tool_outbounds: Option<Arc<[tools::Outbound]>>,
    endpoints: Vec<endpoints::Endpoint>,
    mode: String,
    modes: Vec<String>,
    active: String,
    rows: Vec<Row>,
    connection_matched: usize,
    connection_problem: Option<ActivityRead<()>>,
    log_revision: u64,
    log_rows: LogRows,
    default_log_level: Option<LogLevel>,
}

#[derive(PartialEq, Eq)]
struct OverviewReading {
    status: DashboardCoreStatus,
    version: Option<String>,
    uptime: Option<u64>,
}

#[derive(PartialEq, Eq)]
struct RemoteRate {
    started_at: u64,
    observed_at_ms: u64,
    measured: Option<(u64, u64)>,
}

#[derive(Default)]
struct RemoteTraffic {
    started_at: Option<u64>,
    state: HomeApplicationState,
    cursor: HomeViewCursor,
}

impl RemoteTraffic {
    fn update(&mut self, window: &SingBoxDashboard, rate: &RemoteRate) {
        let same_run = self.started_at.replace(rate.started_at) == Some(rate.started_at);
        // The reported Go service start identifies remote history. PID is
        // local-only metadata and is never displayed or used here.
        self.state.observe_core(
            CorePhase::Running(CoreRun {
                generation: rate.started_at,
                pid: 0,
                started_at: rate.started_at,
            }),
            ExitLabel::Unknown,
        );
        let now = SlintDesktopHost::home_traffic_now_ms();
        self.state.observe_rates(RateSample {
            generation: rate.started_at,
            observed_at_ms: rate.observed_at_ms,
            measured: if same_run { rate.measured } else { None },
        });
        if let Some(chart) = self.state.view_since_at(&mut self.cursor, now) {
            window.set_traffic(HomeModel {
                upload: chart.upload_text.into(),
                download: chart.download_text.into(),
                upload_path: chart.upload_path.into(),
                download_path: chart.download_path.into(),
                traffic_axis_upper: chart.traffic_axis_upper.unwrap_or_default().into(),
                ..HomeModel::default()
            });
        }
        window.set_show_traffic(true);
    }
}

#[derive(Clone, Default)]
struct CoreIdentity {
    version: Option<String>,
    started_at_ms: Option<u64>,
}

struct CoreIdentityReceipt {
    epoch: Weak<ApiRelayEpoch>,
    read_at: Instant,
    identity: CoreIdentity,
}

#[derive(Default)]
struct DashboardIo {
    core_identity: Option<CoreIdentityReceipt>,
    tool_outbounds: Option<OutboundsReceipt>,
}

struct OutboundsReceipt {
    epoch: Weak<ApiRelayEpoch>,
    read_at: Instant,
    choices: Option<Arc<[tools::Outbound]>>,
}

impl DashboardIo {
    async fn tool_outbounds(
        &mut self,
        proxy: &ProxyRuntime,
        epoch: &Arc<ApiRelayEpoch>,
        port: u16,
    ) -> Option<Arc<[tools::Outbound]>> {
        let epoch_ref = Arc::downgrade(epoch);
        if let Some(receipt) = self.tool_outbounds.as_ref().filter(|receipt| {
            receipt.epoch.ptr_eq(&epoch_ref)
                && (receipt.choices.is_some() || receipt.read_at.elapsed() < Duration::from_secs(5))
        }) {
            return receipt.choices.clone();
        }
        let client = proxy.verified_dashboard_client(port, epoch)?;
        let choices = client
            .first_outbounds_snapshot()
            .await
            .ok()
            .map(tools::Outbound::from_core);
        if proxy.dashboard_epoch_is_current(epoch) {
            self.tool_outbounds = Some(OutboundsReceipt {
                epoch: epoch_ref,
                read_at: Instant::now(),
                choices: choices.clone(),
            });
            choices
        } else {
            None
        }
    }

    async fn core_identity(
        &mut self,
        proxy: &ProxyRuntime,
        epoch: &Arc<ApiRelayEpoch>,
        port: u16,
    ) -> CoreIdentity {
        let epoch_ref = Arc::downgrade(epoch);
        if let Some(receipt) = self.core_identity.as_ref().filter(|receipt| {
            receipt.epoch.ptr_eq(&epoch_ref) && receipt.read_at.elapsed() < Duration::from_secs(10)
        }) {
            return receipt.identity.clone();
        }
        let Some(client) = proxy.verified_dashboard_client(port, epoch) else {
            return CoreIdentity::default();
        };
        let (version, start) = tokio::join!(client.get_version(), client.get_started_at());
        if !proxy.dashboard_epoch_is_current(epoch) {
            return CoreIdentity::default();
        }
        let identity = CoreIdentity {
            version: version
                .ok()
                .map(|reply| reply.version)
                .filter(|version| !version.trim().is_empty()),
            started_at_ms: start
                .ok()
                .and_then(|start| u64::try_from(start).ok())
                .filter(|start| *start > 0),
        };
        self.core_identity = Some(CoreIdentityReceipt {
            epoch: epoch_ref,
            read_at: Instant::now(),
            identity: identity.clone(),
        });
        identity
    }
}

#[derive(PartialEq, Eq)]
struct ReadQuery {
    page: i32,
    connections: ConnectionQuery,
    endpoint: String,
}

impl ReadQuery {
    fn from_window(window: &SingBoxDashboard, page: i32) -> Self {
        Self {
            page,
            connections: ConnectionQuery::from_window(window, page),
            endpoint: if page == tools::PAGE && window.get_tool_type() == 2 {
                window.get_tool_endpoint().to_string()
            } else {
                String::new()
            },
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct ConnectionQuery {
    search: String,
    sort: ConnectionOrder,
    include_ended: bool,
    expanded_id: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionOrder {
    Total,
    Rate,
    #[default]
    #[serde(other)]
    Newest,
}

impl ConnectionOrder {
    fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Total,
            2 => Self::Rate,
            _ => Self::Newest,
        }
    }

    fn index(self) -> i32 {
        match self {
            Self::Newest => 0,
            Self::Total => 1,
            Self::Rate => 2,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionScope {
    Closed,
    All,
    #[default]
    #[serde(other)]
    Active,
}

impl ConnectionScope {
    fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Closed,
            2 => Self::All,
            _ => Self::Active,
        }
    }

    fn index(self) -> i32 {
        match self {
            Self::Active => 0,
            Self::Closed => 1,
            Self::All => 2,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct ConnectionPreferences {
    scope: ConnectionScope,
    order: ConnectionOrder,
}

impl ConnectionQuery {
    fn from_window(window: &SingBoxDashboard, page: i32) -> Self {
        if !matches!(page, 0 | 1) {
            return Self::default();
        }
        Self {
            search: window.get_connection_search().trim().to_lowercase(),
            sort: ConnectionOrder::from_index(window.get_connection_sort()),
            include_ended: page == 0 && window.get_connection_include_ended(),
            expanded_id: window.get_connection_expanded().to_string(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct LogFilter {
    query: String,
    level: i32,
}

impl LogFilter {
    fn from_window(window: &SingBoxDashboard) -> Self {
        Self {
            query: window.get_log_search().trim().to_lowercase(),
            level: window.get_log_level(),
        }
    }

    fn accepts(&self, row: &LogLine, default: Option<LogLevel>) -> bool {
        log_priority(row.level) <= self.ceiling(default)
            && (self.query.is_empty() || row.title.to_lowercase().contains(&self.query))
    }

    fn matching<'a>(&'a self, reading: &'a Reading) -> impl Iterator<Item = &'a LogLine> {
        reading
            .log_rows
            .lines
            .iter()
            .filter(|row| self.accepts(row, reading.default_log_level))
    }

    fn ceiling(&self, default: Option<LogLevel>) -> i32 {
        match self.level {
            1 => LogLevel::Error as i32,
            2 => LogLevel::Warn as i32,
            3 => LogLevel::Info as i32,
            4 => LogLevel::Debug as i32,
            5 => LogLevel::Trace as i32,
            _ => (default.unwrap_or(LogLevel::Trace) as i32).max(LogLevel::Error as i32),
        }
    }
}

fn log_priority(value: &str) -> i32 {
    (match value {
        "fatal" => LogLevel::Fatal,
        "error" => LogLevel::Error,
        "warn" => LogLevel::Warn,
        "info" => LogLevel::Info,
        "debug" => LogLevel::Debug,
        _ => LogLevel::Trace,
    }) as i32
}

#[derive(Default, PartialEq, Eq)]
struct Row {
    title: String,
    detail: String,
    value: String,
    connection_id: String,
    connection_details_id: String,
    connection_ended: bool,
    details: Vec<(&'static str, &'static str, String)>,
    choices: Vec<String>,
    selected: String,
    can_test: bool,
    expanded: bool,
    samples: Vec<GroupSample>,
}

#[derive(PartialEq, Eq)]
struct GroupSample {
    member: String,
    kind: String,
    latency: Option<i32>,
}

#[derive(Clone, Copy)]
enum LocalTailnetView<'a> {
    Manage,
    Inbox,
    Send(&'a str),
}

impl LocalTailnetView<'_> {
    fn is_offered(self, endpoint: &endpoints::Endpoint) -> bool {
        endpoint.manage_local_tailscale
            && match self {
                Self::Manage => true,
                Self::Inbox => endpoint.taildrop_available,
                Self::Send(peer_id) => {
                    endpoint.taildrop_available
                        && endpoint
                            .peers
                            .iter()
                            .any(|peer| peer.taildrop_id.as_deref() == Some(peer_id))
                }
            }
    }
}

#[derive(Clone)]
enum DashboardSource {
    Local {
        epoch: Arc<ApiRelayEpoch>,
        port: u16,
    },
    Remote(Arc<remote::Server>),
}

impl DashboardSource {
    fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local { epoch: a, port: ap }, Self::Local { epoch: b, port: bp }) => {
                ap == bp && Arc::ptr_eq(a, b)
            }
            (Self::Remote(a), Self::Remote(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    fn is_local(&self) -> bool {
        matches!(self, Self::Local { .. })
    }

    fn is_current(&self, proxy: &ProxyRuntime) -> bool {
        match self {
            Self::Local { epoch, .. } => proxy.dashboard_epoch_is_current(epoch),
            Self::Remote(_) => true,
        }
    }

    fn client(&self, runtime: &AppRuntime) -> Option<management::Client> {
        match self {
            Self::Local { epoch, port } => runtime
                .proxy()
                .verified_dashboard_client(*port, epoch)
                .map(management::Client::Local),
            Self::Remote(server) => {
                Some(management::Client::Remote(remote_client(runtime, server)))
            }
        }
    }
}

fn remote_client(runtime: &AppRuntime, server: &Arc<remote::Server>) -> remote::Client {
    remote::Client {
        server: Arc::clone(server),
        http: runtime.http().client().clone(),
        language: i18n::runtime_lang(Some(runtime)).code(),
    }
}

#[derive(Clone)]
struct ConnectionAuthority {
    source: DashboardSource,
    privacy: crate::logging::ui_lease::LogPrivacyStamp,
    page: i32,
    presentation: Presentation,
    log_clock: Option<tokio::sync::watch::Receiver<remote::LogClock>>,
}

impl ConnectionAuthority {
    fn target_is(
        &self,
        source: &DashboardSource,
        privacy: crate::logging::ui_lease::LogPrivacyStamp,
        page: i32,
    ) -> bool {
        self.page == page && self.privacy == privacy && self.source.same_as(source)
    }

    fn log_revision(&self) -> Option<u64> {
        if self.source.is_local() {
            Some(CORE_LOG_RESET.borrow().revision)
        } else {
            self.log_clock.as_ref().map(|clock| clock.borrow().revision)
        }
    }

    fn authorizes(&self, view: &Self) -> bool {
        self.presentation.same_as(&view.presentation) && self.presentation.is_current()
    }
}

#[derive(Clone)]
struct Presentation(Arc<tokio::sync::watch::Sender<bool>>);

impl Presentation {
    fn new() -> Self {
        Self(Arc::new(tokio::sync::watch::channel(true).0))
    }

    fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn is_current(&self) -> bool {
        *self.0.borrow()
    }

    fn revoke(&self) {
        self.0.send_replace(false);
    }

    async fn while_current<F: Future>(&self, future: F) -> Option<F::Output> {
        let mut signal = self.0.subscribe();
        tokio::select! {
            biased;
            _ = signal.wait_for(|current| !*current) => None,
            result = future => Some(result),
        }
    }
}

#[derive(Default)]
struct ActivityView {
    servers: remote::Servers,
    warnings: Option<deprecation::Warnings>,
    server_probe: Option<Presentation>,
    remote_connections: Option<remote::Connections>,
    remote_logs: Option<remote::Logs>,
    remote_status: Option<remote::Status>,
    usbip: Option<usbip::Status>,
    remote_traffic: RemoteTraffic,
    remote_tools: Arc<tokio::sync::Mutex<remote::ToolsCache>>,
    endpoint_auth: Option<remote::Auth>,
    remote_taildrop: Option<remote::TaildropInbox>,
    endpoint_auth_serial: u64,
    remote_handled: Option<(Weak<remote::Server>, String, remote::Challenge)>,
    lease: Option<DesktopActivityLease>,
    rate_lease: Option<DesktopStatsLease>,
    traffic_cursor: HomeViewCursor,
    connection_rates: Arc<Mutex<ConnectionRates>>,
    tool_run: Option<Presentation>,
    ssh: terminal::Sessions,
    minimized: bool,
    ssh_logins: terminal::RemoteLogins,
    refresh_tool_outbounds: bool,
    target: Option<ConnectionAuthority>,
    reading: bool,
    authority: Option<ConnectionAuthority>,
    rendered: Option<(Lang, bool, Arc<Reading>)>,
    frozen_logs: Option<Arc<Reading>>,
    local_logs: Arc<Mutex<LocalLogs>>,
}

impl ActivityView {
    fn detach_remote_listeners(&mut self) {
        self.remote_connections = None;
        self.remote_logs = None;
        self.remote_status = None;
    }

    fn cancel_tool(&mut self) -> bool {
        if let Some(run) = self.tool_run.take() {
            run.revoke();
            true
        } else {
            false
        }
    }

    fn revoke_presentation(&mut self) {
        self.minimized = false;
        self.ssh.clear();
        self.revoke_page();
    }

    fn revoke_page(&mut self) {
        self.cancel_tool();
        self.usbip = None;
        if let Some(probe) = self.server_probe.take() {
            probe.revoke();
        }
        if let Some(target) = self.target.take() {
            target.presentation.revoke();
            if target.page == 0 {
                self.connection_rates = Arc::default();
            }
        }
        self.endpoint_auth = None;
        self.remote_taildrop = None;
        self.authority = None;
        self.rendered = None;
        self.frozen_logs = None;
        self.local_logs = Arc::default();
        self.remote_traffic = RemoteTraffic::default();
        self.reading = false;
    }

    fn visible_logs(&self) -> Option<(Lang, bool, Arc<Reading>)> {
        let (lang, dark, reading) = self.rendered.as_ref()?;
        Some((
            *lang,
            *dark,
            Arc::clone(self.frozen_logs.as_ref().unwrap_or(reading)),
        ))
    }

    fn accept_reading(
        &mut self,
        page: i32,
        lang: Lang,
        dark: bool,
        reading: Reading,
    ) -> Option<Arc<Reading>> {
        let same_chrome = self
            .rendered
            .as_ref()
            .is_some_and(|(previous, was_dark, _)| *previous == lang && *was_dark == dark);
        if self
            .frozen_logs
            .as_ref()
            .is_some_and(|frozen| page != 4 || frozen.log_revision != reading.log_revision)
        {
            self.frozen_logs = None;
        }
        if same_chrome
            && self
                .rendered
                .as_ref()
                .is_some_and(|(_, _, old)| **old == reading)
        {
            return None;
        }
        let reading = Arc::new(reading);
        self.rendered = Some((lang, dark, reading.clone()));
        match &self.frozen_logs {
            Some(_) if same_chrome => None,
            Some(frozen) => Some(frozen.clone()),
            None => Some(reading),
        }
    }

    fn suspend_traffic(&mut self, state: Option<&Arc<Mutex<HomeApplicationState>>>) {
        if let Some(lease) = self.rate_lease.take() {
            lease.set_visible(false);
            if !lease.other_visible() {
                if let Some(state) = state {
                    state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clear_unmeasured();
                }
            }
        }
        self.traffic_cursor = HomeViewCursor::default();
    }
}

impl Drop for ActivityView {
    fn drop(&mut self) {
        self.revoke_presentation();
    }
}

enum DashboardAction {
    CloseConnection(String),
    CloseAllConnections,
    ClearLogs,
    SaveLogs { text: String, revision: u64 },
    SelectGroup(String, String),
    SelectMode(String),
    TestGroup(String),
    SetGroupExpanded(String, bool),
    TestMember(String, String),
    RemoteTailnet(endpoints::RemoteTailAction),
}

type FocusTailscale = Box<dyn Fn(&str, u64) -> bool + Send + Sync>;
type FocusTaildrop = Box<dyn Fn(&str, u64, Option<&str>) -> bool + Send + Sync>;

pub(crate) struct DashboardHost {
    runtime: Weak<AppRuntime>,
    executor: tokio::runtime::Handle,
    terminal_preferences: terminal::Preferences,
    traffic_state: OnceLock<Arc<Mutex<HomeApplicationState>>>,
    appearance: Box<dyn Fn() -> (Lang, bool) + Send + Sync>,
    focus_vpn_auth: Box<dyn Fn(VpnChallengeKey) -> bool + Send + Sync>,
    focus_tailscale: FocusTailscale,
    focus_taildrop: FocusTaildrop,
    // One Dashboard read or action may own the management API at a time, even
    // when the previous window is still unwinding after a close.
    io: tokio::sync::Mutex<DashboardIo>,
}

impl DashboardHost {
    pub(crate) fn new(
        runtime: Weak<AppRuntime>,
        executor: tokio::runtime::Handle,
        appearance: impl Fn() -> (Lang, bool) + Send + Sync + 'static,
        focus_vpn_auth: impl Fn(VpnChallengeKey) -> bool + Send + Sync + 'static,
        focus_tailscale: impl Fn(&str, u64) -> bool + Send + Sync + 'static,
        focus_taildrop: impl Fn(&str, u64, Option<&str>) -> bool + Send + Sync + 'static,
    ) -> Self {
        let terminal_preferences = terminal::Preferences::new(
            runtime
                .upgrade()
                .map(|runtime| runtime.config().dir().to_owned()),
        );
        Self {
            runtime,
            executor,
            terminal_preferences,
            traffic_state: OnceLock::new(),
            appearance: Box::new(appearance),
            focus_vpn_auth: Box::new(focus_vpn_auth),
            focus_tailscale: Box::new(focus_tailscale),
            focus_taildrop: Box::new(focus_taildrop),
            io: tokio::sync::Mutex::new(DashboardIo::default()),
        }
    }

    pub(crate) fn bind_traffic_state(&self, state: Arc<Mutex<HomeApplicationState>>) {
        let _ = self.traffic_state.set(state);
    }

    /// The settings action is the only user-facing open. An existing window
    /// is focused, and a background Core handoff only refreshes that same view.
    pub(crate) fn open(self: &Arc<Self>) -> Result<bool, String> {
        let runtime = self.runtime.upgrade().ok_or("application has stopped")?;
        let available = runtime
            .proxy()
            .verified_dashboard_endpoint()
            .and_then(|endpoint| endpoint.native_port())
            .is_some();
        if !unlocked() {
            return Ok(false);
        }
        let existing =
            MOUNTED.with_borrow(|slot| slot.as_ref().map(|mount| mount.window.as_weak()));
        if let Some(window) = existing.and_then(|weak| weak.upgrade()) {
            window
                .window()
                .with_winit_window(super::focus_existing_window);
            window.invoke_refresh();
            return Ok(true);
        }
        if !available {
            return Ok(false);
        }
        let mounted = {
            let window = SingBoxDashboard::new().map_err(|error| error.to_string())?;
            let (locale, dark) = self.panel_appearance(&window);
            let preferences = self.terminal_preferences.connections();
            window.set_connection_scope(preferences.scope.index());
            window.set_connection_sort(preferences.order.index());
            Self::apply(&window, locale, dark, OVERVIEW_PAGE, Message::Loading);
            self.render_overview_layout(&window, locale);
            let weak = window.as_weak();
            let activity = Arc::new(Mutex::new(ActivityView::default()));
            let refresh = {
                let activity = activity.clone();
                let owner = self.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        owner.refresh(&window, &activity);
                    }
                }
            };
            window.on_refresh({
                let activity = activity.clone();
                let weak = window.as_weak();
                let refresh = refresh.clone();
                move || {
                    if weak
                        .upgrade()
                        .is_some_and(|window| window.get_page() == tools::PAGE)
                    {
                        if let Ok(mut view) = activity.lock() {
                            if view.tool_run.is_none() {
                                view.authority = None;
                                view.rendered = None;
                                view.refresh_tool_outbounds = true;
                            }
                        }
                    }
                    refresh();
                }
            });
            window.on_retry_connection({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade().filter(presented) else {
                        return;
                    };
                    if !window.get_frame().status_is_error
                        || !unlocked()
                        || window.get_page() == SERVERS_PAGE
                    {
                        return;
                    }
                    {
                        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                        if view.servers.active().is_none() {
                            return;
                        }
                        view.detach_remote_listeners();
                        view.revoke_presentation();
                        view.refresh_tool_outbounds = true;
                    }
                    owner.refresh(&window, &activity);
                }
            });
            window.on_tool_start({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        owner.start_tool(&window, &activity, None);
                    }
                }
            });
            window.on_tool_peer_ping({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |ip| {
                    if let Some(window) = weak.upgrade() {
                        owner.start_tool(&window, &activity, ip.as_str().parse().ok());
                    }
                }
            });
            window.on_copy_peer_address({
                let weak = window.as_weak();
                let activity = activity.clone();
                let owner = self.clone();
                move |peer, index, value| {
                    let Some(window) = weak.upgrade().filter(presented) else {
                        return;
                    };
                    let Some(runtime) = owner.runtime.upgrade() else {
                        return;
                    };
                    owner.copy_peer_address(
                        &runtime,
                        &window,
                        &activity,
                        peer.as_str(),
                        index,
                        value.as_str(),
                    );
                }
            });
            window.on_tool_cancel({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade() else { return };
                    if activity.lock().is_ok_and(|mut view| view.cancel_tool()) {
                        let mut canceled = tools::canceled(owner.panel_language());
                        canceled.rows = window.get_tool_result().rows;
                        window.set_tool_result(canceled);
                    }
                }
            });
            window.on_tool_type_changed({
                let activity = activity.clone();
                let weak = window.as_weak();
                move || {
                    if let Ok(mut view) = activity.lock() {
                        view.cancel_tool();
                        view.ssh.clear();
                        view.endpoint_auth = None;
                    }
                    if let Some(window) = weak.upgrade() {
                        terminal::clear(&window);
                        window.set_vpn_auth(VpnAuthModel::default());
                        window.set_tool_outbound_tag("".into());
                        window.set_tool_result(DashboardToolResult::default());
                    }
                }
            });
            window.on_tool_endpoint_changed({
                let activity = activity.clone();
                let weak = window.as_weak();
                let refresh = refresh.clone();
                move || {
                    if let Ok(mut view) = activity.lock() {
                        view.cancel_tool();
                        view.ssh.clear();
                        view.endpoint_auth = None;
                        view.remote_taildrop = None;
                        view.rendered = None;
                    }
                    if let Some(window) = weak.upgrade() {
                        terminal::clear(&window);
                        window.set_vpn_auth(VpnAuthModel::default());
                        window.set_remote_taildrop_open(false);
                        window.set_remote_taildrop(TaildropModel::default());
                        window.set_tool_result(DashboardToolResult::default());
                    }
                    refresh();
                }
            });
            window.on_tool_manage_tailscale({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        owner.focus_local_tailscale(&window, &activity, LocalTailnetView::Manage);
                    }
                }
            });
            window.on_tool_taildrop({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |peer| {
                    let Some(window) = weak.upgrade() else { return };
                    let remote = activity.lock().is_ok_and(|view| {
                        view.authority
                            .as_ref()
                            .is_some_and(|authority| !authority.source.is_local())
                    });
                    if remote {
                        owner.open_remote_taildrop(
                            &window,
                            &activity,
                            (!peer.is_empty()).then_some(peer.as_str()),
                        );
                        return;
                    }
                    let destination = if peer.is_empty() {
                        LocalTailnetView::Inbox
                    } else {
                        LocalTailnetView::Send(&peer)
                    };
                    owner.focus_local_tailscale(&window, &activity, destination);
                }
            });
            window.on_remote_taildrop_requested({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |action, name, sender| {
                    if let Some(window) = weak.upgrade() {
                        owner.remote_inbox_action(&window, &activity, action, &name, &sender);
                    }
                }
            });
            window.window().on_winit_window_event({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |_, event| {
                    if let WindowEvent::DroppedFile(path) = event {
                        if let Some(window) = weak
                            .upgrade()
                            .filter(|window| window.get_remote_taildrop_open())
                        {
                            owner.remote_taildrop_file_dropped(&window, &activity, path);
                            return EventResult::PreventDefault;
                        }
                    }
                    EventResult::Propagate
                }
            });
            self.bind_endpoint_auth(&window, &activity);
            window.on_tool_endpoint_auth({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    if let Some(window) = weak.upgrade() {
                        owner.focus_endpoint_auth(&window, &activity);
                    }
                }
            });
            window.on_tool_remote_tailnet({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |logout, stable_id| {
                    let Some(window) = weak.upgrade() else {
                        return;
                    };
                    let selected = window.get_tool_endpoint();
                    if window.get_page() != tools::PAGE
                        || window.get_tool_type() != 2
                        || !presented(&window)
                    {
                        return;
                    }
                    let admitted = activity.lock().ok().and_then(|mut view| {
                        let authority = view.authority.clone()?;
                        if authority.source.is_local() || view.tool_run.is_some() {
                            return None;
                        }
                        let entry = view
                            .rendered
                            .as_ref()?
                            .2
                            .endpoints
                            .iter()
                            .find(|endpoint| endpoint.key == selected.as_str())?;
                        let action = if logout {
                            endpoints::RemoteTailAction::Logout {
                                endpoint: entry.tag.clone(),
                            }
                        } else {
                            endpoints::RemoteTailAction::Exit {
                                endpoint: entry.tag.clone(),
                                stable_id: stable_id.to_string(),
                            }
                        };
                        if !action.is_offered(entry) {
                            return None;
                        }
                        view.refresh_tool_outbounds = true;
                        Some((authority, action))
                    });
                    if let Some((authority, action)) = admitted {
                        owner.dispatch(&window, authority, DashboardAction::RemoteTailnet(action));
                    }
                }
            });
            window.on_connection_query_changed({
                let activity = activity.clone();
                let refresh = refresh.clone();
                move || {
                    if let Ok(mut view) = activity.lock() {
                        view.rendered = None;
                    }
                    refresh();
                }
            });
            window.on_connection_preferences_changed({
                let owner = self.clone();
                let weak = window.as_weak();
                move || {
                    let Some(window) = weak.upgrade().filter(presented) else {
                        return;
                    };
                    if !matches!(window.get_page(), 0 | 1) || !unlocked() {
                        return;
                    }
                    let saved = owner
                        .terminal_preferences
                        .set_connections(ConnectionPreferences {
                            scope: ConnectionScope::from_index(window.get_connection_scope()),
                            order: ConnectionOrder::from_index(window.get_connection_sort()),
                        });
                    if !saved {
                        window.set_action_feedback(
                            words(owner.panel_language(), "dashboardAppearance", "saveFailed")
                                .into(),
                        );
                    }
                }
            });
            window.on_close_connection({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |id| {
                    let Some(window) = weak.upgrade() else { return };
                    if window.get_page() != 0
                        || !window
                            .get_frame()
                            .connections_rows
                            .iter()
                            .any(|row| row.connection_id == id)
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 0) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::CloseConnection(id.to_string()),
                        );
                    }
                }
            });
            window.on_close_all_connections({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade() else { return };
                    let page = window.get_page();
                    if !matches!(page, 0 | 1) || !window.get_frame().can_close_all {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == page) {
                        owner.dispatch(&window, authority, DashboardAction::CloseAllConnections);
                    }
                }
            });
            let update_log_display = {
                let weak = window.as_weak();
                let activity = activity.clone();
                let owner = self.clone();
                move |toggle_pause| {
                    let Some(window) = weak.upgrade() else { return };
                    let Some(runtime) = owner.runtime.upgrade() else {
                        return;
                    };
                    if window.get_page() != 4 {
                        return;
                    }
                    let Ok(mut view) = activity.lock() else {
                        return;
                    };
                    let Some(authority) = view.authority.as_ref() else {
                        return;
                    };
                    let Some((_, _, reading)) = view.visible_logs() else {
                        return;
                    };
                    if authority.page != 4
                        || !log_view_is_current(runtime.proxy(), authority, reading.log_revision)
                    {
                        return;
                    }
                    if toggle_pause {
                        if view.frozen_logs.take().is_none() {
                            view.frozen_logs = Some(reading);
                        }
                        window.set_logs_paused(view.frozen_logs.is_some());
                    }
                    let Some((lang, dark, reading)) = view.visible_logs() else {
                        return;
                    };
                    drop(view);
                    Self::apply(&window, lang, dark, 4, Message::Ready(reading));
                }
            };
            window.on_log_filter_changed({
                let update_log_display = update_log_display.clone();
                move || update_log_display(false)
            });
            window.on_toggle_log_pause(move || update_log_display(true));
            window.on_copy_displayed_logs({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade() else { return };
                    let Some(runtime) = owner.runtime.upgrade() else {
                        return;
                    };
                    let Some((authority, revision, text)) = displayed_logs(&window, &activity)
                    else {
                        return;
                    };
                    if !log_view_is_current(runtime.proxy(), &authority, revision) {
                        return;
                    }
                    let lang = owner.panel_language();
                    let succeeded = crate::slint_host::write_clipboard(&text).is_ok();
                    window.set_action_feedback(if succeeded {
                        words(lang, "logs", "copyDone").into()
                    } else {
                        words(lang, "common", "copyFail").into()
                    });
                }
            });
            window.on_save_displayed_logs({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade() else { return };
                    if let Some((authority, revision, text)) = displayed_logs(&window, &activity) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::SaveLogs { text, revision },
                        );
                    }
                }
            });
            window.on_clear_logs({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move || {
                    let Some(window) = weak.upgrade() else { return };
                    if window.get_page() != 4 || window.get_frame().clear_logs.is_empty() {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 4) {
                        owner.dispatch(&window, authority, DashboardAction::ClearLogs);
                    }
                }
            });
            window.on_select_group({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |group, item| {
                    let Some(window) = weak.upgrade() else { return };
                    let frame = window.get_frame();
                    if window.get_page() != 2
                        || !frame.outbound_rows.iter().any(|row| {
                            row.title == group
                                && row.selected != item
                                && row.choices.iter().any(|option| option == item)
                        })
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 2) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::SelectGroup(group.to_string(), item.to_string()),
                        );
                    }
                }
            });
            window.on_test_group({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |group| {
                    let Some(window) = weak.upgrade() else { return };
                    if window.get_page() != 2
                        || !window
                            .get_frame()
                            .outbound_rows
                            .iter()
                            .any(|row| row.title == group && row.can_test)
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 2) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::TestGroup(group.to_string()),
                        );
                    }
                }
            });
            window.on_test_member({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |group, member| {
                    let Some(window) = weak.upgrade() else { return };
                    if window.get_page() != 2
                        || !window.get_frame().outbound_rows.iter().any(|row| {
                            row.title == group
                                && row.samples.iter().any(|sample| sample.member == member)
                        })
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 2) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::TestMember(group.to_string(), member.to_string()),
                        );
                    }
                }
            });
            window.on_set_group_expanded({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |tag, expanded| {
                    let Some(window) = weak.upgrade() else { return };
                    if window.get_page() != 2
                        || !window
                            .get_frame()
                            .outbound_rows
                            .iter()
                            .any(|row| row.title == tag && row.can_test && row.expanded != expanded)
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == 2) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::SetGroupExpanded(tag.to_string(), expanded),
                        );
                    }
                }
            });
            window.on_select_mode({
                let activity = activity.clone();
                let weak = window.as_weak();
                let owner = self.clone();
                move |mode| {
                    let Some(window) = weak.upgrade() else { return };
                    let page = window.get_page();
                    let frame = window.get_frame();
                    if !matches!(page, 2 | OVERVIEW_PAGE)
                        || window.get_overview_editor_open()
                        || frame.modes.row_count() < 2
                        || frame.mode == mode
                        || !frame.modes.iter().any(|option| option == mode)
                    {
                        return;
                    }
                    let authority = activity.lock().ok().and_then(|view| view.authority.clone());
                    if let Some(authority) = authority.filter(|view| view.page == page) {
                        owner.dispatch(
                            &window,
                            authority,
                            DashboardAction::SelectMode(mode.to_string()),
                        );
                    }
                }
            });
            self.bind_servers(&window, &activity);
            self.bind_deprecation(&window, &activity);
            self.bind_appearance(&window, &activity);
            self.bind_terminal(&window, &activity);
            self.bind_overview(&window);
            window.on_tool_outbound_search(tools::filter_outbounds);
            window.on_page_changed({
                let owner = self.clone();
                let activity = activity.clone();
                let weak = window.as_weak();
                move || {
                    if let Some(window) = weak.upgrade() {
                        activity
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .revoke_presentation();
                        let (locale, dark) = owner.panel_appearance(&window);
                        window.set_action_feedback("".into());
                        window.set_action_pending(false);
                        window.set_show_traffic(false);
                        window.set_tool_logout_confirm(false);
                        terminal::clear(&window);
                        window.set_usbip_services(ModelRc::default());
                        window.set_ssh_preferences_open(false);
                        window.set_vpn_auth(VpnAuthModel::default());
                        window.set_tool_outbound_tag("".into());
                        window.set_tool_result(DashboardToolResult::default());
                        window.set_server_editor_id(remote::CLOSED_EDITOR);
                        window.set_server_secret("".into());
                        window.set_server_testing(false);
                        window.set_server_feedback("".into());
                        Self::apply(&window, locale, dark, window.get_page(), Message::Loading);
                        refresh();
                    }
                }
            });
            window.window().on_close_requested(|| {
                let _ = Self::take_mount();
                CloseRequestResponse::HideWindow
            });
            window.show().map_err(|error| error.to_string())?;
            let timer = Timer::default();
            let host = self.clone();
            let weak = window.as_weak();
            let timed_activity = activity.clone();
            timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
                if let Some(window) = weak.upgrade() {
                    host.refresh(&window, &timed_activity);
                }
            });
            Mounted {
                window,
                _refresh: timer,
                activity,
                traffic_state: self.traffic_state.get().cloned(),
            }
        };
        let weak = mounted.window.as_weak();
        MOUNTED.with_borrow_mut(|slot| *slot = Some(mounted));
        if let Some(window) = weak.upgrade() {
            window.invoke_refresh();
        }
        Ok(true)
    }

    pub(crate) fn endpoint_changed() {
        let _ = slint::invoke_from_event_loop(|| {
            let mounted =
                MOUNTED.with_borrow(|slot| slot.as_ref().map(|mount| mount.window.as_weak()));
            if let Some(window) = mounted.and_then(|weak| weak.upgrade()) {
                window.invoke_refresh();
            }
        });
    }

    fn take_mount() -> Option<Mounted> {
        let mounted = MOUNTED.with_borrow_mut(Option::take)?;
        {
            let mut view = mounted
                .activity
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            view.suspend_traffic(mounted.traffic_state.as_ref());
            *view = ActivityView::default();
        }
        Some(mounted)
    }

    /// Close the native window and revoke its mounted view.
    pub(crate) fn close(&self) {
        if let Some(mounted) = Self::take_mount() {
            let _ = mounted.window.hide();
        }
    }

    fn dispatch(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        authority: ConnectionAuthority,
        action: DashboardAction,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if window.get_action_pending() || !presented(window) || !authority.presentation.is_current()
        {
            return;
        }
        window.set_action_feedback("".into());
        window.set_action_pending(true);
        let weak = window.as_weak();
        let host = self.clone();
        let lang = self.panel_language();
        drop(self.executor.spawn(async move {
            let result = authority
                .presentation
                .while_current(async {
                    let _operation = host.io.lock().await;
                    run_action(&runtime, &authority, &action, lang).await
                })
                .await
                .flatten();
            let _ = weak.upgrade_in_event_loop(move |window| {
                if presented(&window)
                    && authority.presentation.is_current()
                    && window.get_page() == authority.page
                    && unlocked_stamp() == Some(authority.privacy)
                    && authority.source.is_current(runtime.proxy())
                {
                    window.set_action_pending(false);
                    let lang = host.panel_language();
                    let message = match (&action, result) {
                        (DashboardAction::SaveLogs { .. }, Some(true)) => {
                            words(lang, "logs", "exportDone")
                        }
                        (DashboardAction::SaveLogs { .. }, Some(false)) => {
                            words(lang, "logs", "exportFailed")
                        }
                        (
                            DashboardAction::CloseConnection(_)
                            | DashboardAction::CloseAllConnections,
                            Some(false),
                        ) => words(lang, "connections", "closeFailed"),
                        (DashboardAction::ClearLogs, Some(false)) => {
                            words(lang, "logs", "clearFailed")
                        }
                        (_, Some(false)) => words(lang, "errors", "operationFailed"),
                        _ => "",
                    };
                    window.set_action_feedback(message.into());
                }
                window.invoke_refresh();
            });
        }));
    }

    /// Send the verified tuple straight to the current Slint backend's system
    /// clipboard. The pinned Slint API returns no write receipt, so read back
    /// before reporting success. No component receives the secret.
    pub(crate) fn copy_to_clipboard(&self) -> Result<bool, String> {
        self.copy_connection(crate::slint_host::write_clipboard)
    }

    /// Explicit Settings command. The raw connection tuple never enters a
    /// Slint component or general renderer state; only this clipboard target
    /// receives it.
    pub(crate) fn copy_connection(
        &self,
        write_clipboard: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<bool, String> {
        let runtime = self.runtime.upgrade().ok_or("application has stopped")?;
        let proxy = runtime.proxy();
        let Some(endpoint) = proxy.verified_dashboard_endpoint() else {
            return Ok(false);
        };
        if !unlocked() || !proxy.dashboard_epoch_is_current(endpoint.epoch()) {
            return Ok(false);
        }
        endpoint.copy_native_connection(write_clipboard)
    }

    /// The existing native resource reset is independent of window and Core
    /// state, and does not restart or reconfigure the running tunnel.
    pub(crate) fn refresh_assets(&self) -> Result<(), String> {
        if !unlocked() {
            return Err("dashboard resources are unavailable while locked".into());
        }
        let runtime = self.runtime.upgrade().ok_or("application has stopped")?;
        crate::runtime::dashboard_assets::clear_download_override(runtime.config().dir())
            .map_err(|error| error.to_string())
    }

    fn focus_local_tailscale(
        &self,
        window: &SingBoxDashboard,
        activity: &Mutex<ActivityView>,
        destination: LocalTailnetView<'_>,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if window.get_page() != tools::PAGE || window.get_tool_type() != 2 || !presented(window) {
            return;
        }
        let selected = window.get_tool_endpoint();
        let generation = runtime.proxy().core_generation();
        let node = activity.lock().ok().and_then(|view| {
            let authority = view.authority.as_ref()?;
            if !authority.source.is_local()
                || authority.page != tools::PAGE
                || !authority.source.is_current(runtime.proxy())
                || unlocked_stamp() != Some(authority.privacy)
                || !authority.presentation.is_current()
                || view.tool_run.is_some()
            {
                return None;
            }
            let entry = view
                .rendered
                .as_ref()?
                .2
                .endpoints
                .iter()
                .find(|endpoint| {
                    endpoint.key == selected.as_str() && destination.is_offered(endpoint)
                })?;
            Some(entry.server_id.clone())
        });
        if let Some(id) = node {
            let opened = match destination {
                LocalTailnetView::Manage => (self.focus_tailscale)(&id, generation),
                LocalTailnetView::Inbox => (self.focus_taildrop)(&id, generation, None),
                LocalTailnetView::Send(peer) => (self.focus_taildrop)(&id, generation, Some(peer)),
            };
            let status = if opened {
                ""
            } else {
                words(
                    self.panel_language(),
                    "dashboardEndpoints",
                    "manageUnavailable",
                )
            };
            window.set_endpoint_feedback(status.into());
        }
    }

    fn focus_endpoint_auth(&self, window: &SingBoxDashboard, activity: &Arc<Mutex<ActivityView>>) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if window.get_page() != tools::PAGE || window.get_tool_type() != 2 || !presented(window) {
            return;
        }
        let selected = window.get_tool_endpoint();
        let dashboard_form = activity.lock().is_ok_and(|view| {
            view.rendered.as_ref().is_some_and(|(_, _, reading)| {
                reading.endpoints.iter().any(|endpoint| {
                    endpoint.key == selected.as_str() && endpoint.endpoint_auth.is_some()
                })
            })
        });
        if dashboard_form {
            self.begin_endpoint_auth(window, activity);
            return;
        }
        let grant = activity.lock().ok().and_then(|view| {
            let authority = view.authority.clone()?;
            let challenge = view
                .rendered
                .as_ref()?
                .2
                .endpoints
                .iter()
                .find(|endpoint| endpoint.key == selected.as_str())?
                .challenge
                .clone()?;
            Some((authority, challenge))
        });
        let Some((authority, challenge)) = grant else {
            return;
        };
        if !authority.source.is_local()
            || authority.page != tools::PAGE
            || unlocked_stamp() != Some(authority.privacy)
            || !authority.source.is_current(runtime.proxy())
            || !challenge.is_current(&runtime)
        {
            return;
        }
        let status = if (self.focus_vpn_auth)(challenge) {
            ""
        } else {
            words(
                self.panel_language(),
                "dashboardEndpoints",
                "authUnavailable",
            )
        };
        window.set_endpoint_feedback(status.into());
    }

    fn copy_peer_address(
        &self,
        runtime: &AppRuntime,
        window: &SingBoxDashboard,
        activity: &Mutex<ActivityView>,
        peer: &str,
        index: i32,
        shown: &str,
    ) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if window.get_page() != tools::PAGE
            || window.get_tool_type() != 2
            || window.get_expanded_peer().as_str() != if peer.is_empty() { "self" } else { peer }
        {
            return;
        }
        let Ok(view) = activity.lock() else { return };
        let Some(authority) = view.authority.as_ref() else {
            return;
        };
        if authority.page != tools::PAGE
            || !authority.presentation.is_current()
            || unlocked_stamp() != Some(authority.privacy)
            || !authority.source.is_current(runtime.proxy())
        {
            return;
        }
        let selected = window.get_tool_endpoint();
        let addresses = view.rendered.as_ref().and_then(|(_, _, reading)| {
            let endpoint = reading
                .endpoints
                .iter()
                .find(|endpoint| endpoint.key == selected.as_str())?;
            if peer.is_empty() {
                Some(endpoint.self_addresses.as_slice())
            } else {
                let peer = endpoint.peers.iter().find(|item| item.id == peer)?;
                Some(peer.addresses.as_slice())
            }
        });
        let Some((_, current)) = addresses.and_then(|addresses| addresses.get(index)) else {
            return;
        };
        if current != shown {
            return;
        }
        let copied = crate::slint_host::write_clipboard(current).is_ok();
        let lang = self.panel_language();
        window.set_endpoint_feedback(
            if copied {
                words_nested(lang, "settings", "network", "copied")
            } else {
                words(lang, "common", "copyFail")
            }
            .into(),
        );
    }

    fn start_tool(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        peer: Option<std::net::IpAddr>,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if window.get_page() != tools::PAGE || !presented(window) {
            return;
        }
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        if view.tool_run.is_some() {
            return;
        }
        let Some(authority) = view.authority.clone() else {
            return;
        };
        let Some((_, _, reading)) = &view.rendered else {
            return;
        };
        if authority.page != tools::PAGE
            || unlocked_stamp() != Some(authority.privacy)
            || !authority.source.is_current(runtime.proxy())
        {
            return;
        }
        let kind = window.get_tool_type();
        let lang = self.panel_language();
        let request = if kind == 2 {
            let selected = window.get_tool_endpoint();
            reading
                .endpoints
                .iter()
                .find(|endpoint| endpoint.key == selected.as_str())
                .and_then(|endpoint| {
                    let peer = peer.filter(|address| {
                        endpoint
                            .peers
                            .iter()
                            .any(|item| item.address == Some(*address))
                    })?;
                    Some(tools::Request::Ping(daemon::TailscalePingRequest {
                        endpoint_tag: endpoint.tag.clone(),
                        peer_ip: peer.to_string(),
                    }))
                })
                .ok_or(tools::Failure::Unavailable)
        } else {
            reading
                .tool_outbounds
                .as_deref()
                .ok_or(tools::Failure::Unavailable)
                .and_then(|outbounds| tools::Request::from_window(window, outbounds))
        };
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                drop(view);
                window.set_tool_result(tools::failed(lang, error));
                return;
            }
        };
        let run = Presentation::new();
        view.tool_run = Some(run.clone());
        drop(view);
        window.set_tool_result(tools::initial(lang, kind));

        let weak = window.as_weak();
        let activity = Arc::downgrade(activity);
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let publish = |update: Result<tools::Progress, tools::Failure>, terminal: bool| {
                let authority = authority.clone();
                let run = run.clone();
                let activity = activity.clone();
                let runtime = runtime.clone();
                let host = host.clone();
                let _ = weak.upgrade_in_event_loop(move |window| {
                    let Some(activity) = activity.upgrade() else {
                        return;
                    };
                    let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                    if window.get_page() != tools::PAGE
                        || !presented(&window)
                        || !view
                            .target
                            .as_ref()
                            .is_some_and(|target| target.authorizes(&authority))
                        || !view
                            .tool_run
                            .as_ref()
                            .is_some_and(|current| current.same_as(&run))
                        || unlocked_stamp() != Some(authority.privacy)
                        || !authority.source.is_current(runtime.proxy())
                    {
                        return;
                    }
                    if terminal {
                        view.cancel_tool();
                    }
                    drop(view);
                    let lang = host.panel_language();
                    window.set_tool_result(match update {
                        Ok(progress) => progress.display(lang, !terminal),
                        Err(error) => {
                            let mut failed = tools::failed(lang, error);
                            failed.rows = window.get_tool_result().rows;
                            failed
                        }
                    });
                });
            };
            let work = async {
                let _operation = host.io.lock().await;
                let client = authority
                    .source
                    .client(&runtime)
                    .ok_or(tools::Failure::Unavailable)?;
                if let tools::Request::Ping(request) = &request {
                    let offered = match &client {
                        management::Client::Local(_) => {
                            let DashboardSource::Local { port, .. } = &authority.source else {
                                return Err(tools::Failure::Unavailable);
                            };
                            endpoints::local_peer_exists(&runtime, *port, request)
                        }
                        management::Client::Remote(client) => {
                            endpoints::remote_peer_exists(client, request).await
                        }
                    };
                    if !offered {
                        return Err(tools::Failure::Unavailable);
                    }
                }
                request
                    .run(&client, |progress| publish(Ok(progress), false))
                    .await
            };
            if let Some(result) = authority
                .presentation
                .while_current(run.while_current(work))
                .await
                .flatten()
            {
                publish(result, true);
            }
        }));
    }

    fn refresh(self: &Arc<Self>, window: &SingBoxDashboard, activity: &Arc<Mutex<ActivityView>>) {
        let (locale, dark) = self.panel_appearance(window);
        let page = window.get_page();
        let Some(runtime) = self.runtime.upgrade() else {
            self.close();
            return;
        };
        let Some(privacy) = unlocked_stamp() else {
            self.close();
            return;
        };
        if !window.window().is_visible() {
            self.close();
            return;
        }
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        let active_server = view.servers.active();
        let local_endpoint = if page != SERVERS_PAGE && active_server.is_none() {
            runtime.proxy().verified_dashboard_endpoint()
        } else {
            None
        };
        // A minimized local window is still mounted. Close it only after the
        // Core confirms the setting, even if it isn't currently presenting data.
        if local_endpoint
            .as_ref()
            .is_some_and(|endpoint| !endpoint.enabled())
        {
            drop(view);
            self.close();
            return;
        }
        let source = if let Some(server) = active_server {
            Some(DashboardSource::Remote(Arc::clone(server)))
        } else {
            local_endpoint.and_then(|endpoint| {
                Some(DashboardSource::Local {
                    port: endpoint.native_port()?,
                    epoch: Arc::clone(endpoint.epoch()),
                })
            })
        };
        if !presented(window) {
            let endpoint = window.get_tool_endpoint();
            view.ssh.suspend(
                source
                    .as_ref()
                    .filter(|_| page == tools::PAGE && window.get_tool_type() == 2),
                privacy,
                page,
                endpoint.as_str(),
            );
            if std::mem::replace(&mut view.minimized, true) {
                return;
            }
            deprecation::Warnings::present(None, window, locale);
            window.set_usbip_services(ModelRc::default());
            view.detach_remote_listeners();
            view.suspend_traffic(self.traffic_state.get());
            view.lease = None;
            view.revoke_page();
            terminal::clear(window);
            window.set_remote_taildrop_open(false);
            window.set_remote_taildrop(TaildropModel::default());
            window.set_ssh_preferences_open(false);
            window.set_show_traffic(false);
            window.set_vpn_auth(VpnAuthModel::default());
            window.set_server_editor_id(remote::CLOSED_EDITOR);
            window.set_server_secret("".into());
            window.set_server_testing(false);
            window.set_server_feedback("".into());
            window.set_overview_editor_open(false);
            Self::apply(window, locale, dark, page, Message::Loading);
            return;
        }
        if window.get_language() != Self::language_index(locale) {
            self.render_overview_layout(window, locale);
        }
        if !view.minimized {
            terminal::update_appearance(window, view.ssh.as_ref(), locale, dark);
        }
        if page == SERVERS_PAGE {
            deprecation::Warnings::present(None, window, locale);
            view.usbip = None;
            window.set_usbip_services(ModelRc::default());
            let lang_changed = window.get_rtl() != (locale == Lang::Fa)
                || window.get_language() != Self::language_index(locale);
            if lang_changed {
                Self::apply(window, locale, dark, page, Message::Loading);
                window.set_about_feedback("".into());
            } else {
                Self::apply_chrome(window, locale, dark);
            }
            if lang_changed || window.get_appearance_form().heading.is_empty() {
                Self::render_servers(window, &view.servers, locale);
                self.render_appearance_form(window, locale);
            }
            view.detach_remote_listeners();
            view.suspend_traffic(self.traffic_state.get());
            view.lease = None;
            view.remote_taildrop = None;
            window.set_remote_taildrop_open(false);
            window.set_remote_taildrop(TaildropModel::default());
            window.set_show_traffic(false);
            return;
        }
        let Some(source) = source else {
            deprecation::Warnings::present(None, window, locale);
            window.set_usbip_services(ModelRc::default());
            view.detach_remote_listeners();
            view.suspend_traffic(self.traffic_state.get());
            view.lease = None;
            view.revoke_presentation();
            terminal::clear(window);
            window.set_remote_taildrop_open(false);
            window.set_remote_taildrop(TaildropModel::default());
            window.set_action_pending(false);
            window.set_show_traffic(false);
            window.set_vpn_auth(VpnAuthModel::default());
            Self::apply(window, locale, dark, page, Message::Unavailable);
            return;
        };
        if view
            .warnings
            .as_ref()
            .is_some_and(|warnings| !warnings.source.same_as(&source))
        {
            view.warnings = None;
        }
        deprecation::Warnings::present(view.warnings.as_ref(), window, locale);
        if !matches!(page, 0 | 1) {
            view.remote_connections = None;
        }
        if page != OVERVIEW_PAGE {
            view.remote_status = None;
        }
        let remote_logs = match &source {
            DashboardSource::Remote(server) if page == 4 => {
                if !view
                    .remote_logs
                    .as_ref()
                    .is_some_and(|logs| Arc::ptr_eq(&logs.server, server))
                {
                    view.remote_logs = None;
                    view.remote_logs = Some(remote::Logs::attach(
                        remote_client(&runtime, server),
                        &self.executor,
                    ));
                }
                view.remote_logs.as_ref().map(|logs| Arc::clone(&logs.view))
            }
            _ => {
                view.remote_logs = None;
                None
            }
        };
        let local = source.is_local();
        let authority = match view.target.as_ref() {
            Some(target) if target.target_is(&source, privacy, page) => target.clone(),
            _ => {
                let minimized = std::mem::take(&mut view.minimized);
                if !minimized {
                    view.revoke_presentation();
                }
                terminal::clear(window);
                window.set_usbip_services(ModelRc::default());
                window.set_vpn_auth(VpnAuthModel::default());
                let authority = ConnectionAuthority {
                    source,
                    privacy,
                    page,
                    presentation: Presentation::new(),
                    log_clock: view.remote_logs.as_ref().map(|logs| logs.clock.clone()),
                };
                view.target = Some(authority.clone());
                window.set_action_feedback("".into());
                window.set_action_pending(false);
                Self::apply(window, locale, dark, page, Message::Loading);
                if minimized && page == tools::PAGE && window.get_tool_type() == 2 {
                    let endpoint = window.get_tool_endpoint();
                    view.ssh.resume(&authority, endpoint.as_str());
                    self.render_sessions(window, &view);
                } else if minimized {
                    view.ssh.clear();
                }
                authority
            }
        };
        // The Tools chooser uses this stream to discover USB/IP-only services.
        if page == tools::PAGE {
            if view.usbip.is_none() {
                view.usbip = usbip::Status::attach(&runtime, &authority.source, &self.executor);
            }
            if let Some(services) = view.usbip.as_mut().and_then(|status| status.model(locale)) {
                window.set_usbip_services(services);
            }
        }
        let ActivityView {
            remote_taildrop,
            rendered,
            ..
        } = &mut *view;
        if let (Some(inbox), Some((_, _, reading))) = (remote_taildrop.as_mut(), rendered.as_ref())
        {
            let selected = window.get_tool_endpoint();
            if !reading
                .endpoints
                .iter()
                .find(|endpoint| endpoint.key == selected.as_str())
                .is_some_and(|endpoint| inbox.update_endpoint(endpoint))
            {
                *remote_taildrop = None;
            }
        }
        if let Some(inbox) = remote_taildrop.as_mut() {
            inbox.refresh_tasks(&runtime);
            inbox.render(window, locale);
        } else if window.get_remote_taildrop_open() {
            window.set_remote_taildrop_open(false);
            window.set_remote_taildrop(TaildropModel::default());
        }
        if local && matches!(page, 0 | OVERVIEW_PAGE) {
            self.refresh_traffic(&runtime, window, &mut view);
        } else {
            view.suspend_traffic(self.traffic_state.get());
            if local || page != OVERVIEW_PAGE {
                window.set_show_traffic(false);
            }
        }
        if !local || !matches!(page, 0 | 1) {
            view.lease = None;
        } else if view.lease.is_none() {
            view.lease = runtime
                .stats
                .attach_desktop_dashboard_activity(
                    &self.executor,
                    runtime.proxy.clone(),
                    runtime.config.clone(),
                )
                .ok();
            if view.lease.is_none() {
                return;
            }
        }
        let remote_tables = if let DashboardSource::Remote(server) = &authority.source {
            if matches!(page, 0 | 1) {
                if !view
                    .remote_connections
                    .as_ref()
                    .is_some_and(|stream| Arc::ptr_eq(&stream.server, server))
                {
                    view.remote_connections = None;
                    view.remote_connections = Some(remote::Connections::attach(
                        remote_client(&runtime, server),
                        &self.executor,
                    ));
                }
                view.remote_connections
                    .as_ref()
                    .map(|stream| Arc::clone(&stream.tables))
            } else {
                view.remote_connections = None;
                None
            }
        } else {
            view.remote_connections = None;
            None
        };
        let remote_status = match &authority.source {
            DashboardSource::Remote(server) if page == OVERVIEW_PAGE => {
                if !view
                    .remote_status
                    .as_ref()
                    .is_some_and(|status| Arc::ptr_eq(&status.server, server))
                {
                    view.remote_status = None;
                    view.remote_status = Some(remote::Status::attach(
                        remote_client(&runtime, server),
                        &self.executor,
                    ));
                }
                view.remote_status
                    .as_ref()
                    .map(|status| Arc::clone(&status.latest))
            }
            _ => {
                view.remote_status = None;
                None
            }
        };
        if view.reading || (page == tools::PAGE && view.tool_run.is_some()) {
            return;
        }
        view.reading = true;
        let connection_rates = Arc::clone(&view.connection_rates);
        let remote_tools = Arc::clone(&view.remote_tools);
        let local_logs = Arc::clone(&view.local_logs);
        let read_warnings = view.warnings.is_none();
        let refresh_tool_outbounds = std::mem::take(&mut view.refresh_tool_outbounds);
        drop(view);
        let query = ReadQuery::from_window(window, page);
        let activity = Arc::downgrade(activity);
        let weak = window.as_weak();
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let result = authority
                .presentation
                .while_current(async {
                    let mut operation = host.io.lock().await;
                    if refresh_tool_outbounds {
                        operation.tool_outbounds = None;
                    }
                    let reading = match &authority.source {
                        DashboardSource::Local { epoch, port } => {
                            read(
                                &runtime,
                                epoch,
                                *port,
                                &query,
                                &connection_rates,
                                &local_logs,
                                &mut operation,
                            )
                            .await
                        }
                        DashboardSource::Remote(server) => {
                            let mut remote_tools = remote_tools.lock().await;
                            if refresh_tool_outbounds {
                                *remote_tools = remote::ToolsCache::default();
                            }
                            remote::read(
                                &remote_client(&runtime, server),
                                &query,
                                &connection_rates,
                                remote_tables.as_deref(),
                                remote_logs.as_deref(),
                                remote_status.as_deref(),
                                &mut remote_tools,
                            )
                            .await
                        }
                    };
                    let warnings = if read_warnings && reading.is_some() {
                        Some(deprecation::Warnings::read(&runtime, &authority.source, locale).await)
                    } else {
                        None
                    };
                    (reading, warnings)
                })
                .await;
            let Some((result, warnings)) = result else {
                return;
            };
            let _ = weak.upgrade_in_event_loop(move |window| {
                let Some(activity) = activity.upgrade() else {
                    return;
                };
                {
                    let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                    if !view
                        .target
                        .as_ref()
                        .is_some_and(|target| target.authorizes(&authority))
                    {
                        return;
                    }
                    view.reading = false;
                    if page != window.get_page() {
                        view.revoke_presentation();
                        return;
                    }
                    if !presented(&window) {
                        return;
                    }
                }
                if query != ReadQuery::from_window(&window, page) {
                    window.invoke_refresh();
                    return;
                }
                if page == 4
                    && result.as_ref().is_some_and(|reading| {
                        Some(reading.log_revision) != authority.log_revision()
                    })
                {
                    window.invoke_refresh();
                    return;
                }
                let (locale, dark) = host.panel_appearance(&window);
                let message = if unlocked_stamp() != Some(privacy) {
                    host.close();
                    return;
                } else {
                    let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                    if !authority.source.is_current(runtime.proxy())
                        || (page == 4
                            && result.as_ref().is_some_and(|reading| {
                                authority.log_revision() != Some(reading.log_revision)
                            }))
                    {
                        view.authority = None;
                        view.rendered = None;
                        view.frozen_logs = None;
                        Message::Loading
                    } else if let Some(mut reading) = result {
                        if let Some(warnings) = warnings {
                            view.warnings = Some(warnings);
                            deprecation::Warnings::present(view.warnings.as_ref(), &window, locale);
                        }
                        view.suppress_submitted_remote_auth(
                            &authority.source,
                            &mut reading.endpoints,
                        );
                        if let Some(auth) = &view.endpoint_auth {
                            let remains_current = reading.endpoints.iter().any(|endpoint| {
                                endpoint.key == auth.endpoint_key
                                    && endpoint.endpoint_auth.as_ref().is_some_and(|challenge| {
                                        challenge.same_presentation(&auth.challenge)
                                    })
                            });
                            if !remains_current {
                                view.endpoint_auth = None;
                                window.set_vpn_auth(VpnAuthModel::default());
                            }
                        }
                        view.authority = reading.connection_problem.is_none().then_some(authority);
                        if !local && page == OVERVIEW_PAGE {
                            if let Some(rate) = &reading.remote_rate {
                                view.remote_traffic.update(&window, rate);
                            } else {
                                view.remote_traffic = RemoteTraffic::default();
                                window.set_show_traffic(false);
                            }
                        }
                        let next = view.accept_reading(page, locale, dark, reading);
                        window.set_logs_paused(view.frozen_logs.is_some());
                        let Some(reading) = next else {
                            return;
                        };
                        host.render_ssh_switcher(&window, &view, locale);
                        if let Some(problem) = &reading.connection_problem {
                            Message::ConnectionProblem(problem.clone())
                        } else {
                            Message::Ready(reading)
                        }
                    } else {
                        view.endpoint_auth = None;
                        window.set_vpn_auth(VpnAuthModel::default());
                        view.authority = None;
                        view.rendered = None;
                        view.frozen_logs = None;
                        if !local && page == OVERVIEW_PAGE {
                            view.remote_traffic = RemoteTraffic::default();
                            window.set_show_traffic(false);
                        }
                        if local && matches!(page, 0 | 1 | OVERVIEW_PAGE) {
                            Message::Loading
                        } else {
                            Message::Unavailable
                        }
                    }
                };
                Self::apply(&window, locale, dark, page, message);
            });
        }));
    }

    fn refresh_traffic(
        &self,
        runtime: &AppRuntime,
        window: &SingBoxDashboard,
        view: &mut ActivityView,
    ) {
        let Some(state) = self.traffic_state.get() else {
            return;
        };
        if view.rate_lease.is_none() {
            view.rate_lease = runtime
                .stats
                .attach_desktop_dashboard_stats(
                    &self.executor,
                    runtime.proxy.clone(),
                    runtime.config.clone(),
                )
                .ok();
        }
        let Some(lease) = view.rate_lease.as_ref() else {
            return;
        };
        lease.set_visible(true);
        window.set_show_traffic(true);
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        let current = || runtime.proxy().core_generation();
        state.invalidate_replaced_run(current());
        observe_rate(&mut state, lease.take_rate_observation(current));
        if let Some(chart) = state.view_since_at(
            &mut view.traffic_cursor,
            SlintDesktopHost::home_traffic_now_ms(),
        ) {
            window.set_traffic(HomeModel {
                upload: chart.upload_text.into(),
                download: chart.download_text.into(),
                upload_path: chart.upload_path.into(),
                download_path: chart.download_path.into(),
                traffic_axis_upper: chart.traffic_axis_upper.unwrap_or_default().into(),
                ..HomeModel::default()
            });
        }
    }

    fn apply(window: &SingBoxDashboard, lang: Lang, dark: bool, page: i32, message: Message) {
        let text = |section, key| words(lang, section, key).into();
        let mut frame = DashboardFrame {
            title: i18n::t(lang, i18n::key::NATIVE_DASHBOARD_WINDOW_TITLE).into(),
            refresh: text("common", "refresh"),
            retry: text("common", "retry"),
            close_connection: text("connections", "close"),
            close_all: text("connections", "closeAll"),
            test_group: text("mobileHelp", "speedTest"),
            group_members: i18n::t(lang, i18n::key::TRAY_NODES).into(),
            confirm: text("common", "confirm"),
            overview: text("dashboard", "overview"),
            connections: text("connections", "pageTitle"),
            rules: text("sidebar", "rules"),
            outbounds: text("dashboardTools", "groups"),
            logs: text("sidebar", "logs"),
            tools: text("dashboardTools", "title"),
            ..DashboardFrame::default()
        };
        if page == OVERVIEW_PAGE {
            frame.overview_items_label = text("dashboardOverview", "items");
            frame.overview_reset = text("dashboardOverview", "reset");
            frame.overview_done = text("common", "done");
            frame.overview_up = text("rules", "moveUp");
            frame.overview_down = text("rules", "moveDown");
        }
        if matches!(page, 0 | 1) {
            frame.search_connections = text("connections", "search");
            frame.connection_details = text("dashboard", "connectionDetails");
            frame.connection_scope = text("dashboard", "connectionScope");
            frame.connection_scopes = choice_model(&[
                words(lang, "connections", "activeTab").into(),
                words(lang, "connections", "closedTab").into(),
                words(lang, "common", "all").into(),
            ]);
            frame.sort_connections = text("dashboard", "sortConnections");
            frame.connection_sorts = choice_model(&[
                words(lang, "dashboard", "newestConnections").into(),
                words(lang, "connections", "colTraffic").into(),
                words(lang, "connections", "colSpeed").into(),
            ]);
        }
        if matches!(page, tools::PAGE | SERVERS_PAGE) {
            frame.terminal_preferences = text("dashboardSsh", "preferences");
        }
        if page == tools::PAGE {
            frame.tool_quality = text("dashboardTools", "quality");
            frame.tool_endpoints = text("dashboardEndpoints", "title");
            frame.endpoint_empty = text("dashboardEndpoints", "empty");
            frame.endpoint_auth = text("dashboardEndpoints", "authenticate");
            frame.endpoint_ping = text("dashboardEndpoints", "ping");
            frame.copy_peer_address = text("common", "copy");
            frame.endpoint_ssh_options = text("dashboardSsh", "configure");
            frame.endpoint_manage_tailscale = text("dashboardEndpoints", "manageTailscale");
            frame.endpoint_taildrop_inbox = text("taildrop", "inbox");
            frame.endpoint_taildrop_send = text("taildrop", "send");
            frame.endpoint_clear_exit = text("dashboardEndpoints", "disableExit");
            frame.endpoint_logout = text("dashboardEndpoints", "logout");
            frame.endpoint_confirm_logout = text("dashboardEndpoints", "confirmLogout");
            frame.tool_stun = text("dashboardTools", "stun");
            frame.tool_config_url = text("dashboardTools", "configUrl");
            frame.tool_stun_server = text("dashboardTools", "stunServer");
            frame.tool_outbound = text("dashboardTools", "outbound");
            frame.tool_outbound_search = text("common", "search");
            frame.tool_max_runtime = text("dashboardTools", "maxRuntime");
            frame.tool_serial = text("dashboardTools", "serial");
            frame.tool_start = text("dashboardTools", "start");
            frame.tool_cancel = text("common", "cancel");
            frame.tool_runtimes = choice_model(&[
                format!("20 {}", words(lang, "dashboardTools", "seconds")),
                format!("30 {}", words(lang, "dashboardTools", "seconds")),
                format!("60 {}", words(lang, "dashboardTools", "seconds")),
            ]);
            if !matches!(&message, Message::Ready(_)) {
                window.set_expanded_peer("".into());
                window.set_tool_result(DashboardToolResult::default());
                window.set_endpoint_feedback("".into());
            }
        }
        if page != 4 || !matches!(&message, Message::Ready(_)) {
            window.set_logs_paused(false);
        }
        match message {
            Message::Loading => frame.status = text("common", "loading"),
            Message::Unavailable => {
                frame.status = if window.get_active_server_id() == remote::LOCAL_ID {
                    words_nested(lang, "settings", "network", "dashboardNotRunning").into()
                } else {
                    text("dashboardServers", "unavailable")
                };
                frame.status_is_error = true;
            }
            Message::ConnectionProblem(problem) => {
                let (_, explanation) = problem.status_copy(lang);
                frame.status = if explanation.is_empty() {
                    text("common", "unknown")
                } else {
                    explanation.into()
                };
                frame.status_is_error = true;
            }
            Message::Ready(reading) => {
                let current = window.get_frame();
                frame.can_close_all = matches!(page, 0 | 1);
                if page == tools::PAGE {
                    if let Some(outbounds) = reading.tool_outbounds.as_deref() {
                        frame.tool_outbounds = tools::Outbound::choices(outbounds, lang);
                    }
                    frame.endpoints = ModelRc::new(VecModel::from(
                        reading
                            .endpoints
                            .iter()
                            .map(|endpoint| DashboardEndpoint {
                                id: endpoint.key.as_str().into(),
                                label: format!("{} · {}", endpoint.protocol, endpoint.tag).into(),
                                state: endpoint.state.as_str().into(),
                                manage_local_tailscale: endpoint.manage_local_tailscale,
                                taildrop_inbox: LocalTailnetView::Inbox.is_offered(endpoint)
                                    || (!endpoint.manage_local_tailscale
                                        && endpoint.taildrop_available
                                        && endpoint
                                            .ssh_identity
                                            .as_ref()
                                            .is_some_and(|id| !id.is_empty())),
                                taildrop_unread: endpoint.taildrop_unread,
                                authenticate: endpoint.challenge.is_some()
                                    || endpoint.endpoint_auth.is_some(),
                                self_addresses: endpoint_facts(lang, &endpoint.self_addresses),
                                self_details: endpoint
                                    .self_details
                                    .as_ref()
                                    .map_or_else(ModelRc::default, |details| {
                                        device_details(lang, details)
                                    }),
                                peers: ModelRc::new(VecModel::from(
                                    endpoint
                                        .peers
                                        .iter()
                                        .map(|peer| DashboardPeer {
                                            id: peer.id.as_str().into(),
                                            label: peer.label.as_str().into(),
                                            value: peer
                                                .address
                                                .map(|ip| ip.to_string())
                                                .unwrap_or_default()
                                                .into(),
                                            status: text(
                                                "ts",
                                                if peer.online {
                                                    "peerOnline"
                                                } else {
                                                    "exitOffline"
                                                },
                                            ),
                                            addresses: endpoint_facts(lang, &peer.addresses),
                                            details: device_details(lang, &peer.details),
                                            ssh_id: peer
                                                .ssh_id
                                                .as_deref()
                                                .unwrap_or_default()
                                                .into(),
                                            taildrop_id: peer
                                                .taildrop_id
                                                .as_deref()
                                                .filter(|_| {
                                                    endpoint.manage_local_tailscale
                                                        || (endpoint.taildrop_available
                                                            && endpoint
                                                                .ssh_identity
                                                                .as_ref()
                                                                .is_some_and(|id| !id.is_empty()))
                                                })
                                                .unwrap_or_default()
                                                .into(),
                                        })
                                        .collect::<Vec<_>>(),
                                )),
                                exit_options: ModelRc::new(VecModel::from(
                                    endpoint
                                        .remote_tailnet
                                        .iter()
                                        .flat_map(|tailnet| &tailnet.exits)
                                        .map(|(id, label)| DashboardDetail {
                                            label: label.as_str().into(),
                                            value: id.as_str().into(),
                                        })
                                        .collect::<Vec<_>>(),
                                )),
                                exit_selected: endpoint
                                    .remote_tailnet
                                    .as_ref()
                                    .and_then(|tailnet| tailnet.selected.as_deref())
                                    .unwrap_or("")
                                    .into(),
                                can_logout: endpoint
                                    .remote_tailnet
                                    .as_ref()
                                    .is_some_and(|tailnet| tailnet.can_logout),
                                facts: endpoint_facts(lang, &endpoint.facts),
                            })
                            .collect::<Vec<_>>(),
                    ));
                }
                if page == 4 {
                    frame.clear_logs = text("logs", "clear");
                    frame.search_logs = text("logs", "searchPlaceholder");
                    frame.log_level = text("logs", "currentLevel");
                    frame.log_levels = choice_model(&[
                        words(lang, "common", "default").into(),
                        "Error".into(),
                        "Warn".into(),
                        "Info".into(),
                        "Debug".into(),
                        "Trace".into(),
                    ]);
                    frame.pause_logs = text("connections", "pause");
                    frame.resume_logs = text("connections", "resume");
                    frame.copy_logs = text("common", "copy");
                    frame.save_logs = text("common", "save");
                    Self::render_log_rows(window, lang, &reading, &mut frame);
                    retain_log_rows(&current.log_rows, &mut frame.log_rows);
                }
                if reading.rows.is_empty() && matches!(page, 0 | 1) {
                    frame.empty = if !window.get_connection_search().trim().is_empty() {
                        text("connections", "noMatch")
                    } else if window.get_connection_include_ended() {
                        text("dashboard", "noConnections")
                    } else if page == 0 {
                        text("connections", "noActive")
                    } else {
                        text("connections", "noClosed")
                    };
                }
                if matches!(page, 0 | 1) && reading.connection_matched > reading.rows.len() {
                    frame.connection_limit = words(lang, "dashboard", "connectionLimit")
                        .replace("{{limit}}", &reading.rows.len().to_string())
                        .replace("{{count}}", &reading.connection_matched.to_string())
                        .into();
                }
                if !reading.active.is_empty() {
                    frame.active = format!(
                        "{}  {}",
                        words(lang, "connections", "active"),
                        reading.active
                    )
                    .into();
                }
                frame.mode = reading.mode.as_str().into();
                frame.modes = choice_model(&reading.modes);
                if let Some(overview) = reading.overview.as_ref() {
                    apply_overview(&mut frame, lang, overview);
                    retain_rows(&current.overview_identity, &mut frame.overview_identity);
                    retain_rows(&current.overview_status, &mut frame.overview_status);
                    retain_rows(
                        &current.overview_connections,
                        &mut frame.overview_connections,
                    );
                }
                let previous_rows = match page {
                    0 => &current.connections_rows,
                    1 => &current.history_rows,
                    2 => &current.outbound_rows,
                    3 => &current.rules_rows,
                    _ => return Self::publish_frame(window, lang, dark, frame),
                };
                let rows = dashboard_rows(
                    previous_rows,
                    reading
                        .rows
                        .iter()
                        .map(|row| DashboardRow {
                            title: row.title.as_str().into(),
                            detail: if page == 0 && window.get_connection_include_ended() {
                                let label = words(
                                    lang,
                                    "connections",
                                    if row.connection_ended {
                                        "closedTab"
                                    } else {
                                        "activeTab"
                                    },
                                );
                                if row.detail.is_empty() {
                                    label.into()
                                } else {
                                    format!("{label} · {}", row.detail).into()
                                }
                            } else {
                                row.detail.as_str().into()
                            },
                            value: if page == 2 {
                                let members =
                                    words_nested(lang, "rules", "dnsWorkspace", "memberCount")
                                        .replace("{{count}}", &row.samples.len().to_string());
                                if row.value.is_empty() {
                                    members.into()
                                } else {
                                    format!("{members} · {}", row.value).into()
                                }
                            } else {
                                row.value.as_str().into()
                            },
                            connection_id: row.connection_id.as_str().into(),
                            connection_details_id: row.connection_details_id.as_str().into(),
                            details: ModelRc::new(VecModel::from(
                                row.details
                                    .iter()
                                    .map(|(section, key, value)| DashboardDetail {
                                        label: text(*section, *key),
                                        value: value.as_str().into(),
                                    })
                                    .collect::<Vec<_>>(),
                            )),
                            choices: choice_model(&row.choices),
                            selected: row.selected.as_str().into(),
                            can_test: row.can_test,
                            expanded: row.expanded,
                            samples: ModelRc::new(VecModel::from(
                                row.samples
                                    .iter()
                                    .map(|sample| DashboardSample {
                                        member: sample.member.as_str().into(),
                                        kind: sample.kind.as_str().into(),
                                        latency: sample.latency.map_or_else(
                                            || "—".into(),
                                            |latency| format!("{latency} ms").into(),
                                        ),
                                    })
                                    .collect::<Vec<_>>(),
                            )),
                        })
                        .collect(),
                    matches!(page, 0 | 1),
                );
                match page {
                    0 => frame.connections_rows = rows,
                    1 => frame.history_rows = rows,
                    2 => frame.outbound_rows = rows,
                    3 => frame.rules_rows = rows,
                    _ => {}
                }
            }
        }
        Self::publish_frame(window, lang, dark, frame);
    }

    fn publish_frame(window: &SingBoxDashboard, lang: Lang, dark: bool, frame: DashboardFrame) {
        Self::apply_chrome(window, lang, dark);
        if window.get_frame() != frame {
            window.set_frame(frame);
        }
    }

    fn render_log_rows(
        window: &SingBoxDashboard,
        lang: Lang,
        reading: &Reading,
        frame: &mut DashboardFrame,
    ) {
        let filter = LogFilter::from_window(window);
        let retained = &reading.log_rows.lines;
        let matched = filter.matching(reading).collect::<Vec<_>>();
        let visible = visible_log_tail(&matched);
        frame.log_rows = ModelRc::new(VecModel::from(
            visible
                .iter()
                .map(|row| DashboardRow {
                    title: row.title.as_ref().into(),
                    value: row.level.into(),
                    ..DashboardRow::default()
                })
                .collect::<Vec<_>>(),
        ));
        frame.empty = words(
            lang,
            "logs",
            if retained.is_empty() {
                "emptyTitle"
            } else {
                "noMatches"
            },
        )
        .into();
        frame.log_limit = words(lang, "dashboard", "logLimit")
            .replace("{{visible}}", &visible.len().to_string())
            .replace("{{matched}}", &matched.len().to_string())
            .replace("{{retained}}", &retained.len().to_string())
            .replace("{{capacity}}", &reading.log_rows.capacity.to_string())
            .into();
    }

    fn language_index(lang: Lang) -> i32 {
        match lang {
            Lang::ZhCN => 0,
            Lang::EnUS => 1,
            Lang::ZhTW => 2,
            Lang::Ru => 3,
            Lang::Fa => 4,
        }
    }

    fn apply_chrome(window: &SingBoxDashboard, lang: Lang, dark: bool) {
        window.set_language(Self::language_index(lang));
        window.set_rtl(lang == Lang::Fa);
        window.set_dark(dark);
    }
}

enum Message {
    Loading,
    Unavailable,
    ConnectionProblem(ActivityRead<()>),
    Ready(Arc<Reading>),
}

fn presented(window: &SingBoxDashboard) -> bool {
    window.window().is_visible()
        && window
            .window()
            .with_winit_window(|window| window.is_minimized())
            .flatten()
            != Some(true)
}

fn unlocked() -> bool {
    matches!(
        project_unlocked_ui_view(|| Ok::<_, ()>(Some(()))),
        Ok(Some(()))
    )
}

fn unlocked_stamp() -> Option<crate::logging::ui_lease::LogPrivacyStamp> {
    project_unlocked_ui_view(|| Ok::<_, ()>(with_log_view_privacy(|stamp| stamp)))
        .ok()
        .flatten()
}

async fn read(
    runtime: &AppRuntime,
    epoch: &Arc<ApiRelayEpoch>,
    port: u16,
    query: &ReadQuery,
    connection_rates: &Mutex<ConnectionRates>,
    local_logs: &Mutex<LocalLogs>,
    io: &mut DashboardIo,
) -> Option<Reading> {
    let page = query.page;
    let proxy = runtime.proxy();
    if !proxy.dashboard_epoch_is_current(epoch) {
        return None;
    }
    match page {
        0 => {
            let generation = proxy.core_generation();
            let read = project_unlocked_ui_view(|| {
                let stats = runtime.stats();
                stats
                    .project_desktop_active(proxy, generation, |table| {
                        let total = table.snapshot().active_connections;
                        let mut rates = connection_rates
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        rates.sample(Instant::now(), table.active_entries());
                        let project = |history: &[ClosedConnectionEntry]| {
                            let page = connection_rows(
                                table
                                    .active_entries()
                                    .rev()
                                    .map(|entry| (entry, None))
                                    .chain(
                                        history.iter().map(|row| (&row.entry, Some(row.closed_at))),
                                    ),
                                &query.connections,
                                &rates,
                            );
                            Reading {
                                active: total.to_string(),
                                rows: page.rows,
                                connection_matched: page.matched,
                                ..Reading::default()
                            }
                        };
                        // The worker commits active then closed under these locks.
                        if query.connections.include_ended {
                            stats.project_desktop_closed(project)
                        } else {
                            Ok(project(&[]))
                        }
                    })?
                    .transpose()
            });
            let problem = match ActivityRead::from_projection(read, runtime, generation) {
                ActivityRead::Ready(reading) => return Some(reading),
                ActivityRead::Loading => None,
                ActivityRead::TooLarge => Some(ActivityRead::TooLarge),
                ActivityRead::Unavailable => Some(ActivityRead::Unavailable),
            };
            *connection_rates
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = ConnectionRates::default();
            problem.map(|problem| Reading {
                connection_problem: Some(problem),
                ..Reading::default()
            })
        }
        1 => project_unlocked_ui_view(|| {
            runtime.stats().project_desktop_closed(|history| {
                let page = connection_rows(
                    history.iter().map(|row| (&row.entry, Some(row.closed_at))),
                    &query.connections,
                    &ConnectionRates::default(),
                );
                Some(Reading {
                    rows: page.rows,
                    connection_matched: page.matched,
                    ..Reading::default()
                })
            })
        })
        .ok()
        .flatten(),
        2 => {
            let client = proxy.verified_dashboard_client(port, epoch)?;
            let (mode, groups) = tokio::try_join!(
                client.get_clash_mode_status(),
                client.first_groups_snapshot()
            )
            .ok()?;
            Some(group_reading(mode, groups))
        }
        3 => {
            let client = proxy.verified_dashboard_client(port, epoch)?;
            let sets = client.get_rule_set_status(Vec::new()).await.ok()?;
            Some(rule_reading(sets))
        }
        tools::PAGE => {
            let outbounds = io.tool_outbounds(proxy, epoch, port).await;
            project_unlocked_ui_view(|| {
                Ok::<_, ()>(Some(Reading {
                    tool_outbounds: outbounds,
                    endpoints: endpoints::current(runtime, port, &query.endpoint),
                    ..Reading::default()
                }))
            })
            .ok()
            .flatten()
        }
        OVERVIEW_PAGE => {
            let mode = async {
                let client = proxy.verified_dashboard_client(port, epoch)?;
                client.get_clash_mode_status().await.ok()
            };
            let (identity, mode) = tokio::join!(io.core_identity(proxy, epoch, port), mode);
            let mode = mode.unwrap_or_default();
            project_unlocked_ui_view(|| {
                let Some(status) = runtime
                    .stats()
                    .dashboard_core_status(proxy)
                    .filter(|_| proxy.dashboard_epoch_is_current(epoch))
                else {
                    return Ok::<_, ()>(None);
                };
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|duration| u64::try_from(duration.as_millis()).ok());
                Ok(Some(Reading {
                    mode: mode.current_mode,
                    modes: mode.mode_list,
                    overview: Some(OverviewReading {
                        status,
                        version: identity.version,
                        uptime: now_ms
                            .zip(identity.started_at_ms)
                            .and_then(|(now, start)| uptime_seconds(now, start)),
                    }),
                    ..Reading::default()
                }))
            })
            .ok()
            .flatten()
        }
        _ => {
            let default_log_level = proxy
                .verified_dashboard_client(port, epoch)?
                .default_log_level()
                .await
                .ok();
            project_unlocked_ui_view(|| {
                let boundary = *CORE_LOG_RESET.borrow();
                let log_rows = local_logs
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .read(boundary);
                Ok::<_, ()>(log_rows.map(|log_rows| Reading {
                    log_rows,
                    log_revision: boundary.revision,
                    default_log_level,
                    ..Reading::default()
                }))
            })
            .ok()
            .flatten()
        }
    }
}

fn group_reading(mode: daemon::ClashModeStatus, groups: Vec<Group>) -> Reading {
    Reading {
        mode: mode.current_mode,
        modes: mode.mode_list,
        rows: groups
            .into_iter()
            .map(|group| Row {
                title: group.tag,
                detail: match (group.r#type.as_str(), group.selected.as_str()) {
                    ("", selected) => selected.into(),
                    (kind, "") => kind.into(),
                    (kind, selected) => format!("{kind} · {selected}"),
                },
                value: group
                    .items
                    .iter()
                    .find(|item| item.tag == group.selected)
                    .filter(|item| item.url_test_time > 0 && item.url_test_delay > 0)
                    .map(|item| format!("{} ms", item.url_test_delay))
                    .unwrap_or_default(),
                can_test: !group.items.is_empty(),
                expanded: group.is_expand,
                samples: group
                    .items
                    .iter()
                    .map(|item| GroupSample {
                        member: item.tag.clone(),
                        kind: item.r#type.clone(),
                        latency: (item.url_test_time > 0 && item.url_test_delay > 0)
                            .then_some(item.url_test_delay),
                    })
                    .collect(),
                choices: if group.selectable {
                    group.items.into_iter().map(|item| item.tag).collect()
                } else {
                    Vec::new()
                },
                selected: group.selected,
                ..Row::default()
            })
            .collect(),
        ..Reading::default()
    }
}

fn rule_reading(sets: daemon::RuleSetStatusResponse) -> Reading {
    Reading {
        rows: sets
            .rule_sets
            .into_iter()
            .map(|set| Row {
                title: set.tag,
                value: set.watcher_state,
                ..Row::default()
            })
            .collect(),
        ..Reading::default()
    }
}

fn uptime_seconds(now_ms: u64, started_at_ms: u64) -> Option<u64> {
    (started_at_ms > 0).then_some(())?;
    now_ms
        .checked_sub(started_at_ms)
        .map(|millis| millis / 1000)
}

fn apply_overview(frame: &mut DashboardFrame, lang: Lang, overview: &OverviewReading) {
    let status = overview.status;
    let detail = |key, value: Option<String>| DashboardDetail {
        label: words(lang, "dashboard", key).into(),
        value: value.unwrap_or_else(|| "—".into()).into(),
    };
    let uptime = overview.uptime.map(|seconds| {
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    });
    let count = |value: i32| value.to_string();
    frame.overview_ready = true;
    frame.overview_identity = ModelRc::new(VecModel::from(vec![
        detail("coreVersion", overview.version.clone()),
        detail("uptime", uptime),
    ]));
    frame.overview_status = ModelRc::new(VecModel::from(vec![
        detail("memory", Some(byte_text(status.memory))),
        detail("goroutines", Some(count(status.goroutines))),
    ]));
    frame.overview_connections = ModelRc::new(VecModel::from(vec![
        detail("inboundConnections", status.inbound_connections.map(count)),
        detail(
            "outboundConnections",
            Some(count(status.outbound_connections)),
        ),
    ]));
    frame.overview_upload = detail("totalUpload", status.total_upload.map(byte_text));
    frame.overview_download = detail("totalDownload", status.total_download.map(byte_text));
}

fn dashboard_rows(
    current: &ModelRc<DashboardRow>,
    mut rows: Vec<DashboardRow>,
    connections: bool,
) -> ModelRc<DashboardRow> {
    // Keep a pressed or focused control attached to the same connection or group.
    if current.row_count() != rows.len()
        || !current.iter().zip(&rows).all(|(old, next)| {
            if connections {
                old.connection_details_id == next.connection_details_id
            } else {
                old.title == next.title
            }
        })
    {
        return ModelRc::new(VecModel::from(rows));
    }

    for (old, next) in current.iter().zip(&mut rows) {
        if old.details.iter().eq(next.details.iter()) {
            next.details = old.details;
        }
        if old.choices.iter().eq(next.choices.iter()) {
            next.choices = old.choices;
        }
        if old.samples.iter().eq(next.samples.iter()) {
            next.samples = old.samples;
        }
    }
    let mut next = ModelRc::new(VecModel::from(rows));
    retain_rows(current, &mut next);
    next
}

fn retain_log_rows(current: &ModelRc<DashboardRow>, next: &mut ModelRc<DashboardRow>) {
    let count = current.row_count();
    if next.row_count() > count && current.iter().eq(next.iter().take(count)) {
        if let Some(rows) = current.as_any().downcast_ref::<VecModel<DashboardRow>>() {
            rows.extend(next.iter().skip(count));
            *next = current.clone();
            return;
        }
    }
    retain_rows(current, next);
}

fn choice_model(choices: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        choices
            .iter()
            .map(|choice| SharedString::from(choice.as_str()))
            .collect::<Vec<_>>(),
    ))
}

fn endpoint_facts(lang: Lang, facts: &[(&str, String)]) -> ModelRc<DashboardDetail> {
    ModelRc::new(VecModel::from(
        facts
            .iter()
            .map(|(key, value)| DashboardDetail {
                label: words(lang, "dashboardEndpoints", key).into(),
                value: value.as_str().into(),
            })
            .collect::<Vec<_>>(),
    ))
}

fn device_details(lang: Lang, details: &endpoints::DeviceDetails) -> ModelRc<DashboardDetail> {
    let label = |key| words(lang, "dashboardEndpoints", key);
    let time = |seconds| {
        let iso = created_at_to_rfc3339(seconds)?;
        Some(format!(
            "\u{2066}{} UTC\u{2069}",
            iso.get(..16)?.replace('T', " ")
        ))
    };
    let mut facts = Vec::new();
    let mut push = |label: &str, value: &str| {
        facts.push(DashboardDetail {
            label: label.into(),
            value: value.into(),
        });
    };
    if !details.os.trim().is_empty() {
        push(label("deviceOS"), &details.os);
    }
    if details.expired {
        push(
            label("deviceKeyExpiry"),
            words(lang, "measurement", "expired"),
        );
    } else if details.key_expiry == 0 {
        push(label("deviceKeyExpiry"), label("deviceExpiryDisabled"));
    } else if let Some(expiry) = time(details.key_expiry) {
        push(label("deviceKeyExpiry"), &expiry);
    }
    if let Some(last_seen) = details.last_seen.and_then(time) {
        push(label("deviceLastSeen"), &last_seen);
    }
    if let Some(active) = details.exit_node {
        push(
            label("exit"),
            if active {
                words(lang, "ts", "exitInUse")
            } else {
                label("deviceExitAvailable")
            },
        );
    }
    if details.shared_in {
        push(label("deviceSharedIn"), label("deviceSharedInYes"));
    }
    ModelRc::new(VecModel::from(facts))
}

fn source_endpoint(entry: &ConnectionEntry) -> String {
    entry.metadata.as_ref().map_or_else(String::new, |meta| {
        connection_display::endpoint(
            meta.source_ip.as_deref().unwrap_or_default(),
            meta.source_port.as_deref(),
        )
    })
}

fn connection_matches(entry: &ConnectionEntry, query: &str) -> bool {
    let metadata = entry.metadata.as_ref();
    let detail = entry.native_detail.as_deref();
    query.split_whitespace().all(|term| {
        let matches = |value: Option<&str>, term: &str| {
            value.is_some_and(|value| value.to_lowercase().contains(term))
        };
        match term.split_once(':') {
            Some(("network", value)) => metadata
                .and_then(|meta| meta.network.as_deref())
                .is_some_and(|network| network.eq_ignore_ascii_case(value)),
            Some(("inbound", value)) => matches(detail.and_then(|d| d.inbound.as_deref()), value),
            Some(("inbound.type", value)) => {
                matches(metadata.and_then(|m| m.inbound_type.as_deref()), value)
            }
            Some(("source", value)) => source_endpoint(entry).to_lowercase().contains(value),
            Some(("destination", value)) => connection_display::destination(entry)
                .to_lowercase()
                .contains(value),
            Some(("outbound", value)) => matches(detail.and_then(|d| d.outbound.as_deref()), value),
            _ => {
                matches(detail.and_then(|d| d.outbound.as_deref()), term)
                    || source_endpoint(entry).to_lowercase().contains(term)
                    || connection_display::matches(entry, term)
            }
        }
    })
}

struct ConnectionPage {
    rows: Vec<Row>,
    matched: usize,
}

fn connection_rows<'a>(
    entries: impl Iterator<Item = (&'a ConnectionEntry, Option<i64>)>,
    query: &ConnectionQuery,
    rates: &ConnectionRates,
) -> ConnectionPage {
    const VISIBLE_LIMIT: usize = 500;

    let matching = entries.filter(|(entry, _)| connection_matches(entry, &query.search));
    let make_row = |(entry, closed_at)| connection_row(entry, closed_at, query, rates);
    let mut ranked = matching.enumerate().collect::<Vec<_>>();
    let matched = ranked.len();
    let order = |(a_index, a): &(usize, (&ConnectionEntry, Option<i64>)),
                 (b_index, b): &(usize, (&ConnectionEntry, Option<i64>))| {
        let by_measurement = match query.sort {
            ConnectionOrder::Newest => std::cmp::Ordering::Equal,
            ConnectionOrder::Total => connection_display::compare(*b, *a, 6, rates),
            ConnectionOrder::Rate => rates
                .rate(b.0)
                .filter(|_| b.1.is_none())
                .cmp(&rates.rate(a.0).filter(|_| a.1.is_none())),
        };
        by_measurement
            .then_with(|| b.0.start.cmp(&a.0.start))
            .then_with(|| a_index.cmp(b_index))
    };
    if ranked.len() > VISIBLE_LIMIT {
        ranked.select_nth_unstable_by(VISIBLE_LIMIT, order);
        ranked.truncate(VISIBLE_LIMIT);
    }
    ranked.sort_unstable_by(order);
    ConnectionPage {
        rows: ranked
            .into_iter()
            .map(|(_, entry)| make_row(entry))
            .collect(),
        matched,
    }
}

fn connection_row(
    entry: &ConnectionEntry,
    closed_at: Option<i64>,
    query: &ConnectionQuery,
    rates: &ConnectionRates,
) -> Row {
    let target = connection_display::host(entry);
    let bytes = match (entry.download, entry.upload) {
        (Some(down), Some(up)) => format!("↓ {}  ↑ {}", byte_text(down), byte_text(up)),
        _ => String::new(),
    };
    let rate = closed_at.is_none().then(|| rates.rate(entry)).flatten();
    let value = if closed_at.is_none() && query.sort == ConnectionOrder::Rate {
        rate.map_or_else(|| "—".into(), |rate| format!("{}/s", byte_text(rate)))
    } else {
        bytes.clone()
    };
    let details_id = match closed_at {
        Some(ended) => format!("{ended}/{}", entry.id),
        None => entry.id.clone(),
    };
    let details = if details_id == query.expanded_id {
        let metadata = entry.metadata.as_ref();
        let detail = entry.native_detail.as_deref();
        let observed = |read: fn(&polaris_stats_engine::NativeConnectionDetail) -> Option<&str>| {
            detail.and_then(read).map(str::to_owned).unwrap_or_default()
        };
        let inbound_type = metadata
            .and_then(|meta| meta.inbound_type.clone())
            .unwrap_or_default();
        let network = metadata
            .and_then(|meta| meta.network.as_deref())
            .map(str::to_uppercase)
            .unwrap_or_default();
        let domain = metadata
            .and_then(|meta| meta.host.clone())
            .unwrap_or_default();
        let process = metadata
            .and_then(|meta| meta.process_path.clone())
            .unwrap_or_default();
        let process = match (
            process.as_str(),
            detail.and_then(|details| details.process_id),
        ) {
            ("", None) => String::new(),
            ("", Some(id)) => id.to_string(),
            (_, None) => process,
            (_, Some(id)) => format!("{process} ({id})"),
        };
        [
            ("dashboard", "connectionId", entry.id.clone()),
            (
                "dashboard",
                "connectionInbound",
                observed(|d| d.inbound.as_deref()),
            ),
            ("dashboard", "connectionInboundType", inbound_type),
            (
                "dashboard",
                "connectionIpVersion",
                detail
                    .and_then(|d| d.ip_version)
                    .map_or_else(String::new, |version| format!("IPv{version}")),
            ),
            ("dashboard", "connectionNetwork", network),
            ("dashboard", "connectionSource", source_endpoint(entry)),
            (
                "connections",
                "colDest",
                connection_display::destination(entry),
            ),
            ("dashboard", "connectionDomain", domain),
            (
                "dashboard",
                "connectionProtocol",
                observed(|d| d.protocol.as_deref()),
            ),
            (
                "dashboard",
                "connectionUser",
                observed(|d| d.user.as_deref()),
            ),
            (
                "dashboard",
                "connectionFromOutbound",
                observed(|d| d.from_outbound.as_deref()),
            ),
            (
                "dashboard",
                "connectionOutbound",
                observed(|d| d.outbound.as_deref()),
            ),
            (
                "dashboard",
                "connectionOutboundType",
                observed(|d| d.outbound_type.as_deref()),
            ),
            (
                "connections",
                "colRule",
                entry
                    .rule_name
                    .clone()
                    .unwrap_or_else(|| entry.rule.clone()),
            ),
            ("connections", "colChain", entry.chains.join(" · ")),
            ("connections", "colTraffic", bytes),
            (
                "dashboard",
                "connectionStarted",
                entry.start.clone().unwrap_or_default(),
            ),
            (
                "connections",
                "colEnded",
                closed_at
                    .and_then(created_at_to_rfc3339)
                    .unwrap_or_default(),
            ),
            ("connections", "colProcess", process),
            (
                "dashboard",
                "connectionProcessUser",
                observed(|d| d.process_user.as_deref()),
            ),
        ]
        .into_iter()
        .filter(|(_, _, value)| !value.is_empty())
        .collect()
    } else {
        Vec::new()
    };
    Row {
        title: if target.is_empty() { "—" } else { target }.into(),
        detail: entry.chains.join(" · "),
        value,
        connection_id: if closed_at.is_none() {
            entry.id.clone()
        } else {
            String::new()
        },
        connection_details_id: details_id,
        connection_ended: closed_at.is_some(),
        details,
        ..Row::default()
    }
}

fn displayed_logs(
    window: &SingBoxDashboard,
    activity: &Arc<Mutex<ActivityView>>,
) -> Option<(ConnectionAuthority, u64, String)> {
    if window.get_page() != 4 || window.get_action_pending() {
        return None;
    }
    let view = activity.lock().ok()?;
    let authority = view
        .authority
        .clone()
        .filter(|authority| authority.page == 4)?;
    let (_, _, reading) = view.visible_logs()?;
    let filter = LogFilter::from_window(window);
    let text = filter
        .matching(&reading)
        .map(|row| format!("[{}] {}\n", row.level.to_uppercase(), row.title))
        .collect::<String>();
    (!text.is_empty()).then_some((authority, reading.log_revision, text))
}

fn log_view_is_current(
    proxy: &crate::runtime::proxy::ProxyRuntime,
    authority: &ConnectionAuthority,
    revision: u64,
) -> bool {
    authority.presentation.is_current()
        && unlocked_stamp() == Some(authority.privacy)
        && authority.source.is_current(proxy)
        && authority.log_revision() == Some(revision)
}

async fn save_displayed_logs(
    runtime: &AppRuntime,
    authority: &ConnectionAuthority,
    revision: u64,
    text: String,
    lang: Lang,
) -> Option<bool> {
    use crate::commands::picked_file;
    if !log_view_is_current(runtime.proxy(), authority, revision) {
        return None;
    }
    let dialog = rfd::FileDialog::new()
        .set_title(words(lang, "logs", "export"))
        .add_filter("TXT", &["txt"]);
    let picked =
        match picked_file::pick_native_file(Some("sing-box-dashboard-logs.txt".into()), dialog, ())
            .await
        {
            Ok(Some((path, _))) => path,
            Ok(None) => return None,
            Err(_) => return Some(false),
        };
    let proxy = runtime.proxy.clone();
    let authority = authority.clone();
    picked_file::with_native_picked_gateway_blocking(Some(picked), true, move |gateway, path| {
        let path = path?;
        log_view_is_current(&proxy, &authority, revision)
            .then(|| picked_file::write_picked(gateway, &path, text.as_bytes()).is_ok())
    })
    .await
    .unwrap_or(Some(false))
}

async fn write_egress_action(
    fence: Option<&SelectorWriteFence>,
    current: impl Fn() -> bool,
    write: impl Future<Output = Result<(), ()>>,
) -> bool {
    let _write = match fence {
        Some(fence) if current() => Some(fence.begin().await),
        Some(_) => return false,
        None => None,
    };
    // The local writer can wait for a forced-proxy fetch to release its lease.
    current() && write.await.is_ok()
}

async fn run_action(
    runtime: &AppRuntime,
    authority: &ConnectionAuthority,
    action: &DashboardAction,
    lang: Lang,
) -> Option<bool> {
    let proxy = runtime.proxy();
    let current = || {
        authority.presentation.is_current()
            && unlocked_stamp() == Some(authority.privacy)
            && authority.source.is_current(proxy)
    };
    if !current() {
        return None;
    }
    let client = authority.source.client(runtime)?;
    let local_egress_fence = authority.source.is_local().then_some(&SELECTOR_WRITE_FENCE);
    let accepted = match action {
        DashboardAction::CloseConnection(id) => {
            current() && client.close_connection(id.clone()).await.is_ok()
        }
        DashboardAction::CloseAllConnections => {
            current() && client.close_all_connections().await.is_ok()
        }
        DashboardAction::ClearLogs => match &authority.source {
            DashboardSource::Local { .. } => {
                let mut reset = CORE_LOG_RESET.subscribe();
                let before = reset.borrow_and_update().revision;
                current()
                    && client.clear_logs().await.is_ok()
                    && tokio::time::timeout(
                        SNAPSHOT_TIMEOUT,
                        reset.wait_for(|frame| frame.revision != before),
                    )
                    .await
                    .is_ok_and(|receipt| receipt.is_ok())
            }
            DashboardSource::Remote(_) => {
                let mut reset = authority.log_clock.clone()?;
                let before = reset.borrow_and_update().empty_reset;
                current()
                    && client.clear_logs().await.is_ok()
                    && tokio::time::timeout(
                        SNAPSHOT_TIMEOUT,
                        reset.wait_for(|frame| frame.empty_reset != before),
                    )
                    .await
                    .is_ok_and(|receipt| receipt.is_ok())
            }
        },
        DashboardAction::SaveLogs { text, revision } => {
            return save_displayed_logs(runtime, authority, *revision, text.clone(), lang).await;
        }
        DashboardAction::SelectGroup(group, member) => {
            let selectable = client
                .first_groups_snapshot()
                .await
                .ok()
                .is_some_and(|groups| {
                    groups.iter().any(|row| {
                        row.tag == *group
                            && row.selectable
                            && row.items.iter().any(|item| item.tag == *member)
                    })
                });
            selectable
                && write_egress_action(
                    local_egress_fence,
                    &current,
                    client.select_outbound(group.clone(), member.clone()),
                )
                .await
                && client
                    .first_groups_snapshot()
                    .await
                    .ok()
                    .is_some_and(|groups| {
                        groups
                            .iter()
                            .any(|row| row.tag == *group && row.selected == *member)
                    })
        }
        DashboardAction::SelectMode(mode) => {
            let offered = client
                .get_clash_mode_status()
                .await
                .ok()
                .is_some_and(|status| status.mode_list.contains(mode));
            offered
                && write_egress_action(
                    local_egress_fence,
                    &current,
                    client.set_clash_mode(mode.clone()),
                )
                .await
                && client
                    .get_clash_mode_status()
                    .await
                    .ok()
                    .is_some_and(|status| status.current_mode == *mode)
        }
        DashboardAction::SetGroupExpanded(tag, expanded) => {
            let offered = client
                .first_groups_snapshot()
                .await
                .ok()
                .is_some_and(|groups| {
                    groups
                        .iter()
                        .any(|group| group.tag == *tag && !group.items.is_empty())
                });
            offered
                && current()
                && client
                    .set_group_expanded(tag.clone(), *expanded)
                    .await
                    .is_ok()
                && client
                    .first_groups_snapshot()
                    .await
                    .ok()
                    .is_some_and(|groups| {
                        groups
                            .iter()
                            .any(|group| group.tag == *tag && group.is_expand == *expanded)
                    })
        }
        DashboardAction::RemoteTailnet(action) => {
            let management::Client::Remote(client) = &client else {
                return None;
            };
            action.run(client, &current).await
        }
        DashboardAction::TestGroup(group) => test_group(&client, group, None, &current).await,
        DashboardAction::TestMember(group, item) => {
            test_group(&client, group, Some(item), &current).await
        }
    };
    current().then_some(accepted)
}

fn is_fresh_group_result(before: &Group, after: &Group, member: Option<&str>) -> bool {
    before.tag == after.tag
        && after.items.iter().any(|measured| {
            measured.url_test_delay > 0
                && member.is_none_or(|tag| tag == measured.tag)
                && before.items.iter().any(|old| {
                    old.tag == measured.tag && measured.url_test_time > old.url_test_time
                })
        })
}

async fn test_group(
    client: &management::Client,
    tag: &str,
    member: Option<&str>,
    current: impl Fn() -> bool,
) -> bool {
    let Ok(mut stream) = client.open_groups().await else {
        return false;
    };
    let Ok(Ok(Some(first))) = tokio::time::timeout(SNAPSHOT_TIMEOUT, stream.message()).await else {
        return false;
    };
    let Some(before) = first
        .group
        .into_iter()
        .find(|group| group.tag == tag && !group.items.is_empty())
    else {
        return false;
    };
    if member.is_some_and(|item| !before.items.iter().any(|row| row.tag == item))
        || !current()
        || client.url_test(member.unwrap_or(tag)).await.is_err()
    {
        return false;
    }
    // URLTest acknowledges admission only. Wait for the same group's actual
    // history to advance instead of endorsing an old delay in the first frame.
    tokio::time::timeout(Duration::from_secs(12), async {
        while current() {
            let Ok(Some(update)) = stream.message().await else {
                return false;
            };
            if update
                .group
                .iter()
                .any(|after| is_fresh_group_result(&before, after, member))
            {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

fn byte_text(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

use crate::slint_host::locale_catalog as catalog;
pub(super) use crate::slint_host::words;

fn words_nested(lang: Lang, section: &str, category: &str, key: &str) -> &'static str {
    catalog(lang)[section][category][key].as_str().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::{group_reading, is_fresh_group_result};
    use polaris_singbox_grpc::daemon::{ClashModeStatus, Group, GroupItem};

    #[test]
    fn device_details_display_reported_times_and_expiry_state() {
        use super::{device_details, endpoints::DeviceDetails, Lang, Model};
        let rows = |details: &DeviceDetails| {
            device_details(Lang::EnUS, details)
                .iter()
                .map(|row| (row.label.to_string(), row.value.to_string()))
                .collect::<Vec<_>>()
        };
        let mut details = DeviceDetails {
            os: "linux".into(),
            key_expiry: 1_767_225_600,
            expired: false,
            last_seen: Some(1_767_225_600),
            exit_node: Some(false),
            shared_in: true,
        };
        let values = rows(&details);
        let time = "\u{2066}2026-01-01 00:00 UTC\u{2069}";
        assert_eq!(values[0], ("Operating system".into(), "linux".into()));
        assert_eq!(values[1], ("Key expiry".into(), time.into()));
        assert_eq!(values[2], ("Last seen".into(), time.into()));
        assert_eq!(values[3], ("Exit node".into(), "Available".into()));
        assert_eq!(values[4], ("Shared with you".into(), "Yes".into()));
        details.expired = true;
        assert_eq!(rows(&details)[1].1, "Expired");
        details.expired = false;
        details.key_expiry = 0;
        details.last_seen = Some(0);
        let values = rows(&details);
        assert_eq!(values[1].1, "Disabled");
        assert!(!values.iter().any(|(label, _)| label == "Last seen"));
    }

    #[test]
    fn outbound_groups_keep_reported_types_and_count_unmeasured_members() {
        let rows = group_reading(
            ClashModeStatus::default(),
            vec![Group {
                r#type: "Selector".into(),
                selected: "first".into(),
                selectable: true,
                items: vec![
                    GroupItem {
                        tag: "first".into(),
                        r#type: "SOCKS".into(),
                        url_test_time: 1,
                        url_test_delay: 42,
                    },
                    GroupItem {
                        tag: "second".into(),
                        r#type: "Direct".into(),
                        ..GroupItem::default()
                    },
                ],
                ..Group::default()
            }],
        )
        .rows;
        assert_eq!(rows[0].detail, "Selector · first");
        assert_eq!(rows[0].value, "42 ms");
        assert_eq!(rows[0].samples.len(), 2);
        assert_eq!(rows[0].samples[0].kind, "SOCKS");
        assert_eq!(rows[0].samples[0].latency, Some(42));
        assert_eq!(rows[0].samples[1].kind, "Direct");
        assert_eq!(rows[0].samples[1].latency, None);
    }

    #[test]
    fn member_test_requires_a_fresh_result_for_the_requested_member() {
        let sample = |tag: &str, url_test_time| GroupItem {
            tag: tag.into(),
            url_test_time,
            url_test_delay: 20,
            ..Default::default()
        };
        let before = Group {
            tag: "group".into(),
            items: vec![sample("first", 1), sample("second", 1)],
            ..Default::default()
        };
        let mut after = before.clone();
        after.items[1].url_test_time = 2;
        assert!(is_fresh_group_result(&before, &after, None));
        assert!(is_fresh_group_result(&before, &after, Some("second")));
        assert!(!is_fresh_group_result(&before, &after, Some("first")));
        after.items[1].url_test_delay = 0;
        assert!(!is_fresh_group_result(&before, &after, Some("second")));
        after.items[1].url_test_delay = 20;
        after.tag = "other".into();
        assert!(!is_fresh_group_result(&before, &after, Some("second")));
    }
}

#[cfg(test)]
mod overview_tests {
    use super::uptime_seconds;

    #[test]
    fn uptime_uses_reported_milliseconds_and_never_invents_a_start() {
        assert_eq!(
            uptime_seconds(1_798_016_524_127, 1_798_016_520_001),
            Some(4)
        );
        assert_eq!(uptime_seconds(1_798_016_524_127, 0), None);
        assert_eq!(uptime_seconds(1_798_016_524_127, 1_798_016_530_000), None);
    }
}

#[cfg(test)]
mod connection_view_tests {
    use super::*;
    use polaris_stats_engine::ConnectionMetadata;

    fn entry(id: usize) -> ConnectionEntry {
        ConnectionEntry {
            id: id.to_string(),
            metadata: Some(ConnectionMetadata {
                host: Some(format!("host-{id}.test")),
                source_ip: Some("2001:db8::1".into()),
                source_port: Some("443".into()),
                ..Default::default()
            }),
            upload: Some(0),
            download: Some(0),
            ..Default::default()
        }
    }

    #[test]
    fn search_checks_the_full_census_and_details_keep_the_source_endpoint() {
        let entries = (0..602).map(entry).collect::<Vec<_>>();
        let page = connection_rows(
            entries.iter().map(|entry| (entry, None)),
            &ConnectionQuery {
                search: "host-601.test".into(),
                expanded_id: "601".into(),
                ..Default::default()
            },
            &ConnectionRates::default(),
        );
        assert_eq!(page.matched, 1);
        let rows = page.rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].connection_id, "601");
        assert!(rows[0]
            .details
            .iter()
            .any(|(_, key, value)| { *key == "connectionSource" && value == "[2001:db8::1]:443" }));
    }

    #[test]
    fn connection_limit_reports_the_filtered_census_and_keeps_ranked_rows() {
        let mut entries = (0..620).map(entry).collect::<Vec<_>>();
        for entry in entries.iter_mut().skip(512) {
            entry.metadata.as_mut().unwrap().host = Some("excluded.test".into());
        }
        for (index, entry) in entries.iter_mut().enumerate() {
            entry.download = Some(index as u64);
        }
        let page = connection_rows(
            entries.iter().map(|entry| (entry, None)),
            &ConnectionQuery {
                search: "host-".into(),
                sort: ConnectionOrder::Total,
                ..Default::default()
            },
            &ConnectionRates::default(),
        );
        assert_eq!(page.matched, 512);
        assert_eq!(page.rows.len(), 500);
        assert_eq!(page.rows[0].connection_id, "511");
        assert_eq!(page.rows[499].connection_id, "12");
    }

    #[test]
    fn qualified_connection_search_uses_exact_observed_fields() {
        let mut connection = entry(1);
        let metadata = connection.metadata.as_mut().unwrap();
        metadata.network = Some("TCP".into());
        metadata.inbound_type = Some("Tun".into());
        metadata.destination_ip = Some("203.0.113.8".into());
        metadata.destination_port = Some("80".into());
        connection.chains.push("not-the-outbound-tag".into());
        connection.native_detail = Some(Arc::new(polaris_stats_engine::NativeConnectionDetail {
            inbound: Some("Main-Tun".into()),
            outbound: Some("Proxy".into()),
            ..Default::default()
        }));
        assert!(connection_matches(&connection, "network:tcp inbound:main inbound.type:tun source:[2001:db8::1]:443 destination:203.0.113.8:80 outbound:proxy"));
        assert!(!connection_matches(&connection, "network:tc"));
        assert!(!connection_matches(
            &connection,
            "outbound:not-the-outbound-tag"
        ));
        assert!(!connection_matches(
            &connection,
            "inbound:other outbound:proxy"
        ));
        connection.native_detail = None;
        assert!(!connection_matches(
            &connection,
            "outbound:not-the-outbound-tag"
        ));
    }

    #[test]
    fn a_newer_ended_connection_can_precede_an_older_live_connection() {
        let mut live = entry(1);
        live.start = Some("2026-12-21T09:00:00.000Z".into());
        let mut ended = entry(2);
        ended.start = Some("2026-12-21T09:01:00.000Z".into());
        let page = connection_rows(
            [(&live, None), (&ended, Some(1_798_016_520_000))].into_iter(),
            &ConnectionQuery::default(),
            &ConnectionRates::default(),
        );
        assert_eq!(page.matched, 2);
        let rows = page.rows;
        assert_eq!(rows.len(), 2);
        assert!(rows[0].connection_ended);
        assert!(rows[0].connection_id.is_empty());
        assert_eq!(rows[1].connection_id, "1");
    }

    #[test]
    fn sorting_by_speed_uses_observed_deltas_and_differs_from_total_traffic() {
        let mut entries = [entry(1), entry(2)];
        entries[0].download = Some(2_000);
        let now = Instant::now();
        let mut rates = ConnectionRates::default();
        rates.sample(now, entries.iter());
        entries[0].download = Some(2_100);
        entries[1].download = Some(500);
        rates.sample(now + Duration::from_secs(1), entries.iter());
        for (sort, expected) in [(ConnectionOrder::Total, "1"), (ConnectionOrder::Rate, "2")] {
            let page = connection_rows(
                entries.iter().map(|entry| (entry, None)),
                &ConnectionQuery {
                    sort,
                    ..Default::default()
                },
                &rates,
            );
            assert_eq!(page.rows[0].connection_id, expected);
        }
    }
}

#[cfg(test)]
mod log_filter_tests {
    use super::*;

    #[test]
    fn dashboard_connection_refresh_retains_rows_with_the_same_identity() {
        let row = |id: &str, value: &str| DashboardRow {
            connection_details_id: id.into(),
            value: value.into(),
            details: ModelRc::new(VecModel::from(vec![DashboardDetail {
                label: "Host".into(),
                value: id.into(),
            }])),
            ..Default::default()
        };
        let current = dashboard_rows(
            &ModelRc::default(),
            vec![row("first", "1"), row("second", "2")],
            true,
        );
        let initial_details = current.row_data(0).unwrap().details;
        let updated = dashboard_rows(&current, vec![row("first", "3"), row("second", "2")], true);
        assert!(updated == current);
        let first = updated.row_data(0).unwrap();
        assert_eq!(first.value.as_str(), "3");
        assert!(first.details == initial_details);

        let reordered = dashboard_rows(&current, vec![row("second", "2"), row("first", "3")], true);
        assert!(reordered != current);
        assert_eq!(
            reordered
                .row_data(0)
                .unwrap()
                .connection_details_id
                .as_str(),
            "second"
        );
        assert_eq!(
            current.row_data(0).unwrap().connection_details_id.as_str(),
            "first"
        );
    }

    #[test]
    fn dashboard_log_append_and_rollover_keep_the_presented_model() {
        let logs = |lines: &[&str]| {
            ModelRc::new(VecModel::from(
                lines
                    .iter()
                    .map(|line| DashboardRow {
                        title: (*line).into(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            ))
        };
        let current = logs(&["first"]);
        let mut appended = logs(&["first", "second"]);
        retain_log_rows(&current, &mut appended);
        assert!(appended == current);
        assert_eq!(current.row_count(), 2);
        let mut rolled = logs(&["second", "third"]);
        retain_log_rows(&current, &mut rolled);
        assert!(rolled == current);
        assert_eq!(current.row_data(0).unwrap().title.as_str(), "second");
        assert_eq!(current.row_data(1).unwrap().title.as_str(), "third");
    }

    #[test]
    fn dashboard_log_limit_applies_after_filtering_and_leaves_all_matches_for_export() {
        let reading = Reading {
            log_rows: LogRows {
                capacity: 3000,
                lines: (0..3000)
                    .map(|number| LogLine {
                        title: format!("row {number}").into(),
                        level: if number % 2 == 0 { "info" } else { "debug" },
                    })
                    .collect(),
            },
            default_log_level: Some(LogLevel::Info),
            ..Reading::default()
        };
        let filter = LogFilter::default();
        let matching = filter.matching(&reading).collect::<Vec<_>>();
        let visible = visible_log_tail(&matching);
        assert_eq!(matching.len(), 1500);
        assert_eq!(visible.len(), 1000);
        assert_eq!(visible[0].title.as_ref(), "row 1000");
        assert_eq!(visible[999].title.as_ref(), "row 2998");
    }

    #[test]
    fn dashboard_pause_keeps_one_display_and_export_snapshot_until_resume_or_invalidation() {
        let read = |revision, title: &str| Reading {
            log_revision: revision,
            log_rows: LogRows {
                capacity: 2000,
                lines: vec![LogLine {
                    title: title.into(),
                    level: "info",
                }]
                .into(),
            },
            ..Reading::default()
        };
        let mut view = ActivityView::default();
        let initial = view
            .accept_reading(4, Lang::EnUS, false, read(3, "original"))
            .unwrap();
        view.frozen_logs = Some(initial.clone());
        assert!(view
            .accept_reading(4, Lang::EnUS, false, read(3, "new"))
            .is_none());
        assert!(Arc::ptr_eq(&initial, &view.visible_logs().unwrap().2));

        let dark = view
            .accept_reading(4, Lang::EnUS, true, read(3, "new"))
            .unwrap();
        assert!(Arc::ptr_eq(&initial, &dark));
        view.frozen_logs = None;
        let latest = view.visible_logs().unwrap().2;
        assert_eq!(latest.log_rows.lines[0].title.as_ref(), "new");

        view.frozen_logs = Some(latest);
        let replacement = view
            .accept_reading(4, Lang::EnUS, true, read(4, "reset"))
            .unwrap();
        assert_eq!(replacement.log_rows.lines[0].title.as_ref(), "reset");
        assert!(view.frozen_logs.is_none());

        view.frozen_logs = Some(replacement);
        view.revoke_presentation();
        assert!(view.visible_logs().is_none());
        assert!(view.frozen_logs.is_none());
    }

    #[test]
    fn dashboard_log_filter_applies_core_default_and_matches_masked_rows() {
        let visible_info = LogLine {
            title: "Connected to [masked]".into(),
            level: "info",
        };
        let warning = LogLine {
            level: "warn",
            ..visible_info
        };
        assert_eq!(
            LogFilter::default().ceiling(Some(LogLevel::Warn)),
            LogLevel::Warn as i32
        );
        assert!(LogFilter::default().accepts(&warning, Some(LogLevel::Warn)));
        let filter = LogFilter {
            query: "connected".into(),
            level: 3,
        };
        assert!(filter.accepts(&warning, Some(LogLevel::Error)));
        let filter = LogFilter {
            query: "example.org".into(),
            level: 5,
        };
        assert!(!filter.accepts(&warning, Some(LogLevel::Trace)));
        let filter = LogFilter {
            query: "masked".into(),
            level: 1,
        };
        assert!(!filter.accepts(&warning, Some(LogLevel::Trace)));
        let fatal = LogLine {
            level: "fatal",
            ..warning
        };
        assert!(LogFilter::default().accepts(&fatal, Some(LogLevel::Info)));
        assert!(filter.accepts(&fatal, Some(LogLevel::Error)));
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::{write_egress_action, Presentation, SelectorWriteFence};

    #[tokio::test(start_paused = true)]
    async fn local_egress_write_rechecks_authority_after_revoking_forced_fetch() {
        use std::time::Duration;

        let fence = SelectorWriteFence::new();
        let epoch = fence.stable_epoch().unwrap();
        let lease = fence.forced_fetch();
        let authority = Presentation::new();
        let local = write_egress_action(Some(&fence), || authority.is_current(), async {
            panic!("revoked authority must not send a local write");
        });
        let revoke = async {
            fence.changed_since(epoch).await;
            assert!(write_egress_action(None, || true, async { Ok(()) }).await);
            authority.revoke();
            drop(lease);
        };
        let (written, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(local, revoke)
        })
        .await
        .expect("the local writer must announce the write before the fetch releases its lease");
        assert!(!written);
        assert!(fence.stable_epoch().is_some());
    }

    #[tokio::test]
    async fn returning_to_the_same_page_does_not_reopen_an_old_presentation() {
        let before_navigation = Presentation::new();
        let pending_reply = before_navigation.clone();
        before_navigation.revoke();
        let after_navigation = Presentation::new();

        assert!(!pending_reply.same_as(&after_navigation));
        assert!(!pending_reply.is_current());
        let old_reply = pending_reply.while_current(async {
            panic!("the revoked presentation must never start the pending read")
        });
        assert_eq!(old_reply.await, None::<()>);
        assert_eq!(after_navigation.while_current(async { 7 }).await, Some(7));
    }

    #[tokio::test]
    async fn canceling_one_measurement_keeps_the_current_page_available() {
        use std::future::pending;
        use tokio::sync::oneshot;

        let page = Presentation::new();
        let measurement = Presentation::new();
        let (opened, ready) = oneshot::channel();
        let task = {
            let page = page.clone();
            let measurement = measurement.clone();
            tokio::spawn(async move {
                page.while_current(measurement.while_current(async {
                    opened.send(()).unwrap();
                    pending::<()>().await;
                }))
                .await
            })
        };
        ready.await.unwrap();
        measurement.revoke();
        assert_eq!(task.await.unwrap(), Some(None));

        let next = Presentation::new();
        assert_eq!(
            page.while_current(next.while_current(async { 7 })).await,
            Some(Some(7)),
        );
    }

    #[tokio::test]
    async fn closing_a_window_releases_its_in_flight_management_slot() {
        use std::{future::pending, sync::Arc, time::Duration};
        use tokio::sync::{oneshot, Mutex};

        let slot = Arc::new(Mutex::new(()));
        let current_window = Presentation::new();
        let (started, confirmed) = oneshot::channel();
        let old_operation = {
            let slot = slot.clone();
            let presentation = current_window.clone();
            tokio::spawn(async move {
                presentation
                    .while_current(async move {
                        let _operation = slot.lock().await;
                        started.send(()).unwrap();
                        pending::<()>().await;
                    })
                    .await
            })
        };
        confirmed.await.unwrap();
        assert!(
            slot.try_lock().is_err(),
            "the previous operation owns the slot"
        );

        current_window.revoke();
        let new_window = Presentation::new();
        let next = new_window.while_current(async {
            let _operation = slot.lock().await;
            "fresh read"
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), next)
                .await
                .unwrap(),
            Some("fresh read")
        );
        assert_eq!(old_operation.await.unwrap(), None);
    }
}
