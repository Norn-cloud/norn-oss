//! Core-ontology link binding, constitutional non-defeasibility, effective
//! core-law enrollment, and bounded core-law preservation with structured
//! counterexample witnesses (Track #4).
//!
//! Runs automatically as part of [`crate::check_artifact_set`] (default on, no
//! opt-in flag). Evidence boundaries are explicit:
//! - constitutional non-defeasibility, effective core-law enrollment, and
//!   required `core.*` link bindings on `create_only` actions are **structural**;
//! - action derivation/default/`setFields`, `synchronousRule` literal writes,
//!   and finite lifecycle soundness under governing `core.*` laws are
//!   **bounded** / **exhaustive-finite** within fixed state and work budgets,
//!   and emit [`codes::PRESERVATION_UNKNOWN`] (never a silent pass) if any
//!   budget is exhausted.

mod closure;
mod eval;
mod lifecycle;
mod link_bindings;
mod mapping;
pub mod profile;
mod transitions;
mod writers;

pub use closure::{Analyzer, CommitCheck, Grade, LawGrade, WriterCoverage};
use closure::{Decided, InForce};
use profile::Protection;

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{Expression, Type};
use norn_ir::deontic::{DeonticModality, DeonticRule};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, InterfaceName,
    Invariant, JsonValue, LawIR, LawModality, LawResponse,
};

use crate::deontic::{NORMATIVE_SLOT, decode_slot};
use crate::entity_artifacts::{Decoded, EntityArtifactSetContext, decode_v2};
use crate::entity_scopes::ScopedViews;
use crate::{
    Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, DiagnosticWitness,
    EffectiveObjectType, Span,
};

/// Stable `core.laws.*` preservation and constitutional-integrity codes.
pub mod codes {
    /// A downstream artifact attempts to weaken, shadow, except, or defeat a
    /// `core.*` constitutional law.
    pub const CONSTITUTIONAL_DEFEAT: &str = "core.laws.constitutional_defeat";
    /// A concept specializing `core.*` fails to enroll an applicable `core.*`
    /// law in its effective law closure or fails type binding on the subtype.
    pub const ENROLLMENT_GAP: &str = "core.laws.enrollment_gap";
    /// A `create_only` action targeting a `core.*`-specializing concept omits
    /// a `required: true` core interface link binding.
    pub const MISSING_REQUIRED_LINK_BINDING: &str = "core.laws.missing_required_link_binding";
    /// An action, `setFields` patch, `synchronousRule` writer, or lifecycle
    /// transition violates an inherited `core.*` law or leaves a reachable
    /// state with zero law-satisfying exits.
    pub const PRESERVATION_VIOLATED: &str = "core.laws.preservation_violated";
    /// Bounded finite core-law preservation exploration exhausted its work or
    /// state budget and failed closed rather than passing silently.
    pub const PRESERVATION_UNKNOWN: &str = "core.laws.preservation_unknown";
}

pub(crate) fn decode_law(artifact: &ArtifactEnvelope) -> Option<LawIR> {
    if !matches!(artifact.payload, ArtifactPayload::Law(_)) {
        return None;
    }
    serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

pub(crate) fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    if !matches!(artifact.payload, ArtifactPayload::Action(_)) {
        return None;
    }
    serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

pub(crate) fn finding(
    code: &str,
    artifact: &ArtifactEnvelope,
    pointer: &str,
    message: impl Into<String>,
    witness: Option<DiagnosticWitness>,
) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness,
    }
}

/// Governing core constraint on a concrete `core.*`-specializing object type:
/// either a `core.*` `LawIR` predicate or a `core.*` interface invariant.
#[derive(Clone)]
pub(crate) struct GoverningCoreRule {
    pub(crate) id: String,
    pub(crate) condition: Option<String>,
    pub(crate) expression: String,
    /// Typed invariant program; laws retain their authored expression path.
    pub(crate) core: Option<norn_ir::v2::core::CoreProgram>,
    /// `true` for `always` laws and integrity invariants; `false` for `never`.
    pub(crate) expected: bool,
    compiled_condition: OnceCell<Option<Expression>>,
    compiled_response: OnceCell<Option<Expression>>,
    single_hop_fields: OnceCell<Option<BTreeSet<String>>>,
}

/// Check core constitutional non-defeasibility, effective core-law enrollment,
/// required core-link bindings on create actions, and bounded core-law
/// preservation across writers and lifecycles (T3).
#[must_use]
pub fn check_core_preservation_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    check_core_preservation_set_in(
        artifacts,
        context,
        (context.base, artifacts),
        &ScopedViews::new(artifacts, context.base, context.registry),
    )
}

/// [`check_core_preservation_set`] reading the shared `views` of the same set.
///
/// `raw_pins` carries the pre-normalization `(base, candidates)` envelopes so
/// `PROFILE-PIN-1` digests compare against the exact committed envelopes even
/// when layout normalization strips editor-only graph fields (such as JDM edge
/// `"type": "edge"`).
pub(crate) fn check_core_preservation_set_in<'a>(
    artifacts: &'a [ArtifactEnvelope],
    context: &EntityArtifactSetContext<'a>,
    raw_pins: (&'a [ArtifactEnvelope], &'a [ArtifactEnvelope]),
    views: &ScopedViews<'a>,
) -> Vec<Diagnostic> {
    debug_assert!(views.serves(artifacts, context.base, context.registry));
    let base = context.base;
    let interfaces = collect_interfaces(base, artifacts);
    let base_laws: Vec<(&ArtifactEnvelope, LawIR)> = base
        .iter()
        .filter_map(|artifact| decode_law(artifact).map(|law| (artifact, law)))
        .collect();
    let candidate_laws: Vec<(&ArtifactEnvelope, LawIR)> = artifacts
        .iter()
        .filter_map(|artifact| decode_law(artifact).map(|law| (artifact, law)))
        .collect();

    let mut findings = Vec::new();
    let protected = profile::protection(raw_pins.0, raw_pins.1, &mut findings);

    check_constitutional_non_defeasibility(
        artifacts,
        &base_laws,
        &candidate_laws,
        &protected,
        views,
        &mut findings,
    );
    check_core_law_enrollment(
        artifacts,
        &base_laws,
        &candidate_laws,
        &protected,
        views,
        &mut findings,
    );
    let laws = InForce {
        interfaces: &interfaces,
        base_laws: &base_laws,
        candidate_laws: &candidate_laws,
        protected: &protected,
        rule_index: RefCell::default(),
    };
    check_writers(
        &artifacts.iter().collect::<Vec<_>>(),
        &laws,
        views,
        &mut findings,
        &mut Decided::default(),
    );
    check_installed_writers(artifacts, context, &laws, views, &mut findings);

    findings
}

/// Every writer analyzer over `writers` (PINNED-PRESERVATION-1).
fn check_writers(
    writers: &[&ArtifactEnvelope],
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
    decided: &mut Decided,
) {
    link_bindings::check_required_core_link_bindings(
        writers,
        laws.interfaces,
        laws.protected,
        views,
        findings,
    );
    writers::check_core_writer_preservation(writers, laws, views, findings, decided);
    lifecycle::check_core_lifecycle_preservation(writers, laws, views, findings, decided);
    mapping::check_mapping_writers(writers, laws, views, findings, decided);
    closure::check_migration_backfills(writers, laws, views, findings, decided);
    closure::check_uncovered_writers(writers, laws, views, findings);
}

/// Re-check installed writers the candidates can reach (a pin, law,
/// interface, extension or property catalog), reporting only what the
/// candidates introduce: findings over the full closure that the installed
/// base alone does not produce.
fn check_installed_writers(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    if !closure::candidates_reach_base(artifacts) {
        return;
    }
    let mut installed = closure::base_writers(context.base);
    installed.retain(|artifact| can_report_in_view(artifact, views));
    if installed.is_empty() {
        return;
    }
    let mut after = Vec::new();
    check_writers(&installed, laws, views, &mut after, &mut Decided::default());
    if after.is_empty() {
        return;
    }
    let base = context.base;
    let interfaces = collect_interfaces(base, &[]);
    let mut ignored = Vec::new();
    let protected = profile::protection(base, &[], &mut ignored);
    let before_laws = InForce {
        interfaces: &interfaces,
        base_laws: laws.base_laws,
        candidate_laws: &[],
        protected: &protected,
        rule_index: RefCell::default(),
    };
    let before_views = ScopedViews::new(&[], base, context.registry);
    let mut before = Vec::new();
    check_writers(
        &installed,
        &before_laws,
        &before_views,
        &mut before,
        &mut Decided::default(),
    );
    findings.extend(
        after
            .into_iter()
            .filter(|finding| !before.contains(finding)),
    );
}

/// Installed object types report preservation findings for effective lifecycle writers.
fn can_report_in_view(artifact: &ArtifactEnvelope, views: &ScopedViews<'_>) -> bool {
    let Decoded::Root(root) = decode_v2(artifact) else {
        return true;
    };
    let EntityRoot::V2(entity) = *root else {
        return true;
    };
    matches!(
        views.known(artifact).catalog().object_type_named(entity.object_type.name.as_str()),
        Some(Ok(object)) if !object.lifecycles.is_empty()
    )
}

/// Every writer of the installed and candidate closure that targets a type a
/// pinned profile protects, with the analyzer that decides it and the
/// [`Grade`] of each governing law of its target (PINNED-PRESERVATION-1). A
/// writer whose analyzer is [`Analyzer::None`] is refused as unknown by
/// [`check_core_preservation_set`]; a [`Grade::Proved`] pair holds in every
/// set that check admits, a [`Grade::Refuted`] pair is a violation that check
/// refuses, and a [`Grade::CommitChecked`] pair names the commit-time check
/// that refuses a violating write.
#[must_use]
pub fn protected_writer_inventory(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<WriterCoverage> {
    let base = context.base;
    let interfaces = collect_interfaces(base, artifacts);
    let base_laws: Vec<(&ArtifactEnvelope, LawIR)> = base
        .iter()
        .filter_map(|artifact| decode_law(artifact).map(|law| (artifact, law)))
        .collect();
    let candidate_laws: Vec<(&ArtifactEnvelope, LawIR)> = artifacts
        .iter()
        .filter_map(|artifact| decode_law(artifact).map(|law| (artifact, law)))
        .collect();
    let mut ignored = Vec::new();
    let protected = profile::protection(base, artifacts, &mut ignored);
    let laws = InForce {
        interfaces: &interfaces,
        base_laws: &base_laws,
        candidate_laws: &candidate_laws,
        protected: &protected,
        rule_index: RefCell::default(),
    };
    let views = ScopedViews::new(artifacts, base, context.registry);
    let mut writers = closure::base_writers(base);
    writers.extend(artifacts);
    let mut inventory = closure::inventory(&writers, &laws, &views);
    let mut decided = Decided::default();
    check_writers(&writers, &laws, &views, &mut Vec::new(), &mut decided);
    decided.grade(&mut inventory);
    inventory
}

fn collect_interfaces(
    base: &[ArtifactEnvelope],
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<InterfaceName, InterfaceDef> {
    let mut interfaces = BTreeMap::new();
    for artifact in base.iter().chain(artifacts.iter()) {
        if let Decoded::Root(root) = decode_v2(artifact)
            && let EntityRoot::V2Interface(iface) = *root
        {
            interfaces
                .entry(iface.interface.name.clone())
                .or_insert(iface.interface);
        }
    }
    interfaces
}

pub(crate) fn interface_lineage<'a>(
    start: &'a InterfaceName,
    interfaces: &'a BTreeMap<InterfaceName, InterfaceDef>,
) -> Vec<&'a InterfaceDef> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(name) = stack.pop() {
        if !seen.insert(name) {
            continue;
        }
        if let Some(def) = interfaces.get(name) {
            result.push(def);
            for parent in def.extends.iter().rev() {
                stack.push(parent);
            }
        }
    }
    result
}

pub(crate) fn governing_core_rules(
    object_type: &EffectiveObjectType,
    interfaces: &BTreeMap<InterfaceName, InterfaceDef>,
    applicable_laws: &[&LawIR],
    protected: &Protection,
) -> Vec<GoverningCoreRule> {
    let mut rules = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for iface_name in &object_type.interfaces {
        if !protected.name(iface_name.as_str()) {
            continue;
        }
        for def in interface_lineage(iface_name, interfaces) {
            if !protected.name(def.name.as_str()) {
                continue;
            }
            for invariant in &def.invariants {
                push_core_invariant(&def.name, invariant, &mut seen_ids, &mut rules);
            }
        }
    }

    for &law in applicable_laws {
        let expected = match law.modality {
            LawModality::Always {} => true,
            LawModality::Never {} => false,
            LawModality::Eventually {} | LawModality::Until { .. } => continue,
        };
        if let LawResponse::Predicate { expression } = &law.response
            && seen_ids.insert(law.id.clone())
        {
            rules.push(GoverningCoreRule {
                id: law.id.clone(),
                condition: law.condition.as_ref().map(|c| c.as_str().to_owned()),
                expression: expression.as_str().to_owned(),
                core: None,
                expected,
                compiled_condition: OnceCell::new(),
                compiled_response: OnceCell::new(),
                single_hop_fields: OnceCell::new(),
            });
        }
    }

    rules
}

fn push_core_invariant(
    interface_name: &InterfaceName,
    invariant: &Invariant,
    seen_ids: &mut BTreeSet<String>,
    rules: &mut Vec<GoverningCoreRule>,
) {
    let rule_id = format!("{}.{}", interface_name.as_str(), invariant.id.as_str());
    if seen_ids.insert(rule_id.clone()) {
        rules.push(GoverningCoreRule {
            id: rule_id,
            condition: None,
            expression: crate::lifecycle_guard::fingerprint(&invariant.rule.program)
                .unwrap_or_else(|_| "invalid-core-invariant".to_owned()),
            core: Some(invariant.rule.program.clone()),
            expected: true,
            compiled_condition: OnceCell::new(),
            compiled_response: OnceCell::new(),
            single_hop_fields: OnceCell::new(),
        });
    }
}

/// Constitutional non-defeasibility: downstream packs cannot shadow, replace,
/// add exceptions to, defeat, or directly contradict a `core.*` law.
fn check_constitutional_non_defeasibility(
    artifacts: &[ArtifactEnvelope],
    base_laws: &[(&ArtifactEnvelope, LawIR)],
    candidate_laws: &[(&ArtifactEnvelope, LawIR)],
    protected: &Protection,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    let core_laws_by_id: BTreeMap<&str, &LawIR> = base_laws
        .iter()
        .filter(|(_, law)| protected.law(&law.id))
        .map(|(_, law)| (law.id.as_str(), law))
        .collect();
    let all_core_laws: Vec<&LawIR> = base_laws
        .iter()
        .chain(candidate_laws.iter())
        .map(|(_, law)| law)
        .filter(|law| protected.law(&law.id))
        .collect();

    for (artifact, law) in candidate_laws {
        check_candidate_law_defeat(
            artifact,
            law,
            &core_laws_by_id,
            &all_core_laws,
            protected,
            views,
            findings,
        );
    }

    for artifact in artifacts {
        check_normative_extension_defeat(artifact, &core_laws_by_id, protected, findings);
    }
}

fn check_candidate_law_defeat(
    artifact: &ArtifactEnvelope,
    law: &LawIR,
    core_laws_by_id: &BTreeMap<&str, &LawIR>,
    all_core_laws: &[&LawIR],
    protected: &Protection,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    let is_core_artifact = protected.member(&artifact.artifact_id);

    if protected.law(&law.id) && !is_core_artifact {
        let reason = format!(
            "non-core artifact {:?} cannot declare or shadow constitutional law {:?}",
            artifact.artifact_id, law.id
        );
        findings.push(defeat_finding(
            artifact,
            "/payload/id",
            &law.id,
            &law.id,
            reason,
        ));
    }

    if let Some(installed) = core_laws_by_id.get(law.id.as_str())
        && *installed != law
    {
        let reason = if installed.exceptions == law.exceptions {
            format!(
                "installed core law {:?} is constitutional and cannot be weakened or replaced",
                installed.id
            )
        } else {
            format!(
                "installed core law {:?} is non-defeasible; downstream artifacts cannot add or alter its exceptions",
                installed.id
            )
        };
        findings.push(defeat_finding(
            artifact,
            "/payload/id",
            &law.id,
            &installed.id,
            reason,
        ));
    }

    for (index, exception) in law.exceptions.iter().enumerate() {
        if protected.law(&exception.overrides)
            && (!is_core_artifact || core_laws_by_id.contains_key(exception.overrides.as_str()))
        {
            let reason = format!(
                "exception {:?} attempts to override constitutional core law {:?}",
                exception.id, exception.overrides
            );
            findings.push(defeat_finding(
                artifact,
                &format!("/payload/exceptions/{index}/overrides"),
                &law.id,
                &exception.overrides,
                reason,
            ));
        }
    }

    if !is_core_artifact {
        let catalog = views.known(artifact).catalog();
        let candidate_targets = catalog.target_types(&law.subject);
        for core_law in all_core_laws {
            if core_law.id == law.id || !contradicts_core_modality(core_law, law) {
                continue;
            }
            let overlaps = core_law.subject == law.subject
                || match (catalog.target_types(&core_law.subject), &candidate_targets) {
                    (Some(core_t), Some(cand_t)) => !core_t.is_disjoint(cand_t),
                    (Some(_), None) | (None, Some(_) | None) => false,
                };
            if overlaps {
                let reason = format!(
                    "downstream law {:?} directly contradicts constitutional core law {:?} on subject {:?}",
                    law.id, core_law.id, law.subject
                );
                findings.push(defeat_finding(
                    artifact,
                    "/payload/modality",
                    &law.id,
                    &core_law.id,
                    reason,
                ));
            }
        }
    }
}

fn defeat_finding(
    artifact: &ArtifactEnvelope,
    pointer: &str,
    offending_law_id: &str,
    core_law_id: &str,
    reason: String,
) -> Diagnostic {
    finding(
        codes::CONSTITUTIONAL_DEFEAT,
        artifact,
        pointer,
        reason.clone(),
        Some(DiagnosticWitness::core_law_weakening(
            artifact.artifact_id.as_str(),
            offending_law_id,
            core_law_id,
            reason,
        )),
    )
}

fn contradicts_core_modality(core_law: &LawIR, candidate: &LawIR) -> bool {
    let opposite = matches!(
        (&core_law.modality, &candidate.modality),
        (LawModality::Always {}, LawModality::Never {})
            | (LawModality::Never {}, LawModality::Always {})
    );
    if !opposite {
        return false;
    }
    let same_condition = match (&core_law.condition, &candidate.condition) {
        (None, None) => true,
        (Some(a), Some(b)) => a.as_str().trim() == b.as_str().trim(),
        (Some(_), None) | (None, Some(_)) => false,
    };
    if !same_condition {
        return false;
    }
    let (
        LawResponse::Predicate { expression: core_e },
        LawResponse::Predicate { expression: cand_e },
    ) = (&core_law.response, &candidate.response)
    else {
        return false;
    };
    core_e.as_str().trim() == cand_e.as_str().trim()
}

fn check_normative_extension_defeat(
    artifact: &ArtifactEnvelope,
    core_laws_by_id: &BTreeMap<&str, &LawIR>,
    protected: &Protection,
    findings: &mut Vec<Diagnostic>,
) {
    let payload_json = artifact.payload.to_json_value();
    let Some(normative) = payload_json
        .as_object()
        .and_then(|object| object.get("extensions"))
        .and_then(JsonValue::as_object)
        .and_then(|extensions| extensions.get(NORMATIVE_SLOT))
    else {
        return;
    };
    if let Ok(slot_value) = serde_json::to_value(normative)
        && let Ok(rules) = decode_slot(&slot_value)
    {
        check_typed_normative_rules(artifact, &rules, core_laws_by_id, protected, findings);
        return;
    }
    check_untyped_normative_rules(artifact, normative, core_laws_by_id, protected, findings);
}

fn check_typed_normative_rules(
    artifact: &ArtifactEnvelope,
    rules: &[DeonticRule],
    core_laws_by_id: &BTreeMap<&str, &LawIR>,
    protected: &Protection,
    findings: &mut Vec<Diagnostic>,
) {
    let is_core_artifact = protected.member(&artifact.artifact_id);
    for (index, rule) in rules.iter().enumerate() {
        let rule_id = rule.law.id.as_str();
        let pointer = format!("/payload/extensions/norn.normative~11.0.0/{index}");
        let mut reported_non_core_defeat = false;

        if protected.law(rule_id) {
            for winner in &rule.defeated_by {
                if !protected.law(winner) {
                    reported_non_core_defeat = true;
                    let reason = format!(
                        "constitutional core rule {rule_id:?} cannot be defeated by non-core rule {winner:?}"
                    );
                    findings.push(defeat_finding(artifact, &pointer, winner, rule_id, reason));
                }
            }
        }

        for exception in rule.exceptions.iter().chain(rule.law.exceptions.iter()) {
            if protected.law(&exception.overrides)
                && (!is_core_artifact || core_laws_by_id.contains_key(exception.overrides.as_str()))
            {
                let reason = format!(
                    "normative rule {rule_id:?} declares exception {:?} overriding constitutional core law {:?}",
                    exception.id, exception.overrides
                );
                findings.push(defeat_finding(
                    artifact,
                    &pointer,
                    rule_id,
                    &exception.overrides,
                    reason,
                ));
            }
        }

        if rule.modality == DeonticModality::Permission && protected.law(rule_id) {
            let reason = format!(
                "normative permission {rule_id:?} cannot defeat or relax constitutional core law {rule_id:?}"
            );
            findings.push(defeat_finding(artifact, &pointer, rule_id, rule_id, reason));
        } else if !is_core_artifact && protected.law(rule_id) && !reported_non_core_defeat {
            let reason = format!(
                "non-core artifact {:?} cannot declare or shadow constitutional core rule {rule_id:?}",
                artifact.artifact_id
            );
            findings.push(defeat_finding(artifact, &pointer, rule_id, rule_id, reason));
        }
    }
}

fn check_untyped_normative_rules(
    artifact: &ArtifactEnvelope,
    normative: &JsonValue,
    core_laws_by_id: &BTreeMap<&str, &LawIR>,
    protected: &Protection,
    findings: &mut Vec<Diagnostic>,
) {
    let is_core_artifact = protected.member(&artifact.artifact_id);
    let rules: Vec<&JsonValue> = match normative {
        JsonValue::Array(items) => items.iter().collect(),
        JsonValue::Object(obj) => match obj.get("rules") {
            Some(JsonValue::Array(items)) => items.iter().collect(),
            Some(
                JsonValue::Null
                | JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_)
                | JsonValue::Object(_),
            )
            | None => vec![normative],
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {
            Vec::new()
        }
    };
    for (index, rule) in rules.into_iter().enumerate() {
        let Some(obj) = rule.as_object() else {
            continue;
        };
        let rule_id = obj
            .get("law")
            .and_then(JsonValue::as_object)
            .and_then(|law| law.get("id"))
            .and_then(JsonValue::as_string)
            .or_else(|| obj.get("id").and_then(JsonValue::as_string))
            .unwrap_or(&artifact.artifact_id);
        let pointer = format!("/payload/extensions/norn.normative~11.0.0/{index}");
        let mut reported_non_core_defeat = false;

        if protected.law(rule_id)
            && let Some(JsonValue::Array(winners)) = obj.get("defeatedBy")
        {
            for winner in winners.iter().filter_map(JsonValue::as_string) {
                if !protected.law(winner) {
                    reported_non_core_defeat = true;
                    let reason = format!(
                        "constitutional core rule {rule_id:?} cannot be defeated by non-core rule {winner:?}"
                    );
                    findings.push(defeat_finding(artifact, &pointer, winner, rule_id, reason));
                }
            }
        }

        let rule_exceptions = obj.get("exceptions").and_then(JsonValue::as_array);
        let law_exceptions = obj
            .get("law")
            .and_then(JsonValue::as_object)
            .and_then(|law| law.get("exceptions"))
            .and_then(JsonValue::as_array);
        for exception in rule_exceptions
            .into_iter()
            .flatten()
            .chain(law_exceptions.into_iter().flatten())
        {
            if let Some(overrides) = exception
                .as_object()
                .and_then(|ex| ex.get("overrides"))
                .and_then(JsonValue::as_string)
                && protected.law(overrides)
                && (!is_core_artifact || core_laws_by_id.contains_key(overrides))
            {
                let reason = format!(
                    "normative rule {rule_id:?} declares an exception overriding constitutional core law {overrides:?}"
                );
                findings.push(defeat_finding(
                    artifact, &pointer, rule_id, overrides, reason,
                ));
            }
        }

        let is_permission = obj
            .get("modality")
            .and_then(JsonValue::as_string)
            .is_some_and(|m| m.eq_ignore_ascii_case("permission"));
        if is_permission && protected.law(rule_id) {
            let reason = format!(
                "normative permission {rule_id:?} cannot defeat or relax constitutional core law {rule_id:?}"
            );
            findings.push(defeat_finding(artifact, &pointer, rule_id, rule_id, reason));
        } else if !is_core_artifact && protected.law(rule_id) && !reported_non_core_defeat {
            let reason = format!(
                "non-core artifact {:?} cannot declare or shadow constitutional core rule {rule_id:?}",
                artifact.artifact_id
            );
            findings.push(defeat_finding(artifact, &pointer, rule_id, rule_id, reason));
        }
    }
}

/// Verify that every candidate concrete concept specializing `core.*` enrolls
/// every applicable `core.*` law in its effective law closure and binds the
/// law's predicates cleanly against the concrete subtype environment.
fn check_core_law_enrollment(
    artifacts: &[ArtifactEnvelope],
    base_laws: &[(&ArtifactEnvelope, LawIR)],
    candidate_laws: &[(&ArtifactEnvelope, LawIR)],
    protected: &Protection,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    let core_laws: Vec<&LawIR> = base_laws
        .iter()
        .chain(candidate_laws.iter())
        .map(|(_, law)| law)
        .filter(|law| protected.law(&law.id))
        .collect();
    if core_laws.is_empty() {
        return;
    }

    for artifact in artifacts {
        let Decoded::Root(root) = decode_v2(artifact) else {
            continue;
        };
        let EntityRoot::V2(object_root) = *root else {
            continue;
        };
        let type_name = object_root.object_type.name.as_str();
        let view = views.known(artifact);
        let catalog = view.catalog();
        let Some(Ok(effective)) = catalog.object_type_named(type_name) else {
            continue;
        };
        let core_ifaces: BTreeSet<&str> = effective
            .interfaces
            .iter()
            .map(InterfaceName::as_str)
            .filter(|name| protected.name(name))
            .collect();
        let lineage: BTreeSet<&str> = effective
            .lineage
            .iter()
            .map(norn_ir::ObjectTypeName::as_str)
            .collect();
        if core_ifaces.is_empty() && !lineage.iter().any(|n| protected.name(n)) {
            continue;
        }
        let bound_env = view
            .env()
            .and_then(|env| env.clone().bind_self(&effective.name).ok());
        for law in &core_laws {
            let subject = law.subject.as_str();
            if !core_ifaces.contains(subject) && !lineage.contains(subject) {
                continue;
            }
            if !catalog
                .target_types(subject)
                .is_some_and(|targets| targets.contains(type_name))
            {
                let reason = format!(
                    "concept {type_name:?} specializes {subject:?} but failed to enroll core law {:?} in its effective law closure",
                    law.id
                );
                findings.push(finding(
                    codes::ENROLLMENT_GAP,
                    artifact,
                    "/payload/objectType/implements",
                    reason.clone(),
                    Some(DiagnosticWitness::core_law_weakening(
                        artifact.artifact_id.as_str(),
                        type_name,
                        law.id.as_str(),
                        reason,
                    )),
                ));
                continue;
            }
            let Some(env) = bound_env.as_ref() else {
                continue;
            };
            let relaxed = effective
                .interfaces
                .iter()
                .find(|iface| iface.as_str() == subject && protected.name(iface.as_str()))
                .and_then(|iface| view.env()?.clone().bind_interface_self(iface).ok())
                .is_some_and(|iface_env| interface_law_strictly_valid(law, &iface_env));
            check_law_binding_on_subtype(artifact, type_name, law, env, relaxed, findings);
        }
    }
}

fn law_predicate_slots(law: &LawIR) -> Vec<(&'static str, &str, bool)> {
    let mut exprs = Vec::new();
    if let Some(cond) = &law.condition {
        exprs.push(("condition", cond.as_str(), false));
    }
    for exception in &law.exceptions {
        exprs.push(("exception", exception.condition.as_str(), true));
    }
    if let LawModality::Until { predicate } = &law.modality {
        exprs.push(("until", predicate.as_str(), false));
    }
    if let LawResponse::Predicate { expression } = &law.response {
        exprs.push(("response", expression.as_str(), true));
    }
    exprs
}

fn interface_law_strictly_valid(law: &LawIR, env: &norn_expr::ZenTypeEnv) -> bool {
    let compiled_condition = if let Some(cond) = &law.condition {
        let Ok(compiled) = Expression::compile(cond.as_str()) else {
            return false;
        };
        Some(compiled)
    } else {
        None
    };
    for (_, source, guarded) in law_predicate_slots(law) {
        let Ok(compiled) = Expression::compile(source) else {
            return false;
        };
        let ok = if guarded && let Some(cond) = &compiled_condition {
            norn_expr::check_expression_under(&compiled, cond, env, &Type::Bool).is_ok()
        } else {
            norn_expr::check_expression(&compiled, env, &Type::Bool).is_ok()
        };
        if !ok {
            return false;
        }
    }
    true
}

fn check_law_binding_on_subtype(
    artifact: &ArtifactEnvelope,
    type_name: &str,
    law: &LawIR,
    env: &norn_expr::ZenTypeEnv,
    relaxed: bool,
    findings: &mut Vec<Diagnostic>,
) {
    let compiled_condition = law
        .condition
        .as_ref()
        .and_then(|cond| Expression::compile(cond.as_str()).ok());
    for (slot, source, guarded) in law_predicate_slots(law) {
        let Ok(compiled) = Expression::compile(source) else {
            continue;
        };
        let checked = match (relaxed, guarded, &compiled_condition) {
            (true, true, Some(cond)) => {
                norn_expr::check_inherited_expression_under(&compiled, cond, env, &Type::Bool)
            }
            (true, _, _) => norn_expr::check_inherited_expression(&compiled, env, &Type::Bool),
            (false, true, Some(cond)) => {
                norn_expr::check_expression_under(&compiled, cond, env, &Type::Bool)
            }
            (false, _, _) => norn_expr::check_expression(&compiled, env, &Type::Bool),
        };
        if let Err(errors) = checked {
            let detail = errors.first().map_or_else(
                || "type error binding core law on subtype".to_owned(),
                |err| err.message.clone(),
            );
            let reason = format!(
                "inherited core law {:?} ({slot}) fails to bind on specializing concept {type_name:?}: {detail}",
                law.id
            );
            findings.push(finding(
                codes::ENROLLMENT_GAP,
                artifact,
                "/payload/objectType/implements",
                reason.clone(),
                Some(DiagnosticWitness::core_law_weakening(
                    artifact.artifact_id.as_str(),
                    type_name,
                    law.id.as_str(),
                    reason,
                )),
            ));
            break;
        }
    }
}
