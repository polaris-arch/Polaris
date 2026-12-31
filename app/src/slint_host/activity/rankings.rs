use polaris_slint_desktop_surface::{ActivityRankingRow, ActivityRankings};
use polaris_stats_engine::{ConnectionsAggregate, TOPOLOGY_OTHERS_KEY};
use slint::{Model, ModelRc, VecModel};

use crate::i18n::Lang;
use crate::slint_host::{home_details::ActivityRead, locale_catalog, retain_rows, words};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Session {
    Managed(u64),
    #[cfg(target_os = "ios")]
    Observed(String),
}

pub(super) fn data(
    current: &ActivityRankings,
    activity: ActivityRead<Option<ConnectionsAggregate>>,
    limit: usize,
    lang: Lang,
    mobile: bool,
) -> ActivityRankings {
    let copy = |key| words(lang, "connections", key);
    let mobile_copy = &locale_catalog(lang)["mobileConnections"];
    let overview = |key: &str| mobile_copy["overview"][key].as_str().unwrap_or_default();
    let hosts_title = if mobile {
        overview("hostsTitle")
    } else {
        copy("topHostsTitle")
    };
    let (status, empty) = activity.status_copy(lang);
    let aggregate = match activity {
        ActivityRead::Ready(aggregate) => aggregate,
        _ => None,
    };
    let (mut hosts, mut outbounds) = aggregate
        .map(|data| (data.hosts, data.outbounds))
        .unwrap_or_default();
    hosts.retain(|host| host.name != TOPOLOGY_OTHERS_KEY);
    hosts.sort_by_key(|host| std::cmp::Reverse(host.count));
    outbounds.sort_by_key(|outbound| std::cmp::Reverse(outbound.count));
    let max_host = hosts.first().map_or(1, |host| host.count.max(1));
    let max_outbound = outbounds
        .first()
        .map_or(1, |outbound| outbound.count.max(1));
    let hosts: Vec<_> = hosts
        .into_iter()
        .take(limit)
        .map(|host| row(host.name, host.count, max_host, false))
        .collect();
    let outbounds: Vec<_> = outbounds
        .into_iter()
        .take(limit)
        .map(|outbound| {
            let direct = outbound.name == "Direct";
            let name = if direct {
                words(lang, "home", "routingDirect").into()
            } else {
                outbound.name
            };
            row(name, outbound.count, max_outbound, direct)
        })
        .collect();
    ActivityRankings {
        status,
        limit: limit as i32,
        title: if mobile {
            mobile_copy["seg"]["overview"].as_str().unwrap_or_default()
        } else {
            copy("topologyTab")
        }
        .into(),
        hosts_title: hosts_title.into(),
        unit_note: if mobile { overview("unitNote") } else { "" }.into(),
        unit_note_label: if mobile {
            words(lang, "common", "viewDetails")
                .replace("{{title}}", hosts_title)
                .into()
        } else {
            Default::default()
        },
        close_label: words(lang, "common", "close").into(),
        outbounds_title: if mobile {
            overview("outboundsTitle")
        } else {
            copy("topOutboundsTitle")
        }
        .into(),
        count_label: copy("topCount").into(),
        limit_label: copy("topBadge").replace("{{n}}", &limit.to_string()).into(),
        empty: if empty.is_empty() {
            copy("noActive")
        } else {
            empty
        }
        .into(),
        hosts: ranking_rows(&current.hosts, hosts),
        outbounds: ranking_rows(&current.outbounds, outbounds),
    }
}

fn ranking_rows(
    current: &ModelRc<ActivityRankingRow>,
    rows: Vec<ActivityRankingRow>,
) -> ModelRc<ActivityRankingRow> {
    if current.iter().eq(rows.iter().cloned()) {
        return current.clone();
    }
    let mut next = ModelRc::new(VecModel::from(rows));
    retain_rows(current, &mut next);
    next
}

fn row(title: String, count: u32, greatest: u32, direct: bool) -> ActivityRankingRow {
    ActivityRankingRow {
        title: title.into(),
        count: count.min(i32::MAX as u32) as i32,
        ratio: count as f32 / greatest as f32,
        direct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_slint_desktop_surface::PageStatus;
    use polaris_stats_engine::{ConnectionAggHost, ConnectionAggOutbound};

    #[test]
    fn ranking_terminal_states_have_no_rows_and_explain_the_snapshot_limit() {
        let overview = data(
            &Default::default(),
            ActivityRead::TooLarge,
            10,
            Lang::EnUS,
            true,
        );
        assert_eq!(overview.title, "Overview");
        assert_eq!(overview.hosts_title, "Connections by Host");
        assert_eq!(overview.status, PageStatus::Ready);
        assert_eq!(
            overview.empty.as_str(),
            words(Lang::EnUS, "connections", "snapshotTooLarge")
        );
        assert_eq!(overview.hosts.row_count(), 0);
        assert_eq!(overview.outbounds.row_count(), 0);
        let unavailable = data(&overview, ActivityRead::Unavailable, 10, Lang::EnUS, false);
        assert_eq!(unavailable.status, PageStatus::Unavailable);
        assert_eq!(unavailable.hosts.row_count(), 0);
    }

    #[test]
    fn ranks_real_hosts_and_marks_the_direct_outbound() {
        let hosts = [
            (TOPOLOGY_OTHERS_KEY, 120),
            ("second.example", 3),
            ("first.example", 6),
        ]
        .into_iter()
        .map(|(name, count)| ConnectionAggHost {
            name: name.into(),
            count,
            flows: Vec::new(),
            recent: false,
        })
        .collect();
        let mut aggregate = ConnectionsAggregate {
            total: 129,
            hosts,
            outbounds: vec![ConnectionAggOutbound {
                name: "Direct".into(),
                count: 129,
            }],
            at: 0,
        };
        let model = data(
            &Default::default(),
            ActivityRead::Ready(Some(aggregate.clone())),
            5,
            Lang::EnUS,
            false,
        );
        assert_eq!(model.hosts.row_count(), 2);
        let rows: Vec<_> = model.hosts.iter().collect();
        assert_eq!(rows[0].title.as_str(), "first.example");
        assert_eq!(rows[1].ratio, 0.5);
        assert!(model.outbounds.row_data(0).unwrap().direct);

        let repeated = data(
            &model,
            ActivityRead::Ready(Some(aggregate.clone())),
            5,
            Lang::EnUS,
            false,
        );
        assert!(repeated.hosts == model.hosts && repeated.outbounds == model.outbounds);

        aggregate.hosts[2].count += 1;
        let updated = data(
            &repeated,
            ActivityRead::Ready(Some(aggregate)),
            5,
            Lang::EnUS,
            false,
        );
        assert!(updated.hosts == model.hosts);
        assert_eq!(updated.hosts.row_data(0).unwrap().count, 7);
    }
}
