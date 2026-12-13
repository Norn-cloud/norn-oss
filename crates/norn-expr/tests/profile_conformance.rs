#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Conformance with the published profile `norn-zen/7` (`PROFILE.md`,
//! ): positive and negative fixtures per rule section, the
//! zen adoption review's mandatory counterexamples, and the pin that ties
//! `PROFILE.md`'s content to the profile id.

use super::support::{Model, eval, fields, verdict};
use norn_expr::check::CHECKER_PROFILE;
use norn_expr::{Type, Value, ZenTypeEnv};
use norn_ir::TimezonePolicy;

fn probe_env() -> ZenTypeEnv {
    let mut model = Model::retail();
    let mut properties: Vec<serde_json::Value> = (0..40)
        .map(
            |index| serde_json::json!({ "id": format!("p{index:02}"), "type": { "kind": "text" } }),
        )
        .collect();
    properties.push(serde_json::json!({ "id": "x", "type": { "kind": "text" } }));
    model.object_types.push(
        serde_json::from_value(serde_json::json!({ "name": "probe.O", "properties": properties }))
            .expect("probe type"),
    );
    model
        .env()
        .bind_input(fields([
            ("a", Type::Number),
            ("b", Type::Number),
            ("amount", Type::Number),
            ("s", Type::text()),
            ("flag", Type::Bool),
            ("date_a", Type::Date),
            ("date_b", Type::Date),
            (
                "timestamp_utc",
                Type::Timestamp {
                    timezone: TimezonePolicy::Utc,
                },
            ),
            (
                "timestamp_offset",
                Type::Timestamp {
                    timezone: TimezonePolicy::Offset,
                },
            ),
            ("o", Type::Record("probe.O".into())),
            ("maybe", Type::Record("probe.O".into()).optional()),
            ("xs", Type::Number.list()),
        ]))
        .expect("input")
}

#[track_caller]
fn admitted(source: &str, expected: &Type) {
    if let Err(codes) = verdict(&probe_env(), source, expected) {
        panic!("`{source}` is in {CHECKER_PROFILE} but was rejected: {codes:?}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn year_zero_wire_values_evaluate_as_temporals() {
    use norn_expr::temporal::{canonical_timestamp, validate_date};
    use norn_testkit::hegel::{self, generators::integers};

    hegel::Hegel::new(|tc| {
        let day = tc.draw(integers::<u8>().min_value(1).max_value(29));
        let nanos = tc.draw(integers::<u32>().max_value(999_999_999));
        let date = format!("0000-02-{day:02}");
        validate_date(&date).expect("date accepted by the wire validator");
        let timestamp = canonical_timestamp(&format!("{date}T00:00:00.{nanos:09}+00:01"))
            .expect("timestamp accepted by the wire validator");
        for (source, field, value) in [
            ("date(input.date_a)", "date_a", date),
            ("timestamp(input.timestamp_utc)", "timestamp_utc", timestamp),
        ] {
            admitted(source, &Type::Json);
            let expected = Value::from(value);
            assert_eq!(
                eval(source, Value::object([(field, expected.clone())])).unwrap(),
                expected
            );
        }
    })
    .run();
}
