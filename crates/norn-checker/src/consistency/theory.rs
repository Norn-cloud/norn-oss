//! Closed-world integrity constraints as data-exchange dependencies.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::entity::PathEquation;
use norn_ir::{ArtifactEnvelope, Multiplicity};

use crate::entity_instance::{EffectiveCatalog, EffectiveLink};

/// A term of a dependency atom.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Term {
    /// Universally quantified body variable or existential head variable.
    Var(String),
    /// Constant compared by exact canonical text.
    Const(String),
}

/// `relation(terms…)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Atom {
    pub relation: String,
    pub terms: Vec<Term>,
}

/// Where a dependency was lowered from, so findings point at its definition.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleOrigin {
    pub artifact_id: Option<String>,
    pub pointer: String,
}

/// `body → ∃ȳ. head`: whenever the body matches, the head must too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tgd {
    pub id: String,
    pub origin: RuleOrigin,
    pub body: Vec<Atom>,
    pub head: Vec<Atom>,
}

/// `body → left = right`: a failed equation between two constants is a contradiction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Egd {
    pub id: String,
    pub origin: RuleOrigin,
    pub body: Vec<Atom>,
    pub left: Term,
    pub right: Term,
}

/// One dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dependency {
    Tgd(Tgd),
    Egd(Egd),
}

impl Dependency {
    /// The rule id.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Tgd(t) => &t.id,
            Self::Egd(e) => &e.id,
        }
    }

    /// The declaring definition.
    #[must_use]
    pub fn origin(&self) -> &RuleOrigin {
        match self {
            Self::Tgd(t) => &t.origin,
            Self::Egd(e) => &e.origin,
        }
    }

    pub(crate) fn body(&self) -> &[Atom] {
        match self {
            Self::Tgd(t) => &t.body,
            Self::Egd(e) => &e.body,
        }
    }

    pub(crate) fn atoms(&self) -> impl Iterator<Item = &Atom> {
        let head: &[Atom] = match self {
            Self::Tgd(t) => &t.head,
            Self::Egd(_) => &[],
        };
        self.body().iter().chain(head)
    }
}

/// A set of dependencies, checked in declaration order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Theory {
    pub dependencies: Vec<Dependency>,
}

/// Why a theory cannot be chased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TheoryError {
    DuplicateRuleId(String),
    EmptyConjunction(String),
    ArityMismatch {
        relation: String,
        expected: usize,
        found: usize,
    },
    EgdInMapping(String),
    UnknownRelation(String),
    UnboundVariable {
        rule: String,
        variable: String,
    },
}

impl Theory {
    /// Every relation with its arity, after [`Theory::validate`].
    ///
    /// # Errors
    /// See [`Theory::validate`].
    pub fn signature(&self) -> Result<BTreeMap<String, usize>, TheoryError> {
        let (mut ids, mut arities) = (BTreeSet::new(), BTreeMap::new());
        for dep in &self.dependencies {
            let id = dep.id();
            if !ids.insert(id) {
                return Err(TheoryError::DuplicateRuleId(id.to_owned()));
            }
            let empty = match dep {
                Dependency::Tgd(t) => t.body.is_empty() || t.head.is_empty(),
                Dependency::Egd(e) => e.body.is_empty(),
            };
            if empty {
                return Err(TheoryError::EmptyConjunction(id.to_owned()));
            }
            for atom in dep.atoms() {
                record_arity(&mut arities, &atom.relation, atom.terms.len())?;
            }
            if let Dependency::Egd(egd) = dep {
                let bound = variables(&egd.body);
                for side in [&egd.left, &egd.right] {
                    if let Term::Var(v) = side
                        && !BTreeSet::contains(&bound, v.as_str())
                    {
                        return Err(TheoryError::UnboundVariable {
                            rule: id.to_owned(),
                            variable: v.clone(),
                        });
                    }
                }
            }
        }
        Ok(arities)
    }

    /// Check rule ids, conjunctions, arities and EGD range restriction.
    ///
    /// # Errors
    /// The first [`TheoryError`] in declaration order.
    pub fn validate(&self) -> Result<(), TheoryError> {
        self.signature().map(drop)
    }

    /// The sub-theory of the dependencies whose ids are in `keep`, in order.
    #[must_use]
    pub fn restricted_to(&self, keep: &BTreeSet<&str>) -> Self {
        Self {
            dependencies: self
                .dependencies
                .iter()
                .filter(|d| BTreeSet::contains(keep, d.id()))
                .cloned()
                .collect(),
        }
    }
}

pub(crate) fn record_arity(
    arities: &mut BTreeMap<String, usize>,
    relation: &str,
    arity: usize,
) -> Result<(), TheoryError> {
    match arities.get(relation) {
        Some(&expected) if expected != arity => Err(TheoryError::ArityMismatch {
            relation: relation.to_owned(),
            expected,
            found: arity,
        }),
        Some(_) => Ok(()),
        None => {
            arities.insert(relation.to_owned(), arity);
            Ok(())
        }
    }
}

pub(crate) fn variables(atoms: &[Atom]) -> BTreeSet<&str> {
    atoms
        .iter()
        .flat_map(|a| &a.terms)
        .filter_map(|t| match t {
            Term::Var(name) => Some(name.as_str()),
            Term::Const(_) => None,
        })
        .collect()
}

pub(crate) fn is_concrete(catalog: &EffectiveCatalog, name: &str) -> bool {
    matches!(catalog.object_type_named(name), Some(Ok(_)))
}

pub(crate) fn find_link<'a>(
    catalog: &'a EffectiveCatalog,
    concept: &str,
    id: &str,
) -> Option<&'a EffectiveLink> {
    catalog
        .links_for_object_type(concept)?
        .iter()
        .find(|l| l.id.as_str() == id)
}

pub(crate) fn functional_link<'a>(
    catalog: &'a EffectiveCatalog,
    concept: &str,
    id: &str,
) -> Option<&'a EffectiveLink> {
    find_link(catalog, concept, id).filter(|l| l.cardinality.to == Multiplicity::One)
}

/// Lower PATH-EQ-1 declarations to shared-root EGDs, retaining their origins.
///
/// # Errors
/// Malformed declarations or paths outside the functional concrete-type fragment.
pub fn lower_path_equations(
    artifacts: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Result<Theory, Vec<crate::Diagnostic>> {
    lower_path_equations_in(&artifacts.iter(), || {
        Cow::Owned(EffectiveCatalog::from_artifacts_with_registry(
            artifacts, registry,
        ))
    })
}

pub(crate) fn lower_scoped_path_equations(
    view: &crate::entity_scopes::ScopedView<'_>,
    views: &crate::entity_scopes::ScopedViews<'_>,
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Result<Theory, Vec<crate::Diagnostic>> {
    lower_path_equations_in(&view.pool().iter().copied(), || {
        if crate::entity_scopes::has_narrower_extension(view.pool(), view.layer()) {
            Cow::Owned(EffectiveCatalog::inventory_in(
                view.pool(),
                registry,
                Some(views),
            ))
        } else {
            Cow::Borrowed(view.catalog())
        }
    })
}

fn parse_equations(value: &norn_ir::JsonValue) -> Result<Vec<PathEquation>, serde_json::Error> {
    serde_json::to_value(value).and_then(serde_json::from_value)
}

fn lineage_contains(
    catalog: &EffectiveCatalog,
    name: &str,
    owner: &norn_ir::ObjectTypeName,
) -> bool {
    catalog.lineage(name).is_some_and(|l| l.contains(owner))
}

fn lower_path_equations_in<'a>(
    artifacts: &(impl Iterator<Item = &'a ArtifactEnvelope> + Clone),
    catalog_fn: impl FnOnce() -> Cow<'a, EffectiveCatalog>,
) -> Result<Theory, Vec<crate::Diagnostic>> {
    const SLOT: &str = "/payload/extensions/norn.path-equations~11.0.0";
    let parsed: Vec<_> = artifacts
        .clone()
        .filter_map(path_equation_declaration)
        .map(|(a, owner, val)| (a, owner, parse_equations(&val)))
        .collect();
    if parsed.is_empty() {
        return Ok(Theory::default());
    }
    let mut rule_ids: BTreeSet<String> = parsed
        .iter()
        .filter_map(|(a, _, eqs)| {
            eqs.as_ref().ok().map(|l| {
                l.iter()
                    .map(|e| format!("{}:path-equation:{}", a.artifact_id, e.id))
            })
        })
        .flatten()
        .collect();
    let catalog = catalog_fn();
    let mut artifact_by_type: BTreeMap<&str, &str> = BTreeMap::new();
    for a in artifacts.clone() {
        if let Some(Ok(obj)) = catalog.object_type(&a.artifact_id) {
            artifact_by_type
                .entry(obj.name.as_str())
                .or_insert(a.artifact_id.as_str());
        }
    }
    let (mut theory, mut findings) = (Theory::default(), Vec::new());
    for (artifact, owner, equations) in parsed {
        let at = |pointer: String| RuleOrigin {
            artifact_id: Some(artifact.artifact_id.clone()),
            pointer,
        };
        let mut refuse = |origin: &RuleOrigin, msg: String| {
            findings.push(super::finding(
                "consistency.path_equation.invalid",
                crate::DiagnosticSeverity::Error,
                msg,
                Some(origin),
            ));
        };
        let whole = at(SLOT.into());
        if !is_concrete(&catalog, owner.as_str()) {
            refuse(
                &whole,
                "equation owner is not an available concrete type".into(),
            );
            continue;
        }
        let equations = match equations {
            Ok(eqs) if eqs.len() <= 128 => eqs,
            Ok(_) => {
                refuse(&whole, "at most 128 equations per concept".into());
                continue;
            }
            Err(err) => {
                refuse(&whole, err.to_string());
                continue;
            }
        };
        let instances: Vec<&str> = catalog
            .object_type_names()
            .filter(|n| lineage_contains(&catalog, n, &owner))
            .collect();
        let mut ids = BTreeSet::new();
        for (index, eq) in equations.into_iter().enumerate() {
            let origin = at(format!("{SLOT}/{index}"));
            let label = format!("equation {:?}", eq.id);
            if eq.id.is_empty() || !ids.insert(eq.id.clone()) {
                refuse(&origin, format!("{label}: ID must be nonempty and unique"));
                continue;
            }
            let base_id = format!("{}:path-equation:{}", artifact.artifact_id, eq.id);
            for &inst in &instances {
                match lower_instance(&catalog, inst, owner.as_str(), &eq, &base_id, &origin) {
                    Ok(mut egd) => {
                        if inst != owner.as_str() {
                            while !rule_ids.insert(egd.id.clone()) {
                                egd.id.push_str(":inherited");
                            }
                        }
                        theory.dependencies.push(Dependency::Egd(egd));
                    }
                    Err(msg) => {
                        let inst_origin = if inst == owner.as_str() {
                            origin.clone()
                        } else {
                            RuleOrigin {
                                artifact_id: artifact_by_type.get(inst).map(|s| (*s).into()),
                                pointer: "/payload/objectType".into(),
                            }
                        };
                        refuse(&inst_origin, format!("{label}: {msg}"));
                    }
                }
            }
        }
    }
    findings.is_empty().then_some(theory).ok_or(findings)
}

fn lower_instance(
    catalog: &EffectiveCatalog,
    inst: &str,
    owner: &str,
    eq: &PathEquation,
    id: &str,
    origin: &RuleOrigin,
) -> Result<Egd, String> {
    let mut body = vec![Atom {
        relation: format!("concept:{inst}"),
        terms: vec![Term::Var("root".into())],
    }];
    let (lt, left) = equation_path(catalog, inst, &eq.left, "l", &mut body)?;
    let (rt, right) = equation_path(catalog, inst, &eq.right, "r", &mut body)?;
    if inst == owner && lt != rt {
        return Err(format!("endpoint types differ: {lt} vs {rt}"));
    }
    Ok(Egd {
        id: if inst == owner {
            id.to_owned()
        } else {
            format!("{id}:{inst}")
        },
        origin: origin.clone(),
        body,
        left,
        right,
    })
}

pub(crate) fn declares_path_equations(artifact: &ArtifactEnvelope) -> bool {
    matches!(&artifact.payload, norn_ir::ArtifactPayload::Entity(p)
        if p.extensions.as_ref().is_some_and(|e| e.contains_key(norn_ir::entity::PATH_EQUATIONS_SLOT)))
}

pub(crate) fn path_equation_declaration(
    artifact: &ArtifactEnvelope,
) -> Option<(
    &ArtifactEnvelope,
    norn_ir::ObjectTypeName,
    norn_ir::JsonValue,
)> {
    if !declares_path_equations(artifact) {
        return None;
    }
    let crate::entity_artifacts::Decoded::Root(root) = crate::entity_artifacts::decode_v2(artifact)
    else {
        return None;
    };
    let norn_ir::EntityRoot::V2(root) = *root else {
        return None;
    };
    let val = root
        .extensions
        .as_ref()?
        .get(norn_ir::entity::PATH_EQUATIONS_SLOT)?
        .clone();
    Some((artifact, root.object_type.name, val))
}

pub(crate) fn equation_path(
    catalog: &EffectiveCatalog,
    owner: &str,
    path: &[String],
    prefix: &str,
    body: &mut Vec<Atom>,
) -> Result<(String, Term), String> {
    if path.len() > 64 {
        return Err("path exceeds 64 links".into());
    }
    let mut current = owner.to_owned();
    let mut term = Term::Var("root".into());
    for (index, id) in path.iter().enumerate() {
        let link = find_link(catalog, &current, id)
            .ok_or_else(|| format!("unknown path link {current}.{id}"))?;
        if link.cardinality.to != Multiplicity::One {
            return Err(format!("path link {current}.{id} is not functional"));
        }
        if !is_concrete(catalog, link.target.as_str()) {
            return Err(format!(
                "path target {} is not an available concrete type",
                link.target.as_str()
            ));
        }
        let next = Term::Var(format!("{prefix}{index}"));
        body.push(Atom {
            relation: format!("link:{current}:{id}"),
            terms: vec![term, next.clone()],
        });
        current = link.target.as_str().to_owned();
        term = next;
    }
    Ok((current, term))
}
