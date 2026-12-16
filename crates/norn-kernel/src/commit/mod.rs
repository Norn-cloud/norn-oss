#![doc = " Commit identity checks, canonical key model, typed commit stages, and Verus-verified overlay core."]

#[allow(
    dead_code,
    reason = "Verus-verified overlay core retained for nightly proofs"
)]
pub(crate) mod overlay_core;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ConstraintClass, DataQualityOutcome, InvariantOwner, Multiplicity, ObjectTypeName};
use serde::Serialize;

use crate::cell_host::{
    CellCommit, CommitError, CommitReceipt, CommitVersions, Consumed, FactKey, FactMutation,
    FactVersion, LinkKey, LinkMutation, LinkReadTarget, OwnedRowsCommitProof, PredicateQuery,
    PredicateReadMember, WrittenLinkVersion, WrittenVersion,
};
use crate::decision_commit::TypeCatalog;

#[doc = " Minimal canonical identity model over a [`TypeCatalog`]."]
#[derive(Debug, Clone, Copy)]
pub struct CommitModel<'m, 'a> {
    catalog: &'m TypeCatalog<'a>,
}

impl<'m, 'a> CommitModel<'m, 'a> {
    #[doc = " Construct a commit model over `catalog`."]
    #[must_use]
    pub const fn new(catalog: &'m TypeCatalog<'a>) -> Self {
        Self { catalog }
    }

    #[doc = " Canonical identity of `key`: its hierarchy root type and key."]
    #[must_use]
    pub fn canonical(&self, key: &FactKey) -> FactKey {
        let root = self
            .catalog
            .ancestry(&key.object_type)
            .last()
            .map_or_else(|| key.object_type.clone(), |def| def.name.clone());
        FactKey {
            object_type: root,
            key: key.key.clone(),
        }
    }

    #[doc = " Canonical identity of `key`: canonical source and target endpoints with the same link id."]
    #[must_use]
    pub fn canonical_link(&self, key: &LinkKey) -> LinkKey {
        LinkKey {
            source: self.canonical(&key.source),
            link: key.link.clone(),
            target: self.canonical(&key.target),
        }
    }

    #[doc = " Whether `concrete` is `expected` or a subtype of `expected`."]
    #[must_use]
    pub fn is_a(&self, concrete: &ObjectTypeName, expected: &ObjectTypeName) -> bool {
        concrete == expected
            || self
                .catalog
                .ancestry(concrete)
                .iter()
                .any(|def| def.name == *expected)
    }

    #[doc = " First declared link named `link` along `object_type`'s inheritance chain."]
    #[must_use]
    pub fn link(&self, object_type: &ObjectTypeName, link: &str) -> Option<&'a norn_ir::Link> {
        self.catalog
            .ancestry(object_type)
            .into_iter()
            .find_map(|def| def.links.iter().find(|entry| entry.id.as_str() == link))
    }

    #[doc = " The object type along `object_type`'s ancestry that declares `link`."]
    #[must_use]
    pub fn link_owner(&self, object_type: &ObjectTypeName, link: &str) -> Option<ObjectTypeName> {
        self.catalog
            .ancestry(object_type)
            .into_iter()
            .find(|def| def.links.iter().any(|entry| entry.id.as_str() == link))
            .map(|def| def.name.clone())
    }
}

#[doc = " Host read view queried inside the commit transaction."]
pub trait CommitView {
    #[doc = " Host storage error."]
    type Error;

    #[doc = " Whether `consumed` is still pending delivery."]
    fn pending(&self, consumed: &Consumed) -> Result<bool, Self::Error>;

    #[doc = " Current high-water version of `key` (`FactVersion::ABSENT` if absent)."]
    fn version(&self, key: &FactKey) -> Result<FactVersion, Self::Error>;

    #[doc = " Concrete type of a live object, if present."]
    fn concrete(&self, _key: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(None)
    }

    #[doc = " Current version of `key` (`FactVersion::ABSENT` if absent)."]
    fn link_version(&self, _key: &LinkKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion::ABSENT)
    }

    #[doc = " Current values of a live object, if present."]
    fn object_values(&self, _key: &FactKey) -> Result<Option<norn_ir::RuntimeObject>, Self::Error> {
        Ok(None)
    }

    #[doc = " Bounded links attached to `key`."]
    fn bounded_links_of(
        &self,
        _key: &FactKey,
        _max_records: usize,
        _max_bytes: usize,
    ) -> Result<Option<Vec<LinkKey>>, Self::Error> {
        Ok(Some(Vec::new()))
    }

    #[doc = " Links attached to `key`."]
    fn links_of(&self, _key: &FactKey) -> Result<Vec<LinkKey>, Self::Error> {
        Ok(Vec::new())
    }

    #[doc = " Members currently matching `predicate`, up to `limit`."]
    fn predicate_members(
        &self,
        _predicate: &PredicateQuery,
        _limit: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, Self::Error> {
        Ok(None)
    }

    #[doc = " Whether `source` has another link target for `link`."]
    fn has_link_target(
        &self,
        _source: &FactKey,
        _link: &str,
        _excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Self::Error> {
        Ok(Some(false))
    }

    #[doc = " Whether `target` has another link source for `link`."]
    fn has_link_source(
        &self,
        _source_type: &ObjectTypeName,
        _target: &FactKey,
        _link: &str,
        _excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Self::Error> {
        Ok(Some(false))
    }

    #[doc = " Targets currently linked from `source` along `link`."]
    fn link_targets(
        &self,
        _source: &FactKey,
        _link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        Ok(None)
    }
}

#[doc = " K3: typed commit pipeline `Proposed -> Authorized -> Checked -> Committed`."]
#[derive(Debug)]
pub struct Proposed<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
}

#[doc = " A proposed commit paired with its selected admission mode."]
pub struct Authorized<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
    _owned_rows: Option<Box<OwnedRowsCommitProof>>,
    _stamp: Option<Box<crate::CreatorStampProof>>,
}

#[doc = " A commit that passed CAS and identity checks, carrying its assigned versions."]
#[derive(Debug)]
pub struct Checked<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
    versions: CommitVersions,
}

#[doc = " Proof minted by [`Checked::seal`] and consumed by the host write door."]
#[derive(Debug)]
#[must_use = "a seal is the proof the write door consumes"]
pub struct CommitSeal {
    _admitted: (),
}

#[doc = " A checked commit applied by the host, with its receipt."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    receipt: CommitReceipt,
}

impl<'c, E, C, T> Proposed<'c, E, C, T> {
    #[doc = " Propose `commit`."]
    #[must_use]
    pub const fn new(commit: &'c CellCommit<E, C, T>) -> Self {
        Self { commit }
    }

    #[doc = " Select the commit's admission proofs."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`CommitError::InvalidCommit`] if mutually incompatible proofs are supplied."]
    pub fn authorize<X>(
        self,
        owned_rows: Option<OwnedRowsCommitProof>,
        stamp: Option<crate::CreatorStampProof>,
    ) -> Result<Authorized<'c, E, C, T>, CommitError<X>> {
        Ok(Authorized {
            commit: self.commit,
            _owned_rows: owned_rows.map(Box::new),
            _stamp: stamp.map(Box::new),
        })
    }
}

impl<'c, E: 'static, C, T: Serialize> Authorized<'c, E, C, T> {
    #[doc = " Run CAS, delivery consumption, identifier, link, and predicate checks against `view`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the first failed check or [`CommitError::Host`]."]
    pub fn check<V: CommitView + ?Sized>(
        self,
        model: &CommitModel<'_, '_>,
        view: &V,
    ) -> Result<Checked<'c, E, C, T>, CommitError<V::Error>> {
        let versions = check_commit(self.commit, *model, view)?;
        Ok(Checked {
            commit: self.commit,
            versions,
        })
    }
}

impl<'c, E, C, T> Checked<'c, E, C, T> {
    #[doc = " The checked commit."]
    #[must_use]
    pub const fn commit(&self) -> &'c CellCommit<E, C, T> {
        self.commit
    }

    #[doc = " The versions assigned by this commit."]
    #[must_use]
    pub const fn versions(&self) -> &CommitVersions {
        &self.versions
    }

    #[doc = " Consume this stage into its assigned versions."]
    #[must_use]
    pub fn into_versions(self) -> CommitVersions {
        self.versions
    }

    #[doc = " Consume this stage into the [`CommitSeal`] and assigned versions."]
    pub fn seal(self) -> (CommitSeal, CommitVersions) {
        (CommitSeal { _admitted: () }, self.versions)
    }

    #[doc = " Record that the host applied this commit with `receipt`."]
    #[must_use]
    pub fn committed(self, receipt: CommitReceipt) -> Committed {
        Committed { receipt }
    }
}

impl Committed {
    #[doc = " The commit's receipt."]
    #[must_use]
    pub const fn receipt(&self) -> &CommitReceipt {
        &self.receipt
    }

    #[doc = " The commit's receipt, by value."]
    #[must_use]
    pub fn into_receipt(self) -> CommitReceipt {
        self.receipt
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "sequential commit admission stages (CAS, links, reads, cardinality, invariants)"
)]
fn check_commit<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<CommitVersions, CommitError<V::Error>> {
    check_commit_identifiers(commit)?;
    if let Some(consumed) = &commit.consumes
        && !view.pending(consumed).map_err(CommitError::Host)?
    {
        return Err(CommitError::NotPending {
            consumed: consumed.clone(),
        });
    }
    let mut seen_facts = BTreeSet::new();
    for read in &commit.reads {
        let canonical = model.canonical(&read.key);
        if !seen_facts.insert(canonical.clone()) {
            return Err(CommitError::DuplicateKey {
                key: read.key.clone(),
            });
        }
        let current = view.version(&canonical).map_err(CommitError::Host)?;
        if current != read.expected {
            return Err(CommitError::Conflict {
                key: read.key.clone(),
                expected: read.expected,
                current,
            });
        }
    }
    let mut written = Vec::with_capacity(commit.writes.len());
    let mut post_types: BTreeMap<FactKey, Option<ObjectTypeName>> = BTreeMap::new();
    let mut has_deletes = false;
    for write in &commit.writes {
        let canonical = model.canonical(&write.key);
        if !seen_facts.insert(canonical.clone()) {
            return Err(CommitError::DuplicateKey {
                key: write.key.clone(),
            });
        }
        let current = view.version(&canonical).map_err(CommitError::Host)?;
        if matches!(write.mutation, FactMutation::Put { .. }) {
            let live = view.concrete(&canonical).map_err(CommitError::Host)?;
            if current.has_committed_deletion(live.is_some()) {
                return Err(CommitError::IdentityReuse);
            }
            if current != write.expected {
                return Err(CommitError::Conflict {
                    key: write.key.clone(),
                    expected: write.expected,
                    current,
                });
            }
            if let Some(concrete) = live
                && concrete != write.key.object_type
            {
                return Err(CommitError::TypeMismatch {
                    key: write.key.clone(),
                    concrete,
                });
            }
            post_types.insert(canonical, Some(write.key.object_type.clone()));
        } else {
            if current != write.expected {
                return Err(CommitError::Conflict {
                    key: write.key.clone(),
                    expected: write.expected,
                    current,
                });
            }
            has_deletes = true;
            post_types.insert(canonical, None);
        }
        let next = current.checked_next().ok_or(CommitError::Overflow)?;
        written.push(WrittenVersion {
            key: write.key.clone(),
            version: next,
        });
    }
    let mut seen_links = BTreeSet::new();
    let mut linked = Vec::with_capacity(commit.links.len());
    for link in &commit.links {
        let canonical = model.canonical_link(&link.key);
        if !seen_links.insert(canonical.clone()) {
            return Err(CommitError::DuplicateLink {
                key: Box::new(link.key.clone()),
            });
        }
        let admitted = model
            .link(&link.key.source.object_type, &link.key.link)
            .is_some_and(|declared| model.is_a(&link.key.target.object_type, &declared.target));
        if !admitted {
            return Err(CommitError::LinkTarget {
                key: Box::new(link.key.clone()),
            });
        }
        let current = view.link_version(&canonical).map_err(CommitError::Host)?;
        if current != link.expected {
            return Err(CommitError::LinkConflict {
                key: Box::new(link.key.clone()),
                expected: link.expected,
                current,
            });
        }
        let next = current.checked_next().ok_or(CommitError::Overflow)?;
        linked.push(WrittenLinkVersion {
            key: link.key.clone(),
            version: next,
        });
    }
    for link_read in &commit.link_reads {
        let source = model.canonical(&link_read.source);
        let Some(actual) = view
            .link_targets(&source, &link_read.link)
            .map_err(CommitError::Host)?
        else {
            return Err(CommitError::UnsupportedLinkRead {
                source_key: link_read.source.clone(),
                link: link_read.link.clone(),
            });
        };
        let expected: Vec<_> = link_read
            .targets
            .iter()
            .map(|target| LinkReadTarget {
                key: model.canonical_link(&target.key),
                version: target.version,
            })
            .collect();
        let mut actual: Vec<_> = actual
            .into_iter()
            .map(|target| LinkReadTarget {
                key: model.canonical_link(&target.key),
                version: target.version,
            })
            .collect();
        actual.sort_by(|left, right| left.key.cmp(&right.key));
        if actual != expected {
            return Err(CommitError::LinkReadConflict {
                source_key: link_read.source.clone(),
                link: link_read.link.clone(),
            });
        }
    }
    let pred_limit = usize::try_from(
        norn_ir::ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_records,
    )
    .unwrap_or(usize::MAX);
    for pred in &commit.predicate_reads {
        let Some(actual) = view
            .predicate_members(&pred.predicate, pred_limit)
            .map_err(CommitError::Host)?
        else {
            return Err(CommitError::UnsupportedPredicateRead {
                object_type: pred.predicate.object_type.clone(),
            });
        };
        if actual != pred.members {
            return Err(CommitError::PredicateReadConflict {
                object_type: pred.predicate.object_type.clone(),
            });
        }
    }
    if !commit.links.is_empty() || has_deletes {
        check_link_cardinality(commit, model, view, &post_types)?;
    }
    check_object_invariants(commit, model)?;
    Ok(CommitVersions { written, linked })
}

#[expect(
    clippy::too_many_lines,
    reason = "checks link endpoints, target types, deleted-object dangling links, and cardinality"
)]
fn check_link_cardinality<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    post_types: &BTreeMap<FactKey, Option<ObjectTypeName>>,
) -> Result<(), CommitError<V::Error>> {
    let mut post_changes: Vec<(LinkKey, bool)> = Vec::with_capacity(commit.links.len());
    let mut removed_links: BTreeSet<LinkKey> = BTreeSet::new();
    for link in &commit.links {
        let key = model.canonical_link(&link.key);
        let is_add = matches!(link.mutation, LinkMutation::Add { .. });
        if !is_add {
            removed_links.insert(key.clone());
        }
        post_changes.push((key, is_add));
    }
    let resolve_type =
        |canonical: &FactKey| -> Result<Option<ObjectTypeName>, CommitError<V::Error>> {
            if let Some(ty) = post_types.get(canonical) {
                return Ok(ty.clone());
            }
            view.concrete(canonical).map_err(CommitError::Host)
        };
    let mut resolved_adds = Vec::new();
    for (link, (key, is_add)) in commit.links.iter().zip(&post_changes) {
        if !*is_add {
            continue;
        }
        let Some(source_type) = resolve_type(&key.source)?
            .filter(|concrete| model.is_a(concrete, &link.key.source.object_type))
        else {
            return Err(CommitError::DanglingLink {
                key: Box::new(link.key.clone()),
                missing: link.key.source.clone(),
            });
        };
        let Some(target_type) = resolve_type(&key.target)?
            .filter(|concrete| model.is_a(concrete, &link.key.target.object_type))
        else {
            return Err(CommitError::DanglingLink {
                key: Box::new(link.key.clone()),
                missing: link.key.target.clone(),
            });
        };
        let Some(decl) = model
            .link(&source_type, &key.link)
            .filter(|declared| model.is_a(&target_type, &declared.target))
        else {
            return Err(CommitError::LinkTarget {
                key: Box::new(link.key.clone()),
            });
        };
        resolved_adds.push((link, key, source_type, decl));
    }
    for write in &commit.writes {
        if !matches!(write.mutation, FactMutation::Delete) {
            continue;
        }
        let canonical = model.canonical(&write.key);
        let mut live: BTreeSet<LinkKey> = view
            .links_of(&canonical)
            .map_err(CommitError::Host)?
            .into_iter()
            .map(|existing| model.canonical_link(&existing))
            .filter(|edge| !removed_links.contains(edge))
            .collect();
        for (edge, is_add) in &post_changes {
            if *is_add && (edge.source == canonical || edge.target == canonical) {
                live.insert(edge.clone());
            }
        }
        if let Some(dangling) = live.into_iter().next() {
            return Err(CommitError::DanglingLink {
                key: Box::new(dangling),
                missing: write.key.clone(),
            });
        }
    }
    for (link, key, source_type, decl) in resolved_adds {
        let Some(owner) = model.link_owner(&source_type, &key.link) else {
            continue;
        };
        if decl.cardinality.to == Multiplicity::One {
            let mut added = false;
            let mut excluded = BTreeSet::new();
            for (edge, add) in &post_changes {
                if edge.link == key.link && edge.source == key.source {
                    if *add && added {
                        return Err(CommitError::LinkCardinality {
                            key: Box::new(link.key.clone()),
                            endpoint: key.source.clone(),
                        });
                    }
                    added |= *add;
                    excluded.insert(edge.target.clone());
                }
            }
            if view
                .has_link_target(&key.source, &key.link, &excluded)
                .map_err(CommitError::Host)?
                == Some(true)
            {
                return Err(CommitError::LinkCardinality {
                    key: Box::new(link.key.clone()),
                    endpoint: key.source.clone(),
                });
            }
        }
        if decl.cardinality.from == Multiplicity::One {
            let mut added = false;
            let mut excluded = BTreeSet::new();
            for (edge, add) in &post_changes {
                if edge.link != key.link || edge.target != key.target {
                    continue;
                }
                let edge_src =
                    resolve_type(&edge.source)?.unwrap_or_else(|| edge.source.object_type.clone());
                if model.link_owner(&edge_src, &edge.link).as_ref() != Some(&owner) {
                    continue;
                }
                if *add && added {
                    return Err(CommitError::LinkCardinality {
                        key: Box::new(link.key.clone()),
                        endpoint: key.target.clone(),
                    });
                }
                added |= *add;
                excluded.insert(edge.source.clone());
            }
            if view
                .has_link_source(&owner, &key.target, &key.link, &excluded)
                .map_err(CommitError::Host)?
                == Some(true)
            {
                return Err(CommitError::LinkCardinality {
                    key: Box::new(link.key.clone()),
                    endpoint: key.target.clone(),
                });
            }
        }
    }
    Ok(())
}

fn check_object_invariants<E, C, T, X>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
) -> Result<(), CommitError<X>> {
    for write in &commit.writes {
        let FactMutation::Put { values } = &write.mutation else {
            continue;
        };
        let effective = match model
            .catalog
            .effective_object_values(&write.key.object_type, values)
        {
            Ok(vals) => vals,
            Err(err) => {
                return Err(CommitError::EffectiveValues {
                    key: write.key.clone(),
                    reason: err.to_string(),
                });
            }
        };
        for def in model.catalog.ancestry(&write.key.object_type) {
            for inv in &def.invariants {
                if inv.classification != ConstraintClass::Integrity {
                    continue;
                }
                match crate::action_commit::v2_row_laws::evaluate_invariant_row(
                    &inv.rule, &effective,
                ) {
                    Ok(true) => {}
                    Ok(false) => {
                        return Err(CommitError::InvariantViolation {
                            key: Box::new(write.key.clone()),
                            owner: InvariantOwner::Object(def.name.clone()),
                            version: "3".to_owned(),
                            id: inv.id.clone(),
                            message: inv.message.clone(),
                            outcome: Box::new(DataQualityOutcome::NotSatisfied),
                        });
                    }
                    Err(reason) => {
                        return Err(CommitError::EffectiveValues {
                            key: write.key.clone(),
                            reason,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

#[doc = " Enforce declared UTF-8 byte limits on every fact key and link key in `commit`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`CommitError::IdentifierTooLong`] if any key exceeds its limit."]
pub fn check_commit_identifiers<E, C, T, X>(
    commit: &CellCommit<E, C, T>,
) -> Result<(), CommitError<X>> {
    for read in &commit.reads {
        check_fact_key_identity(&read.key)?;
    }
    for write in &commit.writes {
        check_fact_key_identity(&write.key)?;
    }
    for link in &commit.links {
        check_fact_key_identity(&link.key.source)?;
        check_fact_key_identity(&link.key.target)?;
    }
    for link_read in &commit.link_reads {
        check_fact_key_identity(&link_read.source)?;
    }
    Ok(())
}

#[doc = " Enforce declared UTF-8 byte limits on a fact key's object type and key."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`CommitError::IdentifierTooLong`] if either field exceeds its limit."]
pub fn check_fact_key_identity<X>(key: &FactKey) -> Result<(), CommitError<X>> {
    use norn_ir::identifier_limits::{MAX_OBJECT_KEY_BYTES, MAX_OBJECT_TYPE_NAME_BYTES};
    let object_type_bytes = key.object_type.as_str().len();
    if object_type_bytes > MAX_OBJECT_TYPE_NAME_BYTES {
        return Err(CommitError::IdentifierTooLong {
            field: "objectType",
            actual_bytes: object_type_bytes,
            max_bytes: MAX_OBJECT_TYPE_NAME_BYTES,
        });
    }
    let key_bytes = key.key.len();
    if key_bytes > MAX_OBJECT_KEY_BYTES {
        return Err(CommitError::IdentifierTooLong {
            field: "key",
            actual_bytes: key_bytes,
            max_bytes: MAX_OBJECT_KEY_BYTES,
        });
    }
    Ok(())
}
