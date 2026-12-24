//! Style literal matches in text already projected for the Logs surface.

use std::ops::Range;

use i_slint_core::styled_text::{get_raw_text, parse_markdown};
use slint::{SharedString, StyledText};

use crate::LogTextHighlight;

// The Slint 1.19.1 compiler uses this marker for @markdown string
// interpolation. The template contains only markers and styling, never log text.
const ARGUMENT: char = '\u{e541}';
// Bound the number of native style spans in one row, preserving all its text.
const MAX_MARKS: usize = 128;

pub(super) fn highlight(message: SharedString, search: SharedString) -> LogTextHighlight {
    let query = search.trim().to_lowercase();
    if query.is_empty() {
        return LogTextHighlight::default();
    }
    let ranges = match_ranges(message.as_str(), &query);
    if ranges.is_empty() {
        return LogTextHighlight::default();
    }

    let mut template = String::new();
    let mut args = Vec::new();
    let mut cursor = 0;
    for range in ranges {
        template.push(ARGUMENT);
        args.push(StyledText::from_plain_text(&message[cursor..range.start]));
        template.push_str("**");
        template.push(ARGUMENT);
        template.push_str("**");
        args.push(StyledText::from_plain_text(&message[range.clone()]));
        cursor = range.end;
    }
    template.push(ARGUMENT);
    args.push(StyledText::from_plain_text(&message[cursor..]));

    let text = parse_markdown(&template, &args);
    if get_raw_text(&text).as_ref() != message.as_str() {
        return LogTextHighlight::default();
    }
    LogTextHighlight { active: true, text }
}

fn match_ranges(message: &str, query: &str) -> Vec<Range<usize>> {
    let lowercase = message.to_lowercase();
    let mut matches = lowercase.match_indices(query).peekable();
    if matches.peek().is_none() {
        return Vec::new();
    }
    let boundaries = (!message.is_ascii()).then(|| {
        // Lowercasing may expand a scalar to several. Render the original
        // scalar as a unit when a hit lands inside its lowercase expansion.
        let mut folded_offset = 0;
        message
            .char_indices()
            .map(|(original, character)| {
                let folded_start = folded_offset;
                folded_offset += character.to_lowercase().map(char::len_utf8).sum::<usize>();
                (folded_start, original)
            })
            .chain(std::iter::once((lowercase.len(), message.len())))
            .collect::<Vec<_>>()
    });
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (start, found) in matches {
        let end = start + found.len();
        let range = if let Some(boundaries) = &boundaries {
            let first = boundaries.partition_point(|(folded, _)| *folded <= start) - 1;
            let last = boundaries.partition_point(|(folded, _)| *folded < end);
            boundaries[first].1..boundaries[last].1
        } else {
            start..end
        };
        if let Some(last) = ranges.last_mut().filter(|last| last.end >= range.start) {
            last.end = last.end.max(range.end);
        } else if ranges.len() == MAX_MARKS {
            break;
        } else {
            ranges.push(range);
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_multiple_literal_matches_without_rewriting_the_text() {
        let row = highlight("Notice: FOO and foo.".into(), " foo ".into());
        assert!(row.active);
        assert_eq!(
            row.text,
            StyledText::from_markdown("Notice: **FOO** and **foo**.").unwrap()
        );
        let original = "  [x](http://fixture.invalid)\n**[a+b]** [A+B] \u{e541}\n";
        let row = highlight(original.into(), "[a+b]".into());
        assert!(row.active);
        assert_eq!(get_raw_text(&row.text), original);
        assert_eq!(match_ranges(original, "[a+b]").len(), 2);
    }

    #[test]
    fn preserves_unicode_offsets_and_leaves_unmatched_rows_plain() {
        let message = "🙂 İ | i | ПРИВЕТ | ΣΟΣ";
        let selected: Vec<_> = match_ranges(message, "i")
            .into_iter()
            .map(|range| &message[range])
            .collect();
        assert_eq!(selected, ["İ", "i"]);
        for query in ["привет", "σος"] {
            let row = highlight(message.into(), query.into());
            assert!(row.active);
            assert_eq!(get_raw_text(&row.text), message);
        }
        assert!(!highlight("visible".into(), "".into()).active);
        assert!(!highlight("visible".into(), "missing".into()).active);
    }

    #[test]
    fn keeps_the_entire_message_when_the_style_span_budget_is_reached() {
        let message = "Aa 🐾 ".repeat(MAX_MARKS + 8);
        assert_eq!(match_ranges(&message, "a").len(), MAX_MARKS);
        let row = highlight(message.as_str().into(), "a".into());
        assert!(row.active);
        assert_eq!(get_raw_text(&row.text), message);
    }
}
