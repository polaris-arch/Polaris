use super::*;
use std::cell::Cell;

#[test]
fn one_lookup_registers_and_returns_the_identical_path() {
    let path = PathBuf::from("synthetic bundle")
        .join("resources")
        .join("sing-box");
    let phase = Cell::new(0);
    let result = prepare_core_candidate(
        || {
            assert_eq!(phase.replace(1), 0);
            Ok::<_, &'static str>(path.clone())
        },
        |candidate| {
            assert_eq!(phase.replace(2), 1);
            assert_eq!(candidate.as_os_str(), path.as_os_str());
        },
    )
    .unwrap();
    assert_eq!(phase.get(), 2);
    assert_eq!(result.as_os_str(), path.as_os_str());
}

#[test]
fn rejected_candidate_never_registers_or_substitutes_a_path() {
    for error in [
        "fixture: bundled path missing",
        "fixture: override rejected",
    ] {
        let called = Cell::new(false);
        let received = prepare_core_candidate(
            || {
                assert!(!called.replace(true));
                Err(error)
            },
            |_| panic!("cannot update the version candidate after a failed lookup"),
        );
        assert_eq!(received, Err(error));
        assert!(called.get());
    }
}
