//! Dashboard auth sheets are scoped to a selected Core and endpoint.

use polaris_singbox_grpc::daemon;
use polaris_slint_desktop_surface::{
    VpnAuthAction as SharedAction, VpnAuthInputKind as SharedKind, VpnAuthModel as SharedModel,
};
use polaris_slint_desktop_update_window::{VpnAuthField, VpnAuthInputKind, VpnAuthModel};
use slint::{Model, ModelRc, VecModel};

use crate::{
    commands::vpn::VpnAuthReply,
    i18n::Lang,
    runtime::vpn_status::{OpenConnectAuthChallenge, OpenVpnChallenge},
    slint_host::{browser_url, AuthQr, DashboardVpnForm},
};

use polaris_slint_desktop_update_window::{SingBoxDashboard, VpnAuthAction};
use slint::ComponentHandle;
use std::sync::{Arc, Mutex};

use super::super::{
    endpoints::Endpoint, presented, remote_client, tools, unlocked_stamp, words, ActivityView,
    ConnectionAuthority, DashboardHost, DashboardSource, Presentation,
};
use super::Client;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::slint_extras::dashboard) enum Challenge {
    OpenConnect(OpenConnectAuthChallenge),
    OpenVpn(OpenVpnChallenge),
    Tailscale(reqwest::Url),
}

impl Challenge {
    pub(in crate::slint_extras::dashboard) fn openconnect(
        challenge: &OpenConnectAuthChallenge,
    ) -> Option<Self> {
        (challenge.kind == "form" && !challenge.id.is_empty())
            .then(|| Self::OpenConnect(challenge.clone()))
    }

    pub(in crate::slint_extras::dashboard) fn openvpn(
        challenge: &OpenVpnChallenge,
    ) -> Option<Self> {
        (matches!(
            challenge.kind.as_str(),
            "credentials" | "secret" | "open-url"
        ) && !challenge.id.is_empty())
        .then(|| Self::OpenVpn(challenge.clone()))
    }

    pub(in crate::slint_extras::dashboard) fn tailscale(address: &str) -> Option<Self> {
        browser_url(address.trim()).map(Self::Tailscale)
    }

    pub(in crate::slint_extras::dashboard) fn same_presentation(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::OpenConnect(a), Self::OpenConnect(b)) => {
                a.id == b.id
                    && a.fields
                        .iter()
                        .map(|field| &field.submission_key)
                        .eq(b.fields.iter().map(|field| &field.submission_key))
            }
            (Self::OpenVpn(a), Self::OpenVpn(b)) => {
                a.id == b.id && a.kind == b.kind && a.url == b.url
            }
            (Self::Tailscale(a), Self::Tailscale(b)) => a == b,
            _ => false,
        }
    }

    fn form(&self) -> Option<Form> {
        match self {
            Self::OpenConnect(challenge) => DashboardVpnForm::openconnect(challenge.clone())
                .map(Box::new)
                .map(Form::Vpn),
            Self::OpenVpn(challenge) => DashboardVpnForm::openvpn(challenge.clone())
                .map(Box::new)
                .map(Form::Vpn),
            Self::Tailscale(_) => Some(Form::Tailnet(AuthQr::default())),
        }
    }

    async fn current(&self, client: &Client, tag: &str) -> bool {
        match self {
            Self::OpenConnect(expected) => client
                .first::<daemon::OpenConnectStatusUpdate>(
                    "SubscribeOpenConnectStatus",
                    daemon::Empty {},
                )
                .await
                .is_ok_and(|update| {
                    update.endpoints.into_iter().any(|endpoint| {
                        endpoint.endpoint_tag == tag
                            && endpoint.auth_challenge.is_some_and(|challenge| {
                                matches_openconnect_form(expected, &challenge)
                            })
                    })
                }),
            Self::OpenVpn(expected) => client
                .first::<daemon::OpenVpnStatusUpdate>("SubscribeOpenVPNStatus", daemon::Empty {})
                .await
                .is_ok_and(|update| {
                    update.endpoints.into_iter().any(|endpoint| {
                        endpoint.endpoint_tag == tag
                            && endpoint.challenge.is_some_and(|challenge| {
                                challenge.id == expected.id
                                    && challenge.kind == expected.kind
                                    && (expected.kind != "open-url"
                                        || expected.url.as_deref() == Some(challenge.url.as_str()))
                            })
                    })
                }),
            Self::Tailscale(expected) => client
                .first::<daemon::TailscaleStatusUpdate>(
                    "SubscribeTailscaleStatus",
                    daemon::Empty {},
                )
                .await
                .is_ok_and(|update| tailscale_url_is_current(&update, tag, expected)),
        }
    }
}

fn tailscale_url_is_current(
    update: &daemon::TailscaleStatusUpdate,
    tag: &str,
    expected: &reqwest::Url,
) -> bool {
    update.endpoints.iter().any(|endpoint| {
        endpoint.endpoint_tag == tag
            && browser_url(endpoint.auth_url.trim()).as_ref() == Some(expected)
    })
}

fn matches_openconnect_form(
    expected: &OpenConnectAuthChallenge,
    actual: &daemon::OpenConnectAuthChallenge,
) -> bool {
    let Some(daemon::open_connect_auth_challenge::Challenge::Form(form)) = &actual.challenge else {
        return false;
    };
    actual.id == expected.id
        && form.fields.len() == expected.fields.len()
        && form
            .fields
            .iter()
            .zip(&expected.fields)
            .all(|(actual, expected)| {
                actual.submission_key == expected.submission_key
                    && actual.kind == expected.kind
                    && actual
                        .options
                        .iter()
                        .map(|option| &option.value)
                        .eq(expected.options.iter().map(|option| &option.value))
            })
}

pub(in crate::slint_extras::dashboard) struct Auth {
    pub(in crate::slint_extras::dashboard) authority: ConnectionAuthority,
    pub(in crate::slint_extras::dashboard) lifetime: Presentation,
    pub(in crate::slint_extras::dashboard) ticket: String,
    pub(in crate::slint_extras::dashboard) endpoint_key: String,
    pub(in crate::slint_extras::dashboard) endpoint_tag: String,
    pub(in crate::slint_extras::dashboard) challenge: Challenge,
    form: Form,
    pending: Option<SharedAction>,
    failed: bool,
}

enum Form {
    Vpn(Box<DashboardVpnForm>),
    Tailnet(AuthQr),
}

impl Auth {
    pub(in crate::slint_extras::dashboard) fn new(
        authority: ConnectionAuthority,
        ticket: String,
        endpoint_key: String,
        endpoint_tag: String,
        challenge: Challenge,
    ) -> Option<Self> {
        let form = challenge.form()?;
        Some(Self {
            authority,
            lifetime: Presentation::new(),
            ticket,
            endpoint_key,
            endpoint_tag,
            challenge,
            form,
            pending: None,
            failed: false,
        })
    }

    pub(in crate::slint_extras::dashboard) fn can_cancel(&self) -> bool {
        self.pending.is_none()
    }

    fn local_tailnet_is_current(&self, runtime: &crate::runtime::AppRuntime) -> bool {
        let (DashboardSource::Local { port, .. }, Challenge::Tailscale(expected)) =
            (&self.authority.source, &self.challenge)
        else {
            return false;
        };
        let Some(id) = self.endpoint_key.strip_prefix("tailscale/") else {
            return false;
        };
        let proxy = runtime.proxy();
        self.authority.source.is_current(proxy)
            && proxy
                .management_target_for(id)
                .is_some_and(|(active_port, _, tag)| {
                    active_port == *port && tag == self.endpoint_tag
                })
            && runtime
                .mesh()
                .project_dashboard_endpoints(|statuses, _, _| {
                    statuses.iter().any(|status| {
                        status.server_id == id
                            && status.auth_url.as_deref().and_then(browser_url).as_ref()
                                == Some(expected)
                    })
                })
            && self.authority.source.is_current(proxy)
    }

    pub(in crate::slint_extras::dashboard) fn edit(&mut self, field: i32, value: String) {
        if let Form::Vpn(form) = &mut self.form {
            if self.pending.is_none() {
                form.edit(field, value);
            }
        }
    }

    fn qr_action(&mut self, action: SharedAction) -> bool {
        if !self.can_cancel() {
            return false;
        }
        match (&mut self.form, &self.challenge) {
            (Form::Vpn(form), _) => form.qr_action(action),
            (Form::Tailnet(qr), Challenge::Tailscale(address)) => {
                qr.apply(address, action);
                true
            }
            _ => false,
        }
    }

    pub(in crate::slint_extras::dashboard) fn operation(
        &mut self,
        browser: bool,
    ) -> Option<Operation> {
        if self.pending.is_some() {
            return None;
        }
        let (operation, pending) = if browser {
            let address = match (&self.form, &self.challenge) {
                (Form::Vpn(form), _) => form.browser()?,
                (Form::Tailnet(_), Challenge::Tailscale(address)) => address,
                _ => return None,
            };
            (Operation::Browser(address.clone()), SharedAction::Browser)
        } else if let Form::Vpn(form) = &self.form {
            (Operation::Reply(form.reply()?), SharedAction::Submit)
        } else {
            return None;
        };
        self.pending = Some(pending);
        self.failed = false;
        Some(operation)
    }

    pub(in crate::slint_extras::dashboard) fn finish(&mut self, success: bool) {
        self.pending = None;
        self.failed = !success;
    }

    pub(in crate::slint_extras::dashboard) fn render(&self, lang: Lang) -> VpnAuthModel {
        let model = match &self.form {
            Form::Vpn(form) => form.model(
                &self.ticket,
                &self.endpoint_tag,
                self.failed,
                self.pending,
                lang,
            ),
            Form::Tailnet(qr) => {
                let mut model = SharedModel {
                    ticket: self.ticket.as_str().into(),
                    title: if self.endpoint_tag.is_empty() {
                        "Tailscale".into()
                    } else {
                        format!("Tailscale · {}", self.endpoint_tag).into()
                    },
                    browser: words(lang, "vpnAuth", "openBrowser").into(),
                    cancel: words(lang, "common", "close").into(),
                    busy: self.pending.is_some(),
                    ..SharedModel::default()
                };
                if self.failed {
                    model.feedback = words(lang, "dashboardEndpoints", "authUnavailable").into();
                }
                qr.project(&mut model, lang);
                model
            }
        };
        let fields = model
            .fields
            .iter()
            .map(|field| VpnAuthField {
                label: field.label,
                value: field.value,
                kind: match field.kind {
                    SharedKind::Text => VpnAuthInputKind::Text,
                    SharedKind::Secret => VpnAuthInputKind::Secret,
                    SharedKind::Lines => VpnAuthInputKind::Lines,
                    SharedKind::Choice => VpnAuthInputKind::Choice,
                },
                options: field.options,
                option_values: field.option_values,
                selected: field.selected,
            })
            .collect::<Vec<_>>();
        VpnAuthModel {
            ticket: model.ticket,
            title: model.title,
            banner: model.banner,
            message: model.message,
            help: model.help,
            feedback: model.feedback,
            fields: ModelRc::new(VecModel::from(fields)),
            can_submit: model.can_submit,
            can_cancel: self.can_cancel(),
            busy: model.busy,
            cancel: model.cancel,
            submit: model.submit,
            browser: model.browser,
            qr_action: model.qr_action,
            qr_copy: model.qr_copy,
            qr_label: model.qr_label,
            qr_image: model.qr_image,
            qr_visible: model.qr_visible,
            qr_feedback: model.qr_feedback,
        }
    }
}

impl Drop for Auth {
    fn drop(&mut self) {
        self.lifetime.revoke();
    }
}

pub(in crate::slint_extras::dashboard) enum Operation {
    Browser(reqwest::Url),
    Reply(VpnAuthReply),
}

impl Operation {
    pub(in crate::slint_extras::dashboard) async fn run(
        self,
        client: &Client,
        endpoint_tag: String,
        challenge: &Challenge,
        admitted: impl Fn() -> bool,
    ) -> bool {
        if !admitted() || !challenge.current(client, &endpoint_tag).await || !admitted() {
            return false;
        }
        match (self, challenge) {
            (
                Self::Reply(VpnAuthReply::OpenConnectForm(values)),
                Challenge::OpenConnect(challenge),
            ) => client
                .acknowledge(
                    "SubmitOpenConnectAuthResponse",
                    daemon::OpenConnectAuthResponseSubmission {
                        endpoint_tag,
                        challenge_id: challenge.id.clone(),
                        response: Some(
                            daemon::open_connect_auth_response_submission::Response::Form(
                                daemon::OpenConnectAuthFormResponse { values },
                            ),
                        ),
                    },
                )
                .await
                .is_ok(),
            (
                Self::Reply(VpnAuthReply::OpenVpn {
                    username,
                    password,
                    secret,
                }),
                Challenge::OpenVpn(challenge),
            ) => {
                let (username, password) = if challenge.kind == "credentials" {
                    (username, password)
                } else {
                    Default::default()
                };
                client
                    .acknowledge(
                        "SubmitOpenVPNChallengeResponse",
                        daemon::OpenVpnChallengeSubmission {
                            endpoint_tag,
                            challenge_id: challenge.id.clone(),
                            username,
                            password,
                            secret,
                        },
                    )
                    .await
                    .is_ok()
            }
            (Self::Browser(url), Challenge::OpenVpn(challenge)) if challenge.kind == "open-url" => {
                open::that_detached(url.as_str()).is_ok()
            }
            (Self::Browser(url), Challenge::Tailscale(expected)) if &url == expected => {
                open::that_detached(url.as_str()).is_ok()
            }
            _ => false,
        }
    }
}

impl DashboardHost {
    pub(in crate::slint_extras::dashboard) fn bind_endpoint_auth(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        window.on_vpn_auth_edited({
            let weak = window.as_weak();
            let activity = activity.clone();
            move |ticket, field, value| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                let Some(auth) = view
                    .endpoint_auth
                    .as_mut()
                    .filter(|form| form.ticket == ticket.as_str())
                else {
                    return;
                };
                if auth_available(&window, auth) {
                    auth.edit(field, value.to_string());
                }
            }
        });
        window.on_vpn_auth_requested({
            let weak = window.as_weak();
            let host = self.clone();
            let activity = activity.clone();
            move |ticket, action| {
                if let Some(window) = weak.upgrade() {
                    host.request_endpoint_auth(&window, &activity, ticket.as_str(), action);
                }
            }
        });
    }

    pub(in crate::slint_extras::dashboard) fn begin_endpoint_auth(
        &self,
        window: &SingBoxDashboard,
        activity: &Mutex<ActivityView>,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let selected = window.get_tool_endpoint();
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        if view.endpoint_auth.is_some() || view.tool_run.is_some() || window.get_action_pending() {
            return;
        }
        let Some(authority) = view.authority.clone() else {
            return;
        };
        if unlocked_stamp() != Some(authority.privacy) || !authority.presentation.is_current() {
            return;
        }
        let value = view.rendered.as_ref().and_then(|(_, _, reading)| {
            let endpoint = reading
                .endpoints
                .iter()
                .find(|endpoint| endpoint.key == selected.as_str())?;
            let challenge = endpoint.endpoint_auth.clone()?;
            Some((endpoint.key.clone(), endpoint.tag.clone(), challenge))
        });
        let Some((endpoint_key, endpoint_tag, challenge)) = value else {
            return;
        };
        if let DashboardSource::Remote(server) = &authority.source {
            if view
                .remote_handled
                .as_ref()
                .is_some_and(|(allowed_server, key, used)| {
                    allowed_server.ptr_eq(&Arc::downgrade(server))
                        && key == &endpoint_key
                        && used.same_presentation(&challenge)
                })
            {
                return;
            }
        }
        view.endpoint_auth_serial = view.endpoint_auth_serial.wrapping_add(1);
        let serial = view.endpoint_auth_serial.to_string();
        let Some(auth) = Auth::new(authority, serial, endpoint_key, endpoint_tag, challenge) else {
            window.set_endpoint_feedback(
                words(
                    self.panel_language(),
                    "dashboardEndpoints",
                    "authUnavailable",
                )
                .into(),
            );
            return;
        };
        if auth.authority.source.is_local() && !auth.local_tailnet_is_current(&runtime) {
            return;
        }
        window.set_vpn_auth(auth.render(self.panel_language()));
        view.endpoint_auth = Some(auth);
    }

    fn request_endpoint_auth(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        ticket: &str,
        action: VpnAuthAction,
    ) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
        let Some(auth) = view
            .endpoint_auth
            .as_mut()
            .filter(|auth| auth.ticket == ticket)
        else {
            return;
        };
        if !auth_available(window, auth) {
            return;
        }
        if action == VpnAuthAction::Cancel {
            if auth.can_cancel() {
                view.endpoint_auth = None;
                window.set_vpn_auth(VpnAuthModel::default());
            }
            return;
        }
        if auth.authority.source.is_local() && !auth.local_tailnet_is_current(&runtime) {
            view.endpoint_auth = None;
            window.set_vpn_auth(VpnAuthModel::default());
            return;
        }
        if matches!(action, VpnAuthAction::ToggleQr | VpnAuthAction::CopyAuthUrl) {
            let shared = match action {
                VpnAuthAction::ToggleQr => SharedAction::ToggleQr,
                _ => SharedAction::CopyAuthUrl,
            };
            if auth.qr_action(shared) {
                window.set_vpn_auth(auth.render(self.panel_language()));
            }
            return;
        }
        let browser = action == VpnAuthAction::Browser;
        let Some(operation) = auth.operation(browser) else {
            return;
        };
        let DashboardSource::Remote(server) = &auth.authority.source else {
            let opened = matches!(operation, Operation::Browser(url) if open::that_detached(url.as_str()).is_ok());
            auth.finish(opened);
            window.set_vpn_auth(auth.render(self.panel_language()));
            return;
        };
        let client = remote_client(&runtime, server);
        let server = Arc::downgrade(server);
        let authority = auth.authority.clone();
        let lifetime = auth.lifetime.clone();
        let challenge = auth.challenge.clone();
        let tag = auth.endpoint_tag.clone();
        let ticket = auth.ticket.clone();
        window.set_vpn_auth(auth.render(self.panel_language()));
        drop(view);

        let weak = window.as_weak();
        let activity = Arc::downgrade(activity);
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let scope = || {
                authority.presentation.is_current()
                    && lifetime.is_current()
                    && unlocked_stamp() == Some(authority.privacy)
            };
            let result = authority
                .presentation
                .while_current(lifetime.while_current(async {
                    let _operation = host.io.lock().await;
                    operation.run(&client, tag.clone(), &challenge, scope).await
                }))
                .await
                .flatten();
            let Some(success) = result else {
                return;
            };
            let _ = weak.upgrade_in_event_loop(move |window| {
                let Some(activity) = activity.upgrade() else {
                    return;
                };
                let mut view = activity.lock().unwrap_or_else(|error| error.into_inner());
                let Some(auth) = view
                    .endpoint_auth
                    .as_mut()
                    .filter(|auth| auth.ticket == ticket)
                else {
                    return;
                };
                if !auth_available(&window, auth) {
                    return;
                }
                if success && !browser {
                    view.remote_handled = Some((server, auth.endpoint_key.clone(), challenge));
                    view.endpoint_auth = None;
                    view.refresh_tool_outbounds = true;
                    window.set_vpn_auth(VpnAuthModel::default());
                    drop(view);
                    window.invoke_refresh();
                } else {
                    auth.finish(success);
                    window.set_vpn_auth(auth.render(host.panel_language()));
                }
            });
        }));
    }
}

impl ActivityView {
    pub(in crate::slint_extras::dashboard) fn suppress_submitted_remote_auth(
        &mut self,
        source: &DashboardSource,
        endpoints: &mut [Endpoint],
    ) {
        let (DashboardSource::Remote(server), Some((previous, key, submitted))) =
            (source, &self.remote_handled)
        else {
            return;
        };
        if !previous.ptr_eq(&Arc::downgrade(server)) {
            return;
        }
        let Some(endpoint) = endpoints.iter_mut().find(|endpoint| &endpoint.key == key) else {
            return;
        };
        if endpoint
            .endpoint_auth
            .as_ref()
            .is_some_and(|challenge| submitted.same_presentation(challenge))
        {
            endpoint.endpoint_auth = None;
        } else {
            self.remote_handled = None;
        }
    }
}

fn auth_available(window: &SingBoxDashboard, auth: &Auth) -> bool {
    window.get_page() == tools::PAGE
        && window.get_tool_type() == 2
        && window.get_tool_endpoint().as_str() == auth.endpoint_key
        && presented(window)
        && auth.lifetime.is_current()
        && auth.authority.presentation.is_current()
        && unlocked_stamp() == Some(auth.authority.privacy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_authorization_is_scoped_to_the_reported_endpoint_and_url() {
        let original = "https://login.example.test/confirm?session=first";
        let replacement = "https://login.example.test/confirm?session=other";
        let Challenge::Tailscale(expected) = Challenge::tailscale(original).unwrap() else {
            unreachable!()
        };
        assert!(Challenge::tailscale("https://name:token@login.example.test/").is_none());
        assert!(Challenge::tailscale("file:///private/state").is_none());
        assert!(!Challenge::tailscale(replacement)
            .unwrap()
            .same_presentation(&Challenge::Tailscale(expected.clone())));
        let mut update = daemon::TailscaleStatusUpdate {
            endpoints: vec![daemon::TailscaleEndpointStatus {
                endpoint_tag: "expected".into(),
                auth_url: original.into(),
                ..Default::default()
            }],
        };
        assert!(tailscale_url_is_current(&update, "expected", &expected));
        assert!(!tailscale_url_is_current(&update, "other", &expected));
        update.endpoints[0].auth_url = replacement.into();
        assert!(!tailscale_url_is_current(&update, "expected", &expected));
        update.endpoints[0].auth_url.clear();
        assert!(!tailscale_url_is_current(&update, "expected", &expected));
    }

    #[test]
    fn remote_openconnect_requires_the_reported_form_and_exact_fields() {
        let expected = OpenConnectAuthChallenge {
            id: "challenge".into(),
            kind: "form".into(),
            fields: vec![crate::runtime::vpn_status::OpenConnectFormField {
                name: "login".into(),
                submission_key: "username".into(),
                label: "Login".into(),
                kind: "text".into(),
                value: "".into(),
                options: Vec::new(),
            }],
            banner: None,
            message: None,
            error: None,
            browser: None,
        };
        let mut actual = daemon::OpenConnectAuthChallenge {
            id: "challenge".into(),
            challenge: Some(daemon::open_connect_auth_challenge::Challenge::Form(
                daemon::OpenConnectAuthForm {
                    fields: vec![daemon::OpenConnectAuthFormField {
                        submission_key: "username".into(),
                        kind: "text".into(),
                        ..Default::default()
                    }],
                },
            )),
            ..Default::default()
        };
        assert!(matches_openconnect_form(&expected, &actual));
        actual.id = "replacement".into();
        assert!(!matches_openconnect_form(&expected, &actual));
        actual.id = "challenge".into();
        let Some(daemon::open_connect_auth_challenge::Challenge::Form(form)) =
            &mut actual.challenge
        else {
            unreachable!()
        };
        form.fields[0].submission_key = "internal-other-field".into();
        assert!(!matches_openconnect_form(&expected, &actual));
        actual.challenge = Some(daemon::open_connect_auth_challenge::Challenge::Browser(
            Default::default(),
        ));
        assert!(!matches_openconnect_form(&expected, &actual));
    }
}
