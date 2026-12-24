use super::preview;
#[test]
fn ascii_subset_is_case_sensitive_and_unsupported_is_unknown() {
    let p = [
        "^Example[.]com$",
        "^example[.]com$",
        "(?i)example",
        r"\p{L}+",
        "(?=a)a",
        "[a&&b]",
    ];
    assert_eq!(
        preview(&p.map(str::to_owned), "Example.com").unwrap(),
        vec![Some(true), Some(false), None, None, None, None]
    );
}
#[test]
fn bounded_without_truncation_or_backtracking() {
    assert!(preview(&vec!["a".into(); 33], "a").is_err());
    assert!(preview(&["a".repeat(1025)], "a").is_err());
    assert!(preview(&[], &"a".repeat(4097)).is_err());
    assert_eq!(
        preview(&["(a+)+$".into()], "aaaaaaaa!").unwrap(),
        vec![Some(false)]
    );
    assert_eq!(preview(&["[".into()], "a").unwrap(), vec![None]);
}

#[test]
fn full_rule_preview_keeps_unknown_conditions_in_the_match() {
    use polaris_config_engine::user_config::rule::{RuleCondition, RuleType};

    let row = |type_field, value: &str| RuleCondition {
        type_field,
        values: vec![value.into()],
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let preview = |rows, all, sample: &str| {
        runtime.block_on(super::preview_rule_match(rows, all, sample.into()))
    };
    let conditions = [
        row(RuleType::DomainRegex, r"^nas[.]example[.]test$"),
        row(RuleType::SourceIpCidr, "192.0.2.0/24"),
    ];
    assert_eq!(
        preview(conditions.to_vec(), false, "nas.example.test"),
        Some(true)
    );
    assert_eq!(preview(conditions.to_vec(), true, "nas.example.test"), None);
    assert_eq!(
        preview(conditions.to_vec(), true, "www.example.test"),
        Some(false)
    );
    assert_eq!(
        preview(
            vec![row(RuleType::IpCidr, "2001:db8::/32")],
            true,
            "2001:db8::2"
        ),
        Some(true)
    );
}
