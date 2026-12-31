use super::*;
use crate::{
    commands::config::stage_runtime_settings_edit,
    runtime::{config::StagedSettingsScope, proxy::runtime_config::StagedSaveOwner},
};
use polaris_config_engine::user_config::network_profile::BUILTIN_NETENV_DHCP_ID;
use polaris_slint_desktop_surface::{DnsDefaultField, PolicyChoice, PolicyGroup};

const UNMATCHED: &str = "unmatchedAction";
const REAL_FALLBACK: &str = "realQueryFallbackAction";
const HOSTS_FALLBACK: &str = "hostsFallback";
const DOMESTIC: &str = "server:builtin-domestic";

pub(in crate::slint_host::routing) fn publish(ui: &Dashboard, config: &Value, owner: &AppRuntime) {
    let lang = runtime_lang(Some(owner));
    let labels = &locale_catalog(lang)["settings"]["dns"];
    let mut fields = Vec::new();
    if config["dnsDefaults"].is_object() {
        let unmatched = selected(config, UNMATCHED);
        for (id, label) in [
            (UNMATCHED, text(&labels["defaultUnmatched"])),
            (REAL_FALLBACK, text(&labels["realQueryFallback"])),
            (HOSTS_FALLBACK, words(lang, "rules", "dnsHostsFallback")),
        ] {
            if id == REAL_FALLBACK && unmatched != "fakeIp"
                || id == HOSTS_FALLBACK && !unmatched.starts_with("hosts:")
            {
                continue;
            }
            let mut field = field_options(config, id, lang);
            field.label = label.into();
            match id {
                UNMATCHED if cfg!(desktop) => {
                    let default_last =
                        text(&locale_catalog(lang)["rules"]["dnsWorkspace"]["defaultLast"]);
                    field.text = format!("{} · {default_last}", text(&labels["builtinTag"])).into();
                }
                REAL_FALLBACK => field.text = text(&labels["realQueryFallbackHint"]).into(),
                _ => {}
            }
            fields.push(field);
        }
    }
    let mut next = ModelRc::new(VecModel::from(fields));
    super::super::retain_identified_rows(&ui.get_routing_dns_defaults(), &mut next, |field| {
        &field.id
    });
    ui.set_routing_dns_defaults(next);
}

fn selected(config: &Value, field: &str) -> String {
    let defaults = &config["dnsDefaults"];
    let action = match field {
        HOSTS_FALLBACK => &defaults[UNMATCHED]["fallback"],
        _ => &defaults[field],
    };
    match action["type"].as_str() {
        Some("server") => format!("server:{}", text(&action["serverId"])),
        Some("group") => format!("group:{}", text(&action["groupId"])),
        Some("hostsFirst") => format!("hosts:{}", text(&action["hostsServerId"])),
        Some(kind) => kind.to_owned(),
        None if field == UNMATCHED => "fakeIp".to_owned(),
        None if field == HOSTS_FALLBACK => defaults["directServerId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(|id| format!("server:{id}"))
            .unwrap_or_else(|| DOMESTIC.into()),
        None => DOMESTIC.into(),
    }
}

fn outbound(config: &Value, server: &Value, lang: Lang) -> String {
    let catalog = locale_catalog(lang);
    let dns = &catalog["settings"]["dns"];
    let target = &server["outbound"];
    match text(&target["type"]) {
        "currentExit" => text(&dns["outboundCurrentExit"]).into(),
        "node" => {
            let name = find(config, "servers", "id", text(&target["nodeId"]))
                .and_then(|node| node["name"].as_str())
                .unwrap_or_else(|| text(&catalog["rules"]["dnsActionMissingNode"]));
            text(&dns["outboundNode"]).replace("{{name}}", name)
        }
        _ => text(&dns["outboundDirect"]).into(),
    }
}

pub(in crate::slint_host::routing) fn server_description(
    config: &Value,
    server: &Value,
    lang: Lang,
) -> (&'static str, String) {
    let kind = text(&server["type"]);
    let tag = match kind {
        "https" => "DoH · H2",
        "h3" => "DoH · H3",
        "quic" => "DoQ",
        "tls" => "DoT",
        _ => text(&locale_catalog(lang)["settings"]["dns"][format!("serverType_{kind}")]),
    };
    (
        tag,
        endpoint_detail(server, &outbound(config, server, lang), lang),
    )
}

fn endpoint_detail(server: &Value, exit: &str, lang: Lang) -> String {
    let kind = text(&server["type"]);
    if matches!(kind, "local" | "hosts") {
        return String::new();
    }
    let catalog = locale_catalog(lang);
    let endpoint = &server["endpoint"];
    let mut address = text(&endpoint["host"]).trim().to_owned();
    if address.is_empty() {
        address = text(&catalog["rules"]["dnsActionEndpointMissing"]).into();
    }
    if let Some(port) = endpoint["port"].as_u64().filter(|port| *port != 0) {
        address.push_str(&format!(":{port}"));
    }
    if matches!(kind, "https" | "h3") {
        let path = text(&endpoint["path"])
            .split(['?', '#'])
            .next()
            .unwrap_or_default();
        address.push_str(if path.is_empty() { "/dns-query" } else { path });
    }
    format!("{address} · {exit}")
}

// A real-IP fallback cannot recurse into FakeIP, another group or Hosts.
fn allowed(field: &str, kind: &str) -> bool {
    match kind {
        "hosts" => field == UNMATCHED,
        "group" | "fakeIp" => field != REAL_FALLBACK,
        "server" | "reject" => true,
        _ => false,
    }
}

fn selectable(config: &Value, field: &str, target: &str) -> bool {
    let Some((kind, id)) = target.split_once(':') else {
        return matches!(target, "fakeIp" | "reject") && allowed(field, target);
    };
    if !allowed(field, kind) {
        return false;
    }
    match kind {
        "group" => {
            find(config, "dnsServerGroups", "id", id).is_some_and(|row| row["enabled"] != false)
        }
        "server" | "hosts" => {
            id != BUILTIN_NETENV_DHCP_ID
                && find(config, "dnsServers", "id", id).is_some_and(|row| {
                    row["enabled"] != false && (row["type"] == "hosts") == (kind == "hosts")
                })
        }
        _ => false,
    }
}

fn field_options(config: &Value, field: &str, lang: Lang) -> DnsDefaultField {
    let current = selected(config, field);
    let catalog = locale_catalog(lang);
    let rules = &catalog["rules"];
    let dns = &catalog["settings"]["dns"];
    let unavailable = text(&rules["dnsActionUnavailable"]);
    let resource = |id: String, label: &str, detail: String, row: &Value| {
        let disabled = row["enabled"] == false;
        PolicyChoice {
            id: id.into(),
            label: label.into(),
            disabled,
            detail: if disabled {
                format!("{unavailable} · {detail}")
            } else {
                detail
            }
            .into(),
            ..Default::default()
        }
    };
    let mut servers = Vec::new();
    let mut hosts = Vec::new();
    let mut groups = Vec::new();
    let mut exits = std::collections::HashMap::new();
    for server in config["dnsServers"].as_array().into_iter().flatten() {
        let Some(id) = server["id"].as_str() else {
            continue;
        };
        if id == BUILTIN_NETENV_DHCP_ID {
            continue;
        }
        let name = dns::server_label(server, lang);
        let exit = outbound(config, server, lang);
        let label = text(&dns[format!("serverType_{}", text(&server["type"]))]);
        let address = endpoint_detail(server, &exit, lang);
        let detail = if address.is_empty() {
            label.to_owned()
        } else {
            format!("{label} · {address}")
        };
        exits.insert(id, (&server["outbound"], exit));
        if server["type"] == "hosts" {
            if allowed(field, "hosts") {
                hosts.push(resource(format!("hosts:{id}"), name, detail, server));
            }
        } else {
            servers.push(resource(format!("server:{id}"), name, detail, server));
        }
    }
    let mut responses = Vec::new();
    if allowed(field, "group") {
        for group in config["dnsServerGroups"].as_array().into_iter().flatten() {
            let Some(id) = group["id"].as_str() else {
                continue;
            };
            let mode = if group["mode"] == "race" {
                "groupRace"
            } else {
                "groupFallback"
            };
            let members = group["members"].as_array().map_or(&[][..], Vec::as_slice);
            let count = text(&rules["dnsWorkspace"]["memberCount"])
                .replace("{{count}}", &members.len().to_string());
            let mut names = members.iter().filter_map(|m| exits.get(text(m)));
            let exit = match names.next() {
                None => text(&rules["dnsActionNoMembers"]),
                Some((outbound, _)) if names.any(|(other, _)| outbound != other) => {
                    text(&rules["dnsActionMixedOutbound"])
                }
                Some((_, first)) => first.as_str(),
            };
            groups.push(resource(
                format!("group:{id}"),
                group["name"].as_str().unwrap_or(id),
                format!("{} · {count} · {exit}", text(&dns[mode])),
                group,
            ));
        }
    }
    if allowed(field, "fakeIp") {
        responses.push(PolicyChoice {
            id: "fakeIp".into(),
            label: text(&rules["dnsActionFakeIp"]).into(),
            detail: text(&rules["dnsActionDescription_fakeIp"]).into(),
            ..Default::default()
        });
    }
    responses.push(PolicyChoice {
        id: "reject".into(),
        label: text(&rules["dnsActionReject"]).into(),
        detail: text(&rules["dnsActionDescription_reject"]).into(),
        danger: true,
        ..Default::default()
    });
    // A removed target stays visible without silently selecting a different resolver.
    let mut options = DnsDefaultField {
        id: field.into(),
        ..Default::default()
    };
    let mut sections = Vec::new();
    let (kind, key) = current.split_once(':').unwrap_or(("response", &current));
    for (category, title, mut choices) in [
        ("group", "Group", groups),
        ("server", "Server", servers),
        ("hosts", "Hosts", hosts),
        ("response", "Response", responses),
    ] {
        if kind == category {
            let item = choices
                .iter()
                .find(|item| item.id.as_str() == current)
                .cloned()
                .unwrap_or_else(|| {
                    let (label, detail) = if kind == "response" {
                        (
                            text(&dns["defaultAdvanced"]).replace("{{type}}", key),
                            text(&rules["dnsActionLegacy"]),
                        )
                    } else {
                        (
                            text(&rules[format!("dnsActionMissing{title}")]).replace("{{id}}", key),
                            unavailable,
                        )
                    };
                    let missing = PolicyChoice {
                        id: current.clone().into(),
                        label: label.into(),
                        detail: detail.into(),
                        disabled: true,
                        ..Default::default()
                    };
                    choices.push(missing.clone());
                    missing
                });
            options.selected = item;
            options.selected_group = category.into();
        }
        if !choices.is_empty() {
            sections.push(PolicyGroup {
                id: category.into(),
                label: text(&rules[format!("dnsAction{title}Heading")]).into(),
                choices: ModelRc::new(VecModel::from(choices)),
            });
        }
    }
    options.groups = ModelRc::new(VecModel::from(sections));
    options
}

fn change(config: &mut Value, field: &str, next: &str) -> Result<bool, &'static str> {
    if !config["dnsDefaults"].is_object()
        || !matches!(field, UNMATCHED | HOSTS_FALLBACK | REAL_FALLBACK)
    {
        return Err(INVALID);
    }
    let current = selected(config, UNMATCHED);
    if field == HOSTS_FALLBACK && !current.starts_with("hosts:")
        || field == REAL_FALLBACK && current != "fakeIp"
    {
        return Err(CONFLICT);
    }
    if selected(config, field) == next {
        return Ok(false);
    }
    if !selectable(config, field, next) {
        return Err(INVALID);
    }
    let to_action = |key: &str| super::super::editor::dns_target(config, key);
    let action = if let Some(hosts_id) = next.strip_prefix("hosts:") {
        let fallback = selected(config, HOSTS_FALLBACK);
        json!({ "type": "hostsFirst", "hostsServerId": hosts_id, "fallback": to_action(&fallback)? })
    } else {
        to_action(next)?
    };
    if field == REAL_FALLBACK {
        config["dnsDefaults"][REAL_FALLBACK] = action;
    } else {
        if field == HOSTS_FALLBACK {
            config["dnsDefaults"][UNMATCHED]["fallback"] = action;
        } else {
            config["dnsDefaults"][UNMATCHED] = action;
        }
        config["dnsConfig"]["enableFakeIp"] = Value::Bool(next == "fakeIp" && field == UNMATCHED);
        config["dnsConfig"]["fakeIpTunAutoEnable"] = Value::Bool(false);
    }
    Ok(true)
}

pub(super) async fn save(owner: &AppRuntime, edit: RoutingEntityEdit) -> WriteResult {
    let cfg = owner.config();
    let (saved, revision) = cfg.published_config().ok_or(CONFLICT)?;
    if revision != edit.identity.saved_revision
        || config_version(&saved) != edit.identity.saved_version
    {
        return Err(CONFLICT);
    }
    let mut effective = saved.clone();
    let staged =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    if edit.identity.row_stage_revision != Some(staged.revision) {
        return Err(CONFLICT);
    }
    if staged.legacy_pending {
        return Err("CONFIG_WRITE_PENDING");
    }
    let input = FieldValues(&edit.fields);
    if selected(&effective, &edit.identity.id) != input.get("expectedValue") {
        return Err(CONFLICT);
    }
    let (result, prepared) = cfg
        .prepare_config_edit(|candidate| {
            if cfg.saved_revision() != revision
                || config_version(candidate) != edit.identity.saved_version
            {
                return Decision::Skip(Err(CONFLICT));
            }
            match change(&mut effective, &edit.identity.id, input.get("value")) {
                Ok(true) => {
                    *candidate = effective;
                    Decision::Write(Ok(()))
                }
                result => Decision::Skip(result.map(|_| ())),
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
    let Some(prepared) = prepared else {
        return Ok(WriteReceipt::Runtime(None));
    };
    if !staged.fields.is_empty() {
        let apply_owner = StagedSaveOwner::capture(owner.proxy(), prepared.revision);
        stage_runtime_settings_edit(
            owner,
            &prepared,
            staged.revision,
            apply_owner,
            StagedSettingsScope::Network,
        )
        .map_err(staged_write_error)?;
        return Ok(WriteReceipt::Staged);
    }
    apply_editor_write(
        owner,
        &prepared,
        EditorStage::Settings(StagedSettingsScope::Network, staged.revision),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    use slint::Model;

    #[test]
    fn dns_type_labels_keep_endpoint_details_separate_from_the_protocol() {
        for (kind, label) in [
            ("https", "DoH · H2"),
            ("h3", "DoH · H3"),
            ("quic", "DoQ"),
            ("tls", "DoT"),
            ("udp", "UDP"),
            ("tcp", "TCP"),
        ] {
            let server = json!({"type":kind, "endpoint":{"host":"resolver.example","port":1234}});
            let (tag, detail) = server_description(&Value::Null, &server, Lang::EnUS);
            assert_eq!(tag, label);
            assert!(detail.contains("resolver.example:1234"));
            assert_eq!(
                detail.contains("/dns-query"),
                matches!(kind, "https" | "h3")
            );
        }
        for kind in ["local", "hosts"] {
            let (tag, detail) = server_description(&Value::Null, &json!({"type":kind}), Lang::ZhCN);
            assert!(!tag.is_empty());
            assert!(detail.is_empty());
        }
    }

    #[test]
    fn dns_policy_groups_preserve_identity_and_show_why_a_target_is_unavailable() {
        let mut config = json!({
            "dnsDefaults":{"unmatchedAction":{"type":"server","serverId":"old"}},
            "dnsServers":[
                {"id":"before","name":"Resolver","type":"https","enabled":false,
                    "endpoint":{"host":"dns.example.test","port":443,"path":"/dns-query?private=1"}},
                {"id":"after","name":"Resolver","type":"tls","outbound":{"type":"currentExit"}},
                {"id":"hosts","type":"hosts"},
                {"id":BUILTIN_NETENV_DHCP_ID,"type":"udp"}
            ],
            "dnsServerGroups":[{"id":"dual","mode":"race","members":["before","after"],"enabled":false}]
        });
        let field = field_options(&config, UNMATCHED, Lang::EnUS);
        assert_eq!(field.selected.id, "server:old");
        assert!(field.selected.disabled);
        assert_eq!(field.selected_group, "server");
        let groups = field.groups.iter().collect::<Vec<_>>();
        assert_eq!(
            groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["group", "server", "hosts", "response"]
        );
        assert!(groups[0]
            .choices
            .row_data(0)
            .unwrap()
            .detail
            .contains("Mixed egress"));
        let servers = groups[1].choices.iter().collect::<Vec<_>>();
        assert_eq!(servers.len(), 3);
        assert_eq!(servers[0].label, servers[1].label);
        assert!(servers[0].detail.contains("dns.example.test:443/dns-query"));
        assert!(!servers[0].detail.contains("private"));
        assert!(servers[0].disabled && !servers[1].disabled);
        for target in [
            "group:dual",
            "server:before",
            "server:hosts",
            "hosts:after",
            "server:builtin-netenv-dhcp",
        ] {
            assert_eq!(change(&mut config, UNMATCHED, target), Err(INVALID));
        }
        assert_eq!(change(&mut config, UNMATCHED, "server:after"), Ok(true));
        assert_eq!(selected(&config, UNMATCHED), "server:after");
    }

    #[test]
    fn fake_ip_real_query_fallback_is_independent_and_rejects_group_or_hosts() {
        let mut config = json!({
            "dnsDefaults": { "unmatchedAction": {"type": "fakeIp"}, "directServerId": "real" },
            "dnsConfig": {"enableFakeIp": true, "fakeIpTunAutoEnable": false},
            "dnsServers": [{"id":"real","type":"udp"}, {"id":"hosts","type":"hosts"}],
            "dnsServerGroups": [{"id":"group","members":["real"]}]
        });
        let initial = config.clone();
        for invalid in ["group:group", "hosts:hosts", "fakeIp", "server:missing"] {
            assert_eq!(change(&mut config, REAL_FALLBACK, invalid), Err(INVALID));
            assert_eq!(config, initial);
        }
        assert_eq!(change(&mut config, REAL_FALLBACK, "server:real"), Ok(true));
        assert_eq!(
            config["dnsDefaults"][REAL_FALLBACK],
            json!({"type":"server","serverId":"real"})
        );
        assert_eq!(
            config["dnsDefaults"][UNMATCHED],
            initial["dnsDefaults"][UNMATCHED]
        );
        assert_eq!(config["dnsConfig"], initial["dnsConfig"]);
        assert_eq!(change(&mut config, UNMATCHED, "hosts:hosts"), Ok(true));
        assert_eq!(
            config["dnsDefaults"][UNMATCHED]["fallback"],
            json!({"type":"server","serverId":"real"})
        );
        assert_eq!(change(&mut config, HOSTS_FALLBACK, "group:group"), Ok(true));
        assert_eq!(
            config["dnsDefaults"][UNMATCHED]["fallback"],
            json!({"type":"group","groupId":"group"})
        );
        assert_eq!(config["dnsConfig"]["enableFakeIp"], false);
        assert_eq!(change(&mut config, REAL_FALLBACK, "reject"), Err(CONFLICT));
    }
}
