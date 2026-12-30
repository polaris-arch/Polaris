//! Read-only adapter. The real PopupSession owns phases, receipts, and window
//! generation. A caller may observe typed UI intents; this crate never acts.
use std::{cell::Cell, num::NonZeroU64, rc::Rc, sync::OnceLock};

use polaris_updater::popup::{
    action::{PopupActionInput, PopupActionReceipt},
    projection::{PopupBody, PopupView},
    PopupAction,
};
use serde_json::Value;
use slint::{ComponentHandle, LogicalSize, Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

impl TrayRow {
    fn focus_key(&self) -> &str {
        if self.focus_id.is_empty() {
            self.action.as_str()
        } else {
            self.focus_id.as_str()
        }
    }
}

impl TrayPresentation {
    /// Keep the same enabled action focused when live measurements reorder the menu.
    pub fn refresh_frame(&self, next: TrayFrame) {
        let Ok(index) = usize::try_from(self.get_keyboard_index()) else {
            self.set_frame(next);
            return;
        };
        let previous = self.get_frame();
        let (old_rows, new_rows) = if self.get_show_nodes() {
            (&previous.nodes, &next.nodes)
        } else {
            (&previous.menu, &next.menu)
        };
        let focused_index = old_rows.row_data(index).and_then(|old_row| {
            let key = old_row.focus_key();
            let matches = |row: &TrayRow| {
                !key.is_empty()
                    && !row.heading
                    && row.enabled
                    && !(row.auto && self.get_auto_busy())
                    && row.focus_key() == key
            };
            if new_rows.row_data(index).as_ref().is_some_and(matches) {
                Some(index)
            } else {
                new_rows.iter().position(|row| matches(&row))
            }
        });
        self.set_frame(next);
        if focused_index != Some(index) {
            let restored = focused_index
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(-1);
            self.invoke_focus_menu_row(restored);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refresh {
    Displayed,
    StaleWindow,
    StalePublication,
}

/// An owned, display-only projection. It contains no window handles or backend
/// side effects, so a caller may prepare it under the existing owner lock.
pub struct DisplayFrame {
    generation: NonZeroU64,
    publication: NonZeroU64,
    receipt: PopupActionReceipt,
    title: SharedString,
    dark: bool,
    model: UpdateModel,
    size: (u32, u32),
}

impl DisplayFrame {
    pub fn project(view: &PopupView<'_>, locale: &str, dark: bool) -> Self {
        let words = bundle(locale);
        Self {
            generation: view.generation,
            publication: view.publication_revision,
            receipt: view.action_receipt(),
            title: word(words, "windowTitle").into(),
            dark,
            model: project_view(view, locale, words),
            size: (view.width, view.height),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

pub struct BoundPopupView {
    generation: NonZeroU64,
    latest_publication: Option<NonZeroU64>,
    displayed_action: Rc<Cell<PopupActionReceipt>>,
    window: DesktopUpdateWindow,
    size: (u32, u32),
}

impl BoundPopupView {
    /// Requires an owner view before constructing even the hidden window. No
    /// empty/placeholder frame can reach show. The caller controls show/hide.
    pub fn seed_frame(frame: DisplayFrame) -> Result<Self, slint::PlatformError> {
        let window = DesktopUpdateWindow::new()?;
        let mut panel = Self {
            generation: frame.generation,
            latest_publication: None,
            displayed_action: Rc::new(Cell::new(frame.receipt)),
            window,
            size: (0, 0),
        };
        let _ = panel.apply_frame(frame);
        Ok(panel)
    }

    /// A different window generation needs its own panel.
    pub fn apply_frame(&mut self, frame: DisplayFrame) -> Refresh {
        if self.generation != frame.generation {
            return Refresh::StaleWindow;
        }
        if self
            .latest_publication
            .is_some_and(|latest| frame.publication < latest)
        {
            return Refresh::StalePublication;
        }
        self.latest_publication = Some(frame.publication);
        self.window.set_window_title(frame.title);
        self.window.set_dark(frame.dark);
        self.window.set_model(frame.model);
        if self.size != frame.size {
            self.size = frame.size;
            self.window
                .window()
                .set_size(LogicalSize::new(frame.size.0 as f32, frame.size.1 as f32));
        }
        self.displayed_action.set(frame.receipt);
        Refresh::Displayed
    }

    /// The adapter only emits an identified intent. The owner must admit it
    /// against the current live slot before any effects run.
    pub fn on_action(&self, send: impl Fn(PopupActionInput) + 'static) {
        let displayed = self.displayed_action.clone();
        self.window
            .on_intent(move |intent| send(displayed.get().request(popup_action(intent))));
    }

    pub fn window(&self) -> &DesktopUpdateWindow {
        &self.window
    }
}

fn bundle(locale: &str) -> &'static Value {
    macro_rules! entry {
        ($cache:ident, $locale:literal) => {{
            static $cache: OnceLock<Value> = OnceLock::new();
            $cache.get_or_init(|| {
                serde_json::from_str(include_str!(concat!(
                    "../../../../ui/src/i18n/locales/auxiliary/",
                    $locale,
                    ".json"
                )))
                .expect("existing auxiliary locale JSON")
            })
        }};
    }
    let file = match locale {
        "zh-CN" => entry!(ZH, "zh-CN"),
        "zh-TW" => entry!(ZT, "zh-TW"),
        "ru" => entry!(RU, "ru"),
        "fa" => entry!(FA, "fa"),
        _ => entry!(EN, "en-US"),
    };
    &file["updatePopup"]
}

fn word<'a>(words: &'a Value, key: &'a str) -> &'a str {
    words[key].as_str().unwrap_or(key)
}

fn version_text(words: &Value, key: &str, version: Option<&str>) -> SharedString {
    word(words, key)
        .replace("{{version}}", version.unwrap_or_default())
        .into()
}

fn byte_label(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    let bytes = u128::from(bytes);
    let mut scale = 1;
    while bytes >= scale * 1024 && unit < UNITS.len() - 1 {
        scale *= 1024;
        unit += 1;
    }
    let precision = if unit == 0 || bytes >= scale * 100 {
        0
    } else if bytes >= scale * 10 {
        1
    } else {
        2
    };
    // The legacy decimal formatter rounds half up on these binary units.
    let decimal = 10u128.pow(precision);
    let rounded = (bytes * decimal + scale / 2) / scale;
    if precision == 0 {
        return format!("{rounded} {}", UNITS[unit]);
    }
    format!(
        "{}.{:0width$} {}",
        rounded / decimal,
        rounded % decimal,
        UNITS[unit],
        width = precision as usize
    )
}

fn popup_action(intent: UpdateIntent) -> PopupAction {
    match intent {
        UpdateIntent::Close => PopupAction::Close,
        UpdateIntent::Skip => PopupAction::Skip,
        UpdateIntent::ViewLog => PopupAction::ViewLog,
        UpdateIntent::Later => PopupAction::Later,
        UpdateIntent::Update => PopupAction::Update,
        UpdateIntent::Cancel => PopupAction::Cancel,
        UpdateIntent::ManualDownload => PopupAction::ManualDownload,
        UpdateIntent::Retry => PopupAction::Retry,
    }
}

fn button(action: PopupAction, words: &Value) -> UpdateButton {
    let (intent, label) = match action {
        PopupAction::Close => (UpdateIntent::Close, "close"),
        PopupAction::Skip => (UpdateIntent::Skip, "skip"),
        PopupAction::ViewLog => (UpdateIntent::ViewLog, "viewLog"),
        PopupAction::Later => (UpdateIntent::Later, "later"),
        PopupAction::Update => (UpdateIntent::Update, "update"),
        PopupAction::Cancel => (UpdateIntent::Cancel, "continueInBackground"),
        PopupAction::ManualDownload => (UpdateIntent::ManualDownload, "manualDownload"),
        PopupAction::Retry => (UpdateIntent::Retry, "retry"),
    };
    UpdateButton {
        label: word(words, label).into(),
        intent,
    }
}

fn model(rows: &[PopupAction], words: &Value) -> ModelRc<UpdateButton> {
    Rc::new(VecModel::from(
        rows.iter().map(|a| button(*a, words)).collect::<Vec<_>>(),
    ))
    .into()
}

fn project_view(view: &PopupView<'_>, locale: &str, words: &Value) -> UpdateModel {
    let mut output = UpdateModel {
        close_label: button(view.close_action, words).label,
        rtl: locale == "fa",
        ..UpdateModel::default()
    };
    match &view.body {
        PopupBody::Remind {
            version,
            current_version,
        } => {
            output.pane = UpdatePane::Remind;
            output.title = version_text(words, "newVersion", *version);
            output.detail = version_text(words, "current", *current_version);
        }
        PopupBody::Progress {
            percentage,
            transfer,
            mirror,
        } => {
            output.pane = UpdatePane::Progress;
            output.title = word(words, "downloading").into();
            output.percentage = i32::from(*percentage);
            output.detail = match transfer {
                Some(t) => {
                    let received = byte_label(t.received_bytes);
                    t.total_bytes.map_or(received.clone(), |total| {
                        format!("{received} / {}", byte_label(total))
                    })
                }
                None => format!("{percentage}%"),
            }
            .into();
            if *mirror {
                output.mirror = word(words, "mirror").into();
            }
            output.background_action = button(view.row_actions[0], words);
        }
        PopupBody::Done { version, file_name } => {
            output.pane = UpdatePane::Done;
            output.title = word(words, "downloaded").into();
            output.percentage = 100;
            output.detail = [*version, *file_name]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
                .into();
        }
        PopupBody::NoUpdate { requested_version } => {
            output.pane = UpdatePane::NoUpdate;
            output.title = word(words, "noUpdate").into();
            if requested_version.is_some() {
                output.detail = version_text(words, "noUpdateSubject", *requested_version);
            }
        }
        PopupBody::Error { code } => {
            output.pane = UpdatePane::Error;
            output.title = word(words, "failed").into();
            // Wire codes select existing locale keys only; do not show raw data.
            let localized = code.and_then(|code| {
                let mut chars = code.chars();
                let first = chars.next()?.to_ascii_uppercase();
                words.get(format!("err{first}{}", chars.as_str()))?.as_str()
            });
            output.detail = localized
                .unwrap_or_else(|| word(words, "unknownError"))
                .into();
        }
    }
    if output.pane != UpdatePane::Progress {
        // The legacy fixed-width window wraps the long Russian and Persian
        // reminder rows. Independent visual parity remains a separate gate.
        let split = if output.pane == UpdatePane::Remind && matches!(locale, "ru" | "fa") {
            view.row_actions.len().min(2)
        } else {
            view.row_actions.len()
        };
        output.first_row = model(&view.row_actions[..split], words);
        output.second_row = model(&view.row_actions[split..], words);
    }
    output
}

#[cfg(test)]
mod tests;
