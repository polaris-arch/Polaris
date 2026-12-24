use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub(super) const CARDS: [&str; 5] = ["upload", "download", "status", "connections", "mode"];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(in crate::slint_extras::dashboard) struct Layout {
    order: Vec<String>,
    hidden: Vec<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            order: CARDS.map(str::to_owned).into(),
            hidden: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl Layout {
    pub(super) fn ordered(&self) -> Vec<&'static str> {
        let mut order = Vec::new();
        for card in self.order.iter().map(String::as_str).chain(CARDS) {
            if let Some(known) = CARDS.into_iter().find(|known| *known == card) {
                if !order.contains(&known) {
                    order.push(known);
                }
            }
        }
        order
    }

    pub(super) fn visible(&self, card: &str) -> bool {
        !self.hidden.iter().any(|hidden| hidden == card)
    }

    pub(super) fn toggle(&mut self, card: &str) {
        if self.visible(card) {
            self.hidden.push(card.to_owned());
        } else {
            self.hidden.retain(|hidden| hidden != card);
        }
    }

    pub(super) fn reorder(&mut self, card: &'static str, destination: usize) {
        let mut order = self.ordered();
        let Some(index) = order.iter().position(|value| *value == card) else {
            return;
        };
        if index == destination || destination >= order.len() {
            return;
        }
        order.remove(index);
        order.insert(destination, card);
        self.order.retain(|value| !CARDS.contains(&value.as_str()));
        self.order.splice(..0, order.into_iter().map(str::to_owned));
    }

    pub(super) fn reset(&mut self) {
        self.order.retain(|value| !CARDS.contains(&value.as_str()));
        self.order.splice(..0, CARDS.map(str::to_owned));
        self.hidden.retain(|value| !CARDS.contains(&value.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_future_data_preserve_independent_visibility_and_order() {
        let mut layout: Layout = serde_json::from_value(serde_json::json!({
            "order": ["status", "future", "status"],
            "hidden": ["upload", "future"],
            "futureOption": true
        }))
        .unwrap();
        assert_eq!(
            layout.ordered(),
            ["status", "upload", "download", "connections", "mode"]
        );
        assert!(!layout.visible("upload"));
        layout.reorder("status", 4);
        layout.toggle("upload");
        layout.reorder("mode", 0);
        assert_eq!(
            layout.ordered(),
            ["mode", "upload", "download", "connections", "status"]
        );
        assert!(layout.visible("upload"));
        let persisted = serde_json::to_value(&layout).unwrap();
        assert_eq!(
            serde_json::from_value::<Layout>(persisted.clone()).unwrap(),
            layout
        );
        assert_eq!(persisted["order"][5], "future");
        assert_eq!(persisted["futureOption"], true);
        layout.reset();
        assert_eq!(layout.ordered(), CARDS);
        assert!(CARDS.into_iter().all(|card| layout.visible(card)));
        assert_eq!(serde_json::to_value(layout).unwrap()["hidden"][0], "future");
    }
}
