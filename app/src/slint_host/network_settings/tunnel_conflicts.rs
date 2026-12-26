//! Settings projection of the existing startup tunnel-conflict observation.
use std::sync::Arc;

use polaris_slint_desktop_surface::NetworkSettingGroup;
use serde_json::Value;

use crate::runtime::proxy::{ProxyRuntime, TunnelConflictSnapshot};

use super::{group, words, Field, Kind, Lang, Row};

#[derive(Default)]
pub(super) struct View {
    report: Option<Arc<TunnelConflictSnapshot>>,
    reason_open: bool,
}

impl View {
    pub(super) fn refresh(&mut self, proxy: &ProxyRuntime) -> bool {
        let next = proxy.tunnel_conflict_snapshot();
        let unchanged = match (&self.report, &next) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return false;
        }
        self.reason_open = false;
        self.report = next;
        true
    }

    pub(super) fn toggle_reason(&mut self) {
        self.reason_open = !self.reason_open;
    }

    pub(super) fn group(&self, lang: Lang) -> NetworkSettingGroup {
        let report = self.report.as_deref().map(TunnelConflictSnapshot::to_wire);
        project(report.as_ref(), lang, self.reason_open)
    }
}

fn project(report: Option<&Value>, lang: Lang, reason_open: bool) -> NetworkSettingGroup {
    let text = |key| words(lang, &["settings", "tun", key]);
    let mut summary = Row {
        kind: Kind::Summary,
        description: text("tunnelConflictHint").into(),
        ..Row::default()
    };
    let mut details = Vec::new();
    match report.and_then(|value| value["status"].as_str()) {
        None | Some("notProbed") => {
            summary.value = text("tunnelConflictNotProbed").into();
        }
        Some("unsupported") => {
            let platform = match report.and_then(|value| value["platform"].as_str()) {
                Some("darwin") => "macOS",
                Some("win32") => "Windows",
                Some("linux") => "Linux",
                Some(other) => other,
                None => "",
            };
            summary.notice = text("tunnelConflictUnsupported")
                .replace("{{platform}}", platform)
                .into();
        }
        Some("probeFailed") => {
            summary.notice = text("tunnelConflictFailed").into();
            if let Some(reason) = report.and_then(|value| value["error"].as_str()) {
                details.push(action(
                    Field::ToggleTunnelConflictReason,
                    words(lang, &["settings", "coex", "reason"]),
                ));
                if reason_open {
                    details.push(Row {
                        kind: Kind::Summary,
                        value: reason.into(),
                        ..Row::default()
                    });
                }
            }
        }
        Some("probed") => {
            if let Some(conflicts) = report.and_then(|value| value["conflicts"].as_array()) {
                if !conflicts.is_empty() {
                    summary.notice = text("tunnelConflictFound")
                        .replace("{{count}}", &conflicts.len().to_string())
                        .into();
                    details.extend(conflicts.iter().filter_map(|record| {
                        let key = match record["kind"].as_str()? {
                            "fakeIpOverlap" => "tunnelConflictKindFakeIp",
                            "meshOverlap" => "tunnelConflictKindMesh",
                            "defaultRouteContended" => "tunnelConflictKindDefaultRoute",
                            "tunAddressOverlap" => "tunnelConflictKindTun",
                            _ => return None,
                        };
                        let interface = record["interface"].as_str()?;
                        let prefix = record["prefix"].as_str()?;
                        Some(Row {
                            kind: Kind::Summary,
                            value: format!("\u{2066}{interface} {prefix}\u{2069} · {}", text(key))
                                .into(),
                            ..Row::default()
                        })
                    }));
                } else if let Some(ranges) =
                    report.and_then(|value| value["foreignTunnels"].as_array())
                {
                    let (key, count) = if ranges.is_empty() {
                        (
                            "tunnelConflictNoBusinessRanges",
                            report
                                .and_then(|value| value["suppressedRoutes"].as_u64())
                                .unwrap_or_default(),
                        )
                    } else {
                        ("tunnelConflictNone", ranges.len() as u64)
                    };
                    summary.value = text(key).replace("{{count}}", &count.to_string()).into();
                }
            }
        }
        Some(_) => {}
    }
    if summary.notice.is_empty() && summary.value.is_empty() {
        summary.value = text("tunnelConflictUnavailable").into();
    }
    summary.notice_box = !summary.notice.is_empty();
    let mut rows = vec![summary];
    rows.extend(details);
    rows.push(action(
        Field::RefreshTunnelConflicts,
        words(lang, &["common", "refresh"]),
    ));
    group(text("tunnelConflictBlock"), rows)
}

fn action(field: Field, label: &str) -> Row {
    Row {
        field,
        kind: Kind::Action,
        value: label.into(),
        enabled: true,
        ..Row::default()
    }
}

#[cfg(test)]
mod tests {
    use slint::Model;

    use super::*;

    #[test]
    fn only_a_completed_probe_can_report_zero_conflicts() {
        let cases = [
            (None, "tunnelConflictNotProbed", false),
            (
                Some(serde_json::json!({"status":"unsupported","platform":"darwin"})),
                "tunnelConflictUnsupported",
                true,
            ),
            (
                Some(serde_json::json!({"status":"probed"})),
                "tunnelConflictUnavailable",
                false,
            ),
            (
                Some(
                    serde_json::json!({"status":"probed","foreignTunnels":[],"suppressedRoutes":36,"conflicts":[]}),
                ),
                "tunnelConflictNoBusinessRanges",
                false,
            ),
            (
                Some(serde_json::json!({"status":"probed","foreignTunnels":[{}],"conflicts":[]})),
                "tunnelConflictNone",
                false,
            ),
        ];
        for (report, key, warning) in cases {
            let row = project(report.as_ref(), Lang::EnUS, false)
                .rows
                .row_data(0)
                .unwrap();
            let expected = words(Lang::EnUS, &["settings", "tun", key])
                .split("{{")
                .next()
                .unwrap();
            if warning {
                assert!(row.notice.starts_with(expected));
                assert!(row.value.is_empty());
            } else {
                assert!(row.value.starts_with(expected));
                assert!(row.notice.is_empty());
            }
        }
    }

    #[test]
    fn conflict_rows_preserve_routes_and_failure_reason_is_collapsible() {
        let report = serde_json::json!({
            "status":"probed", "conflicts":[
               {"kind":"defaultRouteContended","interface":"fixture0","prefix":"0.0.0.0/0"},
               {"kind":"fakeIpOverlap","interface":"fixture0","prefix":"2001:db8::/32"},
            ]
        });
        let rows = project(Some(&report), Lang::EnUS, false).rows;
        assert_eq!(rows.row_count(), 4);
        assert!(rows
            .row_data(1)
            .unwrap()
            .value
            .contains("fixture0 0.0.0.0/0"));
        assert!(rows
            .row_data(2)
            .unwrap()
            .value
            .contains("fixture0 2001:db8::/32"));

        let error = "isolated\nprobe failure";
        let report = serde_json::json!({"status":"probeFailed","error":error});
        let closed = project(Some(&report), Lang::EnUS, false).rows;
        let opened = project(Some(&report), Lang::EnUS, true).rows;
        assert_eq!(closed.row_count(), 3);
        assert_eq!(opened.row_count(), 4);
        assert_eq!(opened.row_data(2).unwrap().value.as_str(), error);
    }
}
