use super::is_legacy_override;

#[test]
fn recognizes_only_values_that_older_polaris_wrote() {
    for code in ["en", "zh-Hans", "zh-Hant", "ru", "fa"] {
        assert!(is_legacy_override(&[code]));
    }
    for codes in [
        &[][..],
        &["en-US"],
        &["zh-Hans-CN"],
        &["en", "zh-Hans"],
        &["de"],
    ] {
        assert!(!is_legacy_override(codes));
    }
}
