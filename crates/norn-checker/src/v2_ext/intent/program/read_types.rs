use std::collections::BTreeSet;

use norn_core::Abs;
use norn_ir::ValueLimits;
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum ReadConversion {
    Exact,
    Narrowed,
    PresenceOnly,
    AlwaysPresent,
}

fn currency_fits_text(max_bytes: u32, declared: &CoreType) -> Result<bool> {
    let Abs::Text {
        max_bytes: effective,
    } = Abs::of(declared)?
    else {
        return Ok(false);
    };
    let max_chars = u64::from(ValueLimits::DEFAULT.hard_string_max_chars);
    Ok(norn_ir::ISO_4217.iter().all(|code| {
        u32::try_from(code.len())
            .is_ok_and(|len| len <= effective && len <= max_bytes && u64::from(len) <= max_chars)
    }))
}

fn narrow_decimal(actual: &CoreType, declared: &CoreType) -> Result<ReadConversion> {
    let (Some((stored, stored_unit)), Some((contract, contract_unit))) =
        (actual.decimal_parts(), declared.decimal_parts())
    else {
        return Err("incompatible decimal read type".into());
    };
    if stored_unit != contract_unit
        || stored.scale != contract.scale
        || stored.scale > 18
        || stored.rounding.is_some()
        || contract.rounding.is_some()
    {
        return Err("incompatible decimal read scale, unit or rounding".into());
    }
    let (
        Abs::Dec {
            scale: stored_scale,
            lo: stored_min,
            hi: stored_max,
            unit: stored_measure,
        },
        Abs::Dec {
            scale: required_scale,
            lo: required_min,
            hi: required_max,
            unit: required_measure,
        },
    ) = (Abs::of(actual)?, Abs::of(declared)?)
    else {
        return Err("incompatible decimal read type".into());
    };
    if stored_scale == required_scale
        && stored_measure == required_measure
        && required_min <= stored_min
        && stored_max <= required_max
    {
        return Ok(
            if (stored_min, stored_max) == (required_min, required_max) {
                ReadConversion::Exact
            } else {
                ReadConversion::Narrowed
            },
        );
    }
    Err("stored decimal domain exceeds declared read type".into())
}

fn narrow_scalar(actual: &CoreType, declared: &CoreType) -> Result<ReadConversion> {
    if matches!(
        (actual, declared),
        (CoreType::Bool, CoreType::Bool)
            | (CoreType::Date, CoreType::Date)
            | (CoreType::Currency, CoreType::Currency)
    ) {
        return Ok(ReadConversion::Exact);
    }
    if matches!((actual, declared), (CoreType::Int(_), CoreType::Int(_))) {
        let (
            Abs::Int {
                lo: stored_min,
                hi: stored_max,
            },
            Abs::Int {
                lo: required_min,
                hi: required_max,
            },
        ) = (Abs::of(actual)?, Abs::of(declared)?)
        else {
            return Err("incompatible integer read type".into());
        };
        if required_min <= stored_min && stored_max <= required_max {
            return Ok(
                if (stored_min, stored_max) == (required_min, required_max) {
                    ReadConversion::Exact
                } else {
                    ReadConversion::Narrowed
                },
            );
        }
        return Err("stored integer domain exceeds declared read type".into());
    }
    if actual.decimal_parts().is_some() && declared.decimal_parts().is_some() {
        return narrow_decimal(actual, declared);
    }
    if let (CoreType::Text { max_bytes: a }, CoreType::Text { max_bytes: d }) = (actual, declared) {
        let (Abs::Text { max_bytes: ea }, Abs::Text { max_bytes: ed }) =
            (Abs::of(actual)?, Abs::of(declared)?)
        else {
            return Err("incompatible text read type".into());
        };
        if a <= d && ea <= ed {
            return Ok(if a == d && ea == ed {
                ReadConversion::Exact
            } else {
                ReadConversion::Narrowed
            });
        }
        return Err("stored text bound exceeds declared read type".into());
    }
    if matches!(
        (actual, declared),
        (CoreType::Enum { .. }, CoreType::Enum { .. })
    ) {
        let (Abs::Enum(a), Abs::Enum(d)) = (Abs::of(actual)?, Abs::of(declared)?) else {
            return Err("incompatible enum read type".into());
        };
        if a.is_subset(&d) {
            return Ok(if a == d {
                ReadConversion::Exact
            } else {
                ReadConversion::Narrowed
            });
        }
        return Err("stored enum domain exceeds declared read type".into());
    }
    Err("incompatible inherited row read type".into())
}

fn presence_conversion(actual: &CoreType, declared: &CoreType) -> Result<bool> {
    match (actual, declared) {
        (CoreType::Currency, CoreType::Text { max_bytes }) => {
            currency_fits_text(*max_bytes, declared)
        }
        (CoreType::Currency, CoreType::Enum { values }) => {
            Ok(norn_ir::ISO_4217.iter().all(|code| values.contains(*code)))
        }
        (CoreType::Enum { values }, CoreType::Text { max_bytes }) => {
            let domain = Abs::of(declared)?;
            Ok(!values.is_empty()
                && values.iter().all(|label| {
                    u32::try_from(label.len()).is_ok_and(|n| n <= *max_bytes)
                        && domain.contains(&norn_core::Value::Text(label.clone()))
                }))
        }
        _ => Ok(false),
    }
}

pub(in super::super) fn classify_read(
    actual: &CoreType,
    declared: &CoreType,
    presence_only_use: bool,
) -> Result<ReadConversion> {
    if let (CoreType::Option { inner: a }, CoreType::Option { inner: d }) = (actual, declared) {
        if matches!(a.as_ref(), CoreType::Option { .. })
            || matches!(d.as_ref(), CoreType::Option { .. })
        {
            return Err("nested optional reads are not supported".into());
        }
        if presence_only_use && presence_conversion(a, d)? {
            return Ok(ReadConversion::PresenceOnly);
        }
        return narrow_scalar(a, d);
    }
    if presence_only_use
        && let CoreType::Option { inner } = declared
        && !matches!(inner.as_ref(), CoreType::Option { .. })
        && (presence_conversion(actual, inner)? || narrow_scalar(actual, inner).is_ok())
    {
        return Ok(ReadConversion::AlwaysPresent);
    }
    if matches!(actual, CoreType::Option { .. }) || matches!(declared, CoreType::Option { .. }) {
        return Err("optionality mismatch in inherited row read".into());
    }
    narrow_scalar(actual, declared)
}

pub(in super::super) fn touches_disallowed_presence(
    op: &Op,
    presence_only: &BTreeSet<ValueId>,
) -> bool {
    if presence_only.is_empty() {
        return false;
    }
    match op {
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Un {
            fun: UnOp::IsSome, ..
        } => false,
        Op::Un { arg, .. } => presence_only.contains(arg),
        Op::Bin { lhs, rhs, .. } => presence_only.contains(lhs) || presence_only.contains(rhs),
        Op::If { cond, .. } => presence_only.contains(cond),
        Op::Unwrap { value } => presence_only.contains(value),
        Op::Exists { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::ListQuery { .. }
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => true,
    }
}

fn collect_reads(block: &Block, path: &ReadPath, ids: &mut BTreeSet<ValueId>) -> bool {
    for term in &block.lets {
        match &term.op {
            Op::Read { path: read } => {
                if read == path {
                    ids.insert(term.id);
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                if !collect_reads(then, path, ids) || !collect_reads(otherwise, path, ids) {
                    return false;
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Unwrap { .. } => {}
            Op::Exists { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::ListQuery { .. }
            | Op::AgreeBy { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return false,
        }
    }
    true
}

fn only_used_by_is_some(block: &Block, targets: &BTreeSet<ValueId>) -> bool {
    if targets.contains(&block.result) {
        return false;
    }
    for term in &block.lets {
        if touches_disallowed_presence(&term.op, targets) {
            return false;
        }
        if let Op::If {
            then, otherwise, ..
        } = &term.op
            && (!only_used_by_is_some(then, targets) || !only_used_by_is_some(otherwise, targets))
        {
            return false;
        }
    }
    true
}

pub(super) fn only_is_some_reads(program: &CoreProgram, path: &ReadPath) -> bool {
    if !program.tables.is_empty() {
        return false;
    }
    let mut ids = BTreeSet::new();
    collect_reads(&program.body, path, &mut ids)
        && !ids.is_empty()
        && only_used_by_is_some(&program.body, &ids)
}

#[cfg(test)]
mod tests {
    use norn_ir::v2::core::{Literal, ReadPath};
    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy, widest_decimal};
    use norn_ir::{DecimalLiteral, PropertyId, Rounding, UnitRef, UnitSystem};
    use serde_json::{Value, json};

    use super::{ReadConversion, classify_read};
    use crate::v2_ext::intent::program::{Program, Result, Shape};

    fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
        CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: DecimalLiteral(lo.to_owned()),
            hi: DecimalLiteral(hi.to_owned()),
            rounding,
        }))
    }

    fn qty(code: &str, scale: u8, lo: &str, hi: &str) -> CoreType {
        CoreType::Quantity(Box::new(QuantityTy {
            amount: DecimalTy {
                scale,
                lo: DecimalLiteral(lo.to_owned()),
                hi: DecimalLiteral(hi.to_owned()),
                rounding: None,
            },
            unit: UnitRef {
                system: UnitSystem::Ucum,
                code: code.to_owned(),
            },
        }))
    }

    fn opt(inner: CoreType) -> CoreType {
        CoreType::Option {
            inner: Box::new(inner),
        }
    }

    fn enums(values: &[&str]) -> CoreType {
        CoreType::Enum {
            values: values.iter().map(|v| (*v).to_owned()).collect(),
        }
    }

    fn read_law(id: &str, owner: &str, lets: &Value, result: u32, output: &CoreType) -> Value {
        json!({
            "ruleId": id,
            "ruleVersion": "3",
            "params": {},
            "output": output,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": owner}],
            "program": {"params": [], "body": {"lets": lets, "result": result}}
        })
    }

    fn direct_path(property: &str) -> ReadPath {
        ReadPath {
            alias: "self".to_owned(),
            hops: Vec::new(),
            property: PropertyId(property.to_owned()),
        }
    }

    #[test]
    fn classify_read_accepts_lossless_narrowing_and_rejects_boundaries() -> Result<()> {
        let wide_dec = CoreType::Decimal(Box::new(widest_decimal(6)));
        let narrow_dec = dec(6, "0.000000", "100.000000", None);
        assert_eq!(
            classify_read(&CoreType::Bool, &CoreType::Bool, false)?,
            ReadConversion::Exact
        );
        assert_eq!(
            classify_read(&narrow_dec, &wide_dec, false)?,
            ReadConversion::Narrowed
        );
        assert_eq!(
            classify_read(
                &qty("kg", 3, "0.000", "10.000"),
                &qty("kg", 3, "-100.000", "100.000"),
                false,
            )?,
            ReadConversion::Narrowed
        );
        assert_eq!(
            classify_read(
                &CoreType::Int(IntRange { lo: 0, hi: 10 }),
                &CoreType::Int(IntRange { lo: -5, hi: 20 }),
                false,
            )?,
            ReadConversion::Narrowed
        );
        assert_eq!(
            classify_read(
                &opt(CoreType::Text { max_bytes: 16 }),
                &opt(CoreType::Text { max_bytes: 256 }),
                false,
            )?,
            ReadConversion::Narrowed
        );
        assert_eq!(
            classify_read(
                &enums(&["fifo"]),
                &enums(&["fifo", "moving_average"]),
                false
            )?,
            ReadConversion::Narrowed
        );
        assert_eq!(
            classify_read(
                &opt(CoreType::Currency),
                &opt(CoreType::Text { max_bytes: 3 }),
                true,
            )?,
            ReadConversion::PresenceOnly
        );
        assert_eq!(
            classify_read(
                &opt(CoreType::Currency),
                &opt(CoreType::Text { max_bytes: 560 }),
                true,
            )?,
            ReadConversion::PresenceOnly
        );

        Ok(())
    }

    fn assert_classify_rejected(cases: &[(CoreType, CoreType, bool)]) {
        for (actual, declared, presence_only) in cases {
            assert!(
                classify_read(actual, declared, *presence_only).is_err(),
                "expected rejection for {actual:?} -> {declared:?} (presence={presence_only})"
            );
        }
    }

    #[test]
    fn classify_read_rejects_scalar_and_domain_boundaries() {
        let wide_dec = CoreType::Decimal(Box::new(widest_decimal(6)));
        let narrow_dec = dec(6, "0.000000", "100.000000", None);
        assert_classify_rejected(&[
            (
                CoreType::Int(IntRange { lo: -1, hi: 10 }),
                CoreType::Int(IntRange { lo: 0, hi: 10 }),
                false,
            ),
            (wide_dec, narrow_dec, false),
            (
                CoreType::Text { max_bytes: 32 },
                CoreType::Text { max_bytes: 16 },
                false,
            ),
            (
                CoreType::Text { max_bytes: 100_000 },
                CoreType::Text { max_bytes: 70_000 },
                false,
            ),
            (enums(&["a", "b"]), enums(&["a"]), false),
            (
                dec(2, "0.00", "1.00", None),
                dec(6, "0.000000", "1.000000", None),
                false,
            ),
            (dec(19, "0", "1", None), dec(19, "0", "1", None), false),
            (
                dec(2, "0.00", "1.00", Some(Rounding::HalfEven)),
                dec(2, "0.00", "1.00", None),
                false,
            ),
            (
                dec(2, "0.00", "1.00", None),
                dec(2, "0.00", "1.00", Some(Rounding::HalfEven)),
                false,
            ),
            (
                qty("kg", 3, "0.000", "1.000"),
                qty("g", 3, "0.000", "1.000"),
                false,
            ),
            (
                qty("kg", 3, "0.000", "1.000"),
                dec(3, "0.000", "1.000", None),
                false,
            ),
            (
                dec(3, "0.000", "1.000", None),
                qty("kg", 3, "0.000", "1.000"),
                false,
            ),
            (
                CoreType::Int(IntRange { lo: 0, hi: 10 }),
                dec(0, "0", "10", None),
                false,
            ),
            (enums(&["USD"]), CoreType::Text { max_bytes: 16 }, false),
        ]);
    }

    #[test]
    fn inherited_presence_preserves_all_labels_and_non_null_fields() -> Result<()> {
        let short_text = opt(CoreType::Text { max_bytes: 3 });
        let iso = opt(enums(&norn_ir::ISO_4217));
        let stored_unit = enums(&["kg", "día"]);
        let text = opt(CoreType::Text { max_bytes: 4 });
        for (stored, required) in [
            (CoreType::Currency, short_text.clone()),
            (CoreType::Currency, iso.clone()),
            (stored_unit.clone(), text.clone()),
            (CoreType::Bool, opt(CoreType::Bool)),
            (
                dec(2, "0.00", "1.00", None),
                opt(dec(2, "-1.00", "1.00", None)),
            ),
        ] {
            assert_eq!(
                classify_read(&stored, &required, true)?,
                ReadConversion::AlwaysPresent
            );
            assert!(classify_read(&stored, &required, false).is_err());
        }
        assert_eq!(
            classify_read(&opt(stored_unit.clone()), &text, true)?,
            ReadConversion::PresenceOnly
        );
        assert_eq!(
            classify_read(&opt(CoreType::Currency), &iso, true)?,
            ReadConversion::PresenceOnly
        );
        assert_classify_rejected(&[
            (stored_unit.clone(), short_text.clone(), true),
            (opt(stored_unit.clone()), short_text.clone(), true),
            (opt(stored_unit), text, false),
            (enums(&[]), short_text, true),
            (opt(CoreType::Currency), iso, false),
            (CoreType::Currency, opt(enums(&["USD", "EUR"])), true),
            (
                CoreType::Currency,
                opt(CoreType::Text { max_bytes: 2 }),
                true,
            ),
            (CoreType::Currency, opt(opt(CoreType::Currency)), true),
            (opt(CoreType::Bool), CoreType::Bool, true),
            (
                dec(3, "0.000", "1.000", None),
                opt(dec(2, "0.00", "1.00", None)),
                true,
            ),
            (
                dec(2, "0.00", "2.00", None),
                opt(dec(2, "0.00", "1.00", None)),
                true,
            ),
            (
                qty("kg", 2, "0.00", "1.00"),
                opt(qty("g", 2, "0.00", "1.00")),
                true,
            ),
        ]);
        Ok(())
    }

    #[test]
    fn classify_read_rejects_option_presence_and_unsupported_types() {
        assert_classify_rejected(&[
            (
                opt(enums(&["USD"])),
                opt(CoreType::Text { max_bytes: 16 }),
                false,
            ),
            (CoreType::Currency, CoreType::Text { max_bytes: 560 }, true),
            (
                opt(CoreType::Text { max_bytes: 560 }),
                opt(CoreType::Currency),
                true,
            ),
            (opt(CoreType::Bool), CoreType::Bool, false),
            (CoreType::Bool, opt(CoreType::Bool), false),
            (opt(opt(CoreType::Bool)), opt(opt(CoreType::Bool)), false),
            (
                opt(opt(CoreType::Currency)),
                opt(opt(CoreType::Text { max_bytes: 16 })),
                true,
            ),
            (
                opt(CoreType::Currency),
                opt(CoreType::Text { max_bytes: 2 }),
                true,
            ),
            (
                opt(CoreType::Currency),
                opt(CoreType::Text { max_bytes: 560 }),
                false,
            ),
            (CoreType::Instant, CoreType::Instant, false),
            (CoreType::Duration, CoreType::Duration, false),
            (CoreType::JsonExt, CoreType::JsonExt, false),
        ]);
    }

    fn resource_shape() -> Shape {
        Shape::from([
            (
                "quantity".to_owned(),
                dec(6, "0.000000", "100.000000", None),
            ),
            ("unit".to_owned(), opt(CoreType::Text { max_bytes: 16 })),
            ("currency".to_owned(), opt(CoreType::Currency)),
        ])
    }

    #[test]
    fn for_inherited_admits_resource_narrowing_while_keeping_for_row_strict() -> Result<()> {
        let wide_dec = CoreType::Decimal(Box::new(widest_decimal(6)));
        let shape = resource_shape();

        let non_neg = read_law(
            "non_negative_quantity",
            "core.Resource",
            &json!([
                {"id": 0, "ty": wide_dec, "op": {"kind": "read", "path": {"alias": "self", "property": "quantity"}}},
                {"id": 1, "ty": wide_dec, "op": {"kind": "const", "value": Literal::Decimal(DecimalLiteral("0".to_owned()))}},
                {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
            ]),
            2,
            &CoreType::Bool,
        );
        assert!(
            Program::for_row(
                &non_neg,
                "self",
                "core.Resource",
                &Shape::new(),
                &shape,
                &CoreType::Bool,
            )
            .is_err()
        );
        let inherited_qty = Program::for_inherited(&non_neg, "self", "core.Resource", &shape)?;
        assert_eq!(
            inherited_qty.read_conversion(&direct_path("quantity")),
            Some(ReadConversion::Narrowed)
        );

        let opt_unit = opt(CoreType::Text { max_bytes: 256 });
        let opt_cur = opt(CoreType::Text { max_bytes: 560 });
        let single_measure = read_law(
            "single_measure",
            "core.Resource",
            &json!([
                {"id": 0, "ty": opt_unit, "op": {"kind": "read", "path": {"alias": "self", "property": "unit"}}},
                {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}},
                {"id": 2, "ty": opt_cur, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                {"id": 3, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 2}},
                {"id": 4, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 1}},
                {"id": 5, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "not", "arg": 3}},
                {"id": 6, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 1, "rhs": 5}},
                {"id": 7, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 4, "rhs": 3}},
                {"id": 8, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "or", "lhs": 6, "rhs": 7}}
            ]),
            8,
            &CoreType::Bool,
        );
        assert!(
            Program::for_row(
                &single_measure,
                "self",
                "core.Resource",
                &Shape::new(),
                &shape,
                &CoreType::Bool,
            )
            .is_err()
        );
        let inherited_measure =
            Program::for_inherited(&single_measure, "self", "core.Resource", &shape)?;
        assert_eq!(
            inherited_measure.read_conversion(&direct_path("unit")),
            Some(ReadConversion::Narrowed)
        );
        assert_eq!(
            inherited_measure.read_conversion(&direct_path("currency")),
            Some(ReadConversion::PresenceOnly)
        );
        assert!(Program::for_inherited(&non_neg, "self", "core.Other", &shape).is_err());
        Ok(())
    }

    fn assert_inherited_rejected(shape: &Shape, cases: &[Value]) {
        for bad in cases {
            assert!(
                Program::for_inherited(bad, "self", "core.Resource", shape).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn for_inherited_rejects_presence_escapes_and_short_text() {
        let shape = resource_shape();
        let opt_cur = opt(CoreType::Text { max_bytes: 560 });
        let currency_eq = read_law(
            "currency_eq_none",
            "core.Resource",
            &json!([
                {"id": 0, "ty": opt_cur, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                {"id": 1, "ty": opt_cur, "op": {"kind": "const", "value": Literal::None}},
                {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
            ]),
            2,
            &CoreType::Bool,
        );
        let currency_unwrap = read_law(
            "currency_unwrap",
            "core.Resource",
            &json!([
                {"id": 0, "ty": opt_cur, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}},
                {"id": 2, "ty": CoreType::Bool, "op": {"kind": "if", "cond": 1,
                    "then": {
                        "lets": [
                            {"id": 3, "ty": CoreType::Text { max_bytes: 560 }, "op": {"kind": "unwrap", "value": 0}},
                            {"id": 4, "ty": CoreType::Int(IntRange { lo: 0, hi: 560 }), "op": {"kind": "un", "fun": "len", "arg": 3}},
                            {"id": 5, "ty": CoreType::Int(IntRange { lo: 0, hi: 560 }), "op": {"kind": "const", "value": Literal::Int(0)}},
                            {"id": 6, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "ge", "lhs": 4, "rhs": 5}}
                        ],
                        "result": 6
                    },
                    "otherwise": {
                        "lets": [
                            {"id": 7, "ty": CoreType::Bool, "op": {"kind": "const", "value": Literal::Bool(true)}}
                        ],
                        "result": 7
                    }
                }}
            ]),
            2,
            &CoreType::Bool,
        );
        let too_short = read_law(
            "currency_too_short",
            "core.Resource",
            &json!([
                {"id": 0, "ty": opt(CoreType::Text { max_bytes: 2 }), "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}}
            ]),
            1,
            &CoreType::Bool,
        );
        let cases = [currency_eq, currency_unwrap, too_short];
        assert_inherited_rejected(&shape, &cases);
        for ty in [CoreType::Currency, enums(&["USD"]), opt(enums(&["USD"]))] {
            let mut required = shape.clone();
            required.insert("currency".to_owned(), ty);
            assert_inherited_rejected(&required, &cases);
        }
    }

    #[test]
    fn for_inherited_rejects_hops_optional_output_and_params() {
        let shape = resource_shape();
        let opt_cur = opt(CoreType::Text { max_bytes: 560 });
        let with_hop = read_law(
            "hop_read",
            "core.Resource",
            &json!([
                {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "self", "hops": ["owner"], "property": "active"}}}
            ]),
            0,
            &CoreType::Bool,
        );
        let opt_output = read_law(
            "opt_output",
            "core.Resource",
            &json!([
                {"id": 0, "ty": opt_cur, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                {"id": 1, "ty": CoreType::Bool, "op": {"kind": "un", "fun": "is-some", "arg": 0}}
            ]),
            1,
            &opt(CoreType::Bool),
        );
        let with_param = json!({
            "ruleId": "with_param",
            "ruleVersion": "3",
            "params": {"p": CoreType::Bool},
            "output": CoreType::Bool,
            "slice": [{"key": "triggerObject", "name": "self", "objectType": "core.Resource"}],
            "program": {
                "params": [{"name": "p", "ty": CoreType::Bool}],
                "body": {
                    "lets": [{"id": 0, "ty": CoreType::Bool, "op": {"kind": "param", "param": 0}}],
                    "result": 0
                }
            }
        });
        assert_inherited_rejected(&shape, &[with_hop, opt_output, with_param]);
    }
}
