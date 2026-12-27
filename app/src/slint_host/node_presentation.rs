//! The flag art and alias manifest are shared with the legacy picker. A flag
//! derived here labels a configured node name; it is not a measured exit.
use serde::Deserialize;
use slint::Image;
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

#[derive(Deserialize)]
struct Artwork {
    frame: String,
    fallback: String,
    bodies: HashMap<String, String>,
}

fn art() -> &'static Artwork {
    static ART: OnceLock<Artwork> = OnceLock::new();
    ART.get_or_init(|| {
        serde_json::from_str(include_str!("../../../ui/src/domain/flag-art.json"))
            .expect("valid shared flag artwork")
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Region {
    code: String,
    zh: Vec<String>,
    en: Vec<String>,
    #[serde(default)]
    no_alpha2: bool,
    #[serde(default)]
    patterns: Vec<String>,
}

#[derive(Clone, Copy)]
struct Alias {
    text: &'static str,
    latin: bool,
    forbidden_suffix: Option<&'static str>,
}

struct Names {
    by_initial: HashMap<char, Vec<Alias>>,
    codes: HashMap<String, (&'static str, bool)>,
}

fn names() -> &'static Names {
    static REGIONS: OnceLock<Vec<Region>> = OnceLock::new();
    static NAMES: OnceLock<Names> = OnceLock::new();

    NAMES.get_or_init(|| {
        let regions = REGIONS.get_or_init(|| {
            serde_json::from_str(include_str!("../../../ui/src/domain/flag-regions.json"))
                .expect("valid shared node-name regions")
        });
        let mut index = Names {
            by_initial: HashMap::new(),
            codes: HashMap::new(),
        };
        for region in regions {
            let mut add = |text: &'static str, latin, forbidden_suffix| {
                let Some(first) = text.chars().next() else {
                    return;
                };
                index.by_initial.entry(first).or_default().push(Alias {
                    text,
                    latin,
                    forbidden_suffix,
                });
                index.codes.insert(normalized(text), (&region.code, latin));
            };
            for text in &region.zh {
                add(text, false, None);
            }
            for text in &region.en {
                add(text, true, None);
            }
            if !region.no_alpha2 {
                add(&region.code, true, None);
            }
            for exact in &region.patterns {
                // The manifest's alpha-2 exception excludes a literal
                // suffix before checking the regular ASCII letter boundary.
                if let Some((token, forbidden)) = exact
                    .strip_suffix(")(?![a-z])")
                    .and_then(|pattern| pattern.split_once("(?!"))
                {
                    add(token, true, Some(forbidden));
                }
            }
        }
        for aliases in index.by_initial.values_mut() {
            aliases
                .sort_by_cached_key(|alias| std::cmp::Reverse(alias.text.encode_utf16().count()));
        }
        index
    })
}

fn separator(ch: char) -> bool {
    matches!(ch,
        '-' | '_' | '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn normalized(text: &str) -> String {
    text.chars().filter(|ch| !separator(*ch)).collect()
}

impl Alias {
    fn matches(self, after: &str) -> bool {
        if !self.latin {
            return after.starts_with(self.text);
        }
        let mut remainder = after;
        for (index, word) in self.text.split(' ').enumerate() {
            if index > 0 {
                remainder = remainder.trim_start_matches(separator);
            }
            let Some(next) = remainder.strip_prefix(word) else {
                return false;
            };
            remainder = next;
        }
        !remainder
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
            && !self
                .forbidden_suffix
                .is_some_and(|suffix| remainder.starts_with(suffix))
    }
}

fn emoji_region(name: &str) -> Option<&'static str> {
    let letter = |ch: char| {
        let n = ch as u32;
        (0x1f1e6..=0x1f1ff)
            .contains(&n)
            .then(|| (n - 0x1f1e6) as u8 + b'a')
    };
    let mut previous = None;
    for ch in name.chars() {
        let current = letter(ch);
        if let (Some(first), Some(second)) = (previous, current) {
            let code = [first, second];
            let code = std::str::from_utf8(&code).ok()?;
            return art()
                .bodies
                .get_key_value(code)
                .map(|(key, _)| key.as_str());
        }
        previous = current;
    }
    None
}

pub(crate) fn region_code(name: &str) -> Option<&'static str> {
    if let Some(explicit) = emoji_region(name) {
        return Some(explicit);
    }
    let lower = name.to_lowercase();
    let index = names();
    for (start, initial) in lower.char_indices() {
        let Some(aliases) = index.by_initial.get(&initial) else {
            continue;
        };
        let before = start
            .checked_sub(1)
            .and_then(|offset| lower.as_bytes().get(offset));
        for alias in aliases {
            if !alias.matches(&lower[start..]) {
                continue;
            }
            let Some((code, latin)) = index.codes.get(&normalized(alias.text)) else {
                continue;
            };
            if !latin || !before.is_some_and(u8::is_ascii_lowercase) {
                return Some(code);
            }
            // As in the legacy matcher, reject this inner-token hit and advance
            // one character; an overlapping region token may start there.
            break;
        }
    }
    None
}

thread_local! {
    static RENDERED: RefCell<HashMap<Option<&'static str>, Option<Image>>> =
        RefCell::new(HashMap::new());
}

fn image(key: Option<&'static str>) -> Option<Image> {
    RENDERED.with_borrow_mut(|cached| {
        cached
            .entry(key)
            .or_insert_with(|| {
                let artwork = art();
                let body = match key {
                    Some(code) => artwork.bodies.get(code)?,
                    None => &artwork.fallback,
                };
                let svg = artwork.frame.replace("{{body}}", body);
                Image::load_from_svg_data(svg.as_bytes()).ok()
            })
            .clone()
    })
}

pub(crate) fn node_flag(name: &str) -> Option<Image> {
    image(Some(region_code(name)?))
}

#[cfg(desktop)]
pub(crate) fn exit_flag(code: &str) -> Option<Image> {
    // An observed country must match the artwork directly, never a node name.
    let (key, _) = art().bodies.get_key_value(&code.to_ascii_lowercase())?;
    image(Some(key))
}

#[cfg(desktop)]
pub(crate) fn fallback_flag() -> Image {
    image(None).unwrap_or_default()
}
