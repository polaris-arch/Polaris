//! Edits the saved node resolver inventory and enabled IDs in one transaction.
use std::collections::HashSet;

use polaris_config_engine::{
    node_dns::upstream::{
        builtin_upstream, parse_custom_upstream, trim_custom_upstream_spec, upstream_canonical_key,
        ResolveUpstream, DEFAULT_POOL_IDS, MAX_TIER1_UPSTREAMS,
    },
    user_config::dns_config::CustomDnsUpstream,
};
use serde_json::{json, Value};

use super::{
    array_text, list_row, replace, toggle_row, words, Feedback, Field, Kind, Lang, Row, State,
    SINGLE_NODE_RESOLVERS,
};

fn inventory(config: &Value) -> &[Value] {
    config["dnsConfig"]["nodeResolverCustom"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

fn enabled_pool(config: &Value) -> Vec<String> {
    config["dnsConfig"]
        .get("nodeResolverPool")
        .filter(|pool| pool.is_array())
        .map_or_else(
            || DEFAULT_POOL_IDS.iter().map(|id| (*id).to_owned()).collect(),
            array_text,
        )
}

fn entry_id(entry: &Value) -> Option<&str> {
    entry["id"].as_str().filter(|id| !id.is_empty())
}

fn parse(id: &str, spec: &str) -> Option<ResolveUpstream> {
    parse_custom_upstream(&CustomDnsUpstream {
        id: id.to_owned(),
        spec: spec.to_owned(),
    })
}

fn entry_key(entry: &Value) -> Option<String> {
    let id = entry_id(entry)?;
    if builtin_upstream(id).is_some() {
        return None;
    }
    parse(id, entry["spec"].as_str()?).map(|upstream| upstream_canonical_key(&upstream))
}

fn lookup(id: &str, custom: &[Value]) -> Option<ResolveUpstream> {
    builtin_upstream(id).or_else(|| {
        let entry = custom.iter().find(|entry| entry_id(entry) == Some(id))?;
        parse(id, entry["spec"].as_str()?)
    })
}

fn encrypted_count(pool: &[String], custom: &[Value]) -> usize {
    pool.iter()
        .filter_map(|id| lookup(id, custom))
        .filter(|upstream| upstream.tier == 1)
        .map(|upstream| upstream_canonical_key(&upstream))
        .collect::<HashSet<_>>()
        .len()
}

pub(super) fn change(
    config: &mut Value,
    field: Field,
    id: &str,
    input: &str,
) -> Result<bool, Feedback> {
    let invalid = Feedback::Invalid(field);
    let mut custom = inventory(config).to_vec();
    let current_pool = enabled_pool(config);
    let mut pool = current_pool.clone();
    let current_quota = encrypted_count(&pool, &custom);

    match field {
        Field::NodeResolverPool => {
            let enabled = input.parse::<bool>().map_err(|_| invalid)?;
            if id.is_empty() || (enabled && lookup(id, &custom).is_none()) {
                return Err(invalid);
            }
            if enabled && !pool.iter().any(|item| item == id) {
                pool.push(id.to_owned());
            } else if !enabled {
                pool.retain(|item| item != id);
            }
        }
        Field::NodeResolverAdd => {
            if trim_custom_upstream_spec(input).is_empty() {
                return Err(Feedback::ListEntry(field, "listEntryRequired"));
            }
            let mut known: HashSet<_> = custom.iter().filter_map(entry_key).collect();
            for spec in input
                .lines()
                .map(trim_custom_upstream_spec)
                .filter(|spec| !spec.is_empty())
            {
                let id = format!("custom-{}", uuid::Uuid::new_v4());
                let upstream = parse(&id, spec).ok_or(invalid)?;
                if known.insert(upstream_canonical_key(&upstream)) {
                    custom.push(json!({ "id": id, "spec": spec }));
                }
            }
            if custom.len() == inventory(config).len() {
                return Err(Feedback::ListEntry(field, "listEntryDuplicate"));
            }
        }
        Field::NodeResolverEdit | Field::NodeResolverDelete => {
            let mut matches = custom
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry_id(entry) == Some(id));
            let (index, old) = matches.next().ok_or(invalid)?;
            if matches.next().is_some() {
                return Err(invalid);
            }
            let builtin_shadow = builtin_upstream(id).is_some();
            let spec = trim_custom_upstream_spec(input);
            if field == Field::NodeResolverDelete {
                if !spec.is_empty() {
                    return Err(invalid);
                }
                custom.remove(index);
                if !builtin_shadow {
                    pool.retain(|entry| entry != id);
                }
            } else if spec
                != old["spec"]
                    .as_str()
                    .map(trim_custom_upstream_spec)
                    .unwrap_or_default()
            {
                let key = upstream_canonical_key(&parse(id, spec).ok_or(invalid)?);
                if entry_key(old).as_deref() == Some(key.as_str()) {
                    return Ok(false);
                }
                if custom.iter().enumerate().any(|(other, entry)| {
                    other != index && entry_key(entry).as_deref() == Some(key.as_str())
                }) {
                    return Err(Feedback::ListEntry(field, "listEntryDuplicate"));
                }
                custom[index]["spec"] = Value::String(spec.to_owned());
            }
        }
        _ => return Err(invalid),
    }
    let quota = encrypted_count(&pool, &custom);
    if quota > MAX_TIER1_UPSTREAMS && quota > current_quota {
        return Err(Feedback::ResolverQuota(field));
    }

    let mut changed = false;
    if custom != inventory(config) {
        changed |= replace(
            config,
            &["dnsConfig", "nodeResolverCustom"],
            Some(json!(custom)),
        )?;
    }
    if pool != current_pool {
        changed |= replace(
            config,
            &["dnsConfig", "nodeResolverPool"],
            Some(json!(pool)),
        )?;
    }
    Ok(changed)
}

pub(super) fn rows(config: &Value, lang: Lang, state: &State, mobile: bool) -> Vec<Row> {
    let text = |path: &[&str]| words(lang, path);
    let dns = |key| text(&["settings", "dns", key]);
    let pool = enabled_pool(config);
    let custom = inventory(config);
    let selected = |id: &str| pool.iter().any(|item| item == id);
    let quota = encrypted_count(&pool, custom);
    let mut fallback = Vec::new();
    let mut rows = vec![if mobile {
        Row {
            kind: Kind::Summary,
            title: format!(
                "{}  \u{2066}{quota}/{MAX_TIER1_UPSTREAMS}\u{2069}",
                dns("raceUpstreams")
            )
            .into(),
            description: dns("raceUpstreamsDesc").into(),
            value: if pool.is_empty() {
                dns("raceEmptyFallback").into()
            } else {
                Default::default()
            },
            ..Default::default()
        }
    } else {
        Row {
            field: Field::NodeResolverMode,
            kind: Kind::Summary,
            title: dns("raceUpstreams").into(),
            description: dns("raceUpstreamsDesc").into(),
            value: format!(
                "{}   \u{2066}{quota}/{MAX_TIER1_UPSTREAMS}\u{2069}",
                dns("tierRace")
            )
            .into(),
            ..Default::default()
        }
    }];
    for (id, label) in SINGLE_NODE_RESOLVERS.into_iter().zip([
        "nodeResolverAli",
        "nodeResolverDnspod",
        "nodeResolverSystem",
    ]) {
        let mut row = toggle_row(
            Field::NodeResolverPool,
            text(&["settings", "advanced", label]),
            "",
            selected(id),
            true,
        );
        row.entry_id = id.into();
        if let Some(ip) = builtin_upstream(id).and_then(|upstream| upstream.ip) {
            row.title = if id == "ali" {
                format!("{} DoH", dns("brandAli")).into()
            } else {
                "DNSPod DoH".into()
            };
            row.value = ip.into();
            row.description = dns("builtinTag").into();
        } else if !mobile {
            fallback.push(row);
            continue;
        }
        rows.push(row);
    }
    for entry in custom {
        let Some(id) = entry_id(entry) else { continue };
        let builtin_shadow = builtin_upstream(id).is_some();
        let spec = entry["spec"].as_str().unwrap_or_default();
        let value = state
            .drafts
            .iter()
            .find(|draft| draft.field == Field::NodeResolverEdit && draft.entry_id == id)
            .map_or(spec, |draft| draft.value.as_str());
        let upstream = (!builtin_shadow).then(|| parse(id, spec)).flatten();
        let row = Row {
            field: Field::NodeResolverEdit,
            kind: Kind::Resolver,
            entry_id: id.into(),
            title: text(&["settings", "dns", "enableCustomDoh"]).into(),
            value: value.into(),
            saved_value: spec.into(),
            enabled: true,
            checked: !builtin_shadow && selected(id),
            selection_enabled: !builtin_shadow && (selected(id) || upstream.is_some()),
            remove_label: text(&["common", "delete"]).into(),
            ..Default::default()
        };
        if !mobile && upstream.is_some_and(|upstream| upstream.tier == 2) {
            fallback.push(row);
        } else {
            rows.push(row);
        }
    }
    for id in pool.iter().filter(|id| {
        builtin_upstream(id).is_none()
            && !custom
                .iter()
                .any(|entry| entry_id(entry) == Some(id.as_str()))
    }) {
        let mut row = toggle_row(
            Field::NodeResolverPool,
            text(&["settings", "dns", "enableCustomDoh"]),
            text(&["settings", "dns", "customDohIpOnly"]),
            true,
            true,
        );
        row.entry_id = id.as_str().into();
        rows.push(row);
    }
    rows.push(list_row(
        Field::NodeResolverAdd,
        text(&["settings", "dns", "addCustomDoh"]),
        text(&["settings", "dns", "customDohIpOnly"]),
        Vec::new(),
        true,
        state,
    ));
    if !mobile {
        rows.push(Row {
            field: Field::NodeResolverMode,
            kind: Kind::Summary,
            value: format!("{}   ·   {}", dns("tierFallback"), dns("noQuotaTag")).into(),
            ..Default::default()
        });
        rows.extend(fallback);
        if pool.is_empty() {
            rows.push(Row {
                kind: Kind::Summary,
                description: dns("raceEmptyFallback").into(),
                ..Default::default()
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_quic_resolvers_keep_protocol_identity_and_use_the_encrypted_quota() {
        let mut config = json!({"dnsConfig":{"nodeResolverPool":[]}});
        let specs = [
            "https://192.0.2.1/dns-query",
            "h3://192.0.2.1/dns-query",
            "quic://[2001:db8::1]",
        ];
        assert!(matches!(
            change(&mut config, Field::NodeResolverAdd, "", &specs.join("\n")),
            Ok(true)
        ));
        let ids: Vec<_> = inventory(&config)
            .iter()
            .map(|entry| entry_id(entry).unwrap().to_owned())
            .collect();
        assert_eq!(ids.len(), 3);
        for id in &ids {
            assert!(matches!(
                change(&mut config, Field::NodeResolverPool, id, "true"),
                Ok(true)
            ));
        }
        assert_eq!(
            encrypted_count(&enabled_pool(&config), inventory(&config)),
            3
        );
        let before = config.clone();
        assert!(change(
            &mut config,
            Field::NodeResolverEdit,
            &ids[2],
            "quic://resolver.example"
        )
        .is_err());
        assert_eq!(config, before);
    }

    #[test]
    fn editing_an_upstream_never_merges_the_enabled_entry_into_a_duplicate() {
        let original = json!({"dnsConfig": {
            "nodeResolverCustom": [
                {"id":"custom-a", "spec":"https://1.1.1.1/dns-query"},
                {"id":"custom-b", "spec":"https://1.1.1.1/other"}
            ],
            "nodeResolverPool": ["custom-b"]
        }});
        let mut config = original.clone();
        let edit = Field::NodeResolverEdit;
        assert!(matches!(
            change(
                &mut config,
                edit,
                "custom-b",
                "https://1.1.1.1:443/dns-query"
            ),
            Err(Feedback::ListEntry(_, "listEntryDuplicate"))
        ));
        assert_eq!(config, original);
        assert!(matches!(
            change(&mut config, edit, "custom-b", "https://1.1.1.1:443/other"),
            Ok(false)
        ));
        assert_eq!(config, original);
        assert!(matches!(
            change(&mut config, edit, "custom-b", "https://1.1.1.1/Other"),
            Ok(true)
        ));
        assert_eq!(inventory(&config)[1]["spec"], "https://1.1.1.1/Other");
        assert_eq!(enabled_pool(&config), ["custom-b"]);
    }
}
