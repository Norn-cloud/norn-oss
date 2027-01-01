use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::decision::CountBinding;
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{array, at, decode};

fn op<'a>(scopes: &[&'a Block], id: ValueId) -> Option<&'a Op> {
    scopes.iter().rev().find_map(|block| {
        block
            .lets
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| &entry.op)
    })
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
        scopes: &[&'a Block],
        id: ValueId,
    ) -> Option<&'a str> {
        let mut result = op(scopes, id)?;
        if let Op::Div { num, den, .. } = result {
            if !matches!(
                op(scopes, *den),
                Some(Op::Const {
                    value: Literal::Int(1)
                })
            ) {
                return None;
            }
            result = op(scopes, *num)?;
        }
        let Op::Bin {
            fun: BinOp::Sub,
            lhs,
            rhs,
        } = result
        else {
            return None;
        };
        let Op::Read { path } = op(scopes, *rhs)? else {
            return None;
        };
        (path.alias == self.instrument
            && path.hops.is_empty()
            && parameter(program, op(scopes, *lhs)?, self.input))
        .then_some(path.property.as_str())
    }

    fn band(&self, program: &CoreProgram, scopes: &[&Block], id: ValueId, field: &str) -> bool {
        let Some(Op::If {
            cond,
            then,
            otherwise,
        }) = op(scopes, id)
        else {
            return matches!(
                op(scopes, id),
                Some(Op::Const {
                    value: Literal::Enum(_)
                })
            );
        };
        let Some(Op::Bin {
            fun: BinOp::Eq | BinOp::Le | BinOp::Lt | BinOp::Ge | BinOp::Gt,
            lhs,
            rhs,
        }) = op(scopes, *cond)
        else {
            return false;
        };
        let Some(Op::Un {
            fun: UnOp::Abs,
            arg,
        }) = op(scopes, *lhs)
        else {
            return false;
        };
        let mut then_scopes = Vec::with_capacity(scopes.len().saturating_add(1));
        then_scopes.extend_from_slice(scopes);
        then_scopes.push(then);
        let mut else_scopes = Vec::with_capacity(scopes.len().saturating_add(1));
        else_scopes.extend_from_slice(scopes);
        else_scopes.push(otherwise);
        self.difference(program, scopes, *arg) == Some(field)
            && matches!(
                op(scopes, *rhs),
                Some(Op::Const {
                    value: Literal::Decimal(_) | Literal::Int(_)
                })
            )
            && self.band(program, &then_scopes, then.result, field)
            && self.band(program, &else_scopes, otherwise.result, field)
    }
}

fn metadata(prop: &str, program: &CoreProgram, subject: &str, action: &Value) -> bool {
    let block = &program.body;
    let scopes = [block];
    let Some(value) = op(&scopes, block.result) else {
        return false;
    };
    if prop == "phenomenon_time" {
        return matches!(value, Op::Record { fields } if fields.len() == 1
            && fields.get("instant").and_then(|id| op(&scopes, *id)).is_some_and(|instant| parameter(program, instant, "__norn_now")));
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
        if metadata(prop, &rule.program, &binding.subject, action) {
            continue;
        }
        if let Some(field) = reading.difference(&rule.program, &[body], body.result) {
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
        let scopes = [body];
        let Some(Op::Declassify { value, .. }) = op(&scopes, body.result) else {
            return Err("a count band requires an audited release".into());
        };
        if !matches!(op(&scopes, *value), Some(Op::If { .. }))
            || !difference
                .as_ref()
                .is_some_and(|field| reading.band(&program, &scopes, *value, field))
        {
            return Err("count band must classify the recorded absolute difference".into());
        }
    }
    Ok(())
}
