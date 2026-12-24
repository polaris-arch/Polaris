use std::sync::{Arc, Mutex};

use polaris_slint_desktop_update_window::{
    DashboardAppearanceAction, DashboardAppearanceForm, SingBoxDashboard,
};
use slint::winit_030::{winit::window::Theme, WinitWindowAccessor};
use slint::{Color, ComponentHandle, SharedString};

use super::{
    choice_model,
    panel_appearance::{PanelAppearance, ACCENTS, LANGUAGES},
    presented, unlocked, words, words_nested, ActivityView, DashboardHost, Lang, SERVERS_PAGE,
};
use crate::i18n::{self, UiLanguageChoice};

fn appearance_page(window: &SingBoxDashboard) -> bool {
    window.get_page() == SERVERS_PAGE
        && window.get_server_editor_id() == -2
        && presented(window)
        && unlocked()
}

impl DashboardHost {
    pub(super) fn panel_language(&self) -> Lang {
        let saved = self.terminal_preferences.panel();
        self.resolve_panel_language(&saved)
    }

    fn resolve_panel_language(&self, saved: &PanelAppearance) -> Lang {
        match saved.language() {
            "" => (self.appearance)().0,
            "system" => i18n::resolve_host_language(UiLanguageChoice::default()),
            language => UiLanguageChoice::from_saved(language)
                .explicit()
                .unwrap_or_else(|| (self.appearance)().0),
        }
    }

    pub(super) fn panel_appearance(&self, window: &SingBoxDashboard) -> (Lang, bool) {
        let saved = self.terminal_preferences.panel();
        let dark = saved.dark(|| {
            window
                .window()
                .with_winit_window(|window| window.theme())
                .flatten()
                .map_or_else(|| (self.appearance)().1, |theme| theme == Theme::Dark)
        });
        if let Some(color) = saved.color(dark) {
            window.set_panel_accent(Color::from_argb_encoded(0xff000000 | color));
            window.set_panel_accent_soft(Color::from_argb_encoded(0x22000000 | color));
            window.set_panel_accent_active(true);
        } else {
            window.set_panel_accent_active(false);
        }
        (self.resolve_panel_language(&saved), dark)
    }

    pub(super) fn render_appearance_form(&self, window: &SingBoxDashboard, lang: Lang) {
        let saved = self.terminal_preferences.panel();
        let appearance = |key| words_nested(lang, "settings", "appearance", key);
        let title = |key| words(lang, "dashboardAppearance", key);
        let languages = std::iter::once(appearance("system").into())
            .chain(LANGUAGES.iter().map(|(_, label)| (*label).into()))
            .collect::<Vec<String>>();
        let accents = ACCENTS
            .iter()
            .map(|(name, _, _)| title(name).into())
            .chain(std::iter::once(title("custom").into()))
            .collect::<Vec<String>>();
        let modes = ["system", "light", "dark"].map(|key| appearance(key).into());
        window.set_appearance_form(DashboardAppearanceForm {
            heading: words_nested(lang, "settings", "nav", "appearance").into(),
            mode: appearance("theme").into(),
            language: appearance("language").into(),
            accent: title("accent").into(),
            custom: title("custom").into(),
            save: words(lang, "common", "save").into(),
            modes: choice_model(&modes),
            languages: choice_model(&languages),
            accents: choice_model(&accents),
            mode_index: saved.mode_index(),
            language_index: saved.language_index((self.appearance)().0.code()),
            accent_index: saved.accent_index(),
            custom_color: saved.custom().into(),
        });
    }

    pub(super) fn bind_appearance(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
    ) {
        let (host, weak, view) = (self.clone(), window.as_weak(), activity.clone());
        window.on_appearance_select(move |action, index| {
            let Some(window) = weak.upgrade().filter(appearance_page) else {
                return;
            };
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let mut saved = host.terminal_preferences.panel();
            let result = match action {
                DashboardAppearanceAction::Mode => saved.set_mode(index),
                DashboardAppearanceAction::Language => saved.set_language(index),
                DashboardAppearanceAction::Accent => saved.set_accent(index),
            };
            if result.is_some() {
                host.apply_panel_choice(&window, &view, saved);
            }
        });
        let (host, weak, view) = (self.clone(), window.as_weak(), activity.clone());
        window.on_appearance_custom(move |color| {
            let Some(window) = weak.upgrade().filter(appearance_page) else {
                return;
            };
            let mut saved = host.terminal_preferences.panel();
            if saved.set_custom(color.as_str()).is_some() {
                host.apply_panel_choice(&window, &view, saved);
            } else {
                window.set_appearance_feedback(
                    words(host.panel_language(), "dashboardAppearance", "invalidColor").into(),
                );
            }
        });
    }

    fn apply_panel_choice(
        self: &Arc<Self>,
        window: &SingBoxDashboard,
        activity: &Arc<Mutex<ActivityView>>,
        saved: PanelAppearance,
    ) {
        let feedback: SharedString = if self.terminal_preferences.set_panel(saved) {
            "".into()
        } else {
            words(self.panel_language(), "dashboardAppearance", "saveFailed").into()
        };
        self.render_appearance_form(window, self.panel_language());
        window.set_appearance_feedback(feedback);
        self.refresh(window, activity);
    }
}
