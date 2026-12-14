//! Exact decimal scaling and interface `decimal-binding` conformance under
//! typed Core reads.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{CoreEnv, admit_core};
use norn_expr::{
    EntityDefinitions, EnvOptions, Number, ZenTypeEnv, check_core_reads, rescale_decimal,
};
use norn_ir::members::WholeNumber;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Op, ReadPath, ReadSource};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{
    DecimalLiteral, InterfaceDef, InterfaceName, PropertyAdditivity, PropertyId, PropertyType,
    Rounding,
};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
#[rustfmt::skip]
fn decimal_rescale_and_interface_decimal_binding_reads() -> TestResult {
    assert!("79228162514264337593543.950336".parse::<Number>().is_err());
    let site = PropertyType::Decimal { additivity: PropertyAdditivity::default(), scale: WholeNumber(6), rounding: Some(Rounding::Refuse), unit: None, currency_source: None, per_unit: None, unit_source: Vec::new() };
    crate::check_oracle([("10", Some("10")), ("0", Some("0")), ("0.00", Some("0")), ("-0.0", Some("0")), ("1.20", Some("1.2")), ("-1.200000", Some("-1.2")), ("-1.240001", Some("-1.240001")), ("-0.000001", Some("-0.000001")), ("0.01", Some("0.01")), ("1.0000001", None), ("-0.0000001", None), ("79228162514264337593543.950335", Some("79228162514264337593543.950335")), ("79228162514264337593543950335", None)], |(input, want)| -> TestResult {
        let parsed: Number = input.parse()?;
        assert_eq!(rescale_decimal(&site, &parsed).ok().as_ref().map(Number::as_str), want);
        Ok(())
    })?;
    let i0: InterfaceDef = serde_json::from_value(json!({"name":"core.Conversion","extends":[],"properties":[{"id":"input","type":{"kind":"decimal-binding","group":"conversion"}},{"id":"output","type":{"kind":"decimal-binding","group":"conversion"}},{"id":"loss","type":{"kind":"decimal-binding","group":"conversion"}}],"links":[]}))?;
    let i1: InterfaceDef = serde_json::from_value(json!({"name":"toy.ChildConversion","extends":["core.Conversion"],"properties":[{"id":"child_qty","type":{"kind":"decimal-binding","group":"conversion"}}],"links":[]}))?;
    let interfaces = [i0, i1];
    let defs = EntityDefinitions { property_types: &[], interfaces: &interfaces, object_types: &[], extensions: &[] };
    let base = ZenTypeEnv::from_artifact_set_for_checking(&defs, &BTreeSet::new(), EnvOptions::default()).map_err(|errors| format!("{errors:?}"))?;
    let (conv_env, child_env) = (base.clone().bind_interface_self(&InterfaceName("core.Conversion".into()))?, base.bind_interface_self(&InterfaceName("toy.ChildConversion".into()))?);
    let dec = CoreType::Decimal(Box::new(DecimalTy { scale: 6, lo: DecimalLiteral("-999999999999.999999".into()), hi: DecimalLiteral("999999999999.999999".into()), rounding: Some(Rounding::Refuse) }));
    let rd = |id: u32, p: &str| Let { id: ValueId::from_raw(id), ty: dec.clone(), op: Op::Read { path: ReadPath { alias: "self".into(), hops: Vec::new(), property: PropertyId(p.into()) } } };
    let lets = vec![rd(0, "input"), rd(1, "output"), rd(2, "loss"), Let { id: ValueId::from_raw(3), ty: dec, op: Op::Bin { fun: BinOp::Add, lhs: ValueId::from_raw(1), rhs: ValueId::from_raw(2) } }, Let { id: ValueId::from_raw(4), ty: CoreType::Bool, op: Op::Bin { fun: BinOp::Eq, lhs: ValueId::from_raw(0), rhs: ValueId::from_raw(3) } }];
    let core = admit_core(CoreProgram { params: IdxVec::new(), tables: IdxVec::new(), body: Block { lets, result: ValueId::from_raw(4) } }, &CoreEnv { aliases: BTreeMap::from([("self".into(), ReadSource::Snapshot)]), budget: 1_000 })?;
    assert!(check_core_reads(&core, &conv_env, false).is_ok() && check_core_reads(&core, &child_env, true).is_ok());
    Ok(())
}
