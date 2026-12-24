//! Temporary server editor for the mounted native Dashboard.

use polaris_singbox_grpc::daemon;
use polaris_slint_desktop_update_window::{
    DashboardAboutLink, DashboardServer, DashboardServerLabels, SingBoxDashboard,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::sync::{Arc, Mutex};

use super as remote;
use super::super::{
    presented, unlocked, unlocked_stamp, words, words_nested, ActivityView, DashboardHost, Lang,
    Presentation, OVERVIEW_PAGE, SERVERS_PAGE,
};

impl DashboardHost {
    pub(in crate::slint_extras::dashboard) fn bind_servers(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        {
            let view = activity.lock().unwrap_or_else(|error| error.into_inner());
            Self::render_servers(window, &view.servers, self.panel_language());
        }
        window.on_about_link({
            let weak = window.as_weak();
            let host = self.clone();
            move |link| {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                if window.get_server_editor_id() != remote::CLOSED_EDITOR {
                    return;
                }
                let url = match link {
                    DashboardAboutLink::Documentation => "https://sing-box.sagernet.org",
                    DashboardAboutLink::SourceCode => {
                        "https://github.com/SagerNet/sing-box-dashboard"
                    }
                };
                let feedback = if open::that_detached(url).is_ok() {
                    ""
                } else {
                    words_nested(
                        host.panel_language(),
                        "settings",
                        "about",
                        "openExternalFail",
                    )
                };
                window.set_about_feedback(feedback.into());
            }
        });
        window.on_server_select({
            let weak = window.as_weak();
            let activity = activity.clone();
            let host = self.clone();
            move |id| {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                if !view.servers.select(id) {
                    return;
                }
                view.revoke_presentation();
                Self::render_servers(&window, &view.servers, host.panel_language());
                drop(view);
                window.set_page(OVERVIEW_PAGE);
                window.invoke_page_changed();
            }
        });
        window.on_server_edit({
            let weak = window.as_weak();
            let activity = activity.clone();
            move |id| {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                reset_server_probe(&window, &mut view);
                window.set_server_remove_id(0);
                window.set_server_secret("".into());
                if id > 0 {
                    let Some(server) = view.servers.get(id) else {
                        return;
                    };
                    window.set_server_name(server.name.as_str().into());
                    window.set_server_address(server.target.address().into());
                    let has_secret = server.target.has_secret();
                    window.set_server_has_secret(has_secret);
                    window.set_server_keep_secret(has_secret);
                } else {
                    window.set_server_name("".into());
                    window.set_server_address("".into());
                    window.set_server_has_secret(false);
                    window.set_server_keep_secret(false);
                }
                window.set_server_editor_id(id);
            }
        });
        window.on_server_draft_changed({
            let weak = window.as_weak();
            let activity = activity.clone();
            move || {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                reset_server_probe(
                    &window,
                    &mut activity.lock().unwrap_or_else(|error| error.into_inner()),
                );
                window.set_server_remove_id(0);
            }
        });
        window.on_server_save({
            let weak = window.as_weak();
            let activity = activity.clone();
            let host = self.clone();
            move || {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                reset_server_probe(&window, &mut view);
                let lang = host.panel_language();
                let id = window.get_server_editor_id();
                let target = match dashboard_server_draft(&view.servers, &window) {
                    Ok(target) => target,
                    Err(failure) => {
                        window.set_server_feedback(server_error(lang, failure).into());
                        return;
                    }
                };
                if view
                    .servers
                    .save(id, window.get_server_name().as_str(), target)
                {
                    view.revoke_presentation();
                    window.set_server_editor_id(remote::CLOSED_EDITOR);
                    window.set_server_secret("".into());
                    Self::render_servers(&window, &view.servers, lang);
                }
            }
        });
        window.on_server_delete({
            let weak = window.as_weak();
            let activity = activity.clone();
            let host = self.clone();
            move |id| {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                if window.get_server_editor_id() != id || window.get_server_remove_id() != id {
                    return;
                }
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                if view.servers.delete(id) {
                    reset_server_probe(&window, &mut view);
                    view.revoke_presentation();
                    window.set_server_editor_id(remote::CLOSED_EDITOR);
                    window.set_server_secret("".into());
                    Self::render_servers(&window, &view.servers, host.panel_language());
                }
            }
        });
        window.on_server_test({
            let weak = window.as_weak();
            let activity = activity.clone();
            let host = self.clone();
            move || {
                let Some(window) = weak.upgrade().filter(server_editor_page) else {
                    return;
                };
                host.test_server(&window, &activity);
            }
        });
    }

    fn test_server(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let Some(privacy) = unlocked_stamp() else {
            return;
        };
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        reset_server_probe(window, &mut view);
        let lang = self.panel_language();
        let target = match dashboard_server_draft(&view.servers, window) {
            Ok(target) => target,
            Err(failure) => {
                window.set_server_feedback(server_error(lang, failure).into());
                return;
            }
        };
        let probe = Presentation::new();
        view.server_probe = Some(probe.clone());
        drop(view);
        window.set_server_testing(true);
        window.set_server_feedback(words(lang, "dashboardServers", "checking").into());
        let weak = window.as_weak();
        let activity = Arc::downgrade(activity);
        let id = window.get_server_editor_id();
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let result = probe
                .while_current(target.first::<daemon::ServiceStatus>(
                    runtime.http().client(),
                    lang.code(),
                    "SubscribeServiceStatus",
                    daemon::Empty {},
                ))
                .await;
            let Some(result) = result else {
                return;
            };
            let _ = weak.upgrade_in_event_loop(move |window| {
                let Some(activity) = activity.upgrade() else {
                    return;
                };
                if !server_editor_page(&window)
                    || unlocked_stamp() != Some(privacy)
                    || window.get_server_editor_id() != id
                {
                    return;
                }
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                if !view
                    .server_probe
                    .as_ref()
                    .is_some_and(|current| current.same_as(&probe))
                {
                    return;
                }
                view.server_probe = None;
                window.set_server_testing(false);
                let lang = host.panel_language();
                let text = match result {
                    Ok(_) => words(lang, "dashboardServers", "available"),
                    Err(failure) => server_error(lang, failure),
                };
                window.set_server_feedback(text.into());
            });
        }));
    }

    pub(in crate::slint_extras::dashboard) fn render_servers(
        window: &SingBoxDashboard,
        servers: &remote::Servers,
        lang: Lang,
    ) {
        let text = |key| SharedString::from(words(lang, "dashboardServers", key));
        window.set_server_labels(DashboardServerLabels {
            title: text("title"),
            about: words_nested(lang, "settings", "nav", "about").into(),
            documentation: text("documentation"),
            source_code: text("sourceCode"),
            add: text("add"),
            r#use: text("use"),
            edit: words(lang, "common", "edit").into(),
            remove: words(lang, "common", "delete").into(),
            confirm_remove: text("confirmRemove"),
            name: text("name"),
            address: text("address"),
            secret: text("secret"),
            keep_secret: text("keepSecret"),
            save: words(lang, "common", "save").into(),
            cancel: words(lang, "common", "cancel").into(),
            test: text("test"),
        });
        let local = DashboardServer {
            id: remote::LOCAL_ID,
            name: text("local"),
            address: "".into(),
            active: servers.selected() == remote::LOCAL_ID,
        };
        window.set_active_server(
            servers
                .active()
                .map_or(local.name.clone(), |server| server.label().into()),
        );
        window.set_active_server_id(servers.selected());
        let entries = std::iter::once(local)
            .chain(servers.entries().iter().map(|server| DashboardServer {
                id: server.id,
                name: server.label().into(),
                address: if server.name.is_empty() {
                    "".into()
                } else {
                    server.target.address().into()
                },
                active: server.id == servers.selected(),
            }))
            .collect::<Vec<_>>();
        window.set_servers(ModelRc::new(VecModel::from(entries)));
    }
}

fn server_editor_page(window: &SingBoxDashboard) -> bool {
    window.get_page() == SERVERS_PAGE && presented(window) && unlocked()
}

fn reset_server_probe(window: &SingBoxDashboard, view: &mut ActivityView) {
    if let Some(probe) = view.server_probe.take() {
        probe.revoke();
    }
    window.set_server_testing(false);
    window.set_server_feedback("".into());
}

fn dashboard_server_draft(
    servers: &remote::Servers,
    window: &SingBoxDashboard,
) -> Result<remote::Target, remote::Error> {
    servers.draft_target(
        window.get_server_editor_id(),
        window.get_server_address().as_str(),
        window.get_server_secret().as_str(),
        window.get_server_keep_secret(),
    )
}

fn server_error(lang: Lang, error: remote::Error) -> &'static str {
    let key = match error {
        remote::Error::Address => "invalidAddress",
        remote::Error::Credential => "invalidSecret",
        remote::Error::Status(7 | 16) => "authFailed",
        remote::Error::Timeout => "timedOut",
        _ => "unavailable",
    };
    words(lang, "dashboardServers", key)
}
