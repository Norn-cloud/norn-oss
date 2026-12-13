//! Metered governing-law evaluation on admitted typed Core over subject
//! values, linked targets, host-resolved settings, and §8.1 `unless`
//! exception trees.

use super::plan::SubjectLaw;
use super::{
    AppliedLawException, BoundInvariantFailure, LawEvaluationError, LawEvaluationReport, LinkRead,
    LinkTargets, bind_invariant_failure, decode, law_failure, law_programs, pin, program_reads,
    supported,
};
use crate::{FactKey, TypeCatalog, cell_host::JsonObject};
use norn_checker::parameter::{ParameterCandidate, ParameterContext, resolve_parameter};
use norn_core::{
    Abs, AdmittedCore, CoreEnv, Date, EvalExit, SettingVersion, Settings, ValidatedInputs, Value,
    admit_core, eval,
};
use norn_expr::TurnFuel;
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DataQualityOutcome, LawEffectiveAt, LawIR, LawModality,
    LawResponse, RuntimeValue, SettingRoot, SettingValue, SettingValueType,
};
use serde::{Deserialize, de::IntoDeserializer};
use std::collections::BTreeMap;

/// The link reads one law evaluation bound: each read's pin and the values of
/// every to-one target (`None` when confirmed absent) and to-many / inverse
/// collection (empty `Vec` when confirmed empty). Unavailable link data fails
/// before reaching this structure.
#[derive(Default)]
struct BoundLinks {
    pinned: BTreeMap<String, norn_ir::FactRef>,
    targets: BTreeMap<String, Option<JsonObject>>,
    sources: BTreeMap<String, Vec<JsonObject>>,
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: read each link a law reads: a to-one target
/// (`Some` when present, `None` when confirmed absent), a to-many forward
/// link's targets, or an inverse role's sources ordered deterministically by
/// `(key, object_type)`, each pinned at the version read.
fn bind_links(
    key: &FactKey,
    reads: &[LinkRead],
    links: &mut dyn LinkTargets,
) -> Result<BoundLinks, LawEvaluationError> {
    let mut bound = BoundLinks::default();
    let mut collections = BTreeMap::<String, Vec<super::LinkedTarget>>::new();
    for read in reads {
        match read {
            LinkRead::Forward(link) => match links.target(link)? {
                Some(target) => {
                    bound.pinned.insert(
                        link.clone(),
                        norn_ir::FactRef::new(
                            target.key.object_type.as_str(),
                            target.key.key.clone(),
                            target.version,
                        ),
                    );
                    bound.targets.insert(link.clone(), Some(target.values));
                }
                None => {
                    bound.targets.insert(link.clone(), None);
                }
            },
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
        let mut rows = Vec::with_capacity(found.len());
        for item in found {
            let ty = item.key.object_type.as_str();
            let pin_key = format!("{role}/{}:{ty}/{}", ty.len(), item.key.key);
            bound.pinned.insert(
                pin_key,
                norn_ir::FactRef::new(ty, item.key.key.clone(), item.version),
            );
            rows.push(item.values);
        }
        bound.sources.insert(role, rows);
    }
    Ok(bound)
}

struct EvalSubject<'a> {
    catalog: &'a TypeCatalog<'a>,
    key: &'a FactKey,
    values: &'a JsonObject,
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
    let eval_subject = EvalSubject {
        catalog,
        key,
        values,
    };
    let mut report = LawEvaluationReport::default();
    for entry in laws.iter() {
        evaluate_one_law(&eval_subject, entry, links, remaining, &mut report)?;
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
    eval_subject: &EvalSubject<'_>,
    entry: &SubjectLaw,
    links: &mut dyn LinkTargets,
    remaining: &mut TurnFuel,
    report: &mut LawEvaluationReport,
) -> Result<(), LawEvaluationError> {
    let artifact = eval_subject.catalog.law_artifact(entry.position())?;
    let law = decode(eval_subject.catalog, artifact)?;
    if !supported(law) {
        return Err(LawEvaluationError::Unsupported(law.id.clone()));
    }
    if !law.exceptions.is_empty() {
        norn_checker::law_exceptions::check_tree(&law.id, &law.exceptions).map_err(|refusal| {
            LawEvaluationError::Invalid(format!("{}: {}", law.id, refusal.code()))
        })?;
    }
    let reads = entry.link_reads(eval_subject.catalog, &eval_subject.key.object_type, law)?;
    if !reads.is_empty() && links.defers() {
        return Ok(());
    }
    let settings = if law.settings.is_empty() {
        BTreeMap::new()
    } else {
        resolve_law_settings(eval_subject, artifact, law)?
    };
    let bound = bind_links(eval_subject.key, &reads, links)?;
    let governed = Governed {
        entry,
        artifact,
        law,
    };
    evaluate_bound(eval_subject, &governed, bound, &settings, remaining, report)
}

fn resolve_law_settings(
    eval_subject: &EvalSubject<'_>,
    artifact: &ArtifactEnvelope,
    law: &LawIR,
) -> Result<BTreeMap<String, RuntimeValue>, LawEvaluationError> {
    let mut decoded_settings = Vec::with_capacity(eval_subject.catalog.setting_artifacts.len());
    for env in eval_subject.catalog.setting_artifacts {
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
    let mut bound = BTreeMap::new();
    for binding in &law.settings {
        if binding.alias.trim().is_empty() {
            return Err(LawEvaluationError::Invalid(format!(
                "{}: setting binding alias must be nonblank",
                law.id
            )));
        }
        let LawEffectiveAt::Property { property } = &binding.effective_at;
        let raw_effective = if let Some(RuntimeValue::String(text)) =
            eval_subject.values.get(property)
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
        if bound.insert(binding.alias.clone(), runtime_value).is_some() {
            return Err(LawEvaluationError::Invalid(format!(
                "{}: duplicate setting alias '{}'",
                law.id, binding.alias
            )));
        }
    }
    Ok(bound)
}

fn evaluate_bound(
    eval_subject: &EvalSubject<'_>,
    governed: &Governed<'_>,
    bound: BoundLinks,
    settings: &BTreeMap<String, RuntimeValue>,
    remaining: &mut TurnFuel,
    report: &mut LawEvaluationReport,
) -> Result<(), LawEvaluationError> {
    let (artifact, law) = (governed.artifact, governed.law);
    let invariant_id =
        governed
            .entry
            .invariant_id(eval_subject.catalog, &eval_subject.key.object_type, law)?;
    let mut invariant_failure = None;
    let activation = match &law.condition {
        Some(program) => evaluate_core_boolean(program, eval_subject, &bound, settings, remaining)?,
        None => Ok(true),
    };
    let result = match activation {
        Ok(false) => return Ok(()),
        Err(outcome) => Err(outcome),
        Ok(true) => match exception_lifts(eval_subject, law, &bound, settings, remaining)? {
            Ok(Some(applied_exception_ids)) => {
                report.applied_exceptions.push(AppliedLawException {
                    rule_ref: pin(artifact, law)?,
                    applied_exception_ids,
                });
                return Ok(());
            }
            Err(outcome) => Err(outcome),
            Ok(None) => evaluate_response(
                eval_subject,
                law,
                &bound,
                settings,
                invariant_id,
                remaining,
                &mut invariant_failure,
            )?,
        },
    };
    if let Some(observer) = eval_subject.catalog.observer {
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
        failure.values = law_operands(law, eval_subject.values, &bound.targets, &bound.sources);
        failure.links = bound.pinned;
        report.failures.push(failure);
    }
    Ok(())
}

fn evaluate_response(
    eval_subject: &EvalSubject<'_>,
    law: &LawIR,
    bound: &BoundLinks,
    settings: &BTreeMap<String, RuntimeValue>,
    invariant_id: Option<&str>,
    remaining: &mut TurnFuel,
    invariant_failure: &mut Option<Box<BoundInvariantFailure>>,
) -> Result<Result<(), DataQualityOutcome>, LawEvaluationError> {
    match &law.response {
        LawResponse::Predicate { expression } => {
            let expected = match &law.modality {
                LawModality::Always {} => true,
                LawModality::Never {} => false,
                LawModality::Eventually {} | LawModality::Until { .. } => {
                    return Err(LawEvaluationError::Unsupported(law.id.clone()));
                }
            };
            Ok(
                evaluate_core_boolean(expression, eval_subject, bound, settings, remaining)?
                    .and_then(|value| {
                        if value == expected {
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
                eval_subject.catalog,
                eval_subject.key,
                eval_subject.values,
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
                *invariant_failure = Some(bind_invariant_failure(eval_subject.catalog, failure)?);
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
    eval_subject: &EvalSubject<'_>,
    law: &LawIR,
    bound: &BoundLinks,
    settings: &BTreeMap<String, RuntimeValue>,
    remaining: &mut TurnFuel,
) -> Result<Result<Option<Vec<String>>, DataQualityOutcome>, LawEvaluationError> {
    if law.exceptions.is_empty() {
        return Ok(Ok(None));
    }
    let mut matched = Vec::with_capacity(law.exceptions.len());
    for exception in &law.exceptions {
        match evaluate_core_boolean(
            &exception.condition,
            eval_subject,
            bound,
            settings,
            remaining,
        )? {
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

/// Reject any `Op::ReadSetting` whose key is not a declared `law.settings`
/// alias or that attempts an `as_of` date override.
fn check_law_setting_ops(
    program: &CoreProgram,
    settings: &BTreeMap<String, RuntimeValue>,
) -> Result<(), String> {
    fn visit(block: &Block, settings: &BTreeMap<String, RuntimeValue>) -> Result<(), String> {
        for binding in &block.lets {
            match &binding.op {
                Op::ReadSetting { key, as_of } => {
                    if as_of.is_some() {
                        return Err(format!(
                            "law ReadSetting `{key}` cannot specify an as_of override"
                        ));
                    }
                    if !settings.contains_key(key) {
                        return Err(format!(
                            "law ReadSetting `{key}` does not match any declared law.settings alias"
                        ));
                    }
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, settings)?;
                    visit(otherwise, settings)?;
                }
                Op::Fold { step, .. } => visit(step, settings)?,
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::ScaledBinary { .. }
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
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::ListConcat { .. }
                | Op::Tally { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. } => {}
            }
        }
        Ok(())
    }

    visit(&program.body, settings)?;
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit(guard, settings)?;
            }
            visit(&arm.body, settings)?;
        }
    }
    Ok(())
}

fn evaluate_core_boolean(
    program: &CoreProgram,
    eval_subject: &EvalSubject<'_>,
    bound: &BoundLinks,
    settings: &BTreeMap<String, RuntimeValue>,
    remaining: &mut TurnFuel,
) -> Result<Result<bool, DataQualityOutcome>, LawEvaluationError> {
    if remaining.charge(1).is_err() {
        return Err(LawEvaluationError::BudgetExceeded);
    }
    if !program.params.is_empty() {
        return Ok(Err(DataQualityOutcome::EvaluationFailed {
            reason: "law core program cannot have parameters".to_owned(),
        }));
    }
    if let Err(reason) = check_law_setting_ops(program, settings) {
        return Ok(Err(DataQualityOutcome::EvaluationFailed { reason }));
    }
    let env = CoreEnv {
        aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
        budget: remaining.remaining(),
    };
    let core = match admit_core(program.clone(), &env) {
        Ok(core) => core,
        Err(error) => {
            return Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law core admission failed: {error}"),
            }));
        }
    };
    if core.range() != &Abs::Bool {
        return Ok(Err(DataQualityOutcome::NonBoolean {
            actual: format!("{:?}", core.range()),
        }));
    }
    if !core.footprints().prefetch.whole_aliases.is_empty() {
        return Ok(Err(DataQualityOutcome::EvaluationFailed {
            reason: "law core program reads an undeclared alias".to_owned(),
        }));
    }
    if core.report().cost_bound > remaining.remaining() {
        return Err(LawEvaluationError::BudgetExceeded);
    }
    let reads = match build_core_reads(&core, eval_subject.values, bound, remaining)? {
        Ok(reads) => reads,
        Err(outcome) => return Ok(Err(outcome)),
    };
    let mut inputs = match ValidatedInputs::new(&core, Vec::new(), reads) {
        Ok(inputs) => inputs,
        Err(error) => {
            return Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law inputs failed validation: {error}"),
            }));
        }
    };
    if !core.settings().is_empty() {
        let resolved = match build_core_settings(&core, settings, remaining)? {
            Ok(resolved) => resolved,
            Err(outcome) => return Ok(Err(outcome)),
        };
        inputs = match inputs.with_settings(&core, resolved) {
            Ok(inputs) => inputs,
            Err(error) => {
                return Ok(Err(DataQualityOutcome::EvaluationFailed {
                    reason: format!("law settings failed validation: {error}"),
                }));
            }
        };
    }
    if core.report().cost_bound > remaining.remaining() {
        return Err(LawEvaluationError::BudgetExceeded);
    }
    match eval(&core, &inputs) {
        Ok(report) => {
            remaining.burn(report.fuel_used);
            match report.exit {
                EvalExit::Value(Value::Bool(value)) => Ok(Ok(value)),
                EvalExit::OutOfFuel => Err(LawEvaluationError::BudgetExceeded),
                EvalExit::Trap(trap) => Ok(Err(DataQualityOutcome::EvaluationFailed {
                    reason: format!("law trapped at {:?}: {:?}", trap.at, trap.kind),
                })),
                EvalExit::Value(other) => Ok(Err(DataQualityOutcome::NonBoolean {
                    actual: format!("{other:?}"),
                })),
            }
        }
        Err(error) => {
            remaining.burn(core.report().cost_bound);
            Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law evaluation failed: {error}"),
            }))
        }
    }
}

fn build_core_settings(
    core: &AdmittedCore,
    settings: &BTreeMap<String, RuntimeValue>,
    remaining: &mut TurnFuel,
) -> Result<Result<Settings, DataQualityOutcome>, LawEvaluationError> {
    let Some(resolved_date) = Date::new(1970, 1, 1) else {
        return Ok(Err(DataQualityOutcome::EvaluationFailed {
            reason: "setting resolution sentinel date unavailable".to_owned(),
        }));
    };
    let mut versions = BTreeMap::new();
    for (alias, ty) in core.settings() {
        let Some(raw) = settings.get(alias) else {
            return Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law setting `{alias}` is not bound"),
            }));
        };
        charge_persisted_copy(raw, remaining)?;
        let Some(value) = norn_core::persisted::core(ty, raw) else {
            return Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law setting `{alias}` value is incompatible with declared type"),
            }));
        };
        if let Some(value) = value.into_snapshot_read() {
            versions.insert(
                alias.clone(),
                vec![SettingVersion {
                    from: resolved_date,
                    to: None,
                    value,
                }],
            );
        }
    }
    Ok(Ok(Settings {
        today: resolved_date,
        versions,
    }))
}

fn build_core_reads(
    core: &AdmittedCore,
    subject: &JsonObject,
    bound: &BoundLinks,
    remaining: &mut TurnFuel,
) -> Result<Result<BTreeMap<ReadPath, Value>, DataQualityOutcome>, LawEvaluationError> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if path.alias != "self" {
            return Ok(Err(DataQualityOutcome::EvaluationFailed {
                reason: format!("law read {path:?} targets unsupported alias"),
            }));
        }
        match path.hops.as_slice() {
            [] => {
                let name = path.property.as_str();
                if bound.targets.contains_key(name) {
                    return Ok(Err(DataQualityOutcome::EvaluationFailed {
                        reason: format!(
                            "law read {path:?} must use `exists` for bare to-one link presence"
                        ),
                    }));
                }
                if let Some(rows) = bound.sources.get(name) {
                    let Some(value) = project_collection(ty, rows, remaining)? else {
                        return Ok(Err(DataQualityOutcome::EvaluationFailed {
                            reason: format!(
                                "law collection read {path:?} does not match linked rows"
                            ),
                        }));
                    };
                    if let Some(value) = value.into_snapshot_read() {
                        reads.insert(path.clone(), value);
                    }
                    continue;
                }
                if let Err(outcome) =
                    insert_property_read(&mut reads, path, ty, subject.get(name), remaining)?
                {
                    return Ok(Err(outcome));
                }
            }
            [hop] => {
                let Some(target_opt) = bound.targets.get(hop.as_str()) else {
                    return Ok(Err(DataQualityOutcome::EvaluationFailed {
                        reason: format!("law read {path:?} references unbound link"),
                    }));
                };
                let raw = target_opt
                    .as_ref()
                    .and_then(|row| row.get(path.property.as_str()));
                if let Err(outcome) = insert_property_read(&mut reads, path, ty, raw, remaining)? {
                    return Ok(Err(outcome));
                }
            }
            [_, _, ..] => {
                return Ok(Err(DataQualityOutcome::EvaluationFailed {
                    reason: format!("law read {path:?} exceeds one link hop"),
                }));
            }
        }
    }
    if let Some(snapshot_fp) = core
        .footprints()
        .prefetch
        .by_source
        .get(&ReadSource::Snapshot)
    {
        for path in &snapshot_fp.exists {
            if core.read_types().contains_key(path) {
                continue;
            }
            let present = match exists_read_present(path, subject, bound) {
                Ok(present) => present,
                Err(outcome) => return Ok(Err(outcome)),
            };
            if present {
                remaining
                    .charge(1)
                    .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
                reads.insert(path.clone(), Value::Bool(true));
            }
        }
    }
    Ok(Ok(reads))
}

fn insert_property_read(
    reads: &mut BTreeMap<ReadPath, Value>,
    path: &ReadPath,
    ty: &CoreType,
    raw: Option<&RuntimeValue>,
    remaining: &mut TurnFuel,
) -> Result<Result<(), DataQualityOutcome>, LawEvaluationError> {
    let value = match raw {
        Some(value) => {
            charge_persisted_copy(value, remaining)?;
            norn_core::persisted::core(ty, value)
        }
        None if matches!(ty, CoreType::Option { .. }) => return Ok(Ok(())),
        None => None,
    };
    let Some(value) = value else {
        return Ok(Err(DataQualityOutcome::EvaluationFailed {
            reason: format!("law read {path:?} has no compatible stored value"),
        }));
    };
    if let Some(value) = value.into_snapshot_read() {
        reads.insert(path.clone(), value);
    }
    Ok(Ok(()))
}

fn exists_read_present(
    path: &ReadPath,
    subject: &JsonObject,
    bound: &BoundLinks,
) -> Result<bool, DataQualityOutcome> {
    if path.alias != "self" {
        return Err(DataQualityOutcome::EvaluationFailed {
            reason: format!("law exists check {path:?} targets unsupported alias"),
        });
    }
    match path.hops.as_slice() {
        [] => {
            let name = path.property.as_str();
            if let Some(target_opt) = bound.targets.get(name) {
                Ok(target_opt.is_some())
            } else if bound.sources.contains_key(name) {
                Err(DataQualityOutcome::EvaluationFailed {
                    reason: format!("law exists check {path:?} is unsupported on collections"),
                })
            } else {
                Ok(subject
                    .get(name)
                    .is_some_and(|value| *value != RuntimeValue::Null))
            }
        }
        [hop] => {
            let Some(target_opt) = bound.targets.get(hop.as_str()) else {
                return Err(DataQualityOutcome::EvaluationFailed {
                    reason: format!("law exists check {path:?} references unbound link"),
                });
            };
            Ok(target_opt.as_ref().is_some_and(|row| {
                row.get(path.property.as_str())
                    .is_some_and(|value| *value != RuntimeValue::Null)
            }))
        }
        [_, _, ..] => Err(DataQualityOutcome::EvaluationFailed {
            reason: format!("law exists check {path:?} exceeds one link hop"),
        }),
    }
}

/// Project a deterministically ordered to-many / inverse row collection into
/// its declared bounded `List<Record>` Core value, projecting only the record
/// members declared by the read type.
fn project_collection(
    ty: &CoreType,
    rows: &[JsonObject],
    remaining: &mut TurnFuel,
) -> Result<Option<Value>, LawEvaluationError> {
    let CoreType::List { elem, max_len } = ty else {
        return Ok(None);
    };
    let CoreType::Record { members } = elem.as_ref() else {
        return Ok(None);
    };
    let Ok(max_len) = usize::try_from(*max_len) else {
        return Ok(None);
    };
    if rows.len() > max_len {
        return Ok(None);
    }
    remaining
        .charge(1)
        .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
    let row_count = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    if row_count > remaining.remaining() {
        return Err(LawEvaluationError::BudgetExceeded);
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        remaining
            .charge(1)
            .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
        let mut record = BTreeMap::new();
        for (name, field_ty) in members {
            let value = match row.get(name) {
                Some(raw) => {
                    charge_persisted_copy(raw, remaining)?;
                    let Some(val) = norn_core::persisted::core(field_ty, raw) else {
                        return Ok(None);
                    };
                    val
                }
                None if matches!(field_ty, CoreType::Option { .. }) => {
                    remaining
                        .charge(1)
                        .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
                    Value::None
                }
                None => return Ok(None),
            };
            record.insert(name.clone(), value);
        }
        items.push(Value::Record(record));
    }
    Ok(Some(Value::List(items)))
}

/// Charge the bounded work of copying a persisted value into Core inputs
/// before `persisted::core` allocates its owned representation.
fn charge_persisted_copy(
    value: &RuntimeValue,
    remaining: &mut TurnFuel,
) -> Result<(), LawEvaluationError> {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            RuntimeValue::String(text) => {
                remaining
                    .charge(u64::try_from(text.len()).unwrap_or(u64::MAX).max(1))
                    .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
            }
            RuntimeValue::Array(items) => {
                remaining
                    .charge(1)
                    .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(items.len())).unwrap_or(u64::MAX);
                if minimum > remaining.remaining() {
                    return Err(LawEvaluationError::BudgetExceeded);
                }
                pending.extend(items.iter());
            }
            RuntimeValue::Object(fields) => {
                remaining
                    .charge(1)
                    .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(fields.len())).unwrap_or(u64::MAX);
                if minimum > remaining.remaining() {
                    return Err(LawEvaluationError::BudgetExceeded);
                }
                for (name, value) in fields.iter().rev() {
                    remaining
                        .charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))
                        .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
                    pending.push(value);
                }
            }
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => {
                remaining
                    .charge(1)
                    .map_err(|_error| LawEvaluationError::BudgetExceeded)?;
            }
        }
    }
    Ok(())
}

/// DIAG-REASON-1: the stored values a law read, by path: its subject's own
/// properties (`total`), a to-one target's (`ledger_entry.amount`), and
/// projected collection members (`lines.amount`). A refusal discloses them as
/// its operands.
fn law_operands(
    law: &LawIR,
    subject: &JsonObject,
    targets: &BTreeMap<String, Option<JsonObject>>,
    sources: &BTreeMap<String, Vec<JsonObject>>,
) -> BTreeMap<String, RuntimeValue> {
    let mut operands = BTreeMap::new();
    for program in law_programs(law) {
        for (path, types) in program_reads(program) {
            if path.alias != "self" {
                continue;
            }
            match path.hops.as_slice() {
                [] => {
                    let name = path.property.as_str();
                    if let Some(rows) = sources.get(name) {
                        for ty in &types {
                            if let CoreType::List { elem, .. } = ty
                                && let CoreType::Record { members } = elem.as_ref()
                            {
                                for property in members.keys() {
                                    let values = rows
                                        .iter()
                                        .map(|row| row.get(property).cloned().unwrap_or_default())
                                        .collect();
                                    operands.insert(
                                        format!("{name}.{property}"),
                                        RuntimeValue::Array(values),
                                    );
                                }
                            }
                        }
                        continue;
                    }
                    if targets.contains_key(name) {
                        continue;
                    }
                    if let Some(value) = subject.get(name) {
                        operands.insert(name.to_owned(), value.clone());
                    }
                }
                [hop] => {
                    let link = hop.as_str();
                    let property = path.property.as_str();
                    if let Some(Some(target)) = targets.get(link)
                        && let Some(value) = target.get(property)
                    {
                        operands.insert(format!("{link}.{property}"), value.clone());
                    }
                }
                [_, _, ..] => {}
            }
        }
    }
    operands
}
