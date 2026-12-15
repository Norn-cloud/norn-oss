//! Narrow Core integer comparators and identifier extraction for data paths.

use std::collections::BTreeSet;

use norn_ir::JsonValue;
use norn_ir::v2::core::{BinOp, CoreProgram, Let, Literal, Op, RulePayloadV3};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{Facts, Scope, input_source};

fn cmp_op(fun: BinOp) -> Option<&'static str> {
    match fun {
        BinOp::Le => Some("<="),
        BinOp::Lt => Some("<"),
        BinOp::Ge => Some(">="),
        BinOp::Gt => Some(">"),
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
        | BinOp::Or => None,
    }
}

fn int_cmp(
    lhs_id: ValueId,
    cst: &Let,
    res: &Let,
    result_id: ValueId,
    name: &str,
    ty: &CoreType,
    prefix: &str,
) -> Option<String> {
    let Op::Const {
        value: Literal::Int(value),
    } = &cst.op
    else {
        return None;
    };
    let Op::Bin { fun, lhs, rhs } = &res.op else {
        return None;
    };
    let ident = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    if *lhs != lhs_id
        || *rhs != cst.id
        || res.id != result_id
        || !matches!(ty, CoreType::Int(_))
        || !ident
    {
        return None;
    }
    Some(format!("{prefix}:({name} {} {value})", cmp_op(*fun)?))
}

pub(super) fn integer_refusal(rule: &JsonValue) -> Option<String> {
    let rule =
        RulePayloadV3::decode(crate::v2_ext::exact(serde_json::to_value(rule).ok()?)).ok()?;
    let prog = rule.program;
    let [inp, cst, res] = prog.body.lets.as_slice() else {
        return None;
    };
    let Op::Param { param } = &inp.op else {
        return None;
    };
    let arg = prog.params.get(*param)?;
    if rule.params.len() != 1
        || prog.params.len() != 1
        || rule.params.get(&arg.name) != Some(&arg.ty)
        || rule.output != CoreType::Bool
    {
        return None;
    }
    let text = int_cmp(
        inp.id,
        cst,
        res,
        prog.body.result,
        &arg.name,
        &arg.ty,
        "refuse",
    )?;
    norn_core::admit_core(
        prog.clone(),
        &norn_core::CoreEnv {
            budget: 3,
            ..Default::default()
        },
    )
    .ok()?;
    Some(text)
}

pub(super) fn core_integer_require(prog: &CoreProgram) -> Option<String> {
    if !prog.params.is_empty() || !prog.tables.is_empty() {
        return None;
    }
    let [read, cst, res] = prog.body.lets.as_slice() else {
        return None;
    };
    let Op::Read { path } = &read.op else {
        return None;
    };
    if !matches!(path.alias.as_str(), "input" | "self")
        || !path.hops.is_empty()
        || res.ty != CoreType::Bool
    {
        return None;
    }
    int_cmp(
        read.id,
        cst,
        res,
        prog.body.result,
        path.property.as_str(),
        &read.ty,
        "require",
    )
}

pub(super) fn core_facts(scope: &Scope<'_>, program: &CoreProgram, facts: &mut Facts) {
    for p in program.params.iter() {
        record_reference(scope, &p.name, facts);
    }
    for path in program.read_paths() {
        let mut segs = Vec::with_capacity(path.hops.len().saturating_add(2));
        segs.push(path.alias.as_str());
        segs.extend(path.hops.iter().map(norn_ir::LinkId::as_str));
        segs.push(path.property.as_str());
        record_reference(scope, &segs.join("."), facts);
    }
}

pub(super) fn zen_facts(scope: &Scope<'_>, text: &str, facts: &mut Facts) {
    let (mut cur, mut quote, mut out) = (String::new(), None, BTreeSet::new());
    let take = |cur: &mut String, out: &mut BTreeSet<String>| {
        let word = std::mem::take(cur);
        let trimmed = word.trim_matches('.');
        if trimmed.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            out.insert(trimmed.to_owned());
        }
    };
    for ch in text.chars() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            cur.push(ch);
            continue;
        }
        take(&mut cur, &mut out);
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        }
    }
    take(&mut cur, &mut out);
    for name in out {
        record_reference(scope, &name, facts);
    }
}

fn record_reference(scope: &Scope<'_>, name: &str, facts: &mut Facts) {
    let segs: Vec<&str> = name.split('.').collect();
    let (head, rest) = match segs.as_slice() {
        ["input", field, ..] => {
            facts.sources.insert(input_source(field));
            return;
        }
        ["slice", alias, rest @ ..] => (*alias, rest),
        [head, rest @ ..] => (*head, rest),
        [] => return,
    };
    if let Some(ty) = scope.aliases.get(head) {
        let prop = if rest.is_empty() {
            "*".to_owned()
        } else {
            rest.join(".")
        };
        facts.sources.insert(format!("{ty}.{prop}"));
    } else if !rest.is_empty() {
        facts
            .opaque
            .insert(format!("unresolved reference `{name}`"));
    } else if scope.inputs.contains(head) {
        facts.sources.insert(input_source(head));
    }
}
