//! Names and safe projections shared by the saved changes and unsaved drafts.
use super::{words, Lang};
use crate::runtime::proxy::{PendingChangesSummary, PendingConfigChange, PendingExit};
use serde_json::Value;
use slint::SharedString;

pub(super) fn field_label(lang: Lang, field: &str) -> &'static str {
    let key = match field.split('/').next().unwrap_or(field) {
        "dnsConfig.enableFakeIp" => return "FakeIP",
        "speedTestUrl" => "/settings/network/speedTestUrl",
        "tunConfig" => "/settings/section/tun",
        "networkInterfaces" => "/settings/network/interfaceBlock",
        "dnsConfig" | "dnsServers" | "dnsServerGroups" | "dnsDefaults" => "/settings/section/dns",
        "networkProfiles" => "/rules/networkProfile/title",
        "ruleResources" => "/settings/section/ruleResources",
        "regionRouting" => "/settings/section/regionRouting",
        "singboxDashboard" => "/settings/section/singboxDashboard",
        "clashApiSecret" => "/settings/network/mgmtSecret",
        "allowLan" => "/settings/network/allowLan",
        "bypassLAN" => "/settings/advanced/bypassLAN",
        "bypassLANList" => "/settings/section/bypassLanList",
        "enableIPv6" => "/settings/general/enableIPv6",
        "mixedPort" => "/settings/network/mixedPort",
        "tlsFragment" => "/settings/advanced/tlsFragment",
        "utlsPolicy" => "/settings/utls/label",
        "interruptConnectionsOnSwitch" => "/settings/network/interruptOnSwitch",
        "fakeIpFilter" => "/settings/advanced/fakeIpFilter",
        "fakeIpFilterList" => "/settings/section/fakeIpFilterList",
        "blockBrowserDoh" => "/settings/dns/browserDohTitle",
        "browserDohList" => "/settings/dns/browserDohFold",
        "blockQuic" => "/settings/advanced/blockQuic",
        "webrtcLeakProtection" => "/settings/network/webrtcLeakProtection",
        "bypassProcesses" => "/settings/section/bypassProcesses",
        "customAppPresets" => "/settings/section/customAppPresets",
        "disableLogFile" => "/settings/advanced/disableLogFile",
        "proxyMode" => "/home/pendingConfigRoutingMode",
        "proxyModeType" => "/home/pendingConfigTakeover",
        "httpPort" => "/home/pendingConfigHttpPort",
        "selectedServerId" => "/home/exitNode",
        "selectionIntent" => "/autoSelect/choose",
        "appRoutingEnabled" | "appRules" => "/sidebar/appPolicy",
        "logLevel" => "/logs/currentLevel",
        "trafficRules" => "/sidebar/rules",
        "dnsRules" => "/settings/backup/catDnsRules",
        "servers" => "/sidebar/server",
        "networkInterfaces.direct" => "/settings/network/directInterface",
        "networkInterfaces.proxy" => "/settings/network/proxyInterface",
        "tunConfig.mtu" => "/node/field/mtu",
        "tunConfig.autoRoute" => "/settings/tun/autoRoute",
        "tunConfig.strictRoute" => "/settings/tun/strictRoute",
        "tunConfig.udpNatType" => "/settings/tun/natType",
        "tunConfig.inboundExcludeCidrs" => "/settings/tun/inboundExcludeFold",
        "tunConfig.neighborDomains" => "/settings/advanced/neighborDomains",
        "tunConfig.macFilterMode" | "tunConfig.macFilterList" => "/settings/advanced/macFilter",
        "dnsDefaults.connectionResolution" => "/settings/dns/connectionResolution",
        "dnsConfig.takeoverSystemDns" => "/settings/advanced/takeoverSystemDns",
        "dnsConfig.optimisticCache" => "/settings/advanced/optimisticCache",
        "dnsConfig.dnsTimeoutMs" => "/settings/advanced/dnsTimeout",
        "dnsConfig.domesticDns" => "/settings/dns/domesticDns",
        "dnsConfig.foreignDns" => "/settings/dns/remoteDns",
        "dnsConfig.nodeResolverSingle" => "/settings/advanced/nodeResolverSingleLabel",
        "dnsConfig.nodeResolverPool" => "/settings/dns/raceUpstreams",
        "dnsConfig.resolveNodeDomainsAhead" => "/settings/dns/raceStrategy",
        _ => return words(lang, "home", "pendingConfigDetailsUnavailable"),
    };
    let catalog = super::super::locale_catalog(lang);
    catalog
        .pointer(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| words(lang, "home", "pendingConfigDetailsUnavailable"))
}

fn exit_label(lang: Lang, value: &PendingExit) -> &str {
    match value {
        PendingExit::Direct => words(lang, "home", "routingDirect"),
        PendingExit::Block => words(lang, "home", "routingBlock"),
        PendingExit::Auto => words(lang, "autoSelect", "choose"),
        PendingExit::Unselected => words(lang, "mobileHome", "noNodeSelected"),
        PendingExit::Node { name } => {
            name.as_deref()
                .unwrap_or(words(lang, "vpnAuth", "unknownNode"))
        }
    }
}

// Only values already projected by pending_public_value may enter this text.
fn value_label(lang: Lang, value: Option<&Value>) -> String {
    match value {
        Some(Value::Bool(enabled)) => words(
            lang,
            "home",
            if *enabled {
                "pendingValueEnabled"
            } else {
                "pendingValueDisabled"
            },
        ),
        Some(Value::Number(number)) => return number.to_string(),
        Some(Value::String(mode)) => match mode.as_str() {
            "direct" => words(lang, "home", "routingDirect"),
            "smart" => words(lang, "home", "routingSmart"),
            "global" => words(lang, "home", "routingGlobal"),
            "tun" => field_label(lang, "tunConfig"),
            "systemProxy" => super::super::locale_catalog(lang)["settings"]["tun"]
                ["interceptSystemProxy"]
                .as_str()
                .unwrap_or_default(),
            "manual" => super::super::locale_catalog(lang)["settings"]["tun"]["interceptManual"]
                .as_str()
                .unwrap_or_default(),
            _ => mode.as_str(),
        },
        _ => words(lang, "common", "default"),
    }
    .to_owned()
}

pub(super) fn append(lang: Lang, summary: &PendingChangesSummary, rows: &mut Vec<SharedString>) {
    let home = |key| words(lang, "home", key);
    let transition = |label: &str, from: &str, to: &str| {
        home("pendingConfigTransition")
            .replace("{{label}}", label)
            .replace("{{before}}", from)
            .replace("{{after}}", to)
    };
    for change in &summary.config_changes {
        let row = match change {
            PendingConfigChange::Exit { before, after } => transition(
                home("exitNode"),
                exit_label(lang, before),
                exit_label(lang, after),
            ),
            PendingConfigChange::Setting {
                field,
                before,
                after,
            } => {
                let label = field_label(lang, field);
                if before.is_none() && after.is_none() {
                    home("pendingConfigFieldChanged").replace("{{label}}", label)
                } else {
                    transition(
                        label,
                        &value_label(lang, before.as_ref()),
                        &value_label(lang, after.as_ref()),
                    )
                }
            }
            PendingConfigChange::Rules {
                field,
                added,
                modified,
                removed,
                reordered,
                added_name,
                modified_name,
                removed_name,
            } => {
                let mut parts = vec![field_label(lang, field).to_owned()];
                for (key, count, name) in [
                    ("pendingRulesAdded", added, added_name),
                    ("pendingRulesModified", modified, modified_name),
                    ("pendingRulesRemoved", removed, removed_name),
                ] {
                    if *count == 0 {
                        continue;
                    }
                    let count = home(key).replace("{{n}}", &count.to_string());
                    parts.push(match name {
                        Some(name) => format!("{count} ({name})"),
                        None => count,
                    });
                }
                if *reordered {
                    parts.push(home("pendingRulesReordered").to_owned());
                }
                parts.join(" · ")
            }
        };
        if !rows.iter().any(|s| s.as_str() == row) {
            rows.push(row.into());
        }
    }
}
