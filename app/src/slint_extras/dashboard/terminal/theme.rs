use std::{collections::BTreeMap, sync::OnceLock};

use serde::{Deserialize, Serialize};

const ANSI: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
];

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub(crate) struct CustomTheme(BTreeMap<String, String>);

impl CustomTheme {
    pub(crate) fn validated(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Some(Self::default());
        }
        if text.len() > 4096 {
            return None;
        }
        let entries = serde_json::from_str::<BTreeMap<String, String>>(text).ok()?;
        let colors = entries
            .into_iter()
            .map(|(name, value)| {
                (matches!(
                    name.as_str(),
                    "background" | "foreground" | "cursor" | "selectionBackground"
                ) || ANSI.contains(&name.as_str()))
                .then_some(())?;
                Some((name, format!("#{:06x}", rgb(&value)?)))
            })
            .collect::<Option<BTreeMap<_, _>>>()?;
        Some(Self(colors))
    }

    pub(crate) fn editor(&self) -> String {
        if self.0.is_empty() {
            String::new()
        } else {
            serde_json::to_string_pretty(&self.0).unwrap_or_default()
        }
    }

    pub(crate) fn paint(&self, dark: bool) -> Paint {
        let mut paint = preset(default_name(dark), dark)
            .expect("the bundled terminal catalog includes both default palettes")
            .paint();
        let color = |name| self.0.get(name).and_then(|value| rgb(value));
        paint.background = color("background").unwrap_or(paint.background);
        paint.foreground = color("foreground").unwrap_or(paint.foreground);
        paint.cursor = color("cursor").unwrap_or(paint.cursor);
        paint.selection = color("selectionBackground").unwrap_or(paint.selection);
        for (value, name) in paint.ansi.iter_mut().zip(ANSI) {
            *value = color(name).unwrap_or(*value);
        }
        paint
    }
}

#[derive(Deserialize)]
struct ThemeAssets {
    themes: Vec<Preset>,
}

#[derive(Deserialize)]
pub(crate) struct Preset(String, bool, [u32; 20]);

impl Preset {
    pub(crate) fn name(&self) -> &str {
        &self.0
    }

    pub(crate) fn paint(&self) -> Paint {
        let [foreground, background, cursor, selection, ansi @ ..] = self.2;
        Paint {
            foreground,
            background,
            cursor,
            selection,
            ansi,
        }
    }
}

pub(crate) fn default_name(dark: bool) -> &'static str {
    if dark {
        "Afterglow"
    } else {
        "Alabaster"
    }
}

pub(crate) fn presets(dark: bool) -> impl Iterator<Item = &'static Preset> {
    static CATALOG: OnceLock<ThemeAssets> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("presets.json"))
                .expect("valid bundled Dashboard theme palettes")
        })
        .themes
        .iter()
        .filter(move |preset| preset.1 == dark)
}

pub(crate) fn preset(name: &str, dark: bool) -> Option<&'static Preset> {
    presets(dark).find(|preset| preset.name() == name)
}

pub(crate) fn search(dark: bool, query: &str) -> impl Iterator<Item = (i32, &'static Preset)> {
    let query = query.trim().to_lowercase();
    presets(dark)
        .enumerate()
        .filter_map(move |(index, preset)| {
            (query.is_empty() || preset.name().to_lowercase().contains(&query))
                .then_some((index as i32 + 1, preset))
        })
}

pub(crate) struct Paint {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
}

fn rgb(value: &str) -> Option<u32> {
    let digits = value.strip_prefix('#')?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => {
            let rgb = u32::from_str_radix(digits, 16).ok()?;
            let expanded = |digit| digit | digit << 4;
            Some(expanded(rgb >> 8) << 16 | expanded(rgb >> 4 & 15) << 8 | expanded(rgb & 15))
        }
        6 => u32::from_str_radix(digits, 16).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_the_original_distinct_named_palettes_for_each_scheme() {
        assert_eq!(presets(false).count(), 105);
        assert_eq!(presets(true).count(), 428);
        assert!(preset("Alabaster", true).is_none());
        assert_eq!(preset("0x96f", true).unwrap().paint().background, 0x262427);
        assert_ne!(
            preset("Afterglow", true).unwrap().paint().background,
            preset("0x96f", true).unwrap().paint().background,
        );
    }

    #[test]
    fn matching_does_not_change_the_palette_identity_used_on_save() {
        let (index, preset) = search(false, "  aLaBasTEr  ").next().unwrap();
        assert_eq!(preset.name(), "Alabaster");
        assert_eq!(
            presets(false).nth((index - 1) as usize).unwrap().name(),
            preset.name()
        );
        assert!(search(true, "Alabaster").all(|(_, palette)| palette.name() != "Alabaster"));
        assert_eq!(search(true, "  ").count(), 428);
    }

    #[test]
    fn preserves_the_locked_light_and_dark_defaults_and_validates_custom_colors() {
        assert_eq!(CustomTheme::default().paint(false).cursor, 0x007acc);
        assert_eq!(CustomTheme::default().paint(true).background, 0x212121);
        let custom = CustomTheme::validated(r##"{"red":"#abc","background":"#152637"}"##).unwrap();
        assert_eq!(custom.paint(true).ansi[1], 0xaabbcc);
        assert_eq!(custom.paint(false).background, 0x152637);
        assert_eq!(CustomTheme::validated(&custom.editor()), Some(custom));
        assert!(CustomTheme::validated(r##"{"unrecognized":"#ffffff"}"##).is_none());
        assert!(CustomTheme::validated(r##"{"red":"#zzzzzz"}"##).is_none());
    }
}
