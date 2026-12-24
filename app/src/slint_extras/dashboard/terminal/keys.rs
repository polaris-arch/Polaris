use std::time::{Duration, Instant};

#[derive(Default)]
enum Modifier {
    #[default]
    Off,
    Armed(Instant),
    Locked,
}

impl Modifier {
    fn toggle(&mut self, now: Instant) {
        *self = match self {
            Self::Off => Self::Armed(now),
            Self::Armed(then) if now.duration_since(*then) < Duration::from_millis(300) => {
                Self::Locked
            }
            Self::Armed(_) | Self::Locked => Self::Off,
        };
    }

    fn active(&self) -> bool {
        !matches!(self, Self::Off)
    }

    fn state(&self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Armed(_) => 1,
            Self::Locked => 2,
        }
    }
}

#[derive(Default)]
pub(super) struct KeyBar {
    control: Modifier,
    alt: Modifier,
}

impl KeyBar {
    pub(super) fn states(&self) -> (i32, i32) {
        (self.control.state(), self.alt.state())
    }

    pub(super) fn toggle(&mut self, kind: &str, now: Instant) -> bool {
        let modifier = match kind {
            "bar-control" => &mut self.control,
            "bar-alt" => &mut self.alt,
            _ => return false,
        };
        modifier.toggle(now);
        true
    }

    pub(super) fn consume(&mut self) -> bool {
        let before = self.states();
        for modifier in [&mut self.control, &mut self.alt] {
            if matches!(modifier, Modifier::Armed(_)) {
                *modifier = Modifier::Off;
            }
        }
        self.states() != before
    }

    pub(super) fn encode(
        &self,
        kind: &str,
        text: &str,
        (shift, alt, control): (bool, bool, bool),
        application_cursor: bool,
    ) -> Vec<u8> {
        let control_active = control || self.control.active();
        let alt = alt || self.alt.active();
        let modifier = 1 + u8::from(shift) + u8::from(alt) * 2 + u8::from(control_active) * 4;
        let cursor_key = match kind {
            "up" => Some('A'),
            "down" => Some('B'),
            "right" => Some('C'),
            "left" => Some('D'),
            "home" => Some('H'),
            "end" => Some('F'),
            _ => None,
        };
        if let Some(key) = cursor_key {
            return if modifier > 1 {
                format!("\x1b[1;{modifier}{key}").into_bytes()
            } else if application_cursor && matches!(key, 'A' | 'B' | 'C' | 'D') {
                format!("\x1bO{key}").into_bytes()
            } else {
                format!("\x1b[{key}").into_bytes()
            };
        }
        let function_key = match kind {
            "f1" => Some('P'),
            "f2" => Some('Q'),
            "f3" => Some('R'),
            "f4" => Some('S'),
            _ => None,
        };
        if let Some(key) = function_key {
            return if modifier > 1 {
                format!("\x1b[1;{modifier}{key}").into_bytes()
            } else {
                format!("\x1bO{key}").into_bytes()
            };
        }
        let tilde_key = match kind {
            "insert" => Some(2),
            "delete" => Some(3),
            "page-up" => Some(5),
            "page-down" => Some(6),
            "f5" => Some(15),
            "f6" => Some(17),
            "f7" => Some(18),
            "f8" => Some(19),
            "f9" => Some(20),
            "f10" => Some(21),
            "f11" => Some(23),
            "f12" => Some(24),
            _ => None,
        };
        if let Some(key) = tilde_key {
            return if modifier > 1 {
                format!("\x1b[{key};{modifier}~").into_bytes()
            } else {
                format!("\x1b[{key}~").into_bytes()
            };
        }
        let mut data = match kind {
            "text" if control_active => match text.as_bytes() {
                [b' '] => vec![0],
                [b'?'] => vec![127],
                [byte] if (b'@'..=b'_').contains(&byte.to_ascii_uppercase()) => vec![byte & 31],
                _ if control => Vec::new(),
                _ => text.as_bytes().to_vec(),
            },
            // A physical modifier can carry Slint's own named key code as text.
            "text" if alt && text.chars().any(char::is_control) => Vec::new(),
            "text" => text.as_bytes().to_vec(),
            "enter" => vec![b'\r'],
            "escape" => vec![0x1b],
            "backspace" if control_active => vec![8],
            "backspace" => vec![127],
            "tab" if shift => b"\x1b[Z".to_vec(),
            "tab" => vec![b'\t'],
            _ => Vec::new(),
        };
        if alt && !data.is_empty() {
            data.insert(0, 0x1b);
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: (bool, bool, bool) = (false, false, false);

    #[test]
    fn one_press_applies_to_one_key_and_double_press_locks_until_toggled() {
        let mut bar = KeyBar::default();
        let start = Instant::now();
        assert!(bar.toggle("bar-control", start));
        assert_eq!(bar.encode("text", "c", PLAIN, false), [3]);
        assert!(bar.consume());
        assert_eq!(bar.states(), (0, 0));
        bar.toggle("bar-alt", start);
        bar.toggle("bar-alt", start + Duration::from_millis(100));
        assert_eq!(bar.encode("tab", "", PLAIN, false), [0x1b, 9]);
        assert!(!bar.consume());
        assert_eq!(bar.states(), (0, 2));
        bar.toggle("bar-alt", start + Duration::from_millis(150));
        assert_eq!(bar.states(), (0, 0));
    }

    #[test]
    fn combined_modifiers_apply_to_navigation_and_unicode_is_preserved() {
        let mut bar = KeyBar::default();
        let now = Instant::now();
        bar.toggle("bar-control", now);
        bar.toggle("bar-alt", now);
        assert_eq!(bar.encode("left", "", PLAIN, false), b"\x1b[1;7D");
        assert_eq!(bar.encode("text", " ", PLAIN, false), [0x1b, 0]);
        let text = "中";
        assert_eq!(bar.encode("text", text, PLAIN, false), "\x1b中".as_bytes());
    }

    #[test]
    fn physical_modifiers_encode_navigation_and_ignore_modifier_keys() {
        let bar = KeyBar::default();
        let control = (false, false, true);
        let alt = (false, true, false);
        let shift = (true, false, false);
        assert_eq!(bar.encode("up", "", PLAIN, false), b"\x1b[A");
        assert_eq!(bar.encode("up", "", PLAIN, true), b"\x1bOA");
        assert_eq!(bar.encode("up", "", control, true), b"\x1b[1;5A");
        assert_eq!(bar.encode("right", "", alt, false), b"\x1b[1;3C");
        assert_eq!(bar.encode("page-down", "", shift, false), b"\x1b[6;2~");
        assert_eq!(bar.encode("tab", "", shift, false), b"\x1b[Z");
        assert_eq!(bar.encode("text", "c", control, false), [3]);
        assert_eq!(bar.encode("text", "v", control, false), [22]);
        assert!(bar.encode("text", "\x11", control, false).is_empty());
        assert!(bar.encode("text", "\x12", alt, false).is_empty());
        assert!(bar.encode("unknown", "no", PLAIN, false).is_empty());
    }
}
