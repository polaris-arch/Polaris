use polaris_slint_desktop_surface::{
    AboutLink, AboutLinkRow, AboutMobileCopy, ApplicationPage, Dashboard,
};
use slint::{ModelRc, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use crate::i18n::Lang;

use super::locale_catalog;

const COMMON_LINKS: [AboutLink; 3] = [AboutLink::Issues, AboutLink::License, AboutLink::Notice];

#[derive(Default)]
pub(super) struct MobileAbout {
    opening: Option<(AboutLink, oneshot::Receiver<bool>)>,
    failure: Option<AboutLink>,
    painted: Option<(Lang, bool, Option<AboutLink>)>,
}

impl MobileAbout {
    pub(super) fn open(&mut self, ui: &Dashboard, executor: &Handle, link: AboutLink) {
        if ui.get_page() != ApplicationPage::About
            || ui.get_privacy_covered()
            || self.opening.is_some()
        {
            return;
        }
        let Some(url) = destination(link) else { return };
        #[cfg(target_os = "ios")]
        let attachment = crate::slint_ios::active_attachment();
        let (send, receive) = oneshot::channel();
        self.failure = None;
        self.opening = Some((link, receive));
        executor.spawn(async move {
            #[cfg(target_os = "android")]
            let opened = crate::android_ui::open_browser_url(&url).await.is_ok();
            #[cfg(target_os = "ios")]
            let opened = crate::slint_ios::open_browser_url(attachment, &url).await;
            let _ = send.send(opened);
        });
    }

    pub(super) fn refresh(&mut self, ui: &Dashboard, visible: bool, lang: Lang) {
        if !visible || ui.get_page() != ApplicationPage::About {
            *self = Self::default();
            return;
        }
        if let Some((link, pending)) = self.opening.as_mut() {
            use oneshot::error::TryRecvError;
            match pending.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    self.failure = (!matches!(result, Ok(true))).then_some(*link);
                    self.opening = None;
                }
            }
        }
        let snapshot = (lang, self.opening.is_some(), self.failure);
        if self.painted.replace(snapshot) == Some(snapshot) {
            return;
        }
        let labels = locale_catalog(lang);
        let about = &labels["settings"]["about"];
        let mobile = |key: &str| {
            labels["mobileSettings"]["about"][key]
                .as_str()
                .unwrap_or_default()
        };
        let failure = mobile("openLinkFailed");
        let source = mobile("licenseSource");
        let artifact = mobile("licenseArtifact");
        let artifact_description = mobile(if cfg!(target_os = "ios") {
            "licenseArtifactNotice"
        } else {
            "licenseArtifactValue"
        });
        let license_summary = if cfg!(target_os = "ios") {
            format!("{source} · MIT")
        } else {
            format!("{source} · MIT\n{artifact} · GPLv3")
        };
        ui.set_mobile_about_copy(AboutMobileCopy {
            version: concat!("v", env!("CARGO_PKG_VERSION")).into(),
            product_title: mobile("productTitle").into(),
            intro: about["intro"].as_str().unwrap_or_default().into(),
            privacy: about["noTelemetry"].as_str().unwrap_or_default().into(),
            uninstall_note: mobile("uninstallNote").into(),
            license_title: mobile("licenseBlock").into(),
            license_summary: license_summary.into(),
            license_details: format!(
                "{source} · {}\n\n{artifact} · {artifact_description}",
                mobile("licenseSourceValue")
            )
            .into(),
        });
        let links = std::iter::once(AboutLink::Releases)
            .filter(|_| cfg!(target_os = "android"))
            .chain(COMMON_LINKS);
        ui.set_mobile_about_links(ModelRc::new(VecModel::from(
            links
                .map(|link| {
                    let label = match link {
                        AboutLink::Releases => about["releases"].as_str().unwrap_or_default(),
                        AboutLink::Issues => about["reportIssue"].as_str().unwrap_or_default(),
                        AboutLink::License => "LICENSE",
                        AboutLink::Notice => about["notice"].as_str().unwrap_or_default(),
                    };
                    AboutLinkRow {
                        link,
                        label: label.into(),
                        enabled: !snapshot.1,
                        error: if snapshot.2 == Some(link) {
                            failure
                        } else {
                            ""
                        }
                        .into(),
                    }
                })
                .collect::<Vec<_>>(),
        )));
    }
}

fn destination(link: AboutLink) -> Option<String> {
    let path = match link {
        AboutLink::Releases if cfg!(target_os = "android") => "releases",
        AboutLink::Releases => return None,
        AboutLink::Issues => "issues",
        AboutLink::License => "blob/polaris-main/LICENSE",
        AboutLink::Notice => "blob/polaris-main/NOTICE",
    };
    let (owner, project) = polaris_updater::github::APP_UPDATE_REPO;
    Some(format!("https://github.com/{owner}/{project}/{path}"))
}
