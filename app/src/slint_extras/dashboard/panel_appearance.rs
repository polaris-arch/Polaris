//! The Dashboard's local display preferences use its existing preference file.

use serde::{Deserialize, Serialize};

const MODES: [&str; 3] = ["system", "light", "dark"];
pub(super) const LANGUAGES: [(&str, &str); 5] = [
    ("en-US", "English"),
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
    ("fa", "فارسی"),
    ("ru", "Русский"),
];

// The named choices and their light/dark values come from the pinned Dashboard CSS.
pub(super) const ACCENTS: [(&str, u32, u32); 9] = [
    ("default", 0x1a1a1a, 0xededed),
    ("blue", 0x007aff, 0x0a84ff),
    ("purple", 0xa550a7, 0xb362b5),
    ("pink", 0xf74f9e, 0xf765aa),
    ("red", 0xff5257, 0xff5c61),
    ("orange", 0xf7821b, 0xf78f33),
    ("yellow", 0xffc600, 0xffcc2e),
    ("green", 0x62ba46, 0x6fc452),
    ("graphite", 0x8c8c8c, 0x98989d),
];

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct PanelAppearance {
    mode: String,
    language: String,
    accent: String,
}

impl PanelAppearance {
    pub(super) fn mode_index(&self) -> i32 {
        MODES
            .iter()
            .position(|mode| *mode == self.mode)
            .unwrap_or(0) as i32
    }

    pub(super) fn set_mode(&mut self, index: usize) -> Option<()> {
        self.mode = (*MODES.get(index)?).into();
        Some(())
    }

    pub(super) fn dark(&self, system: impl FnOnce() -> bool) -> bool {
        match self.mode.as_str() {
            "light" => false,
            "dark" => true,
            _ => system(),
        }
    }

    pub(super) fn language(&self) -> &str {
        &self.language
    }

    pub(super) fn language_index(&self, host: &str) -> i32 {
        let selected = if self.language.is_empty() {
            host
        } else {
            &self.language
        };
        LANGUAGES
            .iter()
            .position(|(code, _)| *code == selected)
            .map_or(0, |index| index as i32 + 1)
    }

    pub(super) fn set_language(&mut self, index: usize) -> Option<()> {
        self.language = match index {
            0 => "system",
            _ => LANGUAGES.get(index - 1)?.0,
        }
        .into();
        Some(())
    }

    pub(super) fn accent_index(&self) -> i32 {
        if self.accent.is_empty() {
            return 0;
        }
        ACCENTS
            .iter()
            .position(|(name, _, _)| *name == self.accent)
            .unwrap_or(ACCENTS.len()) as i32
    }

    pub(super) fn set_accent(&mut self, index: usize) -> Option<()> {
        let (name, _, _) = ACCENTS.get(index)?;
        self.accent = if index == 0 {
            String::new()
        } else {
            (*name).into()
        };
        Some(())
    }

    pub(super) fn custom(&self) -> &str {
        if self.accent.starts_with('#') {
            &self.accent
        } else {
            ""
        }
    }

    pub(super) fn set_custom(&mut self, input: &str) -> Option<()> {
        self.accent = format!("#{:06x}", parse_color(input)?);
        Some(())
    }

    pub(super) fn color(&self, dark: bool) -> Option<u32> {
        if self.accent.is_empty() {
            return None;
        }
        ACCENTS
            .iter()
            .find(|(name, _, _)| *name == self.accent)
            .map(|(_, light, night)| if dark { *night } else { *light })
            .or_else(|| parse_color(&self.accent))
    }

    pub(super) fn sanitize(&mut self) {
        if !MODES.contains(&self.mode.as_str()) {
            self.mode.clear();
        }
        if self.language != "system" && !LANGUAGES.iter().any(|(code, _)| *code == self.language) {
            self.language.clear();
        }
        if self.color(false).is_none() {
            self.accent.clear();
        }
    }
}

fn parse_color(input: &str) -> Option<u32> {
    let input = input.trim();
    let digits = input.strip_prefix('#').unwrap_or(input);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        3 => {
            let red = (value >> 8) * 17;
            let green = ((value >> 4) & 15) * 17;
            let blue = (value & 15) * 17;
            Some((red << 16) | (green << 8) | blue)
        }
        6 => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_color_and_language_keep_their_independent_preferences() {
        let mut panel = PanelAppearance::default();
        assert_eq!(panel.language_index("fa"), 4);
        panel.set_language(0).unwrap();
        assert_eq!(panel.language(), "system");
        assert_eq!(panel.language_index("fa"), 0);
        panel.set_mode(2).unwrap();
        assert!(panel.dark(|| false));
        panel.set_custom(" #a5F ").unwrap();
        assert_eq!(panel.custom(), "#aa55ff");
        assert_eq!(panel.color(true), Some(0xaa55ff));
        assert!(panel.set_custom("rgba(0,0,0,0)").is_none());
        assert_eq!(panel.custom(), "#aa55ff");
        panel.set_accent(1).unwrap();
        assert_eq!(panel.color(true), Some(0x0a84ff));
        panel.set_accent(0).unwrap();
        assert_eq!(panel.color(true), None);
    }
}
