#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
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

//! Typed Core admission, domain-type checking, exact decimal rescaling, fuel
//! certification, metered evaluation, and action-schema derivation tests.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{CoreEnv, Dec, ValidatedInputs, Value as CoreValue, admit_core};
use norn_expr::schema::{
    PostSliceRoots, first_slice_derivation_index, first_slice_derivation_index_for,
    trusted_server_derived_fields,
};
use norn_expr::{
    CHECKER_PROFILE, EnvOptions, EvaluationBudget, ExprError, FieldValue, Number, TurnFuel, Type,
    Value, ZenTypeEnv, certify_program, check_core_reads, command_records, core_type_matches,
    evaluate_core_metered, from_core_value, fuel_semantics, object_literals, program_element_paths,
    program_read_paths, program_reads, rescale_decimal, row_expression, to_core_value,
};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{
    ActionInputDerivation, ActionRoot, DecimalLiteral, LinkId, PropertyAdditivity, PropertyId,
    PropertyType, ResourceLimitProfile, Rounding, TimezonePolicy, UnitRef, UnitSystem, WholeNumber,
};

use super::support::env_for;

fn dec_ty(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: DecimalLiteral(lo.to_owned()),
        hi: DecimalLiteral(hi.to_owned()),
        rounding,
    }))
}

fn decimal_site(scale: u64, rounding: Option<Rounding>) -> PropertyType {
    PropertyType::Decimal {
        additivity: PropertyAdditivity::Undeclared {},
        scale: WholeNumber(scale),
        unit: None,
        rounding,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    }
}

fn self_read_program(hops: Vec<&str>, property: &str, ty: CoreType) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty,
                op: Op::Read {
                    path: ReadPath {
                        alias: "self".to_owned(),
                        hops: hops.into_iter().map(|h| LinkId(h.to_owned())).collect(),
                        property: PropertyId(property.to_owned()),
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

#[test]
fn exact_arithmetic_rates_temporal_ternary_and_guards() {
    assert_eq!(CHECKER_PROFILE, "norn-core/1");

    for (input, mode, expected) in [
        ("1.25", None, Ok("1.25")),
        ("1.255", None, Err(())),
        ("1.255", Some(Rounding::Refuse), Err(())),
        ("1.255", Some(Rounding::TowardZero), Ok("1.25")),
        ("-1.255", Some(Rounding::TowardZero), Ok("-1.25")),
        ("1.255", Some(Rounding::HalfEven), Ok("1.26")),
        ("1.245", Some(Rounding::HalfEven), Ok("1.24")),
        ("1.245", Some(Rounding::HalfAwayFromZero), Ok("1.25")),
        ("-1.245", Some(Rounding::HalfAwayFromZero), Ok("-1.25")),
        ("-1.241", Some(Rounding::Floor), Ok("-1.25")),
        ("1.249", Some(Rounding::Floor), Ok("1.24")),
    ] {
        let num: Number = input.parse().expect("number");
        let res = rescale_decimal(&decimal_site(2, mode), &num);
        match expected {
            Ok(want) => assert_eq!(res.expect("quantized").as_str(), want, "{input} {mode:?}"),
            Err(()) => assert!(res.is_err(), "{input} {mode:?}"),
        }
    }

    let d2 = dec_ty(2, "-10000.00", "10000.00", Some(Rounding::HalfEven));
    let div_prog = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: d2.clone(),
                    op: Op::Read {
                        path: ReadPath {
                            alias: "input".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId("total".to_owned()),
                        },
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: dec_ty(0, "1", "100", None),
                    op: Op::Const {
                        value: Literal::Decimal(DecimalLiteral("3".to_owned())),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: d2.clone(),
                    op: Op::Div {
                        num: ValueId::from_raw(0),
                        den: ValueId::from_raw(1),
                        rounding: Rounding::HalfEven,
                        scale: 2,
                    },
                },
            ],
            result: ValueId::from_raw(2),
        },
    };
    let core_env = CoreEnv {
        aliases: BTreeMap::from([("input".to_owned(), ReadSource::Input)]),
        budget: 10_000,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();
    let (admitted, cert) = certify_program(&div_prog, &core_env, &limits).expect("certify");
    assert!(cert.units > 0 && cert.statement.len() == 64 && cert.semantics.len() == 64);
    assert_eq!(cert.semantics, fuel_semantics().expect("fuel semantics"));
    assert!(cert.verify(&div_prog, &core_env, &limits).is_ok());

    let mut bad_cert = cert.clone();
    bad_cert.units = cert.units.saturating_add(1);
    assert!(bad_cert.verify(&div_prog, &core_env, &limits).is_err());

    let read_path = ReadPath {
        alias: "input".to_owned(),
        hops: Vec::new(),
        property: PropertyId("total".to_owned()),
    };
    let core_in =
        to_core_value(&Value::Number("10.00".parse().expect("10.00")), &d2).expect("to_core_value");
    assert_eq!(core_in, CoreValue::Dec(Dec::parse("10.00").expect("dec")));
    let inputs = ValidatedInputs::new(
        &admitted,
        Vec::new(),
        BTreeMap::from([(read_path, core_in)]),
    )
    .expect("validated inputs");

    let mut fuel = TurnFuel::new(cert.units);
    let attempt = fuel.spend(|budget| evaluate_core_metered(&admitted, &inputs, budget));
    let evaluated = attempt.result.expect("evaluated");
    assert_eq!(
        evaluated.value(),
        &Value::Number("3.33".parse().expect("3.33"))
    );
    assert_eq!(fuel.spent(), evaluated.units_used());
    assert!(fuel.spent() <= cert.units);

    let zero_attempt = evaluate_core_metered(&admitted, &inputs, EvaluationBudget::new(0));
    assert!(matches!(
        zero_attempt.result,
        Err(ExprError::BudgetExhausted { limit: 0, .. })
    ));

    let order_env = env_for("commerce.SalesOrder");
    let sku_env = env_for("retail.Sku");
    let qty_g = CoreType::Quantity(Box::new(QuantityTy {
        amount: DecimalTy {
            scale: 3,
            lo: DecimalLiteral("0.000".to_owned()),
            hi: DecimalLiteral("1000.000".to_owned()),
            rounding: None,
        },
        unit: UnitRef {
            system: UnitSystem::Ucum,
            code: "g".to_owned(),
        },
    }));
    let gram_ty = Type::Decimal {
        scale: 3,
        unit: Some(UnitRef {
            system: UnitSystem::Ucum,
            code: "g".to_owned(),
        }),
        currency_source: None,
        per_unit: None,
        rounding: Rounding::Refuse,
    };
    assert!(core_type_matches(&qty_g, &gram_ty, &sku_env, false));
    assert!(!core_type_matches(
        &CoreType::JsonExt,
        &Type::Json,
        &sku_env,
        false
    ));
    assert!(core_type_matches(
        &CoreType::Instant,
        &Type::Timestamp {
            timezone: TimezonePolicy::Utc,
        },
        &sku_env,
        false,
    ));
    assert!(core_type_matches(
        &CoreType::Option {
            inner: Box::new(CoreType::Bool),
        },
        &Type::Bool,
        &sku_env,
        true,
    ));
    assert!(!core_type_matches(
        &CoreType::Option {
            inner: Box::new(CoreType::Bool),
        },
        &Type::Bool,
        &sku_env,
        false,
    ));

    let self_env = CoreEnv {
        aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
        budget: 10_000,
    };
    let good_read = admit_core(
        self_read_program(vec!["customer"], "email", CoreType::Text { max_bytes: 256 }),
        &self_env,
    )
    .expect("admit hop read");
    assert!(check_core_reads(&good_read, &order_env, false).is_ok());

    let bad_member = admit_core(
        self_read_program(vec![], "does_not_exist", CoreType::Bool),
        &self_env,
    )
    .expect("admit unknown member");
    assert!(check_core_reads(&bad_member, &order_env, false).is_err());

    let instant_val = Value::from("2025-03-09T14:00:00.25Z");
    let core_instant = to_core_value(&instant_val, &CoreType::Instant).expect("instant");
    assert_eq!(from_core_value(&core_instant), Ok(instant_val));
    let dur_val = Value::from("PT90.5S");
    let core_dur = to_core_value(&dur_val, &CoreType::Duration).expect("duration");
    assert_eq!(from_core_value(&core_dur), Ok(dur_val));
}

#[test]
fn core_program_reads_literals_row_tree_and_action_derivations() {
    let int_ty = CoreType::Int(IntRange { lo: 0, hi: 1000 });
    let text_ty = CoreType::Text { max_bytes: 64 };

    let make_read = |alias: &str, prop: &str, ty: CoreType| CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty,
                op: Op::Read {
                    path: ReadPath {
                        alias: alias.to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(prop.to_owned()),
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    };

    let actor_step = ActionInputDerivation {
        field: "created_by".to_owned(),
        expression: make_read("actor", "subjectId", text_ty.clone()),
        input_required: false,
    };
    let user_step = ActionInputDerivation {
        field: "note".to_owned(),
        expression: make_read("input", "raw_note", text_ty.clone()),
        input_required: false,
    };
    let slice_step = ActionInputDerivation {
        field: "limit_qty".to_owned(),
        expression: make_read("slice", "cap", int_ty.clone()),
        input_required: false,
    };

    assert_eq!(
        first_slice_derivation_index_for(
            &[actor_step.clone(), user_step.clone(), slice_step.clone()],
            PostSliceRoots::SliceOnly,
        ),
        Some(2)
    );
    assert_eq!(
        first_slice_derivation_index_for(
            &[actor_step.clone(), user_step.clone()],
            PostSliceRoots::SliceOnly,
        ),
        None
    );

    let action: ActionRoot = serde_json::from_value(serde_json::json!({
        "actionId": "example.derive.test",
        "scopeRequired": [],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "required": ["raw_note", "created_by", "note", "limit_qty"],
            "properties": {
                "raw_note": { "type": "string" },
                "created_by": { "type": "string" },
                "note": { "type": "string" },
                "limit_qty": { "type": "integer" }
            },
            "additionalProperties": false
        },
        "outputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        },
        "slice": [{
            "name": "cap",
            "objectType": "retail.Sku",
            "key": { "predicate": {} }
        }],
        "derive": [actor_step, user_step, slice_step],
        "preconditions": [],
        "writes": []
    }))
    .expect("action root");

    assert_eq!(first_slice_derivation_index(&action), Some(2));
    let trusted = trusted_server_derived_fields(&action);
    assert_eq!(
        trusted,
        BTreeSet::from(["created_by".to_owned(), "limit_qty".to_owned()])
    );

    let row_prog = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: int_ty.clone(),
                    op: Op::Read {
                        path: ReadPath {
                            alias: "self".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId("a".to_owned()),
                        },
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: int_ty.clone(),
                    op: Op::Const {
                        value: Literal::Int(10),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: int_ty.clone(),
                    op: Op::Bin {
                        fun: BinOp::Add,
                        lhs: ValueId::from_raw(0),
                        rhs: ValueId::from_raw(1),
                    },
                },
                Let {
                    id: ValueId::from_raw(3),
                    ty: CoreType::Bool,
                    op: Op::Bin {
                        fun: BinOp::Ge,
                        lhs: ValueId::from_raw(2),
                        rhs: ValueId::from_raw(1),
                    },
                },
            ],
            result: ValueId::from_raw(3),
        },
    };
    assert_eq!(
        program_reads(&row_prog, "self").fields,
        BTreeSet::from(["a".to_owned()])
    );
    assert_eq!(
        program_read_paths(&row_prog, "self"),
        BTreeSet::from([vec!["a".to_owned()]])
    );
    assert!(program_element_paths(&row_prog, "self").is_empty());
    assert!(matches!(
        row_expression(&row_prog, "self"),
        Some(RowExpr::Compare(
            RowComparison::GreaterOrEqual,
            lhs,
            _
        )) if matches!(lhs.as_ref(), RowExpr::Arithmetic(RowArithmetic::Add, _, _))
    ));

    let cmd_rec_ty = CoreType::Record {
        members: BTreeMap::from([("kind".to_owned(), text_ty.clone())]),
    };
    let cmd_prog = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: text_ty,
                    op: Op::Const {
                        value: Literal::Text("perform".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: cmd_rec_ty.clone(),
                    op: Op::Record {
                        fields: BTreeMap::from([("kind".to_owned(), ValueId::from_raw(0))]),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: CoreType::List {
                        elem: Box::new(cmd_rec_ty),
                        max_len: 4,
                    },
                    op: Op::List {
                        items: vec![ValueId::from_raw(1)],
                    },
                },
            ],
            result: ValueId::from_raw(2),
        },
    };
    let lits = object_literals(&cmd_prog);
    assert_eq!(lits.len(), 1);
    assert_eq!(
        lits[0].fields.get("kind"),
        Some(&FieldValue::String("perform".to_owned()))
    );
    assert_eq!(command_records(&cmd_prog), Some(lits));
    assert!(ZenTypeEnv::input_only(BTreeMap::new(), EnvOptions::default()).is_ok());
}
