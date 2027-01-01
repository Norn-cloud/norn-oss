use std::collections::BTreeMap;

use norn_core::{ContractError, CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{
    Block, CoreProgram, DateOverflowMode, Let, ListQuery, Literal, Op, ReadPath, ReadSource,
};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, Rounding};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::{CellError, FUEL_BUDGET, input_error};

#[derive(Deserialize)]
struct Manifest {
    parity: Vec<ParityRow>,
    builtins: Vec<Builtin>,
    unsupported: Vec<UnsupportedRow>,
}

#[derive(Deserialize)]
struct ParityRow {
    program: CoreProgram,
    c: Option<i64>,
}

#[derive(Deserialize)]
struct UnsupportedRow {
    source: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Builtin {
    TypedRule,
    ListAgreement {
        conflict: bool,
    },
    FirstMatch {
        score: i64,
    },
    DateAddMonths {
        start: String,
        months: i64,
        mode: DateOverflowMode,
    },
    DivRound {
        amount: String,
        divisor: i64,
        scale: u8,
        rounding: Rounding,
    },
}

fn path(property: &str) -> Option<ReadPath> {
    serde_json::from_value(json!({"alias":"root","property":property})).ok()
}

fn list_agreement(conflict: bool) -> Option<Json> {
    let v = ValueId::from_raw;
    let number = CoreType::Int(IntRange { lo: 1, hi: 100 });
    let row = |names: &[&str]| CoreType::Record {
        members: names
            .iter()
            .map(|name| ((*name).to_owned(), number.clone()))
            .collect(),
    };
    let rows = path("rows")?;
    let step = Block {
        lets: vec![
            Let {
                id: v(3),
                ty: number.clone(),
                op: Op::Field {
                    record: v(2),
                    field: "token".into(),
                },
            },
            Let {
                id: v(4),
                ty: row(&["token"]),
                op: Op::Record {
                    fields: BTreeMap::from([("token".into(), v(3))]),
                },
            },
            Let {
                id: v(5),
                ty: CoreType::Option {
                    inner: Box::new(row(&["owner"])),
                },
                op: Op::ListQuery {
                    list: v(0),
                    query: ListQuery::Lookup {
                        key: v(4),
                        select: vec!["owner".into()],
                    },
                },
            },
        ],
        result: v(5),
    };
    let program = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: v(0),
                    ty: CoreType::List {
                        elem: Box::new(row(&["group", "token", "owner"])),
                        max_len: 100,
                    },
                    op: Op::Read { path: rows.clone() },
                },
                Let {
                    id: v(1),
                    ty: CoreType::Bool,
                    op: Op::AgreeBy {
                        list: v(0),
                        fields: vec!["group".into()],
                        elem: v(2),
                        step,
                    },
                },
            ],
            result: v(1),
        },
    };
    let values = (1..=100)
        .map(|id| {
            let owner = if conflict && id == 100 { 2 } else { 1 };
            Value::Record(BTreeMap::from([
                ("group".into(), Value::Int(1)),
                ("token".into(), Value::Int(id)),
                ("owner".into(), Value::Int(owner)),
            ]))
        })
        .collect();
    observe(program, BTreeMap::from([(rows, Value::List(values))]))
}

fn first_match(score: i64) -> Option<Json> {
    let mut arms = IdxVec::new();
    for (id, lo, hi, flag) in [(2, -1, 0, true), (3, 0, 1, false)] {
        let result = ValueId::from_raw(id);
        arms.push(Arm {
            pats: vec![Pat::IntRange(IntRange { lo, hi })],
            guard: None,
            body: Block {
                lets: vec![Let {
                    id: result,
                    ty: CoreType::Bool,
                    op: Op::Const {
                        value: Literal::Bool(flag),
                    },
                }],
                result,
            },
        })
        .ok()?;
    }
    let ty = CoreType::Int(IntRange { lo: -1, hi: 1 });
    let mut tables = IdxVec::new();
    let table = tables
        .push(MatchTable {
            hit_policy: HitPolicyV3::First,
            columns: vec![ty.clone()],
            arms,
        })
        .ok()?;
    let input = ValueId::from_raw(0);
    let result = ValueId::from_raw(1);
    let program = CoreProgram {
        params: IdxVec::new(),
        tables,
        body: Block {
            lets: vec![
                Let {
                    id: input,
                    ty,
                    op: Op::Read {
                        path: path("score")?,
                    },
                },
                Let {
                    id: result,
                    ty: CoreType::Bool,
                    op: Op::Match {
                        table,
                        scrutinees: vec![input],
                    },
                },
            ],
            result,
        },
    };
    observe(
        program,
        BTreeMap::from([(path("score")?, Value::Int(score))]),
    )
}

fn typed_rule() -> Option<Json> {
    use norn_checker::ifc::v2::admission::ProgramFacts;
    use norn_ir::v2::core::RulePayloadV3;
    let bytes = include_bytes!("../../../fixtures/v2_conformance/typed-rule.json");
    let rule: RulePayloadV3 = serde_json::from_slice(bytes).ok()?;
    let wire = serde_json::to_value(&rule).ok()?;
    let replay = RulePayloadV3::decode(wire.clone()).ok()?;
    if replay != rule {
        return None;
    }
    let mut missing = wire.clone();
    missing.as_object_mut()?.remove("program");
    if RulePayloadV3::decode(missing).is_ok() {
        return None;
    }
    for body in [Json::Null, json!("true")] {
        let mut mixed = wire.clone();
        mixed.as_object_mut()?.insert("body".into(), body);
        if RulePayloadV3::decode(mixed).is_ok() {
            return None;
        }
    }
    let env = CoreEnv {
        budget: FUEL_BUDGET,
        ..CoreEnv::default()
    };
    for pointer in [
        "/params/active",
        "/params",
        "/params/base/lo",
        "/program/params/1/name",
        "/program/params",
    ] {
        let mut invalid = wire.clone();
        let target = invalid.pointer_mut(pointer)?;
        match pointer {
            "/params/active" => {
                invalid
                    .get_mut("params")?
                    .as_object_mut()?
                    .remove("active")?;
            }
            "/params" => {
                target
                    .as_object_mut()?
                    .insert("unknown".into(), json!({"kind":"bool"}));
            }
            "/params/base/lo" => *target = json!(0),
            "/program/params/1/name" => *target = json!("active"),
            _ => {
                let [first, second, ..] = target.as_array_mut()?.as_mut_slice() else {
                    return None;
                };
                std::mem::swap(first, second);
            }
        }
        let raw: RulePayloadV3 = serde_json::from_value(invalid.clone()).ok()?;
        if RulePayloadV3::decode(invalid).is_ok() || ProgramFacts::admit_rule(&raw, &env).is_ok() {
            return None;
        }
    }
    let facts = ProgramFacts::admit_rule(&replay, &env).ok()?;
    let core = facts.admitted();
    if !facts.total() || core.footprints().prefetch != norn_core::ReadSet::default() {
        return None;
    }
    let mut outputs = Vec::new();
    for active in [false, true] {
        for base in 1..=2 {
            for delta in -1..=1 {
                let args = vec![Value::Bool(active), Value::Int(base), Value::Int(delta)];
                let inputs = ValidatedInputs::new(core, args, BTreeMap::new()).ok()?;
                let EvalExit::Value(Value::Int(value)) = eval(core, &inputs).ok()?.exit else {
                    return None;
                };
                outputs.push(value);
            }
        }
    }
    Some(json!({"value":outputs,"programJson":serde_json::to_string(core.program()).ok()?}))
}

impl Builtin {
    fn observe(&self) -> Option<Json> {
        let lhs = ValueId::from_raw(0);
        let rhs = ValueId::from_raw(1);
        let res = ValueId::from_raw(2);
        let (op, res_ty, ty, left, right) = match self {
            Self::TypedRule => return typed_rule(),
            Self::ListAgreement { conflict } => return list_agreement(*conflict),
            Self::FirstMatch { score } => return first_match(*score),
            Self::DateAddMonths {
                start,
                months,
                mode,
            } => (
                Op::DateAddMonths {
                    date: lhs,
                    months: rhs,
                    mode: *mode,
                },
                CoreType::Date,
                CoreType::Date,
                Value::Date(norn_core::Date::parse(start)?),
                *months,
            ),
            Self::DivRound {
                amount,
                divisor,
                scale,
                rounding,
            } => {
                let value = Dec::parse(amount)?;
                let ty = CoreType::Decimal(Box::new(DecimalTy {
                    scale: value.scale(),
                    lo: DecimalLiteral(amount.clone()),
                    hi: DecimalLiteral(amount.clone()),
                    rounding: None,
                }));
                let lo = Dec::new(-norn_core::MAX_MANTISSA, *scale)?;
                let hi = Dec::new(norn_core::MAX_MANTISSA, *scale)?;
                let res_ty = CoreType::Decimal(Box::new(DecimalTy {
                    scale: *scale,
                    lo: DecimalLiteral(lo.to_string()),
                    hi: DecimalLiteral(hi.to_string()),
                    rounding: Some(*rounding),
                }));
                (
                    Op::Div {
                        num: lhs,
                        den: rhs,
                        rounding: *rounding,
                        scale: *scale,
                    },
                    res_ty,
                    ty,
                    Value::Dec(value),
                    *divisor,
                )
            }
        };
        let program = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: lhs,
                        ty,
                        op: Op::Read {
                            path: path("left")?,
                        },
                    },
                    Let {
                        id: rhs,
                        ty: CoreType::Int(IntRange {
                            lo: right,
                            hi: right,
                        }),
                        op: Op::Read {
                            path: path("right")?,
                        },
                    },
                    Let {
                        id: res,
                        ty: res_ty,
                        op,
                    },
                ],
                result: res,
            },
        };
        let reads = BTreeMap::from([(path("left")?, left), (path("right")?, Value::Int(right))]);
        observe(program, reads)
    }
}

pub fn conformance_json(manifest: &str) -> Result<String, CellError> {
    let manifest: Manifest =
        serde_json::from_str(manifest).map_err(|e| input_error("manifest", e))?;
    let parity = manifest
        .parity
        .into_iter()
        .map(|row| core_row(row.program, row.c))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| input_error("parity", "invalid typed program"))?;
    let builtins = manifest
        .builtins
        .iter()
        .enumerate()
        .map(|(index, case)| case.observe().ok_or_else(|| input_error("builtin", index)))
        .collect::<Result<Vec<_>, _>>()?;
    let unsupported: Vec<Json> = manifest
        .unsupported
        .iter()
        .map(|row| {
            let wire = json!({"ruleId":"test","ruleVersion":"3","params":{},"output":{"kind":"bool"},"body":row.source});
            let construct = norn_ir::v2::core::RulePayloadV3::decode(wire)
                .err().map(|_| "text-body");
            json!({"source": row.source, "construct": construct})
        })
        .collect();
    serde_json::to_string(
        &json!({"parity": parity, "builtins":builtins, "unsupported": unsupported}),
    )
    .map_err(|e| input_error("conformance", e))
}

fn core_row(program: CoreProgram, c: Option<i64>) -> Option<Json> {
    let mut reads = BTreeMap::from([
        (path("a")?, Value::Int(3)),
        (path("b")?, Value::Dec(Dec::parse("1.25")?)),
    ]);
    if let Some(n) = c {
        reads.insert(path("c")?, Value::Int(n));
    }
    observe(program, reads)
}

fn observe(program: CoreProgram, mut reads: BTreeMap<ReadPath, Value>) -> Option<Json> {
    let env = CoreEnv {
        aliases: BTreeMap::from([("root".to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let core = admit_core(program, &env).ok()?;
    let snapshot = core
        .footprints()
        .prefetch
        .by_source
        .get(&ReadSource::Snapshot);
    reads.retain(|key, _| {
        snapshot.is_some_and(|set| set.reads.contains(key) || set.exists.contains(key))
    });
    for (key, ty) in core.read_types() {
        if !matches!(ty, CoreType::Option { .. }) {
            let mut missing = reads.clone();
            missing.remove(key);
            if !matches!(ValidatedInputs::new(&core, Vec::new(), missing),
                    Err(ContractError::MissingRead(found)) if &found == key)
            {
                return None;
            }
        }
    }
    let extra = path("undeclared")?;
    let mut unrelated = reads.clone();
    unrelated.insert(extra.clone(), Value::Int(1));
    if !matches!(ValidatedInputs::new(&core, Vec::new(), unrelated),
            Err(ContractError::UnexpectedRead(found)) if found == extra)
    {
        return None;
    }
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).ok()?;
    let report = eval(&core, &inputs).ok()?;
    let prefetch = &core.footprints().prefetch;
    if !prefetch.whole_aliases.is_empty() || !prefetch.covers(&report.executed_reads) {
        return None;
    }
    let at_budget = |budget| {
        let limited = admit_core(
            core.program().clone(),
            &CoreEnv {
                budget,
                aliases: env.aliases.clone(),
            },
        )
        .ok()?;
        eval(&limited, &inputs).ok()
    };
    if at_budget(report.fuel_used)? != report
        || at_budget(report.fuel_used.checked_sub(1)?)?.exit != EvalExit::OutOfFuel
    {
        return None;
    }
    let observed = match report.exit {
        EvalExit::Trap(site) if core.report().traps.contains(&site) => json!({"trap":site.kind}),
        EvalExit::Trap(_) | EvalExit::OutOfFuel => return None,
        EvalExit::Value(value) => match value {
            Value::Date(d) => json!(d.to_string()),
            Value::Int(n) => json!(n.to_string()),
            Value::Dec(d) => json!(
                norn_ir::Decimal::parse_wire(&d.to_string())
                    .ok()?
                    .canonical()
            ),
            Value::Bool(b) => json!(b),
            Value::None => Json::Null,
            Value::Text(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::Some(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_) => json!({"unexpected": format!("{value:?}")}),
        },
    };
    Some(json!({
        "value": observed, "fuel": report.fuel_used,
        "executed": &*report.executed_reads, "prefetch": snapshot,
    }))
}
