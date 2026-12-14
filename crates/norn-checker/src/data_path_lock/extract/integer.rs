//! Narrow Core predicate recognizers used to summarize data path requirements.

use norn_ir::JsonValue;

/// Project a single integer comparison into the law prover's input language.
/// Everything else retains the digest of the complete typed rule.
pub(super) fn integer_refusal(rule: &JsonValue) -> Option<String> {
    use norn_ir::v2::core::{BinOp, Literal, Op, RulePayloadV3};
    use norn_ir::v2::ty::CoreType;
    let rule =
        RulePayloadV3::decode(crate::v2_ext::exact(serde_json::to_value(rule).ok()?)).ok()?;
    let program = rule.program;
    let [input, constant, result] = program.body.lets.as_slice() else {
        return None;
    };
    let Op::Param { param } = &input.op else {
        return None;
    };
    let arg = program.params.get(*param)?;
    let Op::Const {
        value: Literal::Int(value),
    } = &constant.op
    else {
        return None;
    };
    let Op::Bin { fun, lhs, rhs } = &result.op else {
        return None;
    };
    if rule.params.len() != 1
        || program.params.len() != 1
        || rule.params.get(&arg.name) != Some(&arg.ty)
        || *lhs != input.id
        || *rhs != constant.id
        || result.id != program.body.result
        || !matches!(arg.ty, CoreType::Int(_))
        || rule.output != CoreType::Bool
        || !arg.name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !arg
            .name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    let op = match fun {
        BinOp::Le => "<=",
        BinOp::Lt => "<",
        BinOp::Ge => ">=",
        BinOp::Gt => ">",
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::And
        | BinOp::Or => return None,
    };
    norn_core::admit_core(
        program.clone(),
        &norn_core::CoreEnv {
            budget: 3,
            ..Default::default()
        },
    )
    .ok()?;
    Some(format!("refuse:({} {op} {value})", arg.name))
}

pub(super) fn core_integer_require(program: &norn_ir::v2::core::CoreProgram) -> Option<String> {
    use norn_ir::v2::core::{BinOp, Literal, Op};
    use norn_ir::v2::ty::CoreType;
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let [read, constant, result] = program.body.lets.as_slice() else {
        return None;
    };
    let Op::Read { path } = &read.op else {
        return None;
    };
    if !matches!(path.alias.as_str(), "input" | "self") || !path.hops.is_empty() {
        return None;
    }
    let field = path.property.as_str();
    let Op::Const {
        value: Literal::Int(value),
    } = &constant.op
    else {
        return None;
    };
    let Op::Bin { fun, lhs, rhs } = &result.op else {
        return None;
    };
    if *lhs != read.id
        || *rhs != constant.id
        || result.id != program.body.result
        || !matches!(read.ty, CoreType::Int(_))
        || result.ty != CoreType::Bool
        || !field.starts_with(|c: char| c.is_ascii_alphabetic())
        || !field
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return None;
    }
    let op = match fun {
        BinOp::Le => "<=",
        BinOp::Lt => "<",
        BinOp::Ge => ">=",
        BinOp::Gt => ">",
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::And
        | BinOp::Or => return None,
    };
    Some(format!("require:({field} {op} {value})"))
}
