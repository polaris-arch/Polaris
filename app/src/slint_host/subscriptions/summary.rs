//! Display-safe metadata and progress for the currently selected subscription group.

use polaris_slint_desktop_surface::{Dashboard, NodeSubscriptionSummary};
use serde_json::Value;
use slint::SharedString;

use super::{failure_detail, rows};
use crate::{
    i18n::Lang,
    runtime::{
        config::{ConfigPublicationCursor, ConfigPublicationRead},
        subscription_scheduler::{automatic_update_interval_hours, now_ms, rfc3339_to_epoch_ms},
        AppRuntime,
    },
    slint_host::{home_details::format_bytes, relative_update, services::Services, words},
};

#[derive(Default)]
pub(super) struct SummaryReader {
    cursor: ConfigPublicationCursor,
    scope: String,
    saved: Option<(u64, SavedSummary)>,
}

struct SavedSummary {
    name: SharedString,
    count: usize,
    auto_update: bool,
    interval_hours: Option<u64>,
    updated_at: Option<u64>,
    expire: Option<u64>,
    used: u128,
    quota: Option<u64>,
}

impl SummaryReader {
    pub(super) fn clear(&mut self, ui: &Dashboard) {
        if !self.scope.is_empty() {
            *self = Self::default();
            ui.set_node_subscription_summary(NodeSubscriptionSummary::default());
        }
    }

    pub(super) fn refresh(
        &mut self,
        state: &AppRuntime,
        services: &Services,
        id: &str,
        lang: Lang,
        refreshing_id: Option<&str>,
        menu_blocked: bool,
    ) -> NodeSubscriptionSummary {
        if self.scope != id {
            self.scope = id.to_owned();
            self.cursor = ConfigPublicationCursor::default();
            self.saved = None;
        }
        match state
            .config()
            .observe_published_projection(&mut self.cursor, |config| {
                let subscriptions = config["subscriptions"].as_array().into_iter().flatten();
                let entry = subscriptions
                    .clone()
                    .find(|row| row["id"].as_str() == Some(id));
                let ids = subscriptions
                    .filter_map(|row| row["id"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>();
                let saved = entry.map(|row| SavedSummary::project(config, row, id));
                (saved, ids)
            }) {
            ConfigPublicationRead::Snapshot {
                revision,
                value: (saved, ids),
                ..
            } => {
                self.saved = saved.map(|saved| (revision, saved));
                services.retain_subscription_activity(|id| ids.iter().any(|saved| saved == id));
            }
            ConfigPublicationRead::Unavailable => self.saved = None,
            ConfigPublicationRead::Unchanged => {}
        }
        self.saved
            .as_ref()
            .map_or_else(NodeSubscriptionSummary::default, |(revision, saved)| {
                let progress = services.subscription_progress(id);
                NodeSubscriptionSummary {
                    revision: revision.to_string().into(),
                    ..saved.display(
                        lang,
                        id,
                        progress.as_ref(),
                        refreshing_id,
                        menu_blocked,
                        now_ms(),
                    )
                }
            })
    }
}

impl SavedSummary {
    fn project(config: &Value, subscription: &Value, id: &str) -> Self {
        let usage = &subscription["userInfo"];
        let bytes = |key: &str| u128::from(usage[key].as_u64().unwrap_or_default());
        Self {
            name: subscription["name"].as_str().unwrap_or_default().into(),
            count: rows(config, "servers")
                .filter(|node| node["subscriptionId"].as_str() == Some(id))
                .count(),
            auto_update: subscription["autoUpdate"].as_bool() == Some(true),
            interval_hours: automatic_update_interval_hours(config),
            updated_at: subscription["lastUpdated"]
                .as_str()
                .and_then(rfc3339_to_epoch_ms),
            expire: usage["expire"].as_u64().filter(|seconds| *seconds > 0),
            used: bytes("upload") + bytes("download"),
            quota: usage["total"].as_u64().filter(|total| *total > 0),
        }
    }

    fn display(
        &self,
        lang: Lang,
        id: &str,
        progress: Option<&Value>,
        refreshing_id: Option<&str>,
        menu_blocked: bool,
        now: u64,
    ) -> NodeSubscriptionSummary {
        let text = |key| words(lang, "nodes", key);
        let (status, hint, status_tone) = if !self.auto_update {
            (text("subManualUpdate").to_owned(), "", 0)
        } else {
            match self.interval_hours {
                None => (
                    text("subAutoUpdatePaused").to_owned(),
                    text("subAutoUpdateMasterOffHint"),
                    1,
                ),
                Some(0) => (
                    text("subAutoUpdateStartupOnly").to_owned(),
                    text("subAutoUpdateStartupOnlyHint"),
                    2,
                ),
                Some(hours) => (
                    text("subAutoUpdateEvery").replace("{{h}}", &hours.to_string()),
                    text("subAutoUpdateActiveHint"),
                    2,
                ),
            }
        };
        let phase = match progress.and_then(|frame| frame["phase"].as_str()) {
            None | Some("failed") if refreshing_id == Some(id) => Some("fetching"),
            phase => phase,
        };
        let (status, busy) = match phase {
            Some("fetching") => (text("subUpdatingFetching").to_owned(), true),
            Some("providers") => {
                let frame = progress.expect("a phase comes from a progress frame");
                (
                    text("subUpdatingProviders")
                        .replace(
                            "{{done}}",
                            &frame["done"].as_u64().unwrap_or_default().to_string(),
                        )
                        .replace(
                            "{{total}}",
                            &frame["total"].as_u64().unwrap_or_default().to_string(),
                        ),
                    true,
                )
            }
            Some("reconciling") => (text("subUpdatingReconciling").to_owned(), true),
            _ => (status, false),
        };
        let failure =
            progress
                .filter(|_| phase == Some("failed"))
                .map_or_else(String::new, |frame| {
                    format!(
                        "{}\n{}",
                        text("subUpdateFailed"),
                        failure_detail(lang, frame)
                    )
                });
        let (quota, ratio, usage_warn) = self.quota.map_or_else(
            || (String::new(), 0.0, false),
            |total| {
                (
                    format!(
                        "\u{2066}{} / {}\u{2069}",
                        format_bytes(self.used),
                        format_bytes(u128::from(total))
                    ),
                    (self.used as f64 / total as f64).min(1.0) as f32,
                    self.used * 100 >= u128::from(total) * 85,
                )
            },
        );
        let expiry = self
            .expire
            .and_then(polaris_stats_engine::aggregator::utc_date_from_seconds)
            .map_or_else(String::new, |date| {
                text("subExpiry").replace("{{date}}", &format!("\u{2066}{date}\u{2069}"))
            });
        NodeSubscriptionSummary {
            id: id.into(),
            revision: SharedString::default(),
            name: self.name.clone(),
            node_count: self.count.to_string().into(),
            status: status.into(),
            hint: if busy || hint.is_empty() {
                SharedString::default()
            } else {
                hint.replace(
                    "{{h}}",
                    &self.interval_hours.unwrap_or_default().to_string(),
                )
                .into()
            },
            status_tone: if busy { 1 } else { status_tone },
            refreshed: self.updated_at.map_or_else(SharedString::default, |time| {
                relative_update(lang, time, now).into()
            }),
            expiry: expiry.into(),
            quota: quota.into(),
            ratio,
            usage_warn,
            failure: failure.into(),
            busy: busy || refreshing_id.is_some() || menu_blocked,
            menu_blocked,
            refresh: text("subRefresh").into(),
            edit: text("subEditTitle").into(),
            more: text("subMenu").into(),
            rename: text("subRename").into(),
            edit_url: text("subEditUrl").into(),
            copy_url: text("subCopyUrl").into(),
            interval: text("subInterval").into(),
            remove: text("subDeleteTitle").into(),
            remove_with_count: text("subDeleteWithCount")
                .replace("{{count}}", &self.count.to_string())
                .into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscription_summary_uses_actual_metadata_and_does_not_invent_quota_or_expiry() {
        let config = json!({
            "autoUpdateSubscriptionOnStart": true,
            "subscriptionUpdateIntervalHours": 0,
            "servers": [
                {"subscriptionId": "selected"},
                {"subscriptionId": "other"}
            ]
        });
        let no_provider_metadata = json!({"name": "Selected", "autoUpdate": true});
        let saved = SavedSummary::project(&config, &no_provider_metadata, "selected");
        let view = saved.display(Lang::EnUS, "selected", None, None, false, 0);
        assert_eq!(view.node_count.as_str(), "1");
        assert!(view.remove_with_count.contains('1'));
        assert!(!view.remove_with_count.contains("{{count}}"));
        assert!(view.refreshed.is_empty());
        assert!(view.quota.is_empty());
        assert!(view.expiry.is_empty());
        assert_eq!(
            view.status.as_str(),
            words(Lang::EnUS, "nodes", "subAutoUpdateStartupOnly")
        );

        let provider = json!({
            "name": "Selected", "lastUpdated": "2026-12-23T00:00:00Z",
            "userInfo": {"upload": 50, "download": 800, "total": 1000, "expire": 1797984000}
        });
        let saved = SavedSummary::project(&config, &provider, "selected");
        let now = rfc3339_to_epoch_ms("2026-12-23T02:00:00Z").unwrap();
        let progress = json!({"phase": "providers", "done": 1, "total": 2});
        let view = saved.display(Lang::EnUS, "selected", Some(&progress), None, false, now);
        assert!(view.status.contains("1/2"));
        assert!(view.busy);
        assert!(!view.menu_blocked);
        assert_eq!(view.refreshed.as_str(), "2h ago");
        assert!(!view.expiry.is_empty());
        assert_eq!(view.quota.as_str(), "\u{2066}850 B / 1000 B\u{2069}");
        assert!(view.usage_warn);

        let mut plan = provider;
        plan["userInfo"] = json!({
            "download": 12_800_000, "total": 120 * 1024 * 1024, "expire": 8_640_000_000_000_u64
        });
        let saved = SavedSummary::project(&config, &plan, "selected");
        let view = saved.display(Lang::EnUS, "selected", None, None, false, now);
        assert!(view.quota.contains("12.2 MB / 120 MB"));
        assert!(view.expiry.contains("+275760-09-13"));
        assert!(!view.usage_warn);

        let refreshing = saved.display(Lang::EnUS, "selected", None, Some("selected"), false, now);
        assert!(refreshing.busy && !refreshing.menu_blocked);
        assert_eq!(
            refreshing.status.as_str(),
            words(Lang::EnUS, "nodes", "subUpdatingFetching")
        );
        let other = saved.display(Lang::EnUS, "selected", None, Some("other"), false, now);
        assert_eq!(other.status, view.status);
        assert_eq!(other.quota, view.quota);
        let failed = json!({"phase": "failed"});
        let retry = saved.display(
            Lang::EnUS,
            "selected",
            Some(&failed),
            Some("selected"),
            false,
            now,
        );
        assert_eq!(retry.status, refreshing.status);
        assert!(retry.failure.is_empty());
        let editing = saved.display(Lang::EnUS, "selected", None, None, true, now);
        assert!(editing.busy && editing.menu_blocked);
    }
}
