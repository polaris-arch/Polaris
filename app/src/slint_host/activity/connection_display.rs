//! Local presentation from the existing generation-scoped connection table.

use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::HashMap,
    time::{Duration, Instant},
};

use polaris_slint_desktop_surface::PageRow;
use polaris_stats_engine::{created_at_to_rfc3339, ConnectionEntry};

#[derive(Clone, Copy)]
struct Counters {
    received: u64,
    sent: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ConnectionRate {
    received: u64,
    sent: u64,
    combined: u64,
}

struct Sample {
    start: Option<String>,
    totals: Counters,
    rate: Option<ConnectionRate>,
}

#[derive(Default)]
pub(crate) struct ConnectionRates {
    last: Option<Instant>,
    entries: HashMap<String, Sample>,
}

impl ConnectionRates {
    pub(crate) fn sample<'a>(
        &mut self,
        now: Instant,
        entries: impl Iterator<Item = &'a ConnectionEntry>,
    ) {
        let elapsed = self.last.map(|last| now.saturating_duration_since(last));
        if elapsed.is_some_and(|elapsed| elapsed < Duration::from_millis(750)) {
            return;
        }
        let previous = std::mem::take(&mut self.entries);
        self.last = Some(now);
        self.entries = entries
            .filter_map(|entry| {
                let totals = Counters {
                    received: entry.download?,
                    sent: entry.upload?,
                };
                let rate = previous
                    .get(&entry.id)
                    .filter(|old| old.start == entry.start)
                    .zip(elapsed)
                    .and_then(|(old, elapsed)| {
                        let received = totals.received.checked_sub(old.totals.received)?;
                        let sent = totals.sent.checked_sub(old.totals.sent)?;
                        let per_second = |bytes: u128| {
                            let rate = bytes * 1000 / elapsed.as_millis();
                            u64::try_from(rate).unwrap_or(u64::MAX)
                        };
                        Some(ConnectionRate {
                            received: per_second(u128::from(received)),
                            sent: per_second(u128::from(sent)),
                            combined: per_second(u128::from(received) + u128::from(sent)),
                        })
                    });
                Some((
                    entry.id.clone(),
                    Sample {
                        start: entry.start.clone(),
                        totals,
                        rate,
                    },
                ))
            })
            .collect();
    }

    pub(crate) fn rate(&self, entry: &ConnectionEntry) -> Option<u64> {
        self.directional_rate(entry).map(|rate| rate.combined)
    }

    pub(super) fn directional_rate(&self, entry: &ConnectionEntry) -> Option<ConnectionRate> {
        self.entries
            .get(&entry.id)
            .filter(|sample| {
                sample.start == entry.start
                    && entry
                        .upload
                        .is_some_and(|value| value >= sample.totals.sent)
                    && entry
                        .download
                        .is_some_and(|value| value >= sample.totals.received)
            })
            .and_then(|sample| sample.rate)
    }
}

pub(crate) fn endpoint(address: &str, port: Option<&str>) -> String {
    let Some(port) = port.filter(|port| !port.is_empty() && !address.is_empty()) else {
        return address.to_owned();
    };
    if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

pub(crate) fn destination(entry: &ConnectionEntry) -> String {
    entry.metadata.as_ref().map_or_else(String::new, |meta| {
        endpoint(
            meta.destination_ip.as_deref().unwrap_or_default(),
            meta.destination_port.as_deref(),
        )
    })
}

pub(crate) fn host(entry: &ConnectionEntry) -> &str {
    entry
        .metadata
        .as_ref()
        .and_then(|meta| {
            meta.host
                .as_deref()
                .filter(|host| !host.is_empty())
                .or(meta.destination_ip.as_deref())
        })
        .unwrap_or("")
}

pub(super) fn process_name(entry: &ConnectionEntry) -> &str {
    entry
        .metadata
        .as_ref()
        .and_then(|meta| meta.process_path.as_deref())
        .and_then(|path| path.rsplit(['/', '\\']).find(|part| !part.is_empty()))
        .unwrap_or("")
}

pub(super) fn transport(entry: &ConnectionEntry) -> &str {
    entry
        .metadata
        .as_ref()
        .and_then(|meta| {
            meta.network
                .as_deref()
                .filter(|network| !network.is_empty())
                .or(meta.inbound_type.as_deref())
        })
        .unwrap_or("")
}

pub(super) fn transport_details(entry: &ConnectionEntry) -> Cow<'_, str> {
    let Some(meta) = &entry.metadata else {
        return Cow::Borrowed("");
    };
    match (
        meta.network.as_deref().unwrap_or_default(),
        meta.inbound_type.as_deref().unwrap_or_default(),
    ) {
        (network, "") => Cow::Borrowed(network),
        ("", inbound) => Cow::Borrowed(inbound),
        (network, inbound) => Cow::Owned(format!("{network}/{inbound}")),
    }
}

pub(super) fn rule(entry: &ConnectionEntry) -> &str {
    entry
        .rule_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&entry.rule)
}

fn total(entry: &ConnectionEntry) -> u64 {
    entry
        .upload
        .unwrap_or_default()
        .saturating_add(entry.download.unwrap_or_default())
}

pub(crate) fn compare(
    a: (&ConnectionEntry, Option<i64>),
    b: (&ConnectionEntry, Option<i64>),
    sort: i32,
    rates: &ConnectionRates,
) -> Ordering {
    let text = |a: &str, b: &str| {
        a.chars()
            .flat_map(char::to_lowercase)
            .cmp(b.chars().flat_map(char::to_lowercase))
    };
    match sort {
        1 => text(host(a.0), host(b.0)),
        2 => text(&destination(a.0), &destination(b.0)),
        3 => text(rule(a.0), rule(b.0)),
        4 => a.0.chains.cmp(&b.0.chains),
        5 => text(transport(a.0), transport(b.0)),
        6 => total(a.0).cmp(&total(b.0)),
        8 => a.1.cmp(&b.1),
        9 => text(process_name(a.0), process_name(b.0)),
        10 => rates.rate(a.0).cmp(&rates.rate(b.0)),
        _ => Ordering::Equal,
    }
}

pub(crate) fn matches(entry: &ConnectionEntry, query: &str) -> bool {
    let target = destination(entry);
    let chain = entry.chains.join(" → ");
    let meta = entry.metadata.as_ref();
    let process = meta
        .and_then(|meta| meta.process_path.as_deref())
        .unwrap_or("");
    let inbound = meta
        .and_then(|meta| meta.inbound_type.as_deref())
        .unwrap_or("");
    let transport_with_inbound = transport_details(entry);
    [
        host(entry),
        &target,
        rule(entry),
        entry.rule.as_str(),
        &chain,
        process_name(entry),
        process,
        transport(entry),
        inbound,
        transport_with_inbound.as_ref(),
    ]
    .join(" ")
    .to_lowercase()
    .contains(query)
}

pub(super) fn age_ms(
    entry: &ConnectionEntry,
    closed_at: Option<i64>,
    observed_ms: u64,
) -> Option<u64> {
    use crate::runtime::subscription_scheduler::rfc3339_to_epoch_ms;
    let start = rfc3339_to_epoch_ms(entry.start.as_deref()?)?;
    let end = match closed_at {
        Some(closed_at) => rfc3339_to_epoch_ms(&created_at_to_rfc3339(closed_at)?)?,
        None => observed_ms,
    };
    end.checked_sub(start)
}

pub(super) fn format_age(ms: u64) -> String {
    let seconds = ms / 1000;
    let minutes = seconds / 60;
    if seconds < 60 {
        format!("{}s", (seconds / 5) * 5)
    } else if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h {}m", minutes / 60, minutes % 60)
    }
}

pub(super) fn format_rate(rate: ConnectionRate) -> String {
    #[cfg(desktop)]
    return format!("↓ {} B/s · ↑ {} B/s", rate.received, rate.sent);
    #[cfg(not(desktop))]
    return format!("{} B/s", rate.combined);
}

pub(super) fn traffic(entry: &ConnectionEntry) -> String {
    if entry.upload.is_some() && entry.download.is_some() {
        format!("{} B", total(entry))
    } else {
        String::new()
    }
}

pub(super) fn row(
    entry: ConnectionEntry,
    closed_at: Option<i64>,
    close: &str,
    rate: Option<ConnectionRate>,
    observed_ms: u64,
) -> PageRow {
    let title = match host(&entry) {
        "" => "—",
        name => name,
    }
    .to_owned();
    let target = destination(&entry);
    let chain = entry.chains.join(" → ");
    let ended = closed_at
        .and_then(created_at_to_rfc3339)
        .unwrap_or_default();
    let age = age_ms(&entry, closed_at, observed_ms)
        .map(format_age)
        .unwrap_or_default();
    let rate = rate
        .filter(|_| closed_at.is_none())
        .map(format_rate)
        .unwrap_or_default();
    let detail = [
        transport(&entry),
        &target,
        process_name(&entry),
        rule(&entry),
        &chain,
        &ended,
        &age,
        &rate,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let value = traffic(&entry);
    let action = if closed_at.is_some() || entry.id.is_empty() {
        ""
    } else {
        close
    };
    PageRow {
        id: entry.id.into(),
        title: title.into(),
        detail: detail.into(),
        value: value.into(),
        action: action.into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_stats_engine::ConnectionMetadata;

    #[test]
    fn rate_requires_two_samples_from_the_same_connection_and_counter_epoch() {
        let start = Instant::now();
        let mut entry = ConnectionEntry {
            id: "one".into(),
            start: Some("first".into()),
            download: Some(100),
            upload: Some(50),
            ..Default::default()
        };
        let mut rates = ConnectionRates::default();
        rates.sample(start, [&entry].into_iter());
        assert_eq!(rates.rate(&entry), None);
        entry.download = Some(501);
        entry.upload = Some(151);
        rates.sample(start + Duration::from_secs(2), [&entry].into_iter());
        assert_eq!(rates.rate(&entry), Some(251));
        assert_eq!(
            rates.directional_rate(&entry),
            Some(ConnectionRate {
                received: 200,
                sent: 50,
                combined: 251,
            })
        );
        #[cfg(desktop)]
        {
            let rate = rates.directional_rate(&entry);
            assert!(row(entry.clone(), None, "", rate, 0)
                .detail
                .contains("↓ 200 B/s · ↑ 50 B/s"));
            assert!(!row(entry.clone(), Some(1), "", rate, 0)
                .detail
                .contains("B/s"));
        }
        entry.start = Some("replacement".into());
        entry.download = Some(900);
        assert_eq!(rates.rate(&entry), None);
        rates.sample(start + Duration::from_secs(3), [&entry].into_iter());
        assert_eq!(rates.rate(&entry), None);
        entry.download = Some(1);
        rates.sample(start + Duration::from_secs(4), [&entry].into_iter());
        assert_eq!(rates.rate(&entry), None);
    }

    #[test]
    fn age_uses_the_observation_for_live_rows_and_the_end_for_history() {
        let entry = ConnectionEntry {
            start: Some("2026-12-23T10:00:00.000Z".into()),
            ..Default::default()
        };
        let start = crate::runtime::subscription_scheduler::rfc3339_to_epoch_ms(
            entry.start.as_deref().unwrap(),
        )
        .unwrap();
        let end = start + 69_000;
        assert_eq!(
            age_ms(&entry, None, start + 19_999).map(format_age),
            Some("15s".into())
        );
        assert_eq!(
            age_ms(&entry, Some(end as i64), end + 998_000).map(format_age),
            Some("1m".into())
        );
        assert_eq!(age_ms(&entry, None, start - 1), None);
        assert_eq!(age_ms(&entry, Some(0), end), None);
    }

    #[test]
    fn connection_row_displays_live_and_closed_durations() {
        let entry = ConnectionEntry {
            start: Some("2026-12-23T10:00:00.000Z".into()),
            ..Default::default()
        };
        let started = crate::runtime::subscription_scheduler::rfc3339_to_epoch_ms(
            entry.start.as_deref().unwrap(),
        )
        .unwrap();
        let observed = started + 121_000;
        assert_eq!(row(entry.clone(), None, "", None, observed).detail, "2m");
        let ended_ns = (started + 60_000) as i64 * 1_000_000;
        assert!(row(entry, Some(ended_ns), "", None, observed)
            .detail
            .ends_with(" · 1m"));
    }

    #[test]
    fn ipv6_and_process_name_use_the_real_connection_metadata() {
        let entry = ConnectionEntry {
            metadata: Some(ConnectionMetadata {
                destination_ip: Some("2001:db8::10".into()),
                destination_port: Some("443".into()),
                process_path: Some(r"C:\Apps\Example.EXE".into()),
                network: Some("udp".into()),
                inbound_type: Some("Tun".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(destination(&entry), "[2001:db8::10]:443");
        assert_eq!(process_name(&entry), "Example.EXE");
        assert!(matches(&entry, "[2001:db8::10]:443"));
        assert!(matches(&entry, "udp/tun"));
        assert!(matches(&entry, "example.exe"));
    }
}
