use crate::{
    i18n::Lang,
    slint_host::{locale_catalog, words},
};

pub(super) fn text(lang: Lang, reason: &str) -> String {
    let generic = words(lang, "nodes", "nodeInvalid");
    let key = match reason {
        "vision-transport-unsupported" => "nodes.invalidVisionTransport",
        "reality-utls-disabled" => "node.utls.realityRequired",
        "detour-cascade" => "nodes.invalidDetourCascade",
        "system-interface-unsupported-platform" => "errors.systemInterfaceUnsupported",
        "control-url-ip" => "nodes.invalidControlUrlIp",
        "control-url-scheme" => "nodes.invalidControlUrlScheme",
        "control-url-invalid" => "nodes.invalidControlUrlMalformed",
        "tailcat-key-invalid" => "nodes.invalidTailcatKey",
        "tailcat-derp-invalid" => "nodes.invalidTailcatDerp",
        "masque-path-invalid" => "nodes.invalidMasquePath",
        "masque-version-invalid" => "nodes.invalidMasqueVersion",
        "masque-address-invalid" => "node.codecError.masqueAddressInvalid",
        "masque-protocol-invalid" => "nodes.invalidMasqueProtocol",
        "masque-http2-connect-mode-invalid" => "nodes.invalidMasqueConnectMode",
        "masque-boolean-option-invalid" => "nodes.invalidMasqueOptions",
        "ikev2-settings-missing" => "nodes.invalidIkev2Settings",
        "ikev2-server-invalid" => "nodes.invalidIkev2Server",
        "ikev2-transport-invalid" => "nodes.invalidIkev2Transport",
        "ikev2-authentication-method-invalid" => "node.codecError.ikev2AuthRequired",
        "ikev2-credentials-incomplete" => "node.codecError.ikev2AuthRequired",
        "ikev2-client-certificate-incomplete" => "node.codecError.ikev2AuthRequired",
        "ikev2-eap-tls-incomplete" => "node.codecError.ikev2AuthRequired",
        "ikev2-certificate-source-conflict" => "node.codecError.ikev2AuthRequired",
        "ikev2-certificate-empty" => "nodes.invalidIkev2Certificate",
        "ikev2-settings-invalid" => "nodes.invalidIkev2Settings",
        "custom-outbound-malformed" => "nodes.invalidCustomOutbound",
        "custom-endpoint-detour-unsupported" => "nodes.invalidCustomDetour",
        _ => return generic.into(),
    };
    let detail = key
        .split('.')
        .fold(locale_catalog(lang), |value, segment| &value[segment])
        .as_str()
        .filter(|text| !text.is_empty());
    match detail {
        Some(detail) => format!(
            "{generic}{}{detail}",
            words(lang, "nodes", "nodeInvalidSep")
        ),
        None => generic.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_node_reasons_are_localized_and_unknown_tokens_stay_private() {
        let generic = words(Lang::EnUS, "nodes", "nodeInvalid");
        let detour = text(Lang::EnUS, "detour-cascade");
        assert!(detour.starts_with(generic) && detour.len() > generic.len());
        assert!(!detour.contains("detour-cascade"));
        assert_eq!(text(Lang::EnUS, "private-node-value"), generic);
    }
}
