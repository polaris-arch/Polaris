//! Read-only prerequisites for emitted Linux MAC-filtered routed-LAN TUNs.
//! LAN proxy listeners and neighbor-name resolution never imply router ownership.
//! Without host forwarding the saved MAC filter stays saved and the TUN runs
//! local-only until forwarding returns; Polaris never writes forwarding itself.
use polaris_config_engine::singbox::inbound::Inbound;
use polaris_config_engine::singbox::SingBoxConfig;
use polaris_config_engine::user_config::UserConfig;
use serde_json::Value;
use std::io::Read;
use std::net::IpAddr;

pub(super) const REQUIRED: &str = "LAN_GATEWAY_FORWARDING_REQUIRED";
pub(super) const UNCONFIRMED: &str = "LAN_GATEWAY_FORWARDING_UNCONFIRMED";

/// Early admission uses the same production inbound builder as final generation.
/// These omitted runtime dependencies affect exclusions/probe listeners only, not
/// Linux TUN MAC filters, auto-route/redirect, or the configured address families.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UserPreflightError {
    InvalidConfig,
    Gateway(&'static str),
}

pub(super) fn check_user_config(config: &Value, platform: &str) -> Result<(), UserPreflightError> {
    // Schema validation is shared across hosts; a malformed config is not a
    // failed forwarding observation. Only emitted Linux MAC filters read host facts.
    let user =
        serde_json::from_value(config.clone()).map_err(|_| UserPreflightError::InvalidConfig)?;
    if platform != "linux" {
        return Ok(());
    }
    gate_inbounds(
        &mut user_inbounds(&user, platform),
        platform,
        read_forwarding,
    )
    .map_err(UserPreflightError::Gateway)
}

fn user_inbounds(config: &UserConfig, platform: &str) -> Vec<Inbound> {
    use polaris_config_engine::builder::inbounds::{build_inbounds, InboundsDeps};
    let deps = InboundsDeps {
        probe_direct_port: None,
        probe_proxy_port: None,
        update_in_port: None,
        subscription_update_in_port: None,
        probe_pool_ports: vec![],
        platform: platform.to_owned(),
        own_lan_cidrs: vec![],
        log: |_, _| {},
        observed_tailnet_addresses: Default::default(),
        loopback_auth: None,
    };
    let mut rows = build_inbounds(config, &deps);
    project_linux_tun(&mut rows, platform);
    rows
}

/// A new Linux TUN inherits the default sysctl. A missing upstream IPv6
/// route alone is not a reason to skip capture (the uplink may change).
fn linux_tun_ipv4_only() -> bool {
    use std::fs::read_to_string;
    let Ok(value) = read_to_string("/proc/sys/net/ipv6/conf/default/disable_ipv6") else {
        return read_to_string("/sys/module/ipv6/parameters/disable")
            .is_ok_and(|v| v.trim() == "1");
    };
    // Do not skip capture if another interface still has a global address.
    value.trim() == "1"
        && read_to_string("/proc/net/if_inet6").is_ok_and(|table| {
            table
                .lines()
                .all(|row| row.split_ascii_whitespace().nth(3) != Some("00"))
        })
}

// Preflight, cold start and hot apply must agree on which families can be forwarded.
fn project_linux_tun(rows: &mut [Inbound], platform: &str) -> bool {
    if platform != "linux" {
        return false;
    }
    let Some(addresses) = rows
        .iter_mut()
        .find(|row| row.type_field == "tun")
        .and_then(|row| row.address.as_mut())
    else {
        return false;
    };
    if !linux_tun_ipv4_only() {
        return false;
    }
    addresses.retain(|addr| !addr.contains(':'));
    true
}

fn read_forwarding(ipv6: bool) -> Result<String, ()> {
    let path = if ipv6 {
        "/proc/sys/net/ipv6/conf/all/forwarding"
    } else {
        "/proc/sys/net/ipv4/ip_forward"
    };
    let mut value = String::new();
    std::fs::File::open(path)
        .map_err(|_| ())?
        .take(8)
        .read_to_string(&mut value)
        .map_err(|_| ())?;
    Ok(value)
}

/// Cold start and hot apply both pass their generated config through here, so
/// the same saved config and forwarding fact always emit the same TUN.
pub(super) fn check(config: &mut SingBoxConfig, platform: &str) -> Result<(), &'static str> {
    if project_linux_tun(&mut config.inbounds, platform) {
        if let Some(dns) = &mut config.dns {
            dns.strategy = Some("ipv4_only".into());
            dns.proxy_ipv4_only = None;
        }
    }
    gate_inbounds(&mut config.inbounds, platform, read_forwarding)
}

/// Whether the running TUN no longer matches what the forwarding fact now selects.
pub(super) fn forwarding_changed(
    config: &UserConfig,
    running: &SingBoxConfig,
    platform: &str,
) -> bool {
    forwarding_changed_with(config, &running.inbounds, platform, read_forwarding)
}

fn forwarding_changed_with(
    config: &UserConfig,
    running: &[Inbound],
    platform: &str,
    read: impl FnMut(bool) -> Result<String, ()>,
) -> bool {
    if platform != "linux" {
        return false;
    }
    let mut inbounds = user_inbounds(config, platform);
    gate_inbounds(&mut inbounds, platform, read).is_ok() && degraded(&inbounds) != degraded(running)
}

fn degraded(rows: &[Inbound]) -> bool {
    rows.iter().any(|row| row.include_interface.is_some())
}

/// Whether `running` and `candidate` differ only by the forwarding form: one is
/// local-only, the other full, and degrading the full side yields the other.
/// That is an effective-state switch of the saved TUN, not a configuration edit.
pub(super) fn forwarding_form_switch(running: &[Inbound], candidate: &[Inbound]) -> bool {
    let local_only = |rows: &[Inbound]| {
        let mut rows = rows.to_vec();
        rows.iter_mut()
            .filter(|row| mac_filtered(row))
            .for_each(degrade);
        rows
    };
    degraded(running) != degraded(candidate) && local_only(running) == local_only(candidate)
}

fn mac_filtered(row: &Inbound) -> bool {
    row.include_mac_address.is_some() || row.exclude_mac_address.is_some()
}

fn degrade(tun: &mut Inbound) {
    tun.auto_redirect = None;
    tun.include_mac_address = None;
    tun.exclude_mac_address = None;
    tun.include_interface = Some(vec!["lo".into()]);
}

/// Forwarding off: drop auto_redirect and the MAC filter, and capture only
/// `lo` ingress. LAN and container traffic stay outside the proxy until
/// regeneration, even if forwarding changes.
fn gate_inbounds(
    inbounds: &mut [Inbound],
    platform: &str,
    read: impl FnMut(bool) -> Result<String, ()>,
) -> Result<(), &'static str> {
    if platform != "linux" {
        return Ok(());
    }
    let value = serde_json::to_value(&*inbounds)
        .map(|inbounds| serde_json::json!({"inbounds": inbounds}))
        .map_err(|_| UNCONFIRMED)?;
    match check_with(&value, platform, read) {
        Err(REQUIRED) => (),
        result => return result,
    }
    inbounds
        .iter_mut()
        .filter(|row| mac_filtered(row))
        .for_each(degrade);
    Ok(())
}

fn check_with(
    config: &Value,
    platform: &str,
    mut read: impl FnMut(bool) -> Result<String, ()>,
) -> Result<(), &'static str> {
    if platform != "linux" {
        return Ok(());
    }
    let inbounds = config
        .get("inbounds")
        .and_then(Value::as_array)
        .ok_or(UNCONFIRMED)?;
    let mut families = [false, false];
    for inbound in inbounds {
        let mac_filter = ["include_mac_address", "exclude_mac_address"]
            .iter()
            .any(|field| {
                inbound
                    .get(field)
                    .and_then(Value::as_array)
                    .is_some_and(|rows| !rows.is_empty())
            });
        if inbound.get("type").and_then(Value::as_str) != Some("tun") || !mac_filter {
            continue;
        }
        if inbound.get("auto_route") != Some(&Value::Bool(true))
            || inbound.get("auto_redirect") != Some(&Value::Bool(true))
        {
            return Err(UNCONFIRMED);
        }
        let addresses = inbound
            .get("address")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
            .ok_or(UNCONFIRMED)?;
        for address in addresses {
            let (ip, prefix) = address
                .as_str()
                .and_then(|v| v.split_once('/'))
                .ok_or(UNCONFIRMED)?;
            let ip: IpAddr = ip.parse().map_err(|_| UNCONFIRMED)?;
            let prefix: u8 = prefix.parse().map_err(|_| UNCONFIRMED)?;
            let index = usize::from(ip.is_ipv6());
            if prefix > if index == 0 { 32 } else { 128 } {
                return Err(UNCONFIRMED);
            }
            families[index] = true;
        }
    }
    for (index, needed) in families.into_iter().enumerate() {
        if !needed {
            continue;
        }
        match read(index == 1).map_err(|_| UNCONFIRMED)?.trim() {
            "1" => (),
            "0" => return Err(REQUIRED),
            _ => return Err(UNCONFIRMED),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
