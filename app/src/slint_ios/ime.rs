//! UIKit ranges count UTF-16 code units. The Slint 1.19 input-method
//! bridge expects byte offsets, and replacement offsets relative to its caret.
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Edit<'a> {
    Preview {
        marked: &'a str,
        selection: Range<i32>,
        caret: Option<i32>,
    },
    Commit {
        replacement: Option<(Range<i32>, &'a str)>,
        selection: Range<i32>,
    },
}

pub(crate) fn utf16_offset(text: &str, byte: usize) -> Option<usize> {
    Some(text.get(..byte)?.encode_utf16().count())
}

pub(crate) fn keyboard_blocks_touch(rect: [f32; 4], phase: u8, x: f32, y: f32) -> bool {
    let [left, top, width, height] = rect;
    phase != 3 && x >= left && x < left + width && y >= top && y < top + height
}

fn byte_offset(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (byte, scalar) in text.char_indices() {
        if units == utf16 {
            return Some(byte);
        }
        units += scalar.len_utf16();
        if units > utf16 {
            return None;
        }
    }
    (units == utf16).then_some(text.len())
}

fn byte_range(text: &str, utf16: Range<usize>) -> Option<Range<usize>> {
    if utf16.start > utf16.end {
        return None;
    }
    Some(byte_offset(text, utf16.start)?..byte_offset(text, utf16.end)?)
}

/// Translate a final UIKit text or marked-text update without replacing
/// surrounding text. A malformed UTF-16 boundary never reaches Slint.
pub(crate) fn translate<'a>(
    committed: &str,
    caret: usize,
    text: &'a str,
    selection: Range<usize>,
    marked: Option<Range<usize>>,
) -> Option<Edit<'a>> {
    let selection = byte_range(text, selection)?;
    if let Some(marked) = marked {
        let range = byte_range(text, marked)?;
        let before = &text[..range.start];
        let after = &text[range.end..];
        let pure_insertion = committed
            .strip_prefix(before)
            .is_some_and(|remaining| remaining == after);
        return if pure_insertion {
            let start = selection.start.clamp(range.start, range.end) - range.start;
            let end = selection.end.clamp(range.start, range.end) - range.start;
            Some(Edit::Preview {
                marked: &text[range.clone()],
                selection: i32::try_from(start).ok()?..i32::try_from(end).ok()?,
                caret: Some(i32::try_from(range.start).ok()?),
            })
        } else {
            // Slint changes the committed value immediately if a replacement
            // range is attached to UpdateComposition. UIKit still owns this
            // provisional replacement. The final snapshot commits it once.
            Some(Edit::Preview {
                marked: "",
                selection: 0..0,
                caret: None,
            })
        };
    }

    let selection = i32::try_from(selection.start).ok()?..i32::try_from(selection.end).ok()?;
    if committed == text {
        return Some(Edit::Commit {
            replacement: None,
            selection,
        });
    }

    let prefix: usize = committed
        .chars()
        .zip(text.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let suffix: usize = committed[prefix..]
        .chars()
        .rev()
        .zip(text[prefix..].chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    let caret = i32::try_from(caret).ok()?;
    let start = i32::try_from(prefix).ok()? - caret;
    let end = i32::try_from(committed.len() - suffix).ok()? - caret;
    Some(Edit::Commit {
        replacement: Some((start..end, &text[prefix..text.len() - suffix])),
        selection,
    })
}

/// Independent from the drawable epoch: keyboard-driven layout can renew
/// the surface without changing which native editing session owns the field.
#[derive(Default)]
pub(crate) struct Session<T> {
    pub(crate) revision: u64,
    generation: u64,
    pub(crate) current: Option<(u64, T)>,
}

impl<T> Session<T> {
    pub(crate) fn begin(&mut self, value: T) {
        self.generation += 1;
        self.revision += 1;
        self.current = Some((self.generation, value));
    }

    pub(crate) fn update(&mut self, value: T) {
        if let Some((_, current)) = self.current.as_mut() {
            *current = value;
            self.revision += 1;
        }
    }

    pub(crate) fn end(&mut self) {
        if self.current.take().is_some() {
            self.revision += 1;
        }
    }

    pub(crate) fn get(&self, token: u64) -> Option<&T> {
        self.current
            .as_ref()
            .filter(|(generation, _)| *generation == token)
            .map(|(_, value)| value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_update_cannot_resurrect_an_ended_editor() {
        let mut session = Session::default();
        session.begin("first");
        let token = session.current.unwrap().0;
        session.update("caret moved");
        assert_eq!(session.get(token), Some(&"caret moved"));
        session.end();
        let closed_revision = session.revision;
        session.update("late layout");
        assert_eq!(session.revision, closed_revision);
        assert_eq!(session.get(token), None);
        session.begin("new field");
        assert_ne!(session.current.unwrap().0, token);
        assert_eq!(session.get(token), None);
    }

    #[test]
    fn utf16_ranges_preserve_supplementary_scalars() {
        assert_eq!(utf16_offset("A🙂漢", 5), Some(3));
        assert_eq!(utf16_offset("A🙂漢", 2), None);
        assert_eq!(byte_range("A🙂漢", 1..3), Some(1..5));
        assert_eq!(byte_range("A🙂漢", 2..3), None);
        assert_eq!(byte_range("A🙂漢", 3..2), None);
        assert_eq!(byte_range("A🙂漢", 0..5), None);
    }

    #[test]
    fn insert_and_commit_cjk_in_surrounding_text() {
        assert_eq!(
            translate("A🙂Z", 5, "A🙂zhongZ", 4..7, Some(3..8)),
            Some(Edit::Preview {
                marked: "zhong",
                selection: 1..4,
                caret: Some(5),
            }),
        );
        assert_eq!(
            translate("A🙂Z", 5, "A🙂中Z", 4..4, None),
            Some(Edit::Commit {
                replacement: Some((0..0, "中")),
                selection: 8..8,
            }),
        );
    }

    #[test]
    fn validates_japanese_and_korean_marks_and_finishes_exactly() {
        for (marked, committed) in [("かん", "漢"), ("하", "한")] {
            assert_eq!(
                translate("x/", 1, &format!("x{marked}/"), 3..3, Some(1..3)),
                Some(Edit::Preview {
                    marked,
                    selection: 6..6,
                    caret: Some(1),
                }),
            );
            assert_eq!(
                translate("x/", 1, &format!("x{committed}/"), 2..2, None),
                Some(Edit::Commit {
                    replacement: Some((0..0, committed)),
                    selection: 4..4,
                }),
            );
        }
    }

    #[test]
    fn a_floating_keyboard_blocks_pointer_changes_but_can_cancel_its_old_touch() {
        let keyboard = [240., 300., 196., 174.];
        for phase in [0, 1, 2] {
            assert!(keyboard_blocks_touch(keyboard, phase, 300., 330.));
            assert!(!keyboard_blocks_touch(keyboard, phase, 220., 330.));
        }
        assert!(!keyboard_blocks_touch(keyboard, 3, 300., 330.));
        assert!(!keyboard_blocks_touch([0.; 4], 0, 0., 0.));
    }

    #[test]
    fn replacing_current_selection_waits_for_unmark() {
        assert_eq!(
            translate("A字Z", 4, "AzhongZ", 6..6, Some(1..6)),
            Some(Edit::Preview {
                marked: "",
                selection: 0..0,
                caret: None,
            }),
        );
        assert_eq!(
            translate("A字Z", 4, "A中Z", 2..2, None),
            Some(Edit::Commit {
                replacement: Some((-3..0, "中")),
                selection: 4..4,
            }),
        );
        assert_eq!(
            translate("A字Z", 4, "A字Z", 1..2, None),
            Some(Edit::Commit {
                replacement: None,
                selection: 1..4,
            }),
        );
    }

    #[test]
    fn replacement_deletion_and_paste_keep_unrelated_text() {
        assert_eq!(
            translate("🙂🙂z", 4, "🙂z", 2..2, None),
            Some(Edit::Commit {
                replacement: Some((0..4, "")),
                selection: 4..4,
            }),
        );
        assert_eq!(
            translate("a\u{301}z", 3, "a\u{301}\nعz", 4..4, None),
            Some(Edit::Commit {
                replacement: Some((0..0, "\nع")),
                selection: 6..6,
            }),
        );
    }

    #[test]
    fn resuming_selection_only_clears_prior_preview_without_writing() {
        assert_eq!(
            translate("A🙂Z", 1, "A🙂Z", 1..3, None),
            Some(Edit::Commit {
                replacement: None,
                selection: 1..5,
            }),
        );
        assert!(translate("A🙂Z", 1, "A🙂Z", 2..3, Some(2..3)).is_none());
    }
}
