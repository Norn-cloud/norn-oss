//! Metered ZEN expression evaluation, schema finite-domain extraction,
//! derivation/precondition evaluation, and assignment expansion shared by
//! core-law preservation checks.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::Value;
use norn_ir::v2::core::CoreProgram;
use norn_ir::{ActionRoot, ArtifactEnvelope, FactChangeOp, JsonValue, RuntimeValue};

use super::closure::{Decided, InForce, Outcome};
use super::{GoverningCoreRule, PredicateLaw, RuleBody, SnapshotInvariant, codes, finding};
use crate::lifecycle_writes::{LiteralFactWrite, extract_literal_fact_writes};
use crate::{Diagnostic, DiagnosticWitness, EffectiveCatalog, EffectiveObjectType};

pub(super) const MAX_COMBINATIONS: usize = 256;
pub(super) const MAX_FINITE_ENUM: usize = 8;
pub(super) const WORK_BUDGET: u64 = 250_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EvalStop {
    Budget,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PreconditionVerdict {
    Admitted,
    Refused,
    Unknown(String),
}

pub(super) fn expr_value_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_str().to_owned(),
        Value::String(text) => format!("{text:?}"),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(expr_value_to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(k, v)| format!("{k}: {}", expr_value_to_string(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub(super) fn json_value_to_expr(value: &JsonValue) -> Option<Value> {
    let serde_val = serde_json::to_value(value).ok()?;
    serde_value_to_expr(serde_val)
}

pub(super) fn serde_value_to_expr(value: serde_json::Value) -> Option<Value> {
    let runtime = RuntimeValue::from_json(value).ok()?;
    Value::try_from(&runtime).ok()
}

pub(super) fn eval_bool(
    expr: &AdmittedCore,
    context: &Value,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    let value = eval_value(expr, context, work)?;
    match value {
        Value::Bool(flag) => Ok(flag),
        Value::Null | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err(EvalStop::Other)
        }
    }
}

pub(super) fn eval_value(
    expr: &AdmittedCore,
    context: &Value,
    work: &mut u64,
) -> Result<Value, EvalStop> {
    *work = work.checked_sub(1).ok_or(EvalStop::Budget)?;
    match crate::core_expr::eval_core_with_expr_context(expr, context) {
        Ok((value, fuel_used)) => {
            if fuel_used > *work {
                *work = 0;
                return Err(EvalStop::Budget);
            }
            *work = work.saturating_sub(fuel_used);
            Ok(value)
        }
        Err(message) => {
            if message.contains("budget") {
                Err(EvalStop::Budget)
            } else {
                Err(EvalStop::Other)
            }
        }
    }
}

/// Extract single-hop `self.<field>` reads for a governing core rule.
/// Returns `None` if the rule traverses links (`self.a.b`) or reads non-`self`
/// roots (`input`, `actor`, `event`, `slice`).
pub(super) fn rule_single_hop_fields(rule: &GoverningCoreRule) -> Option<BTreeSet<String>> {
    rule.single_hop_fields
        .get_or_init(|| collect_rule_fields(rule))
        .clone()
}

fn collect_rule_fields(rule: &GoverningCoreRule) -> Option<BTreeSet<String>> {
    let mut fields = BTreeSet::new();
    let collect = |program: &norn_ir::v2::core::CoreProgram, out: &mut BTreeSet<String>| {
        for path in program.read_paths() {
            if path.alias != "self" || !path.hops.is_empty() {
                return false;
            }
            out.insert(path.property.0);
        }
        true
    };
    match &rule.body {
        RuleBody::Invariant(invariant) => {
            if !collect(&invariant.program, &mut fields) {
                return None;
            }
        }
        RuleBody::Law(law) => {
            if let Some(cond) = &law.condition
                && !collect(cond, &mut fields)
            {
                return None;
            }
            if !collect(&law.expression, &mut fields) {
                return None;
            }
        }
    }
    Some(fields)
}

impl SnapshotInvariant {
    fn core(&self) -> Result<&norn_core::AdmittedCore, EvalStop> {
        self.admitted
            .get_or_init(|| {
                crate::lifecycle_guard::admit(&self.program)
                    .ok()
                    .map(Box::new)
            })
            .as_deref()
            .ok_or(EvalStop::Other)
    }
}

impl PredicateLaw {
    fn admit_slot<'slot>(
        slot: &'slot std::cell::OnceCell<Option<Box<norn_core::AdmittedCore>>>,
        program: &norn_ir::v2::core::CoreProgram,
    ) -> Result<&'slot norn_core::AdmittedCore, EvalStop> {
        slot.get_or_init(|| {
            let env = norn_core::CoreEnv {
                aliases: [("self".to_owned(), norn_ir::v2::core::ReadSource::Snapshot)].into(),
                budget: crate::law_core::LAW_CORE_BUDGET,
            };
            norn_core::admit_core(program.clone(), &env)
                .ok()
                .map(Box::new)
        })
        .as_deref()
        .ok_or(EvalStop::Other)
    }

    fn condition_core(&self) -> Result<Option<&norn_core::AdmittedCore>, EvalStop> {
        self.condition
            .as_ref()
            .map(|cond| Self::admit_slot(&self.admitted_condition, cond))
            .transpose()
    }

    fn response_core(&self) -> Result<&norn_core::AdmittedCore, EvalStop> {
        Self::admit_slot(&self.admitted_response, &self.expression)
    }
}

fn evaluate_invariant(
    core: &norn_core::AdmittedCore,
    row: &norn_ir::RuntimeObject,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    crate::lifecycle_guard::evaluate_admitted_runtime_row(core, row, work).map_err(|error| {
        if error.contains("budget exhausted") {
            EvalStop::Budget
        } else {
            EvalStop::Other
        }
    })
}

fn evaluate_admitted_law(
    core: &norn_core::AdmittedCore,
    row: &norn_ir::RuntimeObject,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    crate::law_core::evaluate_admitted_law_runtime(core, row, work).map_err(|error| {
        if error.contains("budget exhausted") {
            EvalStop::Budget
        } else {
            EvalStop::Other
        }
    })
}

fn project_expr_row(
    paths: impl Iterator<Item = String>,
    self_state: &BTreeMap<String, Value>,
) -> Result<norn_ir::RuntimeObject, EvalStop> {
    let mut row = norn_ir::RuntimeObject::new();
    for key in paths {
        let Some(raw) = self_state.get(&key) else {
            continue;
        };
        let value = match raw {
            Value::Null => RuntimeValue::Null,
            Value::Bool(flag) => RuntimeValue::Bool(*flag),
            Value::String(text) => RuntimeValue::String(text.clone()),
            Value::Number(number) => RuntimeValue::from_json_text(number.as_str())
                .ok()
                .ok_or(EvalStop::Other)?,
            Value::Object(_) | Value::Array(_) => return Err(EvalStop::Other),
        };
        row.insert(key, value);
    }
    Ok(row)
}

pub(super) fn evaluate_lifecycle_rule(
    rule: &GoverningCoreRule,
    row: &norn_ir::RuntimeObject,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    match &rule.body {
        RuleBody::Invariant(invariant) => evaluate_invariant(invariant.core()?, row, work),
        RuleBody::Law(law) => evaluate_law_runtime(law, row, work),
    }
}

/// Project only the scalar reads requested by a typed invariant or law. Unrelated
/// compound values in a writer's post-state do not affect its verdict.
pub(super) fn evaluate_core_rule(
    rule: &GoverningCoreRule,
    self_state: &BTreeMap<String, Value>,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    match &rule.body {
        RuleBody::Law(law) => {
            let mut keys = BTreeSet::new();
            if let Some(cond) = &law.condition {
                for path in cond.read_paths() {
                    if path.alias != "self" || !path.hops.is_empty() {
                        return Err(EvalStop::Other);
                    }
                    keys.insert(path.property.0);
                }
            }
            for path in law.expression.read_paths() {
                if path.alias != "self" || !path.hops.is_empty() {
                    return Err(EvalStop::Other);
                }
                keys.insert(path.property.0);
            }
            let row = project_expr_row(keys.into_iter(), self_state)?;
            evaluate_law_runtime(law, &row, work)
        }
        RuleBody::Invariant(invariant) => {
            let core = invariant.core()?;
            let row = project_expr_row(
                core.read_types().keys().map(|path| path.property.0.clone()),
                self_state,
            )?;
            evaluate_invariant(core, &row, work)
        }
    }
}

fn evaluate_law_runtime(
    rule: &PredicateLaw,
    row: &norn_ir::RuntimeObject,
    work: &mut u64,
) -> Result<bool, EvalStop> {
    if let Some(cond) = rule.condition_core()?
        && !evaluate_admitted_law(cond, row, work)?
    {
        return Ok(true);
    }
    let response = rule.response_core()?;
    let actual = evaluate_admitted_law(response, row, work)?;
    Ok(actual == rule.expected)
}

pub(super) fn budget_unknown_finding(
    artifact: &ArtifactEnvelope,
    action_id: &str,
    core_law_id: &str,
) -> Diagnostic {
    finding(
        codes::PRESERVATION_UNKNOWN,
        artifact,
        "/payload/effectProgram",
        format!(
            "bounded core-law preservation check for action {action_id:?} against core law {core_law_id:?} exhausted its work budget"
        ),
        None,
    )
}

pub(super) fn extract_fixed_schema_value(schema: &JsonValue) -> Option<Value> {
    let obj = schema.as_object()?;
    if let Some(const_val) = obj.get("const") {
        return json_value_to_expr(const_val);
    }
    if let Some(JsonValue::Array(items)) = obj.get("enum")
        && items.len() == 1
        && let Some(only) = items.first()
    {
        return json_value_to_expr(only);
    }
    None
}

pub(super) fn extract_finite_schema_domain(schema: &JsonValue) -> Option<Vec<Value>> {
    let obj = schema.as_object()?;
    if let Some(JsonValue::Array(items)) = obj.get("enum")
        && (2..=MAX_FINITE_ENUM).contains(&items.len())
    {
        let values: Option<Vec<Value>> = items.iter().map(json_value_to_expr).collect();
        return values;
    }
    if obj.get("type").and_then(JsonValue::as_string) == Some("boolean") {
        return Some(vec![Value::Bool(false), Value::Bool(true)]);
    }
    None
}

pub(super) fn slice_constrained_input_fields(root: &ActionRoot) -> BTreeSet<String> {
    let mut constrained = BTreeSet::new();
    for pre in &root.preconditions {
        let reads_external = ["slice", "aggregates", "actor", "clock", "event", "self"]
            .iter()
            .any(|root_name| crate::core_expr::program_uses_alias(pre, root_name));
        if reads_external {
            for path in crate::core_expr::program_read_paths(pre, "input") {
                if let Some(head) = path.first() {
                    constrained.insert(head.clone());
                }
            }
        }
    }
    constrained
}

/// For each derived field, `Some(deps)` if every derivation step writing it
/// reads only `input.*` (no `slice`/`actor`/`clock`), or `None` otherwise.
pub(super) struct ActionExpressions<'a> {
    derivations: Vec<(&'a str, InputExpression<'a>)>,
    preconditions: Vec<InputExpression<'a>>,
}

enum InputReads {
    External,
    Paths(BTreeSet<Vec<String>>),
}

struct InputExpression<'a> {
    program: &'a CoreProgram,
    reads: InputReads,
    compiled: OnceCell<Option<AdmittedCore>>,
}

impl<'a> InputExpression<'a> {
    fn new(program: &'a CoreProgram) -> Self {
        let external = ["slice", "aggregates", "actor", "clock", "event", "self"]
            .iter()
            .any(|root| crate::core_expr::program_uses_alias(program, root));
        let reads = if external {
            InputReads::External
        } else {
            let paths: BTreeSet<Vec<String>> =
                crate::core_expr::program_read_paths(program, "input")
                    .into_iter()
                    .collect();
            InputReads::Paths(paths)
        };
        Self {
            program,
            reads,
            compiled: OnceCell::new(),
        }
    }

    fn compiled(&self) -> Option<&AdmittedCore> {
        self.compiled
            .get_or_init(|| {
                crate::core_expr::admit_program_standalone(
                    self.program,
                    crate::core_expr::DEFAULT_CORE_BUDGET,
                )
                .ok()
            })
            .as_ref()
    }
}

impl<'a> ActionExpressions<'a> {
    pub(super) fn new(action: &'a ActionRoot) -> Self {
        Self {
            derivations: action
                .derive
                .iter()
                .map(|step| (step.field.as_str(), InputExpression::new(&step.expression)))
                .collect(),
            preconditions: action
                .preconditions
                .iter()
                .map(InputExpression::new)
                .collect(),
        }
    }

    pub(super) fn derive_input_dependencies(&self) -> BTreeMap<String, Option<BTreeSet<String>>> {
        let mut deps_by_field: BTreeMap<String, Option<BTreeSet<String>>> = BTreeMap::new();
        for &(field, ref step) in &self.derivations {
            let InputReads::Paths(inputs) = &step.reads else {
                deps_by_field.insert(field.to_owned(), None);
                continue;
            };
            let mut step_deps = BTreeSet::new();
            let mut ok = true;
            for path in inputs {
                if path.len() != 1 {
                    ok = false;
                    break;
                }
                if let Some(head) = path.first() {
                    if let Some(prev) = deps_by_field.get(head) {
                        if let Some(prev_deps) = prev {
                            step_deps.extend(prev_deps.iter().cloned());
                        } else {
                            ok = false;
                            break;
                        }
                    } else {
                        step_deps.insert(head.clone());
                    }
                }
            }
            deps_by_field.insert(field.to_owned(), ok.then_some(step_deps));
        }
        deps_by_field
    }

    pub(super) fn apply_derivations(
        &self,
        input_map: &mut BTreeMap<String, Value>,
        state_map: &mut BTreeMap<String, Value>,
        prop_names: &BTreeSet<&str>,
        work: &mut u64,
    ) -> Result<(), EvalStop> {
        for &(field, ref step) in &self.derivations {
            let InputReads::Paths(inputs) = &step.reads else {
                continue;
            };
            if !inputs_assigned(inputs, input_map) {
                continue;
            }
            let Some(expr) = step.compiled() else {
                continue;
            };
            let context = Value::object([("input", Value::Object(input_map.clone()))]);
            let value = eval_value(expr, &context, work)?;
            input_map.insert(field.to_owned(), value.clone());
            if prop_names.contains(field) {
                state_map.insert(field.to_owned(), value);
            }
        }
        Ok(())
    }

    pub(super) fn preconditions_admit(
        &self,
        input_map: &BTreeMap<String, Value>,
        work: &mut u64,
    ) -> Result<PreconditionVerdict, EvalStop> {
        let mut unknown_reason: Option<String> = None;
        for (index, pre) in self.preconditions.iter().enumerate() {
            let src = pre.source;
            let failure = match &pre.reads {
                InputReads::External => Some("reads external state outside action input"),
                InputReads::Unanalyzable => Some("input reads could not be analyzed"),
                InputReads::Paths(paths) if !inputs_assigned(paths, input_map) => {
                    Some("references unassigned or nested input fields")
                }
                InputReads::Paths(_) => None,
            };
            if let Some(reason) = failure {
                unknown_reason
                    .get_or_insert_with(|| format!("precondition #{index} ({src:?}) {reason}"));
                continue;
            }
            let Some(expr) = pre.compiled() else {
                unknown_reason.get_or_insert_with(|| {
                    format!("precondition #{index} ({src:?}) failed to compile")
                });
                continue;
            };
            let context = Value::object([("input", Value::Object(input_map.clone()))]);
            match eval_bool(expr, &context, work) {
                Ok(true) => {}
                Ok(false) => return Ok(PreconditionVerdict::Refused),
                Err(EvalStop::Budget) => return Err(EvalStop::Budget),
                Err(EvalStop::Other) => {
                    unknown_reason.get_or_insert_with(|| {
                        format!("precondition #{index} ({src:?}) could not be evaluated statically")
                    });
                }
            }
        }
        Ok(match unknown_reason {
            Some(reason) => PreconditionVerdict::Unknown(reason),
            None => PreconditionVerdict::Admitted,
        })
    }
}

fn inputs_assigned(paths: &BTreeSet<Vec<String>>, input: &BTreeMap<String, Value>) -> bool {
    paths
        .iter()
        .all(|path| matches!(path.as_slice(), [field] if input.contains_key(field)))
}

pub(super) fn expand_assignments(
    fields: &[String],
    domains: &BTreeMap<String, Vec<Value>>,
) -> Option<Vec<BTreeMap<String, Value>>> {
    let mut rows = vec![BTreeMap::new()];
    for field in fields {
        let values = domains.get(field)?;
        let next_len = rows.len().checked_mul(values.len())?;
        if next_len > MAX_COMBINATIONS {
            return None;
        }
        let mut next = Vec::with_capacity(next_len);
        for row in &rows {
            for val in values {
                let mut cloned = row.clone();
                cloned.insert(field.clone(), val.clone());
                next.push(cloned);
            }
        }
        rows = next;
    }
    Some(rows)
}

#[allow(
    clippy::too_many_arguments,
    reason = "synchronous rule literal write verification needs owner artifact, rule, catalog, and core laws"
)]
pub(super) fn check_rule_literal_writes(
    owner_artifact: &ArtifactEnvelope,
    action_id: &str,
    rule_artifact: &ArtifactEnvelope,
    catalog: &EffectiveCatalog,
    laws: &InForce<'_, '_>,
    findings: &mut Vec<Diagnostic>,
    decided: &mut Decided,
) {
    let writes = extract_literal_fact_writes(rule_artifact);
    if writes.is_empty() {
        return;
    }
    let mut work = WORK_BUDGET;
    for write in &writes {
        let Some(object_type) = write.object_type.as_deref() else {
            continue;
        };
        let Some(Ok(effective)) = catalog.object_type_named(object_type) else {
            continue;
        };
        if !effective
            .interfaces
            .iter()
            .any(|iface| laws.protected.name(iface.as_str()))
            && !laws.protected.name(object_type)
        {
            continue;
        }
        let rules = laws.rules(effective, catalog);
        if rules.is_empty() {
            continue;
        }
        let Some((op_label, state_map)) = literal_write_state(write, effective) else {
            continue;
        };
        for rule in rules.iter() {
            let Some(needed) = rule_single_hop_fields(rule) else {
                continue;
            };
            if !needed.iter().all(|f| state_map.contains_key(f)) {
                continue;
            }
            let result = evaluate_core_rule(rule, &state_map, &mut work);
            let pair = format!("rule:{}", write.pointer);
            let outcome = Outcome::of_eval(result);
            decided.record(&rule_artifact.artifact_id, &pair, &rule.id, outcome);
            match result {
                Ok(true) => {}
                Ok(false) => {
                    let state_assignment = state_map
                        .iter()
                        .filter(|(k, _)| needed.contains(*k))
                        .map(|(k, v)| (k.clone(), expr_value_to_string(v)))
                        .collect();
                    let detail = format!(
                        "synchronous rule {:?} emits literal {op_label} on {:?} violating core law {:?}",
                        rule_artifact.artifact_id, object_type, rule.id
                    );
                    let trace = vec![format!(
                        "rule {} ({op_label}) -> {}",
                        rule_artifact.artifact_id, object_type
                    )];
                    findings.push(finding(
                        codes::PRESERVATION_VIOLATED,
                        owner_artifact,
                        &write.pointer,
                        detail.clone(),
                        Some(DiagnosticWitness::core_law_violation(
                            Vec::new(),
                            action_id,
                            rule_artifact.artifact_id.as_str(),
                            object_type,
                            rule.id.as_str(),
                            state_assignment,
                            BTreeMap::new(),
                            trace,
                            detail,
                        )),
                    ));
                }
                Err(EvalStop::Other) => {
                    findings.push(finding(
                        codes::PRESERVATION_UNKNOWN,
                        owner_artifact,
                        &write.pointer,
                        format!(
                            "synchronous rule {:?} literal {op_label} on {:?} could not be statically evaluated against core law {:?}",
                            rule_artifact.artifact_id, object_type, rule.id
                        ),
                        None,
                    ));
                }
                Err(EvalStop::Budget) => {
                    findings.push(budget_unknown_finding(owner_artifact, action_id, &rule.id));
                    break;
                }
            }
        }
    }
}

fn literal_write_state(
    write: &LiteralFactWrite,
    effective: &EffectiveObjectType,
) -> Option<(&'static str, BTreeMap<String, Value>)> {
    let mut state_map: BTreeMap<String, Value> = BTreeMap::new();
    let op_label = match write.op {
        Some(FactChangeOp::Create) => {
            for prop in &effective.properties {
                if let Ok(Some(default_val)) = prop.default_value()
                    && let Some(expr_val) = serde_value_to_expr(default_val)
                {
                    state_map.insert(prop.id.as_str().to_owned(), expr_val);
                }
            }
            for (k, v) in &write.values {
                if let Ok(expr_val) = Value::try_from(v) {
                    state_map.insert(k.clone(), expr_val);
                }
            }
            "create"
        }
        Some(FactChangeOp::Set) => {
            if let Some((prop, val)) = &write.assignment
                && let Ok(expr_val) = Value::try_from(val)
            {
                state_map.insert(prop.clone(), expr_val);
            }
            "set"
        }
        Some(FactChangeOp::Patch) | None => {
            for (k, v) in &write.patch {
                if let Ok(expr_val) = Value::try_from(v) {
                    state_map.insert(k.clone(), expr_val);
                }
            }
            if let Some((prop, val)) = &write.assignment
                && let Ok(expr_val) = Value::try_from(val)
            {
                state_map.insert(prop.clone(), expr_val);
            }
            "patch"
        }
        Some(FactChangeOp::Transition | FactChangeOp::Delete) => return None,
    };
    (!state_map.is_empty()).then_some((op_label, state_map))
}
