//! Authentication presents the original Core cache. Page changes do not start a relay.
use std::{collections::HashSet, rc::Rc};

use polaris_singbox_grpc::daemon;
use polaris_slint_desktop_surface::{
    Dashboard, VpnAuthAction, VpnAuthField, VpnAuthInputKind, VpnAuthModel,
};
use reqwest::Url;
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{view::Owner, words};
use crate::{
    commands::vpn::{self, VpnAuthFailure, VpnAuthReply, VpnChallengeKey, VpnProtocol},
    i18n::{self, Lang},
    runtime::vpn_status::{OpenConnectAuthChallenge, OpenVpnChallenge, VpnStatusSnapshot},
};

#[derive(Default)]
pub(super) struct VpnAuthView {
    serial: u64,
    current: Option<Form>,
    pending: Option<Pending>,
    handled: HashSet<VpnChallengeKey>,
}

struct Pending {
    key: VpnChallengeKey,
    ticket: String,
    action: VpnAuthAction,
    result: oneshot::Receiver<Result<(), VpnAuthFailure>>,
}

struct Form {
    key: VpnChallengeKey,
    ticket: String,
    name: Option<String>,
    challenge: Challenge,
    fields: Vec<Field>,
    browser: Option<Url>,
    #[cfg(desktop)]
    qr: AuthQr,
    feedback: bool,
    edited: bool,
    lang: Lang,
}

enum Challenge {
    Connect(OpenConnectAuthChallenge),
    Vpn(OpenVpnChallenge),
}

impl Challenge {
    fn can_submit(&self) -> bool {
        match self {
            Self::Connect(challenge) => {
                challenge.kind == "form"
                    || (challenge.kind == "browser" && challenge.browser.is_some())
            }
            Self::Vpn(challenge) => !matches!(challenge.kind.as_str(), "message" | "open-url"),
        }
    }

    fn failed(&self) -> bool {
        match self {
            Self::Connect(challenge) => challenge.error.is_some(),
            Self::Vpn(challenge) => challenge.previous_error.is_some(),
        }
    }
}

enum FieldKey {
    Form(String),
    FinalUrl,
    Cookie(String),
    Header(String),
    Username,
    Password,
    Secret,
}

struct Field {
    key: FieldKey,
    label: Option<String>,
    value: String,
    kind: VpnAuthInputKind,
    options: Vec<(String, String)>,
}

impl Field {
    fn label(&self, lang: Lang) -> String {
        match &self.key {
            FieldKey::Form(..) => self.label.clone().unwrap_or_default(),
            FieldKey::FinalUrl => copy(lang, "finalURL").into(),
            FieldKey::Cookie(name) => format!("{} · {name}", copy(lang, "cookie")),
            FieldKey::Header(name) => format!("{} · {name}", copy(lang, "header")),
            FieldKey::Username => copy(lang, "username").into(),
            FieldKey::Password => copy(lang, "password").into(),
            FieldKey::Secret => self
                .label
                .clone()
                .unwrap_or_else(|| copy(lang, "secret").into()),
        }
    }

    fn plain(key: FieldKey, value: String, kind: VpnAuthInputKind) -> Self {
        Self {
            key,
            label: None,
            value,
            kind,
            options: Vec::new(),
        }
    }

    fn to_input(&self, lang: Lang) -> VpnAuthField {
        let selected = self
            .options
            .iter()
            .position(|(value, _)| value == &self.value);
        VpnAuthField {
            label: self.label(lang).into(),
            value: self.value.as_str().into(),
            kind: self.kind,
            options: rows(self.options.iter().map(|(_, label)| label.as_str().into())),
            option_values: rows(self.options.iter().map(|(value, _)| value.as_str().into())),
            selected: selected
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(-1),
        }
    }
}

fn fields_for(challenge: &Challenge) -> Vec<Field> {
    use VpnAuthInputKind::{Choice, Lines, Secret, Text};
    match challenge {
        Challenge::Connect(challenge) if challenge.kind == "form" => challenge
            .fields
            .iter()
            .map(|field| {
                let kind = if !field.options.is_empty() {
                    Choice
                } else if field.kind == "password" {
                    Secret
                } else {
                    Text
                };
                Field {
                    key: FieldKey::Form(field.submission_key.clone()),
                    label: Some(fallback(&field.label, &field.name).into()),
                    value: field.value.clone(),
                    kind,
                    options: field
                        .options
                        .iter()
                        .map(|choice| {
                            (
                                choice.value.clone(),
                                fallback(&choice.label, &choice.value).into(),
                            )
                        })
                        .collect(),
                }
            })
            .collect(),
        Challenge::Connect(challenge) if challenge.kind == "browser" => {
            let Some(browser) = &challenge.browser else {
                return Vec::new();
            };
            std::iter::once(Field::plain(
                FieldKey::FinalUrl,
                browser.final_url.clone().unwrap_or_default(),
                Text,
            ))
            .chain(
                browser.cookie_names.iter().map(|name| {
                    Field::plain(FieldKey::Cookie(name.clone()), String::new(), Secret)
                }),
            )
            .chain(
                browser
                    .header_names
                    .iter()
                    .map(|name| Field::plain(FieldKey::Header(name.clone()), String::new(), Lines)),
            )
            .collect()
        }
        Challenge::Vpn(challenge) if !matches!(challenge.kind.as_str(), "message" | "open-url") => {
            let mut fields = Vec::new();
            if challenge.kind == "credentials" {
                fields.push(Field::plain(
                    FieldKey::Username,
                    challenge.username.clone().unwrap_or_default(),
                    Text,
                ));
                fields.push(Field::plain(FieldKey::Password, String::new(), Secret));
            }
            if challenge.kind == "secret" || challenge.secret_message.is_some() {
                let mut field = Field::plain(
                    FieldKey::Secret,
                    String::new(),
                    if challenge.echo { Text } else { Secret },
                );
                field.label.clone_from(&challenge.secret_message);
                fields.push(field);
            }
            fields
        }
        _ => Vec::new(),
    }
}

impl Form {
    fn submit(&self) -> Option<VpnAuthReply> {
        reply_for(&self.challenge, &self.fields)
    }

    fn publish(&self, ui: &Dashboard, pending: Option<VpnAuthAction>) {
        ui.set_vpn_auth(
            AuthProjection {
                ticket: &self.ticket,
                name: self.name.as_deref(),
                challenge: &self.challenge,
                fields: &self.fields,
                has_browser: self.browser.is_some(),
                #[cfg(desktop)]
                qr: qr_address(&self.challenge, self.browser.as_ref()).map(|_| &self.qr),
                feedback: self.feedback,
                lang: self.lang,
            }
            .model(pending),
        );
    }
}

struct AuthProjection<'a> {
    ticket: &'a str,
    name: Option<&'a str>,
    challenge: &'a Challenge,
    fields: &'a [Field],
    has_browser: bool,
    #[cfg(desktop)]
    qr: Option<&'a AuthQr>,
    feedback: bool,
    lang: Lang,
}

fn reply_for(challenge: &Challenge, fields: &[Field]) -> Option<VpnAuthReply> {
    if !challenge.can_submit() {
        return None;
    }
    let value = |matches: fn(&FieldKey) -> bool| {
        fields
            .iter()
            .find(|field| matches(&field.key))
            .map(|field| field.value.clone())
    };
    Some(match challenge {
        Challenge::Connect(challenge) if challenge.kind == "form" => VpnAuthReply::OpenConnectForm(
            fields
                .iter()
                .filter_map(|field| match &field.key {
                    FieldKey::Form(key) => Some((key.clone(), field.value.clone())),
                    _ => None,
                })
                .collect(),
        ),
        Challenge::Connect(_) => {
            VpnAuthReply::OpenConnectBrowser(daemon::OpenConnectBrowserResult {
                final_url: value(|key| matches!(key, FieldKey::FinalUrl)).unwrap_or_default(),
                cookies: fields
                    .iter()
                    .filter_map(|field| match &field.key {
                        FieldKey::Cookie(name) => Some(daemon::OpenConnectBrowserCookie {
                            name: name.clone(),
                            value: field.value.clone(),
                        }),
                        _ => None,
                    })
                    .collect(),
                headers: fields
                    .iter()
                    .filter_map(|field| match &field.key {
                        FieldKey::Header(name) => Some(daemon::OpenConnectBrowserHeader {
                            name: name.clone(),
                            values: field
                                .value
                                .lines()
                                .map(str::trim)
                                .filter(|line| !line.is_empty())
                                .map(str::to_owned)
                                .collect(),
                        }),
                        _ => None,
                    })
                    .collect(),
            })
        }
        Challenge::Vpn(challenge) => VpnAuthReply::OpenVpn {
            username: value(|key| matches!(key, FieldKey::Username))
                .or_else(|| challenge.username.clone())
                .unwrap_or_default(),
            password: value(|key| matches!(key, FieldKey::Password)).unwrap_or_default(),
            secret: value(|key| matches!(key, FieldKey::Secret)).unwrap_or_default(),
        },
    })
}

#[cfg(desktop)]
#[derive(Default)]
pub(crate) struct AuthQr {
    pixels: Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    feedback: Option<&'static str>,
}

#[cfg(desktop)]
fn qr_address<'a>(challenge: &Challenge, browser: Option<&'a Url>) -> Option<&'a Url> {
    matches!(challenge, Challenge::Vpn(challenge) if challenge.kind == "open-url")
        .then_some(browser)
        .flatten()
}

#[cfg(desktop)]
impl AuthQr {
    pub(crate) fn apply(&mut self, address: &Url, action: VpnAuthAction) {
        self.feedback = None;
        match action {
            VpnAuthAction::ToggleQr if self.pixels.is_some() => self.pixels = None,
            VpnAuthAction::ToggleQr => match auth_qr_pixels(address.as_str()) {
                Ok(pixels) => self.pixels = Some(pixels),
                Err(_) => self.feedback = Some("authQrUnavailable"),
            },
            VpnAuthAction::CopyAuthUrl if self.pixels.is_some() => {
                self.feedback = Some(if super::write_clipboard(address.as_str()).is_ok() {
                    "authUrlCopied"
                } else {
                    "authUrlCopyFailed"
                });
            }
            _ => {}
        }
    }

    pub(crate) fn project(&self, model: &mut VpnAuthModel, lang: Lang) {
        let visible = self.pixels.is_some();
        model.qr_visible = visible;
        model.qr_action = copy(lang, if visible { "hideAuthQr" } else { "showAuthQr" }).into();
        model.qr_label = copy(lang, "showAuthQr").into();
        model.qr_copy = words(lang, "common", "copy").into();
        model.qr_image = self
            .pixels
            .clone()
            .map(slint::Image::from_rgba8)
            .unwrap_or_default();
        model.qr_feedback = self
            .feedback
            .map(|key| copy(lang, key))
            .unwrap_or_default()
            .into();
    }
}

#[cfg(desktop)]
fn auth_qr_pixels(
    address: &str,
) -> Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, qrcode::types::QrError> {
    use qrcode::{types::Color, QrCode};
    use slint::{Rgba8Pixel, SharedPixelBuffer};

    const BORDER: usize = 4;
    let qr = QrCode::new(address.as_bytes())?;
    let width = qr.width();
    let side = width + 2 * BORDER;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(side as u32, side as u32);
    for (row, pixels) in pixels.make_mut_slice().chunks_exact_mut(side).enumerate() {
        for (column, pixel) in pixels.iter_mut().enumerate() {
            let dark = (BORDER..(BORDER + width)).contains(&row)
                && (BORDER..(BORDER + width)).contains(&column)
                && qr[(column - BORDER, row - BORDER)] == Color::Dark;
            let ink = if dark { 0 } else { 255 };
            *pixel = Rgba8Pixel::new(ink, ink, ink, 255);
        }
    }
    Ok(pixels)
}

impl AuthProjection<'_> {
    fn model(&self, pending: Option<VpnAuthAction>) -> VpnAuthModel {
        let lang = self.lang;
        let protocol = match self.challenge {
            Challenge::Connect(_) => "OpenConnect",
            Challenge::Vpn(_) => "OpenVPN",
        };
        let name = self.name.unwrap_or_else(|| copy(lang, "unknownNode"));
        let (banner, message, help) = match self.challenge {
            Challenge::Connect(challenge) => (
                challenge.banner.as_deref(),
                challenge.message.as_deref(),
                (challenge.kind == "browser").then(|| copy(lang, "browserResultHelp")),
            ),
            Challenge::Vpn(challenge) => (None, challenge.message.as_deref(), None),
        };
        let model = VpnAuthModel {
            ticket: self.ticket.into(),
            title: format!("{protocol} · {name}").into(),
            banner: banner.unwrap_or_default().into(),
            message: message.unwrap_or_default().into(),
            help: help.unwrap_or_default().into(),
            feedback: if self.feedback || self.challenge.failed() {
                copy(lang, "submitFailed").into()
            } else {
                "".into()
            },
            fields: rows(self.fields.iter().map(|field| field.to_input(lang))),
            can_submit: self.challenge.can_submit(),
            can_cancel: pending != Some(VpnAuthAction::Cancel),
            busy: pending.is_some(),
            cancel: words(lang, "common", "cancel").into(),
            submit: words(lang, "common", "confirm").into(),
            browser: if self.has_browser {
                copy(lang, "openBrowser")
            } else {
                Default::default()
            }
            .into(),
            ..VpnAuthModel::default()
        };
        #[cfg(desktop)]
        if let Some(qr) = self.qr {
            let mut model = model;
            qr.project(&mut model, lang);
            return model;
        }
        model
    }
}

/// Form-only presentation for a Dashboard server selected by the user. The
/// Dashboard owns the remote session and submits its response to that server.
#[cfg(desktop)]
pub(crate) struct DashboardVpnForm {
    challenge: Challenge,
    fields: Vec<Field>,
    browser: Option<Url>,
    qr: AuthQr,
}

#[cfg(desktop)]
impl DashboardVpnForm {
    pub(crate) fn openconnect(challenge: OpenConnectAuthChallenge) -> Option<Self> {
        (challenge.kind == "form" && !challenge.id.is_empty())
            .then(|| Self::new(Challenge::Connect(challenge), None))
    }

    pub(crate) fn openvpn(challenge: OpenVpnChallenge) -> Option<Self> {
        if challenge.id.is_empty()
            || !matches!(
                challenge.kind.as_str(),
                "credentials" | "secret" | "open-url"
            )
        {
            return None;
        }
        let browser = if challenge.kind == "open-url" {
            Some(browser_url(challenge.url.as_deref()?)?)
        } else {
            None
        };
        Some(Self::new(Challenge::Vpn(challenge), browser))
    }

    fn new(challenge: Challenge, browser: Option<Url>) -> Self {
        Self {
            fields: fields_for(&challenge),
            challenge,
            browser,
            qr: AuthQr::default(),
        }
    }

    pub(crate) fn edit(&mut self, index: i32, value: String) {
        if let Some(field) = usize::try_from(index)
            .ok()
            .and_then(|index| self.fields.get_mut(index))
        {
            if field.options.is_empty() || field.options.iter().any(|option| option.0 == value) {
                field.value = value;
            }
        }
    }

    pub(crate) fn model(
        &self,
        ticket: &str,
        name: &str,
        feedback: bool,
        pending: Option<VpnAuthAction>,
        lang: Lang,
    ) -> VpnAuthModel {
        AuthProjection {
            ticket,
            name: Some(name),
            challenge: &self.challenge,
            fields: &self.fields,
            has_browser: self.browser.is_some(),
            qr: qr_address(&self.challenge, self.browser.as_ref()).map(|_| &self.qr),
            feedback,
            lang,
        }
        .model(pending)
    }

    pub(crate) fn reply(&self) -> Option<VpnAuthReply> {
        reply_for(&self.challenge, &self.fields)
    }

    pub(crate) fn qr_action(&mut self, action: VpnAuthAction) -> bool {
        let Some(address) = qr_address(&self.challenge, self.browser.as_ref()) else {
            return false;
        };
        self.qr.apply(address, action);
        true
    }

    pub(crate) fn browser(&self) -> Option<&Url> {
        self.browser.as_ref()
    }
}

impl VpnAuthView {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner, visible: bool) {
        if ui.get_privacy_covered() {
            self.clear(ui);
        }
        if let Some((pending, receipt)) =
            self.pending
                .as_mut()
                .and_then(|pending| match pending.result.try_recv() {
                    Ok(receipt) => Some((pending, receipt)),
                    Err(oneshot::error::TryRecvError::Closed) => {
                        Some((pending, Err(VpnAuthFailure::ManagementApi)))
                    }
                    Err(oneshot::error::TryRecvError::Empty) => None,
                })
        {
            let matching = self
                .current
                .as_ref()
                .is_some_and(|form| form.ticket == pending.ticket);
            if receipt.is_ok() && pending.action != VpnAuthAction::Browser {
                self.handled.insert(pending.key.clone());
                if matching {
                    self.clear(ui);
                }
            } else if matching {
                if let Some(form) = self.current.as_mut() {
                    form.feedback = receipt.is_err();
                    form.publish(ui, None);
                }
            }
            self.pending = None;
        }
        if !visible {
            return;
        }
        self.handled.retain(|key| key.is_current(owner));
        let status = owner.proxy().status();
        if !status.running
            || self
                .current
                .as_ref()
                .is_some_and(|form| !form.key.is_current(owner))
        {
            self.clear(ui);
        }
        if !status.running {
            return;
        }
        if let Some(form) = self.current.as_mut() {
            let lang = i18n::runtime_lang(Some(owner));
            if form.lang != lang {
                form.lang = lang;
                form.publish(
                    ui,
                    self.pending
                        .as_ref()
                        .filter(|pending| pending.key == form.key)
                        .map(|pending| pending.action),
                );
            }
            return;
        }
        if self.pending.is_some() {
            return;
        }
        let generation = owner.proxy().core_generation();
        let snapshot = owner.mesh().vpn_status_snapshot(status.running);
        if let Some((key, challenge)) = next_challenge(snapshot, generation, |key| {
            !self.handled.contains(key) && key.is_current(owner)
        }) {
            self.present(ui, owner, key, challenge);
        }
    }

    #[cfg(desktop)]
    pub(super) fn focus(&mut self, ui: &Dashboard, owner: &Owner, key: &VpnChallengeKey) -> bool {
        if ui.get_privacy_covered()
            || !owner.proxy().status().running
            || !key.is_current(owner)
            || !self.accepts_focus(key)
        {
            return false;
        }
        if self.current.as_ref().is_some_and(|form| &form.key == key) {
            return true;
        }
        let snapshot = owner
            .mesh()
            .vpn_status_snapshot(owner.proxy().status().running);
        let Some((key, challenge)) = next_challenge(snapshot, key.generation, |candidate| {
            candidate == key && key.is_current(owner)
        }) else {
            return false;
        };
        self.present(ui, owner, key, challenge);
        true
    }

    #[cfg(any(desktop, test))]
    fn accepts_focus(&self, key: &VpnChallengeKey) -> bool {
        !self.handled.contains(key)
            && (self.current.as_ref().is_some_and(|form| &form.key == key)
                || (self.pending.is_none()
                    && !self.current.as_ref().is_some_and(|form| form.edited)))
    }

    fn present(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        key: VpnChallengeKey,
        challenge: Challenge,
    ) {
        let address = match &challenge {
            Challenge::Connect(challenge) if challenge.kind == "browser" => challenge
                .browser
                .as_ref()
                .map(|browser| browser.url.as_str()),
            Challenge::Vpn(challenge) if challenge.kind == "open-url" => challenge.url.as_deref(),
            _ => None,
        };
        let name = owner
            .config()
            .with_current(|saved| {
                saved["servers"]
                    .as_array()?
                    .iter()
                    .find(|node| node["id"].as_str() == Some(key.server_id.as_str()))?["name"]
                    .as_str()
                    .map(str::to_owned)
            })
            .ok()
            .flatten();
        self.serial += 1;
        let form = Form {
            key,
            ticket: self.serial.to_string(),
            name,
            fields: fields_for(&challenge),
            browser: address.and_then(browser_url),
            #[cfg(desktop)]
            qr: AuthQr::default(),
            challenge,
            feedback: false,
            edited: false,
            lang: i18n::runtime_lang(Some(owner)),
        };
        form.publish(ui, None);
        self.current = Some(form);
    }

    pub(super) fn clear(&mut self, ui: &Dashboard) {
        if self.current.take().is_some() {
            ui.set_vpn_auth(VpnAuthModel::default());
        }
    }

    pub(super) fn edited(&mut self, ui: &Dashboard, ticket: &str, index: i32, value: String) {
        if !surface_interactive(ui) || self.pending.is_some() {
            return;
        }
        let Some(form) = self.current.as_mut().filter(|form| form.ticket == ticket) else {
            return;
        };
        if let Some(field) = usize::try_from(index)
            .ok()
            .and_then(|index| form.fields.get_mut(index))
        {
            form.edited |= field.value != value;
            field.value = value;
        }
    }

    pub(super) fn requested(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        ticket: &str,
        action: VpnAuthAction,
    ) {
        if !surface_interactive(ui) {
            return;
        }
        let Some(form) = self
            .current
            .as_mut()
            .filter(|form| form.ticket == ticket && form.key.is_current(owner))
        else {
            return;
        };
        if self.pending.as_ref().is_some_and(|pending| {
            pending.key == form.key
                && (action != VpnAuthAction::Cancel || pending.action == VpnAuthAction::Cancel)
        }) {
            return;
        }
        #[cfg(desktop)]
        if matches!(action, VpnAuthAction::ToggleQr | VpnAuthAction::CopyAuthUrl) {
            if let Some(address) = qr_address(&form.challenge, form.browser.as_ref()) {
                form.qr.apply(address, action);
                form.publish(ui, None);
            }
            return;
        }
        let response = match action {
            VpnAuthAction::Submit => form.submit(),
            VpnAuthAction::Cancel => Some(VpnAuthReply::Cancel),
            VpnAuthAction::Browser => None,
            VpnAuthAction::ToggleQr | VpnAuthAction::CopyAuthUrl => return,
        };
        let (send, result) = oneshot::channel();
        let key = form.key.clone();
        if let Some(response) = response {
            let owner = owner.clone();
            let key = key.clone();
            executor.spawn(async move {
                let _ = send.send(vpn::reply(&owner, &key, response).await);
            });
        } else if action == VpnAuthAction::Browser {
            let Some(url) = form.browser.clone() else {
                return;
            };
            #[cfg(target_os = "ios")]
            let attachment = crate::slint_ios::active_attachment();
            executor.spawn(async move {
                let opened = open_browser(
                    url,
                    #[cfg(target_os = "ios")]
                    attachment,
                )
                .await;
                let _ = send.send(
                    opened
                        .then_some(())
                        .ok_or(VpnAuthFailure::EndpointUnavailable),
                );
            });
        } else {
            return;
        }
        form.feedback = false;
        form.publish(ui, Some(action));
        self.pending = Some(Pending {
            key,
            ticket: ticket.into(),
            action,
            result,
        });
    }
}

fn next_challenge(
    snapshot: VpnStatusSnapshot,
    generation: u64,
    eligible: impl Fn(&VpnChallengeKey) -> bool,
) -> Option<(VpnChallengeKey, Challenge)> {
    let mut candidates = snapshot
        .open_connect
        .into_iter()
        .filter_map(|entry| {
            let challenge = entry.auth_challenge?;
            let key = VpnChallengeKey {
                protocol: VpnProtocol::OpenConnect,
                generation,
                server_id: entry.server_id,
                challenge_id: challenge.id.clone(),
            };
            Some((key, Challenge::Connect(challenge)))
        })
        .chain(snapshot.open_vpn.into_iter().filter_map(|entry| {
            let challenge = entry.challenge?;
            let key = VpnChallengeKey {
                protocol: VpnProtocol::OpenVpn,
                generation,
                server_id: entry.server_id,
                challenge_id: challenge.id.clone(),
            };
            Some((key, Challenge::Vpn(challenge)))
        }));
    candidates.find(|(key, _)| !key.challenge_id.is_empty() && eligible(key))
}

fn surface_interactive(ui: &Dashboard) -> bool {
    #[cfg(target_os = "ios")]
    if crate::slint_ios::active_attachment() == 0 {
        return false;
    }
    !ui.get_privacy_covered() && ui.window().is_visible() && !ui.window().is_minimized()
}

pub(crate) fn browser_url(address: &str) -> Option<Url> {
    let url = Url::parse(address).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

async fn open_browser(url: Url, #[cfg(target_os = "ios")] attachment: u64) -> bool {
    #[cfg(desktop)]
    {
        open::that_detached(url.as_str()).is_ok()
    }
    #[cfg(target_os = "android")]
    {
        crate::android_ui::open_browser_url(url.as_str())
            .await
            .is_ok()
    }
    #[cfg(target_os = "ios")]
    {
        crate::slint_ios::open_browser_url(attachment, url.as_str()).await
    }
}

fn fallback<'a>(first: &'a str, second: &'a str) -> &'a str {
    if first.is_empty() {
        second
    } else {
        first
    }
}

fn rows<T: Clone + 'static>(values: impl Iterator<Item = T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(values.collect::<Vec<_>>())))
}

fn copy(lang: Lang, key: &str) -> &'static str {
    words(lang, "vpnAuth", key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::vpn_status::OpenConnectBrowserRequest;

    #[test]
    fn browser_result_uses_only_the_current_challenges_fields() {
        let challenge = Challenge::Connect(OpenConnectAuthChallenge {
            id: "request".into(),
            banner: None,
            message: None,
            error: None,
            kind: "browser".into(),
            fields: Vec::new(),
            browser: Some(OpenConnectBrowserRequest {
                url: "https://vpn.example/login".into(),
                final_url: None,
                cookie_names: vec!["session".into()],
                header_names: vec!["authorization".into()],
                callback_url_prefixes: Vec::new(),
                early_cookie_names: Vec::new(),
                cache_id: None,
            }),
        });
        let mut form = Form {
            key: VpnChallengeKey {
                protocol: VpnProtocol::OpenConnect,
                generation: 42,
                server_id: "selected".into(),
                challenge_id: "request".into(),
            },
            ticket: "ordered".into(),
            name: None,
            fields: fields_for(&challenge),
            browser: None,
            #[cfg(desktop)]
            qr: AuthQr::default(),
            challenge,
            feedback: false,
            edited: false,
            lang: Lang::EnUS,
        };
        assert_eq!(form.fields[1].kind, VpnAuthInputKind::Secret);
        form.fields[0].value = "https://vpn.example/done".into();
        form.fields[1].value = "session-value".into();
        form.fields[2].value = " abc\n\n def ".into();
        let Some(VpnAuthReply::OpenConnectBrowser(reply)) = form.submit() else {
            panic!("browser challenge must send a browser result");
        };
        assert_eq!(reply.final_url, "https://vpn.example/done");
        assert_eq!(reply.cookies.len(), 1);
        assert_eq!(reply.cookies[0].name, "session");
        assert_eq!(reply.cookies[0].value, "session-value");
        assert_eq!(reply.headers.len(), 1);
        assert_eq!(reply.headers[0].name, "authorization");
        assert_eq!(reply.headers[0].values, ["abc", "def"]);
    }

    #[cfg(desktop)]
    #[test]
    fn authorization_qr_has_the_exact_payload_and_an_opaque_quiet_zone() {
        use qrcode::{types::Color, QrCode};

        let address = "https://vpn.example.test/authorize?request=only%2Fthis";
        fn send_sync<T: Send + Sync>() {}
        send_sync::<AuthQr>();
        let expected = QrCode::new(address.as_bytes()).unwrap();
        let width = expected.width();
        let pixels = auth_qr_pixels(address).unwrap();
        assert_eq!(pixels.width(), (width + 8) as u32);
        assert_eq!(pixels.height(), pixels.width());
        for (row, pixels) in pixels.as_bytes().chunks_exact((width + 8) * 4).enumerate() {
            for (column, &pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let dark = (4..width + 4).contains(&row)
                    && (4..width + 4).contains(&column)
                    && expected[(column - 4, row - 4)] == Color::Dark;
                let intensity = if dark { 0 } else { 255 };
                assert_eq!(pixel, [intensity, intensity, intensity, 255]);
            }
        }
        assert!(auth_qr_pixels(&"a".repeat(4096)).is_err());
    }

    #[test]
    fn focus_keeps_an_edited_authentication_and_does_not_reopen_a_handled_one() {
        let current = VpnChallengeKey {
            protocol: VpnProtocol::OpenVpn,
            server_id: "current-node".into(),
            challenge_id: "current-form".into(),
            generation: 12,
        };
        let other = VpnChallengeKey {
            server_id: "other-node".into(),
            ..current.clone()
        };
        let mut view = VpnAuthView {
            current: Some(Form {
                key: current.clone(),
                ticket: "form".into(),
                name: None,
                challenge: Challenge::Vpn(OpenVpnChallenge {
                    id: "current-form".into(),
                    kind: "credentials".into(),
                    username: None,
                    message: None,
                    url: None,
                    secret_message: None,
                    echo: false,
                    previous_error: None,
                    deadline: 0,
                }),
                fields: Vec::new(),
                browser: None,
                #[cfg(desktop)]
                qr: AuthQr::default(),
                feedback: false,
                edited: true,
                lang: Lang::EnUS,
            }),
            ..Default::default()
        };
        assert!(view.accepts_focus(&current));
        assert!(!view.accepts_focus(&other));
        view.current.as_mut().unwrap().edited = false;
        assert!(view.accepts_focus(&other));
        view.handled.insert(other.clone());
        assert!(!view.accepts_focus(&other));
    }

    #[test]
    fn system_browser_accepts_web_destinations_without_url_credentials() {
        assert!(browser_url("https://vpn.example/login?phase=1").is_some());
        assert!(browser_url("http://vpn.example/login").is_some());
        assert!(browser_url("https://user:secret@vpn.example/").is_none());
        assert!(browser_url("file:///notes").is_none());
    }
}
