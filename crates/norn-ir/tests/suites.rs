#![allow(
    dead_code,
    unreachable_pub,
    clippy::similar_names,
    clippy::wildcard_enum_match_arm,
    reason = "each suite keeps the visibility and lint posture it had as its own test binary"
)]

#[path = "artifact_governance.rs"]
mod artifact_governance;
#[path = "limit_profile.rs"]
mod limit_profile;
#[path = "osi.rs"]
mod osi;
#[path = "runtime_values.rs"]
mod runtime_values;
mod typed_payload_roots_schema {
    #[test]
    fn payload_root_schemas_are_checked_in_and_current() {
        crate::support::assert_oracle(
            [
                ("interface_def.schema.json", norn_ir::interface_def_schema()),
                (
                    "object_type_def.schema.json",
                    norn_ir::object_type_def_schema(),
                ),
                (
                    "object_type_extension.schema.json",
                    norn_ir::object_type_extension_schema(),
                ),
            ],
            "typed_payload_roots_schema::payload_root_schemas_are_checked_in_and_current",
        );
    }
}

#[path = "v2_contracts.rs"]
mod v2_contracts;

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test fixture decoding reports the source failure"
)]
mod support;

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}

fn assert_hegel(cases: u64, property: impl FnMut(hegel::TestCase)) {
    let settings = hegel::Settings::new()
        .test_cases(cases)
        .derandomize(true)
        .database(hegel::Database::Disabled)
        .suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(property).settings(settings).run();
}
