//! Governing-law resolution and evaluation on admitted typed Core.
use crate::decision_commit::DataQualityRuleClassification;
use crate::{FactKey, TypeCatalog, cell_host::JsonObject};
use norn_expr::TurnFuel;
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, DataQualityOutcome, DataQualityRuleRef, DataQualitySeverity, LawIR,
    LawModality, LawResponse, LawSeverity, ObjectTypeName,
};
use serde::{Deserialize, de::IntoDeserializer};
use std::collections::BTreeMap;
use std::sync::Arc;

mod eval;
mod plan;

pub(crate) use plan::{LawMemo, LawWork};

/// A retained governing law cannot be evaluated completely.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LawEvaluationError {
    /// PATH-EQ-1: declared functional paths disagree or cannot resolve identity.
    #[error("core.graph.invalid_link: declared path equation was refused")]
    PathEquation,
    /// Inherited or effective-instance laws require B2 resolution.
    #[error("core.laws.unsupported_semantics: law {0} scope unsupported until B2")]
    UnsupportedUntilB2(String),
    /// The exact temporal/response contract is unsupported in CP2.
    #[error("core.laws.unsupported_semantics: law {0} requires unsupported semantics")]
    Unsupported(String),
    /// A retained declaration or subject cannot be resolved.
    #[error("core.laws.unresolved_scope: {0}")]
    Invalid(String),
    /// The cumulative expression budget was exhausted.
    #[error("core.laws.unsupported_semantics: governing-law evaluation budget exhausted")]
    BudgetExceeded,
    /// A native write violates a directly attached safety law.
    #[error("core.laws.violated: {}", .0.message)]
    Violated(Box<LawFailure>),
    /// LAW-LINK-1: more subjects link to one written target than a commit
    /// re-checks; the write is refused, never checked partially.
    #[error("core.compute.bound_exceeded: LAW-LINK-1: more than {limit} subjects link to {target}")]
    LinkFanOutExceeded {
        /// The written target, as `type/key`.
        target: String,
        /// The bound (`commit_check::MAX_LINK_LAW_SUBJECTS`, crate-private).
        limit: usize,
    },
}
impl LawEvaluationError {
    /// Stable Core 05 diagnostic, independent of diagnostic detail.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedUntilB2(_) | Self::Unsupported(_) | Self::BudgetExceeded => {
                "core.laws.unsupported_semantics"
            }
            Self::PathEquation => "core.graph.invalid_link",
            Self::Invalid(_) => "core.laws.unresolved_scope",
            Self::Violated(_) => "core.laws.violated",
            Self::LinkFanOutExceeded { .. } => "core.compute.bound_exceeded",
        }
    }
}
/// One evaluated law violation; findings retain the actual law pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawFailure {
    /// Whether the retained declaration refuses native writes.
    pub refuses_native: bool,
    /// Exact evaluation outcome retained with observation evidence.
    pub outcome: DataQualityOutcome,
    /// Exact governing declaration identity.
    pub rule_ref: DataQualityRuleRef,
    /// Declared severity, independent of proof classification.
    pub severity: DataQualitySeverity,
    /// Declared explanation.
    pub message: String,
    /// Original invariant refusal details for the existing attempt journal.
    pub invariant: Option<Box<BoundInvariantFailure>>,
    /// LAW-LINK-1: the exact version of each link target the failing instance
    /// read, by link id, and (LAW-LINK-MANY-1) each source an inverse role
    /// read, by `role/key`. Non-empty exactly when the outcome is `Linked`.
    pub links: std::collections::BTreeMap<String, norn_ir::FactRef>,
    /// DIAG-REASON-1: the stored values the law read, by path (`total`,
    /// `ledger_entry.amount`), so a refusal can say what was checked.
    pub values: std::collections::BTreeMap<String, norn_ir::RuntimeValue>,
}

/// §8.1 exception audit attribution: one governing law whose predicate was
/// lifted by an admitted `unless` exception tree during evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedLawException {
    /// Exact governing law identity pin (`artifact_id`, `law_id`, `version`).
    pub rule_ref: DataQualityRuleRef,
    /// Sorted IDs of the un-overridden `unless` exceptions that lifted the law.
    pub applied_exception_ids: Vec<String>,
}

/// Complete governing-law evaluation report for one subject: every violation
/// plus explicit §8.1 audit attribution for any law lifted by `unless`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LawEvaluationReport {
    /// Violated governing laws.
    pub failures: Vec<LawFailure>,
    /// Governing laws lifted by one or more `unless` exceptions.
    pub applied_exceptions: Vec<AppliedLawException>,
}

/// LAW-LINK-1: one link target in the snapshot a law is checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedTarget {
    /// The target object (its concrete type and key).
    pub key: FactKey,
    /// The target's version in that snapshot.
    pub version: u64,
    /// Its values in that snapshot.
    pub values: JsonObject,
}

/// LAW-LINK-1: what a subject's one-hop, to-one links reach in the snapshot a
/// law is checked against. Hosts supply the state the commit or observation is
/// admitted on; a caller that cannot read links uses [`NoLinkTargets`], and a
/// law that reads one then refuses rather than reading `null`.
pub trait LinkTargets {
    /// The live target of `link` on the subject and its values; `None` when
    /// the subject has no target on it.
    ///
    /// # Errors
    /// The snapshot cannot be read, or the target's values cannot be proven.
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError>;

    /// LAW-LINK-MANY-1: every live target of a to-many forward `link` on the
    /// subject, with their values; empty when none exists. A caller that cannot
    /// read them refuses, so a law never sums a partial set.
    ///
    /// # Errors
    /// The snapshot cannot be read, or a target's values cannot be proven.
    fn targets(&mut self, link: &str) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        Err(LawEvaluationError::Unsupported(format!(
            "LAW-LINK-MANY-1: forward link {link} is read by a governing law, but this caller cannot read it"
        )))
    }

    /// LAW-LINK-MANY-1: the live objects of `source` (or a type that is one)
    /// whose forward `link` targets the subject, read through its inverse
    /// `role`, with their values; empty when none does. A caller that cannot
    /// read them refuses, so a law never sums a partial set.
    ///
    /// # Errors
    /// The snapshot cannot be read, or a source's values cannot be proven.
    fn sources(
        &mut self,
        role: &str,
        source: &ObjectTypeName,
        link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        let _ = (source, link);
        Err(LawEvaluationError::Unsupported(format!(
            "LAW-LINK-MANY-1: inverse role {role} is read by a governing law, but this caller cannot read it"
        )))
    }

    /// Whether laws that read links are left for a later pass (an observation
    /// prepared before its bundle's links are known). Such laws are skipped.
    fn defers(&self) -> bool {
        false
    }
}

/// An observation prepared before its links are known: link laws are left to
/// the pass that runs once the bundle's links are (see
/// `ObservationAuthorization::refresh_link_findings`).
pub struct DeferLinkLaws;

impl LinkTargets for DeferLinkLaws {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        Err(LawEvaluationError::Unsupported(format!(
            "link {link} is read before the bundle's links are known"
        )))
    }

    fn defers(&self) -> bool {
        true
    }
}

/// A caller that reads no links: a governing law that reads one refuses.
pub struct NoLinkTargets;

impl LinkTargets for NoLinkTargets {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        Err(LawEvaluationError::Unsupported(format!(
            "link {link} is read by a governing law, but this caller cannot read links"
        )))
    }
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: one link a governing law reads.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkRead {
    /// A declared to-one forward link of the subject (`self.ledger_entry`):
    /// one target, or `null`.
    Forward(String),
    /// A declared to-many forward link of the subject (`self.effects`):
    /// every live target of the link, as a list ordered by key. A law reads
    /// only those targets' own properties.
    ForwardMany(String),
    /// An inverse role of the subject (`self.lines`): every object of
    /// `source` whose forward `link` targets the subject, as a list ordered
    /// by key. A law reads only those objects' own properties.
    Inverse {
        /// The inverse role the law reads.
        role: String,
        /// The object type that declares the forward link.
        source: ObjectTypeName,
        /// The forward link id on `source`.
        link: String,
    },
}

impl LinkRead {
    /// The member of `self` the law reads.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Forward(link) | Self::ForwardMany(link) => link,
            Self::Inverse { role, .. } => role,
        }
    }
}

/// Every declared forward link that has an inverse role and that many
/// sources may share (`from: many`), by that role, in declaring-type then
/// declaration order.
fn derive_inverse_links(catalog: &TypeCatalog<'_>) -> BTreeMap<String, Vec<plan::InverseLink>> {
    let mut found = BTreeMap::<String, Vec<plan::InverseLink>>::new();
    for source in catalog.object_type_names() {
        for link in catalog.declared_links(&source) {
            if let Some(role) = &link.inverse
                && link.cardinality.from == norn_ir::Multiplicity::Many
            {
                found.entry(role.as_str().to_owned()).or_default().push((
                    source.clone(),
                    link.id.as_str().to_owned(),
                    link.target.clone(),
                ));
            }
        }
    }
    found
}

/// The declared forward links with inverse `role` whose target `subject`
/// reaches and that many sources may share (`from: many`): the declarations
/// an inverse read of `subject.role` resolves to. A to-one inverse role is
/// not one; the checker refuses a law that reads it.
fn inverse_declarations(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    role: &str,
) -> Vec<(ObjectTypeName, String)> {
    let mut found = Vec::new();
    for (source, link, target) in catalog.inverse_links(role) {
        if reaches(catalog, subject, target) {
            let entry = (source.clone(), link.clone());
            if !found.contains(&entry) {
                found.push(entry);
            }
        }
    }
    found
}

pub(crate) fn law_programs(law: &LawIR) -> impl Iterator<Item = &CoreProgram> {
    let modality = match &law.modality {
        LawModality::Until { predicate } => Some(predicate),
        LawModality::Always {} | LawModality::Never {} | LawModality::Eventually {} => None,
    };
    let response = match &law.response {
        LawResponse::Predicate { expression } => Some(expression),
        LawResponse::Invariant { .. }
        | LawResponse::Action { .. }
        | LawResponse::Transition { .. }
        | LawResponse::TranslationPreserves { .. } => None,
    };
    law.condition
        .iter()
        .chain(law.exceptions.iter().map(|exception| &exception.condition))
        .chain(modality)
        .chain(response)
}

/// Every read or presence-check path in `program`, recording every declared
/// `Op::Read` type seen for the path (empty when the path is only checked by
/// `Op::Exists`).
pub(crate) fn program_reads(program: &CoreProgram) -> BTreeMap<ReadPath, Vec<CoreType>> {
    fn visit(block: &Block, out: &mut BTreeMap<ReadPath, Vec<CoreType>>) {
        for binding in &block.lets {
            match &binding.op {
                Op::Read { path } => {
                    out.entry(path.clone())
                        .or_default()
                        .push(binding.ty.clone());
                }
                Op::Exists { path } => {
                    out.entry(path.clone()).or_default();
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, out);
                    visit(otherwise, out);
                }
                Op::Fold { step, .. } => visit(step, out),
                Op::Const { .. }
                | Op::Param { .. }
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
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }

    let mut out = BTreeMap::new();
    visit(&program.body, &mut out);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit(guard, &mut out);
            }
            visit(&arm.body, &mut out);
        }
    }
    out
}

fn declared_link<'a>(
    catalog: &TypeCatalog<'a>,
    owner: &ObjectTypeName,
    id: &str,
) -> Option<&'a norn_ir::Link> {
    catalog.ancestry(owner).into_iter().find_map(|definition| {
        catalog
            .declared_links(&definition.name)
            .into_iter()
            .find(|link| link.id.as_str() == id)
    })
}

fn member_is_link(catalog: &TypeCatalog<'_>, owner: &ObjectTypeName, member: &str) -> bool {
    declared_link(catalog, owner, member).is_some()
        || (!catalog.contains(owner)
            && catalog.object_type_names().iter().any(|candidate| {
                catalog.implements(candidate, owner.as_str())
                    && declared_link(catalog, candidate, member).is_some()
            }))
}

fn classify_hop_read(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    law_id: &str,
    path: &ReadPath,
) -> Result<LinkRead, LawEvaluationError> {
    match path.hops.as_slice() {
        [hop] => {
            let first = hop.as_str();
            let member = path.property.as_str();
            if let Some(link) = declared_link(catalog, subject, first) {
                if link.cardinality.to == norn_ir::Multiplicity::One {
                    if member_is_link(catalog, &link.target, member) {
                        return Err(LawEvaluationError::Unsupported(format!(
                            "{law_id}: LAW-LINK-1 reads one to-one link and its target's properties"
                        )));
                    }
                    return Ok(LinkRead::Forward(link.id.as_str().to_owned()));
                }
                return Err(LawEvaluationError::Unsupported(format!(
                    "{law_id}: LAW-LINK-MANY-1 reads a to-many link at alias `self` with no hops"
                )));
            }
            if !inverse_declarations(catalog, subject, first).is_empty() {
                return Err(LawEvaluationError::Unsupported(format!(
                    "{law_id}: LAW-LINK-MANY-1 reads an inverse role at alias `self` with no hops"
                )));
            }
            Err(LawEvaluationError::Unsupported(format!(
                "{law_id}: LAW-LINK-1 reads one to-one link and its target's properties"
            )))
        }
        [first, _, ..] => {
            let first = first.as_str();
            let reason = if declared_link(catalog, subject, first)
                .is_some_and(|link| link.cardinality.to == norn_ir::Multiplicity::Many)
            {
                "LAW-LINK-MANY-1 reads a to-many link and its targets' own properties"
            } else if !inverse_declarations(catalog, subject, first).is_empty() {
                "LAW-LINK-MANY-1 reads an inverse role and its sources' own properties"
            } else {
                "LAW-LINK-1 reads one to-one link and its target's properties"
            };
            Err(LawEvaluationError::Unsupported(format!(
                "{law_id}: {reason}"
            )))
        }
        [] => Err(LawEvaluationError::Unsupported(format!(
            "{law_id}: LAW-LINK-1 reads one to-one link and its target's properties"
        ))),
    }
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: the links of `subject` a law reads, in
/// order: a declared to-one forward link (`Exists` at alias `self`, no hops,
/// or one-hop target properties), a declared to-many forward link as a
/// bounded `List<Record>` at alias `self` with no hops, or an inverse role as
/// a bounded `List<Record>` at alias `self` with no hops. Any second hop or
/// unsupported link encoding refuses.
///
/// # Errors
/// A second-hop link traversal or unsupported link read encoding.
pub fn law_link_reads(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    law: &LawIR,
) -> Result<Vec<LinkRead>, LawEvaluationError> {
    let mut reads = std::collections::BTreeSet::new();
    for program in law_programs(law) {
        let collection_invalid = |types: &[CoreType], target: &ObjectTypeName| {
            types.is_empty()
                || types.iter().any(|ty| {
                    !matches!(
                        ty,
                        CoreType::List { elem, .. }
                            if matches!(
                                elem.as_ref(),
                                CoreType::Record { members }
                                    if !members.keys().any(|member| member_is_link(catalog, target, member))
                            )
                    )
                })
        };
        for (path, types) in program_reads(program) {
            if path.alias != "self" {
                continue;
            }
            if !path.hops.is_empty() {
                reads.insert(classify_hop_read(catalog, subject, &law.id, &path)?);
                continue;
            }
            let first = path.property.as_str();
            if let Some(link) = declared_link(catalog, subject, first) {
                if link.cardinality.to == norn_ir::Multiplicity::One {
                    if !types.is_empty() {
                        return Err(LawEvaluationError::Unsupported(format!(
                            "{}: LAW-LINK-1 checks bare to-one link presence via `exists` or reads target properties in one hop",
                            law.id
                        )));
                    }
                    reads.insert(LinkRead::Forward(link.id.as_str().to_owned()));
                    continue;
                }
                if collection_invalid(&types, &link.target) {
                    return Err(LawEvaluationError::Unsupported(format!(
                        "{}: LAW-LINK-MANY-1 reads a to-many link as a bounded list of target property records",
                        law.id
                    )));
                }
                reads.insert(LinkRead::ForwardMany(link.id.as_str().to_owned()));
            }
            for (source, link) in inverse_declarations(catalog, subject, first) {
                if collection_invalid(&types, &source) {
                    return Err(LawEvaluationError::Unsupported(format!(
                        "{}: LAW-LINK-MANY-1 reads an inverse role as a bounded list of source property records",
                        law.id
                    )));
                }
                reads.insert(LinkRead::Inverse {
                    role: first.to_owned(),
                    source,
                    link,
                });
            }
        }
    }
    Ok(reads.into_iter().collect())
}

/// Whether any governing law of `object_type` reads a link (LAW-LINK-1).
///
/// # Errors
/// As [`TypeCatalog::governing_laws`] and [`law_link_reads`].
pub fn reads_links(
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeName,
) -> Result<bool, LawEvaluationError> {
    if catalog.law_artifacts.is_empty() {
        return Ok(false);
    }
    for entry in catalog.subject_laws(object_type)?.iter() {
        let law = decode(catalog, catalog.law_artifact(entry.position())?)?;
        if !entry.link_reads(catalog, object_type, law)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: the links governing laws read, once per
/// catalog. Empty for a catalog without link laws, which then pays nothing
/// for them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkLawIndex {
    /// (subject type, forward link, declared target type): a write of a
    /// target re-checks the subjects that link to it.
    pub forward: Vec<(ObjectTypeName, String, ObjectTypeName)>,
    /// (subject type, source type, forward link): a write of a source, or of
    /// its link, re-checks the subject its link reaches.
    pub inverse: Vec<(ObjectTypeName, ObjectTypeName, String)>,
}

impl LinkLawIndex {
    /// Whether no governing law reads a link.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.forward.is_empty() && self.inverse.is_empty()
    }
}

/// LAW-LINK-1 / LAW-LINK-MANY-1: every link a governing law reads, by
/// subject type. Derived once per catalog plan (ADMIT-CACHE-2).
///
/// # Errors
/// As [`law_link_reads`].
pub fn link_law_index(catalog: &TypeCatalog<'_>) -> Result<LinkLawIndex, LawEvaluationError> {
    shared_link_law_index(catalog).map(|index| (*index).clone())
}

/// [`link_law_index`] without a copy of the index.
pub(crate) fn shared_link_law_index(
    catalog: &TypeCatalog<'_>,
) -> Result<Arc<LinkLawIndex>, LawEvaluationError> {
    if catalog.law_artifacts.is_empty() {
        return Ok(Arc::default());
    }
    catalog.shared_link_law_index()
}

fn derive_link_law_index(catalog: &TypeCatalog<'_>) -> Result<LinkLawIndex, LawEvaluationError> {
    let mut index = LinkLawIndex::default();
    for subject in &catalog.object_type_names() {
        for governed in catalog.subject_laws(subject)?.iter() {
            let law = decode(catalog, catalog.law_artifact(governed.position())?)?;
            for read in governed.link_reads(catalog, subject, law)?.iter().cloned() {
                match read {
                    LinkRead::Forward(link) | LinkRead::ForwardMany(link) => {
                        let declared =
                            catalog
                                .ancestry(subject)
                                .into_iter()
                                .find_map(|definition| {
                                    catalog
                                        .declared_links(&definition.name)
                                        .into_iter()
                                        .find(|declared| declared.id.as_str() == link)
                                });
                        if let Some(declared) = declared {
                            let entry = (subject.clone(), link, declared.target.clone());
                            if !index.forward.contains(&entry) {
                                index.forward.push(entry);
                            }
                        }
                    }
                    LinkRead::Inverse { source, link, .. } => {
                        let entry = (subject.clone(), source, link);
                        if !index.inverse.contains(&entry) {
                            index.inverse.push(entry);
                        }
                    }
                }
            }
        }
    }
    Ok(index)
}

/// Whether `target` is (or extends, or implements) a link's declared target.
#[must_use]
pub fn reaches(
    catalog: &TypeCatalog<'_>,
    target: &ObjectTypeName,
    declared: &ObjectTypeName,
) -> bool {
    target == declared
        || catalog
            .ancestry(target)
            .iter()
            .any(|ty| ty.name == *declared)
        || catalog.implements(target, declared.as_str())
}

/// The invariant outcome and owner pin from the evaluated definition snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundInvariantFailure {
    /// Exact invariant identity, message and evaluated outcome.
    pub failure: crate::InvariantFailure,
    /// Canonical version of the declaration that owns the invariant.
    pub version: String,
}
/// Decode one retained law artifact. Callers on the commit path go through
/// [`decode`], which reuses the catalog's decoded laws.
pub(crate) fn decode_law(artifact: &ArtifactEnvelope) -> Result<LawIR, LawEvaluationError> {
    norn_ir::counters::bump(norn_ir::counters::Counter::LawDecodes);
    let decoded: Result<LawIR, serde::de::value::Error> =
        LawIR::deserialize(artifact.payload.to_json_value().into_deserializer());
    decoded.map_err(|error| LawEvaluationError::Invalid(error.to_string()))
}
/// The catalog's decoded declaration of one of its own law artifacts.
pub(crate) fn decode<'c>(
    catalog: &'c TypeCatalog<'_>,
    artifact: &ArtifactEnvelope,
) -> Result<&'c LawIR, LawEvaluationError> {
    match catalog.decoded_law(artifact) {
        Some(Ok(law)) => Ok(law),
        Some(Err(error)) => Err(error.clone()),
        None => Err(LawEvaluationError::Invalid(format!(
            "{} is not a retained law of this definition snapshot",
            artifact.artifact_id.as_str()
        ))),
    }
}
impl TypeCatalog<'_> {
    /// LAW-COMPLETE-1: never silently omit an applicable inherited/effective law.
    /// LAW-INTERFACE-1: a law scoped to exactly one type or interface governs it
    /// and every type that extends or implements it, once per governed type.
    ///
    /// # Errors
    /// Unknown subject, malformed declaration, or scope unsupported until B2.
    pub fn governing_laws(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<Vec<&ArtifactEnvelope>, LawEvaluationError> {
        if self.law_artifacts.is_empty() {
            return Ok(Vec::new());
        }
        let laws = self.subject_laws(object_type)?;
        laws.iter()
            .map(|law| self.law_artifact(law.position()))
            .collect()
    }

    /// The positions of the retained laws that govern `object_type`, in
    /// retained order: the derivation [`Self::governing_laws`] is decided
    /// by, kept once per plan for a declared type (ADMIT-CACHE-2).
    fn governing_positions(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<Vec<usize>, LawEvaluationError> {
        if self.law_artifacts.is_empty() {
            return Ok(Vec::new());
        }
        if !self.contains(object_type) {
            if crate::system_types::KernelRecordKind::from_name(object_type.as_str()).is_some() {
                return Ok(Vec::new());
            }
            return Err(LawEvaluationError::Invalid(object_type.as_str().to_owned()));
        }
        let _ = self
            .invariants(object_type)
            .map_err(|missing| LawEvaluationError::Invalid(missing.as_str().to_owned()))?;
        let lineage = self.lineage(object_type);
        let is_a = |name: &str| {
            lineage.iter().any(|ty| ty.as_str() == name) || self.implements(object_type, name)
        };
        let mut laws = Vec::new();
        for (position, artifact) in self.law_artifacts.iter().enumerate() {
            let law = decode(self, artifact)?;
            if !is_a(&law.subject) && !law.scope.object_types.iter().any(|ty| is_a(ty)) {
                continue;
            }
            if !is_a(&law.subject) || !norn_checker::law_support::runtime_scope_supported(law) {
                return Err(LawEvaluationError::UnsupportedUntilB2(law.id.clone()));
            }
            laws.push(position);
        }
        Ok(laws)
    }
}
/// MANIFEST-LAWS-1: one governing law of `subject` as a bulk evaluator reads
/// it: its declaration and the rule identity its findings carry. A law with
/// semantics the per-row evaluator refuses, or that reads a link, is refused
/// here too.
///
/// # Errors
/// Unsupported semantics, a link read, or an undecodable law.
pub fn law_rule(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    artifact: &ArtifactEnvelope,
) -> Result<(LawIR, norn_ir::DataQualityRuleRef), LawEvaluationError> {
    let law = decode(catalog, artifact)?;
    let reads_links = !law_link_reads(catalog, subject, law)?.is_empty();
    let support = norn_checker::law_support::classify_law_support_with_links(law, reads_links);
    if let norn_checker::law_support::LawRowLoweringSupport::Unavailable(reason) =
        support.row_lowering
    {
        return Err(match support.runtime {
            norn_checker::law_support::LawRuntimeSupport::Invalid(_) => {
                LawEvaluationError::Invalid(format!("{}: {reason}", law.id))
            }
            norn_checker::law_support::LawRuntimeSupport::Executable
            | norn_checker::law_support::LawRuntimeSupport::UnsupportedScope(_)
            | norn_checker::law_support::LawRuntimeSupport::UnsupportedSemantics(_) => {
                LawEvaluationError::Unsupported(format!("{}: {reason}", law.id))
            }
        });
    }
    invariant_binding(catalog, subject, law)?;
    Ok((law.clone(), pin(artifact, law)?))
}

fn supported(law: &LawIR) -> bool {
    norn_checker::law_support::runtime_semantics_supported(law)
}

fn invariant_binding<'a>(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    law: &'a LawIR,
) -> Result<Option<&'a str>, LawEvaluationError> {
    let LawResponse::Invariant {
        object_type,
        invariant_id,
    } = &law.response
    else {
        return Ok(None);
    };
    let owners = |name: &str| {
        catalog
            .contract_invariant_owners(name, invariant_id)
            .map_err(|missing| LawEvaluationError::Invalid(missing.as_str().to_owned()))
    };
    let declared = owners(&law.subject)?;
    if object_type != &law.subject || declared.len() != 1 || owners(subject.as_str())? != declared {
        return Err(LawEvaluationError::Invalid(format!(
            "{}: invariant reference is missing, ambiguous or outside its retained subject",
            law.id
        )));
    }
    Ok(Some(invariant_id))
}
fn pin(artifact: &ArtifactEnvelope, law: &LawIR) -> Result<DataQualityRuleRef, LawEvaluationError> {
    let bytes = norn_ir::canonical::canonical_json_of(law)
        .map_err(|e| LawEvaluationError::Invalid(e.to_string()))?;
    Ok(DataQualityRuleRef::Law {
        artifact_id: artifact.artifact_id.clone(),
        law_id: law.id.clone(),
        version: format!(
            "sha256:{}",
            norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes)
        ),
    })
}

fn law_failure(
    artifact: &ArtifactEnvelope,
    law: &LawIR,
    outcome: DataQualityOutcome,
    invariant: Option<Box<BoundInvariantFailure>>,
) -> Result<LawFailure, LawEvaluationError> {
    Ok(LawFailure {
        refuses_native: true,
        outcome,
        rule_ref: pin(artifact, law)?,
        severity: match law.severity {
            LawSeverity::Error => DataQualitySeverity::Error,
            LawSeverity::Warning => DataQualitySeverity::Warning,
        },
        message: format!("{}: {}", law.id, law.rationale),
        invariant,
        links: std::collections::BTreeMap::new(),
        values: std::collections::BTreeMap::new(),
    })
}

fn bind_invariant_failure(
    catalog: &TypeCatalog<'_>,
    failure: crate::InvariantFailure,
) -> Result<Box<BoundInvariantFailure>, LawEvaluationError> {
    let version = catalog
        .invariant_owner_version(&failure.owner)
        .map_err(|error| LawEvaluationError::Invalid(error.to_string()))?
        .ok_or_else(|| LawEvaluationError::Invalid("invariant owner is unavailable".into()))?;
    Ok(Box::new(BoundInvariantFailure { failure, version }))
}

/// LAW-COMMIT-1: preserve the governing law pin when the shared integrity
/// evaluator has already found the referenced invariant violation.
pub(crate) fn invariant_failure(
    catalog: &TypeCatalog<'_>,
    subject: &ObjectTypeName,
    failure: &crate::commit_check::InvariantFailure,
) -> Result<Option<LawFailure>, LawEvaluationError> {
    if failure.finding_outcome.is_some() {
        return Ok(None);
    }
    for artifact in catalog.governing_laws(subject)? {
        let law = decode(catalog, artifact)?;
        if !matches!(&law.response, LawResponse::Invariant { invariant_id, .. }
            if invariant_id == failure.id.as_str())
            || law.severity != LawSeverity::Error
        {
            continue;
        }
        if !supported(law) {
            return Err(LawEvaluationError::Unsupported(law.id.clone()));
        }
        invariant_binding(catalog, subject, law)?;
        if let Some(observer) = catalog.observer {
            use crate::action_commit::trace::{LawOutcome, LawTrace};
            observer.law(LawTrace {
                law_id: law.id.clone(),
                on_type: law.subject.clone(),
                outcome: LawOutcome::Violated,
            });
        }
        return law_failure(
            artifact,
            law,
            failure.outcome.clone(),
            Some(bind_invariant_failure(catalog, failure.clone())?),
        )
        .map(Some);
    }
    Ok(None)
}

/// LAW-COMMIT-1 / OBS-EVIDENCE-1: display severity never relaxes governing authority.
pub(crate) fn classify(
    catalog: &TypeCatalog<'_>,
    rule_ref: &DataQualityRuleRef,
) -> DataQualityRuleClassification {
    for artifact in catalog.law_artifacts {
        let Ok(law) = decode(catalog, artifact) else {
            continue;
        };
        if !supported(law)
            || (!law.exceptions.is_empty()
                && norn_checker::law_exceptions::check_tree(&law.id, &law.exceptions).is_err())
            || pin(artifact, law).as_ref() != Ok(rule_ref)
        {
            continue;
        }
        let governs = |subject: &ObjectTypeName| {
            catalog.governing_laws(subject).is_ok_and(|laws| {
                laws.iter()
                    .any(|retained| std::ptr::eq(*retained, artifact))
            }) && invariant_binding(catalog, subject, law).is_ok()
        };
        if catalog.object_type_names().iter().any(governs) {
            return DataQualityRuleClassification::Integrity;
        }
    }
    DataQualityRuleClassification::Unverified
}
/// LAW-COMMIT-1 / OBS-EVIDENCE-1: evaluate retained direct laws, never caller payloads.
/// A law that reads a link refuses here (LAW-LINK-1 needs [`evaluate_linked`]).
///
/// # Errors
/// Incomplete scope, unsupported semantics, invalid context or exhausted fuel.
pub fn evaluate(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    remaining: &mut TurnFuel,
) -> Result<Vec<LawFailure>, LawEvaluationError> {
    evaluate_with_audit(catalog, key, values, remaining).map(|report| report.failures)
}

/// LAW-COMMIT-1 / §8.1: as [`evaluate`], retaining explicit audit attribution
/// for every governing law lifted by an admitted `unless` exception tree.
///
/// # Errors
/// As [`evaluate`].
pub fn evaluate_with_audit(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    remaining: &mut TurnFuel,
) -> Result<LawEvaluationReport, LawEvaluationError> {
    evaluate_linked_with_audit(catalog, key, values, &mut NoLinkTargets, remaining)
}

/// LAW-COMMIT-1 / LAW-LINK-1: evaluate retained direct laws over the subject's
/// values and, for a law that reads a to-one link, its target's values in the
/// same snapshot (`self.<link>` is `null` when there is no target).
///
/// # Errors
/// Incomplete scope, unsupported semantics, invalid context, an unreadable
/// link target, or exhausted fuel.
pub fn evaluate_linked(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    links: &mut dyn LinkTargets,
    remaining: &mut TurnFuel,
) -> Result<Vec<LawFailure>, LawEvaluationError> {
    evaluate_linked_with_audit(catalog, key, values, links, remaining).map(|report| report.failures)
}

/// LAW-COMMIT-1 / LAW-LINK-1 / §8.1: as [`evaluate_linked`], returning both
/// violated laws and explicit [`AppliedLawException`] audit records for every
/// governing law lifted by an admitted `unless` exception tree.
///
/// # Errors
/// As [`evaluate_linked`].
pub fn evaluate_linked_with_audit(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    links: &mut dyn LinkTargets,
    remaining: &mut TurnFuel,
) -> Result<LawEvaluationReport, LawEvaluationError> {
    eval::evaluate_linked_with_audit(catalog, key, values, links, remaining)
}

/// A total, Boolean Core predicate over direct snapshot reads of `self`.
/// Admission is independent of row count and shared by every replay attempt.
pub struct CandidatePredicate(norn_core::AdmittedCore);

impl CandidatePredicate {
    /// # Errors
    /// Rejects non-Boolean, partial, parameterized or non-local programs.
    pub fn admit(program: &norn_ir::v2::core::CoreProgram) -> Result<Self, String> {
        norn_checker::lifecycle_guard::admit(program).map(Self)
    }

    /// # Errors
    /// Rejects missing or ill-typed reads and evaluation faults.
    pub fn holds(&self, values: &norn_ir::RuntimeObject) -> Result<bool, String> {
        let mut work = self.0.budget();
        norn_checker::lifecycle_guard::evaluate_admitted_runtime_row(&self.0, values, &mut work)
    }
}
