//! Shared helpers for the decision-engine integration tests.
use norn_core::{CoreEnv, ValidatedInputs, Value as CoreValue, admit_core};
use norn_expr::decision::{AdmissionError as AE, AdmittedDecision as AD, DecisionBinding};
use norn_expr::decision::{DecisionError as DE, Evaluated, evaluate, value_from_runtime};
use norn_expr::{CHECKER_PROFILE, EvaluationBudget as Eb, ExprError, Number, Value};
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::{RuleRoot, RuntimeValue as RV, runtime::encode};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type Ran = Result<norn_expr::EvaluationAttempt, ExprError>;

pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
pub(crate) fn read_json(path: &Path) -> Json {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
pub(crate) fn value(json: &Json) -> Value {
    Value::try_from(&RV::from_json_text(json.to_string()).unwrap()).unwrap()
}
pub(crate) fn num(text: &str) -> Value {
    Value::Number(text.parse::<Number>().unwrap())
}
pub(crate) fn rule(json: &Json) -> RuleRoot {
    let load = |f: &str| read_json(&repo_root().join(f))["payload"].clone();
    let file = json.get("ruleFile").and_then(Json::as_str);
    serde_json::from_value(file.map_or_else(|| json.clone(), load)).unwrap()
}
pub(crate) fn binding() -> DecisionBinding {
    DecisionBinding {
        profile_id: CHECKER_PROFILE.into(),
        environment_hash: "sha256:test".into(),
    }
}
/// Expands `{"$": i}` to pool entry `i`, which may only reference earlier entries.
fn expand(v: &Json, pool: &[Json]) -> Json {
    match v {
        Json::Object(m) if m.len() == 1 && m.contains_key("$") => {
            let i = usize::try_from(m["$"].as_u64().unwrap()).unwrap();
            expand(&pool[i], &pool[..i])
        }
        Json::Object(m) => m
            .iter()
            .map(|(k, x)| (k.clone(), expand(x, pool)))
            .collect(),
        Json::Array(xs) => xs.iter().map(|x| expand(x, pool)).collect(),
        Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => v.clone(),
    }
}
/// One entry of the static typed test data (`data` with `pool` references expanded).
pub(crate) fn typed(pointer: &str) -> Json {
    static DATA: OnceLock<Json> = OnceLock::new();
    let text = include_str!("../fixtures/decision/typed_cases.json");
    let data = DATA.get_or_init(|| {
        let file: Json = serde_json::from_str(text).unwrap();
        expand(&file["data"], file["pool"].as_array().unwrap())
    });
    data.pointer(pointer).expect(pointer).clone()
}
/// `base` with JSON-pointer `edits` applied, inserting missing object keys.
pub(crate) fn edited(mut base: Json, edits: &Json) -> Json {
    for (path, new) in edits.as_object().into_iter().flatten() {
        let (parent, key) = path.rsplit_once('/').unwrap();
        match base.pointer_mut(path) {
            Some(slot) => *slot = new.clone(),
            None => base.pointer_mut(parent).unwrap()[key] = new.clone(),
        }
    }
    base
}
/// A rule ref `{from, at, edits}`: a typed-case pointer or repo file, then pointer edits.
pub(crate) fn resolve(r: &Json) -> RuleRoot {
    let field = |k: &str| r.get(k).and_then(Json::as_str);
    let Some(from) = field("from") else {
        return rule(r);
    };
    let file = |f: &str| read_json(&repo_root().join(f));
    let base = from.starts_with('/').then(|| typed(from));
    let base = base.unwrap_or_else(|| file(from));
    let base = base.pointer(field("at").unwrap_or("")).unwrap().clone();
    rule(&edited(base, &r["edits"]))
}
pub(crate) fn admit_fixture(fixture: &Json) -> Result<AD, AE> {
    let subs = fixture.get("subDecisions").and_then(Json::as_object);
    let sub = |(k, r): (&String, &Json)| (k.clone(), resolve(r));
    let subs = subs.map_or_default(|s| s.iter().map(sub).collect());
    let root = resolve(fixture.get("rule").unwrap_or(fixture));
    AD::admit(&root, &subs, binding())
}
pub(crate) fn run(decision: &AD, slice: Value, event: Value, budget: Eb) -> Result<Evaluated, DE> {
    let (slice, event) = (decision.validate_slice(slice)?, decision.type_event(event)?);
    evaluate(decision, &slice, &event, budget)
}
type Reads<'a> = &'a [(ReadPath, CoreValue)];
/// Admits (`Err`) then meters one standalone typed program; every read alias reads the input.
pub(crate) fn eva(p: &Json, params: Vec<CoreValue>, reads: Reads<'_>, budget: Eb) -> Ran {
    let failed = |e: String| ExprError::Evaluation { message: e };
    let program = serde_json::from_value::<CoreProgram>(p.clone());
    let program = program.map_err(|e| failed(e.to_string()))?;
    let input = |(path, _): &(ReadPath, _)| (path.alias.clone(), ReadSource::Input);
    let aliases = reads.iter().map(input).collect();
    let env = CoreEnv {
        aliases,
        budget: 100_000,
    };
    let core = admit_core(program, &env).map_err(|e| failed(e.to_string()))?;
    let inputs = ValidatedInputs::new(&core, params, reads.iter().cloned().collect());
    let inputs = inputs.map_err(|e| failed(e.to_string()))?;
    Ok(norn_expr::evaluate_core_metered(&core, &inputs, budget))
}
fn snake(debug: &impl std::fmt::Debug) -> String {
    let debug = format!("{debug:?}");
    let name = debug.split([' ', '{', '(']).next().unwrap_or_default();
    let mut words = String::new();
    for c in name.chars() {
        c.is_uppercase().then(|| words.push('_'));
        words.push(c.to_ascii_lowercase());
    }
    words.trim_start_matches('_').into()
}
fn error_kind(error: &DE) -> String {
    if let DE::Strict { site, .. } = error {
        return format!("strict:{site}");
    }
    snake(error)
}
pub(crate) fn member(evaluated: &Evaluated, name: &str) -> Vec<Value> {
    let output = encode(&evaluated.output).unwrap();
    let list = value_from_runtime(output.pointer(&format!("/{name}")).unwrap());
    let Ok(Value::Array(items)) = list else {
        panic!("{name} is not a list")
    };
    items
}
fn fits(error: &impl std::fmt::Debug, patterns: &str) -> bool {
    let debug = format!("{error:?}").to_lowercase();
    patterns.split('|').all(|p| debug.contains(p))
}
/// What is wrong with one run case: `ok`, `expect` lists, `at` pointers (JSON text),
/// an exact `error` kind, or `errorMatches` substrings of the lowercase error.
fn case_problem(decision: &AD, case: &Json) -> Option<String> {
    let budget = case.get("budget").and_then(Json::as_u64);
    let kind = || Value::object([("kind", "k".into())]);
    let event = case.get("event").map_or_else(kind, value);
    let (exact, matches) = (case.get("error"), case.get("errorMatches"));
    let wanted = exact.or(matches).and_then(Json::as_str);
    let slice = value(&case["slice"]);
    let ran = run(decision, slice, event, budget.map_or_default(Eb::new));
    let output = match (ran, wanted) {
        (Ok(output), None) => output,
        (Ok(output), Some(e)) => return Some(format!("produced {output:?}, expected {e}")),
        (Err(error), None) => return Some(format!("failed with {error}")),
        (Err(error), Some(e)) => {
            let ok = exact.map_or_else(|| fits(&error, e), |_| error_kind(&error) == e);
            return (!ok).then(|| format!("failed with {error:?}, expected {e}"));
        }
    };
    let (expect, at) = (case.get("expect"), case.get("at").and_then(Json::as_object));
    let mut found = Vec::new();
    for list in expect.map_or_default(|_| vec!["facts", "commands", "timers"]) {
        let e = value(&case["expect"][list]);
        let a = Value::Array(member(&output, list));
        (a != e).then(|| found.push(format!("{list} = {a:?}, expected {e:?}")));
    }
    let encoded = encode(&output.output).unwrap();
    for (pointer, text) in at.into_iter().flatten() {
        let wanted = text.as_str().and_then(|s| RV::from_json_text(s).ok());
        let actual = encoded.pointer(pointer);
        (actual != wanted.as_ref()).then(|| found.push(format!("{pointer} = {actual:?}")));
    }
    let ok = case.get("ok") == Some(&Json::Bool(true));
    (expect.is_none() && at.is_none() && !ok).then(|| found.push("no expectation".into()));
    (!found.is_empty()).then(|| found.join("; "))
}
/// Runs one fixture: a `rule` with optional `subDecisions`, then an exact
/// `admissionError` kind, or `admissionMatches` substrings (refused at admission,
/// or else every one of its `cases` must fail), or `cases`.
pub(crate) fn check_suite(name: &str, fixture: &Json, failures: &mut Vec<String>) -> usize {
    let exact = fixture.get("admissionError");
    let matches = fixture.get("admissionMatches");
    let refusal = exact.or(matches).and_then(Json::as_str);
    let cases = fixture["cases"].as_array().map_or(&[][..], Vec::as_slice);
    let problem = match (admit_fixture(fixture), refusal) {
        (Err(e), Some(k)) if exact.is_some() && snake(&e) == k => return 1,
        (Err(e), Some(k)) if matches.is_some() && fits(&e, k) => return 1,
        (Ok(d), None) => Ok(d),
        (Ok(d), Some(_)) if matches.is_some() && !cases.is_empty() => Ok(d),
        (Ok(_), Some(k)) => Err(format!("admitted, expected {k}")),
        (Err(e), k) => Err(format!("refused as {e:?}, expected {k:?}")),
    };
    let decision = problem.map_err(|p| failures.push(format!("{name}: {p}")));
    let Ok(decision) = decision else { return 1 };
    for (index, case) in cases.iter().enumerate() {
        let label = case["name"].as_str().unwrap_or_default();
        let problem = case_problem(&decision, case);
        failures.extend(problem.map(|p| format!("{name} / {index} {label}: {p}")));
    }
    cases.len().max(1)
}
/// Runs every named fixture in the typed-case object at `pointer`.
pub(crate) fn check_typed(pointer: &str, failures: &mut Vec<String>) -> usize {
    let all = typed(pointer);
    let check = |(name, s): (&String, &Json)| check_suite(name, s, failures);
    all.as_object().unwrap().iter().map(check).sum()
}
pub(crate) fn generated_rules(fixture: &str) -> BTreeMap<String, RuleRoot> {
    let artifacts = read_json(&repo_root().join(fixture));
    let artifacts = artifacts.as_array().unwrap().iter();
    let id = |a: &Json| a["artifactId"].as_str().unwrap().to_owned();
    let entry = |a: &Json| (id(a), rule(&a["payload"]));
    let rules = artifacts.filter(|a| a["kind"] == "rule");
    rules.map(entry).collect()
}
