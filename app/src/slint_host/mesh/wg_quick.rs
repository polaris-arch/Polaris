//! Parse only the single WireGuard peer address and settings accepted by the
//! Polaris import form. Scripts, DNS, routes installed by wg-quick and other
//! host directives never enter the draft.
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Section {
    Interface,
    Peer,
    Other,
}

pub(super) fn parse(source: &str) -> Option<BTreeMap<&'static str, String>> {
    let mut section = Section::Other;
    let mut first_peer = true;
    let mut interface = BTreeMap::new();
    let mut peer = BTreeMap::new();
    for line in source.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = if header.eq_ignore_ascii_case("interface") {
                Section::Interface
            } else if header.eq_ignore_ascii_case("peer") && first_peer {
                first_peer = false;
                Section::Peer
            } else {
                Section::Other
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let target = match section {
            Section::Interface => &mut interface,
            Section::Peer => &mut peer,
            Section::Other => continue,
        };
        target
            .entry(key.trim().to_ascii_lowercase())
            .or_insert(value.trim());
    }

    let private = required(&interface, "privatekey")?;
    let local = required(&interface, "address")?;
    let public = required(&peer, "publickey")?;
    let (host, port) = endpoint(required(&peer, "endpoint")?)?;
    let subnet_list = peer
        .get("allowedips")
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let allow_internet = subnet_list.clone().any(is_catchall);
    let subnets = subnet_list
        .filter(|value| !is_catchall(value))
        .collect::<Vec<_>>()
        .join(", ");

    Some(BTreeMap::from([
        ("address", host.into()),
        ("port", port.to_string()),
        ("privateKey", private.into()),
        ("localAddress", local.into()),
        ("peerPublicKey", public.into()),
        (
            "preSharedKey",
            peer.get("presharedkey").copied().unwrap_or_default().into(),
        ),
        ("allowedIPs", subnets),
        ("allowInternet", allow_internet.to_string()),
        (
            "persistentKeepalive",
            positive(peer.get("persistentkeepalive").copied(), 25),
        ),
        ("mtu", positive(interface.get("mtu").copied(), 1408)),
    ]))
}

fn required<'a>(values: &BTreeMap<String, &'a str>, key: &str) -> Option<&'a str> {
    values.get(key).copied().filter(|value| !value.is_empty())
}

fn positive(value: Option<&str>, default: u32) -> String {
    value
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value != 0)
        .unwrap_or(default)
        .to_string()
}

fn endpoint(value: &str) -> Option<(&str, u16)> {
    let (host, port) = if let Some(value) = value.strip_prefix('[') {
        let (host, rest) = value.split_once(']')?;
        (host, rest.strip_prefix(':')?)
    } else {
        value.rsplit_once(':')?
    };
    let port = port.parse::<u16>().ok()?;
    if host.is_empty() || port == 0 {
        None
    } else {
        Some((host, port))
    }
}

pub(super) fn is_catchall(value: &str) -> bool {
    matches!(value, "0.0.0.0/0" | "::/0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_first_peer_and_keeps_specific_subnets_alongside_internet_access() {
        let parsed = parse(
            "# comment\n[Interface]\nPrivateKey = local-key\nAddress = 10.1.0.2/32\nDNS = 192.0.2.1\n            PostUp = a host action\n[PEER]\nPublicKey = first\nEndpoint = [2001:db8::2]:51820\n            AllowedIPs = 0.0.0.0/0, ::/0, 10.2.0.0/16, fd00::/64\n[Peer]\nPublicKey = second\n            Endpoint = 192.0.2.4:1",
        ).unwrap();
        assert_eq!(parsed["address"], "2001:db8::2");
        assert_eq!(parsed["privateKey"], "local-key");
        assert_eq!(parsed["peerPublicKey"], "first");
        assert_eq!(parsed["allowedIPs"], "10.2.0.0/16, fd00::/64");
        assert_eq!(parsed["allowInternet"], "true");
        assert!(!parsed.contains_key("DNS"));
        assert!(!parsed.contains_key("PostUp"));
    }

    #[test]
    fn rejects_an_invalid_first_peer_without_picking_a_replacement() {
        assert!(parse(
            "[Interface]\nPrivateKey = a\nAddress = 10.0.0.1/32\n            [Peer]\nPublicKey = b\nEndpoint = bad:0\n            [Peer]\nPublicKey = c\nEndpoint = 192.0.2.4:51820",
        ).is_none());
    }
}
