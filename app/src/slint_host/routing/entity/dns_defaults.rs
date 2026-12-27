use super::{
    dns::{names, preserve_choice},
    *,
};
use crate::{
    commands::config::stage_runtime_settings_edit,
    runtime::{config::StagedSettingsScope, proxy::runtime_config::StagedSaveOwner},
};
use polaris_config_engine::user_config::network_profile::BUILTIN_NETENV_DHCP_ID;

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
            let mut choices = choices(config, id, lang);
            let value = selected(config, id);
            let position = preserve_choice(&mut choices, &value, lang);
            let mut field = choice(id, label, choices, position);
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
    ui.set_routing_dns_defaults(ModelRc::new(VecModel::from(fields)));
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

fn choices(config: &Value, field: &str, lang: Lang) -> Choices {
    let mut choices = Choices::default();
    let rule_labels = &locale_catalog(lang)["rules"];
    let dns_labels = &locale_catalog(lang)["settings"]["dns"];
    for (id, name) in names(config, "dnsServers") {
        let Some(server) = find(config, "dnsServers", "id", id) else {
            continue;
        };
        if server["enabled"] == false || id == BUILTIN_NETENV_DHCP_ID {
            continue;
        }
        if server["type"] == "hosts" {
            if field == UNMATCHED {
                choices.push(
                    format!("hosts:{id}"),
                    text(&rule_labels["dnsActionHosts"]).replace("{{name}}", name),
                );
            }
        } else {
            let label = match id {
                "builtin-bootstrap" => text(&dns_labels["builtinBootstrapName"]),
                "builtin-domestic" => text(&dns_labels["builtinDomesticName"]),
                "builtin-remote" => text(&dns_labels["builtinRemoteName"]),
                _ => name,
            };
            choices.push(format!("server:{id}"), label);
        }
    }
    if field != REAL_FALLBACK {
        for (id, name) in names(config, "dnsServerGroups") {
            if find(config, "dnsServerGroups", "id", id)
                .is_some_and(|group| group["enabled"] != false)
            {
                choices.push(
                    format!("group:{id}"),
                    text(&rule_labels["dnsActionGroup"]).replace("{{name}}", name),
                );
            }
        }
        choices.push("fakeIp", text(&rule_labels["dnsActionFakeIp"]));
    }
    choices.push("reject", text(&rule_labels["dnsActionReject"]));
    choices
}

fn change(config: &mut Value, field: &str, next: &str, lang: Lang) -> Result<bool, &'static str> {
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
    if choices(config, field, lang).position(next).is_none() {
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
    let lang = runtime_lang(Some(owner));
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
            match change(&mut effective, &edit.identity.id, input.get("value"), lang) {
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
            assert_eq!(
                change(&mut config, REAL_FALLBACK, invalid, Lang::EnUS),
                Err(INVALID)
            );
            assert_eq!(config, initial);
        }
        assert_eq!(
            change(&mut config, REAL_FALLBACK, "server:real", Lang::EnUS),
            Ok(true)
        );
        assert_eq!(
            config["dnsDefaults"][REAL_FALLBACK],
            json!({"type":"server","serverId":"real"})
        );
        assert_eq!(
            config["dnsDefaults"][UNMATCHED],
            initial["dnsDefaults"][UNMATCHED]
        );
        assert_eq!(config["dnsConfig"], initial["dnsConfig"]);
        assert_eq!(
            change(&mut config, UNMATCHED, "hosts:hosts", Lang::EnUS),
            Ok(true)
        );
        assert_eq!(
            config["dnsDefaults"][UNMATCHED]["fallback"],
            json!({"type":"server","serverId":"real"})
        );
        assert_eq!(
            change(&mut config, HOSTS_FALLBACK, "group:group", Lang::EnUS),
            Ok(true)
        );
        assert_eq!(
            config["dnsDefaults"][UNMATCHED]["fallback"],
            json!({"type":"group","groupId":"group"})
        );
        assert_eq!(config["dnsConfig"]["enableFakeIp"], false);
        assert_eq!(
            change(&mut config, REAL_FALLBACK, "reject", Lang::EnUS),
            Err(CONFLICT)
        );
    }
}
