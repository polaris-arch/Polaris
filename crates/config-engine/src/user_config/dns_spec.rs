//! DNS server spec 解析（上游 `shared/dns.ts parseDnsServerSpec` 1:1 移植）。
//!
//! 解析用户 DNS 地址（HTTPS、HTTP/3、DoT、DoQ、UDP 或裸 IP）。

#![forbid(unsafe_code)]

use super::dns_policy::DnsServerKind;
use crate::user_config::ip::{is_ipv4, is_ipv6_literal, strip_brackets};

/// 解析结果。上游 `ParsedDnsServer`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDnsServer {
    pub server_type: DnsServerType,
    /// 主机名或 IP（IPv6 去方括号）。
    pub server: String,
    pub port: u16,
    /// 仅 DoH（HTTPS 或 HTTP/3），默认 /dns-query。
    pub path: Option<String>,
    /// server 是否域名（决定是否需 domain_resolver 引导）。
    pub is_domain: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsServerType {
    Https,
    H3,
    Tls,
    Quic,
    Udp,
}

impl DnsServerType {
    #[must_use]
    pub const fn kind(self) -> DnsServerKind {
        match self {
            Self::Https => DnsServerKind::Https,
            Self::H3 => DnsServerKind::H3,
            Self::Tls => DnsServerKind::Tls,
            Self::Quic => DnsServerKind::Quic,
            Self::Udp => DnsServerKind::Udp,
        }
    }
}

/// Distinguish an explicitly selected QUIC transport from an unrecognized old address.
#[must_use]
pub fn explicit_quic_kind(spec: &str) -> Option<DnsServerKind> {
    let (scheme, _) = spec.trim().split_once(':')?;
    if scheme.eq_ignore_ascii_case("h3") {
        Some(DnsServerKind::H3)
    } else if scheme.eq_ignore_ascii_case("quic") {
        Some(DnsServerKind::Quic)
    } else {
        None
    }
}

pub(super) fn valid_quic_dns_host(host: &str) -> bool {
    !host.contains('%')
        && !host.chars().any(|c| c.is_control() || c.is_whitespace())
        && (host.parse::<std::net::IpAddr>().is_ok()
            || matches!(
                url::Host::parse(host),
                Ok(url::Host::Domain(_) | url::Host::Ipv6(_))
            ))
}

pub(super) fn valid_h3_dns_path(path: &str) -> bool {
    path.starts_with('/')
        && !path
            .chars()
            .any(|c| c == '#' || c.is_control() || c.is_whitespace())
}

fn is_ip_literal(host: &str) -> bool {
    is_ipv4(host) || is_ipv6_literal(host)
}

/// Parse `scheme://host[:port][/path]` while keeping the saved transport explicit.
fn parse_url(s: &str) -> Option<ParsedDnsServer> {
    let (scheme, rest) = s.split_once("://")?;
    let server_type = match scheme {
        "https" => DnsServerType::Https,
        "h3" => DnsServerType::H3,
        "tls" => DnsServerType::Tls,
        "quic" => DnsServerType::Quic,
        "udp" => DnsServerType::Udp,
        _ => return None,
    };
    let kind = server_type.kind();
    let default_port = kind.default_port()?;

    // 分离 path（首个 /）。
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], Some(&rest[idx..])),
        None => (rest, None),
    };

    // 分离 host:port（IPv6 带 [] 须按 ] 定位）。
    let (host_raw, port) = if let Some(end) = authority.find(']') {
        let tail = &authority[end + 1..];
        let port = tail.strip_prefix(':');
        if kind.uses_quic() && port.is_none() && !tail.is_empty() {
            return None;
        }
        (&authority[..=end], port)
    } else {
        authority
            .rsplit_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)))
    };
    let port = match port {
        Some(port) if kind.uses_quic() && !port.bytes().all(|byte| byte.is_ascii_digit()) => {
            return None;
        }
        Some(port) => parse_port(port)?,
        None => default_port,
    };

    let host = strip_brackets(host_raw);
    if host.is_empty() {
        return None;
    }

    if kind.uses_quic()
        && (!valid_quic_dns_host(host_raw)
            || (host_raw.contains(':') && !host_raw.starts_with('['))
            || path.is_some_and(|path| !kind.is_doh() || !valid_h3_dns_path(path)))
    {
        return None;
    }

    let path = if kind.is_doh() {
        Some(match path {
            Some(p) if p != "/" || kind == DnsServerKind::H3 => p.to_string(),
            _ => "/dns-query".to_string(),
        })
    } else {
        None
    };

    Some(ParsedDnsServer {
        server_type,
        server: host.to_string(),
        port,
        path,
        is_domain: if kind.uses_quic() {
            host.parse::<std::net::IpAddr>().is_err()
        } else {
            !is_ip_literal(host)
        },
    })
}

fn parse_port(s: &str) -> Option<u16> {
    let n: u32 = s.parse().ok()?;
    (1..=65535).contains(&n).then_some(n as u16)
}

/// 解析 DNS 地址字符串。上游 `parseDnsServerSpec`。无法识别 → None。
pub fn parse_dns_server_spec(spec: Option<&str>) -> Option<ParsedDnsServer> {
    let s = spec?.trim();
    if s.is_empty() {
        return None;
    }

    if let Some(r) = parse_url(s) {
        return Some(r);
    }

    // 裸 IP 字面量 → UDP:53。
    let bare = strip_brackets(s);
    if is_ipv4(bare) || is_ipv6_literal(bare) {
        return Some(ParsedDnsServer {
            server_type: DnsServerType::Udp,
            server: bare.to_string(),
            port: 53,
            path: None,
            is_domain: false,
        });
    }

    None
}

#[cfg(test)]
mod tests;
