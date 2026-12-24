//! System tray entry points for the native desktop.

#[cfg(not(target_os = "linux"))]
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use polaris_system_integration::tray_overlay::placement::PhysicalRect;
#[cfg(not(target_os = "linux"))]
use slint::winit_030::invoke_from_active_event_loop;
use slint::{winit_030::winit::event_loop::ActiveEventLoop, Timer, TimerMode};

use super::tray::{TrayAnchor, TrayHost};
use crate::i18n::Lang;
#[cfg(not(target_os = "linux"))]
use crate::tray::tooltip_text;
use crate::tray::TrayState;
use crate::ui_read::desktop_core::DesktopCoreRead;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
use macos::NativeTray;
#[cfg(target_os = "windows")]
use windows::NativeTray;

pub(crate) type TrayAnchorLookup =
    Arc<dyn Fn(&ActiveEventLoop, PhysicalRect) -> Option<TrayAnchor> + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Visual {
    state: TrayState,
    dark_bg: bool,
    lang: Lang,
}

impl Visual {
    fn read(host: &TrayHost) -> Option<Self> {
        let runtime = host.runtime.upgrade()?;
        let status = runtime.proxy().status();
        let (lang, _dark) = (host.appearance)().language_and_dark();
        #[cfg(target_os = "macos")]
        let dark_bg = false;
        #[cfg(not(target_os = "macos"))]
        let dark_bg = crate::system_dark_bg().unwrap_or(_dark);
        Some(Self {
            state: DesktopCoreRead::from_status(&status).tray_icon_state(),
            dark_bg,
            lang,
        })
    }

    fn png(self) -> &'static [u8] {
        const ICONS: [[&[u8]; 2]; 4] = [
            [
                include_bytes!("../../icons/tray-off-black.png"),
                include_bytes!("../../icons/tray-off-white.png"),
            ],
            [
                include_bytes!("../../icons/tray-on-black.png"),
                include_bytes!("../../icons/tray-on-white.png"),
            ],
            [
                include_bytes!("../../icons/tray-connecting-black.png"),
                include_bytes!("../../icons/tray-connecting-white.png"),
            ],
            [
                include_bytes!("../../icons/tray-error-black.png"),
                include_bytes!("../../icons/tray-error-white.png"),
            ],
        ];
        let state = match self.state {
            TrayState::Idle => 0,
            TrayState::Connected => 1,
            TrayState::Connecting => 2,
            TrayState::Error => 3,
        };
        ICONS[state][usize::from(self.dark_bg)]
    }

    #[cfg(not(target_os = "linux"))]
    fn tooltip(self) -> String {
        tooltip_text(self.lang, self.state)
    }
}

pub(super) struct SystemTray {
    _refresh: Timer,
    reconcile: Rc<dyn Fn()>,
    #[cfg(target_os = "linux")]
    _linux: linux::Worker,
    #[cfg(target_os = "windows")]
    native: Rc<NativeTray>,
}

impl SystemTray {
    fn start_refresh(reconcile: impl Fn() + 'static) -> (Timer, Rc<dyn Fn()>) {
        let timer = Timer::default();
        let reconcile: Rc<dyn Fn()> = Rc::new(reconcile);
        let poll = reconcile.clone();
        timer.start(TimerMode::Repeated, Duration::from_secs(1), move || poll());
        (timer, reconcile)
    }

    pub(super) fn refresh(&self) {
        (self.reconcile)();
    }

    pub(super) fn available(&self) -> bool {
        #[cfg(target_os = "windows")]
        return self.native.is_published();
        #[cfg(not(target_os = "windows"))]
        true
    }

    /// Call on the running Slint desktop loop. The platform operates on its
    /// own existing UI APIs and forwards only typed clicks to Slint.
    pub(super) fn install(host: &Arc<TrayHost>, anchor: TrayAnchorLookup) -> Result<Self, String> {
        let initial = Visual::read(host).ok_or("tray runtime unavailable")?;
        #[cfg(not(target_os = "linux"))]
        {
            let weak = Arc::downgrade(host);
            let icon = NativeTray::new(initial, move |rect| {
                let weak = weak.clone();
                let anchor = anchor.clone();
                let _ = invoke_from_active_event_loop(move |loop_| {
                    let Some(host) = weak.upgrade() else { return };
                    if let Err(error) = host.toggle(anchor(loop_, rect)) {
                        log::warn!("unable to show tray: {error}");
                    }
                });
            })?;
            #[cfg(target_os = "windows")]
            let native = Rc::new(icon);
            #[cfg(target_os = "windows")]
            let icon = native.clone();
            let warm = Cell::new(None);
            host.reconcile_warm_preference(&warm);
            let weak = Arc::downgrade(host);
            let (refresh, reconcile) = Self::start_refresh(move || {
                let Some(host) = weak.upgrade() else { return };
                host.reconcile_warm_preference(&warm);
                if let Some(visual) = Visual::read(&host) {
                    if let Err(error) = icon.apply(visual) {
                        log::debug!("tray icon refresh failed: {error}");
                    }
                }
            });
            Ok(Self {
                _refresh: refresh,
                reconcile,
                #[cfg(target_os = "windows")]
                native,
            })
        }
        #[cfg(target_os = "linux")]
        linux::install(host, initial, anchor)
    }
}
