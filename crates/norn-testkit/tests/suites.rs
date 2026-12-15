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
    let cov = check_cell_host::<MemoryCell<LawEvent, LawCommand, LawInput>>(
        &Settings::new(file!()).cases(96),
    );
    cov.assert_covered(CELL_HOST_LABELS);
}
