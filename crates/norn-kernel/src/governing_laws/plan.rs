//! ADMIT-CACHE-2: what a catalog derives from its definitions and its retained
//! laws alone: each law's decoded declaration, the laws that govern each
//! type, the links each of them reads, and the link-law index. It is derived
//! once per definitions and law set instead of once per catalog; a cell
//! builds a catalog per commit over one model's definition work, so its
//! commits share one plan.
//!
//! A plan is keyed by the law artifacts it was derived from. A plan that
//! owns their shared allocation can recognize it directly. Otherwise it
//! compares their contents. The plan lives in the [`crate::DefinitionWork`] of
//! the definitions it was derived over. Every entry is a pure function of
//! those two, so a cached entry (a refusal included) is the value a fresh
//! derivation returns: LAW-COMPLETE-1 and the LAW-LINK-1 / LAW-LINK-MANY-1
//! refusals are decided by the same code, once.

use super::{LawEvaluationError, LinkLawIndex, LinkRead};
use crate::TypeCatalog;
use norn_ir::{ArtifactEnvelope, LawIR, LawResponse, ObjectTypeName};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Most law sets one definition work keeps a plan for; the least recently
/// used is dropped. A cell uses one (its model's laws); coverage and scoped
/// observation passes add a few narrower ones.
const MAX_SHARED_PLANS: usize = 8;

/// A forward link many sources may share, as its inverse role resolves it:
/// `(source type, forward link, declared target)`.
pub(crate) type InverseLink = (ObjectTypeName, String, ObjectTypeName);

type Derived<T> = Result<T, LawEvaluationError>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The law work of one [`crate::DefinitionWork`]: the plan of each law set
/// bound over its definitions, and the inverse roles those definitions
/// declare.
#[derive(Debug, Default)]
pub(crate) struct LawWork {
    retained: Option<Arc<[ArtifactEnvelope]>>,
    plans: Mutex<Vec<Arc<LawPlan>>>,
    inverse: OnceLock<BTreeMap<String, Vec<InverseLink>>>,
}

impl LawWork {
    pub(crate) fn with_retained(artifacts: Arc<[ArtifactEnvelope]>) -> Self {
        Self {
            retained: Some(artifacts),
            ..Self::default()
        }
    }

    /// The plan of exactly `artifacts`, in this order: the one already
    /// derived from equal artifacts, or a new one.
    fn plan(&self, artifacts: &[ArtifactEnvelope]) -> Arc<LawPlan> {
        if artifacts.is_empty() {
            return Arc::default();
        }
        let mut plans = locked(&self.plans);
        if let Some(at) = plans.iter().position(|plan| plan.derived_from(artifacts)) {
            let plan = plans.remove(at);
            plans.insert(0, Arc::clone(&plan));
            return plan;
        }
        let artifacts = self
            .retained
            .as_ref()
            .filter(|retained| {
                std::ptr::eq(retained.as_ref(), artifacts) || retained.as_ref() == artifacts
            })
            .map_or_else(|| Arc::from(artifacts), Arc::clone);
        let plan = Arc::new(LawPlan::of(artifacts));
        plans.truncate(MAX_SHARED_PLANS.saturating_sub(1));
        plans.insert(0, Arc::clone(&plan));
        plan
    }
}

/// What one law set derives over one set of definitions.
#[derive(Debug, Default)]
struct LawPlan {
    /// The law artifacts this plan was derived from: its identity.
    artifacts: Arc<[ArtifactEnvelope]>,
    /// Each artifact's decoded declaration, by position.
    laws: Vec<Derived<LawIR>>,
    /// The laws that govern each declared type.
    subjects: Mutex<BTreeMap<ObjectTypeName, Derived<Arc<[SubjectLaw]>>>>,
    link_index: OnceLock<Derived<Arc<LinkLawIndex>>>,
}

impl LawPlan {
    fn of(artifacts: Arc<[ArtifactEnvelope]>) -> Self {
        let laws = artifacts.iter().map(super::decode_law).collect();
        Self {
            artifacts,
            laws,
            subjects: Mutex::default(),
            link_index: OnceLock::new(),
        }
    }

    fn derived_from(&self, artifacts: &[ArtifactEnvelope]) -> bool {
        std::ptr::eq(self.artifacts.as_ref(), artifacts) || self.artifacts.as_ref() == artifacts
    }
}

/// One law that governs a subject type, and what evaluating it on that type
/// derives from the definitions alone. Each is derived on first use, so a
/// refusal still surfaces where the evaluation reaches it.
#[derive(Debug)]
pub(crate) struct SubjectLaw {
    position: usize,
    reads: OnceLock<Derived<Arc<[LinkRead]>>>,
    binding: OnceLock<Derived<()>>,
}

impl SubjectLaw {
    const fn at(position: usize) -> Self {
        Self {
            position,
            reads: OnceLock::new(),
            binding: OnceLock::new(),
        }
    }

    /// The law's position in its catalog's retained laws.
    pub(crate) const fn position(&self) -> usize {
        self.position
    }

    /// [`super::law_link_reads`] of `law`, the law at this position, on
    /// `subject`, the type this entry was resolved for.
    pub(crate) fn link_reads(
        &self,
        catalog: &TypeCatalog<'_>,
        subject: &ObjectTypeName,
        law: &LawIR,
    ) -> Derived<Arc<[LinkRead]>> {
        self.reads
            .get_or_init(|| {
                super::law_link_reads(catalog, subject, law).map(Arc::<[LinkRead]>::from)
            })
            .clone()
    }

    /// The invariant `law` (the law at this position) responds with, once
    /// its reference is proven to resolve on `subject`, the type this entry
    /// was resolved for.
    pub(crate) fn invariant_id<'l>(
        &self,
        catalog: &TypeCatalog<'_>,
        subject: &ObjectTypeName,
        law: &'l LawIR,
    ) -> Derived<Option<&'l str>> {
        let LawResponse::Invariant { invariant_id, .. } = &law.response else {
            return Ok(None);
        };
        self.binding
            .get_or_init(|| super::invariant_binding(catalog, subject, law).map(|_bound| ()))
            .clone()?;
        Ok(Some(invariant_id.as_str()))
    }
}

/// A catalog's law plan and where each of its law artifacts sits in it.
#[derive(Debug)]
struct CatalogLaws {
    plan: Arc<LawPlan>,
    /// Position by the artifact's address in this catalog.
    positions: BTreeMap<usize, usize>,
}

/// A catalog's resolved [`LawPlan`]. A clone holds the same law artifacts
/// over the same definition work, so it shares the resolution; a builder
/// that rebinds either starts a new one.
#[derive(Debug, Clone, Default)]
pub(crate) struct LawMemo(Arc<OnceLock<CatalogLaws>>);

impl TypeCatalog<'_> {
    fn law_plan(&self) -> &CatalogLaws {
        self.laws.0.get_or_init(|| CatalogLaws {
            plan: self.law_work().plan(self.law_artifacts),
            positions: self
                .law_artifacts
                .iter()
                .enumerate()
                .map(|(position, artifact)| (std::ptr::from_ref(artifact).addr(), position))
                .collect(),
        })
    }

    /// The decoded declaration of `artifact`, when it is one of this
    /// catalog's retained laws.
    pub(crate) fn decoded_law(&self, artifact: &ArtifactEnvelope) -> Option<&Derived<LawIR>> {
        let laws = self.law_plan();
        let position = laws.positions.get(&std::ptr::from_ref(artifact).addr())?;
        laws.plan.laws.get(*position)
    }

    /// The retained law artifact at `position`.
    ///
    /// # Errors
    /// `position` is not one of this catalog's retained laws.
    pub(crate) fn law_artifact(&self, position: usize) -> Derived<&ArtifactEnvelope> {
        self.law_artifacts.get(position).ok_or_else(|| {
            LawEvaluationError::Invalid(format!(
                "law {position} is not a retained law of this definition snapshot"
            ))
        })
    }

    /// LAW-COMPLETE-1: the laws that govern `subject`, in retained order,
    /// derived once per plan for a declared type.
    ///
    /// # Errors
    /// As [`TypeCatalog::governing_laws`].
    pub(crate) fn subject_laws(&self, subject: &ObjectTypeName) -> Derived<Arc<[SubjectLaw]>> {
        let plan = &self.law_plan().plan;
        let found = locked(&plan.subjects).get(subject).cloned();
        if let Some(found) = found {
            return found;
        }
        let derived = self.governing_positions(subject).map(|positions| {
            positions
                .into_iter()
                .map(SubjectLaw::at)
                .collect::<Arc<[SubjectLaw]>>()
        });
        if self.contains(subject) {
            locked(&plan.subjects).insert(subject.clone(), derived.clone());
        }
        derived
    }

    /// LAW-LINK-1 / LAW-LINK-MANY-1: [`super::link_law_index`], derived once
    /// per plan.
    ///
    /// # Errors
    /// As [`super::law_link_reads`].
    pub(crate) fn shared_link_law_index(&self) -> Derived<Arc<LinkLawIndex>> {
        self.law_plan()
            .plan
            .link_index
            .get_or_init(|| super::derive_link_law_index(self).map(Arc::new))
            .clone()
    }

    /// The forward links declared with inverse `role` that many sources may
    /// share, in declaring-type then declaration order.
    pub(crate) fn inverse_links(&self, role: &str) -> &[InverseLink] {
        self.law_work()
            .inverse
            .get_or_init(|| super::derive_inverse_links(self))
            .get(role)
            .map_or(&[], Vec::as_slice)
    }
}
