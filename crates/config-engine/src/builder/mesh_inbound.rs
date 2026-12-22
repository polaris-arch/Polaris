//! 用户态组网入站策略，只为实际生成的端点授权。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::builder::endpoint_routes::strip_catch_all;
use crate::builder::endpoints::endpoint_protocol;
use crate::singbox::{DnsRule, Endpoint, OneOrMany, RouteRule, SingBoxConfig};
use crate::user_config::app_config::UserConfig;
use crate::user_config::collections::dedupe_trim;
use crate::user_config::rules::parse_port_values;
use crate::user_config::server_config::{
    validate_mesh_inbound_policy, MeshInboundGrant, MeshInboundNetwork, MeshInboundPolicy,
    MeshInboundTarget, Protocol, ServerConfig,
};

fn all_local_ports(policy: Option<&MeshInboundPolicy>) -> bool {
    matches!(policy, None | Some(MeshInboundPolicy::Services(_)))
}

pub(super) fn forwarded_subnets(server: &ServerConfig) -> Vec<String> {
    match &server.mesh_inbound_policy {
        Some(MeshInboundPolicy::Services(settings)) if settings.forward => {
            dedupe_trim(settings.target_cidrs.iter().cloned())
        }
        // MASQUE 要先向对端发布指定目标，包才会到达入站规则。来源和端口仍按逐条授权。
        // 旧规则中的 /0 不是让本机成为全网出口的授权。
        Some(MeshInboundPolicy::Allowlist { rules })
            if server.protocol == Protocol::MasqueClient =>
        {
            strip_catch_all(&dedupe_trim(
                rules
                    .iter()
                    .filter(|r| r.target == MeshInboundTarget::Forward)
                    .flat_map(|r| r.target_cidrs.iter().cloned()),
            ))
        }
        _ => Vec::new(),
    }
}

fn advertised_subnets(endpoint: &Endpoint) -> Vec<String> {
    if let Some(routes) = &endpoint.advertise_routes {
        return strip_catch_all(routes);
    }
    // 自定义端点保留原始 JSON。MASQUE 还允许单个字符串。
    let routes = match endpoint.extra.get("advertise_routes") {
        Some(serde_json::Value::String(cidr)) => vec![cidr.clone()],
        Some(serde_json::Value::Array(routes)) => routes
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => return Vec::new(),
    };
    strip_catch_all(&routes)
}

fn ingress(tag: &str) -> OneOrMany<String> {
    OneOrMany::Many(vec![tag.to_owned()])
}

fn reject(tag: &str, destinations: Option<Vec<String>>) -> RouteRule {
    RouteRule {
        inbound: Some(ingress(tag)),
        ip_cidr: destinations,
        action: Some("reject".into()),
        no_drop: Some(true),
        ..RouteRule::default()
    }
}

/// The Core maps a userspace endpoint's own address to a loopback destination.
/// When the primary TUN exists, deliver to its actual host address without
/// opening a loopback-only listener or relying on a return route to the peer.
pub(crate) fn default_local_services(
    config: &UserConfig,
    id_to_tag: &BTreeMap<String, String>,
    emitted: &[Endpoint],
    tun_addresses: Option<&[String]>,
) -> Vec<RouteRule> {
    let tags: Vec<_> = config
        .servers
        .iter()
        .filter(|server| {
            all_local_ports(server.mesh_inbound_policy.as_ref())
                && endpoint_protocol(server).is_some()
                && !crate::warp::is_warp_server(server)
        })
        .filter_map(|server| id_to_tag.get(&server.id))
        .filter(|tag| emitted.iter().any(|ep| &ep.tag == *tag))
        .cloned()
        .collect();
    if tags.is_empty() {
        return Vec::new();
    }
    let direct = |destinations, address| RouteRule {
        inbound: Some(OneOrMany::Many(tags.clone())),
        ip_cidr: Some(destinations),
        override_address: address,
        action: Some("route".into()),
        outbound: Some("direct".into()),
        ..Default::default()
    };
    let Some(addresses) = tun_addresses else {
        return vec![direct(local_targets(), None)];
    };
    addresses
        .iter()
        .filter_map(|cidr| {
            let (address, _) = cidr.split_once('/')?;
            let target = if address.contains(':') {
                "::1/128"
            } else {
                "127.0.0.1/32"
            };
            Some(direct(vec![target.into()], Some(address.into())))
        })
        .collect()
}

fn local_targets() -> Vec<String> {
    vec!["127.0.0.1/32".into(), "::1/128".into()]
}

/// An unlisted subnet must not fall through to LAN bypass, DNS hijacking
/// or the selected public proxy. Ordinary outbound traffic has other tags.
fn reject_other_targets(tags: Vec<String>) -> RouteRule {
    RouteRule {
        type_field: Some("logical".into()),
        mode: Some("and".into()),
        rules: Some(vec![
            RouteRule {
                inbound: Some(OneOrMany::Many(tags)),
                ..Default::default()
            },
            RouteRule {
                ip_cidr: Some(local_targets()),
                invert: Some(true),
                ..Default::default()
            },
        ]),
        action: Some("reject".into()),
        no_drop: Some(true),
        ..Default::default()
    }
}

fn grants(tag: &str, rule: &MeshInboundGrant) -> Vec<RouteRule> {
    let network = match rule.network {
        MeshInboundNetwork::Tcp => vec!["tcp".into()],
        MeshInboundNetwork::Udp => vec!["udp".into()],
        MeshInboundNetwork::Both => vec!["tcp".into(), "udp".into()],
    };
    let destinations = match rule.target {
        MeshInboundTarget::Local => local_targets(),
        MeshInboundTarget::Forward => rule
            .target_cidrs
            .iter()
            .map(|c| c.trim().to_owned())
            .collect(),
    };
    // 单端口与范围分开：不依赖 sing-box 对 port + port_range 同时出现时的组合语义。
    rule.ports
        .iter()
        .map(|token| {
            let (ports, ranges) = parse_port_values(std::slice::from_ref(token));
            RouteRule {
                inbound: Some(ingress(tag)),
                source_ip_cidr: Some(
                    rule.source_cidrs
                        .iter()
                        .map(|c| c.trim().to_owned())
                        .collect(),
                ),
                ip_cidr: Some(destinations.clone()),
                network: Some(network.clone()),
                port: (!ports.is_empty()).then_some(OneOrMany::Many(ports)),
                port_range: (!ranges.is_empty()).then_some(ranges),
                action: Some("route".into()),
                outbound: Some("direct".into()),
                ..RouteRule::default()
            }
        })
        .collect()
}

/// 在 network canary 与所有通用规则写完后调用；最终 `route.rules` / `dns.rules` 均绝对置顶。
pub fn apply_mesh_inbound_policies(
    config: &UserConfig,
    id_to_tag: &BTreeMap<String, String>,
    singbox: &mut SingBoxConfig,
    native_host: bool,
) -> Result<(), String> {
    let mut route_head = Vec::new();
    let mut dns_head = Vec::new();
    let mut local_endpoints = Vec::new();
    let mut defaults = Vec::new();
    for server in &config.servers {
        validate_mesh_inbound_policy(server).map_err(str::to_owned)?;
        let Some(protocol) = endpoint_protocol(server) else {
            continue;
        };
        if crate::warp::is_warp_server(server) {
            continue;
        }
        let Some(tag) = id_to_tag.get(&server.id) else {
            // 被 detour/配置门剔除的节点没有可接收的 endpoint；既有 invalid report 负责告知。
            continue;
        };
        let Some(endpoint) = singbox
            .endpoints
            .as_mut()
            .and_then(|all| all.iter_mut().find(|ep| &ep.tag == tag))
        else {
            // 未发射的 endpoint 无入站路径（已由构造门另行报告），不发孤儿授权规则。
            continue;
        };
        let policy = server.mesh_inbound_policy.as_ref();
        let all_ports = all_local_ports(policy);
        if !native_host || !all_ports {
            local_endpoints.push(tag.clone());
        }
        // 仅转发本端指定的网段。接收的路由和默认出口不授予入站。
        let subnets = match (server.protocol, protocol) {
            (_, Protocol::Tailscale) | (Protocol::Custom, Protocol::MasqueClient) => {
                advertised_subnets(endpoint)
            }
            _ => forwarded_subnets(server),
        };
        if server.protocol == Protocol::MasqueClient && !subnets.is_empty() {
            // 只在主配置发布，不让测速等临时端点替用户发布路由。
            endpoint.advertise_routes = Some(subnets.clone());
        }
        if all_ports {
            defaults.push(tag.clone());
            if !subnets.is_empty() {
                route_head.push(RouteRule {
                    inbound: Some(ingress(tag)),
                    ip_cidr: Some(subnets),
                    network: Some(vec!["tcp".into(), "udp".into()]),
                    action: Some("route".into()),
                    outbound: Some("direct".into()),
                    ..RouteRule::default()
                });
            }
            continue;
        }
        if let Some(MeshInboundPolicy::Allowlist { rules }) = policy {
            for rule in rules
                .iter()
                .filter(|r| r.target == MeshInboundTarget::Local)
            {
                route_head.extend(grants(tag, rule));
            }
            // 即使目标段是 0/0，也不能借目标 CIDR 授权穿透隧道地址→loopback 的本机服务。
            route_head.push(reject(
                tag,
                Some(vec![
                    "127.0.0.0/8".into(),
                    "::1/128".into(),
                    "::ffff:127.0.0.0/104".into(),
                    "0.0.0.0/32".into(),
                    "::/128".into(),
                    "::ffff:0.0.0.0/128".into(),
                ]),
            ));
            for rule in rules
                .iter()
                .filter(|r| r.target == MeshInboundTarget::Forward)
            {
                route_head.extend(grants(tag, rule));
            }
        }
        route_head.push(reject(tag, None));
        // 允许的 53 端口走上方服务规则。若进入 Core 解析路径，仍不能借用本机的解析缓存。
        dns_head.push(DnsRule {
            inbound: Some(ingress(tag)),
            action: Some("reject".into()),
            method: Some("default".into()),
            no_drop: Some(true),
            ..DnsRule::default()
        });
    }
    if !defaults.is_empty() {
        route_head.push(reject_other_targets(defaults));
    }
    if !route_head.is_empty() {
        let route = singbox.route.as_mut().ok_or("mesh-inbound-route-missing")?;
        if singbox.inbounds.iter().any(|i| i.type_field == "tun") {
            route.local_endpoint_inbound = local_endpoints;
        }
        route_head.append(&mut route.rules);
        route.rules = route_head;
    }
    if !dns_head.is_empty() {
        let dns = singbox.dns.as_mut().ok_or("mesh-inbound-dns-missing")?;
        dns_head.extend(dns.rules.take().unwrap_or_default());
        dns.rules = Some(dns_head);
    }
    Ok(())
}
