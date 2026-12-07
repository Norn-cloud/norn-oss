//! PINNED-PRESERVATION-1 (decision 2026-11-29, proof order step 3; #1450
//! item 9): pinned-profile preservation over every writer of the installed
//! and candidate closure.
//!
//! A *writer* is anything that can put a value on an object of a protected
//! type (one that implements or is a pinned profile's interface or object
//! type). [`inventory`] lists each writer of the closure that targets a
//! protected type with the analyzer that decides it:
//!
//! | writer | analyzer |
//! |---|---|
//! | action `upsert_input_object` / `fire_transition` | [`super::writers`] (bounded, finite) |
//! | action `mutate_parent_with_rows` | none: **unknown** |
//! | rule (decide graph) | [`super::eval::check_rule_literal_writes`] |
//! | lifecycle transition | [`super::lifecycle`] (exhaustive finite) |
//! | mapping (`MappingIR` object map) | [`super::mapping::check_mapping_writers`] |
//! | connector field mapping | commit-checked: it fixes no value |
//! | customization overlay | none: **unknown** |
//! | extension (migration backfill of a default) | [`check_migration_backfills`] |
//!
//! Timers are not writers of their own: a timer fires back into the rule that
//! scheduled it, which is inventoried. An upgrade is a candidate version of an
//! installed artifact, so its writers are candidate writers.
//!
//! Every analyzer answers *violated* (refused, with a witness), *unknown*
//! (refused: [`super::codes::PRESERVATION_UNKNOWN`]) or *preserved*. A writer
//! kind with no analyzer, or an exhausted budget, is unknown: never a silent
//! pass.
//!
//! Each (writer, governing law) pair carries a [`Grade`]: **proved** when the
//! writer's analyzer decided the pair at admission (a set is admitted only if
//! the writer preserves the law), **commit-checked** when the law reads a
//! member the writer takes from caller or source input, or reads through a
//! link, and **unknown** when no analyzer covers the writer kind. A
//! commit-checked pair names the [`CommitCheck`] that refuses a violating
//! write when it commits, so no pair passes silently.
//!
//! Installed (base) writers are re-analyzed when the candidates can change
//! what they must preserve (a pin, a law, an interface, an extension or a
//! property catalog), against the full closure and against the base alone;
//! only findings the candidates introduce are reported, so a candidate that
//! breaks an installed writer indirectly is refused.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use norn_expr::Value;
use norn_ir::mapping::MappingIr;
use norn_ir::{
    ActionEffectProgram, ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityRoot, InterfaceDef,
    InterfaceName, LawIR,
};

use super::eval::{
    EvalStop, WORK_BUDGET, evaluate_core_rule, expr_value_to_string, rule_single_hop_fields,
    serde_value_to_expr,
};
use super::profile::Protection;
use super::{GoverningCoreRule, codes, decode_action, finding, governing_core_rules};
use crate::entity_artifacts::{Decoded, decode_v2};
use crate::entity_scopes::ScopedViews;
use crate::{Diagnostic, DiagnosticWitness, EffectiveCatalog, EffectiveObjectType};

/// The laws in force for one analysis: protection, interfaces and laws.
pub(super) struct InForce<'l, 'a> {
    pub(super) interfaces: &'l BTreeMap<InterfaceName, InterfaceDef>,
    pub(super) base_laws: &'l [(&'a ArtifactEnvelope, LawIR)],
    pub(super) candidate_laws: &'l [(&'a ArtifactEnvelope, LawIR)],
    pub(super) protected: &'l Protection,
    pub(super) rule_index: RefCell<BTreeMap<*const EffectiveCatalog, ScopeRules<'l>>>,
}

#[derive(Default)]
pub(super) struct ScopeRules<'a> {
    laws: BTreeMap<String, Vec<&'a LawIR>>,
    by_object: BTreeMap<*const EffectiveObjectType, Rc<[GoverningCoreRule]>>,
}

impl<'l> InForce<'l, '_> {
    pub(super) fn rules(
        &self,
        effective: &EffectiveObjectType,
        catalog: &EffectiveCatalog,
    ) -> Rc<[GoverningCoreRule]> {
        let mut index = self.rule_index.borrow_mut();
        let scoped = index
            .entry(std::ptr::from_ref(catalog))
            .or_insert_with(|| self.index_laws(catalog));
        Rc::clone(
            scoped
                .by_object
                .entry(std::ptr::from_ref(effective))
                .or_insert_with(|| {
                    let applicable = scoped
                        .laws
                        .get(effective.name.as_str())
                        .map_or(&[][..], Vec::as_slice);
                    governing_core_rules(effective, self.interfaces, applicable, self.protected)
                        .into()
                }),
        )
    }

    fn index_laws(&self, catalog: &EffectiveCatalog) -> ScopeRules<'l> {
        let mut index = ScopeRules::default();
        let mut targets = BTreeMap::new();
        for (_, law) in self.base_laws.iter().chain(self.candidate_laws) {
            if !self.protected.law(&law.id) && !self.protected.name(&law.subject) {
                continue;
            }
            let targets = targets
                .entry(law.subject.as_str())
                .or_insert_with(|| catalog.target_types(&law.subject));
            if let Some(targets) = targets {
                for target in targets.iter() {
                    index.laws.entry(target.clone()).or_default().push(law);
                }
            }
        }
        index
    }

    pub(super) fn protects(&self, effective: &EffectiveObjectType) -> bool {
        self.protected.name(effective.name.as_str())
            || effective
                .lineage
                .iter()
                .any(|name| self.protected.name(name.as_str()))
            || effective
                .interfaces
                .iter()
                .any(|name| self.protected.name(name.as_str()))
    }
}

/// The analyzer that decides one writer kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Analyzer {
    /// Bounded finite evaluation of an action's post-state.
    Action,
    /// Literal fact writes of a decide-graph rule.
    RuleLiteral,
    /// Exhaustive finite lifecycle soundness.
    Lifecycle,
    /// Fixed and finitely coded members of a mapping's object map.
    Mapping,
    /// Defaults an extension backfills onto installed objects.
    MigrationBackfill,
    /// The writer fixes no value; the kernel commit check decides.
    CommitChecked,
    /// No analyzer: the writer answers unknown and is refused.
    None,
}

impl Analyzer {
    /// The commit-time check that decides a law this analyzer cannot decide
    /// from the definitions; `None` for a writer kind with no analyzer.
    const fn commit_check(self) -> Option<CommitCheck> {
        match self {
            Self::Action | Self::RuleLiteral | Self::Lifecycle => Some(CommitCheck::Command),
            Self::Mapping | Self::CommitChecked => Some(CommitCheck::Observed),
            Self::MigrationBackfill => Some(CommitCheck::Migration),
            Self::None => None,
        }
    }
}

/// A commit-time check that refuses a write violating a governing law.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommitCheck {
    /// A command commit: `norn_kernel::check_commit` refuses a commit whose
    /// surviving subjects violate a governing law (its step 7, *laws*).
    Command,
    /// An observed (ingested) commit: the kernel records each governing-law
    /// failure of the observed row as a finding
    /// (`norn_kernel::snapshot_observe::observation_rule_findings`), and an
    /// integrity finding quarantines the observation
    /// (`norn_kernel::snapshot_observe::finding_quarantines`): it never
    /// becomes trusted state.
    Observed,
    /// A definition install: `norn-cell`'s fail-closed live-data check of
    /// the model migration (`migration::preflight_model_migration`).
    Migration,
}

impl CommitCheck {
    /// The check's stable name.
    #[must_use]
    pub const fn check(self) -> &'static str {
        match self {
            Self::Command => "norn_kernel::check_commit",
            Self::Observed => "norn_kernel::snapshot_observe::observation_rule_findings",
            Self::Migration => "norn_cell::migration::preflight_model_migration",
        }
    }
}

/// How one (writer, governing law) pair is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    /// The writer's analyzer decided the pair at admission: a set is
    /// admitted only if the writer preserves the law.
    Proved,
    /// The law reads a member the writer takes from caller or source input,
    /// or reads through a link; the named check refuses a violating write.
    CommitChecked(CommitCheck),
    /// The writer's analyzer found a violation at admission
    /// ([`super::codes::PRESERVATION_VIOLATED`]): admission refuses the set.
    Refuted,
    /// No analyzer covers the writer kind, or the analyzer could not decide
    /// the pair; admission refuses it.
    Unknown,
}

/// The grade of one governing law of a writer's target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LawGrade {
    /// The governing law (`<interface>.<law>` or the law artifact's id).
    pub law: String,
    /// How the pair is decided.
    pub grade: Grade,
}

/// One writer of the closure that targets a protected type.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WriterCoverage {
    /// The writing artifact.
    pub artifact_id: String,
    /// The writer within it (`action`, `map:<id>`, `transition:<p>`, ...).
    pub writer: String,
    /// The protected object type it writes.
    pub target: String,
    /// What decides it.
    pub analyzer: Analyzer,
    /// Every governing law of the target, graded.
    pub laws: Vec<LawGrade>,
}

/// What one analyzer run concluded for one (writer, law) pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Outcome {
    /// Every evaluated case preserved the law.
    Preserved,
    /// The analyzer could not decide a case.
    Undecided,
    /// A case violated the law.
    Violated,
}

impl Outcome {
    /// The outcome of evaluating one law on one decided state.
    pub(super) const fn of_eval(result: Result<bool, EvalStop>) -> Self {
        match result {
            Ok(true) => Self::Preserved,
            Ok(false) => Self::Violated,
            Err(_) => Self::Undecided,
        }
    }

    /// The outcome the findings an analyzer pushed for one pair imply.
    pub(super) fn of(findings: &[Diagnostic]) -> Self {
        if findings
            .iter()
            .any(|finding| finding.code.as_str() == super::codes::PRESERVATION_VIOLATED)
        {
            Self::Violated
        } else if findings.iter().any(Diagnostic::is_error) {
            Self::Undecided
        } else {
            Self::Preserved
        }
    }
}

/// The (artifact, writer, law) triples an analyzer evaluated at admission,
/// with the worst outcome of each.
#[derive(Default)]
pub(super) struct Decided(BTreeMap<(String, String, String), Outcome>);

impl Decided {
    /// Record what evaluating `writer` of `artifact` against `law` concluded.
    pub(super) fn record(&mut self, artifact: &str, writer: &str, law: &str, outcome: Outcome) {
        let slot = self
            .0
            .entry((artifact.to_owned(), writer.to_owned(), law.to_owned()))
            .or_insert(outcome);
        *slot = (*slot).max(outcome);
    }

    fn outcome(&self, artifact: &str, writer: &str, law: &str) -> Option<Outcome> {
        self.0
            .get(&(artifact.to_owned(), writer.to_owned(), law.to_owned()))
            .copied()
    }

    /// Grade every commit-checked pair of `inventory` this run evaluated:
    /// proved only when every evaluated case preserved the law.
    pub(super) fn grade(&self, inventory: &mut [WriterCoverage]) {
        for coverage in inventory {
            for law in &mut coverage.laws {
                if !matches!(law.grade, Grade::CommitChecked(_)) {
                    continue;
                }
                law.grade = match self.outcome(&coverage.artifact_id, &coverage.writer, &law.law) {
                    Some(Outcome::Preserved) => Grade::Proved,
                    Some(Outcome::Violated) => Grade::Refuted,
                    Some(Outcome::Undecided) => Grade::Unknown,
                    None => law.grade,
                };
            }
        }
    }
}

fn object_type_of<'c>(
    catalog: &'c EffectiveCatalog,
    name: &str,
) -> Option<&'c EffectiveObjectType> {
    catalog.object_type_named(name).and_then(Result::ok)
}

pub(super) fn mapping_payload(artifact: &ArtifactEnvelope) -> Option<MappingIr> {
    let ArtifactPayload::Mapping(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

fn customization_target(artifact: &ArtifactEnvelope) -> Option<(String, String)> {
    if artifact.kind() != ArtifactKind::Customization {
        return None;
    }
    let payload = serde_json::to_value(artifact.payload.to_json_value()).ok()?;
    let target = payload.get("targetArtifact")?;
    let kind = payload
        .get("overlay")
        .and_then(|overlay| overlay.get("kind"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some((target.get("artifactId")?.as_str()?.to_owned(), kind))
}

/// Collects the protected writers of one artifact.
struct Recorder<'r, 'l, 'a> {
    out: &'r mut Vec<WriterCoverage>,
    artifact_id: &'r str,
    laws: &'r InForce<'l, 'a>,
    catalog: &'r EffectiveCatalog,
}

impl Recorder<'_, '_, '_> {
    fn push(&mut self, writer: String, target: &EffectiveObjectType, analyzer: Analyzer) {
        if !self.laws.protects(target) {
            return;
        }
        let grade = analyzer
            .commit_check()
            .map_or(Grade::Unknown, Grade::CommitChecked);
        let mut laws: Vec<LawGrade> = self
            .laws
            .rules(target, self.catalog)
            .iter()
            .map(|rule| LawGrade {
                law: rule.id.clone(),
                grade,
            })
            .collect();
        laws.sort();
        laws.dedup();
        self.push_graded(writer, target.name.as_str(), analyzer, laws);
    }

    fn push_graded(
        &mut self,
        writer: String,
        target: &str,
        analyzer: Analyzer,
        laws: Vec<LawGrade>,
    ) {
        self.out.push(WriterCoverage {
            artifact_id: self.artifact_id.to_owned(),
            writer,
            target: target.to_owned(),
            analyzer,
            laws,
        });
    }
}

/// Every writer of `writers` that targets a protected type, with its analyzer.
pub(super) fn inventory(
    writers: &[&ArtifactEnvelope],
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
) -> Vec<WriterCoverage> {
    let mut out = Vec::new();
    for artifact in writers {
        let catalog = views.known(artifact).catalog();
        let mut recorder = Recorder {
            out: &mut out,
            artifact_id: artifact.artifact_id.as_str(),
            laws,
            catalog,
        };
        if let Some(root) = decode_action(artifact) {
            let (kind, analyzer) = match &root.effect_program {
                Some(
                    ActionEffectProgram::UpsertInputObject { object_kind, .. }
                    | ActionEffectProgram::FireTransition { object_kind, .. },
                ) => (Some(object_kind), Analyzer::Action),
                Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
                    (Some(object_kind), Analyzer::None)
                }
                None => (None, Analyzer::Action),
            };
            if let Some(target) = kind.and_then(|kind| object_type_of(catalog, kind)) {
                recorder.push("action".to_owned(), target, analyzer);
            }
            continue;
        }
        match artifact.kind() {
            ArtifactKind::Rule => {
                for write in crate::lifecycle_writes::extract_literal_fact_writes(artifact) {
                    if let Some(target) = write
                        .object_type
                        .as_deref()
                        .and_then(|name| object_type_of(catalog, name))
                    {
                        recorder.push(
                            format!("rule:{}", write.pointer),
                            target,
                            Analyzer::RuleLiteral,
                        );
                    }
                }
            }
            ArtifactKind::Mapping => {
                for map in mapping_payload(artifact).map_or_default(|m| m.maps) {
                    if let Some(Ok(target)) = catalog.object_type(&map.target.entity) {
                        recorder.push(format!("map:{}", map.id), target, Analyzer::Mapping);
                    }
                }
            }
            ArtifactKind::Connector => connector_writers(artifact, catalog, &mut recorder),
            ArtifactKind::Customization => {
                if let Some((target_id, kind)) = customization_target(artifact)
                    && kind != "widget"
                {
                    if let Some(Ok(target)) = catalog.object_type(&target_id) {
                        recorder.push(format!("overlay:{kind}"), target, Analyzer::None);
                    } else if laws.protected.member(&target_id) {
                        recorder.push_graded(
                            format!("overlay:{kind}"),
                            &target_id,
                            Analyzer::None,
                            Vec::new(),
                        );
                    }
                }
            }
            ArtifactKind::Entity => entity_writers(artifact, catalog, &mut recorder),
            ArtifactKind::Relation
            | ArtifactKind::Action
            | ArtifactKind::Widget
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Policy
            | ArtifactKind::Derived
            | ArtifactKind::SourceSchema
            | ArtifactKind::Law
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

fn connector_writers(
    artifact: &ArtifactEnvelope,
    catalog: &EffectiveCatalog,
    recorder: &mut Recorder<'_, '_, '_>,
) {
    let payload = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or_default();
    for mapping in payload
        .get("mappings")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(target) = mapping
            .get("targetObjectKind")
            .and_then(serde_json::Value::as_str)
            .and_then(|name| object_type_of(catalog, name))
        {
            let resource = mapping
                .get("resourceId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            recorder.push(
                format!("connector:{resource}"),
                target,
                Analyzer::CommitChecked,
            );
        }
    }
}

fn entity_writers(
    artifact: &ArtifactEnvelope,
    catalog: &EffectiveCatalog,
    recorder: &mut Recorder<'_, '_, '_>,
) {
    let Decoded::Root(root) = decode_v2(artifact) else {
        return;
    };
    match *root {
        EntityRoot::V2(object) => {
            let Some(target) = object_type_of(catalog, object.object_type.name.as_str()) else {
                return;
            };
            for machine in &target.lifecycles {
                for transition in &machine.lifecycle.transitions {
                    let writer = format!(
                        "transition:{}.{}",
                        machine.lifecycle.property.as_str(),
                        transition.id.as_str()
                    );
                    recorder.push(writer, target, Analyzer::Lifecycle);
                }
            }
        }
        EntityRoot::V2Extension(extension) => {
            let ext = &extension.object_type_extension;
            if let Some(target) = object_type_of(catalog, ext.target.as_str()) {
                for property in &ext.properties {
                    let writer = format!("backfill:{}", property.id.as_str());
                    recorder.push(writer, target, Analyzer::MigrationBackfill);
                }
            }
        }
        EntityRoot::V2Interface(_)
        | EntityRoot::V2PropertyTypes(_)
        | EntityRoot::V2Markings(_)
        | EntityRoot::V1(_) => {}
    }
}

/// Refuse, as unknown, every protected writer with no analyzer.
pub(super) fn check_uncovered_writers(
    writers: &[&ArtifactEnvelope],
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
) {
    for coverage in inventory(writers, laws, views) {
        if coverage.analyzer != Analyzer::None {
            continue;
        }
        let Some(artifact) = writers
            .iter()
            .find(|artifact| artifact.artifact_id == coverage.artifact_id)
        else {
            continue;
        };
        findings.push(finding(
            codes::PRESERVATION_UNKNOWN,
            artifact,
            "/payload",
            format!(
                "writer {:?} of {:?} targets protected type {:?}, and no preservation analyzer covers this writer kind; it fails closed",
                coverage.writer, coverage.artifact_id, coverage.target
            ),
            None,
        ));
    }
}

/// MIGRATION-BACKFILL-1: an extension that adds a defaulted property to a
/// protected type backfills that default onto every installed object. A
/// governing law that reads only backfilled members is evaluated on the
/// backfill; one that reads other members is decided by the cell's
/// fail-closed live-data check of the definition install (`norn-cell`
/// `migration`).
pub(super) fn check_migration_backfills(
    writers: &[&ArtifactEnvelope],
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
    decided: &mut Decided,
) {
    for artifact in writers {
        let Decoded::Root(root) = decode_v2(artifact) else {
            continue;
        };
        let EntityRoot::V2Extension(extension) = *root else {
            continue;
        };
        let ext = &extension.object_type_extension;
        let view = views.known(artifact);
        let catalog = view.catalog();
        let Some(target) = object_type_of(catalog, ext.target.as_str()) else {
            continue;
        };
        if !laws.protects(target) {
            continue;
        }
        let mut backfill: BTreeMap<String, Value> = BTreeMap::new();
        for property in &ext.properties {
            if let Some(effective) = target.properties.iter().find(|p| p.id == property.id)
                && let Ok(Some(default)) = effective.default_value()
                && let Some(value) = serde_value_to_expr(default)
            {
                backfill.insert(property.id.as_str().to_owned(), value);
            }
        }
        if backfill.is_empty() {
            continue;
        }
        let mut work = WORK_BUDGET;
        for rule in laws.rules(target, catalog).iter() {
            let Some(needed) = rule_single_hop_fields(rule) else {
                continue;
            };
            if needed.is_empty() || !needed.iter().all(|field| backfill.contains_key(field)) {
                continue;
            }
            let outcome = evaluate_core_rule(rule, &backfill, &mut work);
            let decided_as = Outcome::of_eval(outcome);
            for property in &ext.properties {
                decided.record(
                    artifact.artifact_id.as_str(),
                    &format!("backfill:{}", property.id.as_str()),
                    &rule.id,
                    decided_as,
                );
            }
            let detail = match outcome {
                Ok(true) => continue,
                Ok(false) => None,
                Err(EvalStop::Budget | EvalStop::Other) => Some(format!(
                    "extension {:?} backfill on {:?} cannot be evaluated against protected law {:?}",
                    artifact.artifact_id,
                    target.name.as_str(),
                    rule.id
                )),
            };
            if let Some(detail) = detail {
                findings.push(finding(
                    codes::PRESERVATION_UNKNOWN,
                    artifact,
                    "/payload/objectTypeExtension/properties",
                    detail,
                    None,
                ));
                continue;
            }
            let message = format!(
                "extension {:?} backfills defaults onto every installed {:?} that violate protected law {:?}",
                artifact.artifact_id,
                target.name.as_str(),
                rule.id
            );
            findings.push(finding(
                codes::PRESERVATION_VIOLATED,
                artifact,
                "/payload/objectTypeExtension/properties",
                message.clone(),
                Some(DiagnosticWitness::core_law_violation(
                    Vec::new(),
                    artifact.artifact_id.as_str(),
                    "migration:backfill",
                    target.name.as_str(),
                    rule.id.as_str(),
                    backfill
                        .iter()
                        .filter(|(k, _)| needed.contains(*k))
                        .map(|(k, v)| (k.clone(), expr_value_to_string(v)))
                        .collect(),
                    BTreeMap::new(),
                    vec![format!(
                        "install {} -> backfill on {}",
                        artifact.artifact_id,
                        target.name.as_str()
                    )],
                    message,
                )),
            ));
        }
    }
}

/// Whether `candidates` can change what an installed writer must preserve.
pub(super) fn candidates_reach_base(candidates: &[ArtifactEnvelope]) -> bool {
    candidates.iter().any(|artifact| match artifact.kind() {
        ArtifactKind::Law => true,
        ArtifactKind::BusinessPack => matches!(
            &artifact.payload, ArtifactPayload::BusinessPack(pack)
                if pack.extensions.as_ref().is_some_and(|extensions| extensions.contains_key(super::profile::PROFILE_SLOT))
        ),
        ArtifactKind::Entity => matches!(
            decode_v2(artifact),
            Decoded::Root(root) if matches!(
                *root,
                EntityRoot::V2Interface(_) | EntityRoot::V2Extension(_) | EntityRoot::V2PropertyTypes(_)
            )
        ),
        ArtifactKind::Relation
        | ArtifactKind::Action
        | ArtifactKind::Rule
        | ArtifactKind::Connector
        | ArtifactKind::Widget
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::Policy
        | ArtifactKind::Derived
        | ArtifactKind::SourceSchema
        | ArtifactKind::Mapping
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model => false,
    })
}

/// The installed writers: every base artifact that can write an object.
pub(super) fn base_writers(base: &[ArtifactEnvelope]) -> Vec<&ArtifactEnvelope> {
    base.iter()
        .filter(|artifact| match artifact.kind() {
            ArtifactKind::Action
            | ArtifactKind::Rule
            | ArtifactKind::Mapping
            | ArtifactKind::Connector
            | ArtifactKind::Customization => true,
            ArtifactKind::Entity => matches!(
                decode_v2(artifact),
                Decoded::Root(root) if matches!(*root, EntityRoot::V2(_))
            ),
            ArtifactKind::Relation
            | ArtifactKind::Widget
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Policy
            | ArtifactKind::Derived
            | ArtifactKind::SourceSchema
            | ArtifactKind::Law
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model => false,
        })
        .collect()
}
