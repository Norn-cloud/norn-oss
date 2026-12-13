//! The synchronous `decide(slice, event) -> { facts, commands, timers }`
//! evaluation over admitted typed Core decision graphs.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::rc::Rc;
use std::sync::Arc;

use crate::temporal::TzdbBundle;
use crate::{EvaluationBudget, Value};
use norn_ir::{DecisionOutput, FactChange, LinkChange, RuleRoot, RuntimeObject, RuntimeValue};

use super::admit::ENGINE_MAX_DEPTH;
use super::convert::{normalize_value, value_to_runtime};
use super::core_eval::{BudgetExhausted, CoreEvalError, DecisionMeter};
use super::engine::{EvaluationError, StrictErrorSite, StrictEvaluationError};
use super::schema::Schema;
use super::{AdmissionError, AdmittedDecision, DecisionBinding, DecisionError, StrictSite};

impl AdmittedDecision {
    /// Loads `root` with the sub-decisions it reaches under the operational
    /// default tzdb bundle (`2025b`). `sub_decisions` is keyed by the
    /// `decisionNode` key (the sub-decision rule's artifact id) and must be
    /// exactly the reachable closure.
    ///
    /// # Errors
    ///
    /// An [`AdmissionError`] when any admission check fails.
    pub fn admit(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
    ) -> Result<Self, AdmissionError> {
        Self::admit_in(root, sub_decisions, binding, TzdbBundle::default_bundle())
    }

    /// [`Self::admit`] against an explicit versioned [`TzdbBundle`].
    ///
    /// # Errors
    ///
    /// An [`AdmissionError`] when any admission check fails.
    pub fn admit_in(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
        tzdb: &TzdbBundle,
    ) -> Result<Self, AdmissionError> {
        Self::admit_with_defaults_in(root, sub_decisions, binding, None, tzdb)
    }

    /// [`Self::admit`], with the rule's `defaults` member as exact runtime
    /// values parsed from the artifact's source text.
    ///
    /// # Errors
    ///
    /// As [`Self::admit`]; [`AdmissionError::InvalidDefault`] when a numeric
    /// default has no exact source value, or the exact value is not the
    /// decoded one.
    pub fn admit_with_defaults(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
        exact_defaults: Option<&RuntimeObject>,
    ) -> Result<Self, AdmissionError> {
        Self::admit_with_defaults_in(
            root,
            sub_decisions,
            binding,
            exact_defaults,
            TzdbBundle::default_bundle(),
        )
    }

    /// SHA-256 digest of the [`TzdbBundle`] this decision was admitted under.
    #[must_use]
    pub fn tzdb_sha256(&self) -> &str {
        &self.tzdb_sha256
    }
}

/// A decision slice validated against one decision's input schema
/// ([`AdmittedDecision::validate_slice`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedSlice {
    pub(crate) rule_id: String,
    pub(crate) schema: Arc<Schema>,
    pub(crate) value: Value,
}

impl ValidatedSlice {
    /// The slice.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }
}

/// A triggering event validated against one decision's input schema
/// ([`AdmittedDecision::type_event`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedEvent {
    pub(crate) rule_id: String,
    pub(crate) schema: Arc<Schema>,
    pub(crate) value: Value,
    /// PRINCIPAL-INPUT-1: the host-resolved principal inputs and the schema
    /// they were validated against, once bound
    /// ([`AdmittedDecision::bind_principal`]).
    pub(crate) principal: Option<(Arc<Schema>, Value)>,
}

impl TypedEvent {
    /// The event.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }
}

/// One successful evaluation: the decision's candidate effects as the
/// canonical [`DecisionOutput`] (fact changes, command records, timer records,
/// in emitted order, validated against the declared output schema), and the
/// operation units it used. Committing the output (atomically, with lifecycle
/// checks) is the kernel's `commit_decision`.
///
/// `units_used` is deterministic (it depends only on the decision and its
/// input) and reported for accounting; it is not part of the canonical
/// decision result. `matched_rows` are the decision-table rows that matched
/// (only from [`evaluate_explained`]; empty from [`evaluate`]), in node
/// execution order; they are deterministic.
#[derive(Clone, Debug, PartialEq)]
pub struct Evaluated {
    /// The decision's output.
    pub output: DecisionOutput,
    /// Operation units the evaluation used.
    pub units_used: u64,
    /// The decision-table rows that matched, in node execution order.
    pub matched_rows: Vec<MatchedRow>,
}

/// One decision-table row that matched during an evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedRow {
    /// The table node's id.
    pub node_id: String,
    /// The table node's name.
    pub node_name: String,
    /// The row's 0-based position in the table.
    pub index: u64,
    /// The row's `_id`, when it has one.
    pub row_id: Option<String>,
}

/// Evaluates `decision` on `slice` and `event` within `budget`.
///
/// Synchronous, deterministic, and sans-IO, with a fresh fuel meter of
/// `budget` units shared by the whole sub-decision and ordered-fold closure.
/// Any failure returns no effects at all.
///
/// # Errors
///
/// A [`DecisionError`]: input validated for another decision, a strict
/// table/switch error, budget exhaustion, an engine failure, or output that
/// violates the declared output schema.
pub fn evaluate(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
) -> Result<Evaluated, DecisionError> {
    evaluate_in(decision, slice, event, budget, TzdbBundle::default_bundle())
}

/// [`evaluate`] against an explicit versioned [`TzdbBundle`].
///
/// The bundle digest must match the bundle the decision was admitted under.
///
/// # Errors
///
/// As [`evaluate`], or [`DecisionError::TzdbMismatch`] when `tzdb` differs from
/// `decision.tzdb_sha256()`.
pub fn evaluate_in(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
    tzdb: &TzdbBundle,
) -> Result<Evaluated, DecisionError> {
    evaluate_with(decision, slice, event, budget, false, tzdb, &mut |_| Ok(()))
}

/// [`evaluate`] that also reports the decision-table rows that matched
/// ([`Evaluated::matched_rows`]), for explanation. The output and the
/// operation units used are the same.
///
/// # Errors
///
/// As [`evaluate`].
pub fn evaluate_explained(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
) -> Result<Evaluated, DecisionError> {
    evaluate_explained_in(decision, slice, event, budget, TzdbBundle::default_bundle())
}

/// [`evaluate_explained`] against an explicit versioned [`TzdbBundle`].
///
/// # Errors
///
/// As [`evaluate_in`].
pub fn evaluate_explained_in(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
    tzdb: &TzdbBundle,
) -> Result<Evaluated, DecisionError> {
    evaluate_with(decision, slice, event, budget, true, tzdb, &mut |_| Ok(()))
}

/// Evaluate with explanations and a host's effective fact-contract check.
/// The check sees each exact fact record after output-schema validation and
/// before patch lowering. A failed check returns no effects.
///
/// # Errors
///
/// As [`evaluate_explained`], or [`DecisionError::FactContract`] when the
/// host refuses a fact against its effective stored-property contracts.
pub fn evaluate_explained_with_fact_check(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
    check_fact: impl FnMut(&RuntimeValue) -> Result<(), String>,
) -> Result<Evaluated, DecisionError> {
    evaluate_explained_with_fact_check_in(
        decision,
        slice,
        event,
        budget,
        TzdbBundle::default_bundle(),
        check_fact,
    )
}

/// [`evaluate_explained_with_fact_check`] against an explicit versioned
/// [`TzdbBundle`].
///
/// # Errors
///
/// As [`evaluate_explained_with_fact_check`], or [`DecisionError::TzdbMismatch`].
pub fn evaluate_explained_with_fact_check_in(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
    tzdb: &TzdbBundle,
    mut check_fact: impl FnMut(&RuntimeValue) -> Result<(), String>,
) -> Result<Evaluated, DecisionError> {
    evaluate_with(decision, slice, event, budget, true, tzdb, &mut check_fact)
}

fn evaluate_with(
    decision: &AdmittedDecision,
    slice: &ValidatedSlice,
    event: &TypedEvent,
    budget: EvaluationBudget,
    trace: bool,
    tzdb: &TzdbBundle,
    check_fact: &mut dyn FnMut(&RuntimeValue) -> Result<(), String>,
) -> Result<Evaluated, DecisionError> {
    if !decision.accepts(slice, event) {
        let validated_for = if slice.rule_id == decision.rule_id() {
            event.rule_id.clone()
        } else {
            slice.rule_id.clone()
        };
        return Err(DecisionError::InputBinding {
            decision: decision.rule_id().to_owned(),
            validated_for,
        });
    }
    if decision.tzdb_sha256() != tzdb.sha256() {
        return Err(DecisionError::TzdbMismatch {
            decision: decision.rule_id().to_owned(),
            admitted: decision.tzdb_sha256().to_owned(),
            evaluated: tzdb.sha256().to_owned(),
        });
    }
    if decision.principal_contract().is_some() != event.principal.is_some() {
        return Err(DecisionError::PrincipalInputUnavailable {
            decision: decision.rule_id().to_owned(),
        });
    }
    let event_val = normalize_value(&event.value)?;
    let principal_val = event
        .principal
        .as_ref()
        .map(|(_, principal)| normalize_value(principal))
        .transpose()?;
    let slice_val = normalize_value(&slice.value)?;
    let mut members = BTreeMap::new();
    members.insert("event".to_owned(), event_val);
    if let Some(principal_val) = principal_val {
        members.insert(
            norn_ir::rule::DECIDE_PRINCIPAL_MEMBER.to_owned(),
            principal_val,
        );
    }
    members.insert("slice".to_owned(), slice_val);
    let input = Value::Object(members);
    let meter = DecisionMeter::new(budget.units());
    let rows = trace.then(|| Rc::new(RefCell::new(Vec::new())));
    let outcome =
        decision
            .decision()
            .evaluate(&input, meter.clone(), ENGINE_MAX_DEPTH, rows.clone(), tzdb);
    if let Some(exhausted) = meter.exhausted() {
        return Err(DecisionError::BudgetExhausted {
            limit: exhausted.limit,
            used: exhausted.used,
        });
    }
    let result = outcome.map_err(|error| map_engine_error(&error))?;
    let mut evaluated = output(decision, result, meter.used(), check_fact)?;
    evaluated.matched_rows = rows.map_or_else(Vec::new, |rows| rows.take());
    Ok(evaluated)
}

/// Applies output defaults, validates against the output schema, and splits
/// the record into its effect lists.
fn output(
    decision: &AdmittedDecision,
    result: Value,
    units_used: u64,
    check_fact: &mut dyn FnMut(&RuntimeValue) -> Result<(), String>,
) -> Result<Evaluated, DecisionError> {
    let Value::Object(mut members) = result else {
        return Err(DecisionError::OutputSchema {
            path: "output".to_owned(),
            reason: "the decision output must be a record".to_owned(),
        });
    };
    for (member, default) in decision.defaults() {
        members
            .entry(member.clone())
            .or_insert_with(|| default.clone());
    }
    let record = Value::Object(members);
    decision
        .output_schema()
        .check(&record, "output")
        .map_err(|violation| DecisionError::OutputSchema {
            path: violation.path,
            reason: violation.reason,
        })?;
    let Value::Object(mut members) = record else {
        return Err(DecisionError::OutputSchema {
            path: "output".to_owned(),
            reason: "the decision output must be a record".to_owned(),
        });
    };
    let mut list = |name: &str| match members.remove(name) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let (facts, links, commands, timers) = (
        list("facts"),
        list("links"),
        list("commands"),
        list("timers"),
    );
    let mut changes = Vec::with_capacity(facts.len());
    for (index, fact) in facts.iter().enumerate() {
        changes.extend(fact_changes(fact, index, check_fact)?);
    }
    let mut link_changes = Vec::with_capacity(links.len());
    for (index, link) in links.iter().enumerate() {
        link_changes.push(decode_link_change(link, index)?);
    }
    let output = DecisionOutput {
        facts: changes,
        links: link_changes,
        commands: records(&commands, "commands")?,
        timers: records(&timers, "timers")?,
    };
    Ok(Evaluated {
        output,
        units_used,
        matched_rows: Vec::new(),
    })
}

/// One validated link item decoded as a canonical [`LinkChange`].
fn decode_link_change(link: &Value, index: usize) -> Result<LinkChange, DecisionError> {
    let path = format!("output.links[{index}]");
    let record = value_to_runtime(link)?;
    LinkChange::from_runtime(&record).map_err(|reason| DecisionError::OutputSchema {
        path,
        reason: format!("not a canonical link change: {reason}"),
    })
}

/// A validated fact item as canonical [`FactChange`]s, exactly: one, or one
/// `set` per property of a `patch` ([`lower_fact_record`]).
fn fact_changes(
    fact: &Value,
    index: usize,
    check_fact: &mut dyn FnMut(&RuntimeValue) -> Result<(), String>,
) -> Result<Vec<FactChange>, DecisionError> {
    let path = format!("output.facts[{index}]");
    let record = value_to_runtime(fact)?;
    check_fact(&record).map_err(|reason| DecisionError::FactContract {
        path: path.clone(),
        reason,
    })?;
    lower_fact_record(&record).map_err(|error| DecisionError::OutputSchema {
        path,
        reason: format!("not a canonical fact change: {error}"),
    })
}

/// Validated command or timer item records as exact runtime records.
fn records(items: &[Value], member: &str) -> Result<Vec<RuntimeObject>, DecisionError> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let path = format!("output.{member}[{index}]");
            match value_to_runtime(item)? {
                RuntimeValue::Object(record) => Ok(record),
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_) => Err(DecisionError::OutputSchema {
                    path,
                    reason: "must be a record".to_owned(),
                }),
            }
        })
        .collect()
}

/// Maps an engine error to a Norn error. A strict error is found anywhere in
/// the source chain (a sub-decision's error is the decision node's source).
fn map_engine_error(error: &EvaluationError) -> DecisionError {
    let node_id = match error {
        EvaluationError::Node { node_id, .. } => node_id.to_string(),
        EvaluationError::DepthLimitExceeded
        | EvaluationError::InvalidGraph(_)
        | EvaluationError::BudgetExhausted(_) => String::new(),
    };
    let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(current) = cause {
        if let Some(strict) = current.downcast_ref::<StrictEvaluationError>() {
            return DecisionError::Strict {
                site: match strict.site {
                    StrictErrorSite::DecisionTableInput => StrictSite::DecisionTableInput,
                    StrictErrorSite::DecisionTableOutput => StrictSite::DecisionTableOutput,
                    StrictErrorSite::SwitchCondition => StrictSite::SwitchCondition,
                },
                node_id,
                id: strict.id.to_string(),
                expression: strict.expression.to_string(),
                message: strict.message.clone(),
            };
        }
        if let Some(EvaluationError::DepthLimitExceeded) = current.downcast_ref::<EvaluationError>()
        {
            return DecisionError::DepthLimitExceeded;
        }
        if let Some(EvaluationError::BudgetExhausted(exhausted)) =
            current.downcast_ref::<EvaluationError>()
        {
            return DecisionError::BudgetExhausted {
                limit: exhausted.limit,
                used: exhausted.used,
            };
        }
        if let Some(exhausted) = current.downcast_ref::<BudgetExhausted>() {
            return DecisionError::BudgetExhausted {
                limit: exhausted.limit,
                used: exhausted.used,
            };
        }
        if let Some(core_error) = current.downcast_ref::<CoreEvalError>() {
            match core_error {
                CoreEvalError::Budget(exhausted) => {
                    return DecisionError::BudgetExhausted {
                        limit: exhausted.limit,
                        used: exhausted.used,
                    };
                }
                CoreEvalError::UnsupportedValue { type_name } => {
                    return DecisionError::UnsupportedValue {
                        type_name: type_name.clone(),
                    };
                }
                CoreEvalError::Decision(decision_error) => return decision_error.clone(),
                CoreEvalError::Contract(_) => {}
            }
        }
        cause = current.source();
    }
    DecisionError::Engine {
        node_id,
        message: error.to_string(),
    }
}

/// The members of a `patch` record.
const PATCH_MEMBERS: [&str; 4] = ["op", "objectType", "key", "patch"];

/// The canonical fact changes one decide-output `facts` record stands for:
/// a `patch` record lowers to one [`FactChange::Set`] per property
/// of its `patch` record, in property-id order; any other record decodes as
/// one [`FactChange`].
///
/// # Errors
///
/// The record is not a fact change: an unknown op, a member its op does not
/// carry, a missing or mistyped member, or an empty patch.
pub fn lower_fact_record(record: &RuntimeValue) -> Result<Vec<FactChange>, String> {
    let Some(object) = record.as_object() else {
        return Err("a fact change is a record".to_owned());
    };
    if object.get("op").and_then(RuntimeValue::as_str)
        != Some(norn_ir::FactChangeOp::Patch.as_str())
    {
        return norn_ir::runtime::decode::<FactChange>(record).map(|change| vec![change]);
    }
    if let Some(member) = object
        .keys()
        .find(|member| !PATCH_MEMBERS.contains(&member.as_str()))
    {
        return Err(format!("a patch carries {PATCH_MEMBERS:?}, not {member:?}"));
    }
    let text = |name: &str| {
        object
            .get(name)
            .and_then(RuntimeValue::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("a patch's {name} is a string"))
    };
    let object_type = norn_ir::ObjectTypeName(text("objectType")?);
    let key = text("key")?;
    let Some(RuntimeValue::Object(patch)) = object.get("patch") else {
        return Err("a patch's patch is a record of property values".to_owned());
    };
    if patch.is_empty() {
        return Err("a patch sets at least one property".to_owned());
    }
    Ok(patch
        .iter()
        .map(|(property, value)| FactChange::Set {
            object_type: object_type.clone(),
            key: key.clone(),
            property: norn_ir::PropertyId(property.clone()),
            value: value.clone(),
        })
        .collect())
}
