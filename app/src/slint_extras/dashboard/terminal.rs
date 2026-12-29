//! Explicit terminal sessions follow the current Dashboard source and visible peer.
mod keys;
mod preferences;
mod theme;
pub(super) use preferences::{Preferences, RemoteLogins};

use std::{
    net::IpAddr,
    num::NonZeroU16,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use polaris_singbox_grpc::{
    daemon::{
        tailscale_ssh_client_message::Message as SendFrame,
        tailscale_ssh_server_message::Message as ReceiveFrame, TailscaleSshInput,
        TailscaleSshResize, TailscaleSshServerMessage, TailscaleSshStart,
    },
    TailscaleSshReader, TailscaleSshWriter,
};
use polaris_slint_desktop_update_window::{
    DashboardTerminalModel, DashboardTerminalPalette, DashboardTerminalPreferencesModel,
    DashboardTerminalSwitcher, SingBoxDashboard, TerminalAction, TerminalMouseAction,
    TerminalMouseEvent, TerminalRow, TerminalRun,
};
use slint::{Color, ComponentHandle, ModelRc, VecModel};
use tokio::sync::mpsc;

use super::{
    endpoints, management, presented, remote, tools, unlocked_stamp, ActivityView,
    ConnectionAuthority, DashboardHost, DashboardSource, Presentation, SERVERS_PAGE,
};
use crate::{
    i18n::{self, Lang},
    runtime::AppRuntime,
    slint_host::{appearance::PLATFORM_MONO_FONT, words, write_clipboard},
};

const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_BANNER_BYTES: usize = 4096;

fn label(lang: Lang, key: &str) -> &'static str {
    words(lang, "dashboardSsh", key)
}

#[derive(Clone)]
struct Target {
    endpoint: String,
    tag: String,
    peer: String,
    address: IpAddr,
    label: String,
    identity: Option<preferences::Identity>,
}

impl Target {
    fn same_peer(&self, other: &Self) -> bool {
        self.endpoint == other.endpoint
            && self.tag == other.tag
            && self.peer == other.peer
            && self.address == other.address
            && self.identity == other.identity
    }
}

#[derive(Clone, Copy)]
enum OpenSession<'a> {
    Peer { id: &'a str, configure: bool },
    Another { active: i32, peer: &'a str },
}

fn target_for_peer(endpoint: &endpoints::Endpoint, id: &str) -> Option<Target> {
    let peer = endpoint
        .peers
        .iter()
        .find(|peer| peer.ssh_id.as_deref() == Some(id))?;
    ssh_target(endpoint, peer)
}

fn ssh_target(endpoint: &endpoints::Endpoint, peer: &endpoints::Peer) -> Option<Target> {
    let id = peer.ssh_id.as_deref()?;
    let address = peer.address?;
    Some(Target {
        endpoint: endpoint.key.clone(),
        tag: endpoint.tag.clone(),
        peer: id.to_owned(),
        address,
        label: peer.label.clone(),
        identity: endpoint
            .ssh_identity
            .as_ref()
            .map(|self_id| preferences::Identity {
                endpoint: endpoint.key.clone(),
                self_id: self_id.clone(),
                peer_id: id.to_owned(),
                address,
            }),
    })
}

#[derive(Default)]
pub(super) struct Sessions {
    entries: Vec<Session>,
    active: usize,
    serial: i32,
}

impl Sessions {
    fn insert(&mut self, mut session: Session) -> Option<i32> {
        self.serial = self.serial.checked_add(1)?;
        session.id = self.serial;
        self.active = self.entries.len();
        self.entries.push(session);
        Some(self.serial)
    }

    fn select(&mut self, id: i32) -> bool {
        let Some(index) = self.entries.iter().position(|session| session.id == id) else {
            return false;
        };
        self.active = index;
        true
    }

    fn close(&mut self) {
        if self.active < self.entries.len() {
            self.entries.remove(self.active);
            self.active = self.active.min(self.entries.len().saturating_sub(1));
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.active = 0;
    }

    fn retain(&mut self, keep: impl FnMut(&mut Session) -> bool) {
        let active = self.as_ref().map(|session| session.id);
        self.entries.retain_mut(keep);
        if !active.is_some_and(|id| self.select(id)) {
            self.active = self.active.min(self.entries.len().saturating_sub(1));
        }
    }

    pub(super) fn suspend(
        &mut self,
        source: Option<&DashboardSource>,
        privacy: crate::logging::ui_lease::LogPrivacyStamp,
        page: i32,
        endpoint: &str,
    ) {
        self.retain(|session| {
            if session.target.endpoint != endpoint
                || !source.is_some_and(|source| session.authority.target_is(source, privacy, page))
            {
                return false;
            }
            let Some(state) = &session.state else {
                return false;
            };
            let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
            // After admission, keep pending output and the final status for restore.
            state.suspended |= matches!(state.phase, Phase::Ready);
            state.suspended
        });
    }

    pub(super) fn resume(&mut self, authority: &ConnectionAuthority, endpoint: &str) {
        self.retain(|session| {
            if session.target.endpoint != endpoint
                || !session.authority.target_is(
                    &authority.source,
                    authority.privacy,
                    authority.page,
                )
            {
                return false;
            }
            let Some(state) = &session.state else {
                return false;
            };
            let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
            if !state.suspended {
                return false;
            }
            state.suspended = false;
            session.authority = authority.clone();
            true
        });
    }

    pub(super) fn as_ref(&self) -> Option<&Session> {
        self.entries.get(self.active)
    }

    fn as_mut(&mut self) -> Option<&mut Session> {
        self.entries.get_mut(self.active)
    }
}

pub(super) struct Session {
    id: i32,
    authority: ConnectionAuthority,
    lifetime: Presentation,
    target: Target,
    state: Option<Arc<Mutex<State>>>,
    input: Option<mpsc::Sender<SendFrame>>,
    failed_setup: bool,
    preset: Option<preferences::Login>,
    preference_error: bool,
    style: preferences::Style,
    last_attempt: Option<(preferences::Login, bool)>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

impl Session {
    fn current(&self, window: &SingBoxDashboard, runtime: &AppRuntime) -> bool {
        window.get_page() == tools::PAGE
            && window.get_tool_type() == 2
            && window.get_tool_endpoint().as_str() == self.target.endpoint
            && presented(window)
            && unlocked_stamp() == Some(self.authority.privacy)
            && self.authority.presentation.is_current()
            && self.authority.source.is_current(runtime.proxy())
    }

    fn render(&self, window: &SingBoxDashboard, lang: Lang) {
        window.set_ssh_terminal(self.model(lang, window.get_dark()));
    }

    fn model(&self, lang: Lang, dark: bool) -> DashboardTerminalModel {
        let paint = self.style.paint(dark);
        let mut model = DashboardTerminalModel {
            session_id: self.id,
            open: true,
            setup: self.state.is_none(),
            title: format!("SSH · {} · {}", self.target.label, self.target.address).into(),
            username: words(lang, "vpnAuth", "username").into(),
            terminal_type: label(lang, "terminalType").into(),
            connect: label(lang, "connect").into(),
            preferences: label(lang, "preferences").into(),
            font_family: if self.style.font.is_empty() {
                PLATFORM_MONO_FONT
            } else {
                self.style.font.as_str()
            }
            .into(),
            font_size: self.style.size.into(),
            key_bar: self.style.key_bar,
            background: rgb_color(paint.background),
            cursor_color: rgb_color(paint.cursor),
            selection_color: Color::from_argb_encoded(0x66000000 | paint.selection),
            login_user: self
                .preset
                .as_ref()
                .map(|login| login.username.as_str())
                .unwrap_or("root")
                .into(),
            login_terminal: self
                .preset
                .as_ref()
                .map(|login| login.terminal.as_str())
                .unwrap_or("xterm-256color")
                .into(),
            can_remember: self.target.identity.is_some(),
            remember: label(lang, "remember").into(),
            remember_login: self.preset.is_some(),
            close: words(lang, "common", "close").into(),
            retry: label(lang, "retry").into(),
            paste: label(lang, "paste").into(),
            copy: label(lang, "copy").into(),
            macos: cfg!(target_os = "macos"),
            copy_selection: label(lang, "copySelection").into(),
            scroll_up: label(lang, "scrollUp").into(),
            scroll_down: label(lang, "scrollDown").into(),
            cursor_row: -1,
            ..DashboardTerminalModel::default()
        };
        if let super::DashboardSource::Remote(server) = &self.authority.source {
            model.title = format!("{} · {}", model.title, server.label()).into();
        }
        if self.failed_setup {
            model.failed = true;
            model.status = label(lang, "invalid").into();
        }
        if let Some(state) = &self.state {
            state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .project(&mut model, lang, &paint);
        }
        if self.preference_error {
            model.failed = true;
            model.status =
                add_detail(model.status.as_str(), label(lang, "preferencesFailed")).into();
        }
        model
    }
}

pub(super) fn update_appearance(
    window: &SingBoxDashboard,
    session: Option<&Session>,
    lang: Lang,
    dark: bool,
) {
    if window.get_dark() != dark {
        if let Some(session) = session {
            window.set_ssh_terminal(session.model(lang, dark));
        }
    }
}

pub(super) fn clear(window: &SingBoxDashboard) {
    window.set_ssh_terminal(DashboardTerminalModel::default());
    window.set_ssh_switcher(DashboardTerminalSwitcher::default());
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    columns: NonZeroU16,
    rows: NonZeroU16,
    width_pixels: i32,
    height_pixels: i32,
}

impl Size {
    fn new(columns: i32, rows: i32, width_pixels: i32, height_pixels: i32) -> Self {
        Self {
            columns: NonZeroU16::new(columns.clamp(20, 160) as u16)
                .expect("terminal columns are clamped above zero"),
            rows: NonZeroU16::new(rows.clamp(6, 64) as u16)
                .expect("terminal rows are clamped above zero"),
            width_pixels: width_pixels.clamp(0, 16384),
            height_pixels: height_pixels.clamp(0, 16384),
        }
    }

    fn resize(self) -> SendFrame {
        SendFrame::Resize(TailscaleSshResize {
            columns: self.columns.get().into(),
            rows: self.rows.get().into(),
            width_pixels: self.width_pixels,
            height_pixels: self.height_pixels,
        })
    }
}

enum Phase {
    Connecting,
    Ready,
    Finished(i32, String),
    Failed(String),
}

struct State {
    screen: vt100::Parser,
    size: Size,
    phase: Phase,
    suspended: bool,
    banner: String,
    notice: Option<&'static str>,
    last_mouse_motion: Option<TerminalMouseEvent>,
    key_bar: keys::KeyBar,
}

impl State {
    fn new(size: Size) -> Self {
        Self {
            screen: vt100::Parser::new(size.rows, size.columns, 1200),
            size,
            phase: Phase::Connecting,
            suspended: false,
            banner: String::new(),
            notice: None,
            last_mouse_motion: None,
            key_bar: keys::KeyBar::default(),
        }
    }

    fn event(&mut self, frame: TailscaleSshServerMessage) -> bool {
        match frame.message {
            Some(ReceiveFrame::AuthBanner(event)) => {
                let message = bounded(&event.message);
                if !message.is_empty() && !self.banner.contains(&message) {
                    self.banner = bounded([self.banner.as_str(), &message].join("\n").trim());
                }
            }
            Some(ReceiveFrame::Ready(_)) => {
                self.phase = Phase::Ready;
                self.banner.clear();
            }
            Some(ReceiveFrame::Output(event)) => {
                let previous = sgr_mouse_mode(self.screen.screen());
                self.screen.process(&event.data);
                if sgr_mouse_mode(self.screen.screen()) != previous {
                    self.last_mouse_motion = None;
                }
            }
            Some(ReceiveFrame::Exit(event)) => {
                let detail = [event.signal, event.error_message]
                    .into_iter()
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                self.phase = Phase::Finished(event.exit_code, bounded(&detail));
                return true;
            }
            Some(ReceiveFrame::Error(event)) => {
                self.phase = Phase::Failed(bounded(&event.message));
                return true;
            }
            None => {}
        }
        false
    }

    fn can_retry(&self) -> bool {
        matches!(self.phase, Phase::Finished(..) | Phase::Failed(_))
    }

    fn project(&self, model: &mut DashboardTerminalModel, lang: Lang, paint: &theme::Paint) {
        let (failed, status) = match &self.phase {
            Phase::Connecting => (false, label(lang, "connecting").to_owned()),
            Phase::Ready => (false, String::new()),
            Phase::Finished(code, error) => (
                *code != 0 || !error.is_empty(),
                add_detail(
                    &label(lang, "exited").replace("{{code}}", &code.to_string()),
                    error,
                ),
            ),
            Phase::Failed(error) => (true, add_detail(label(lang, "failed"), error)),
        };
        model.ready = matches!(self.phase, Phase::Ready);
        model.mouse_reporting = model.ready && sgr_mouse_mode(self.screen.screen()).is_some();
        (model.control_state, model.alt_state) = self.key_bar.states();
        model.can_retry = self.can_retry();
        model.authorization_links = ModelRc::new(VecModel::from(
            authorization_links(&self.banner)
                .iter()
                .map(|url| {
                    format!(
                        "{} · {}",
                        words(lang, "vpnAuth", "openBrowser"),
                        url.host_str().unwrap_or_default()
                    )
                    .into()
                })
                .collect::<Vec<slint::SharedString>>(),
        ));
        model.status = add_detail(
            &status,
            self.notice.map(|key| label(lang, key)).unwrap_or_default(),
        )
        .into();
        model.failed = failed;
        model.banner = self.banner.as_str().into();
        let screen = self.screen.screen();
        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (row, column) = screen.cursor_position();
            model.cursor_row = row.into();
            model.cursor_column = column.into();
        }
        model.rows = ModelRc::new(VecModel::from(
            (0..self.size.rows.get())
                .map(|row| TerminalRow {
                    runs: ModelRc::new(VecModel::from(
                        (0..self.size.columns.get())
                            .filter_map(|column| {
                                let cell = screen.cell(row, column)?;
                                if cell.is_wide_continuation() {
                                    return None;
                                }
                                let fg = terminal_color(cell.fgcolor(), paint.foreground, paint);
                                let bg = terminal_color(cell.bgcolor(), paint.background, paint);
                                let (foreground, background) =
                                    if cell.inverse() { (bg, fg) } else { (fg, bg) };
                                if !cell.has_contents()
                                    && cell.bgcolor() == vt100::Color::Default
                                    && !cell.inverse()
                                {
                                    return None;
                                }
                                Some(TerminalRun {
                                    column: column.into(),
                                    span: if cell.is_wide() { 2 } else { 1 },
                                    text: cell.contents().into(),
                                    foreground,
                                    background,
                                    bold: cell.bold(),
                                    italic: cell.italic(),
                                    underline: cell.underline(),
                                })
                            })
                            .collect::<Vec<_>>(),
                    )),
                })
                .collect::<Vec<_>>(),
        ));
    }

    fn send(&mut self, sender: &mpsc::Sender<SendFrame>, data: Vec<u8>) -> bool {
        if data.is_empty() || !matches!(self.phase, Phase::Ready) {
            return false;
        }
        let previous = self.notice;
        let scrolled = self.screen.screen().scrollback() != 0;
        self.notice = if data.len() > MAX_INPUT_BYTES {
            Some("pasteTooLarge")
        } else if sender
            .try_send(SendFrame::Input(TailscaleSshInput { data }))
            .is_err()
        {
            Some("inputBusy")
        } else {
            self.screen.screen_mut().set_scrollback(0);
            None
        };
        self.notice != previous || scrolled
    }
}

fn sgr_mouse_mode(screen: &vt100::Screen) -> Option<vt100::MouseProtocolMode> {
    let mode = screen.mouse_protocol_mode();
    (screen.mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr
        && mode != vt100::MouseProtocolMode::None)
        .then_some(mode)
}

fn sgr_mouse_bytes(screen: &vt100::Screen, event: &TerminalMouseEvent) -> Option<Vec<u8>> {
    use vt100::MouseProtocolMode::{AnyMotion, ButtonMotion, Press as PressOnly};
    use TerminalMouseAction::*;

    let mode = sgr_mouse_mode(screen)?;
    let button = event.button;
    let (code, suffix) = match event.action {
        Press if (0..=2).contains(&button) => (button, 'M'),
        Release if mode != PressOnly && (0..=2).contains(&button) => (button, 'm'),
        Motion
            if mode == AnyMotion && (0..=3).contains(&button)
                || mode == ButtonMotion && (0..=2).contains(&button) =>
        {
            (32 + button, 'M')
        }
        WheelUp if mode != PressOnly => (64, 'M'),
        WheelDown if mode != PressOnly => (65, 'M'),
        _ => return None,
    };
    // Press-only tracking ignores modifiers, like the xterm X10 mode.
    let modifiers = if mode == PressOnly {
        0
    } else {
        8 * i32::from(event.alt) + 16 * i32::from(event.control)
    };
    let (rows, columns) = screen.size();
    let column = event.column.clamp(1, i32::from(columns.get()));
    let row = event.row.clamp(1, i32::from(rows.get()));
    Some(format!("\u{1b}[<{};{column};{row}{suffix}", code + modifiers).into_bytes())
}

fn authorization_links(banner: &str) -> Vec<reqwest::Url> {
    let mut links = Vec::new();
    for part in banner.split_whitespace() {
        if !part.starts_with("https://") && !part.starts_with("http://") {
            continue;
        }
        let Ok(address) = reqwest::Url::parse(part) else {
            continue;
        };
        if address.host_str().is_some()
            && address.username().is_empty()
            && address.password().is_none()
            && !links.contains(&address)
        {
            links.push(address);
            if links.len() >= 6 {
                break;
            }
        }
    }
    links
}

fn bounded(text: &str) -> String {
    text.char_indices()
        .find(|(index, _)| *index >= MAX_BANNER_BYTES - 3)
        .map_or(text, |(index, _)| &text[..index])
        .to_owned()
}

fn add_detail(title: &str, detail: &str) -> String {
    if title.is_empty() {
        detail.to_owned()
    } else if detail.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {detail}")
    }
}

fn rgb_color(rgb: u32) -> Color {
    Color::from_argb_encoded(0xff000000 | rgb)
}

fn theme_results(dark: bool, query: slint::SharedString) -> ModelRc<DashboardTerminalPalette> {
    ModelRc::new(VecModel::from(
        theme::search(dark, &query)
            .map(|(index, preset)| {
                let paint = preset.paint();
                DashboardTerminalPalette {
                    index,
                    name: preset.name().into(),
                    background: rgb_color(paint.background),
                    foreground: rgb_color(paint.foreground),
                    red: rgb_color(paint.ansi[1]),
                    green: rgb_color(paint.ansi[2]),
                    yellow: rgb_color(paint.ansi[3]),
                    blue: rgb_color(paint.ansi[4]),
                    magenta: rgb_color(paint.ansi[5]),
                    cyan: rgb_color(paint.ansi[6]),
                }
            })
            .collect::<Vec<_>>(),
    ))
}

fn terminal_color(color: vt100::Color, default: u32, paint: &theme::Paint) -> Color {
    let (r, g, b) = match color {
        vt100::Color::Default => return rgb_color(default),
        vt100::Color::Rgb(r, g, b) => (r, g, b),
        vt100::Color::Idx(index @ 0..=15) => return rgb_color(paint.ansi[index as usize]),
        vt100::Color::Idx(index @ 16..=231) => {
            let index = index - 16;
            let part = |value| if value == 0 { 0 } else { 55 + value * 40 };
            (part(index / 36), part(index / 6 % 6), part(index % 6))
        }
        vt100::Color::Idx(index) => {
            let gray = 8 + (index - 232) * 10;
            (gray, gray, gray)
        }
    };
    Color::from_rgb_u8(r, g, b)
}

fn paste(text: &str, screen: &vt100::Screen) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if screen.bracketed_paste() {
        [b"\x1b[200~".as_slice(), text.as_bytes(), b"\x1b[201~"].concat()
    } else {
        text.into_bytes()
    }
}

enum Writer {
    Local(TailscaleSshWriter),
    Remote(remote::SshWriter),
}

enum Reader {
    Local(TailscaleSshReader),
    Remote(remote::SshReader),
}

impl Writer {
    async fn send(&mut self, frame: SendFrame) -> Result<(), ()> {
        match self {
            Self::Local(local) => local.send(frame).await.map_err(|_| ()),
            Self::Remote(remote) => remote.send(frame).await.map_err(|_| ()),
        }
    }
}

impl Reader {
    async fn next(&mut self) -> Result<Option<TailscaleSshServerMessage>, ()> {
        match self {
            Self::Local(local) => local.next().await.map_err(|_| ()),
            Self::Remote(remote) => remote.next().await.map_err(|_| ()),
        }
    }
}

fn valid_option(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .chars()
            .all(|character| !character.is_whitespace() && !character.is_control())
}

fn terminal_preferences_available(window: &SingBoxDashboard) -> bool {
    let page = window.get_page();
    (page == tools::PAGE
        || (page == SERVERS_PAGE && window.get_server_editor_id() == remote::CLOSED_EDITOR))
        && presented(window)
        && unlocked_stamp().is_some()
}

impl DashboardHost {
    fn open_terminal(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        request: OpenSession<'_>,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if !presented(window)
            || window.get_ssh_preferences_open()
            || window.get_page() != tools::PAGE
            || window.get_tool_type() != 2
        {
            return;
        }
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        let Some(authority) = view.authority.clone() else {
            return;
        };
        if view.endpoint_auth.is_some()
            || !authority.presentation.is_current()
            || !authority.source.is_current(runtime.proxy())
            || unlocked_stamp() != Some(authority.privacy)
        {
            return;
        }
        let Some(endpoint) = Self::terminal_endpoint(window, &view) else {
            return;
        };
        let (peer, configure, duplicate) =
            match request {
                OpenSession::Peer { id, configure } if view.ssh.as_ref().is_none() => {
                    (id, configure, None)
                }
                OpenSession::Peer { .. } => return,
                OpenSession::Another { active, peer } => {
                    let Some(current) = view.ssh.as_ref().filter(|session| {
                        session.id == active && session.current(window, &runtime)
                    }) else {
                        return;
                    };
                    if peer.is_empty() {
                        (current.target.peer.as_str(), false, Some(current))
                    } else {
                        (peer, false, None)
                    }
                }
            };
        let Some(target) = target_for_peer(endpoint, peer) else {
            return;
        };
        let preset = self.terminal_login(&view, &authority, &target);
        let automatic = if let Some(current) = duplicate {
            if !current.target.same_peer(&target) {
                return;
            }
            let Some(attempt) = current.last_attempt.clone() else {
                return;
            };
            Some(attempt)
        } else if configure {
            None
        } else {
            preset.clone().map(|login| (login, true))
        };
        if matches!(request, OpenSession::Another { .. }) && automatic.is_none() {
            return;
        }

        let Some(id) = view.ssh.insert(Session {
            id: 0,
            authority,
            lifetime: Presentation::new(),
            target,
            state: None,
            input: None,
            failed_setup: false,
            preset,
            preference_error: false,
            style: self.terminal_preferences.style(),
            last_attempt: None,
        }) else {
            return;
        };
        self.render_sessions(window, &view);
        drop(view);
        if let Some((login, remember)) = automatic {
            self.start_terminal(
                window,
                activity,
                id,
                (&login.username, &login.terminal),
                remember,
                Size::new(80, 24, 640, 408),
            );
        }
    }

    fn terminal_endpoint<'a>(
        window: &SingBoxDashboard,
        view: &'a ActivityView,
    ) -> Option<&'a endpoints::Endpoint> {
        let selected = window.get_tool_endpoint();
        view.rendered
            .as_ref()?
            .2
            .endpoints
            .iter()
            .find(|endpoint| endpoint.key == selected.as_str())
    }

    fn terminal_login(
        &self,
        view: &ActivityView,
        authority: &ConnectionAuthority,
        target: &Target,
    ) -> Option<preferences::Login> {
        let identity = target.identity.as_ref()?;
        match &authority.source {
            super::DashboardSource::Local { .. } => self.terminal_preferences.login(identity),
            super::DashboardSource::Remote(server) => view.ssh_logins.login(server, identity),
        }
    }

    pub(super) fn render_sessions(&self, window: &SingBoxDashboard, view: &ActivityView) {
        let Some(session) = view.ssh.as_ref() else {
            clear(window);
            return;
        };
        let lang = self.panel_language();
        session.render(window, lang);
        self.render_ssh_switcher(window, view, lang);
    }

    pub(super) fn render_ssh_switcher(
        &self,
        window: &SingBoxDashboard,
        view: &ActivityView,
        lang: Lang,
    ) {
        let Some(active) = view.ssh.as_ref() else {
            return;
        };
        let endpoint = Self::terminal_endpoint(window, view);
        let candidates = endpoint.into_iter().flat_map(|endpoint| {
            endpoint
                .peers
                .iter()
                .filter_map(|peer| ssh_target(endpoint, peer))
        });
        let mut peer_labels = vec![label(lang, "savedPeer").into()];
        let mut peer_ids = vec![slint::SharedString::default()];
        for peer in candidates {
            if peer.peer != active.target.peer
                && self
                    .terminal_login(view, &active.authority, &peer)
                    .is_some()
            {
                peer_labels.push(format!("{} · {}", peer.label, peer.address).into());
                peer_ids.push(peer.peer.into());
            }
        }
        window.set_ssh_switcher(DashboardTerminalSwitcher {
            session_ids: ModelRc::new(VecModel::from(
                view.ssh
                    .entries
                    .iter()
                    .map(|session| session.id)
                    .collect::<Vec<_>>(),
            )),
            session_labels: ModelRc::new(VecModel::from(
                view.ssh
                    .entries
                    .iter()
                    .map(|session| format!("{} · #{}", session.target.label, session.id).into())
                    .collect::<Vec<_>>(),
            )),
            active: view.ssh.active as i32,
            can_duplicate: active.last_attempt.is_some()
                && endpoint
                    .and_then(|endpoint| target_for_peer(endpoint, &active.target.peer))
                    .is_some_and(|target| active.target.same_peer(&target)),
            new_session: label(lang, "newSession").into(),
            sessions: label(lang, "sessions").into(),
            peer_labels: ModelRc::new(VecModel::from(peer_labels)),
            peer_ids: ModelRc::new(VecModel::from(peer_ids)),
        });
    }

    pub(super) fn bind_terminal(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        self.bind_terminal_preferences(window, activity);
        let (weak, activity_open, host) =
            (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_open(move |peer, configure| {
            if let Some(window) = weak.upgrade() {
                host.open_terminal(
                    &window,
                    &activity_open,
                    OpenSession::Peer {
                        id: peer.as_str(),
                        configure,
                    },
                );
            }
        });

        let (weak, activity_new, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_new_session(move |active, peer| {
            if let Some(window) = weak.upgrade() {
                host.open_terminal(
                    &window,
                    &activity_new,
                    OpenSession::Another {
                        active,
                        peer: peer.as_str(),
                    },
                );
            }
        });

        let (weak, activity_select, host) =
            (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_select_session(move |active, selected| {
            let (Some(window), Some(runtime)) = (weak.upgrade(), host.runtime.upgrade()) else {
                return;
            };
            if window.get_ssh_preferences_open() {
                return;
            }
            let mut view = activity_select
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if view
                .ssh
                .as_ref()
                .is_some_and(|session| session.id == active && session.current(&window, &runtime))
                && view.ssh.select(selected)
            {
                host.render_sessions(&window, &view);
            }
        });

        let weak = window.as_weak();
        let view = Arc::clone(activity);
        let host = Arc::clone(self);
        window.on_ssh_start(
            move |id, user, term, remember, columns, rows, width, height| {
                if let Some(window) = weak.upgrade() {
                    host.start_terminal(
                        &window,
                        &view,
                        id,
                        (user.trim(), term.trim()),
                        remember,
                        Size::new(columns, rows, width, height),
                    );
                }
            },
        );

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_input(move |id, kind, text, shift, alt, control| {
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let (Some(state), Some(sender)) = (&session.state, &session.input) else {
                    return;
                };
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                if !matches!(state.phase, Phase::Ready) {
                    return;
                }
                let kind = kind.as_str();
                let text = text.as_str();
                let redraw = if session.style.key_bar
                    && state.key_bar.toggle(kind, std::time::Instant::now())
                {
                    true
                } else {
                    let data = state.key_bar.encode(
                        kind,
                        text,
                        (shift, alt, control),
                        state.screen.screen().application_cursor(),
                    );
                    let consumed = !data.is_empty() && state.key_bar.consume();
                    state.send(sender, data) || consumed
                };
                drop(state);
                if redraw {
                    session.render(window, lang);
                }
            });
        });

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_mouse(move |id, event| {
            let mut handled = false;
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let (Some(state), Some(sender)) = (&session.state, &session.input) else {
                    return;
                };
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                if !matches!(state.phase, Phase::Ready) {
                    return;
                }
                let Some(data) = sgr_mouse_bytes(state.screen.screen(), &event) else {
                    return;
                };
                handled = true;
                if state.last_mouse_motion.as_ref() == Some(&event) {
                    return;
                }
                state.last_mouse_motion =
                    (event.action == TerminalMouseAction::Motion).then_some(event);
                let redraw = state.send(sender, data);
                drop(state);
                if redraw {
                    session.render(window, lang);
                }
            });
            handled
        });

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_copy_selection(move |id, start_row, start_column, end_row, end_column| {
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let Some(state) = &session.state else { return };
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                let rows = i32::from(state.size.rows.get()) - 1;
                let cols = i32::from(state.size.columns.get());
                let first = (
                    start_row.clamp(0, rows) as u16,
                    start_column.clamp(0, cols) as u16,
                );
                let last = (
                    end_row.clamp(0, rows) as u16,
                    end_column.clamp(0, cols) as u16,
                );
                let (first, last) = (first.min(last), first.max(last));
                let text = state
                    .screen
                    .screen()
                    .contents_between(first.0, first.1, last.0, last.1);
                state.notice = Some(if write_clipboard(&text).is_ok() {
                    "copied"
                } else {
                    "clipboardFailed"
                });
                drop(state);
                session.render(window, lang);
            });
        });

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_open_authorization(move |id, index| {
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let Some(state) = &session.state else { return };
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                let links = authorization_links(&state.banner);
                let Some(address) = usize::try_from(index)
                    .ok()
                    .and_then(|index| links.get(index))
                else {
                    return;
                };
                if open::that_detached(address.as_str()).is_err() {
                    state.notice = Some("openAuthorizationFailed");
                }
                drop(state);
                session.render(window, lang);
            });
        });

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_resize(move |id, columns, rows, width, height| {
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let (Some(state), Some(sender)) = (&session.state, &session.input) else {
                    return;
                };
                let size = Size::new(columns, rows, width, height);
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                if !matches!(state.phase, Phase::Finished(..) | Phase::Failed(_))
                    && size != state.size
                    && sender.try_send(size.resize()).is_ok()
                {
                    state.size = size;
                    state.screen.screen_mut().set_size(size.rows, size.columns);
                    drop(state);
                    session.render(window, lang);
                }
            });
        });

        let (weak, view, host) = (window.as_weak(), Arc::clone(activity), Arc::clone(self));
        window.on_ssh_action(move |id, action| {
            if action == TerminalAction::Retry {
                if let Some(window) = weak.upgrade() {
                    host.retry_terminal(&window, &view, id);
                }
                return;
            }
            if action == TerminalAction::Preferences {
                host.terminal_session(&weak, &view, id, |_, window, _| {
                    host.open_terminal_preferences(window)
                });
                return;
            }
            if action == TerminalAction::Close {
                let (Some(window), Some(runtime)) = (weak.upgrade(), host.runtime.upgrade()) else {
                    return;
                };
                let mut view = view.lock().unwrap_or_else(|error| error.into_inner());
                if view
                    .ssh
                    .as_ref()
                    .is_some_and(|session| session.id == id && session.current(&window, &runtime))
                {
                    view.ssh.close();
                    host.render_sessions(&window, &view);
                }
                return;
            }
            host.terminal_session(&weak, &view, id, |session, window, lang| {
                let Some(state) = &session.state else { return };
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                match action {
                    TerminalAction::Close | TerminalAction::Preferences | TerminalAction::Retry => {
                    }
                    TerminalAction::Copy => {
                        state.notice = Some(
                            if write_clipboard(&state.screen.screen().contents()).is_ok() {
                                "copied"
                            } else {
                                "clipboardFailed"
                            },
                        );
                    }
                    TerminalAction::Paste => {
                        state.key_bar.consume();
                        if let Some(sender) = &session.input {
                            use slint::platform::Clipboard::DefaultClipboard;
                            use slint::private_unstable_api::re_exports::SlintContext;
                            if let Some(text) = SlintContext::current().and_then(|context| {
                                context.platform().clipboard_text(DefaultClipboard)
                            }) {
                                let data = paste(&text, state.screen.screen());
                                state.send(sender, data);
                            } else {
                                state.notice = Some("clipboardFailed");
                            }
                        }
                    }
                    TerminalAction::ScrollUp | TerminalAction::ScrollDown => {
                        let screen = state.screen.screen_mut();
                        let previous = screen.scrollback();
                        let next = if action == TerminalAction::ScrollUp {
                            previous + 12
                        } else {
                            previous.saturating_sub(12)
                        };
                        screen.set_scrollback(next);
                    }
                }
                drop(state);
                session.render(window, lang);
            });
        });
    }

    fn theme_picker(
        lang: Lang,
        style: &preferences::Style,
        dark: bool,
    ) -> (ModelRc<slint::SharedString>, i32) {
        let mut names = vec![label(lang, "customTheme").into()];
        let mut selected = 0;
        let current = style.theme_name(dark);
        for preset in theme::presets(dark) {
            if preset.name() == current {
                selected = names.len() as i32;
            }
            names.push(preset.name().into());
        }
        (ModelRc::new(VecModel::from(names)), selected)
    }

    fn terminal_preferences_model(
        &self,
        feedback: &'static str,
    ) -> DashboardTerminalPreferencesModel {
        let style = self.terminal_preferences.style();
        let lang = self.panel_language();
        let (light_presets, light_index) = Self::theme_picker(lang, &style, false);
        let (dark_presets, dark_index) = Self::theme_picker(lang, &style, true);
        DashboardTerminalPreferencesModel {
            title: label(lang, "preferences").into(),
            font_label: label(lang, "fontFamily").into(),
            size_label: label(lang, "fontSize").into(),
            key_bar_label: label(lang, "keyBar").into(),
            light_label: label(lang, "lightTheme").into(),
            dark_label: label(lang, "darkTheme").into(),
            custom_theme: label(lang, "customTheme").into(),
            search_themes: label(lang, "searchThemes").into(),
            browse_themes: label(lang, "browseThemes").into(),
            no_themes: label(lang, "noThemes").into(),
            back: label(lang, "back").into(),
            theme_help: label(lang, "themeHelp").into(),
            save: words(lang, "common", "save").into(),
            close: words(lang, "common", "close").into(),
            reset: label(lang, "reset").into(),
            reset_confirm: label(lang, "resetConfirm").into(),
            feedback: if feedback.is_empty() {
                ""
            } else {
                label(lang, feedback)
            }
            .into(),
            font: style.font.into(),
            preview_font_family: PLATFORM_MONO_FONT.into(),
            size: style.size.into(),
            key_bar: style.key_bar,
            light_presets,
            light_index,
            dark_presets,
            dark_index,
            light: style.light.editor().into(),
            dark: style.dark.editor().into(),
        }
    }

    fn open_terminal_preferences(&self, window: &SingBoxDashboard) {
        if terminal_preferences_available(window) {
            window.set_ssh_preferences(self.terminal_preferences_model(""));
            window.set_ssh_preferences_open(true);
        }
    }

    fn bind_terminal_preferences(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        window.on_ssh_theme_search(theme_results);
        let (weak, host) = (window.as_weak(), self.clone());
        window.on_ssh_preferences_opened(move || {
            if let Some(window) = weak.upgrade() {
                host.open_terminal_preferences(&window);
            }
        });
        let weak = window.as_weak();
        window.on_ssh_preferences_closed(move || {
            if let Some(window) = weak.upgrade() {
                window.set_ssh_preferences_open(false);
            }
        });

        let (weak, host, activity) = (window.as_weak(), self.clone(), Arc::clone(activity));
        window.on_ssh_preferences_saved({
            let (weak, host, activity) = (weak.clone(), host.clone(), Arc::clone(&activity));
            move |font, size, key_bar, light, dark, light_index, dark_index| {
                let Some(window) = weak.upgrade() else { return };
                if !terminal_preferences_available(&window) || !window.get_ssh_preferences_open() {
                    return;
                }
                let Some(mut style) = preferences::Style::validated(
                    font.as_str(),
                    size,
                    key_bar,
                    light.as_str(),
                    dark.as_str(),
                ) else {
                    window.set_ssh_preferences(host.terminal_preferences_model("invalidStyle"));
                    return;
                };
                if style.set_theme_indices(light_index, dark_index).is_none() {
                    window.set_ssh_preferences(host.terminal_preferences_model("invalidStyle"));
                    return;
                }
                if host.terminal_preferences.set_style(style) {
                    host.apply_terminal_preferences(&window, &activity, false);
                } else {
                    window
                        .set_ssh_preferences(host.terminal_preferences_model("preferencesFailed"));
                }
            }
        });
        window.on_ssh_preferences_reset(move || {
            let Some(window) = weak.upgrade() else { return };
            if !terminal_preferences_available(&window) || !window.get_ssh_preferences_open() {
                return;
            }
            if host.terminal_preferences.reset() {
                host.apply_terminal_preferences(&window, &activity, true);
            } else {
                window.set_ssh_preferences(host.terminal_preferences_model("preferencesFailed"));
            }
        });
    }

    fn apply_terminal_preferences(
        &self,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        reset: bool,
    ) {
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        if reset {
            view.ssh_logins = RemoteLogins::default();
        }
        let style = self.terminal_preferences.style();
        for session in &mut view.ssh.entries {
            if reset {
                session.preset = None;
                if let Some((_, remember)) = &mut session.last_attempt {
                    *remember = false;
                }
            }
            session.style = style.clone();
            if !session.style.key_bar {
                if let Some(state) = &session.state {
                    state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .key_bar = keys::KeyBar::default();
                }
            }
        }
        window.set_ssh_preferences_open(false);
        self.render_sessions(window, &view);
    }

    fn terminal_session(
        &self,
        weak: &slint::Weak<SingBoxDashboard>,
        view: &Arc<Mutex<ActivityView>>,
        id: i32,
        action: impl FnOnce(&mut Session, &SingBoxDashboard, Lang),
    ) {
        let (Some(window), Some(runtime)) = (weak.upgrade(), self.runtime.upgrade()) else {
            return;
        };
        if window.get_ssh_preferences_open() {
            return;
        }
        let mut view = view.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(session) = view
            .ssh
            .as_mut()
            .filter(|session| session.id == id && session.current(&window, &runtime))
        {
            action(session, &window, self.panel_language());
        }
    }

    fn retry_terminal(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        id: i32,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if window.get_ssh_preferences_open() {
            return;
        }
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        let Some(session) = view
            .ssh
            .as_mut()
            .filter(|session| session.id == id && session.current(window, &runtime))
        else {
            return;
        };
        let (Some((login, remember)), Some(state)) = (&session.last_attempt, &session.state) else {
            return;
        };
        let state = state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.can_retry() {
            return;
        }
        let (size, login, remember) = (state.size, login.clone(), *remember);
        drop(state);
        session.lifetime.revoke();
        session.lifetime = Presentation::new();
        session.state = None;
        session.input = None;
        drop(view);
        self.start_terminal(
            window,
            activity,
            id,
            (&login.username, &login.terminal),
            remember,
            size,
        );
    }

    fn start_terminal(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        id: i32,
        (username, terminal): (&str, &str),
        remember: bool,
        size: Size,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        let ActivityView {
            ssh, ssh_logins, ..
        } = &mut *view;
        let Some(session) = ssh.as_mut().filter(|session| {
            session.id == id && session.state.is_none() && session.current(window, &runtime)
        }) else {
            return;
        };
        let terminal = if terminal.is_empty() {
            "xterm-256color"
        } else {
            terminal
        };
        if !valid_option(username, 128) || !valid_option(terminal, 64) {
            session.failed_setup = true;
            session.render(window, self.panel_language());
            return;
        }

        let login = preferences::Login {
            username: username.to_owned(),
            terminal: terminal.to_owned(),
        };
        session.last_attempt = Some((login.clone(), remember));
        if let Some(identity) = &session.target.identity {
            let value = remember.then(|| login.clone());
            match &session.authority.source {
                super::DashboardSource::Local { .. } => {
                    session.preference_error = !self.terminal_preferences.remember(identity, value);
                }
                super::DashboardSource::Remote(server) => {
                    ssh_logins.remember(server, identity, value)
                }
            }
        }
        let mut start = TailscaleSshStart {
            endpoint_tag: session.target.tag.clone(),
            peer_address: session.target.address.to_string(),
            username: login.username,
            terminal_type: login.terminal,
            columns: size.columns.get().into(),
            rows: size.rows.get().into(),
            width_pixels: size.width_pixels,
            height_pixels: size.height_pixels,
            host_keys: Vec::new(),
            forward_agent: false,
        };
        let (sender, mut input) = mpsc::channel(32);
        let state = Arc::new(Mutex::new(State::new(size)));
        session.input = Some(sender);
        session.state = Some(Arc::clone(&state));
        session.render(window, self.panel_language());

        let authority = session.authority.clone();
        let lifetime = session.lifetime.clone();
        let target = session.target.clone();
        let ticks = Arc::new(AtomicBool::new(false));
        let weak = window.as_weak();
        let activity = Arc::downgrade(activity);
        let host = Arc::clone(self);
        self.render_ssh_switcher(window, &view, self.panel_language());
        drop(view);
        drop(self.executor.spawn(async move {
            let notify = || {
                if ticks.swap(true, Ordering::AcqRel) {
                    return;
                }
                let (ticks, activity, runtime, host, lifetime) = (
                    Arc::clone(&ticks),
                    activity.clone(),
                    Arc::clone(&runtime),
                    Arc::clone(&host),
                    lifetime.clone(),
                );
                let _ = weak.upgrade_in_event_loop(move |window| {
                    ticks.store(false, Ordering::Release);
                    let Some(activity) = activity.upgrade() else {
                        return;
                    };
                    let view = activity.lock().unwrap_or_else(|error| error.into_inner());
                    if let Some(session) = view.ssh.as_ref().filter(|session| {
                        session.lifetime.same_as(&lifetime) && session.current(&window, &runtime)
                    }) {
                        session.render(&window, host.panel_language());
                    }
                });
            };

            let run = async {
                let client = authority
                    .presentation
                    .while_current(async {
                        let _group = host.io.lock().await;
                        let Some(client) = authority.source.client(&runtime) else {
                            return Err(());
                        };
                        start.host_keys = endpoints::ssh_host_keys(
                            &authority,
                            &runtime,
                            &client,
                            &target.tag,
                            &target.peer,
                            target.address,
                            target
                                .identity
                                .as_ref()
                                .map(|identity| identity.self_id.as_str()),
                        )
                        .await
                        .ok_or(())?;
                        if !authority.source.is_current(runtime.proxy())
                            || unlocked_stamp() != Some(authority.privacy)
                        {
                            return Err(());
                        }
                        Ok(client)
                    })
                    .await
                    .ok_or(())??;
                let (mut writer, mut reader) = match client {
                    management::Client::Local(client) => {
                        let (writer, reader) = client
                            .start_tailscale_ssh(start, i18n::runtime_lang(Some(&runtime)).code())
                            .await
                            .map_err(|_| ())?
                            .into_parts();
                        (Writer::Local(writer), Reader::Local(reader))
                    }
                    management::Client::Remote(client) => {
                        let (writer, reader) = client
                            .server
                            .target
                            .ssh(client.language, start)
                            .await
                            .map_err(|_| ())?;
                        (Writer::Remote(writer), Reader::Remote(reader))
                    }
                };

                let forward = async {
                    while let Some(frame) = input.recv().await {
                        writer.send(frame).await?;
                    }
                    Ok(())
                };
                let receive = async {
                    while let Some(frame) = reader.next().await? {
                        let (terminal, suspended) = {
                            let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                            (state.event(frame), state.suspended)
                        };
                        if !suspended {
                            notify();
                        }
                        if terminal {
                            return Ok(());
                        }
                    }
                    Err(())
                };
                tokio::select! { result = forward => result, result = receive => result }
            };
            // Once open, the transport belongs to the session. Hiding the page
            // retires its view but keeps the already admitted session alive.
            if let Some(Err(())) = lifetime.while_current(run).await {
                let suspended = {
                    let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                    state.phase = Phase::Failed(String::new());
                    state.suspended
                };
                if !suspended {
                    notify();
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_mouse_reports_only_negotiated_sgr_and_the_requested_tracking() {
        use TerminalMouseAction::*;

        let mut parser = vt100::Parser::default();
        let event = |action, button| TerminalMouseEvent {
            action,
            button,
            column: 15,
            row: 7,
            alt: true,
            control: true,
        };
        let report = |parser: &vt100::Parser, action, button| {
            sgr_mouse_bytes(parser.screen(), &event(action, button))
        };
        parser.process(b"\x1b[?1000h");
        assert_eq!(report(&parser, Press, 0), None);
        parser.process(b"\x1b[?1006h");
        assert_eq!(
            report(&parser, Press, 0).as_deref(),
            Some(&b"\x1b[<24;15;7M"[..])
        );
        assert_eq!(
            report(&parser, Release, 2).as_deref(),
            Some(&b"\x1b[<26;15;7m"[..])
        );
        assert_eq!(
            report(&parser, WheelDown, 3).as_deref(),
            Some(&b"\x1b[<89;15;7M"[..])
        );
        assert_eq!(report(&parser, Motion, 0), None);

        parser.process(b"\x1b[?1002h");
        assert_eq!(
            report(&parser, Motion, 1).as_deref(),
            Some(&b"\x1b[<57;15;7M"[..])
        );
        assert_eq!(report(&parser, Motion, 3), None);
        parser.process(b"\x1b[?1003h");
        assert_eq!(
            report(&parser, Motion, 3).as_deref(),
            Some(&b"\x1b[<59;15;7M"[..])
        );

        parser.process(b"\x1b[?9h");
        assert_eq!(
            report(&parser, Press, 1).as_deref(),
            Some(&b"\x1b[<1;15;7M"[..])
        );
        assert_eq!(report(&parser, Release, 1), None);
        assert_eq!(report(&parser, WheelUp, 3), None);
        parser.process(b"\x1b[?1006l");
        assert_eq!(report(&parser, Press, 1), None);
    }

    #[test]
    fn session_selection_keeps_screens_and_revokes_only_the_closed_session() {
        let authority = ConnectionAuthority {
            source: super::super::DashboardSource::Remote(Arc::new(remote::Server {
                id: 1,
                name: "fixture".into(),
                target: remote::Target::parse("https://core.example.test", "")
                    .ok()
                    .unwrap(),
            })),
            privacy: crate::logging::ui_lease::LogPrivacyStamp::new(1, false),
            page: tools::PAGE,
            presentation: Presentation::new(),
            log_clock: None,
        };
        let session = |output: &[u8]| {
            let mut state = State::new(Size::new(80, 24, 640, 408));
            state.screen.process(output);
            Session {
                id: 0,
                authority: authority.clone(),
                lifetime: Presentation::new(),
                target: Target {
                    endpoint: "mesh".into(),
                    tag: "mesh".into(),
                    peer: "peer".into(),
                    address: "100.64.0.1".parse().unwrap(),
                    label: "test peer".into(),
                    identity: None,
                },
                state: Some(Arc::new(Mutex::new(state))),
                input: None,
                failed_setup: false,
                preset: None,
                preference_error: false,
                style: preferences::Style::default(),
                last_attempt: None,
            }
        };
        let mut sessions = Sessions::default();
        let one = sessions.insert(session(b"one")).unwrap();
        let first_lifetime = sessions.as_ref().unwrap().lifetime.clone();
        let two = sessions.insert(session(b"two")).unwrap();
        let second_lifetime = sessions.as_ref().unwrap().lifetime.clone();
        assert_ne!(one, two);
        assert!(sessions.select(one));
        assert_eq!(
            sessions
                .as_ref()
                .unwrap()
                .state
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .screen
                .screen()
                .contents(),
            "one"
        );
        assert!(first_lifetime.is_current() && second_lifetime.is_current());
        sessions.close();
        assert!(!first_lifetime.is_current());
        assert!(second_lifetime.is_current());
        assert!(!sessions.select(one));
        assert_eq!(
            sessions
                .as_ref()
                .unwrap()
                .state
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .screen
                .screen()
                .contents(),
            "two"
        );
        let state = sessions.as_ref().unwrap().state.as_ref().unwrap().clone();
        state.lock().unwrap().phase = Phase::Ready;
        let pending = sessions.insert(session(b"connecting")).unwrap();
        let pending_lifetime = sessions.as_ref().unwrap().lifetime.clone();
        sessions.suspend(
            Some(&authority.source),
            authority.privacy,
            tools::PAGE,
            "mesh",
        );
        authority.presentation.revoke();
        assert!(second_lifetime.is_current());
        assert!(!pending_lifetime.is_current());
        assert!(!sessions.select(pending));
        {
            let mut state = state.lock().unwrap();
            assert!(state.suspended);
            state.screen.process(b" hidden");
        }
        let visible_authority = ConnectionAuthority {
            presentation: Presentation::new(),
            ..authority.clone()
        };
        sessions.resume(&visible_authority, "mesh");
        let restored = sessions.as_ref().unwrap();
        assert_eq!(restored.id, two);
        assert!(restored.authority.authorizes(&visible_authority));
        assert!(restored.lifetime.same_as(&second_lifetime));
        {
            let state = state.lock().unwrap();
            assert!(!state.suspended);
            assert_eq!(state.screen.screen().contents(), "two hidden");
        }
        sessions.suspend(
            Some(&visible_authority.source),
            crate::logging::ui_lease::LogPrivacyStamp::new(2, false),
            tools::PAGE,
            "mesh",
        );
        assert!(sessions.as_ref().is_none());
        assert!(!second_lifetime.is_current());
        let three = sessions.insert(session(b"three")).unwrap();
        assert_ne!(three, two);
        assert!(!sessions.select(two));
        let third_lifetime = sessions.as_ref().unwrap().lifetime.clone();
        sessions.clear();
        assert!(!third_lifetime.is_current());
    }

    #[test]
    fn auth_banner_only_offers_explicit_web_links_without_credentials() {
        let links = authorization_links(concat!(
            "Approve at https://login.example.test/auth?scope=ssh ",
            "https://login.example.test/auth?scope=ssh ",
            "or http://portal.example.test/approve ",
            "ignore https://user:secret@example.test/ file:///tmp data:sample",
        ));
        assert_eq!(
            links.iter().map(|link| link.as_str()).collect::<Vec<_>>(),
            [
                "https://login.example.test/auth?scope=ssh",
                "http://portal.example.test/approve",
            ]
        );
    }

    #[test]
    fn terminal_geometry_stays_nonzero_and_preserves_selected_text_on_resize() {
        let initial = Size::new(0, i32::MIN, 0, 0);
        assert_eq!((initial.rows.get(), initial.columns.get()), (6, 20));
        let mut terminal = vt100::Parser::new(initial.rows, initial.columns, 1200);
        terminal.process(b"abcdef\r\nxyz");
        assert_eq!(terminal.screen().contents_between(0, 2, 1, 2), "cdef\nxy");
        let resized = Size::new(34, 12, 200, 100);
        terminal
            .screen_mut()
            .set_size(resized.rows, resized.columns);
        assert_eq!(terminal.screen().size(), (resized.rows, resized.columns));
        assert_eq!(terminal.screen().contents_between(0, 2, 1, 2), "cdef\nxy");
    }

    #[test]
    fn terminal_paste_honors_bracketed_mode_and_rejects_invalid_options() {
        let mut screen = vt100::Parser::default();
        assert_eq!(paste("a\nb", screen.screen()), b"a\rb");
        screen.process(b"\x1b[?2004h");
        assert_eq!(paste("a\nb", screen.screen()), b"\x1b[200~a\rb\x1b[201~");
        assert!(!valid_option("root\r", 128));
        assert!(!valid_option("", 128));
    }
}
