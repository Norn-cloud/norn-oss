use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::decision::CountBinding;
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{array, at, decode};

fn lookup<'a>(scopes: &[&'a [Let]], id: ValueId) -> Option<(usize, usize, &'a Op)> {
    for (scope_idx, lets) in scopes.iter().enumerate().rev() {
        if let Some((let_idx, entry)) = lets
            .iter()
            .enumerate()
            .rev()
            .find(|(_, entry)| entry.id == id)
        {
            return Some((scope_idx, let_idx, &entry.op));
        }
    }
    None
}

fn prefix_scopes<'a>(scopes: &[&'a [Let]], scope_idx: usize, let_idx: usize) -> Vec<&'a [Let]> {
    let mut prefix = Vec::with_capacity(scope_idx.saturating_add(1));
    if let Some(earlier) = scopes.get(..scope_idx) {
        prefix.extend_from_slice(earlier);
    }
    if let Some(current) = scopes.get(scope_idx).and_then(|slice| slice.get(..let_idx)) {
        prefix.push(current);
    }
    prefix
}

fn validate_unique_ids(block: &Block, seen: &mut BTreeSet<ValueId>) -> bool {
    for entry in &block.lets {
        if !seen.insert(entry.id) {
            return false;
        }
        match &entry.op {
            Op::If {
                then, otherwise, ..
            } => {
                if !validate_unique_ids(then, seen) || !validate_unique_ids(otherwise, seen) {
                    return false;
                }
            }
            Op::Fold {
                acc, elem, step, ..
            } => {
                if !seen.insert(*acc) || !seen.insert(*elem) || !validate_unique_ids(step, seen) {
                    return false;
                }
            }
            Op::AgreeBy { elem, step, .. } => {
                if !seen.insert(*elem) || !validate_unique_ids(step, seen) {
                    return false;
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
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
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
    true
}

fn parameter(program: &CoreProgram, value: &Op, name: &str) -> bool {
    matches!(value, Op::Param { param } if program.params.get(*param).is_some_and(|p| p.name == name))
}

struct Reading<'a> {
    input: &'a str,
    instrument: &'a str,
}

impl Reading<'_> {
    fn difference<'a>(
        &self,
        program: &CoreProgram,
        scopes: &[&'a [Let]],
        id: ValueId,
    ) -> Option<&'a str> {
        let (mut s_idx, mut l_idx, mut result) = lookup(scopes, id)?;
        let mut active = prefix_scopes(scopes, s_idx, l_idx);
        if let Op::Div { num, den, .. } = result {
            if !matches!(
                lookup(&active, *den).map(|(_, _, op)| op),
                Some(Op::Const {
                    value: Literal::Int(1)
                })
            ) {
                return None;
            }
            let (ns, nl, nop) = lookup(&active, *num)?;
            s_idx = ns;
            l_idx = nl;
            result = nop;
            active = prefix_scopes(&active, s_idx, l_idx);
        }
        let Op::Bin {
            fun: BinOp::Sub,
            lhs,
            rhs,
        } = result
        else {
            return None;
        };
        let (_, _, Op::Read { path }) = lookup(&active, *rhs)? else {
            return None;
        };
        let (_, _, lhs_op) = lookup(&active, *lhs)?;
        (path.alias == self.instrument
            && path.hops.is_empty()
            && parameter(program, lhs_op, self.input))
        .then_some(path.property.as_str())
    }
}

struct BandCheck<'a> {
    reading: &'a Reading<'a>,
    program: &'a CoreProgram,
    field: &'a str,
    memo: BTreeMap<ValueId, bool>,
}

impl BandCheck<'_> {
    fn check(&mut self, scopes: &[&[Let]], id: ValueId) -> bool {
        if let Some(&cached) = self.memo.get(&id) {
            return cached;
        }
        let Some((scope_idx, let_idx, resolved)) = lookup(scopes, id) else {
            return false;
        };
        let ok = match resolved {
            Op::Const {
                value: Literal::Enum(_),
            } => true,
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let prefix = prefix_scopes(scopes, scope_idx, let_idx);
                self.check_if(&prefix, *cond, then, otherwise)
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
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
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => false,
        };
        self.memo.insert(id, ok);
        ok
    }

    fn check_if(
        &mut self,
        prefix: &[&[Let]],
        cond: ValueId,
        then: &Block,
        otherwise: &Block,
    ) -> bool {
        let Some((
            cs,
            cl,
            Op::Bin {
                fun: BinOp::Eq | BinOp::Le | BinOp::Lt | BinOp::Ge | BinOp::Gt,
                lhs,
                rhs,
            },
        )) = lookup(prefix, cond)
        else {
            return false;
        };
        let cond_prefix = prefix_scopes(prefix, cs, cl);
        let Some((
            ls,
            ll,
            Op::Un {
                fun: UnOp::Abs,
                arg,
            },
        )) = lookup(&cond_prefix, *lhs)
        else {
            return false;
        };
        let lhs_prefix = prefix_scopes(&cond_prefix, ls, ll);
        let rhs_ok = matches!(
            lookup(&cond_prefix, *rhs).map(|(_, _, op)| op),
            Some(Op::Const {
                value: Literal::Decimal(_) | Literal::Int(_)
            })
        );
        if self.reading.difference(self.program, &lhs_prefix, *arg) != Some(self.field) || !rhs_ok {
            return false;
        }
        let mut then_scopes = Vec::with_capacity(prefix.len().saturating_add(1));
        then_scopes.extend_from_slice(prefix);
        then_scopes.push(&then.lets);
        let mut else_scopes = Vec::with_capacity(prefix.len().saturating_add(1));
        else_scopes.extend_from_slice(prefix);
        else_scopes.push(&otherwise.lets);
        self.check(&then_scopes, then.result) && self.check(&else_scopes, otherwise.result)
    }
}

impl Reading<'_> {
    fn band(&self, program: &CoreProgram, scopes: &[&[Let]], id: ValueId, field: &str) -> bool {
        BandCheck {
            reading: self,
            program,
            field,
            memo: BTreeMap::new(),
        }
        .check(scopes, id)
    }
}

fn metadata(prop: &str, program: &CoreProgram, subject: &str, action: &Value) -> bool {
    let block = &program.body;
    let scopes = [block.lets.as_slice()];
    let Some((s_idx, l_idx, value)) = lookup(&scopes, block.result) else {
        return false;
    };
    if prop == "phenomenon_time" {
        let prefix = prefix_scopes(&scopes, s_idx, l_idx);
        return matches!(value, Op::Record { fields } if fields.len() == 1
            && fields.get("instant")
                .and_then(|id| lookup(&prefix, *id))
                .is_some_and(|(_, _, instant)| parameter(program, instant, "__norn_now")));
    }
    if block.lets.len() != 1 {
        return false;
    }
    let from_subject =
        matches!(value, Op::Read { path } if path.alias == subject && path.hops.is_empty());
    let text_input = matches!(value, Op::Param { param } if program.params.get(*param).is_some_and(|p|
        !p.name.starts_with("__") && at(action, "/inputSchema").get(&p.name).is_some_and(|ty| at(ty, "/kind") == "text")));
    match prop {
        "source_system" | "observable_property" => {
            matches!(value, Op::Const { value: Literal::Text(text) } if !text.trim().is_empty())
        }
        "observation_id" => from_subject || text_input,
        "source_record" => from_subject,
        "payload_digest" => text_input,
        "observed_at" | "occurred_at" => parameter(program, value, "__norn_now"),
        "counted_on" | "measured_on" | "recorded_on" => parameter(program, value, "__norn_today"),
        _ => false,
    }
}

pub(super) fn check(action: &Value, binding: &CountBinding, input: &str) -> Result<(), String> {
    let source = binding.source.as_ref().ok_or("missing count source")?;
    let reading = Reading {
        input,
        instrument: &source.binding,
    };
    let mut difference = None;
    let mut band = None;
    for write in array(at(action, "/writes")) {
        let prop = at(write, "/property")
            .as_str()
            .ok_or("missing evidence field")?;
        if prop == source.measurement_field || at(write, "/binding") == binding.subject.as_str() {
            continue;
        }
        let rule = decode(at(write, "/rule"))?;
        let body = &rule.program.body;
        if !rule.program.tables.is_empty() {
            return Err("count evidence cannot run a decision table".into());
        }
        if !validate_unique_ids(body, &mut BTreeSet::new()) {
            return Err("count evidence rule has duplicate binding identifiers".into());
        }
        if metadata(prop, &rule.program, &binding.subject, action) {
            continue;
        }
        if let Some(field) = reading.difference(&rule.program, &[body.lets.as_slice()], body.result)
        {
            if difference.replace(field.to_owned()).is_some() {
                return Err("count evidence allows a single measured difference".into());
            }
        } else if matches!(rule.output, CoreType::Enum { .. }) && band.is_none() {
            band = Some(rule.program);
        } else {
            return Err(format!(
                "count cannot record unrelated evidence property {prop}"
            ));
        }
    }
    if let Some(program) = band {
        let body = &program.body;
        let scopes = [body.lets.as_slice()];
        let Some((s_idx, l_idx, Op::Declassify { value, .. })) = lookup(&scopes, body.result)
        else {
            return Err("a count band requires an audited release".into());
        };
        let prefix = prefix_scopes(&scopes, s_idx, l_idx);
        if !matches!(
            lookup(&prefix, *value).map(|(_, _, op)| op),
            Some(Op::If { .. })
        ) || !difference
            .as_ref()
            .is_some_and(|field| reading.band(&program, &prefix, *value, field))
        {
            return Err("count band must classify the recorded absolute difference".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::PropertyId;
    use norn_ir::v2::core::{Param, ReadPath};
    use norn_ir::v2::idx::{Idx as _, IdxVec, ParamId};
    use norn_ir::v2::ty::IntRange;

    fn int_ty() -> CoreType {
        CoreType::Int(IntRange { lo: -100, hi: 100 })
    }

    fn base_band_lets() -> (CoreProgram, Vec<Let>) {
        let mut params = IdxVec::new();
        assert!(
            params
                .push(Param {
                    name: "measured".to_owned(),
                    ty: int_ty(),
                })
                .is_ok()
        );
        let lets = vec![
            Let {
                id: ValueId::from_raw(0),
                ty: int_ty(),
                op: Op::Param {
                    param: ParamId::from_raw(0),
                },
            },
            Let {
                id: ValueId::from_raw(1),
                ty: int_ty(),
                op: Op::Read {
                    path: ReadPath {
                        alias: "src".to_owned(),
                        hops: Vec::new(),
                        property: PropertyId("total".to_owned()),
                    },
                },
            },
            Let {
                id: ValueId::from_raw(2),
                ty: int_ty(),
                op: Op::Bin {
                    fun: BinOp::Sub,
                    lhs: ValueId::from_raw(0),
                    rhs: ValueId::from_raw(1),
                },
            },
            Let {
                id: ValueId::from_raw(3),
                ty: int_ty(),
                op: Op::Un {
                    fun: UnOp::Abs,
                    arg: ValueId::from_raw(2),
                },
            },
            Let {
                id: ValueId::from_raw(4),
                ty: int_ty(),
                op: Op::Const {
                    value: Literal::Int(5),
                },
            },
            Let {
                id: ValueId::from_raw(5),
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Le,
                    lhs: ValueId::from_raw(3),
                    rhs: ValueId::from_raw(4),
                },
            },
        ];
        let program = CoreProgram {
            params,
            tables: IdxVec::new(),
            body: Block {
                lets: Vec::new(),
                result: ValueId::from_raw(0),
            },
        };
        (program, lets)
    }

    fn enum_ty() -> CoreType {
        CoreType::Enum {
            values: BTreeSet::from(["ok".to_owned(), "high".to_owned()]),
        }
    }

    fn push_cyclic_band(lets: &mut Vec<Let>) -> ValueId {
        lets.push(Let {
            id: ValueId::from_raw(6),
            ty: enum_ty(),
            op: Op::If {
                cond: ValueId::from_raw(5),
                then: Block {
                    lets: Vec::new(),
                    result: ValueId::from_raw(6),
                },
                otherwise: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(7),
                        ty: enum_ty(),
                        op: Op::Const {
                            value: Literal::Enum("ok".to_owned()),
                        },
                    }],
                    result: ValueId::from_raw(7),
                },
            },
        });
        ValueId::from_raw(6)
    }

    fn push_forward_ref_band(lets: &mut Vec<Let>) -> ValueId {
        lets.push(Let {
            id: ValueId::from_raw(6),
            ty: enum_ty(),
            op: Op::If {
                cond: ValueId::from_raw(5),
                then: Block {
                    lets: Vec::new(),
                    result: ValueId::from_raw(7),
                },
                otherwise: Block {
                    lets: Vec::new(),
                    result: ValueId::from_raw(7),
                },
            },
        });
        lets.push(Let {
            id: ValueId::from_raw(7),
            ty: enum_ty(),
            op: Op::Const {
                value: Literal::Enum("ok".to_owned()),
            },
        });
        ValueId::from_raw(6)
    }

    fn push_shared_dag_band(lets: &mut Vec<Let>) -> ValueId {
        lets.push(Let {
            id: ValueId::from_raw(6),
            ty: enum_ty(),
            op: Op::Const {
                value: Literal::Enum("ok".to_owned()),
            },
        });
        let mut prev = ValueId::from_raw(6);
        for step in 7_u32..47 {
            let next = ValueId::from_raw(step);
            lets.push(Let {
                id: next,
                ty: enum_ty(),
                op: Op::If {
                    cond: ValueId::from_raw(5),
                    then: Block {
                        lets: Vec::new(),
                        result: prev,
                    },
                    otherwise: Block {
                        lets: Vec::new(),
                        result: prev,
                    },
                },
            });
            prev = next;
        }
        prev
    }

    #[test]
    fn count_band_rejects_cycles_and_forward_refs_and_memoizes_shared_dags() {
        norn_testkit::finite::check_property([0_u8, 1, 2], |case| {
            let (program, mut lets) = base_band_lets();
            let reading = Reading {
                input: "measured",
                instrument: "src",
            };
            match case {
                0 => {
                    let root = push_cyclic_band(&mut lets);
                    assert!(!reading.band(&program, &[lets.as_slice()], root, "total"));
                }
                1 => {
                    let root = push_forward_ref_band(&mut lets);
                    assert!(!reading.band(&program, &[lets.as_slice()], root, "total"));
                }
                _ => {
                    let root = push_shared_dag_band(&mut lets);
                    assert!(reading.band(&program, &[lets.as_slice()], root, "total"));
                }
            }
        });
    }
}
