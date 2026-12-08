//! Metered governing-law evaluation over subject values, linked targets, and
//! §8.1 `unless` exception trees.

use super::plan::SubjectLaw;
use super::{
    AppliedLawException, BoundInvariantFailure, LawEvaluationError, LawEvaluationReport, LinkRead,
    LinkTargets, bind_invariant_failure, decode, expr_object, law_failure, law_operands, pin,
    supported,
};
use crate::{FactKey, TypeCatalog, cell_host::JsonObject};
use norn_checker::parameter::{ParameterCandidate, ParameterContext, resolve_parameter};
use norn_expr::{TurnFuel, Value};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DataQualityOutcome, LawEffectiveAt, LawIR, LawModality,
    LawResponse, SettingRoot, SettingValue, SettingValueType,
};
use serde::{Deserialize, de::IntoDeserializer};

/// The link reads one law evaluation bound: each read's pin, the values of
/// every to-one target and inverse-role source, by link or role, and the
/// member of `self` each read is bound to, in read order.
#[derive(Default)]
struct BoundLinks {
    pinned: std::collections::BTreeMap<String, norn_ir::FactRef>,
    targets: std::collections::BTreeMap<String, JsonObject>,
    sources: std::collections::BTreeMap<String, Vec<JsonObject>>,
    members: Vec<(String, Value)>,
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: read each link a law reads as the member of
/// `self` it is bound to: a to-one target (or `null`), a to-many forward link's
/// targets, or an inverse role's sources as a list ordered by key, each pinned
/// at the version read.
fn bind_links(
    key: &FactKey,
    reads: &[LinkRead],
    links: &mut dyn LinkTargets,
) -> Result<BoundLinks, LawEvaluationError> {
    let mut bound = BoundLinks::default();
    let mut collections = std::collections::BTreeMap::<String, Vec<super::LinkedTarget>>::new();
    for read in reads {
        match read {
            LinkRead::Forward(link) => {
                let value = match links.target(link)? {
                    Some(target) => {
                        bound.targets.insert(link.clone(), target.values.clone());
                        bound.pinned.insert(
                            link.clone(),
                            norn_ir::FactRef::new(
                                target.key.object_type.as_str(),
                                target.key.key.clone(),
                                target.version,
                            ),
                        );
                        expr_object(&target.values)?
                    }
                    None => Value::Null,
                };
                bound.members.push((link.clone(), value));
            }
            LinkRead::ForwardMany(link) => {
                let found = links.targets(link)?;
                collections.entry(link.clone()).or_default().extend(found);
            }
            LinkRead::Inverse { role, source, link } => {
                let found = links.sources(role, source, link)?;
                collections.entry(role.clone()).or_default().extend(found);
            }
        }
    }
    for (role, mut found) in collections {
        found.sort_by(|left, right| {
            left.key.key.cmp(&right.key.key).then_with(|| {
                left.key
                    .object_type
                    .as_str()
                    .cmp(right.key.object_type.as_str())
            })
        });
        found.dedup_by(|left, right| left.key == right.key);
        if found.len() > crate::commit_check::MAX_LINK_LAW_SUBJECTS {
            return Err(LawEvaluationError::LinkFanOutExceeded {
                target: format!("{}/{}", key.object_type.as_str(), key.key),
                limit: crate::commit_check::MAX_LINK_LAW_SUBJECTS,
            });
        }
        let mut items = Vec::with_capacity(found.len());
        let mut rows = Vec::with_capacity(found.len());
        for item in found {
            let ty = item.key.object_type.as_str();
            let pin_key = format!("{role}/{}:{ty}/{}", ty.len(), item.key.key);
            bound.pinned.insert(
                pin_key,
                norn_ir::FactRef::new(ty, item.key.key.clone(), item.version),
            );
            items.push(expr_object(&item.values)?);
            rows.push(item.values);
        }
        bound.sources.insert(role.clone(), rows);
        bound.members.push((role, Value::Array(items)));
    }
    Ok(bound)
}

struct EvalSubject<'a> {
    catalog: &'a TypeCatalog<'a>,
    key: &'a FactKey,
    values: &'a JsonObject,
}

/// A member of `self` a law's link read replaced, and what it replaced.
type Displaced = Vec<(String, Option<Value>)>;

/// The object `self` is bound to in the subject's expression context.
fn self_object(
    context: &mut Value,
) -> Result<&mut std::collections::BTreeMap<String, Value>, LawEvaluationError> {
    if let Value::Object(root) = context
        && let Some(Value::Object(object)) = root.get_mut("self")
    {
        return Ok(object);
    }
    Err(LawEvaluationError::Invalid("subject values".into()))
}

/// Bind a law's link reads as members of `self`, in read order (a later read
/// of the same name wins), keeping what each replaced.
fn bind_members(
    context: &mut Value,
    members: Vec<(String, Value)>,
) -> Result<Displaced, LawEvaluationError> {
    let mut displaced = Vec::with_capacity(members.len());
    if members.is_empty() {
        return Ok(displaced);
    }
    let object = self_object(context)?;
    for (name, value) in members {
        let prior = object.insert(name.clone(), value);
        displaced.push((name, prior));
    }
    Ok(displaced)
}

/// Undo [`bind_members`], newest first, so the next law sees the subject's
/// own values again.
fn release_members(context: &mut Value, displaced: Displaced) -> Result<(), LawEvaluationError> {
    if displaced.is_empty() {
        return Ok(());
    }
    let object = self_object(context)?;
    for (name, prior) in displaced.into_iter().rev() {
        if let Some(value) = prior {
            object.insert(name, value);
        } else {
            object.remove(&name);
        }
    }
    Ok(())
}

pub(super) fn evaluate_linked_with_audit(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    links: &mut dyn LinkTargets,
    remaining: &mut TurnFuel,
) -> Result<LawEvaluationReport, LawEvaluationError> {
    if catalog.law_artifacts.is_empty() {
        return Ok(LawEvaluationReport::default());
    }
    let laws = catalog.subject_laws(&key.object_type)?;
    if laws.is_empty() {
        return Ok(LawEvaluationReport::default());
    }
    let mut context = Value::object([("self", expr_object(values)?)]);
    let eval = EvalSubject {
        catalog,
        key,
        values,
    };
    let mut report = LawEvaluationReport::default();
    for entry in laws.iter() {
        evaluate_one_law(&eval, entry, &mut context, links, remaining, &mut report)?;
    }
    Ok(report)
}

/// One governing law of the subject: its plan entry, artifact and decoded
/// declaration.
struct Governed<'a> {
    entry: &'a SubjectLaw,
    artifact: &'a ArtifactEnvelope,
    law: &'a LawIR,
}

fn evaluate_one_law(
    eval: &EvalSubject<'_>,
    entry: &SubjectLaw,
    context: &mut Value,
    links: &mut dyn LinkTargets,
    remaining: &mut TurnFuel,
    report: &mut LawEvaluationReport,
) -> Result<(), LawEvaluationError> {
    let artifact = eval.catalog.law_artifact(entry.position())?;
    let law = decode(eval.catalog, artifact)?;
    if !supported(law) {
        return Err(LawEvaluationError::Unsupported(law.id.clone()));
    }
    if !law.exceptions.is_empty() {
        norn_checker::law_exceptions::check_tree(&law.id, &law.exceptions).map_err(|refusal| {
            LawEvaluationError::Invalid(format!("{}: {}", law.id, refusal.code()))
        })?;
    }
    let reads = entry.link_reads(eval.catalog, &eval.key.object_type, law)?;
    if !reads.is_empty() && links.defers() {
        return Ok(());
    }
    let settings_bound = if law.settings.is_empty() {
        None
    } else {
        Some(resolve_law_settings(eval, artifact, law)?)
    };
    let mut bound = bind_links(eval.key, &reads, links)?;
    let displaced = bind_members(context, std::mem::take(&mut bound.members))?;
    let has_settings = if let Some(settings_value) = settings_bound {
        if let Value::Object(root) = context {
            root.insert("settings".to_owned(), settings_value);
            true
        } else {
            false
        }
    } else {
        false
    };
    let governed = Governed {
        entry,
        artifact,
        law,
    };
    let evaluated = evaluate_bound(eval, &governed, context, bound, remaining, report);
    if has_settings && let Value::Object(root) = context {
        root.remove("settings");
    }
    release_members(context, displaced)?;
    evaluated
}

fn resolve_law_settings(
    eval: &EvalSubject<'_>,
    artifact: &ArtifactEnvelope,
    law: &LawIR,
) -> Result<Value, LawEvaluationError> {
    let mut decoded_settings = Vec::with_capacity(eval.catalog.setting_artifacts.len());
    for env in eval.catalog.setting_artifacts {
        if env.kind() != ArtifactKind::Setting {
            continue;
        }
        let decoded: SettingRoot = SettingRoot::deserialize(
            env.payload.to_json_value().into_deserializer(),
        )
        .map_err(|error: serde::de::value::Error| {
            LawEvaluationError::Invalid(format!(
                "{}: retained setting {} is malformed: {error}",
                law.id, env.artifact_id
            ))
        })?;
        decoded_settings.push((decoded, &env.scope));
    }
    let candidates: Vec<ParameterCandidate<'_>> = decoded_settings
        .iter()
        .map(|(setting, scope)| ParameterCandidate {
            setting,
            scope,
            revision: 1,
        })
        .collect();
    let mut bound = std::collections::BTreeMap::new();
    for binding in &law.settings {
        let LawEffectiveAt::Property { property } = &binding.effective_at;
        let raw_effective = if let Some(norn_ir::RuntimeValue::String(text)) =
            eval.values.get(property)
            && !text.trim().is_empty()
        {
            text.trim()
        } else {
            return Err(LawEvaluationError::Invalid(format!(
                "{}: setting '{}' effectiveAt property '{}' is missing or not a date/timestamp",
                law.id, binding.alias, property
            )));
        };
        let normalized_effective = if raw_effective.len() == 10 && !raw_effective.contains('T') {
            format!("{raw_effective}T00:00:00Z")
        } else {
            raw_effective.to_owned()
        };
        let param_ctx = ParameterContext {
            key: &binding.setting_key,
            scope: &artifact.scope,
            precedence: &binding.precedence,
            effective_at: &normalized_effective,
            revision: 1,
        };
        let winner = resolve_parameter(&candidates, &param_ctx, None).map_err(|error| {
            LawEvaluationError::Invalid(format!(
                "{}: setting '{}' ('{}' at '{}') failed to resolve: {error:?}",
                law.id, binding.alias, binding.setting_key, normalized_effective
            ))
        })?;
        let matches_type = matches!(
            (binding.value_type, &winner.setting.value),
            (SettingValueType::Text, SettingValue::Text(_))
                | (SettingValueType::Number, SettingValue::Number(_))
                | (SettingValueType::Boolean, SettingValue::Boolean(_))
                | (SettingValueType::Json, SettingValue::Json(_))
        );
        if !matches_type {
            return Err(LawEvaluationError::Invalid(format!(
                "{}: setting '{}' resolved with mismatched value type",
                law.id, binding.alias
            )));
        }
        let runtime_value = winner.setting.value.runtime_value().map_err(|error| {
            LawEvaluationError::Invalid(format!(
                "{}: setting '{}' value failed to decode: {error}",
                law.id, binding.alias
            ))
        })?;
        let expr_val = crate::decision_commit::expr_value(&runtime_value).map_err(|error| {
            LawEvaluationError::Invalid(format!(
                "{}: setting '{}' value could not be bound: {error}",
                law.id, binding.alias
            ))
        })?;
        bound.insert(binding.alias.clone(), expr_val);
    }
    Ok(Value::Object(bound))
}

fn evaluate_bound(
    eval: &EvalSubject<'_>,
    governed: &Governed<'_>,
    context: &Value,
    bound: BoundLinks,
    remaining: &mut TurnFuel,
    report: &mut LawEvaluationReport,
) -> Result<(), LawEvaluationError> {
    let (artifact, law) = (governed.artifact, governed.law);
    let invariant_id = governed
        .entry
        .invariant_id(eval.catalog, &eval.key.object_type, law)?;
    let mut invariant_failure = None;
    let activation = match &law.condition {
        Some(expr) => boolean(eval.catalog, expr.as_str(), context, remaining)?,
        None => Ok(true),
    };
    let result = match activation {
        Ok(false) => return Ok(()),
        Err(outcome) => Err(outcome),
        Ok(true) => match exception_lifts(eval.catalog, law, context, remaining)? {
            Ok(Some(applied_exception_ids)) => {
                report.applied_exceptions.push(AppliedLawException {
                    rule_ref: pin(artifact, law)?,
                    applied_exception_ids,
                });
                return Ok(());
            }
            Err(outcome) => Err(outcome),
            Ok(None) => evaluate_response(
                eval,
                law,
                context,
                invariant_id,
                remaining,
                &mut invariant_failure,
            )?,
        },
    };
    if let Some(observer) = eval.catalog.observer {
        use crate::action_commit::trace::{LawOutcome, LawTrace};
        observer.law(LawTrace {
            law_id: law.id.clone(),
            on_type: law.subject.clone(),
            outcome: if result.is_ok() {
                LawOutcome::Held
            } else {
                LawOutcome::Violated
            },
        });
    }
    if let Err(outcome) = result {
        let mut failure = law_failure(artifact, law, outcome, invariant_failure)?;
        failure.values = law_operands(law, eval.values, &bound.targets, &bound.sources);
        failure.links = bound.pinned;
        report.failures.push(failure);
    }
    Ok(())
}

fn evaluate_response(
    eval: &EvalSubject<'_>,
    law: &LawIR,
    context: &Value,
    invariant_id: Option<&str>,
    remaining: &mut TurnFuel,
    invariant_failure: &mut Option<Box<BoundInvariantFailure>>,
) -> Result<Result<(), DataQualityOutcome>, LawEvaluationError> {
    match &law.response {
        LawResponse::Predicate { expression } => {
            Ok(
                boolean(eval.catalog, expression.as_str(), context, remaining)?.and_then(|value| {
                    if value == matches!(law.modality, LawModality::Always {}) {
                        Ok(())
                    } else {
                        Err(DataQualityOutcome::NotSatisfied)
                    }
                }),
            )
        }
        LawResponse::Invariant { .. } => {
            let id = invariant_id.ok_or_else(|| LawEvaluationError::Invalid(law.id.clone()))?;
            let failures = crate::commit_check::evaluate_named_invariant(
                eval.catalog,
                eval.key,
                eval.values,
                remaining,
                id,
            )
            .map_err(|error| match error {
                crate::commit_check::InvariantEvaluationError::BudgetExceeded => {
                    LawEvaluationError::BudgetExceeded
                }
                other @ (crate::commit_check::InvariantEvaluationError::InvalidEffectiveValues(
                    _,
                )
                | crate::commit_check::InvariantEvaluationError::MissingInterface(_)) => {
                    LawEvaluationError::Invalid(format!("{other:?}"))
                }
            })?;
            if let Some(failure) = failures.into_iter().next() {
                let outcome = failure.outcome.clone();
                *invariant_failure = Some(bind_invariant_failure(eval.catalog, failure)?);
                Ok(Err(outcome))
            } else {
                Ok(Ok(()))
            }
        }
        LawResponse::Action { .. }
        | LawResponse::Transition { .. }
        | LawResponse::TranslationPreserves { .. } => {
            Err(LawEvaluationError::Unsupported(law.id.clone()))
        }
    }
}

/// Evaluate an admitted exception tree under `remaining` fuel and fold it with
/// `norn_checker::law_exceptions::fold`; evaluation errors fail closed.
/// Returns `Ok(Some(applied_ids))` (sorted) when the law is lifted, or
/// `Ok(None)` when no exception lifts it.
fn exception_lifts(
    catalog: &TypeCatalog<'_>,
    law: &LawIR,
    context: &Value,
    remaining: &mut TurnFuel,
) -> Result<Result<Option<Vec<String>>, DataQualityOutcome>, LawEvaluationError> {
    if law.exceptions.is_empty() {
        return Ok(Ok(None));
    }
    let mut matched = Vec::with_capacity(law.exceptions.len());
    for exception in &law.exceptions {
        match boolean(catalog, exception.condition.as_str(), context, remaining)? {
            Ok(value) => matched.push(value),
            Err(outcome) => return Ok(Err(outcome)),
        }
    }
    let (lifted, applied) = norn_checker::law_exceptions::fold(&law.id, &law.exceptions, &matched);
    if lifted {
        Ok(Ok(Some(applied.into_iter().map(str::to_owned).collect())))
    } else {
        Ok(Ok(None))
    }
}

fn boolean(
    catalog: &TypeCatalog<'_>,
    text: &str,
    context: &Value,
    remaining: &mut TurnFuel,
) -> Result<Result<bool, DataQualityOutcome>, LawEvaluationError> {
    if remaining.charge(1).is_err() {
        return Err(LawEvaluationError::BudgetExceeded);
    }
    let expression = match catalog.compiled_expression(text) {
        Ok(expr) => expr,
        Err(reason) => {
            return Ok(Err(DataQualityOutcome::EvaluationFailed { reason }));
        }
    };
    let attempt = remaining.spend(|budget| expression.evaluate_metered(context, budget));
    Ok(match attempt.result {
        Err(norn_expr::ExprError::BudgetExhausted { .. }) => {
            return Err(LawEvaluationError::BudgetExceeded);
        }
        Err(e) => Err(DataQualityOutcome::EvaluationFailed {
            reason: e.to_string(),
        }),
        Ok(result) => match result.value() {
            Value::Bool(value) => Ok(*value),
            other @ (Value::Null
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_)) => Err(DataQualityOutcome::NonBoolean {
                actual: format!("{other:?}"),
            }),
        },
    })
}
