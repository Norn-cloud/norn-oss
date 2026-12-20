use norn_testkit::cell_host::{
    CELL_HOST_LABELS, LawCommand, LawEvent, LawInput, MemoryCell, check_cell_host,
};
use norn_testkit::{Settings, TestProfile, finite};

#[test]
fn testkit_core_harness_smoke() {
    assert_eq!(TestProfile::parse(Some("pr")), TestProfile::Pr);
    assert_eq!(TestProfile::parse(Some("nightly")), TestProfile::Nightly);
    assert_eq!(TestProfile::Default.scale_cases(16), 16);
    let mut seen = 0_u32;
    finite::check_property(1..=4, |n| seen += n);
    assert_eq!(seen, 10);
    let settings = Settings::new(file!()).at_least_cases(96);
    assert!(settings.case_budget() >= 96);
    assert_eq!(settings.clone().exact_cases(8).case_budget(), 8);
    assert_eq!(
        settings.clone().cases(16).case_budget(),
        norn_testkit::effective_cases(16)
    );
    let cov = check_cell_host::<MemoryCell<LawEvent, LawCommand, LawInput>>(&settings);
    cov.assert_non_vacuous(settings.case_budget(), settings.case_budget());
    cov.assert_covered(CELL_HOST_LABELS);
}
