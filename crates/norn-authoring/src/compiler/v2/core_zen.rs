//! Prints a [`CoreProgram`] as the canonical ZEN text of its `RuleIR` v3
//! payload, so the payload body and the structured program come from one
//! lowering and cannot disagree.

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, DateOverflowMode, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::matching::{HitPolicyV3, MatchTable, Pat};

use super::expr::{int_text, quote};

type Texts = BTreeMap<ValueId, String>;

/// The ZEN text of `program`'s result, or why it has none.
pub(super) fn render(program: &CoreProgram) -> Result<String, String> {
    let mut texts = Texts::new();
    block(program, &program.body, &mut texts)
}

/// Whether `program` folds anywhere; a fold has no ZEN form.
pub(super) fn has_fold(program: &CoreProgram) -> bool {
    fn folds(block: &Block) -> bool {
        block.lets.iter().any(|binding| match &binding.op {
            Op::Fold { .. } => true,
            Op::If {
                then, otherwise, ..
            } => folds(then) || folds(otherwise),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => false,
        })
    }
    folds(&program.body)
        || program
            .tables
            .iter()
            .any(|table| table.arms.iter().any(|arm| folds(&arm.body)))
}

fn block(program: &CoreProgram, body: &Block, texts: &mut Texts) -> Result<String, String> {
    for binding in &body.lets {
        let text = op(program, &binding.op, texts)?;
        texts.insert(binding.id, text);
    }
    value(texts, body.result)
}

fn value(texts: &Texts, id: ValueId) -> Result<String, String> {
    texts
        .get(&id)
        .cloned()
        .ok_or_else(|| format!("value {id:?} is used before it is bound"))
}

fn op(program: &CoreProgram, op: &Op, texts: &mut Texts) -> Result<String, String> {
    let text = match op {
        Op::Const { value } => literal(value),
        Op::Param { param } => program
            .params
            .get(*param)
            .map(|param| param.name.clone())
            .ok_or("unknown parameter")?,
        Op::Read { path } => read(path),
        Op::Exists { path } => format!("({} != null)", read(path)),
        Op::Un { fun, arg } => {
            let arg = value(texts, *arg)?;
            match fun {
                UnOp::Not => format!("not({arg})"),
                UnOp::Neg => format!("(-{arg})"),
                UnOp::Abs => format!("abs({arg})"),
                UnOp::IsSome => format!("({arg} != null)"),
                UnOp::Len => format!("len({arg})"),
            }
        }
        Op::Bin { fun, lhs, rhs } => binary(*fun, &value(texts, *lhs)?, &value(texts, *rhs)?),
        Op::Div {
            num,
            den,
            rounding,
            scale,
        } => {
            let mode = serde_json::to_value(rounding)
                .ok()
                .and_then(|mode| mode.as_str().map(quote))
                .ok_or("unnamed rounding mode")?;
            let (num, den) = (value(texts, *num)?, value(texts, *den)?);
            format!("divRound({num}, {den}, {scale}, {mode})")
        }
        Op::DateAddMonths { date, months, mode } => {
            let mode = match mode {
                DateOverflowMode::Clamp => "clamp",
                DateOverflowMode::Reject => "reject",
            };
            let (date, months) = (value(texts, *date)?, value(texts, *months)?);
            format!("dateAddMonths({date}, {months}, {})", quote(mode))
        }
        Op::If {
            cond,
            then,
            otherwise,
        } => {
            let cond = value(texts, *cond)?;
            let then = block(program, then, texts)?;
            let otherwise = block(program, otherwise, texts)?;
            format!("({cond} ? {then} : {otherwise})")
        }
        Op::Match { table, scrutinees } => {
            let mut subjects = Vec::new();
            for id in scrutinees {
                subjects.push(value(texts, *id)?);
            }
            matching(program, program.tables.get(*table), &subjects, texts)?
        }
        Op::Fold { .. } => return Err("folds have no ZEN form".to_owned()),
        Op::ReadSetting { .. } => return Err("setting reads have no ZEN form".to_owned()),
        Op::Unwrap { value: inner } | Op::Endorse { value: inner, .. } => value(texts, *inner)?,
        Op::Field { record, field } => format!("{}.{field}", value(texts, *record)?),
        Op::Declassify { value: inner, rule } => {
            let (marking, purpose) = rule.split_once('/').ok_or("unnamed declassification")?;
            let inner = value(texts, *inner)?;
            format!(
                "declassify({inner}, {}, {})",
                quote(marking),
                quote(purpose)
            )
        }
    };
    Ok(text)
}

fn matching(
    program: &CoreProgram,
    table: Option<&MatchTable>,
    subjects: &[String],
    texts: &mut Texts,
) -> Result<String, String> {
    let table = table.ok_or("unknown match table")?;
    let mut arms = Vec::new();
    for arm in table.arms.iter() {
        let mut conditions = Vec::new();
        for (pat, subject) in arm.pats.iter().zip(subjects) {
            conditions.push(pattern(pat, subject));
        }
        if let Some(guard) = &arm.guard {
            conditions.push(block(program, guard, texts)?);
        }
        let test = if conditions.is_empty() {
            "true".to_owned()
        } else {
            conditions.join(" and ")
        };
        arms.push((test, block(program, &arm.body, texts)?));
    }
    Ok(match table.hit_policy {
        HitPolicyV3::Unique | HitPolicyV3::First => arms
            .iter()
            .rev()
            .fold("null".to_owned(), |rest, (test, body)| {
                format!("({test} ? {body} : {rest})")
            }),
        HitPolicyV3::Collect => {
            let hits: Vec<String> = arms
                .iter()
                .map(|(test, body)| format!("({test} ? {body} : null)"))
                .collect();
            format!("filter([{}], # != null)", hits.join(", "))
        }
    })
}

fn pattern(pat: &Pat, subject: &str) -> String {
    match pat {
        Pat::Bool { value } => format!("({subject} == {value})"),
        Pat::IntRange(range) => format!(
            "({subject} >= {} and {subject} <= {})",
            int_text(range.lo),
            int_text(range.hi)
        ),
        Pat::DecInterval { lo, hi, .. } => format!(
            "({subject} >= {} and {subject} <= {})",
            decimal(lo.as_str()),
            decimal(hi.as_str())
        ),
        Pat::EnumIn { values } | Pat::TextIn { values } => {
            let items: Vec<String> = values.iter().map(String::as_str).map(quote).collect();
            format!("({subject} in [{}])", items.join(", "))
        }
        Pat::None => format!("({subject} == null)"),
        Pat::Some { inner } => format!("({subject} != null and {})", pattern(inner, subject)),
        Pat::Wild => "true".to_owned(),
    }
}

fn binary(fun: BinOp, lhs: &str, rhs: &str) -> String {
    let symbol = match fun {
        BinOp::Min => return format!("min([{lhs}, {rhs}])"),
        BinOp::Max => return format!("max([{lhs}, {rhs}])"),
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::And => "and",
        BinOp::Or => "or",
    };
    format!("({lhs} {symbol} {rhs})")
}

fn literal(value: &Literal) -> String {
    match value {
        Literal::Bool(flag) => flag.to_string(),
        Literal::Int(number) => int_text(*number),
        Literal::Decimal(number) => decimal(number.as_str()),
        Literal::Text(text) | Literal::Enum(text) => quote(text),
        Literal::Date(date) => format!("date({})", quote(date)),
        Literal::None => "null".to_owned(),
    }
}

fn decimal(text: &str) -> String {
    if text.starts_with('-') {
        format!("({text})")
    } else {
        text.to_owned()
    }
}

fn read(path: &ReadPath) -> String {
    let mut out = format!("slice.{}", path.alias);
    for hop in &path.hops {
        out.push('.');
        out.push_str(&hop.0);
    }
    out.push('.');
    out.push_str(&path.property.0);
    out
}
