#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "integration-test crate"
)]

use crate::ir_fixture as ir;
use norn_checker::entity_instance::EffectiveProperty;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
#[test]
fn record_constraints_follow_persisted_nfc() {
    crate::checker_fixture::hegel(256, |tc| {
        let count = tc.draw(gs::integers::<usize>().min_value(1usize).max_value(15));
        let min = tc.draw(gs::integers::<usize>().min_value(1usize).max_value(15));
        let nested = tc.draw(gs::booleans());

        let record = |member: Value| json!({"kind":"record","members":[member]});
        let leaf =
            json!({"id":"name","type":ir::primitive("text"),"constraints":{"minLength":min}});
        let wrap = |member: Value| {
            if nested {
                json!({"detail":member})
            } else {
                member
            }
        };
        let member = if nested {
            ir::property("detail", record(leaf))
        } else {
            leaf
        };
        let declaration =
            serde_json::from_value(ir::property("data", record(member))).expect("declaration");
        let property = EffectiveProperty::from_declared_property(&declaration, &[]);
        let wire = wrap(json!({"name":"e\u{301}".repeat(count)}));
        let runtime = norn_ir::RuntimeValue::from_json(wire.clone()).expect("runtime");
        assert_eq!(property.check_value(&wire).is_ok(), count >= min);
        assert_eq!(property.check_runtime_value(&runtime).is_ok(), count >= min);
        let bytes = norn_checker::property_codec::encode(norn_ir::PropertyKind::Record, &runtime)
            .expect("encode");
        let stored = norn_checker::property_codec::decode(norn_ir::PropertyKind::Record, &bytes)
            .expect("decode");
        assert_eq!(
            stored,
            norn_ir::RuntimeValue::from_json(wrap(json!({"name":"é".repeat(count)}))).expect("NFC")
        );
    });
}
