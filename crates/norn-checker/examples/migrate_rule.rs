//! Offline, one-way migration for a pure source-only `RuleIR` v3 payload.
//! Build with `cargo build --locked -p norn-checker --example migrate_rule`.
//! Run the regression with Node 24 from the workspace root via
//! `node crates/norn-checker/examples/migrate_rule.mjs target/debug/examples/migrate_rule [conformance.json]`.
//! Run `cargo run --locked -p norn-checker --example migrate_rule < old.json`.
//! Archive the original bytes. Only the returned rule belongs in a new revision,
//! after the usual whole-pack checks. Never overwrite an installed revision.
//! The legacy oracle runs offline and only on a complete finite input domain.
use sha2::{Digest, Sha256};
use std::io::{self, Read};

use norn_checker::derivation_bounds::{BoundVerdict, check_bound};
use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_core::{CoreEnv, EvalExit, ValidatedInputs, Value, eval};
use norn_expr::{EvaluationBudget, Expression, Value as Legacy, lower_core::lower_pure_source};
use norn_ir::v2::{core::RulePayloadV3, ty::CoreType};
use serde_json::json;

type Error = Box<dyn std::error::Error>;
const MAX_CASES: usize = 4096;
const MAX_BYTES: u64 = 1024 * 1024;
const BUDGET: u64 = 10_000;

fn axis(ty: &CoreType, limit: usize) -> Result<Vec<Value>, Error> {
    match ty {
        CoreType::Bool if limit >= 2 => Ok(vec![Value::Bool(false), Value::Bool(true)]),
        CoreType::Int(range)
            if range.lo <= range.hi
                && i128::from(range.hi).saturating_sub(i128::from(range.lo))
                    < i128::try_from(limit)? =>
        {
            Ok((range.lo..=range.hi).map(Value::Int).collect())
        }
        _ => Err(
            "expected nonempty boolean or integer domains with at most 4096 combinations".into(),
        ),
    }
}

fn legacy(v: &Value) -> Result<Legacy, Error> {
    match v {
        Value::Bool(flag) => Ok(Legacy::from(*flag)),
        Value::Int(n) => Ok(Legacy::from(*n)),
        _ => Err("only boolean and integer results are supported".into()),
    }
}

fn migrate(bytes: &[u8]) -> Result<serde_json::Value, Error> {
    // Reject duplicate keys before decoding into maps. Keep the original text
    // for the input commitment and historical evaluation.
    norn_canonical::parse_json_verbatim(bytes)?;
    let mut rule: RulePayloadV3 = serde_json::from_slice(bytes)?;
    let lowered = lower_pure_source(&rule).map_err(|error| {
        format!(
            "{}: {error}, source bytes {:?}",
            rule.rule_id, error.source_span
        )
    })?;
    let source = rule.body.take().ok_or("missing rule body")?;
    let expression = Expression::compile(source.as_str())?;
    rule.program = Some(lowered.program);
    // Replay the serialized replacement, not a second lowering of the source.
    let stored = serde_json::to_value(&rule)?;
    let replay = RulePayloadV3::decode(stored.clone())?;
    if rule != replay {
        return Err("replacement changed on round trip".into());
    }
    let facts = ProgramFacts::admit_rule(
        &replay,
        &CoreEnv {
            budget: BUDGET,
            ..CoreEnv::default()
        },
    )?;
    if !facts.total() {
        return Err(
            "result may escape declared output, trap or exceed the migration fuel budget".into(),
        );
    }
    let core = facts.admitted();
    if let Some(bound) = replay.bound
        && !matches!(check_bound(core, bound), BoundVerdict::Proved { .. })
    {
        return Err("declared derivation bound is not established".into());
    }
    let program = core.program();
    if program.params.len() != rule.params.len()
        || !program
            .params
            .iter()
            .zip(&rule.params)
            .all(|(param, (name, ty))| &param.name == name && &param.ty == ty)
    {
        return Err("parameter order, name or type changed".into());
    }
    if !core.settings().is_empty() || core.footprints().prefetch != norn_core::ReadSet::default() {
        return Err("pure migration introduced an external read".into());
    }
    let mut cases = 1_usize;
    let mut axes = Vec::new();
    for ty in rule.params.values() {
        let values = axis(ty, MAX_CASES.checked_div(cases).ok_or("empty domain")?)?;
        cases = cases.checked_mul(values.len()).ok_or("domain overflow")?;
        axes.push(values);
    }
    for case in 0..cases {
        let mut index = case;
        let mut inputs = Vec::new();
        let mut fields = Vec::new();
        for (name, values) in rule.params.keys().zip(&axes) {
            let v = values
                .get(index.checked_rem(values.len()).ok_or("empty domain")?)
                .ok_or("missing input")?;
            index = index.checked_div(values.len()).ok_or("empty domain")?;
            fields.push((name.clone(), legacy(v)?));
            inputs.push(v.clone());
        }
        let context = Legacy::object([("input", Legacy::object(fields))]);
        let old = expression
            .evaluate(&context, EvaluationBudget::new(BUDGET))?
            .into_value();
        let validated = ValidatedInputs::new(core, inputs, std::collections::BTreeMap::new())?;
        let EvalExit::Value(value) = eval(core, &validated)?.exit else {
            return Err(format!("Core failed on input {case}").into());
        };
        if legacy(&value)? != old {
            return Err(format!("legacy and Core disagree on input {case}").into());
        }
    }
    Ok(
        json!({"version":"norn.pure-rule-migration/1","cases":cases,"budget":BUDGET,
        "sourceSha256":norn_canonical::hex::encode(&Sha256::digest(bytes)),
        "ruleDigest":norn_canonical::domain_hash_hex(b"norn.pure-rule-core.v1\0",&rule)?,"rule":stored}),
    )
}

fn main() -> Result<(), Error> {
    let mut bytes = Vec::new();
    let size = io::stdin()
        .lock()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(size)? > MAX_BYTES {
        return Err("rule exceeds 1 MiB".into());
    }
    serde_json::to_writer(io::stdout().lock(), &migrate(&bytes)?)?;
    Ok(())
}
