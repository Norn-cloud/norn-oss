//! TRANSLATION-PRESERVES-1: `Valid_S and Admit => Valid_T(f(x)) and O_T(f(x)) = O_S(x)`.
//!
//! Each goal lowers to a counterexample query and a non-vacuity query in
//! `QF_UFLIA`. Decimals are integer coefficients at one common scale and unit,
//! and text is an uninterpreted identity with format inclusion checked before
//! lowering. Queries omit `(check-sat)`, which belongs to the solver driver.
//! Anything else stays a visible Unknown reason.
use super::agreement::{self, Comparison};
use super::{ApprovedContract, Challenge, ChallengeError, DefinitionSource, finite, transition};
use crate::entity_scopes::{ScopedView, ScopedViews};
use crate::{EffectiveKind, EffectiveObjectType, EffectiveProperty};
use norn_ir::v2::core::CoreProgram;
use norn_ir::verification::translation::TranslationStatus;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ConstraintClass, EntityRootV2, LawIR, LawModality, LawResponse,
    PropertyConstraints, PropertyType, TextFormat, UnitRef, ZenExpression,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[path = "translation_text_core.rs"]
mod translation_text_core;
use translation_text_core::{TextDomain, TextFormatTag, modeled_text_domain, text_format_subset};

/// What every proof here assumes about the runtime it models.
pub const ASSUMPTIONS: [&str; 3] = [
    "decimal values are exact and unbounded: no overflow or rounding",
    "text is an identity compared only by equality",
    "stored records satisfy their integrity invariants",
];

/// The two queries of one goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queries {
    /// `sat` is a counterexample; `unsat` is preservation.
    pub preservation: String,
    /// `sat` is an admitted valid source; `unsat` makes the goal vacuous.
    pub non_vacuity: String,
}

/// Every translation goal of a freshly reconstructed challenge.
#[derive(Debug)]
pub struct Batch {
    /// Fresh checker-owned challenge.
    pub challenge: Challenge,
    /// Law artifact and queries or Unknown reason, in challenge order.
    pub goals: Vec<(String, Result<Queries, String>)>,
}

/// One solver answer; model text is opaque here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Satisfiable, with the solver's model.
    Sat(String),
    /// Exactly `unsat`.
    Unsat,
    /// No usable answer.
    Unknown(String),
}

/// A proof needs both answers; a refutation needs only its own model.
#[must_use]
pub fn classify(preservation: Answer, non_vacuity: Answer) -> TranslationStatus {
    match (preservation, non_vacuity) {
        (Answer::Sat(counterexample), _) => TranslationStatus::Refuted { counterexample },
        (Answer::Unsat, Answer::Sat(witness)) => TranslationStatus::ProvedUnderAssumptions {
            assumptions: ASSUMPTIONS.map(str::to_owned).to_vec(),
            witness,
        },
        (Answer::Unsat, Answer::Unsat) => TranslationStatus::Unsupported {
            reason: "vacuous: no admitted valid source exists".into(),
        },
        (Answer::Unknown(reason), _) | (Answer::Unsat, Answer::Unknown(reason)) => {
            TranslationStatus::Unsupported { reason }
        }
    }
}

impl ApprovedContract {
    /// TRANSLATION-PRESERVES-1: lower only goals of the reconstructed challenge.
    /// # Errors
    /// Returns the ordinary admission/challenge error, never a solver verdict.
    pub fn translation(
        &self,
        source: &DefinitionSource,
        registry: &BTreeSet<norn_ir::PropertyTypeName>,
    ) -> Result<Batch, ChallengeError> {
        let challenge = self.challenge(source, registry)?;
        from_challenge(challenge, source, registry)
    }
}

pub(crate) fn from_challenge(
    challenge: Challenge,
    source: &DefinitionSource,
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Result<Batch, ChallengeError> {
    let views = ScopedViews::new(&source.artifacts, &source.base, registry);
    let laws = challenge.body().get("lawStatements");
    let goals = challenge
        .body()
        .get("obligations")
        .and_then(Value::as_array)
        .ok_or(ChallengeError::Closure)?
        .iter()
        .filter(|goal| {
            let kind = goal.get("goal").and_then(|goal| goal.get("kind"));
            kind.and_then(Value::as_str) == Some("translation_preserves")
        })
        .map(|goal| {
            let id = goal
                .get("law")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| laws?.get(index)?.get("artifactId")?.as_str())
                .ok_or(ChallengeError::Closure)?;
            let law = source
                .base
                .iter()
                .chain(&source.artifacts)
                .find(|artifact| {
                    artifact.kind() == ArtifactKind::Law && artifact.artifact_id == id
                });
            let lowered = law.map_or_else(
                || Err("governing law artifact absent".into()),
                |law| lower(views.known(law), id),
            );
            Ok((id.to_owned(), lowered))
        })
        .collect::<Result<_, ChallengeError>>()?;
    Ok(Batch { challenge, goals })
}

type Lowered<T> = Result<T, String>;

fn demand(ok: bool, reason: &str) -> Lowered<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn number(source: &str, symbols: &BTreeSet<String>) -> Lowered<String> {
    Ok(agreement::smt_number(&transition::affine(source, symbols)?))
}

struct TextIdentity {
    symbol: String,
    domain: TextDomain,
}

/// The field environment of one side of the translation.
#[derive(Default)]
struct Side {
    numbers: BTreeMap<String, String>,
    identities: BTreeMap<String, TextIdentity>,
}

impl Side {
    fn scaled(&self, source: &str, scale: u32) -> Lowered<String> {
        demand(!source.contains("input."), "translation reads only self")?;
        finite::expression(source, &self.numbers, scale)
    }
    fn identity(&self, source: &str) -> Option<&TextIdentity> {
        let field = source.trim().strip_prefix("self.")?;
        self.identities.get(field)
    }
    /// An identity is a whole-field read; everything else must be arithmetic.
    fn value(&self, source: &str, scale: u32, symbols: &BTreeSet<String>) -> Lowered<String> {
        match self.identity(source) {
            Some(identity) => Ok(identity.symbol.clone()),
            None => number(&self.scaled(source, scale)?, symbols),
        }
    }
    fn invariant(
        &self,
        program: &CoreProgram,
        scale: u32,
        symbols: &BTreeSet<String>,
    ) -> Lowered<Vec<String>> {
        let comparisons = agreement::core_comparisons(program, scale, |name| {
            let field = self
                .numbers
                .get(name)
                .ok_or("invariant needs a decimal field")?;
            transition::affine(field, symbols)
        })?;
        Ok(comparisons.iter().map(Comparison::smt).collect())
    }

    /// A conjunction of comparisons; any other Boolean shape stays Unknown. The model is
    /// the one `obligations::agreement` checks against the evaluator.
    fn predicate(
        &self,
        source: &str,
        scale: u32,
        symbols: &BTreeSet<String>,
    ) -> Lowered<Vec<String>> {
        let comparisons = agreement::comparisons(&self.scaled(source, scale)?, symbols)?;
        Ok(comparisons.iter().map(Comparison::smt).collect())
    }
}

enum PropertyDomain {
    Decimal((u32, Option<UnitRef>)),
    Text(TextDomain),
}

fn property_domain(property: &EffectiveProperty) -> Lowered<PropertyDomain> {
    demand(
        !property.is_computed()
            && !property.nullable
            && property
                .constraints
                .iter()
                .all(PropertyConstraints::is_empty),
        "computed, nullable or constrained property is unsupported",
    )?;
    let EffectiveKind::Base(kind) = &property.kind else {
        return Err("unresolved property type".into());
    };
    if let PropertyType::Text { format } = kind {
        let tag = format.map(|format| match format {
            TextFormat::Uuid => TextFormatTag::Uuid,
            TextFormat::Email => TextFormatTag::Email,
            TextFormat::Uri => TextFormatTag::Uri,
        });
        let domain = modeled_text_domain(tag).ok_or_else(|| match format {
            Some(format) => format!("unsupported text format {format:?} on {}", property.id.0),
            None => format!("unsupported unformatted text on {}", property.id.0),
        })?;
        return Ok(PropertyDomain::Text(domain));
    }
    let PropertyType::Decimal {
        scale,
        unit,
        rounding: None,
        currency_source: None,
        per_unit: None,
        ..
    } = kind
    else {
        return Err(format!(
            "property {} is outside the fragment",
            property.id.0
        ));
    };
    let scale = u32::try_from(scale.0).map_err(|_error| "decimal scale")?;
    Ok(PropertyDomain::Decimal((scale, unit.clone())))
}

/// Integrity invariants of a whole lineage; a missing owner refuses.
fn invariants(
    pool: &[&ArtifactEnvelope],
    object: &EffectiveObjectType,
) -> Lowered<Vec<CoreProgram>> {
    if !object.invariants.is_declared() {
        return Ok(Vec::new());
    }
    demand(
        object.interfaces.is_empty(),
        "interface invariants are unsupported",
    )?;
    let mut found = Vec::new();
    let mut owners = 0_usize;
    for artifact in pool.iter().filter(|a| a.kind() == ArtifactKind::Entity) {
        let root: Option<EntityRootV2> = serde_json::to_value(artifact.payload.to_json_value())
            .ok()
            .and_then(|value| serde_json::from_value(value).ok());
        let Some(def) = root.map(|root| root.object_type) else {
            continue;
        };
        if object.lineage.contains(&def.name) {
            owners = owners.saturating_add(1);
            found.extend(
                def.invariants
                    .into_iter()
                    .filter(|i| i.classification == ConstraintClass::Integrity)
                    .map(|i| i.rule.program),
            );
        }
    }
    demand(owners == object.lineage.len(), "invariant owner unresolved")?;
    Ok(found)
}

/// The target side: each stored property holds its assignment over the source.
fn translated(
    before: &Side,
    target: &EffectiveObjectType,
    assignments: &BTreeMap<String, ZenExpression>,
    common: Option<&(u32, Option<UnitRef>)>,
    symbols: &BTreeSet<String>,
) -> Lowered<Side> {
    let scale = common.ok_or("source has no decimal property")?.0;
    let mut after = Side::default();
    for property in &target.properties {
        let expression = assignments
            .get(property.id.as_str())
            .ok_or("translation is not total over the target")?;
        let id = property.id.0.clone();
        match property_domain(property)? {
            PropertyDomain::Decimal(contract) => {
                demand(
                    common == Some(&contract),
                    "mixed scales or units are unsupported",
                )?;
                let value = before.scaled(expression.as_str(), scale)?;
                number(&value, symbols)?;
                after.numbers.insert(id, format!("({value})"));
            }
            PropertyDomain::Text(domain) => {
                let identity = before
                    .identity(expression.as_str())
                    .ok_or("text target needs a whole text field")?;
                demand(
                    text_format_subset(identity.domain, domain),
                    "source text format is not a subset of target text format",
                )?;
                after.identities.insert(
                    id,
                    TextIdentity {
                        symbol: identity.symbol.clone(),
                        domain,
                    },
                );
            }
        }
    }
    Ok(after)
}

fn lower(view: &ScopedView<'_>, id: &str) -> Lowered<Queries> {
    let (pool, catalog) = (view.pool(), view.catalog());
    let artifact = pool
        .iter()
        .find(|a| a.kind() == ArtifactKind::Law && a.artifact_id == id)
        .ok_or("governing law artifact absent")?;
    let law: LawIR = serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_err(|_error| "law payload")?;
    let LawResponse::TranslationPreserves {
        target_type,
        assignments,
        observation,
    } = &law.response
    else {
        return Err("not a translation law".into());
    };
    demand(
        matches!(law.modality, LawModality::Always {})
            && law.timing.is_none()
            && law.scope.object_types == [law.subject.as_str()]
            && law.scope.lifecycle_states.is_empty()
            && law.scope.commitments.is_empty(),
        "unsupported law scope or timing",
    )?;
    let object = |name: &str| {
        catalog
            .object_type_named(name)
            .and_then(Result::ok)
            .ok_or_else(|| format!("effective object {name} missing"))
    };
    let (source, target) = (object(&law.subject)?, object(target_type)?);
    demand(
        !target.links.is_declared()
            && target.lifecycles.is_empty()
            && target.owned_collections.is_empty(),
        "target links, lifecycles and collections are unsupported",
    )?;
    demand(
        assignments.len() == target.properties.len(),
        "translation is not total over the target",
    )?;
    let mut common = None;
    let mut before = Side::default();
    let mut lines = vec![
        "(set-logic QF_UFLIA)".to_owned(),
        "(declare-sort Id 0)".to_owned(),
    ];
    let mut symbols = BTreeSet::new();
    for (index, property) in source.properties.iter().enumerate() {
        let symbol = format!("s{index}");
        let id = property.id.0.clone();
        match property_domain(property)? {
            PropertyDomain::Decimal(contract) => {
                demand(
                    common.get_or_insert_with(|| contract.clone()) == &contract,
                    "mixed scales or units are unsupported",
                )?;
                lines.push(format!("(declare-const {symbol} Int)"));
                symbols.insert(symbol.clone());
                before.numbers.insert(id, symbol);
            }
            PropertyDomain::Text(domain) => {
                lines.push(format!("(declare-const {symbol} Id)"));
                before
                    .identities
                    .insert(id, TextIdentity { symbol, domain });
            }
        }
    }
    let (scale, _unit) = common.clone().ok_or("source has no decimal property")?;
    let after = translated(&before, target, assignments, common.as_ref(), &symbols)?;
    for invariant in invariants(pool, source)? {
        for premise in before.invariant(&invariant, scale, &symbols)? {
            lines.push(format!("(assert {premise})"));
        }
    }
    if let Some(condition) = &law.condition {
        for premise in before.predicate(condition.as_str(), scale, &symbols)? {
            lines.push(format!("(assert {premise})"));
        }
    }
    let mut conclusions = Vec::new();
    for invariant in invariants(pool, target)? {
        conclusions.extend(after.invariant(&invariant, scale, &symbols)?);
    }
    let expected = before.value(observation.source.as_str(), scale, &symbols)?;
    let observed = after.value(observation.target.as_str(), scale, &symbols)?;
    demand(
        expected.starts_with('(') == observed.starts_with('('),
        "observation compares a number with an identity",
    )?;
    conclusions.push(format!("(= {observed} {expected})"));
    let non_vacuity = lines.join("\n");
    Ok(Queries {
        preservation: format!(
            "{non_vacuity}\n(assert (not (and true {})))",
            conclusions.join(" ")
        ),
        non_vacuity,
    })
}
