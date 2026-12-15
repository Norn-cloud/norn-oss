//! PATH-MAP-1: preservation admission for declared path mappings.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::entity::{LinkImage, PathMapping};
use norn_ir::{ArtifactEnvelope, Multiplicity, PropertyTypeName};

use super::chase::{AdmissionWork, ChaseBudget};
use super::exchange::{Exchange, check_schema_compatibility_with_work};
use super::theory::{
    Atom, Dependency, Egd, RuleOrigin, Term, Tgd, Theory, equation_path, functional_link,
    is_concrete, lower_path_equations,
};
use crate::entity_instance::{EffectiveCatalog, EffectiveLink};
use crate::{Diagnostic, DiagnosticSeverity};

/// Refusal code for malformed mappings and compositions.
pub const PATH_MAPPING_INVALID: &str = "consistency.path_mapping.invalid";

/// The kind of evidence behind an admitted mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreservationClass {
    Certified,
    BoundedNoCounterexample,
    NoTargetDependencies,
}

impl PreservationClass {
    /// The class as it appears at the start of the evidence message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Certified => "certified",
            Self::BoundedNoCounterexample => "bounded-no-counterexample",
            Self::NoTargetDependencies => "no target dependencies",
        }
    }
}

/// What an admitted mapping establishes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PreservationEvidence {
    pub coverage: Vec<Diagnostic>,
    pub obligations: usize,
    pub dependencies: usize,
    pub evidence: PreservationClass,
}

fn var(name: &str) -> Term {
    Term::Var(name.to_owned())
}

fn atom(relation: String, terms: Vec<Term>) -> Atom {
    Atom { relation, terms }
}

fn origin(mapping: &str) -> RuleOrigin {
    RuleOrigin {
        artifact_id: None,
        pointer: format!("/pathMappings/{mapping}"),
    }
}

fn refuse(mapping: &str, message: &str) -> Vec<Diagnostic> {
    vec![super::finding(
        PATH_MAPPING_INVALID,
        DiagnosticSeverity::Error,
        format!("path mapping {mapping:?}: {message}"),
        Some(&origin(mapping)),
    )]
}

fn func_links<'a>(
    catalog: &'a EffectiveCatalog,
    concept: &str,
) -> impl Iterator<Item = &'a EffectiveLink> {
    catalog
        .links_for_object_type(concept)
        .unwrap_or_default()
        .iter()
        .filter(|l| l.cardinality.to == Multiplicity::One)
}

fn reachable(catalog: &EffectiveCatalog, roots: impl Iterator<Item = String>) -> BTreeSet<String> {
    let (mut seen, mut stack) = (BTreeSet::new(), roots.collect::<Vec<_>>());
    while let Some(concept) = stack.pop() {
        if seen.insert(concept.clone()) {
            stack.extend(func_links(catalog, &concept).map(|l| l.target.as_str().to_owned()));
        }
    }
    seen
}

fn link_contracts(
    catalog: &EffectiveCatalog,
    concepts: &BTreeSet<String>,
    prefix: &str,
    total: bool,
) -> Theory {
    let mut theory = Theory::default();
    for concept in concepts {
        for link in func_links(catalog, concept) {
            let rel = format!("link:{concept}:{}", link.id.as_str());
            let id = format!("{prefix}:{concept}.{}", link.id.as_str());
            theory.dependencies.push(Dependency::Egd(Egd {
                id: format!("{id}:functional"),
                origin: origin(prefix),
                body: vec![
                    atom(rel.clone(), vec![var("x"), var("y")]),
                    atom(rel.clone(), vec![var("x"), var("z")]),
                ],
                left: var("y"),
                right: var("z"),
            }));
            if total && link.cardinality.required {
                theory.dependencies.push(Dependency::Tgd(Tgd {
                    id: format!("{id}:total"),
                    origin: origin(prefix),
                    body: vec![atom(format!("concept:{concept}"), vec![var("x")])],
                    head: vec![atom(rel, vec![var("x"), var("y")])],
                }));
            }
        }
    }
    theory
}

fn lower_mapping(
    source_catalog: &EffectiveCatalog,
    target_catalog: &EffectiveCatalog,
    mapping: &PathMapping,
) -> Result<Theory, Vec<Diagnostic>> {
    for concept in target_catalog.object_type_names() {
        if !mapping.objects.contains_key(concept) {
            return Err(refuse(
                &mapping.id,
                &format!("{concept} has no object image"),
            ));
        }
    }
    let mut lowered = Theory::default();
    for (to, from) in &mapping.objects {
        if !is_concrete(target_catalog, to) || !is_concrete(source_catalog, from) {
            return Err(refuse(
                &mapping.id,
                &format!("{to} -> {from} is not between concrete types"),
            ));
        }
        if is_concrete(source_catalog, to) || is_concrete(target_catalog, from) {
            return Err(refuse(
                &mapping.id,
                &format!("{to} -> {from}: catalogs must be disjoint"),
            ));
        }
        lowered.dependencies.push(Dependency::Tgd(Tgd {
            id: format!("{}:object:{to}", mapping.id),
            origin: origin(&mapping.id),
            body: vec![atom(format!("concept:{from}"), vec![var("root")])],
            head: vec![atom(format!("concept:{to}"), vec![var("root")])],
        }));
    }
    let mut mapped_links = BTreeSet::new();
    for (
        index,
        LinkImage {
            concept,
            link,
            path,
        },
    ) in mapping.links.iter().enumerate()
    {
        mapped_links.insert((concept.as_str(), link.as_str()));
        let image = |msg: String| refuse(&mapping.id, &format!("{concept}.{link}: {msg}"));
        let declared = functional_link(target_catalog, concept, link)
            .ok_or_else(|| image("not a functional target link".into()))?;
        let (Some(from), Some(end)) = (
            mapping.objects.get(concept),
            mapping.objects.get(declared.target.as_str()),
        ) else {
            return Err(image("concept or link target is not mapped".into()));
        };
        let mut body = vec![atom(format!("concept:{from}"), vec![var("root")])];
        let (reached, last) =
            equation_path(source_catalog, from, path, "p", &mut body).map_err(image)?;
        if reached != *end {
            return Err(image(format!("source path ends at {reached}, not {end}")));
        }
        lowered.dependencies.push(Dependency::Tgd(Tgd {
            id: format!("{}:link:{concept}.{link}:{index}", mapping.id),
            origin: origin(&mapping.id),
            body,
            head: vec![atom(
                format!("link:{concept}:{link}"),
                vec![var("root"), last],
            )],
        }));
    }
    for concept in mapping.objects.keys() {
        for link in func_links(target_catalog, concept) {
            if !BTreeSet::contains(&mapped_links, &(concept.as_str(), link.id.as_str())) {
                return Err(refuse(
                    &mapping.id,
                    &format!("{concept}.{} has no image", link.id.as_str()),
                ));
            }
        }
    }
    Ok(lowered)
}

/// Check that `mapping` preserves every target path equation and functional link.
///
/// # Errors
/// Malformed declarations, refused searches, or counterexample witnesses.
pub fn admit_path_mapping(
    source: &[ArtifactEnvelope],
    target: &[ArtifactEnvelope],
    mapping: &PathMapping,
    registry: &BTreeSet<PropertyTypeName>,
    budget: ChaseBudget,
) -> Result<PreservationEvidence, Vec<Diagnostic>> {
    admit_with_work(
        source,
        target,
        mapping,
        registry,
        budget,
        &AdmissionWork::new(10_000_000),
    )
}

pub(crate) fn admit_with_work(
    source: &[ArtifactEnvelope],
    target: &[ArtifactEnvelope],
    mapping: &PathMapping,
    registry: &BTreeSet<PropertyTypeName>,
    budget: ChaseBudget,
    work: &AdmissionWork,
) -> Result<PreservationEvidence, Vec<Diagnostic>> {
    norn_canonical::meter_json_verbatim(work, &(source, target, mapping)).map_err(|err| {
        vec![super::refusal(
            &Theory::default(),
            &super::chase::ChaseError::Internal(err.to_string()),
        )]
    })?;
    let source_cat = EffectiveCatalog::from_artifacts_with_registry(source, registry);
    let target_cat = EffectiveCatalog::from_artifacts_with_registry(target, registry);
    let mut source_theory = lower_path_equations(source, registry)?;
    let mut target_theory = lower_path_equations(target, registry)?;
    let lowered = lower_mapping(&source_cat, &target_cat, mapping)?;
    let sources = reachable(&source_cat, mapping.objects.values().cloned());
    let targets = reachable(&target_cat, mapping.objects.keys().cloned());
    if let Some(concept) = sources.intersection(&targets).next() {
        return Err(refuse(
            &mapping.id,
            &format!("{concept}: catalogs must be disjoint"),
        ));
    }
    source_theory
        .dependencies
        .extend(link_contracts(&source_cat, &sources, "source", true).dependencies);
    target_theory
        .dependencies
        .extend(link_contracts(&target_cat, &targets, "target", false).dependencies);
    let mut schema = BTreeMap::new();
    for concept in &sources {
        schema.insert(format!("concept:{concept}"), vec!["id".to_owned()]);
        for link in func_links(&source_cat, concept) {
            schema.insert(
                format!("link:{concept}:{}", link.id.as_str()),
                vec!["from".into(), "to".into()],
            );
        }
    }
    let dependencies = [&source_theory, &lowered, &target_theory]
        .iter()
        .map(|t| t.dependencies.len())
        .sum();
    let exchange = Exchange {
        source_schema: &schema,
        source: &source_theory,
        mapping: &lowered,
        target: &target_theory,
    };
    let coverage = super::check_mapping_totality(&exchange, &BTreeSet::new());
    if coverage.iter().any(Diagnostic::is_error) {
        return Err(coverage);
    }
    let obligations = target_theory.dependencies.len();
    if obligations > 0 {
        exchange
            .validate()
            .map_err(|err| vec![super::refusal(&lowered, &err)])?;
        if super::preservation::certified(&source_theory, &lowered, &target_theory, work)
            .map_err(|err| vec![super::refusal(&lowered, &err)])?
        {
            return Ok(PreservationEvidence {
                coverage,
                obligations,
                dependencies,
                evidence: PreservationClass::Certified,
            });
        }
    }
    let findings = check_schema_compatibility_with_work(&exchange, budget, work);
    if findings.is_empty() {
        Ok(PreservationEvidence {
            coverage,
            obligations,
            dependencies,
            evidence: if obligations == 0 {
                PreservationClass::NoTargetDependencies
            } else {
                PreservationClass::BoundedNoCounterexample
            },
        })
    } else {
        Err(findings)
    }
}

/// The composite `first ; then` of `first: target -> middle` and `then: middle -> source`.
///
/// # Errors
/// A component with two images of one link, or an unmapped middle concept/link.
pub fn compose_path_mappings(
    first: &PathMapping,
    then: &PathMapping,
    middle: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<PathMapping, Vec<Diagnostic>> {
    let id = format!("{};{}", first.id, then.id);
    let catalog = EffectiveCatalog::from_artifacts_with_registry(middle, registry);
    for comp in [first, then] {
        let mut seen = BTreeSet::new();
        for img in &comp.links {
            if !seen.insert((&img.concept, &img.link)) {
                return Err(refuse(
                    &id,
                    &format!("{} maps {}.{} twice", comp.id, img.concept, img.link),
                ));
            }
        }
    }
    let images: BTreeMap<(&str, &str), &[String]> = then
        .links
        .iter()
        .map(|img| {
            (
                (img.concept.as_str(), img.link.as_str()),
                img.path.as_slice(),
            )
        })
        .collect();
    let mut objects = BTreeMap::new();
    for (to, via) in &first.objects {
        let from = then
            .objects
            .get(via)
            .ok_or_else(|| refuse(&id, &format!("{via} is not mapped")))?;
        objects.insert(to.clone(), from.clone());
    }
    let mut links = Vec::with_capacity(first.links.len());
    for image in &first.links {
        let mut cur = first
            .objects
            .get(&image.concept)
            .cloned()
            .ok_or_else(|| refuse(&id, &format!("{} has no object image", image.concept)))?;
        let mut path = Vec::new();
        for step in &image.path {
            let next = functional_link(&catalog, &cur, step).map(|l| l.target.as_str().to_owned());
            let (Some(next), Some(sub)) = (next, images.get(&(cur.as_str(), step.as_str()))) else {
                return Err(refuse(&id, &format!("{cur}.{step} has no image")));
            };
            if !then.objects.contains_key(&next) {
                return Err(refuse(&id, &format!("{next} is not mapped")));
            }
            path.extend_from_slice(sub);
            cur = next;
        }
        links.push(LinkImage {
            path,
            ..image.clone()
        });
    }
    Ok(PathMapping { id, objects, links })
}
