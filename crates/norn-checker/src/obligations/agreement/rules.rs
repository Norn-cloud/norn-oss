//! The rules agreement and grades cover: laws, norms, decisions, guards and
//! preconditions, each with the expressions it evaluates and the typed fields they read.

use super::{Field, Mismatch, Model, Report, RuleExpression, Solver, check, check_with};
use crate::Diagnostic;
use crate::core_preservation::profile::{Protection, verified_protection};
use crate::law_honesty::{LawEnforcementStatus, classify_law};
use crate::{EffectiveCatalog, EffectiveKind, EffectiveObjectType};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LawIR, LawModality, LawResponse, PropertyType, PropertyTypeName,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What kind of rule a [`Rule`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    /// A `Law` artifact.
    Law,
    /// A normative declaration carried by an object type.
    Norm,
    /// A decision (`Rule` artifact).
    Decision,
    /// The guards of one lifecycle transition.
    Guard,
    /// The preconditions of one action.
    Precondition,
}

impl RuleKind {
    /// Wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Law => "law",
            Self::Norm => "norm",
            Self::Decision => "decision",
            Self::Guard => "guard",
            Self::Precondition => "precondition",
        }
    }
}

/// Whether a rule is protected by a verified profile pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleProtection {
    /// Ordinary rule: disagreement grades Unknown.
    Standard,
    /// Protected rule: disagreement is refused.
    Protected,
}

impl RuleProtection {
    /// Classify protection from a boolean predicate.
    #[must_use]
    pub const fn from_protected(protected: bool) -> Self {
        if protected {
            Self::Protected
        } else {
            Self::Standard
        }
    }

    /// Whether the rule is protected by a verified profile pin.
    #[must_use]
    pub const fn is_protected(self) -> bool {
        matches!(self, Self::Protected)
    }
}

/// Whether every commit evaluates a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEnforcement {
    /// Not enforced on every commit.
    Advisory,
    /// Evaluated and enforced on every commit.
    Enforced,
}

impl RuleEnforcement {
    /// Classify enforcement from a boolean predicate.
    #[must_use]
    pub const fn from_enforced(enforced: bool) -> Self {
        if enforced {
            Self::Enforced
        } else {
            Self::Advisory
        }
    }

    /// Whether every commit evaluates the rule.
    #[must_use]
    pub const fn is_enforced(self) -> bool {
        matches!(self, Self::Enforced)
    }
}

/// One rule with the expressions it evaluates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// What kind of rule this is.
    pub kind: RuleKind,
    /// The artifact that declares it.
    pub artifact_id: String,
    /// The rule inside the artifact: a law id, `property.transition`, or `preconditions`.
    pub member: String,
    /// Whether a verified profile pin protects this rule.
    pub protection: RuleProtection,
    /// Whether every commit evaluates it.
    pub enforcement: RuleEnforcement,
    /// Typed Core programs it evaluates.
    pub expressions: Vec<RuleExpression>,
    /// The numeric fields those sources read, or why they have no contract.
    pub fields: Result<BTreeMap<String, Field>, String>,
}

/// The numeric fields of an effective object type: non-nullable decimals and integers.
#[must_use]
pub fn fields(object: &EffectiveObjectType) -> BTreeMap<String, Field> {
    object
        .properties
        .iter()
        .filter(|property| !property.nullable)
        .filter_map(|property| {
            let EffectiveKind::Base(kind) = &property.kind else {
                return None;
            };
            let field = if let PropertyType::Decimal { scale, .. } = kind {
                Field::decimal(u32::try_from(scale.0).ok()?)
            } else if matches!(kind, PropertyType::Integer { .. }) {
                Field::integer()
            } else {
                return None;
            };
            Some((property.id.0.clone(), field))
        })
        .collect()
}

fn typed(catalog: &EffectiveCatalog, name: &str) -> Result<BTreeMap<String, Field>, String> {
    catalog
        .object_type_named(name)
        .and_then(Result::ok)
        .map(fields)
        .ok_or_else(|| format!("effective object {name} is not admitted here"))
}

fn text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

fn list(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
}

/// Declared invariant sources, keyed by `(object type, invariant id)`.
fn invariants(
    payloads: &[(&ArtifactEnvelope, Value)],
) -> BTreeMap<(String, String), RuleExpression> {
    let mut found = BTreeMap::new();
    for (_, payload) in payloads {
        let object = payload.get("objectType");
        let name = text(object.and_then(|object| object.get("name")));
        for invariant in list(object.and_then(|object| object.get("invariants"))) {
            if let Some(program) = invariant
                .pointer("/rule/program")
                .and_then(|raw| serde_json::from_value(raw.clone()).ok())
            {
                found.insert(
                    (name.to_owned(), text(invariant.get("id")).to_owned()),
                    RuleExpression::Program(Box::new(program)),
                );
            }
        }
    }
    found
}

struct Pool<'a> {
    catalog: EffectiveCatalog,
    protection: Protection,
    invariants: BTreeMap<(String, String), RuleExpression>,
    rules: Vec<Rule>,
    artifact: &'a str,
}

impl Pool<'_> {
    fn law(&mut self, kind: RuleKind, law: &LawIR) {
        let mut expressions: Vec<RuleExpression> = law
            .condition
            .iter()
            .map(|condition| RuleExpression::Program(Box::new(condition.clone())))
            .collect();
        if let LawModality::Until { predicate } = &law.modality {
            expressions.push(RuleExpression::Program(Box::new(predicate.clone())));
        }
        let mut fields = typed(&self.catalog, &law.subject);
        match &law.response {
            LawResponse::Predicate { expression } => {
                expressions.push(RuleExpression::Program(Box::new(expression.clone())));
            }
            LawResponse::Invariant {
                object_type,
                invariant_id,
            } => match self
                .invariants
                .get(&(object_type.clone(), invariant_id.clone()))
            {
                Some(expression) => expressions.push(expression.clone()),
                None => fields = Err("the law's invariant is not declared in this set".into()),
            },
            LawResponse::TranslationPreserves { .. } => {
                fields = Err("a translation law is checked by TRANSLATION-PRESERVES-1".into());
            }
            LawResponse::Action { .. } | LawResponse::Transition { .. } => {
                fields = Err("an action or transition response has no expression".into());
            }
        }
        self.rules.push(Rule {
            kind,
            artifact_id: self.artifact.to_owned(),
            member: law.id.clone(),
            protection: RuleProtection::from_protected(
                self.protection.member(self.artifact) || self.protection.law(&law.id),
            ),
            enforcement: RuleEnforcement::from_enforced(
                classify_law(self.artifact, law).enforcement == LawEnforcementStatus::Enforced,
            ),
            expressions,
            fields,
        });
    }

    fn undecodable(&mut self, member: &str, error: &serde_json::Error) {
        self.rules.push(Rule {
            kind: RuleKind::Law,
            artifact_id: self.artifact.to_owned(),
            member: member.to_owned(),
            protection: RuleProtection::from_protected(self.protection.member(self.artifact)),
            enforcement: RuleEnforcement::Advisory,
            expressions: Vec::new(),
            fields: Err(format!("law payload failed to decode: {error}")),
        });
    }

    fn entity(&mut self, payload: &Value) {
        let object = payload.get("objectType");
        let name = text(object.and_then(|object| object.get("name")));
        for lifecycle in list(object.and_then(|object| object.get("lifecycles"))) {
            let property = text(lifecycle.get("property"));
            for transition in list(lifecycle.get("transitions")) {
                let guards = list(transition.get("guards"));
                if guards.is_empty() {
                    continue;
                }
                let mut expressions = Vec::new();
                let fields = typed(&self.catalog, name).and_then(|fields| {
                    for guard in guards {
                        let program = serde_json::from_value(guard.clone())
                            .map_err(|error| error.to_string())?;
                        expressions.push(RuleExpression::Program(Box::new(program)));
                    }
                    Ok(fields)
                });
                self.rules.push(Rule {
                    kind: RuleKind::Guard,
                    artifact_id: self.artifact.to_owned(),
                    member: format!("{property}.{}", text(transition.get("id"))),
                    protection: RuleProtection::from_protected(
                        self.protection.member(self.artifact),
                    ),
                    enforcement: RuleEnforcement::Enforced,
                    expressions,
                    fields,
                });
            }
        }
        let extensions = payload.get("extensions").and_then(Value::as_object);
        for (slot, declared) in extensions.into_iter().flatten() {
            if !slot.starts_with("norn.normative/") {
                continue;
            }
            for norm in list(Some(declared)) {
                match norm
                    .get("law")
                    .cloned()
                    .map(serde_json::from_value::<LawIR>)
                {
                    Some(Ok(law)) => self.law(RuleKind::Norm, &law),
                    Some(Err(error)) => self.undecodable(slot, &error),
                    None => {}
                }
            }
        }
    }

    fn action(&mut self, payload: &Value) {
        let preconditions = list(payload.get("preconditions"));
        if !preconditions.is_empty() {
            let mut expressions = Vec::new();
            let fields = preconditions.iter().try_fold(
                input_schema_fields(payload.get("inputSchema")),
                |fields, precondition| {
                    let program: CoreProgram = serde_json::from_value(precondition.clone())
                        .map_err(|error| error.to_string())?;
                    expressions.push(RuleExpression::Program(Box::new(program)));
                    Ok(fields)
                },
            );
            self.rules.push(Rule {
                kind: RuleKind::Precondition,
                artifact_id: self.artifact.to_owned(),
                member: "preconditions".into(),
                protection: RuleProtection::from_protected(self.protection.member(self.artifact)),
                enforcement: RuleEnforcement::Enforced,
                expressions,
                fields,
            });
        }
    }
}

fn input_schema_fields(schema: Option<&Value>) -> BTreeMap<String, Field> {
    let Some(schema_obj) = schema.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let Some(properties) = schema_obj.get("properties").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let required: Option<BTreeSet<&str>> = schema_obj
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect());
    let mut out = BTreeMap::new();
    for (name, prop) in properties {
        if let Some(req) = &required
            && req.get(name.as_str()).is_none()
        {
            continue;
        }
        if let Some(field) = schema_property_field(prop) {
            out.insert(name.clone(), field);
        }
    }
    out
}

fn schema_property_field(prop: &Value) -> Option<Field> {
    let obj = prop.as_object()?;
    let ty = obj.get("type").and_then(Value::as_str)?;
    if let Some(norn_type) = obj.get("nornType").and_then(Value::as_object) {
        let kind = norn_type.get("kind").and_then(Value::as_str)?;
        return match kind {
            "decimal" => {
                let scale = norn_type
                    .get("scale")
                    .and_then(Value::as_u64)
                    .and_then(|s| u32::try_from(s).ok())?;
                Some(Field::decimal(scale))
            }
            "integer" => Some(Field::integer()),
            _ => None,
        };
    }
    match ty {
        "integer" => Some(Field::integer()),
        "number" => Some(Field::decimal(0)),
        _ => None,
    }
}

/// Every rule `artifacts` declares, in artifact order. Fields resolve through the
/// effective catalog of the whole set.
#[must_use]
pub fn rules(artifacts: &[ArtifactEnvelope], registry: &BTreeSet<PropertyTypeName>) -> Vec<Rule> {
    rules_with_pin_findings(artifacts, registry).0
}

/// [`rules`], with the findings of every profile pin that failed
/// verification. A rule is protected only by a verified pin member, or by a
/// law a verified member declares.
#[must_use]
pub fn rules_with_pin_findings(
    artifacts: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> (Vec<Rule>, Vec<Diagnostic>) {
    // norn-guard: allow-stub-boundary-arg
    rules_with_base_and_pin_findings(artifacts, &[], registry)
}

fn artifact_payload_value(artifact: &ArtifactEnvelope) -> (&ArtifactEnvelope, Value) {
    let payload = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or(Value::Null);
    (artifact, payload)
}

/// Collect rules declared by `artifacts` while resolving effective object types,
/// invariants, and profile pins across `base` + `artifacts`.
#[must_use]
pub fn rules_with_base_and_pin_findings(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> (Vec<Rule>, Vec<Diagnostic>) {
    let mut pin_findings = Vec::new();
    let full_pool: Vec<ArtifactEnvelope> = base.iter().chain(artifacts).cloned().collect();
    let protection = verified_protection(&full_pool, &mut pin_findings);
    let full_payloads: Vec<(&ArtifactEnvelope, Value)> =
        full_pool.iter().map(artifact_payload_value).collect();
    let candidate_payloads: Vec<(&ArtifactEnvelope, Value)> =
        artifacts.iter().map(artifact_payload_value).collect();
    let mut pool = Pool {
        catalog: EffectiveCatalog::from_artifacts_with_registry(&full_pool, registry),
        protection,
        invariants: invariants(&full_payloads),
        rules: Vec::new(),
        artifact: "",
    };
    for (artifact, payload) in &candidate_payloads {
        pool.artifact = artifact.artifact_id.as_str();
        let kind = artifact.kind();
        if kind == ArtifactKind::Law {
            match serde_json::from_value::<LawIR>(payload.clone()) {
                Ok(law) => pool.law(RuleKind::Law, &law),
                Err(error) => pool.undecodable(&artifact.name, &error),
            }
        } else if kind == ArtifactKind::Entity {
            pool.entity(payload);
        } else if kind == ArtifactKind::Action {
            pool.action(payload);
        } else if kind == ArtifactKind::Rule {
            pool.rules.push(Rule {
                kind: RuleKind::Decision,
                artifact_id: artifact.artifact_id.clone(),
                member: artifact.name.clone(),
                protection: RuleProtection::from_protected(
                    pool.protection.member(&artifact.artifact_id),
                ),
                enforcement: RuleEnforcement::Enforced,
                expressions: Vec::new(),
                fields: Err("a decision table has no symbolic model".into()),
            });
        }
    }
    (pool.rules, pin_findings)
}

/// Whether one rule's models agree with the evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every expression has a model, and every model agreed on every input.
    Passed {
        /// Whether a solver chose every input set.
        solver: bool,
    },
    /// Some input got different answers from a model and the evaluator.
    Disagreed(Vec<Mismatch>),
    /// Some expression has no model, for this reason.
    NotModelled(String),
}

fn judge(rule: &Rule, mut run: impl FnMut(&Model) -> Report) -> Verdict {
    let fields = match &rule.fields {
        Ok(fields) => fields,
        Err(reason) => return Verdict::NotModelled(reason.clone()),
    };
    if rule.expressions.is_empty() {
        return Verdict::NotModelled("the rule evaluates no expression".into());
    }
    let mut mismatches = Vec::new();
    let mut missing = None;
    let mut solver = true;
    for expression in &rule.expressions {
        match expression.model(fields) {
            Ok(model) => {
                let report = run(&model);
                solver = solver && report.solver;
                if report.mismatches.is_empty() && !report.agrees() {
                    missing.get_or_insert_with(|| "no input reached the evaluator".to_owned());
                }
                mismatches.extend(report.mismatches);
            }
            Err(reason) => {
                missing.get_or_insert(reason);
            }
        }
    }
    if !mismatches.is_empty() {
        Verdict::Disagreed(mismatches)
    } else if let Some(reason) = missing {
        Verdict::NotModelled(reason)
    } else {
        Verdict::Passed { solver }
    }
}

/// Check every expression of `rule` on the finite enumeration.
#[must_use]
pub fn verdict(rule: &Rule) -> Verdict {
    judge(rule, check)
}

/// Check every expression of `rule` on inputs `solver` chooses.
#[must_use]
pub fn verdict_with<S: Solver + ?Sized>(rule: &Rule, solver: &mut S) -> Verdict {
    judge(rule, |model| check_with(model, &mut *solver))
}
