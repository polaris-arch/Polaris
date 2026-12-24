mod layout;

pub(super) use layout::Layout;

use std::sync::Arc;

use polaris_slint_desktop_update_window::{DashboardOverviewAction, DashboardOverviewItem};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{presented, unlocked, words, DashboardHost, Lang, SingBoxDashboard, OVERVIEW_PAGE};

impl DashboardHost {
    pub(super) fn render_overview_layout(&self, window: &SingBoxDashboard, lang: Lang) {
        let layout = self.terminal_preferences.overview();
        let items = layout
            .ordered()
            .into_iter()
            .map(|id| {
                let title = match id {
                    "upload" | "download" => words(lang, "dashboardTools", id),
                    "connections" => words(lang, "connections", "pageTitle"),
                    _ => words(lang, "dashboardOverview", id),
                };
                DashboardOverviewItem {
                    id: id.into(),
                    title: title.into(),
                    visible: layout.visible(id),
                }
            })
            .collect::<Vec<_>>();
        window.set_overview_items(ModelRc::new(VecModel::from(items)));
    }

    pub(super) fn bind_overview(self: &Arc<Self>, window: &SingBoxDashboard) {
        let host = self.clone();
        let weak = window.as_weak();
        window.on_overview_item_changed(move |action, id, index| {
            let Some(window) = weak.upgrade().filter(presented) else {
                return;
            };
            if !unlocked()
                || window.get_page() != OVERVIEW_PAGE
                || !window.get_overview_editor_open()
                || !window.get_frame().overview_ready
            {
                return;
            }
            let id = layout::CARDS.into_iter().find(|card| *card == id.as_str());
            let result = match (action, id) {
                (DashboardOverviewAction::Reset, _) => {
                    host.terminal_preferences.update_overview(Layout::reset)
                }
                (DashboardOverviewAction::Toggle, Some(id)) => host
                    .terminal_preferences
                    .update_overview(|layout| layout.toggle(id)),
                (DashboardOverviewAction::Reorder, Some(id)) if index >= 0 => host
                    .terminal_preferences
                    .update_overview(|layout| layout.reorder(id, index as usize)),
                _ => return,
            };
            let lang = host.panel_language();
            host.render_overview_layout(&window, lang);
            window.set_overview_feedback(
                if result {
                    ""
                } else {
                    words(lang, "dashboardOverview", "saveFailed")
                }
                .into(),
            );
        });
    }
}
