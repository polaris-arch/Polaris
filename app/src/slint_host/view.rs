//! One binding per live application surface. This is view state only: each
//! write and every connection, configuration and measurement receipt comes
//! from the same process owner. Window closure drops the view's read demand.
use super::{
    actions::{self, PageActionReceipt},
    appearance, locale_catalog,
    nodes::{NodeListSort, NodeSelection, NodeView},
    routing, words,
};
use crate::{
    commands::server::ServerSwitchStatus,
    i18n::{self, Lang},
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        proxy::runtime_config::HotConfigEditOutcome,
        AppRuntime,
    },
};
use polaris_slint_desktop_surface::{
    pages::{bind_page_intents, PageIntent, PendingIntent},
    ApplicationPage, Dashboard, PendingAction, RoutingEntityKind, RoutingSection,
};
#[cfg(desktop)]
use polaris_slint_desktop_surface::{
    ConnectionAction, HomeActions, NodeMeasurementRecoveryAction, PageData, PageStatus,
};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    ops::Deref,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

use super::activity::{ActivityCopy, ActivityView};
#[cfg(desktop)]
use super::nodes::measurement::RecoveryOffer;
#[cfg(desktop)]
use crate::slint_extras::DesktopExtras;

pub(super) type Owner = Arc<AppRuntime>;

pub(super) fn runtime(owner: &Owner) -> impl Deref<Target = AppRuntime> + '_ {
    owner.as_ref()
}

// Dashboard and notification requests must not replace an in-progress editor
// or open an unrelated discard prompt in the main window.
#[cfg(any(desktop, target_os = "android"))]
pub(super) fn can_focus_tailnet(ui: &Dashboard) -> bool {
    if ui.get_backup_settings_open() {
        let backup = ui.get_backup_data();
        if backup.busy || backup.preview {
            return false;
        }
    }
    !ui.get_privacy_covered()
        && !ui.get_taildrop_open()
        && !ui.get_pending_model().open
        && !ui.get_node_editor_model().open
        && !ui.get_subscription_editor_open()
        && !ui.get_routing_form_open()
        && ui.get_vpn_auth().ticket.is_empty()
}

pub(crate) struct ApplicationBinding {
    _view: Rc<View>,
}

#[cfg(target_os = "android")]
impl ApplicationBinding {
    pub(crate) fn set_android_started(&self, ui: &Dashboard, started: bool) {
        let view = &self._view;
        if view.refresh_timer.running() == started {
            return;
        }
        if crate::logging::session_diagnostic_enabled() {
            log::debug!("android activity page_refresh={started}");
        }
        if started {
            view.refresh_timer.restart();
            view.refresh(ui, false);
        } else {
            view.refresh_timer.stop();
            view.mobile_home.borrow_mut().park_for_background();
            view.activity.borrow_mut().park_reads();
        }
    }

    pub(crate) fn focus_taildrop_notification(
        &self,
        ui: &Dashboard,
        id: &str,
        generation: u64,
        endpoint_tag: &str,
    ) -> bool {
        let mut panel = self._view.taildrop.borrow_mut();
        if !panel.focus_target(
            ui,
            &self._view.owner,
            id,
            generation,
            None,
            Some(endpoint_tag),
        ) {
            return false;
        }
        panel.refresh(ui, &self._view.owner, &self._view.executor);
        ui.get_taildrop_open()
    }

    pub(crate) fn take_backup_for_recreation(&self, ui: &Dashboard) -> Option<super::BackupView> {
        self._view
            .backup
            .borrow_mut()
            .take_for_android_recreation(ui.get_backup_settings_open())
    }
}

#[cfg(desktop)]
impl ApplicationBinding {
    // Winit can draw inside show(), before the window is marked visible.
    pub(super) fn before_show(&self) -> impl Fn(&Dashboard) + Clone + 'static {
        let view = self._view.clone();
        move |ui| view.refresh(ui, true)
    }

    pub(super) fn focus_taildrop(
        &self,
        ui: &Dashboard,
        id: &str,
        generation: u64,
        peer: Option<&str>,
    ) -> bool {
        self._view.taildrop.borrow_mut().focus_target(
            ui,
            &self._view.owner,
            id,
            generation,
            peer,
            None,
        )
    }

    pub(super) fn focus_tailscale(&self, ui: &Dashboard, id: &str, generation: u64) -> bool {
        let opened = self._view.mesh.borrow_mut().focus_tailscale(
            ui,
            &self._view.owner,
            &self._view.executor,
            id,
            generation,
        );
        opened && ui.invoke_reveal_mesh_node(id.into())
    }

    pub(super) fn focus_vpn_auth(
        &self,
        ui: &Dashboard,
        key: &crate::commands::vpn::VpnChallengeKey,
    ) -> bool {
        self._view
            .vpn_auth
            .borrow_mut()
            .focus(ui, &self._view.owner, key)
    }
}

struct View {
    refresh_timer: Timer,
    owner: Owner,
    executor: Handle,
    publication: RefCell<ConfigPublicationCursor>,
    staged_revision: Cell<Option<u64>>,
    #[cfg(desktop)]
    routing_takeover: Cell<(
        bool,
        Option<polaris_config_engine::user_config::proxy_mode::ProxyModeType>,
    )>,
    page: Cell<Option<ApplicationPage>>,
    nodes: RefCell<NodeView>,
    node_selection_request: Arc<AtomicU64>,
    resource_request: Arc<AtomicU64>,
    measurement: RefCell<Option<NodeMeasurementRequest>>,
    #[cfg(desktop)]
    measurement_recovery: RefCell<Option<RecoveryOffer>>,
    network_check: RefCell<Option<NetworkRequest>>,
    #[cfg(target_os = "ios")]
    requesting_measurement_permission: Cell<bool>,
    #[cfg(mobile)]
    mobile_home: RefCell<super::mobile_home::MobileHome>,
    #[cfg(mobile)]
    mobile_about: RefCell<super::about::MobileAbout>,
    #[cfg(desktop)]
    home_details: RefCell<super::home_details::HomeDetailsView>,
    activity: RefCell<ActivityView>,
    backup: RefCell<super::backup::BackupView>,
    #[cfg(target_os = "android")]
    android_update: RefCell<super::android_update::AndroidUpdateView>,
    subscriptions: RefCell<super::subscriptions::SubscriptionView>,
    subscription_settings: RefCell<super::subscription_settings::SubscriptionSettingsView>,
    mesh: RefCell<super::mesh::MeshView>,
    scene_status: RefCell<routing::SceneStatusView>,
    icon_thumbnails: routing::IconThumbnails,
    repair_notice: RefCell<routing::RepairNotice>,
    taildrop: RefCell<super::taildrop::TaildropView>,
    node_editor: RefCell<super::node_editor::NodeEditor>,
    vpn_auth: RefCell<super::vpn_auth::VpnAuthView>,
    pending: RefCell<super::pending::PendingView>,
    network_settings: super::network_settings::NetworkSettingsView,
    #[cfg(desktop)]
    coex_report: RefCell<super::coex_view::CoexView>,
    #[cfg(desktop)]
    desktop_settings: super::desktop_settings::DesktopSettingsView,
    #[cfg(desktop)]
    desktop_host: crate::slint_desktop::SlintDesktopHost,
    #[cfg(desktop)]
    extras: Rc<DesktopExtras>,
    services: super::services::Services,
}

#[cfg(desktop)]
pub(crate) fn bind_desktop(
    ui: &Dashboard,
    product: &super::desktop::Product,
    host: &crate::slint_desktop::SlintDesktopHost,
    extras: Rc<DesktopExtras>,
    services: super::services::Services,
    geometry: Rc<super::desktop_settings::WindowGeometry>,
) -> Result<ApplicationBinding, String> {
    // Home projects the takeover controls before the first settings refresh.
    // This is a host capability, including on a newly rebuilt tray window.
    ui.set_desktop_settings_enabled(true);
    let binding = View::attach(
        ui,
        product.runtime.clone(),
        product.executor.clone(),
        extras.clone(),
        product,
        host.clone(),
        services,
    )?;
    let target = Rc::downgrade(&binding._view);
    super::privacy::bind(ui, product, extras, geometry, move |ui, path| {
        target.upgrade().is_some_and(|view| {
            if ui.get_taildrop_open() || ui.get_privacy_covered() {
                if ui.get_taildrop_open() {
                    view.taildrop
                        .borrow_mut()
                        .drop_file(ui, &view.owner, &view.executor, path);
                }
                return true;
            }
            view.backup.borrow_mut().drop_file(ui, &view.executor, path)
                || view
                    .node_editor
                    .borrow_mut()
                    .drop_file(ui, &view.owner, &view.executor, path)
        })
    });
    Ok(binding)
}

#[cfg(mobile)]
pub(crate) fn bind(
    ui: &Dashboard,
    owner: Owner,
    executor: Handle,
    services: super::services::Services,
    #[cfg(target_os = "android")] backup: Option<super::BackupView>,
) -> Result<ApplicationBinding, String> {
    View::attach(
        ui,
        owner,
        executor,
        services,
        #[cfg(target_os = "android")]
        backup,
    )
}

#[derive(Default)]
struct MemoryProbe {
    previous: Option<(Option<ApplicationPage>, Instant)>,
}

impl MemoryProbe {
    fn due(&mut self, enabled: bool, page: Option<ApplicationPage>, now: Instant) -> bool {
        if !enabled {
            self.previous = None;
            return false;
        }
        if let Some((last, at)) = self.previous {
            if last == page && now.duration_since(at) < Duration::from_secs(5) {
                return false;
            }
        }
        self.previous = Some((page, now));
        true
    }

    fn observe(&mut self, ui: &Dashboard, view: &View) {
        let enabled = log::max_level() >= log::LevelFilter::Debug
            && crate::logging::session_diagnostic_enabled();
        let page = view.page.get();
        if !self.due(enabled, page, Instant::now()) {
            return;
        }
        let size = ui.window().size();
        let scale = ui.window().scale_factor();
        // Count existing projections only, without subscribing or reading any rows.
        let context = if let Some(page) = page {
            let flow = ui.get_home_flow();
            format!(
                "trigger_page={page:?} node_rows={} connection_list_rows={} table_rows={} log_rows={} flow_nodes={} flow_links={}",
                ui.get_node_rows().row_count(),
                ui.get_connections().rows.row_count(),
                ui.get_connection_table_rows().row_count(),
                ui.get_logs().rows.row_count(),
                flow.nodes.row_count(),
                flow.links.row_count()
            )
        } else {
            "trigger_page=hidden".to_owned()
        };
        #[cfg(target_os = "ios")]
        let context = format!(
            "{context} {}",
            crate::slint_ios::render_memory(crate::slint_ios::active_attachment())
        );
        crate::logging::memory::record(
            &view.executor,
            format!(
                "window_px={}x{} scale={scale} {context}",
                size.width, size.height
            ),
        );
    }
}

#[cfg(test)]
#[test]
fn ui_memory_probe_uses_the_existing_session_and_samples_transitions() {
    let mut probe = MemoryProbe::default();
    let now = Instant::now();
    let home = Some(ApplicationPage::Home);
    assert!(!probe.due(false, home, now));
    assert!(probe.due(true, home, now));
    assert!(!probe.due(true, home, now + Duration::from_millis(250)));
    assert!(probe.due(true, home, now + Duration::from_secs(5)));
    let later = now + Duration::from_secs(6);
    assert!(probe.due(true, Some(ApplicationPage::Logs), later));
    assert!(probe.due(true, None, later));
    assert!(!probe.due(true, None, later));
    assert!(!probe.due(false, None, later));
    assert!(probe.due(true, None, later));
}

impl View {
    fn attach(
        ui: &Dashboard,
        owner: Owner,
        executor: Handle,
        #[cfg(desktop)] extras: Rc<DesktopExtras>,
        #[cfg(desktop)] product: &super::desktop::Product,
        #[cfg(desktop)] desktop_host: crate::slint_desktop::SlintDesktopHost,
        services: super::services::Services,
        #[cfg(target_os = "android")] backup: Option<super::BackupView>,
    ) -> Result<ApplicationBinding, String> {
        ui.set_mono_font_family(super::appearance::PLATFORM_MONO_FONT.into());
        #[cfg(mobile)]
        super::mobile_home::reset_details(ui, &owner);
        let view = Rc::new(Self {
            refresh_timer: Timer::default(),
            network_settings: super::network_settings::NetworkSettingsView::new(
                owner.clone(),
                executor.clone(),
                services.clone(),
            ),
            #[cfg(desktop)]
            coex_report: RefCell::default(),
            #[cfg(desktop)]
            desktop_settings: super::desktop_settings::DesktopSettingsView::new(
                product.clone(),
                extras.popup.clone(),
            ),
            #[cfg(desktop)]
            desktop_host,
            owner,
            executor,
            publication: RefCell::default(),
            staged_revision: Cell::default(),
            #[cfg(desktop)]
            routing_takeover: Cell::default(),
            page: Cell::default(),
            nodes: RefCell::default(),
            node_selection_request: Arc::default(),
            resource_request: Arc::default(),
            measurement: RefCell::default(),
            #[cfg(desktop)]
            measurement_recovery: RefCell::default(),
            network_check: RefCell::default(),
            #[cfg(target_os = "ios")]
            requesting_measurement_permission: Cell::new(false),
            #[cfg(mobile)]
            mobile_home: RefCell::default(),
            #[cfg(mobile)]
            mobile_about: RefCell::default(),
            #[cfg(desktop)]
            home_details: RefCell::default(),
            activity: RefCell::default(),
            #[cfg(desktop)]
            backup: RefCell::new(super::backup::BackupView::desktop(product.previous_profile)),
            #[cfg(target_os = "ios")]
            backup: RefCell::default(),
            #[cfg(target_os = "android")]
            backup: RefCell::new(backup.unwrap_or_default()),
            #[cfg(target_os = "android")]
            android_update: RefCell::default(),
            subscriptions: RefCell::default(),
            subscription_settings: RefCell::default(),
            mesh: RefCell::default(),
            scene_status: RefCell::default(),
            icon_thumbnails: routing::IconThumbnails::default(),
            repair_notice: RefCell::default(),
            taildrop: RefCell::default(),
            node_editor: RefCell::default(),
            vpn_auth: RefCell::default(),
            pending: RefCell::default(),
            #[cfg(desktop)]
            extras,
            services,
        });
        ui.set_full_navigation(true);
        ui.set_connection_activity_enabled(true);
        ui.set_home_rule_filter_enabled(true);
        ui.set_activity_export_enabled(true);
        ui.set_activity_clipboard_enabled(true);
        ui.set_settings_enabled(true);
        ui.set_backup_enabled(true);
        ui.set_appearance_edit_enabled(true);
        ui.set_routing_writes_enabled(true);
        ui.set_routing_editor_enabled(true);
        ui.set_routing_entity_editor_enabled(true);
        ui.set_routing_dns_editor_enabled(true);
        ui.set_routing_resource_editor_enabled(true);
        ui.set_resource_refresh_enabled(true);
        #[cfg(desktop)]
        {
            ui.set_update_check_enabled(true);
            ui.set_open_dashboard_enabled(true);
            ui.set_refresh_dashboard_assets_enabled(true);
        }
        let reader = runtime(&view.owner);
        let saved = reader
            .config()
            .with_shell_preferences(appearance::SavedAppearance::from_shell)
            .map_err(|error| error.to_string())?
            .resolve();
        appearance::bind(ui, saved);
        ui.set_node_preferred_list(reader.view_preferences.node_list());
        let baseline =
            crate::ui_read::UiReadDispatch::from_owner(&reader).bundled_core_display_version();
        if !baseline.is_empty() && baseline != "unknown" {
            ui.set_bundled_core(baseline.into());
        }
        drop(reader);
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        bind_page_intents(ui, move |intent| {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.intent(&ui, intent);
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_settings_pane_changed(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                let visible = !ui.get_privacy_covered()
                    && ui.window().is_visible()
                    && !ui.window().is_minimized();
                view.network_settings.refresh(&ui, visible);
                if ui.get_network_settings_open() {
                    view.mesh.borrow_mut().refresh_observations(
                        &ui,
                        &view.owner,
                        &view.executor,
                        visible,
                    );
                }
                if ui.get_backup_settings_open() {
                    view.refresh_backup(&ui, visible);
                }
                #[cfg(target_os = "android")]
                if ui.get_show_general_settings() {
                    view.android_update.borrow_mut().refresh(
                        &ui,
                        &view.owner,
                        &view.executor,
                        visible,
                    );
                }
            }
        });
        #[cfg(mobile)]
        {
            let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
            ui.on_mobile_about_link_requested(move |link| {
                if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                    view.mobile_about
                        .borrow_mut()
                        .open(&ui, &view.executor, link);
                }
            });
        }
        #[cfg(desktop)]
        {
            let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
            ui.on_activity_row_subjects(move |id, stamp| {
                let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) else {
                    return Default::default();
                };
                let rows = view.activity.borrow().row_subjects(
                    &ui,
                    &view.owner,
                    id.as_str(),
                    stamp.as_str(),
                );
                rows
            });
            let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
            ui.on_coex_report_changed(move || {
                if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                    view.coex_report.borrow_mut().sync(&ui, &view.owner, true);
                }
            });
        }
        routing::bind_scene_wifi(ui, view.owner.clone(), view.executor.clone());
        #[cfg(target_os = "android")]
        {
            let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
            ui.on_routing_scene_wifi_requested(move |action| {
                if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                    view.scene_status
                        .borrow_mut()
                        .request_wifi(&ui, &view.executor, action);
                }
            });
        }
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_routing_icon_window(move |ticket, first, end| {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.icon_thumbnails.show_window(
                    &ui,
                    &view.owner,
                    &view.executor,
                    &ticket,
                    first,
                    end,
                );
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_vpn_auth_edited(move |ticket, index, value| {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.vpn_auth
                    .borrow_mut()
                    .edited(&ui, &ticket, index, value.to_string());
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_vpn_auth_requested(move |ticket, action| {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.vpn_auth.borrow_mut().requested(
                    &ui,
                    &view.owner,
                    &view.executor,
                    &ticket,
                    action,
                );
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_vpn_auth_covered(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.vpn_auth.borrow_mut().clear(&ui);
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_builtin_repair_confirmed(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.repair_notice
                    .borrow_mut()
                    .confirm(&ui, &view.owner, &view.executor);
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_builtin_repair_dismissed(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                view.repair_notice.borrow_mut().dismiss(&ui);
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_routing_placement_reselected(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                if let Some(draft) =
                    routing::reselect_placement(&runtime(&view.owner), ui.get_routing_rule_draft())
                {
                    ui.set_routing_rule_draft(draft);
                }
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_routing_rule_test_requested(move || {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                let owner = runtime(&view.owner);
                routing::preview_rule(
                    &ui,
                    &owner,
                    &view.executor,
                    i18n::runtime_lang(Some(&owner)),
                );
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_inspect_routing_rule(move |section, id, revision, version, stage| {
            let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) else {
                return Default::default();
            };
            if ui.get_privacy_covered()
                || ui.get_page() != ApplicationPage::Routing
                || ui.get_routing_section() != section
            {
                return Default::default();
            }
            let owner = runtime(&view.owner);
            routing::inspect_published_rule(&owner, section, &id, &revision, &version, &stage)
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_page_changed(move |_| {
            if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                ui.set_action_feedback("".into());
                ui.set_region_routing_feedback("".into());
                view.refresh(&ui, false);
            }
        });
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        ui.on_routing_section_changed(move |section| {
            let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) else {
                return;
            };
            if section != RoutingSection::Applications {
                routing::release_catalog_if_loaded(&ui);
                if section == RoutingSection::Resources {
                    // The section can change without a page change. Publish the policy
                    // with the tabs rather than waiting for the next periodic refresh.
                    let lang = i18n::runtime_lang(Some(view.owner.as_ref()));
                    view.subscription_settings
                        .borrow_mut()
                        .refresh(&ui, &view.owner, lang);
                    view.read_resources(&ui);
                }
            } else if ui.get_page() == ApplicationPage::Routing
                && !ui.get_privacy_covered()
                && !ui.get_application_catalog().ready
            {
                let owner = runtime(&view.owner);
                routing::publish(&ui, &owner, &owner.proxy().status(), false);
            }
        });
        routing::bind_application_catalog(ui, &view.owner, &view.executor);
        let mut memory = MemoryProbe::default();
        let (target, weak) = (Rc::downgrade(&view), ui.as_weak());
        view.refresh_timer
            .start(TimerMode::Repeated, Duration::from_millis(250), move || {
                if let (Some(view), Some(ui)) = (target.upgrade(), weak.upgrade()) {
                    view.refresh(&ui, false);
                    memory.observe(&ui, &view);
                }
            });
        Ok(ApplicationBinding { _view: view })
    }

    fn refresh_backup(&self, ui: &Dashboard, visible: bool) {
        self.backup.borrow_mut().refresh(
            ui,
            &self.owner,
            visible,
            #[cfg(target_os = "android")]
            &self.executor,
            &self.services,
        );
    }

    fn refresh(&self, ui: &Dashboard, presenting: bool) {
        // An asynchronous page change can arrive after ON_STOP. It must not
        // reattach the window's subscriptions while the timer is stopped.
        #[cfg(target_os = "android")]
        if !self.refresh_timer.running() {
            return;
        }
        let owner = runtime(&self.owner);
        #[cfg(desktop)]
        super::privacy::refresh(ui, &owner, &self.executor, &self.extras);
        let page = ui.get_page();
        let visible = !ui.get_privacy_covered()
            && (presenting || (ui.window().is_visible() && !ui.window().is_minimized()));
        ui.set_routing_icon_gallery_visible(visible);
        self.vpn_auth.borrow_mut().refresh(ui, &self.owner, visible);
        ui.set_routing_wifi_visible(visible);
        #[cfg(desktop)]
        let window_revealed = self.page.get().is_none() && visible;
        let changed_page = self.page.replace(visible.then_some(page)) != Some(page);
        if visible && changed_page && page != ApplicationPage::Routing {
            routing::release_catalog_if_loaded(ui);
        }
        self.network_settings.refresh(ui, visible);
        #[cfg(desktop)]
        self.coex_report.borrow_mut().sync(ui, &owner, false);
        let mesh_evidence_changed =
            self.mesh
                .borrow_mut()
                .refresh_observations(ui, &self.owner, &self.executor, visible);
        #[cfg(target_os = "android")]
        self.android_update
            .borrow_mut()
            .refresh(ui, &self.owner, &self.executor, visible);
        self.pending
            .borrow_mut()
            .refresh(ui, &owner, &self.executor);
        #[cfg(desktop)]
        self.desktop_settings.refresh(ui);
        self.refresh_backup(ui, visible);
        let lang = i18n::runtime_lang(Some(&owner));
        #[cfg(mobile)]
        self.mobile_about.borrow_mut().refresh(ui, visible, lang);
        #[cfg(desktop)]
        {
            let tun = words(lang, "home", "tunSettingsTip");
            let network = words(lang, "home", "networkSettingsTip");
            if ui.get_home_tun_settings_label().as_str() != tun {
                ui.set_home_tun_settings_label(tun.into());
            }
            if ui.get_home_network_settings_label().as_str() != network {
                ui.set_home_network_settings_label(network.into());
            }
        }
        let exit_feedback = if visible {
            self.services
                .exit_feedback(&owner, lang)
                .unwrap_or_default()
        } else {
            String::new()
        };
        if ui.get_exit_feedback().as_str() != exit_feedback.as_str() {
            ui.set_exit_feedback(exit_feedback.into());
        }
        #[cfg(target_os = "macos")]
        crate::desktop_instance::refresh_menu_labels(lang);
        #[cfg(all(desktop, any(target_os = "linux", target_os = "windows")))]
        super::desktop::frame::refresh(ui, lang);
        if changed_page
            || ui.get_subscription_label().as_str() != words(lang, "nodes", "subMenuHeader")
        {
            ui.set_subscription_label(words(lang, "nodes", "subMenuHeader").into());
            ui.set_node_more_label(words(lang, "nodes", "mobileRowMore").into());
            ui.set_node_add_label(words(lang, "nodes", "add").into());
        }
        self.subscriptions
            .borrow_mut()
            .refresh(ui, &self.owner, &self.services);
        self.subscription_settings
            .borrow_mut()
            .refresh(ui, &self.owner, lang);
        self.mesh.borrow_mut().refresh(ui, &self.owner);
        self.taildrop
            .borrow_mut()
            .refresh(ui, &self.owner, &self.executor);
        let refresh_node_editor = || {
            self.node_editor
                .borrow_mut()
                .refresh(ui, &self.owner, &self.executor, visible);
        };
        // Home and Connections share one activity subscription on every platform.
        // Release the outgoing page before the incoming page requests its first frame.
        let show_home = visible && ui.get_home_route_active();
        let refresh_home = || {
            #[cfg(desktop)]
            self.home_details
                .borrow_mut()
                .refresh(ui, &owner, &self.executor, show_home);
            #[cfg(mobile)]
            self.mobile_home
                .borrow_mut()
                .refresh(ui, &self.owner, &self.executor, visible);
        };
        if !show_home {
            refresh_home();
        }
        self.activity.borrow_mut().refresh(
            ui,
            &self.owner,
            &self.executor,
            page,
            visible,
            ActivityCopy {
                close: words(lang, "connections", "close"),
                no_connections: words(lang, "connections", "noActive"),
                no_closed: words(lang, "connections", "noClosed"),
                no_match: words(lang, "connections", "noMatch"),
                privacy_hidden: words(lang, "connections", "privacyHidden"),
                no_logs: words(lang, "logs", "emptyTitle"),
            },
            #[cfg(target_os = "android")]
            self.mobile_home.borrow().android_system_observation(),
        );
        if show_home {
            refresh_home();
        }
        #[cfg(target_os = "android")]
        if visible {
            use super::mobile_home::QuickConnectDisposition;
            use polaris_slint_desktop_surface::ConnectionAction;
            let disposition = self.mobile_home.borrow().quick_connect_disposition(&owner);
            // Busy or already active consumes the shortcut without dispatching another start.
            if let Some(disposition) = disposition {
                if crate::android_ui::take_quick_connect()
                    && disposition == QuickConnectDisposition::Connect
                {
                    ui.invoke_connection_requested(ConnectionAction::Connect);
                }
            }
        }
        let needs_nodes = show_home || (visible && page == ApplicationPage::Nodes);
        self.read_measurement_result(ui, visible, lang);
        self.read_network_result(ui, &owner, show_home, lang);
        if !needs_nodes {
            self.nodes.borrow_mut().release();
            if page != ApplicationPage::Nodes && ui.get_node_rows().row_count() != 0 {
                ui.set_node_rows(Default::default());
                ui.set_node_measurable_ids(Default::default());
            }
        }
        if !visible {
            self.nodes.borrow_mut().invalidate_catalog();
            #[cfg(desktop)]
            super::home_details::publish_direct_exit(ui, false);
            refresh_node_editor();
            self.subscriptions.borrow_mut().refresh_node_summary(
                ui,
                &self.owner,
                &self.services,
                false,
                lang,
            );
            return;
        }
        let publication = owner.config().observe_published_projection(
            &mut self.publication.borrow_mut(),
            appearance::SavedAppearance::read,
        );
        let changed = !matches!(publication, ConfigPublicationRead::Unchanged);
        let staged_changed = owner
            .config()
            .staged_settings_revision()
            .is_some_and(|revision| self.staged_revision.replace(Some(revision)) != Some(revision));
        if changed || staged_changed {
            self.nodes.borrow_mut().invalidate_catalog();
        }
        if let ConfigPublicationRead::Snapshot { value, .. } = publication {
            appearance::bind(ui, value.resolve());
        }
        let status = owner.proxy().status();
        #[cfg(target_os = "ios")]
        let ios_disconnected = {
            let home = self.mobile_home.borrow();
            let observed = home
                .ios_unmanaged_status(&status)
                .filter(|_| !owner.proxy().core_lifecycle_busy());
            crate::slint_ios::publish_vpn_status(ui, observed.unwrap_or(&status));
            observed.is_some_and(|status| status.ios_system_vpn.is_none())
        };
        let can_detect = cfg!(target_os = "ios") || status.running;
        #[cfg(target_os = "android")]
        let direct_check =
            android_direct_check_generation(ui, &status, &self.mobile_home.borrow()).is_some();
        #[cfg(not(target_os = "android"))]
        let direct_check = false;
        if direct_check {
            ui.set_home_network_check_enabled(true);
            ui.set_home_network_check_cooling(false);
            ui.set_home_network_check_notice("".into());
        } else {
            super::home_details::publish_check_availability(
                ui,
                &owner,
                can_detect && !status.starting && !status.lifecycle_busy,
            );
        }
        #[cfg(desktop)]
        {
            use super::system_proxy_live::{paint_window, Demand};
            let live = &self.extras.system_proxy_live;
            let demand = if window_revealed {
                Demand::Revealed
            } else {
                Demand::VisibleWindow
            };
            live.refresh(&self.owner, &self.executor, &status, demand);
            paint_window(ui, live.degraded(&status), lang);
            super::home_details::publish_direct_exit(
                ui,
                !status.running
                    && !status.starting
                    && !status.lifecycle_busy
                    && !status.network_offline,
            );
            ui.set_copy_dashboard_connection_enabled(
                page == ApplicationPage::Settings
                    && owner
                        .proxy()
                        .verified_dashboard_endpoint()
                        .and_then(|endpoint| endpoint.native_port())
                        .is_some(),
            );
            let action = if status.starting {
                ConnectionAction::CancelConnect
            } else if status.lifecycle_busy {
                ConnectionAction::Unavailable
            } else if status.running {
                ConnectionAction::Disconnect
            } else {
                ConnectionAction::Connect
            };
            ui.set_home_actions(HomeActions {
                connection: action,
                can_apply: status.running
                    && !status.lifecycle_busy
                    && matches!(ui.get_home().pending_kind, 1 | 2)
                    && !owner.config().has_staged_pending(),
                can_reset: ui.get_home().pending_kind != 0,
            });
        }
        let session_writable = !status.starting && !status.lifecycle_busy;
        #[cfg(target_os = "ios")]
        let session_writable = session_writable && (status.running || ios_disconnected);
        #[cfg(target_os = "android")]
        let session_writable = session_writable
            && (status.running || android_system_idle(&status, &self.mobile_home.borrow()));
        ui.set_traffic_mode_writes_enabled(session_writable);
        if page == ApplicationPage::Home && (changed || staged_changed || changed_page) {
            routing::publish_home_mode(ui, &owner);
        }
        let routing_changed = changed || staged_changed || changed_page;
        #[cfg(desktop)]
        let routing_takeover_changed = {
            let takeover = (status.running, status.applied_proxy_mode_type);
            self.routing_takeover.replace(takeover) != takeover
        };
        #[cfg(not(desktop))]
        let routing_takeover_changed = false;
        match page {
            ApplicationPage::Routing if routing_changed || routing_takeover_changed => {
                routing::publish(ui, &owner, &status, !routing_changed);
            }
            ApplicationPage::Home | ApplicationPage::Nodes if needs_nodes => {
                let mut nodes = self.nodes.borrow_mut();
                if changed || staged_changed || changed_page {
                    nodes.show_catalog(&owner);
                }
                if page == ApplicationPage::Nodes {
                    nodes.refresh_subscription_failures(&self.services);
                }
                ui.set_node_select_enabled(session_writable);
                ui.set_node_selection_requires_confirmation(status.running);
                if session_writable {
                    ui.set_node_selection_context(
                        format!(
                            "{}:{}",
                            owner.config().saved_revision(),
                            status.main_generation
                        )
                        .into(),
                    );
                } else {
                    ui.set_node_selection_context("".into());
                }
                #[cfg(mobile)]
                let previous_scope = ui.get_node_scope();
                let pending_selection =
                    if page == ApplicationPage::Nodes && session_writable && status.running {
                        #[cfg(desktop)]
                        let pending = self.desktop_host.pending_selection_nodes();
                        #[cfg(mobile)]
                        let pending = self.mobile_home.borrow().pending_selection_nodes(&owner);
                        pending
                    } else {
                        None
                    };
                let measurement = self.measurement.borrow();
                nodes.refresh(
                    ui,
                    &self.owner,
                    &self.executor,
                    lang,
                    NodeSelection {
                        status: &status,
                        allowed: session_writable,
                        pending: pending_selection,
                        measuring: measurement.as_ref().map_or(&[], |run| &run.requested),
                    },
                    (self.mesh.borrow().route_evidence(), mesh_evidence_changed),
                );
                #[cfg(mobile)]
                if previous_scope != ui.get_node_scope() {
                    self.node_editor.borrow_mut().clear_group_selection();
                }
            }
            _ => {}
        }
        // Batch checks depend on the newly filtered rows, including their order.
        refresh_node_editor();
        self.subscriptions.borrow_mut().refresh_node_summary(
            ui,
            &self.owner,
            &self.services,
            true,
            lang,
        );
        self.scene_status.borrow_mut().refresh(
            ui,
            &self.owner,
            &self.executor,
            || self.services.scene_match_revision(),
            visible,
        );
        let repaired = self
            .repair_notice
            .borrow_mut()
            .refresh(ui, &status, visible, lang);
        if page == ApplicationPage::Routing && (routing_changed || repaired) {
            self.read_resources(ui);
        }
    }

    fn read_measurement_result(&self, ui: &Dashboard, visible: bool, lang: Lang) {
        use super::nodes::measurement::{measurement_error, measurement_progress};
        use tokio::sync::oneshot::error::TryRecvError;
        #[cfg(desktop)]
        if self
            .measurement_recovery
            .borrow()
            .as_ref()
            .is_some_and(|offer| offer.expires_at <= std::time::Instant::now())
        {
            self.clear_measurement_recovery(ui);
        }
        let mut pending = self.measurement.borrow_mut();
        let Some(request) = pending.as_mut() else {
            #[cfg(desktop)]
            self.read_tray_measurement(ui, visible, lang);
            return;
        };
        let reply = request.result.try_recv();
        let completed = matches!(&reply, Ok(Ok(_)));
        let result = match reply {
            Err(TryRecvError::Empty) => {
                let progress = if visible && request.requested.len() > 1 {
                    measurement_progress(lang, &request.progress.borrow())
                } else {
                    String::new()
                };
                if ui.get_node_measurement_progress().as_str() != progress {
                    ui.set_node_measurement_progress(progress.into());
                }
                return;
            }
            Err(TryRecvError::Closed) if request.recovery => String::new(),
            Err(TryRecvError::Closed) => words(lang, "errors", "operationFailed").to_owned(),
            Ok(Err(_)) if request.recovery => String::new(),
            Ok(Err(error)) => measurement_error(lang, error.code.as_deref()).to_owned(),
            Ok(Ok(receipt)) => self.measurement_result(
                #[cfg(desktop)]
                ui,
                lang,
                &receipt,
                &request.progress.borrow(),
                &request.requested,
                #[cfg(desktop)]
                std::time::Instant::now(),
            ),
        };
        let requested = pending.take().filter(|_| completed).map(|r| r.requested);
        ui.set_node_measurement_progress("".into());
        self.nodes
            .borrow_mut()
            .finish_measurement(requested.unwrap_or_default());
        if visible && !result.is_empty() {
            ui.set_action_feedback(result.into());
        }
    }

    fn measurement_result(
        &self,
        #[cfg(desktop)] ui: &Dashboard,
        lang: Lang,
        receipt: &actions::ManualMeasurementReceipt,
        progress: &actions::MeasurementProgress,
        requested: &[String],
        #[cfg(desktop)] at: std::time::Instant,
    ) -> String {
        let result = super::nodes::measurement::measurement_feedback(
            lang,
            receipt,
            progress,
            requested.len(),
        );
        #[cfg(desktop)]
        if let Some(offer) =
            RecoveryOffer::from_receipt(receipt, progress, requested, result.clone(), at)
        {
            ui.set_node_measurement_recovery(offer.model(lang));
            self.measurement_recovery.replace(Some(offer));
            return String::new();
        }
        result
    }

    #[cfg(desktop)]
    fn read_tray_measurement(&self, ui: &Dashboard, visible: bool, lang: Lang) {
        use super::nodes::measurement::{measurement_progress, RECOVERY_VISIBILITY};
        use crate::slint_extras::tray::TrayMeasurementRead;

        if !visible {
            return;
        }
        let mut text = String::new();
        match self.extras.tray_measurement() {
            Some(TrayMeasurementRead::Progress { run_id, progress })
                if crate::commands::speedtest::stoppable_speed_test()
                    .and_then(|id| id.parse::<u64>().ok())
                    == Some(run_id) =>
            {
                self.clear_measurement_recovery(ui);
                text = measurement_progress(lang, &progress);
            }
            Some(TrayMeasurementRead::Finished {
                requested,
                progress,
                receipt,
                at,
            }) if at.elapsed() < RECOVERY_VISIBILITY => {
                self.clear_measurement_recovery(ui);
                let result = self.measurement_result(ui, lang, &receipt, &progress, &requested, at);
                if !result.is_empty() {
                    ui.set_action_feedback(result.into());
                }
            }
            _ => {}
        }
        if ui.get_node_measurement_progress().as_str() != text {
            ui.set_node_measurement_progress(text.into());
        }
    }

    fn request_measurement(self: &Rc<Self>, ui: &Dashboard, intent: PageIntent) {
        #[cfg(not(target_os = "ios"))]
        self.begin_measurement(ui, intent, actions::MeasurementPlan::Existing);
        #[cfg(target_os = "ios")]
        {
            if self.requesting_measurement_permission.replace(true) {
                return;
            }
            let (view, weak) = (Rc::downgrade(self), ui.as_weak());
            let observed = self.nodes.borrow().observed_speed_test(&intent);
            let request = slint::spawn_local(async move {
                let grant =
                    crate::slint_ios::measurement_permission(&weak, &intent, observed).await;
                if let Some(view) = view.upgrade() {
                    view.requesting_measurement_permission.set(false);
                    if let (Some(ui), Some(plan)) = (weak.upgrade(), grant) {
                        view.begin_measurement(&ui, intent, plan);
                    }
                }
            });
            if request.is_err() {
                self.requesting_measurement_permission.set(false);
            }
        }
    }

    fn begin_measurement(
        &self,
        ui: &Dashboard,
        intent: PageIntent,
        plan: actions::MeasurementPlan,
    ) {
        if matches!(intent, PageIntent::CheckNetwork) {
            self.begin_network_check(ui, plan.allow_start());
            return;
        }
        if self.measurement.borrow().is_some()
            || self.nodes.borrow().revision != self.owner.config().saved_revision()
        {
            return;
        }
        let Some(ids) = self.nodes.borrow().measurement_scope(&intent, ui) else {
            return;
        };
        #[cfg(target_os = "ios")]
        {
            self.nodes.borrow_mut().starting_current_test =
                plan.allow_start() && matches!(intent, PageIntent::MeasureCurrentNode(_));
        }
        self.start_node_measurement(ui, ids, plan, false);
        // iOS grants access after the intent's refresh. Publish the busy state
        // before another tap can reach the previous controls.
        #[cfg(target_os = "ios")]
        self.refresh(ui, false);
    }

    fn start_node_measurement(
        &self,
        ui: &Dashboard,
        ids: Vec<String>,
        plan: actions::MeasurementPlan,
        recovery: bool,
    ) {
        #[cfg(desktop)]
        {
            self.clear_measurement_recovery(ui);
            if crate::commands::speedtest::stoppable_speed_test().is_none() {
                self.extras.clear_tray_measurement();
            }
        }
        ui.set_node_measurement_progress("".into());
        let (send, read) = tokio::sync::oneshot::channel();
        let (progress, receive_progress) = tokio::sync::watch::channel(Default::default());
        self.measurement.replace(Some(NodeMeasurementRequest {
            result: read,
            progress: receive_progress,
            requested: ids.clone(),
            recovery,
        }));
        self.nodes.borrow_mut().begin_measurement(&ids);
        let owner = self.owner.clone();
        self.executor.spawn(async move {
            let receipt = actions::measure_nodes(&runtime(&owner), ids, plan, progress).await;
            let _ = send.send(receipt);
        });
    }

    #[cfg(desktop)]
    fn clear_measurement_recovery(&self, ui: &Dashboard) {
        self.measurement_recovery.take();
        ui.set_node_measurement_recovery(Default::default());
    }

    #[cfg(desktop)]
    fn recover_measurement(
        &self,
        ui: &Dashboard,
        action: NodeMeasurementRecoveryAction,
        run_id: &str,
    ) {
        use super::nodes::measurement::intersect_ids;
        let active = self.measurement_recovery.borrow();
        let Some(offer) = active
            .as_ref()
            .filter(|offer| offer.is_current(run_id, std::time::Instant::now()))
        else {
            return;
        };
        if action == NodeMeasurementRecoveryAction::Dismiss {
            drop(active);
            self.clear_measurement_recovery(ui);
            return;
        }
        let scope = offer.scope(action);
        if scope.is_empty() || self.measurement.borrow().is_some() {
            return;
        }
        let Some((config, revision)) = self.owner.config().published_config() else {
            return;
        };
        let Some(nodes) = super::catalog::SlintSavedNodes::project(&config) else {
            return;
        };
        let current = nodes.nodes.iter().map(|node| node.id.as_str()).collect();
        let ids = intersect_ids(scope, &current);
        drop(active);
        if ids.is_empty() {
            self.clear_measurement_recovery(ui);
            let lang = i18n::runtime_lang(Some(self.owner.as_ref()));
            ui.set_action_feedback(words(lang, "nodes", "speedTestTargetsGone").into());
        } else if self.owner.config().saved_revision() == revision {
            self.start_node_measurement(ui, ids, actions::MeasurementPlan::Existing, true);
        }
    }

    fn begin_network_check(&self, ui: &Dashboard, allow_start: bool) {
        let owner = runtime(&self.owner);
        #[cfg(target_os = "android")]
        let direct_generation = {
            let status = owner.proxy().status();
            let generation =
                android_direct_check_generation(ui, &status, &self.mobile_home.borrow());
            if (status.starting || status.lifecycle_busy || !status.running) && generation.is_none()
            {
                return;
            }
            generation
        };
        #[cfg(not(target_os = "android"))]
        let direct_generation: Option<u64> = None;
        if !ui.get_home_network_check_enabled()
            || self.network_check.borrow().is_some()
            || (direct_generation.is_none()
                && super::home_details::manual_check_in_cooldown(&owner))
        {
            return;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (send, read) = tokio::sync::oneshot::channel();
        self.network_check.replace(Some(NetworkRequest {
            id: id.clone(),
            read,
            #[cfg(target_os = "android")]
            direct_generation,
        }));
        ui.set_home_network_check_busy(true);
        ui.set_home_network_check_feedback("".into());
        let services = self.services.clone();
        #[cfg(target_os = "android")]
        if let Some(generation) = direct_generation {
            let owner = self.owner.clone();
            self.executor.spawn(async move {
                use crate::commands::{
                    manual_network::manual_android_direct_network_check, misc::NativeIpinfoEvent,
                };
                let publish = services.ipinfo_publisher();
                let reply = manual_android_direct_network_check(&owner, id, generation, |_| {
                    publish(NativeIpinfoEvent::SnapshotUpdated);
                })
                .await;
                let _ = send.send(reply);
            });
            return;
        }
        self.executor.spawn(async move {
            let reply = services.manual_network_check(id, true, allow_start).await;
            let _ = send.send(reply);
        });
    }

    fn read_network_result(&self, ui: &Dashboard, owner: &AppRuntime, visible: bool, lang: Lang) {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut pending = self.network_check.borrow_mut();
        let Some(request) = pending.as_mut() else {
            return;
        };
        let result = match request.read.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => Some(words(lang, "errors", "operationFailed")),
            #[cfg(target_os = "android")]
            Ok(Err(error))
                if request.direct_generation.is_some()
                    && matches!(error.code.as_str(), "cancelled" | "superseded") =>
            {
                None
            }
            Ok(Err(error)) => {
                let message = words(lang, "prerequisite", &error.code);
                #[cfg(target_os = "ios")]
                let message = crate::slint_ios::vpn_start_permission_text(lang, Some(&error.code))
                    .unwrap_or(message);
                Some(if message.is_empty() {
                    words(lang, "errors", "operationFailed")
                } else {
                    message
                })
            }
            Ok(Ok(receipt)) => {
                let stamp = receipt.context;
                let current = owner.proxy().status();
                let epoch = owner
                    .proxy()
                    .ios_measurement_display_context()
                    .map(|(_, epoch, ..)| epoch);
                let source_changed =
                    epoch.is_none() && (!current.running || current.start_time != stamp.start_time);
                #[cfg(target_os = "android")]
                let source_changed = match request.direct_generation {
                    Some(generation) => {
                        generation != stamp.main_generation
                            || self
                                .mobile_home
                                .borrow()
                                .android_system_observation()
                                .and_then(|observation| observation.phase_for(&current))
                                != Some(None)
                    }
                    None => source_changed,
                };
                if request.id != stamp.request_id
                    || current.main_generation != stamp.main_generation
                    || stamp.ios_measurement_epoch != epoch
                    || source_changed
                {
                    None
                } else if receipt.ip_info.error.is_some() && receipt.unlock.error.is_some() {
                    Some(words(lang, "errors", "operationFailed"))
                } else if receipt.ip_info.error.is_some() {
                    Some(words(lang, "prerequisite", "ipInfoFailed"))
                } else if receipt.unlock.error.is_some() {
                    Some(words(lang, "prerequisite", "unlockFailed"))
                } else {
                    // Each leg has committed its own cache under the same proof.
                    // Let the Home projection consume it, including partial results.
                    None
                }
            }
        };
        pending.take();
        ui.set_home_network_check_busy(false);
        ui.set_home_network_check_feedback(result.filter(|_| visible).unwrap_or_default().into());
    }

    fn read_resources(&self, ui: &Dashboard) {
        if ui.get_page() != ApplicationPage::Routing || ui.get_privacy_covered() {
            return;
        }
        let library = ui.get_routing_section() == RoutingSection::Resources;
        if !library && !ui.get_routing_pages().rules_need_resources {
            return;
        }
        // A repair can replace files without changing the config revision.
        let request = self.resource_request.clone();
        let ticket = request.fetch_add(1, Ordering::Relaxed) + 1;
        let owner = self.owner.clone();
        let weak = ui.as_weak();
        self.executor.spawn_blocking(move || {
            let receipt = if library {
                routing::read_resources(&owner)
            } else {
                routing::read_resource_warnings(&owner)
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if request.load(Ordering::Relaxed) == ticket
                    && ui.get_page() == ApplicationPage::Routing
                    && !ui.get_privacy_covered()
                {
                    if let Some(receipt) = receipt {
                        routing::publish_resources(&ui, &runtime(&owner), receipt);
                    }
                }
            });
        });
    }

    fn write_activity(
        &self,
        ui: &Dashboard,
        operation: super::activity::ActivityWrite,
        lang: Lang,
    ) {
        let weak = ui.as_weak();
        let visit = ui.get_activity_paging().visit;
        let owner = self.owner.clone();
        self.executor.spawn(async move {
            let (page, result) = super::activity::execute(&runtime(&owner), operation, lang).await;
            let completed = result.is_ok();
            let message = result.unwrap_or_else(|message| message);
            if !message.is_empty() {
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if !ui.get_privacy_covered()
                        && ui.get_page() == page
                        && ui.get_activity_paging().visit == visit
                    {
                        action_result(&ui, completed, message);
                    }
                });
            }
        });
    }

    fn begin_routing_write(&self, ui: &Dashboard, write: RoutingWrite, lang: Lang) {
        let destination = match &write {
            RoutingWrite::Activity(_) => ApplicationPage::Connections,
            RoutingWrite::Home(_) => ApplicationPage::Home,
            RoutingWrite::Editor(page, _) => *page,
        };
        let traffic_mode = matches!(
            &write,
            RoutingWrite::Editor(_, PageIntent::SaveRoutingEntity(edit))
                if edit.identity.kind == RoutingEntityKind::TrafficMode
        );
        if ui.get_routing_edit_busy() || ui.get_page() != destination || ui.get_privacy_covered() {
            return;
        }
        let region_edit = match &write {
            RoutingWrite::Editor(_, PageIntent::SaveRoutingEntity(edit))
                if ui.get_viewport().mobile
                    && edit.identity.kind == RoutingEntityKind::RegionRouting =>
            {
                let value = edit
                    .fields
                    .iter()
                    .find(|(key, _)| key == "value")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default();
                ui.set_region_routing_feedback("".into());
                ui.set_action_feedback("".into());
                Some((edit.identity.id.clone(), value))
            }
            _ => None,
        };
        #[cfg(target_os = "android")]
        let mode_source = if traffic_mode {
            let status = self.owner.proxy().status();
            if status.starting
                || status.lifecycle_busy
                || (!status.running && !android_system_idle(&status, &self.mobile_home.borrow()))
            {
                return;
            }
            Some((status.main_generation, status.running))
        } else {
            None
        };
        let parent_rule = match &write {
            RoutingWrite::Editor(_, PageIntent::SaveRoutingEntity(edit))
                if edit.identity.kind == RoutingEntityKind::Network
                    && edit.identity.id.is_empty() =>
            {
                let draft = ui.get_routing_rule_draft();
                if draft.open {
                    if draft.saved_revision != edit.identity.saved_revision.to_string()
                        || draft.saved_version != edit.identity.saved_version
                    {
                        ui.set_action_feedback(edit_feedback(lang, Err("RULE_CONFLICT")).into());
                        return;
                    }
                    Some((
                        draft.section,
                        draft.id.to_string(),
                        edit.identity.saved_revision,
                        edit.identity.saved_version.clone(),
                    ))
                } else {
                    None
                }
            }
            _ => None,
        };
        ui.set_routing_edit_busy(true);
        let routing_section = ui.get_routing_section();
        let dns_workspace = ui.get_routing_dns_workspace();
        let connection_activity = match &write {
            RoutingWrite::Activity(rule) => {
                Some((ui.get_activity_paging().visit, rule.saved_message(lang)))
            }
            _ => None,
        };
        let owner = self.owner.clone();
        let weak = ui.as_weak();
        self.executor.spawn(async move {
            let (result, quick, new_scene) = match write {
                RoutingWrite::Activity(rule) => (rule.save(&runtime(&owner)).await, None, None),
                RoutingWrite::Home(quick) => {
                    let result = if quick.is_current(&runtime(&owner)) {
                        routing::save_rule(&runtime(&owner), quick.edit.clone()).await
                    } else {
                        Err("RULE_CONFLICT")
                    };
                    (result, Some(quick), None)
                }
                RoutingWrite::Editor(_, PageIntent::SaveRoutingEntity(edit))
                    if parent_rule.is_some() =>
                {
                    let (result, scene) = routing::create_rule_scene(&runtime(&owner), edit).await;
                    (result, None, scene)
                }
                RoutingWrite::Editor(_, intent) => {
                    let owner = runtime(&owner);
                    #[cfg(target_os = "android")]
                    let source_current = if let Some((generation, owned)) = mode_source {
                        let idle = owned
                            || crate::runtime::proxy::android_bridge::system_start_confirmed_idle()
                                .await;
                        let status = owner.proxy().status();
                        idle && status.main_generation == generation
                            && status.running == owned
                            && !status.starting
                            && !status.lifecycle_busy
                    } else {
                        true
                    };
                    #[cfg(not(target_os = "android"))]
                    let source_current = true;
                    let result = if source_current {
                        write_routing(&owner, intent).await
                    } else {
                        Err("RULE_CONFLICT")
                    };
                    (result, None, None)
                }
            };
            let saved = match &result {
                Ok(routing::WriteReceipt::Runtime(Some(HotConfigEditOutcome::Saved {
                    revision,
                    runtime_apply,
                    saved_offline,
                }))) => Some((
                    *revision,
                    runtime_apply.as_deref().and_then(|r| r.runtime_generation),
                    runtime_apply.is_none() && !*saved_offline,
                )),
                _ => None,
            };
            let scene_revision = saved.map(|(revision, ..)| revision);
            let wrote_mode = traffic_mode && saved.is_some();
            let reverted = matches!(result, Ok(routing::WriteReceipt::Reverted));
            let (needs_manual, accepted, feedback) = match result {
                Ok(routing::WriteReceipt::Staged) => {
                    (false, true, words(lang, "home", "stagedOnlyHint"))
                }
                Ok(routing::WriteReceipt::Reverted) => {
                    (false, true, words(lang, "home", "pendingRevertedOne"))
                }
                Ok(routing::WriteReceipt::Runtime(outcome)) => (
                    matches!(outcome, Some(HotConfigEditOutcome::NeedsManual(_))),
                    matches!(outcome, None | Some(HotConfigEditOutcome::Saved { .. })),
                    edit_feedback(lang, Ok(outcome)),
                ),
                Err("RULE_CONFLICT") if connection_activity.is_some() => {
                    (false, false, words(lang, "rules", "editConflict"))
                }
                Err(code) => (false, false, edit_feedback(lang, Err(code))),
            };
            let mode_saved = wrote_mode && feedback.is_empty();
            let feedback = if mode_saved {
                if destination == ApplicationPage::Routing {
                    words(lang, "rules", "backToSmartOk")
                } else {
                    words(lang, "common", "saved")
                }
            } else {
                feedback
            };
            let region_message = region_edit.map(|(field, value)| {
                // Pending, staged and failed writes keep the original receipt.
                let Some((_, generation, check_pending)) = saved.filter(|_| feedback.is_empty())
                else {
                    return (feedback.to_owned(), false);
                };
                let proxy = owner.proxy();
                if check_pending && proxy.slint_pending_changes().pending_apply {
                    return (
                        words(lang, "home", "pendingSavedStillNeedsApply").into(),
                        false,
                    );
                }
                let applied = generation
                    .filter(|g| proxy.status().running && proxy.core_generation() == *g)
                    .and_then(|_| proxy.current_config_snapshot())
                    .and_then(|running| {
                        routing::region_applied_feedback(lang, &running, &field, &value)
                    });
                (
                    applied.unwrap_or_else(|| words(lang, "common", "saved").into()),
                    true,
                )
            });
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_routing_edit_busy(false);
                if ui.get_page() != destination
                    || ui.get_privacy_covered()
                    || (destination == ApplicationPage::Routing
                        && (ui.get_routing_section() != routing_section
                            || (routing_section == RoutingSection::Dns
                                && ui.get_routing_dns_workspace() != dns_workspace)))
                {
                    return;
                }
                if let Some((visit, saved_message)) = connection_activity {
                    if ui.get_activity_paging().visit == visit && ui.get_connection_details_open() {
                        if accepted && feedback.is_empty() {
                            ui.invoke_show_toast(saved_message.into());
                        } else {
                            ui.set_action_feedback(feedback.into());
                        }
                    }
                    return;
                }
                if let Some(quick) = quick {
                    let owner = runtime(&owner);
                    if !quick.is_current(&owner) {
                        return;
                    }
                    let message = if needs_manual {
                        match quick.open_draft(&ui, &owner) {
                            Ok(()) => feedback.to_owned(),
                            Err(code) => edit_feedback(lang, Err(code)).to_owned(),
                        }
                    } else if accepted && feedback.is_empty() {
                        ui.invoke_show_toast(quick.saved_message(lang).into());
                        return;
                    } else {
                        feedback.to_owned()
                    };
                    ui.set_action_feedback(message.into());
                    return;
                }
                if accepted {
                    if destination == ApplicationPage::Home {
                        routing::publish_home_mode(&ui, &runtime(&owner));
                    } else if let Some((
                        (section, rule_id, before_revision, before_version),
                        (scene, version),
                    )) = parent_rule.zip(new_scene)
                    {
                        let draft = ui.get_routing_rule_draft();
                        if !draft.open
                            || draft.section != section
                            || ui.get_routing_section() != section
                            || draft.id != rule_id
                            || draft.saved_revision != before_revision.to_string()
                            || draft.saved_version != before_version
                        {
                            return;
                        }
                        let owner = runtime(&owner);
                        // The rule writer can only reference scenes in the saved config.
                        let selected = scene_revision.map_or(Ok(()), |revision| {
                            routing::select_new_rule_scene(&ui, &owner, &scene, revision, &version)
                        });
                        ui.set_routing_entity_draft(Default::default());
                        routing::publish(&ui, &owner, &owner.proxy().status(), false);
                        if let Err(code) = selected {
                            ui.set_action_feedback(edit_feedback(lang, Err(code)).into());
                            return;
                        }
                    } else {
                        ui.set_routing_rule_draft(Default::default());
                        ui.set_routing_entity_draft(Default::default());
                        let state = runtime(&owner);
                        routing::publish(&ui, &state, &state.proxy().status(), false);
                    }
                }
                if let Some((message, ok)) = region_message {
                    if ok {
                        ui.set_region_routing_feedback("".into());
                        ui.invoke_show_toast(message.into());
                    } else {
                        ui.set_region_routing_feedback(message.into());
                    }
                } else {
                    action_result(&ui, mode_saved || reverted, feedback);
                }
            });
        });
    }

    fn intent(self: &Rc<Self>, ui: &Dashboard, intent: PageIntent) {
        // A dismissed search only releases view state, even if the privacy cover
        // closed the popup. Keep any copy/export result visible.
        #[cfg(desktop)]
        if matches!(&intent, PageIntent::Activity(polaris_slint_desktop_surface::pages::ActivityIntent::LogSearch(query)) if query.is_empty())
        {
            self.activity.borrow_mut().set_log_search("");
            return;
        }
        if ui.get_pending_model().open && !matches!(&intent, PageIntent::Pending(_)) {
            return;
        }
        // Discard closed drafts even under the privacy curtain. The form
        // owners gate all other actions on an unlocked view.
        let intent = if let PageIntent::NodeEditor(request) = intent {
            let displayed = self.nodes.borrow().revision;
            let Some(next) = self.node_editor.borrow_mut().intent(
                ui,
                &self.owner,
                &self.executor,
                displayed,
                request,
            ) else {
                return;
            };
            next
        } else {
            intent
        };
        if let PageIntent::Taildrop(request) = intent {
            self.taildrop
                .borrow_mut()
                .intent(ui, &self.owner, &self.executor, request);
            return;
        }
        if let PageIntent::Mesh(mut request) = intent {
            use polaris_slint_desktop_surface::MeshAction;
            if request.action == MeshAction::OpenTunnel {
                let protocol = std::mem::take(&mut request.id);
                request.action = MeshAction::Close;
                self.mesh
                    .borrow_mut()
                    .intent(ui, &self.owner, &self.executor, request);
                self.node_editor
                    .borrow_mut()
                    .open_tunnel(ui, &self.owner, &protocol);
            } else {
                self.mesh
                    .borrow_mut()
                    .intent(ui, &self.owner, &self.executor, request);
            }
            return;
        }
        if let PageIntent::Subscription(intent) = intent {
            let from_nodes = intent.action
                == polaris_slint_desktop_surface::SubscriptionAction::OpenAdd
                && !ui.get_subscription_editor_open();
            self.subscriptions.borrow_mut().intent(
                ui,
                &self.owner,
                &self.executor,
                &self.services,
                intent,
            );
            // A refresh can keep the subscription editor busy. Keep the paste
            // buffer until the destination has accepted the handoff.
            if from_nodes && ui.get_subscription_editor_open() {
                self.node_editor.borrow_mut().clear(ui);
            }
            return;
        }
        if let PageIntent::Backup(intent) = intent {
            self.backup
                .borrow_mut()
                .intent(ui, &self.owner, &self.executor, intent);
            return;
        }
        if ui.get_privacy_covered() {
            return;
        }
        let home_picker = || {
            ui.get_home_context_active()
                && ui.get_home_picker_open()
                && ui.get_home_node_controls().picker_enabled
        };
        if let PageIntent::HomePicker(request) = intent {
            use polaris_slint_desktop_surface::pages::HomePickerIntent;
            if home_picker() {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    match request {
                        HomePickerIntent::Opened => nodes.open_home_picker(),
                        HomePickerIntent::Search(query) => nodes.search_home_picker(&query),
                        HomePickerIntent::ToggleGroup(id) => nodes.toggle_home_picker_group(&id),
                    }
                }
                self.refresh(ui, false);
            }
            return;
        }
        if matches!(&intent, PageIntent::Connect) {
            self.repair_notice.borrow_mut().rearm();
            if runtime(&self.owner).config().has_staged_pending() {
                self.pending
                    .borrow_mut()
                    .connect_with_edits(ui, &self.owner, &self.executor);
                return;
            }
        }
        let weak = ui.as_weak();
        let reader = runtime(&self.owner);
        let lang = i18n::runtime_lang(Some(&reader));
        let fail = words(lang, "errors", "operationFailed");
        if !matches!(
            &intent,
            PageIntent::RecoverMeasurement(..) | PageIntent::CheckNetwork
        ) {
            ui.set_action_feedback("".into());
        }
        match intent {
            PageIntent::SelectAutoScope(page, id) => {
                let Some(request) = self
                    .nodes
                    .borrow()
                    .auto_scope_request(ui, &reader, page, &id)
                else {
                    return;
                };
                super::nodes::set_auto_scope_busy(ui, true);
                let scope = ui.get_node_scope().to_string();
                let picker_session = ui.get_home_picker_session();
                let request_order = self.node_selection_request.clone();
                let ticket = request_order.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                let owner = self.owner.clone();
                let services = self.services.clone();
                self.executor.spawn(async move {
                    let result =
                        super::nodes::select_auto_scope(&runtime(&owner), request, lang).await;
                    if result.is_ok() {
                        services.on_config_changed();
                    }
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        super::nodes::set_auto_scope_busy(&ui, false);
                        if ui.get_privacy_covered()
                            || request_order.load(Ordering::Acquire) != ticket
                        {
                            return;
                        }
                        match page {
                            ApplicationPage::Home => {
                                polaris_slint_desktop_surface::binding::finish_home_auto_selection(
                                    &ui,
                                    picker_session,
                                    result,
                                );
                            }
                            ApplicationPage::Nodes
                                if ui.get_page() == page
                                    && ui.get_node_scope().as_str() == scope =>
                            {
                                ui.set_action_feedback(result.unwrap_or_else(|error| error).into());
                            }
                            _ => {}
                        }
                    });
                });
            }
            PageIntent::Pending(operation) => {
                self.pending
                    .borrow_mut()
                    .intent(ui, &self.owner, &self.executor, operation)
            }
            PageIntent::ApplyPending | PageIntent::ResetPending => {
                let action = if matches!(intent, PageIntent::ApplyPending) {
                    PendingAction::Apply
                } else {
                    PendingAction::Review
                };
                self.pending.borrow_mut().intent(
                    ui,
                    &self.owner,
                    &self.executor,
                    PendingIntent {
                        action,
                        ticket: String::new(),
                        row: -1,
                    },
                );
            }
            PageIntent::NetworkSettings(intent) => {
                self.network_settings.intent(ui, intent);
                #[cfg(desktop)]
                if let Some(request) = self.network_settings.take_confirmed_takeover() {
                    self.pending.borrow_mut().apply_confirmed_takeover(
                        ui,
                        &self.owner,
                        &self.executor,
                        &self.services,
                        request,
                    );
                }
            }
            #[cfg(desktop)]
            PageIntent::CoexReport(action, section, table) => {
                self.coex_report
                    .borrow_mut()
                    .intent(ui, &reader, action, section, table);
            }
            #[cfg(mobile)]
            PageIntent::CoexReport(..) => return,
            PageIntent::SubscriptionSettings(intent) => {
                self.subscription_settings.borrow_mut().intent(
                    ui,
                    &self.owner,
                    &self.executor,
                    &self.services,
                    intent,
                    lang,
                )
            }
            #[cfg(target_os = "android")]
            PageIntent::AndroidUpdate(action, enabled) => {
                let mut update = self.android_update.borrow_mut();
                update.intent(ui, &self.owner, &self.executor, action, enabled);
                update.refresh(ui, &self.owner, &self.executor, ui.window().is_visible());
            }
            #[cfg(desktop)]
            PageIntent::DesktopSettings(intent) => self.desktop_settings.intent(ui, intent),
            intent @ (PageIntent::CheckNetwork
            | PageIntent::MeasureNode(_)
            | PageIntent::MeasureCurrentNode(_)
            | PageIntent::MeasureSelectedNodes(_)
            | PageIntent::MeasureVisibleNodes(_)
            | PageIntent::MeasureNodeGroup(_)
            | PageIntent::MeasureAllNodes) => self.request_measurement(ui, intent),
            #[cfg(desktop)]
            PageIntent::RecoverMeasurement(action, run_id) => {
                self.recover_measurement(ui, action, &run_id)
            }
            #[cfg(not(desktop))]
            PageIntent::RecoverMeasurement(..) => return,
            PageIntent::StopMeasurement(run_id) => {
                crate::commands::speedtest::stop_speed_test(&run_id);
            }
            PageIntent::SearchNodes(value) => self.nodes.borrow_mut().set_search(value),
            PageIntent::LocateCurrentNode => {
                if ui.get_page() == ApplicationPage::Nodes && !ui.get_node_locate_id().is_empty() {
                    self.nodes.borrow_mut().locate_current();
                }
            }
            PageIntent::ChangeNodeScope(id) => self.nodes.borrow_mut().set_scope(id),
            PageIntent::ChangeNodeView(list) => match reader.view_preferences.set_node_list(list) {
                Ok(()) => ui.set_node_preferred_list(list),
                Err(error) => {
                    log::warn!("could not save node view preference: {error}");
                    ui.set_action_feedback(fail.into());
                }
            },
            PageIntent::ChangeNodeProtocol(id) => self.nodes.borrow_mut().set_protocol_filter(id),
            PageIntent::ChangeNodeListSort(id) => {
                let Some(sort) = NodeListSort::from_id(&id) else {
                    return;
                };
                let mut nodes = self.nodes.borrow_mut();
                // Only the desktop page shares latency ordering with Home and the tray.
                #[cfg(desktop)]
                if let Err(error) =
                    nodes.change_sort(&reader, matches!(sort, NodeListSort::Latency))
                {
                    log::warn!("could not save node sort preference: {error}");
                    ui.set_action_feedback(fail.into());
                    return;
                }
                nodes.set_list_sort(sort);
            }
            PageIntent::ChangeNodeSort(by_latency) => {
                if let Err(error) = self.nodes.borrow_mut().change_sort(&reader, by_latency) {
                    log::warn!("could not save node sort preference: {error}");
                    ui.set_action_feedback(fail.into());
                }
            }
            PageIntent::ChangeConnectionActivityScope(scope) => {
                self.activity.borrow_mut().set_scope(scope);
                ui.set_connection_activity_scope(scope);
            }
            PageIntent::SearchConnectionActivity(value) => {
                self.activity.borrow_mut().set_search(&value);
            }
            PageIntent::ToggleConnectionActivityPause => {
                let paused = !ui.get_connection_activity_paused();
                let accepted = self.activity.borrow_mut().set_paused(paused, &reader);
                ui.set_connection_activity_paused(accepted);
            }
            PageIntent::FilterHomeRule(key) => {
                let accepted = self.activity.borrow_mut().filter_home_rule(ui, &key);
                if accepted {
                    ui.set_page(ApplicationPage::Connections);
                }
            }
            PageIntent::CloseConnection(id) => {
                let write = self.activity.borrow_mut().begin_single_close(&reader, &id);
                match write {
                    Some(write) => self.write_activity(ui, write, lang),
                    None => ui.set_action_feedback(fail.into()),
                }
            }
            PageIntent::Activity(intent) => {
                let write = self.activity.borrow_mut().apply_intent(ui, &reader, intent);
                match write {
                    Ok(Some(super::activity::ActivityWrite::OpenRuleDraft(seed))) => {
                        if super::activity::open_rule_draft(ui, &reader, seed).is_err() {
                            ui.set_action_feedback(fail.into());
                        }
                    }
                    Ok(Some(super::activity::ActivityWrite::ChangeRule(rule))) => {
                        self.begin_routing_write(ui, RoutingWrite::Activity(rule), lang);
                    }
                    Ok(Some(super::activity::ActivityWrite::QuickRule(quick))) => {
                        self.begin_routing_write(ui, RoutingWrite::Home(*quick), lang);
                    }
                    Ok(Some(super::activity::ActivityWrite::Export(kind))) => {
                        ui.set_activity_export_enabled(false);
                        let visit = ui.get_activity_paging().visit;
                        let owner = self.owner.clone();
                        #[cfg(target_os = "ios")]
                        let attachment = crate::slint_ios::active_attachment();
                        self.executor.spawn(async move {
                            let result = super::activity::export(
                                &owner,
                                kind,
                                #[cfg(target_os = "ios")]
                                attachment,
                            )
                            .await;
                            let _ = weak.upgrade_in_event_loop(move |ui| {
                                ui.set_activity_export_enabled(true);
                                if ui.get_page() != ApplicationPage::Logs
                                    || ui.get_activity_paging().visit != visit
                                    || ui.get_privacy_covered()
                                {
                                    return;
                                }
                                let diagnostic = kind
                                    == crate::commands::misc::ActivityLogExportKind::Diagnostic;
                                use super::activity::ActivityExportOutcome;
                                let saved = matches!(result, Ok(ActivityExportOutcome::Saved));
                                let (section, key) = match (result, diagnostic) {
                                    (Ok(ActivityExportOutcome::Cancelled), _) => return,
                                    (Ok(ActivityExportOutcome::Saved), true) => {
                                        ("logs", "exportDiagDone")
                                    }
                                    (Ok(ActivityExportOutcome::Saved), false) => {
                                        ("logs", "exportDone")
                                    }
                                    #[cfg(all(target_os = "android", debug_assertions))]
                                    (Ok(ActivityExportOutcome::Shared), _) => {
                                        ("mobileActions", "shareOpened")
                                    }
                                    (Err(_), true) => ("logs", "exportDiagFailed"),
                                    (Err(_), false) => ("logs", "exportFailed"),
                                };
                                action_result(&ui, saved, words(lang, section, key));
                            });
                        });
                    }
                    Ok(Some(operation)) => self.write_activity(ui, operation, lang),
                    Ok(None) => {}
                    Err(message) => ui.set_action_feedback(message.into()),
                }
            }
            PageIntent::EditRoutingRule { section, id } => {
                if !ui.get_routing_edit_busy()
                    && routing::begin_rule_edit(ui, &reader, section, &id).is_err()
                {
                    ui.set_action_feedback(fail.into());
                }
            }
            PageIntent::EditRoutingEntity { kind, id } => {
                if !ui.get_routing_edit_busy() {
                    if let Err(reason) = routing::begin_entity_edit(ui, &reader, kind, &id) {
                        let message = if reason == "CONFIG_WRITE_PENDING" {
                            words(lang, "home", "stagedOnlyHint")
                        } else {
                            fail
                        };
                        ui.set_action_feedback(message.into());
                    }
                }
            }
            PageIntent::SaveRoutingEntity(edit)
                if edit.identity.kind == RoutingEntityKind::TrafficMode =>
            {
                let page = ui.get_page();
                if ui.get_traffic_mode_writes_enabled()
                    && matches!(page, ApplicationPage::Home | ApplicationPage::Routing)
                {
                    self.begin_routing_write(
                        ui,
                        RoutingWrite::Editor(page, PageIntent::SaveRoutingEntity(edit)),
                        lang,
                    );
                }
            }
            PageIntent::SaveRoutingEntity(edit)
                if edit.identity.kind
                    == polaris_slint_desktop_surface::RoutingEntityKind::Resource =>
            {
                if let Err(code) =
                    routing::save_resource_with_progress(ui, &self.owner, &self.executor, edit)
                {
                    ui.set_action_feedback(edit_feedback(lang, Err(code)).into());
                }
            }
            intent @ (PageIntent::SaveRoutingRule(_)
            | PageIntent::DeleteRoutingRule(..)
            | PageIntent::MoveRoutingRule { .. }
            | PageIntent::SaveRoutingEntity(_)
            | PageIntent::DeleteRoutingEntity(_)
            | PageIntent::ToggleRouting { .. }) => {
                self.begin_routing_write(
                    ui,
                    RoutingWrite::Editor(ApplicationPage::Routing, intent),
                    lang,
                );
            }
            #[cfg(desktop)]
            PageIntent::CopyDashboardConnection => {
                let message = match self.extras.dashboard.copy_to_clipboard() {
                    Ok(true) => words(lang, "connections", "copied"),
                    Ok(false) => network_text(lang, "dashboardNotRunning"),
                    Err(_) => words(lang, "connections", "copyFailed"),
                };
                ui.set_action_feedback(message.into());
            }
            #[cfg(desktop)]
            PageIntent::RefreshDashboardAssets => {
                if ui.get_dashboard_assets_refreshing() {
                    return;
                }
                ui.set_dashboard_assets_refreshing(true);
                let dashboard = self.extras.dashboard.clone();
                self.executor.spawn_blocking(move || {
                    let result = dashboard.refresh_assets();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_dashboard_assets_refreshing(false);
                        if ui.get_page() == ApplicationPage::Settings && !ui.get_privacy_covered() {
                            let key = if result.is_ok() {
                                "refreshDashboardDone"
                            } else {
                                "refreshDashboardFail"
                            };
                            ui.set_action_feedback(network_text(lang, key).into());
                        }
                    });
                });
            }
            #[cfg(desktop)]
            PageIntent::OpenDashboard => {
                let feedback = match self.extras.dashboard.open() {
                    Ok(true) => "",
                    Ok(false) => network_text(lang, "dashboardNotRunning"),
                    Err(reason) => {
                        log::warn!("native Dashboard did not open: {reason}");
                        network_text(lang, "openDashboardFail")
                    }
                };
                ui.set_action_feedback(feedback.into());
            }
            #[cfg(desktop)]
            PageIntent::CheckForUpdate => {
                if !ui.get_update_check_enabled() {
                    return;
                }
                let channel = ui.get_desktop_preferences().channel;
                ui.set_update_check_enabled(false);
                let popup = self.extras.popup.clone();
                ui.set_update(PageData {
                    status: PageStatus::Loading,
                    ..Default::default()
                });
                self.executor.spawn(async move {
                    let result = popup.check_for_update(Some(channel == 1)).await;
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_update_check_enabled(true);
                        let text = match result {
                            _ if ui.get_desktop_preferences().channel != channel => String::new(),
                            Ok(crate::tray::TrayUpdateCheckReceipt::NoUpdate) => {
                                i18n::t(lang, i18n::key::TRAY_NO_UPDATE_AVAILABLE)
                            }
                            Ok(crate::tray::TrayUpdateCheckReceipt::PopupPresented) => {
                                String::new()
                            }
                            Err(_) => fail.to_owned(),
                        };
                        ui.set_update(PageData {
                            status: PageStatus::Ready,
                            empty: text.into(),
                            ..Default::default()
                        });
                    });
                });
            }
            PageIntent::RoutingPicker(action) => {
                if let Err(code) = routing::handle_picker(
                    ui,
                    &self.owner,
                    &self.executor,
                    &self.icon_thumbnails,
                    action,
                ) {
                    ui.set_action_feedback(edit_feedback(lang, Err(code)).into());
                }
            }
            PageIntent::RefreshRuleResource {
                id,
                saved_revision,
                saved_version,
            } => {
                if let Err(code) = routing::refresh_one(
                    ui,
                    &self.owner,
                    &self.executor,
                    id,
                    saved_revision,
                    saved_version,
                ) {
                    ui.set_action_feedback(edit_feedback(lang, Err(code)).into());
                }
            }
            intent @ (PageIntent::SelectNode(_) | PageIntent::SelectHomeNode(_)) => {
                let from_home = matches!(intent, PageIntent::SelectHomeNode(_));
                let (PageIntent::SelectNode(id) | PageIntent::SelectHomeNode(id)) = intent else {
                    unreachable!();
                };
                if from_home {
                    let controls = ui.get_home_node_controls();
                    let selectable = home_picker()
                        && !controls.ios_read_only
                        && !controls.auto_selection_busy
                        && controls.choices.iter().any(|row| {
                            !row.group_heading
                                && !row.auto_choice
                                && row.id.as_str() == id
                                && row.invalid_reason.is_empty()
                        });
                    if !selectable {
                        return;
                    }
                    ui.set_home_picker_open(false);
                }
                let name = self.nodes.borrow().selection_name(&id, lang);
                let owner = self.owner.clone();
                let services = self.services.clone();
                let revision = self.nodes.borrow().revision;
                let request = self.node_selection_request.clone();
                let ticket = request.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                self.executor.spawn(async move {
                    let result = Box::pin(actions::select_node(&owner, &id, revision)).await;
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if ui.get_privacy_covered() || request.load(Ordering::Acquire) != ticket {
                            return;
                        }
                        let applied = matches!(&result, Ok(receipt) if matches!(receipt.status(), ServerSwitchStatus::Applied));
                        let message = match result {
                            Ok(receipt) => {
                                if let Some(intent) = receipt.pending_reconciliation_intent() {
                                    #[cfg(desktop)]
                                    if !services.accepts_renderer_pending(&owner, intent) {
                                        return;
                                    }
                                    #[cfg(mobile)]
                                    {
                                        services.mobile_selection_feedback(
                                            owner.proxy().core_generation(),
                                            intent,
                                            Some(name),
                                        );
                                        return;
                                    }
                                }
                                node_selection_feedback(lang, receipt.status(), &name)
                            }
                            Err(error) => Some(page_action_error(lang, error)),
                        };
                        if let Some(message) = message {
                            action_result(&ui, applied, message);
                        }
                    });
                });
            }
            other => {
                let owner = self.owner.clone();
                self.executor.spawn(async move {
                    let result = submit(&runtime(&owner), other, lang).await;
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if ui.get_privacy_covered() {
                            return;
                        }
                        ui.set_action_feedback(result.into());
                    });
                });
            }
        }
        self.refresh(ui, false);
    }
}

pub(super) fn action_result(
    ui: &Dashboard,
    completed: bool,
    message: impl Into<slint::SharedString>,
) {
    if completed {
        ui.invoke_show_toast(message.into());
    } else {
        ui.set_action_feedback(message.into());
    }
}

pub(super) fn node_selection_feedback(
    lang: Lang,
    status: ServerSwitchStatus,
    name: &str,
) -> Option<String> {
    let key = match status {
        ServerSwitchStatus::Applied => "switchedToast",
        ServerSwitchStatus::Pending => "switchPending",
        ServerSwitchStatus::Deferred => "switchRequiresApply",
        ServerSwitchStatus::Unconfirmed => "switchUnconfirmed",
        ServerSwitchStatus::Rejected => "switchError",
        ServerSwitchStatus::NotRunning | ServerSwitchStatus::Superseded => return None,
    };
    Some(words(lang, "home", key).replace("{{node}}", name))
}

fn page_action_error(lang: Lang, error: actions::PageActionError) -> String {
    #[cfg(target_os = "ios")]
    if let Some(message) = crate::slint_ios::vpn_start_permission_text(lang, error.code.as_deref())
    {
        return message.to_owned();
    }
    if cfg!(target_os = "android")
        && error.code.as_deref() == Some(crate::runtime::proxy::code::VPN_PERMISSION_DENIED)
    {
        return words(lang, "errors", "vpnPermissionDenied").to_owned();
    }
    error.to_string()
}

async fn submit(owner: &AppRuntime, intent: PageIntent, lang: Lang) -> String {
    match Box::pin(actions::dispatch(owner, intent)).await {
        Err(error) => page_action_error(lang, error),
        Ok(PageActionReceipt::Pending(receipt)) if receipt.durability_pending() => {
            words(lang, "home", "pendingHotDurabilityPending").into()
        }
        Ok(PageActionReceipt::Pending(receipt)) if !receipt.ok => {
            words(lang, "home", "pendingBarConfigOnly").into()
        }
        Ok(_) => String::new(),
    }
}

#[cfg(desktop)]
fn network_text(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["settings"]["network"][key]
        .as_str()
        .unwrap_or_default()
}

async fn write_routing(owner: &AppRuntime, action: PageIntent) -> routing::WriteResult {
    match action {
        PageIntent::SaveRoutingRule(edit) => routing::save_rule(owner, edit).await,
        PageIntent::DeleteRoutingRule(identity, stage) => {
            routing::delete_rule(owner, identity, stage).await
        }
        PageIntent::MoveRoutingRule {
            identity,
            delta,
            staged_revision,
        } => routing::move_rule(owner, identity, delta, staged_revision).await,
        PageIntent::SaveRoutingEntity(edit) => routing::save_entity(owner, edit).await,
        PageIntent::DeleteRoutingEntity(identity) => routing::delete_entity(owner, identity).await,
        PageIntent::ToggleRouting {
            section,
            id,
            expected_enabled,
            saved_revision,
            saved_version,
        } => {
            routing::toggle(
                owner,
                section,
                &id,
                expected_enabled,
                saved_revision,
                &saved_version,
            )
            .await
        }
        _ => Err("RULE_INVALID"),
    }
}

pub(super) fn edit_feedback(
    lang: Lang,
    result: Result<Option<HotConfigEditOutcome>, &str>,
) -> &'static str {
    use HotConfigEditOutcome::*;
    let pending = words(lang, "home", "pendingBarConfigOnly");
    match result {
        Ok(Some(Saved { runtime_apply, .. })) => match runtime_apply.as_deref() {
            Some(receipt) if receipt.durability_pending() => {
                words(lang, "home", "pendingHotDurabilityPending")
            }
            Some(receipt) if !receipt.ok || receipt.pending_apply => pending,
            _ => "",
        },
        Ok(None) => "",
        Ok(Some(NeedsManual(_))) => words(lang, "home", "stagedOnlyHint"),
        Ok(Some(BlockedByPending)) | Err("CONFIG_WRITE_PENDING") => pending,
        Err("RULE_NAME_REQUIRED" | "ROUTING_NAME_REQUIRED") => words(lang, "rules", "errName"),
        Err("RULE_CHECK_UNAVAILABLE") => words(lang, "rules", "syntaxUnavailable"),
        Err("RULE_DHCP_UNAVAILABLE") => locale_catalog(lang)["mobileRules"]["networkProfile"]
            ["reasonDhcpNoPermission"]
            .as_str()
            .unwrap_or_default(),
        Err("RESOURCE_LIFECYCLE_BUSY") => words(lang, "resources", "repairBuiltinBusy"),
        Err("BUILTIN_RULE_REPAIR_SYSTEM_VPN_ACTIVE") => {
            words(lang, "resources", "repairBuiltinSystemVpnActive")
        }
        Err("RULE_RESOURCE_REPAIR_UNCONFIRMED") => {
            words(lang, "resources", "repairBuiltinUnconfirmed")
        }
        Err("RULE_RESOURCE_REPAIR_FAILED") => words(lang, "resources", "resetBuiltinFailed"),
        Err("RULE_INVALID") => words(lang, "rules", "errInvalidRule"),
        Err("RULE_PLACEMENT_STALE") => locale_catalog(lang)["rules"]["placement"]["stale"]
            .as_str()
            .unwrap_or_default(),
        Err("APP_ICON_URL_INVALID") => words(lang, "resources", "urlDlgErrUrlInvalid"),
        Err("RULE_CONDITIONS_REQUIRED" | "APP_CONDITIONS_REQUIRED") => {
            words(lang, "rules", "errNoCond")
        }
        Err("RULE_INCOMPLETE_AND") => words(lang, "rules", "errIncompleteAnd"),
        Err("RULE_APP_CONDITION_REQUIRED") => words(lang, "mobileRules", "appConditionRequired"),
        Err("RULE_RESOURCE_REFERENCE_REQUIRED") => locale_catalog(lang)["rules"]["typeHints"]
            ["ruleSet"]
            .as_str()
            .unwrap_or_default(),
        Err("ROUTING_SSID_INVALID") => locale_catalog(lang)["rules"]["networkProfile"]["errSsid"]
            .as_str()
            .unwrap_or_default(),
        _ => words(lang, "common", "saveFailed"),
    }
}

struct NodeMeasurementRequest {
    result: tokio::sync::oneshot::Receiver<
        Result<actions::ManualMeasurementReceipt, actions::PageActionError>,
    >,
    progress: tokio::sync::watch::Receiver<actions::MeasurementProgress>,
    requested: Vec<String>,
    recovery: bool,
}

enum RoutingWrite {
    Editor(ApplicationPage, PageIntent),
    Home(super::activity::HomeQuickRule),
    Activity(super::activity::ConnectionRuleWrite),
}

#[cfg(target_os = "android")]
fn android_direct_check_generation(
    ui: &Dashboard,
    status: &crate::runtime::proxy::ProxyStatus,
    home: &super::mobile_home::MobileHome,
) -> Option<u64> {
    (ui.get_home_context_active() && android_system_idle(status, home))
        .then_some(status.main_generation)
}

#[cfg(target_os = "android")]
fn android_system_idle(
    status: &crate::runtime::proxy::ProxyStatus,
    home: &super::mobile_home::MobileHome,
) -> bool {
    home.android_system_observation()
        .and_then(|observation| observation.phase_for(status))
        == Some(None)
}

struct NetworkRequest {
    id: String,
    #[cfg(target_os = "android")]
    direct_generation: Option<u64>,
    read: tokio::sync::oneshot::Receiver<
        Result<
            crate::commands::manual_network::ManualCheckResponse,
            crate::commands::manual_network::ManualCheckFailure,
        >,
    >,
}

impl Drop for View {
    fn drop(&mut self) {
        crate::logging::memory::invalidate();
        if let Some(request) = self.network_check.take() {
            self.services.cancel_manual_network_check(&request.id);
        }
    }
}
