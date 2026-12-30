//! DNS resources use the existing configuration dependency validator on save.

use std::{collections::BTreeMap, net::IpAddr};

use polaris_config_engine::user_config::{
    dns_policy::{
        is_valid_bootstrap_dns_resource, DnsServerResource, BUILTIN_BOOTSTRAP_DNS_ID,
        BUILTIN_DOMESTIC_DNS_ID, BUILTIN_REMOTE_DNS_ID,
    },
    network_profile::BUILTIN_NETENV_DHCP_ID,
};
use polaris_slint_desktop_surface::{DnsGroupCopy, DnsGroupMember};

use super::*;
use crate::{
    commands::config::discard_runtime_staged_settings, runtime::config::StagedSettingsDiscard,
};

// Keep DoH variants together, followed by the other endpoint-based types.
const KINDS: [&str; 8] = ["https", "h3", "tls", "quic", "udp", "tcp", "local", "hosts"];

pub(super) async fn toggle_row(
    owner: &AppRuntime,
    identity: RoutingEntityIdentity,
    expected: &str,
) -> WriteResult {
    let expected: bool = expected.parse().map_err(|_| INVALID)?;
    let (collection, scope) = if identity.kind == RoutingEntityKind::DnsServer {
        if protected_server(&identity.id) {
            return Err(INVALID);
        }
        ("dnsServers", StagedRoutingScope::DnsServers)
    } else {
        ("dnsServerGroups", StagedRoutingScope::DnsServerGroups)
    };
    let cfg = owner.config();
    let (saved, revision) = cfg.published_config().ok_or(CONFLICT)?;
    if revision != identity.saved_revision || config_version(&saved) != identity.saved_version {
        return Err(CONFLICT);
    }
    let mut effective = saved.clone();
    let staged =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    if identity.row_stage_revision != Some(staged.revision)
        || find(&effective, collection, "id", &identity.id).map(|row| row["enabled"] != false)
            != Some(expected)
    {
        return Err(CONFLICT);
    }
    if let Some(field) = staged
        .fields
        .into_iter()
        .find(|field| field.path() == collection)
    {
        let mut flipped = saved.clone();
        if set_enabled(&mut flipped, collection, &identity.id, expected).is_err()
            || flipped[collection] != effective[collection]
            || cfg.saved_revision() != revision
        {
            return Err("CONFIG_WRITE_PENDING");
        }
        discard_runtime_staged_settings(
            owner,
            staged.revision,
            StagedSettingsDiscard::Field(field),
        )
        .map_err(staged_write_error)?;
        return Ok(WriteReceipt::Reverted);
    }
    let (result, edit) = cfg
        .prepare_config_edit(|candidate| {
            if cfg.saved_revision() != revision
                || config_version(candidate) != identity.saved_version
            {
                return Decision::Skip(Err(CONFLICT));
            }
            match set_enabled(candidate, collection, &identity.id, !expected) {
                Ok(()) => Decision::Write(Ok(())),
                Err(code) => Decision::Skip(Err(code)),
            }
        })
        .map_err(|error| {
            if matches!(error, polaris_store::StoreError::DnsDependency(_)) {
                "DNS_RESOURCE_DEPENDENCY"
            } else {
                "CONFIG_WRITE_FAILED"
            }
        })?;
    result?;
    apply_editor_write(
        owner,
        &edit.ok_or(CONFLICT)?,
        EditorStage::RoutingFromSnapshot(scope, staged.revision),
    )
    .await
}

fn set_enabled(
    config: &mut Value,
    collection: &str,
    id: &str,
    enabled: bool,
) -> Result<(), &'static str> {
    let row = config[collection]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|row| row["id"] == id)
        .ok_or(CONFLICT)?;
    row["enabled"] = Value::Bool(enabled);
    Ok(())
}

pub(super) fn draft(
    config: &Value,
    kind: RoutingEntityKind,
    id: &str,
    lang: Lang,
) -> Result<Draft, &'static str> {
    let labels = &locale_catalog(lang)["settings"]["dns"];
    let server = kind == RoutingEntityKind::DnsServer;
    let collection = if server {
        "dnsServers"
    } else {
        "dnsServerGroups"
    };
    let before = existing(config, collection, "id", id)?
        .cloned()
        .unwrap_or_default();
    let fields = if server {
        server_fields(config, &before, id, labels, lang)
    } else {
        group_fields(config, &before, labels, lang)
    };
    let title = match (server, id.is_empty()) {
        (true, true) => "serverAddTitle",
        (true, false) => "serverEditTitle",
        (false, true) => "groupAddTitle",
        (false, false) => "groupEditTitle",
    };
    let references = references(config, id, server, labels);
    Ok(Draft {
        title: text(&labels[title]).into(),
        fields,
        delete_notice: references
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" · "),
        delete_allowed: !(server && protected_server(id)) && references.is_empty(),
    })
}

fn server_fields(
    config: &Value,
    before: &Value,
    id: &str,
    labels: &Value,
    lang: Lang,
) -> Vec<RoutingEntityField> {
    let mut kinds = Choices::default();
    for kind in KINDS {
        if kind != "hosts" || !protected_server(id) {
            kinds.push(kind, text(&labels[format!("serverType_{kind}")]));
        }
    }
    let kind = before["type"].as_str().unwrap_or("https");
    let selected = kinds.position(kind).unwrap_or_default();
    let https = kinds.position("https").expect("HTTPS is a DNS server type");
    let h3 = kinds.position("h3").expect("H3 is a DNS server type");
    let tcp = kinds.position("tcp").expect("TCP is a DNS server type");
    let hosts = kinds.position("hosts");
    let mut outbound = Choices::default();
    outbound.push("direct", text(&labels["outboundDirect"]));
    if id != BUILTIN_BOOTSTRAP_DNS_ID {
        outbound.push("currentExit", text(&labels["outboundCurrentExit"]));
        for (node_id, name) in names(config, "servers") {
            outbound.push(
                format!("node:{node_id}"),
                text(&labels["outboundNode"]).replace("{{name}}", name),
            );
        }
    }
    let saved_outbound = match before["outbound"]["type"].as_str() {
        Some("node") => format!("node:{}", text(&before["outbound"]["nodeId"])),
        Some(value) => value.into(),
        None => "direct".into(),
    };
    let outbound_index = preserve_choice(&mut outbound, &saved_outbound, lang);
    let mut bootstrap = Choices::default();
    bootstrap.push("", words(lang, "common", "default"));
    for (server_id, name) in names(config, "dnsServers") {
        if server_id != id
            && find(config, "dnsServers", "id", server_id).is_some_and(valid_bootstrap)
        {
            bootstrap.push(server_id, name);
        }
    }
    let bootstrap_index = preserve_choice(&mut bootstrap, text(&before["bootstrapServerId"]), lang);
    let records = before["predefined"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(host, values)| format!("{host} = {}", list_text(values).replace('\n', ", ")))
        .collect::<Vec<_>>()
        .join("\n");
    let builtin_name = builtin_name_key(id);
    let display_name = if let Some(key) = builtin_name {
        text(&labels[key])
    } else if id.is_empty() {
        text(&labels["serverNewName"])
    } else {
        before["name"].as_str().unwrap_or(id)
    };
    let mut fields = vec![
        RoutingEntityField {
            read_only: builtin_name.is_some(),
            ..field("name", text(&labels["serverName"]), display_name)
        },
        choice("type", text(&labels["serverType"]), kinds, selected),
        when(
            choice(
                "outbound",
                text(&labels["serverOutbound"]),
                outbound,
                outbound_index,
            ),
            https,
            tcp,
        ),
        when(
            field(
                "host",
                text(&labels["serverHost"]),
                before["endpoint"]["host"]
                    .as_str()
                    .unwrap_or(if id.is_empty() { "1.1.1.1" } else { "" }),
            ),
            https,
            tcp,
        ),
        when(
            field(
                "port",
                text(&labels["serverPort"]),
                before["endpoint"]["port"]
                    .as_u64()
                    .map(|port| port.to_string())
                    .unwrap_or_default(),
            ),
            https,
            tcp,
        ),
        when(
            field(
                "path",
                text(&labels["serverPath"]),
                text(&before["endpoint"]["path"]),
            ),
            https,
            h3,
        ),
    ];
    if let Some(hosts) = hosts {
        fields.push(when(
            field(
                "paths",
                text(&labels["hostsPaths"]),
                list_text(&before["paths"]).replace('\n', ", "),
            ),
            hosts,
            hosts,
        ));
        fields.push(when(
            lines("records", text(&labels["hostsInline"]), records),
            hosts,
            hosts,
        ));
    }
    if id != BUILTIN_BOOTSTRAP_DNS_ID {
        fields.push(when(
            choice(
                "bootstrap",
                text(&labels["serverBootstrap"]),
                bootstrap,
                bootstrap_index,
            ),
            https,
            tcp,
        ));
    }
    fields
}

pub(super) fn group_copy(lang: Lang) -> DnsGroupCopy {
    let labels = &locale_catalog(lang)["settings"]["dns"];
    DnsGroupCopy {
        race: text(&labels["groupRaceDesc"]).into(),
        fallback: text(&labels["groupFallbackDesc"]).into(),
        degraded: text(&labels["groupRaceDegraded"]).into(),
        empty: text(&labels["groupNoMembers"]).into(),
        remove: text(&labels["groupRemoveMember"]).into(),
    }
}

fn group_fields(
    config: &Value,
    before: &Value,
    labels: &Value,
    lang: Lang,
) -> Vec<RoutingEntityField> {
    let mut modes = Choices::default();
    modes.push("race", text(&labels["groupRace"]));
    modes.push("fallback", text(&labels["groupFallback"]));
    // New groups race. A saved group without a mode keeps the engine's fallback default.
    let mode = if before.is_null() {
        "race"
    } else {
        before["mode"].as_str().unwrap_or("fallback")
    };
    let selected = modes.position(mode).unwrap_or_default();
    let mut available = Choices::default();
    available.push("", text(&labels["groupAddMember"]));
    let mut fallback = Choices::default();
    fallback.push("", text(&labels["groupNoFallback"]));
    let enabled = |id: &str| {
        find(config, "dnsServers", "id", id).is_some_and(|server| {
            server["type"] != "hosts" && server["enabled"].as_bool() != Some(false)
        })
    };
    let members = before["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| DnsGroupMember {
            id: id.into(),
            label: server_name(config, id, lang).unwrap_or(id).into(),
            available: enabled(id),
        })
        .collect::<Vec<_>>();
    for (id, name) in names(config, "dnsServers").filter(|(id, _)| enabled(id)) {
        let name = server_name(config, id, lang).unwrap_or(name);
        fallback.push(id, name);
        if !members.iter().any(|member| member.id == id) {
            available.push(id, name);
        }
    }
    let fallback_index = preserve_choice(&mut fallback, text(&before["fallbackServerId"]), lang);
    vec![
        field(
            "name",
            text(&labels["groupName"]),
            before["name"]
                .as_str()
                .unwrap_or_else(|| text(&labels["groupNewName"])),
        ),
        choice("mode", text(&labels["groupMode"]), modes, selected),
        RoutingEntityField {
            kind: RoutingFieldKind::Ordered,
            choices: available.model(),
            available_count: members.iter().filter(|m| m.available).count() as i32,
            members: ModelRc::new(VecModel::from(members)),
            ..field("members", text(&labels["groupMembers"]), "")
        },
        choice(
            "fallback",
            text(&labels["groupFallbackServer"]),
            fallback,
            fallback_index,
        ),
    ]
}

pub(super) fn apply(
    config: &mut Value,
    kind: RoutingEntityKind,
    id: &str,
    fields: Option<FieldValues<'_>>,
) -> Result<bool, &'static str> {
    let server = kind == RoutingEntityKind::DnsServer;
    let collection = if server {
        "dnsServers"
    } else {
        "dnsServerGroups"
    };
    let before = existing(config, collection, "id", id)?;
    let protected = server && protected_server(id);
    let Some(fields) = fields else {
        if protected {
            return Err("DNS_RESOURCE_PROTECTED");
        }
        if !references(config, id, server, &Value::Null).is_empty() {
            return Err("DNS_RESOURCE_DEPENDENCY");
        }
        return replace(config, collection, "id", id, None);
    };
    let name = if protected {
        before.and_then(|row| row["name"].as_str()).ok_or(INVALID)?
    } else {
        fields.get("name").trim()
    };
    if name.is_empty() {
        return Err("ROUTING_NAME_REQUIRED");
    }
    let id = entity_id(id, if server { "dns" } else { "dns-group" });
    // The list owns enable/disable. Saving an editor must not toggle its resource.
    let enabled = before
        .and_then(|row| row["enabled"].as_bool())
        .unwrap_or(true);
    let mut candidate = before.cloned().unwrap_or_else(|| json!({ "id": id }));
    candidate["name"] = name.into();
    candidate["enabled"] = enabled.into();
    if server {
        apply_server(config, &id, &mut candidate, fields)?;
    } else {
        apply_group(config, &mut candidate, fields)?;
    }
    replace(config, collection, "id", &id, Some(candidate))
}

fn apply_server(
    config: &Value,
    id: &str,
    server: &mut Value,
    fields: FieldValues<'_>,
) -> Result<(), &'static str> {
    let kind = fields.get("type");
    if !KINDS.contains(&kind) {
        return Err(INVALID);
    }
    if kind == "hosts" && protected_server(id) {
        return Err("DNS_RESOURCE_PROTECTED");
    }
    let raw = server.as_object_mut().ok_or(INVALID)?;
    for name in ["endpoint", "bootstrapServerId", "paths", "predefined"] {
        raw.remove(name);
    }
    server["type"] = kind.into();
    if kind == "local" || kind == "hosts" {
        server["outbound"] = json!({ "type": "direct" });
        if kind == "hosts" {
            let paths = fields
                .get("paths")
                .split(',')
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .collect::<Vec<_>>();
            server["paths"] = json!(paths);
            server["predefined"] =
                serde_json::to_value(host_records(fields.get("records"))?).map_err(|_| INVALID)?;
        }
    } else {
        let host = fields.get("host").trim();
        if host.is_empty() {
            return Err("DNS_HOST_REQUIRED");
        }
        let port = fields.get("port").trim();
        let port = (!port.is_empty())
            .then(|| {
                port.parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or("DNS_PORT_INVALID")
            })
            .transpose()?;
        server["endpoint"] = json!({ "host": host });
        if let Some(port) = port {
            server["endpoint"]["port"] = port.into();
        }
        if matches!(kind, "https" | "h3") && !fields.get("path").trim().is_empty() {
            server["endpoint"]["path"] = fields.get("path").trim().into();
        }
        server["outbound"] = match fields.get("outbound") {
            outbound @ ("direct" | "currentExit") => json!({ "type": outbound }),
            outbound => {
                let node = outbound.strip_prefix("node:").ok_or(INVALID)?;
                find(config, "servers", "id", node).ok_or(INVALID)?;
                json!({ "type": "node", "nodeId": node })
            }
        };
        if id != BUILTIN_BOOTSTRAP_DNS_ID && needs_bootstrap(host) {
            let bootstrap = fields.get("bootstrap");
            if bootstrap.is_empty()
                || id == bootstrap
                || !find(config, "dnsServers", "id", bootstrap).is_some_and(valid_bootstrap)
            {
                return Err("DNS_BOOTSTRAP_REQUIRED");
            }
            server["bootstrapServerId"] = bootstrap.into();
        }
    }
    if id == BUILTIN_BOOTSTRAP_DNS_ID {
        let server =
            serde_json::from_value::<DnsServerResource>(server.clone()).map_err(|_| INVALID)?;
        if !is_valid_bootstrap_dns_resource(&server) {
            return Err("DNS_BOOTSTRAP_REQUIRED");
        }
    }
    Ok(())
}

fn apply_group(
    config: &Value,
    group: &mut Value,
    fields: FieldValues<'_>,
) -> Result<(), &'static str> {
    let members = split_lines(fields.get("members"));
    if members.is_empty() {
        return Err("DNS_GROUP_MEMBERS_REQUIRED");
    }
    let transport = |id| {
        id == BUILTIN_NETENV_DHCP_ID
            || find(config, "dnsServers", "id", id).is_some_and(|server| server["type"] != "hosts")
    };
    let mode = fields.get("mode");
    if !matches!(mode, "fallback" | "race") || !members.iter().all(|id| transport(id)) {
        return Err(INVALID);
    }
    group["mode"] = mode.into();
    group["members"] = json!(members);
    let fallback = fields.get("fallback");
    if fallback.is_empty() {
        group
            .as_object_mut()
            .ok_or(INVALID)?
            .remove("fallbackServerId");
    } else if transport(fallback) {
        group["fallbackServerId"] = fallback.into();
    } else {
        return Err(INVALID);
    }
    Ok(())
}

pub(in crate::slint_host::routing) fn format_reference(
    labels: &Value,
    kind: &str,
    name: &str,
) -> String {
    if labels.is_null() {
        name.to_owned()
    } else {
        let name = if kind == "resourceRefDefault" {
            text(&labels[name])
        } else {
            name
        };
        text(&labels[kind]).replace("{{name}}", name)
    }
}

fn references(config: &Value, id: &str, server: bool, labels: &Value) -> BTreeSet<String> {
    let mut references = BTreeSet::new();
    if !id.is_empty() {
        visit_references(config, |target_server, target, kind, name| {
            if target_server == server && target == id {
                references.insert(format_reference(labels, kind, name));
            }
        });
    }
    references
}

pub(in crate::slint_host::routing) fn reference_index(
    config: &Value,
) -> BTreeMap<(bool, &str), Vec<(&'static str, &str)>> {
    let mut index = BTreeMap::<_, Vec<_>>::new();
    let mut seen = BTreeSet::new();
    visit_references(config, |server, id, kind, name| {
        if !id.is_empty() && seen.insert((server, id, kind, name)) {
            index.entry((server, id)).or_default().push((kind, name));
        }
    });
    index
}

fn visit_references<'a>(
    config: &'a Value,
    mut visit: impl FnMut(bool, &'a str, &'static str, &'a str),
) {
    fn visit_action<'a>(mut action: &'a Value, mut visit: impl FnMut(bool, &'a str)) {
        loop {
            let kind = action["type"].as_str();
            let (server, field) = match kind {
                Some("server") => (true, "serverId"),
                Some("group") => (false, "groupId"),
                Some("hostsFirst") => (true, "hostsServerId"),
                _ => break,
            };
            if let Some(id) = action[field].as_str() {
                visit(server, id);
            }
            if kind != Some("hostsFirst") {
                break;
            }
            action = &action["fallback"];
        }
    }
    fn source_label<'a>(row: &'a Value, field: &str) -> &'a str {
        let label = text(&row[field]).trim();
        if label.is_empty() {
            text(&row["id"])
        } else {
            label
        }
    }

    // Match the configured rule order, then groups, servers, and defaults.
    for rule in config["dnsRules"].as_array().into_iter().flatten() {
        let name = source_label(rule, "remarks");
        visit_action(&rule["effects"]["dns"]["action"], |server, id| {
            visit(server, id, "resourceRefPolicy", name);
        });
    }
    for group in config["dnsServerGroups"].as_array().into_iter().flatten() {
        let name = source_label(group, "name");
        for id in group["members"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(std::iter::once(&group["fallbackServerId"]))
            .filter_map(Value::as_str)
        {
            visit(true, id, "resourceRefGroup", name);
        }
    }
    for source in config["dnsServers"].as_array().into_iter().flatten() {
        if let Some(id) = source["bootstrapServerId"].as_str() {
            visit(true, id, "resourceRefServer", source_label(source, "name"));
        }
    }
    let defaults = &config["dnsDefaults"];
    for (field, label) in [
        ("directServerId", "defaultDirect"),
        ("proxyServerId", "defaultProxy"),
        ("unmatchedAction", "defaultUnmatched"),
        ("realQueryFallbackAction", "realQueryFallback"),
    ] {
        if let Some(id) = defaults[field].as_str() {
            visit(true, id, "resourceRefDefault", label);
        }
        visit_action(&defaults[field], |server, id| {
            visit(server, id, "resourceRefDefault", label);
        });
    }
}

fn builtin_name_key(id: &str) -> Option<&'static str> {
    match id {
        BUILTIN_BOOTSTRAP_DNS_ID => Some("builtinBootstrapName"),
        BUILTIN_DOMESTIC_DNS_ID => Some("builtinDomesticName"),
        BUILTIN_REMOTE_DNS_ID => Some("builtinRemoteName"),
        _ => None,
    }
}

pub(in crate::slint_host::routing) fn server_name<'a>(
    config: &'a Value,
    id: &str,
    lang: Lang,
) -> Option<&'a str> {
    let catalog = locale_catalog(lang);
    if id == BUILTIN_NETENV_DHCP_ID {
        return Some(text(&catalog["rules"]["networkProfile"]["dnsNetenvName"]));
    }
    let row = find(config, "dnsServers", "id", id)?;
    Some(server_label(row, lang))
}

pub(super) fn server_label(row: &Value, lang: Lang) -> &str {
    let id = text(&row["id"]);
    if let Some(key) = builtin_name_key(id) {
        text(&locale_catalog(lang)["settings"]["dns"][key])
    } else {
        row["name"].as_str().unwrap_or(id)
    }
}

pub(in crate::slint_host::routing) fn protected_server(id: &str) -> bool {
    matches!(
        id,
        BUILTIN_BOOTSTRAP_DNS_ID | BUILTIN_DOMESTIC_DNS_ID | BUILTIN_REMOTE_DNS_ID
    )
}

fn host_records(raw: &str) -> Result<std::collections::BTreeMap<&str, Vec<&str>>, &'static str> {
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (host, raw_addresses) = line.split_once('=').ok_or("DNS_HOST_RECORD_INVALID")?;
            let host = host.trim();
            let mut seen = BTreeSet::new();
            let addresses = raw_addresses
                .split(',')
                .map(str::trim)
                .filter(|ip| !ip.is_empty() && seen.insert(*ip))
                .collect::<Vec<_>>();
            if host.is_empty() || addresses.is_empty() || addresses.iter().any(|ip| !ip_literal(ip))
            {
                return Err("DNS_HOST_RECORD_INVALID");
            }
            Ok((host, addresses))
        })
        .collect()
}

pub(super) fn needs_bootstrap(host: &str) -> bool {
    let host = host.trim();
    !host.is_empty() && !ip_literal(host)
}

fn ip_literal(host: &str) -> bool {
    host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
}

fn valid_bootstrap(server: &Value) -> bool {
    server["enabled"].as_bool() != Some(false)
        && (server["type"] == "local"
            || (server["type"] != "hosts"
                && server["outbound"]["type"] == "direct"
                && server["endpoint"]["host"].as_str().is_some_and(ip_literal)))
}

fn when(field: RoutingEntityField, from: i32, through: i32) -> RoutingEntityField {
    RoutingEntityField {
        visibility_field: 1,
        visibility_choice: from,
        visibility_last_choice: through,
        ..field
    }
}

pub(super) fn names<'a>(
    config: &'a Value,
    collection: &str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    config[collection]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| {
            let id = value["id"].as_str()?;
            Some((id, value["name"].as_str().unwrap_or(id)))
        })
}

pub(super) fn preserve_choice(choices: &mut Choices, id: &str, lang: Lang) -> i32 {
    choices.position(id).unwrap_or_else(|| {
        choices.push(id, format!("{} · {id}", words(lang, "common", "unknown")));
        choices.position(id).unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn dns_group_creation_races_but_edits_preserve_mode_order_and_enabled_state() {
        let mut config = json!({
            "dnsServers":[
                {"id":"a","name":"A","type":"https"},
                {"id":"b","name":"B","type":"tls"},
                {"id":"c","name":"C","type":"udp","enabled":false},
                {"id":"h","name":"H","type":"hosts"}
            ],
            "dnsServerGroups":[]
        });
        let kind = RoutingEntityKind::DnsGroup;
        let edit = |config: &Value, id: &str| {
            let draft = draft(config, kind, id, Lang::EnUS).unwrap();
            let mode = &draft.fields[1];
            let selected = mode.choices.ids.row_data(mode.selected as usize).unwrap();
            (selected, draft.fields)
        };
        let (mode, fields) = edit(&config, "");
        assert_eq!(mode, "race");
        assert_eq!(fields[2].choices.ids.row_count(), 3); // prompt + a + b
        assert_eq!(fields[2].members.row_count(), 0);
        let mut values = [
            ("name", "Group"),
            ("mode", mode.as_str()),
            ("members", "b\na"),
            ("fallback", "a"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(
            apply(&mut config, kind, "", Some(FieldValues(&values))),
            Ok(true)
        );
        let group = &mut config["dnsServerGroups"][0];
        assert_eq!(group["enabled"], true);
        assert_eq!(group["mode"], "race");
        assert_eq!(group["members"], json!(["b", "a"]));
        group["enabled"] = false.into();
        group["mode"] = "fallback".into();
        let id = group["id"].as_str().unwrap().to_owned();
        let (mode, fields) = edit(&config, &id);
        assert_eq!(mode, "fallback");
        assert_eq!(fields[2].choices.ids.row_count(), 1);
        assert_eq!(fields[2].members.row_data(0).unwrap().id, "b");
        assert_eq!(
            fields[3]
                .choices
                .ids
                .row_data(fields[3].selected as usize)
                .unwrap(),
            "a"
        );
        values[0].1 = "Renamed".into();
        values[1].1 = mode.to_string();
        assert_eq!(
            apply(&mut config, kind, &id, Some(FieldValues(&values))),
            Ok(true)
        );
        assert_eq!(config["dnsServerGroups"][0]["enabled"], false);
        assert_eq!(config["dnsServerGroups"][0]["mode"], "fallback");
    }

    #[test]
    fn builtin_resolver_keeps_its_identity_and_rejects_hosts_conversion() {
        let mut config = json!({
            "dnsServers": [{
                "id": BUILTIN_DOMESTIC_DNS_ID, "name": "Stable name", "type": "https", "enabled": true,
                "endpoint": {"host": "192.0.2.10"}, "outbound": {"type": "direct"}
            }]
        });
        let controls = draft(
            &config,
            RoutingEntityKind::DnsServer,
            BUILTIN_DOMESTIC_DNS_ID,
            Lang::EnUS,
        )
        .unwrap()
        .fields;
        assert!(controls[0].read_only);
        let types: Vec<_> = controls[1].choices.ids.iter().collect();
        assert!(types.iter().all(|id| id.as_str() != "hosts"));
        assert!(types.iter().any(|id| id.as_str() == "h3"));
        assert!(types.iter().any(|id| id.as_str() == "quic"));

        let mut fields = [
            ("name", "A name from the editor"),
            ("type", "hosts"),
            ("host", "192.0.2.20"),
            ("outbound", "direct"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
        let before = config.clone();
        assert_eq!(
            apply(
                &mut config,
                RoutingEntityKind::DnsServer,
                BUILTIN_DOMESTIC_DNS_ID,
                Some(FieldValues(&fields))
            ),
            Err("DNS_RESOURCE_PROTECTED"),
        );
        assert_eq!(config, before);

        fields[1].1 = "tls".into();
        assert_eq!(
            apply(
                &mut config,
                RoutingEntityKind::DnsServer,
                BUILTIN_DOMESTIC_DNS_ID,
                Some(FieldValues(&fields))
            ),
            Ok(true),
        );
        assert_eq!(config["dnsServers"][0]["name"], "Stable name");
        assert_eq!(config["dnsServers"][0]["type"], "tls");
        assert_eq!(config["dnsServers"][0]["endpoint"]["host"], "192.0.2.20");
        assert!(config["dnsServers"][0]["endpoint"].get("port").is_none());
    }

    #[test]
    fn dns_protocols_keep_only_their_applicable_fields() {
        let mut config = json!({
            "dnsServers": [
                {
                    "id": "resolver", "name": "Resolver", "type": "https", "enabled": false,
                    "endpoint": {"host": "resolver.example", "port": 443, "path": "/custom-dns"},
                    "outbound": {"type": "direct"}, "bootstrapServerId": "seed"
                },
                {
                    "id": "seed", "name": "Seed", "type": "https",
                    "endpoint": {"host": "192.0.2.1"}, "outbound": {"type": "direct"}
                }
            ]
        });
        let kind = RoutingEntityKind::DnsServer;
        let controls = draft(&config, kind, "resolver", Lang::EnUS).unwrap().fields;
        let type_field = &controls[1];
        let ids: Vec<_> = type_field.choices.ids.iter().collect();
        let visible = |kind: &str, id: &str| {
            let selected = ids.iter().position(|item| item.as_str() == kind).unwrap() as i32;
            let field = controls.iter().find(|field| field.id == id).unwrap();
            (field.visibility_choice..=field.visibility_last_choice).contains(&selected)
        };
        for transport in ["https", "h3", "tls", "quic", "udp", "tcp"] {
            for field in ["host", "port", "outbound", "bootstrap"] {
                assert!(visible(transport, field), "{transport}: {field}");
            }
            assert_eq!(
                visible(transport, "path"),
                matches!(transport, "https" | "h3")
            );
            assert!(!visible(transport, "records"));
        }
        assert!(visible("hosts", "records"));
        assert!(!visible("hosts", "host"));
        assert!(!visible("local", "port"));

        assert_eq!(controls[2].id, "outbound");
        assert_eq!(controls[3].id, "host");
        let apply_protocol = |config: &mut Value, transport: &str, port: &str, host: &str| {
            let values = [
                ("name", "Resolver"),
                ("type", transport),
                ("host", host),
                ("port", port),
                ("path", "/custom-dns"),
                ("outbound", "currentExit"),
                ("bootstrap", "seed"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned()));
            apply(config, kind, "resolver", Some(FieldValues(&values)))
        };
        assert_eq!(
            apply_protocol(&mut config, "h3", "443", "resolver.example"),
            Ok(true)
        );
        let row = &config["dnsServers"][0];
        assert_eq!(row["type"], "h3");
        assert_eq!(row["endpoint"]["port"], 443);
        assert_eq!(row["endpoint"]["path"], "/custom-dns");
        assert_eq!(row["bootstrapServerId"], "seed");
        assert_eq!(row["enabled"], false);

        assert_eq!(
            apply_protocol(&mut config, "quic", "", "resolver.example"),
            Ok(true)
        );
        let row = &config["dnsServers"][0];
        assert_eq!(row["type"], "quic");
        assert_eq!(row["endpoint"], json!({"host": "resolver.example"}));
        assert_eq!(row["outbound"]["type"], "currentExit");
        assert_eq!(row["bootstrapServerId"], "seed");

        for host in ["192.0.2.54", " [2001:db8::1] "] {
            assert_eq!(apply_protocol(&mut config, "quic", "", host), Ok(true));
            assert!(config["dnsServers"][0].get("bootstrapServerId").is_none());
        }
        assert_eq!(apply_protocol(&mut config, "local", "", ""), Ok(true));
        let row = &config["dnsServers"][0];
        assert!(row.get("endpoint").is_none());
        assert!(row.get("bootstrapServerId").is_none());
        assert_eq!(row["outbound"], json!({"type": "direct"}));
    }
}
