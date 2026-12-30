//! Local display choices. They never edit routing, trigger publication or enter a backup.
use polaris_store::{ConfigFs, StdFs};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NodeSort {
    #[default]
    Name,
    Latency,
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
struct SavedPreferences {
    sort: NodeSort,
    #[serde(default)]
    node_list: bool,
    // Only an explicit choice in the unlocked native Logs page can show addresses.
    // A missing preference or a legacy Web handoff is not that choice.
    #[serde(default)]
    show_log_addresses: bool,
}

pub(crate) struct ViewPreferences {
    path: PathBuf,
    current: Mutex<SavedPreferences>,
}

impl ViewPreferences {
    pub(crate) fn new(config_dir: &Path) -> Self {
        // Keep the existing per-profile file and its sort field across the upgrade.
        let path = config_dir.join(".node-sort.json");
        let current = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                log::warn!("could not read local view preferences: {error}");
                SavedPreferences::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => SavedPreferences::default(),
            Err(error) => {
                log::warn!("could not open local view preferences: {error}");
                SavedPreferences::default()
            }
        };
        Self {
            path,
            current: Mutex::new(current),
        }
    }

    pub(crate) fn node_sort(&self) -> NodeSort {
        self.current.lock().map(|p| p.sort).unwrap_or_default()
    }

    pub(crate) fn set_node_sort(&self, sort: NodeSort) -> Result<(), String> {
        self.update(|p| p.sort = sort)
    }

    pub(crate) fn node_list(&self) -> bool {
        self.current.lock().is_ok_and(|p| p.node_list)
    }

    pub(crate) fn set_node_list(&self, list: bool) -> Result<(), String> {
        self.update(|p| p.node_list = list)
    }

    pub(crate) fn redact_logs(&self) -> bool {
        !self.current.lock().is_ok_and(|p| p.show_log_addresses)
    }

    pub(crate) fn set_redact_logs(&self, redact: bool) -> Result<(), String> {
        self.update(|p| p.show_log_addresses = !redact)
    }

    fn update(&self, change: impl FnOnce(&mut SavedPreferences)) -> Result<(), String> {
        let mut current = self.current.lock().map_err(|error| error.to_string())?;
        let mut next = *current;
        change(&mut next);
        if *current != next {
            let content = serde_json::to_string(&next).map_err(|error| error.to_string())?;
            StdFs
                .write_atomic(&self.path, &content)
                .map_err(|error| error.to_string())?;
            *current = next;
        }
        Ok(())
    }
}

/// Stable sorting preserves the incoming order of equal measured nodes.
pub(crate) fn compare_nodes(
    order: NodeSort,
    (left, left_ms): (&str, Option<u32>),
    (right, right_ms): (&str, Option<u32>),
) -> Ordering {
    if order == NodeSort::Latency {
        match (left_ms, right_ms) {
            (Some(left), Some(right)) => return left.cmp(&right),
            (Some(_), None) => return Ordering::Less,
            (None, Some(_)) => return Ordering::Greater,
            (None, None) => {}
        }
    }
    name_order(left, right)
}

fn name_order(left: &str, right: &str) -> Ordering {
    // Skip a shared label or flag, stopping before the first digit.
    // A shared UTF-8 byte prefix can end in the middle of a character.
    let prefix = left
        .bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b && !a.is_ascii_digit())
        .count();
    let start = left.floor_char_boundary(prefix);
    let mut left = left[start..]
        .chars()
        .flat_map(char::to_lowercase)
        .peekable();
    let mut right = right[start..]
        .chars()
        .flat_map(char::to_lowercase)
        .peekable();
    loop {
        match (left.peek(), right.peek()) {
            (Some(a), Some(b)) if a.is_ascii_digit() && b.is_ascii_digit() => {
                // Compare significant lengths first, then the first differing digit.
                while left.next_if_eq(&'0').is_some() {}
                while right.next_if_eq(&'0').is_some() {}
                let mut order = Ordering::Equal;
                loop {
                    match (
                        left.next_if(char::is_ascii_digit),
                        right.next_if(char::is_ascii_digit),
                    ) {
                        (Some(a), Some(b)) => order = order.then(a.cmp(&b)),
                        (None, None) if order.is_eq() => break,
                        (None, None) => return order,
                        (a, b) => return a.cmp(&b),
                    }
                }
            }
            (Some(a), Some(b)) if a == b => {
                left.next();
                right.next();
            }
            (a, b) => return a.cmp(&b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_order_preserves_whole_numbers_and_unicode_prefixes() {
        assert_eq!(name_order("🇯🇵 东京19", "🇯🇵 东京101"), Ordering::Less);
        assert_eq!(name_order("香港002-a", "香港2-A"), Ordering::Equal);
        assert_eq!(name_order("香港0a", "香港0b"), Ordering::Less);
        assert_eq!(name_order("東京", "東亭"), Ordering::Less);
        assert_eq!(name_order("İ02", "i\u{307}2"), Ordering::Equal);
    }

    #[test]
    fn legacy_sort_keeps_addresses_private_and_display_choices_survive() {
        let dir = crate::test_support::TestDir::new("native-view-preferences-");
        std::fs::write(dir.join(".node-sort.json"), r#"{"sort":"latency"}"#).unwrap();
        let prefs = ViewPreferences::new(&dir);
        assert_eq!(prefs.node_sort(), NodeSort::Latency);
        assert!(!prefs.node_list());
        assert!(prefs.redact_logs());
        prefs.set_node_list(true).unwrap();
        prefs.set_redact_logs(false).unwrap();
        prefs.set_node_sort(NodeSort::Name).unwrap();
        let restored = ViewPreferences::new(&dir);
        assert_eq!(restored.node_sort(), NodeSort::Name);
        assert!(restored.node_list());
        assert!(!restored.redact_logs());
        restored.set_redact_logs(true).unwrap();
        assert!(ViewPreferences::new(&dir).redact_logs());
    }
}
