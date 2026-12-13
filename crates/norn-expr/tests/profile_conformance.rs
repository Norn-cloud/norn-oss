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

//! Conformance with the published `norn-core/1` expression and decision profile.

use std::collections::BTreeMap;

use super::support::Model;
use norn_core::{CoreEnv, ErrorCode, admit_core};
use norn_expr::check::CHECKER_PROFILE;
use norn_expr::decision::ENGINE_TAG;
use norn_expr::{ExprError, Value, check_core_reads, from_core_value, to_core_value};
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{ObjectTypeName, PropertyId};

#[test]
fn profile_ids_readme_reads_and_nfc_bridge_conform() {
    assert_eq!(
        (CHECKER_PROFILE, ENGINE_TAG),
        ("norn-core/1", "norn-core-decision/1")
    );
    let readme = include_str!("../README.md");
    for marker in [
        "<!-- profile:start -->",
        "<!-- profile:end -->",
        CHECKER_PROFILE,
        ENGINE_TAG,
    ] {
        assert!(readme.contains(marker), "missing {marker}");
    }
    let env = Model::retail()
        .env()
        .bind_self(&ObjectTypeName("retail.Sku".into()))
        .expect("self");
    let core_env = CoreEnv {
        aliases: BTreeMap::from([("self".into(), ReadSource::Snapshot)]),
        budget: 1_000,
    };
    let read_prog = |prop: &str, ty: CoreType| CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty,
                op: Op::Read {
                    path: ReadPath {
                        alias: "self".into(),
                        hops: Vec::new(),
                        property: PropertyId(prop.into()),
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    };
    let ok = admit_core(
        read_prog("sku_code", CoreType::Text { max_bytes: 128 }),
        &core_env,
    )
    .expect("ok");
    let bad = admit_core(read_prog("no_such_field", CoreType::Bool), &core_env).expect("bad");
    assert!(check_core_reads(&ok, &env, false).is_ok());
    assert!(check_core_reads(&bad, &env, false).is_err());

    let unbound = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Bool,
                op: Op::Const {
                    value: Literal::Bool(true),
                },
            }],
            result: ValueId::from_raw(99),
        },
    };
    assert_eq!(
        admit_core(unbound, &core_env).expect_err("unbound").code,
        ErrorCode::Unbound
    );

    let rec_ty = CoreType::Record {
        members: BTreeMap::from([("\u{e9}".into(), CoreType::Int(IntRange { lo: 0, hi: 100 }))]),
    };
    let colliding = Value::object([("\u{e9}", Value::from(1)), ("e\u{301}", Value::from(2))]);
    assert!(matches!(
        to_core_value(&colliding, &rec_ty),
        Err(ExprError::KeyCollision { .. })
    ));
    let clean =
        to_core_value(&Value::object([("e\u{301}", Value::from(7))]), &rec_ty).expect("nfc");
    assert_eq!(
        from_core_value(&clean).expect("rt"),
        Value::object([("\u{e9}", Value::from(7))])
    );
}
