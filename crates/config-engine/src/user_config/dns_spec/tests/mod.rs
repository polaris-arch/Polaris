use super::*;

#[test]
fn doh_domain() {
    let r = parse_dns_server_spec(Some("https://doh.pub/dns-query")).unwrap();
    assert_eq!(r.server_type, DnsServerType::Https);
    assert_eq!(r.server, "doh.pub");
    assert_eq!(r.port, 443);
    assert_eq!(r.path.as_deref(), Some("/dns-query"));
    assert!(r.is_domain);
}

#[test]
fn doh_ip_with_port() {
    let r = parse_dns_server_spec(Some("https://223.5.5.5:443/dns-query")).unwrap();
    assert_eq!(r.server, "223.5.5.5");
    assert_eq!(r.port, 443);
    assert!(!r.is_domain);
}

#[test]
fn doh_v6() {
    let r = parse_dns_server_spec(Some("https://[2606:4700:4700::1111]/dns-query")).unwrap();
    assert_eq!(r.server, "2606:4700:4700::1111");
    assert_eq!(r.port, 443);
    assert!(!r.is_domain);
}

#[test]
fn dot() {
    let r = parse_dns_server_spec(Some("tls://dns.google")).unwrap();
    assert_eq!(r.server_type, DnsServerType::Tls);
    assert_eq!(r.server, "dns.google");
    assert_eq!(r.port, 853);
}

#[test]
fn bare_ip_udp() {
    let r = parse_dns_server_spec(Some("8.8.8.8")).unwrap();
    assert_eq!(r.server_type, DnsServerType::Udp);
    assert_eq!(r.port, 53);
    assert!(!r.is_domain);
}

#[test]
fn bare_v6() {
    let r = parse_dns_server_spec(Some("::1")).unwrap();
    assert_eq!(r.server_type, DnsServerType::Udp);
    assert_eq!(r.server, "::1");
}

#[test]
fn empty_invalid() {
    assert!(parse_dns_server_spec(None).is_none());
    assert!(parse_dns_server_spec(Some("")).is_none());
    assert!(parse_dns_server_spec(Some("  ")).is_none());
    assert!(parse_dns_server_spec(Some("random text")).is_none());
}

#[test]
fn doh_default_path_when_missing() {
    let r = parse_dns_server_spec(Some("https://doh.pub")).unwrap();
    assert_eq!(r.path.as_deref(), Some("/dns-query"));
}

#[test]
fn quic_dns_uri_keeps_transport_defaults_and_explicit_path() {
    for (spec, kind, host, port, path) in [
        (
            "h3://resolver.example",
            DnsServerType::H3,
            "resolver.example",
            443,
            Some("/dns-query"),
        ),
        (
            "h3://[2001:db8::1]:8443/q?x=2",
            DnsServerType::H3,
            "2001:db8::1",
            8443,
            Some("/q?x=2"),
        ),
        (
            "h3://192.0.2.1/",
            DnsServerType::H3,
            "192.0.2.1",
            443,
            Some("/"),
        ),
        (
            "quic://[2001:db8::1]",
            DnsServerType::Quic,
            "2001:db8::1",
            853,
            None,
        ),
        (
            "quic://resolver.example:8853",
            DnsServerType::Quic,
            "resolver.example",
            8853,
            None,
        ),
    ] {
        let parsed = parse_dns_server_spec(Some(spec)).unwrap();
        assert_eq!(
            (
                parsed.server_type,
                parsed.server.as_str(),
                parsed.port,
                parsed.path.as_deref()
            ),
            (kind, host, port, path)
        );
        assert_eq!(parsed.is_domain, host == "resolver.example");
    }
    for invalid in [
        "h3://user@resolver.example",
        "h3://[::1]junk/q",
        "h3://2001:db8::1:443/q",
        "h3://resolver.example:+443/q",
        "h3://resolver.example:0/q",
        "h3://resolver.example/q#fragment",
        "quic://resolver.example/",
        "quic://resolver.example?name=other",
        "quic://127.1",
    ] {
        assert!(parse_dns_server_spec(Some(invalid)).is_none(), "{invalid}");
    }
}
