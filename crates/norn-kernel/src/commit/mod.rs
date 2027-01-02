mod acyclic;
pub(crate) mod aggregate_core;
pub(crate) mod aggregate_guard;
mod canonical_key;
mod change_core;
mod change_rules;
#[cfg(test)]
mod closed_record_tests;
pub(crate) mod immutable;
#[cfg(test)]
mod link_limit_tests;
pub(crate) mod overlay_core;
pub(crate) mod ownership_core;
mod ownership_guard;
#[cfg(test)]
mod ownership_tests;
#[cfg(test)]
mod required_link_tests;
mod required_links;
pub(crate) mod reversal_core;
pub(crate) mod reversal_guard;
mod row_owners;

pub use canonical_key::{CanonicalKey, KeyScope};
pub use change_rules::{ChangeRules, ChangeRulesUnavailable};

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_ir::{
    DataQualityOutcome, InterfaceDef, InterfaceName, Invariant, InvariantOwner, Multiplicity,
    ObjectTypeName,
};
use serde::Serialize;

use crate::action_commit::v2_row_laws;
use crate::cell_host::{
    CellCommit, CommitError, CommitReceipt, CommitVersions, Consumed, FactKey, FactMutation,
    FactVersion, LinkKey, LinkMutation, LinkReadTarget, OwnedRowsCommitProof, PredicateQuery,
    PredicateReadMember, WrittenLinkVersion, WrittenVersion,
};
use crate::decision_commit::TypeCatalog;

#[derive(Debug, Clone, Copy)]
pub struct CommitModel<'m, 'a> {
    catalog: &'m TypeCatalog<'a>,
}

impl<'m, 'a> CommitModel<'m, 'a> {
    #[must_use]
    pub const fn new(catalog: &'m TypeCatalog<'a>) -> Self {
        Self { catalog }
    }

    #[must_use]
    pub fn try_canonical_key(&self, key: &FactKey) -> Option<CanonicalKey> {
        let path = self.catalog.checked_counter_path(&key.object_type)?;
        let (root, id) =
            crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        Some(CanonicalKey::from_canonical(FactKey::new(root, id)))
    }

    #[must_use]
    pub fn try_canonical_claim(
        &self,
        claim: &norn_ir::v2::claims::ClaimRef,
    ) -> Option<CanonicalKey> {
        let path = self.catalog.checked_counter_path(&claim.object_type)?;
        let (root, id) = crate::counter_identity::canonical_fact(
            claim.object_type.as_str(),
            &claim.object_id,
            &path,
        );
        Some(CanonicalKey::from_canonical(FactKey::new(root, id)))
    }

    #[must_use]
    pub fn canonical_key(&self, key: &FactKey) -> CanonicalKey {
        let path = self.catalog.counter_path(&key.object_type);
        let (root, id) =
            crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        CanonicalKey::from_canonical(FactKey::new(root, id))
    }

    #[must_use]
    pub fn canonical_claim(&self, claim: &norn_ir::v2::claims::ClaimRef) -> CanonicalKey {
        let path = self.catalog.counter_path(&claim.object_type);
        let (root, id) = crate::counter_identity::canonical_fact(
            claim.object_type.as_str(),
            &claim.object_id,
            &path,
        );
        CanonicalKey::from_canonical(FactKey::new(root, id))
    }

    #[must_use]
    pub fn canonical(&self, key: &FactKey) -> FactKey {
        let path = self.catalog.counter_path(&key.object_type);
        let (root, id) =
            crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        FactKey::new(root, id)
    }

    #[must_use]
    pub fn canonical_link(&self, key: &LinkKey) -> LinkKey {
        LinkKey {
            source: self.canonical(&key.source),
            link: key.link.clone(),
            target: self.canonical(&key.target),
        }
    }

    #[must_use]
    pub fn is_a(&self, concrete: &ObjectTypeName, expected: &ObjectTypeName) -> bool {
        concrete == expected
            || self
                .catalog
                .ancestry(concrete)
                .iter()
                .any(|def| def.name == *expected)
    }

    #[must_use]
    pub fn link(&self, object_type: &ObjectTypeName, link: &str) -> Option<&'a norn_ir::Link> {
        self.catalog
            .ancestry(object_type)
            .into_iter()
            .find_map(|def| def.links.iter().find(|entry| entry.id.as_str() == link))
    }

    fn link_limits(
        self,
        object_type: &ObjectTypeName,
        link: &str,
    ) -> Result<LinkLimits, InterfaceName> {
        let mut limits = LinkLimits::default();
        for def in self.catalog.ancestry(object_type).into_iter().rev() {
            for held in def.links.iter().filter(|held| held.id.as_str() == link) {
                limits.one_target |= held.cardinality.to == Multiplicity::One;
                if held.cardinality.from == Multiplicity::One {
                    self.limit_sources(&mut limits, std::slice::from_ref(&def.name));
                }
            }
        }
        for interface in self.catalog.required_interfaces(object_type)? {
            let stated = interface.links.iter();
            for held in stated.filter(|held| held.id.as_str() == link) {
                limits.one_target |= held.cardinality.to == Multiplicity::One;
                if held.cardinality.from == Multiplicity::One {
                    let holders = self.catalog.interface_holders(&interface.name)?;
                    if !holders.iter().any(|held| self.is_a(object_type, held)) {
                        return Err(interface.name.clone());
                    }
                    self.limit_sources(&mut limits, holders);
                }
            }
        }
        Ok(limits)
    }

    fn limit_sources(self, limits: &mut LinkLimits, types: &[ObjectTypeName]) {
        let covers = |wide: &[ObjectTypeName], narrow: &[ObjectTypeName]| {
            let mut narrow = narrow.iter();
            narrow.all(|held| wide.iter().any(|above| self.is_a(held, above)))
        };
        let groups = &mut limits.one_source_of;
        if !groups.iter().any(|held| covers(held, types)) {
            groups.retain(|held| !covers(types, held));
            groups.push(types.to_vec());
        }
    }

    #[must_use]
    pub fn link_owner(&self, object_type: &ObjectTypeName, link: &str) -> Option<ObjectTypeName> {
        self.catalog
            .ancestry(object_type)
            .into_iter()
            .rev()
            .find(|def| def.links.iter().any(|entry| entry.id.as_str() == link))
            .map(|def| def.name.clone())
    }
}

#[derive(Default)]
struct LinkLimits {
    one_target: bool,
    one_source_of: Vec<Vec<ObjectTypeName>>,
}

fn one_record<E>(
    taken: Option<bool>,
    (link, endpoint): (&LinkKey, &FactKey),
) -> Result<(), CommitError<E>> {
    match taken {
        Some(false) => Ok(()),
        Some(true) => Err(CommitError::LinkCardinality {
            key: Box::new(link.clone()),
            endpoint: endpoint.clone(),
        }),
        None => Err(CommitError::TraversalLimitExceeded {
            key: endpoint.clone(),
            reason: format!(
                "link `{}` allows one record, and its stored links can't all be read",
                link.link
            ),
        }),
    }
}

pub trait CommitView {
    type Error;

    fn pending(&self, consumed: &Consumed) -> Result<bool, Self::Error>;

    fn version(&self, key: &FactKey) -> Result<FactVersion, Self::Error>;

    fn concrete(&self, _key: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(None)
    }

    fn link_version(&self, _key: &LinkKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion::ABSENT)
    }

    fn object_values(&self, _key: &FactKey) -> Result<Option<norn_ir::RuntimeObject>, Self::Error> {
        Ok(None)
    }

    fn bounded_links_of(
        &self,
        _key: &FactKey,
        _max_records: usize,
        _max_bytes: usize,
    ) -> Result<Option<Vec<LinkKey>>, Self::Error> {
        Ok(Some(Vec::new()))
    }

    fn links_of(&self, _key: &FactKey) -> Result<Vec<LinkKey>, Self::Error> {
        Ok(Vec::new())
    }

    fn predicate_members(
        &self,
        _predicate: &PredicateQuery,
        _limit: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, Self::Error> {
        Ok(None)
    }

    fn has_link_target(
        &self,
        _source: &FactKey,
        _link: &str,
        _excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Self::Error> {
        Ok(Some(false))
    }

    fn has_link_source(
        &self,
        _source_types: &[ObjectTypeName],
        _target: &FactKey,
        _link: &str,
        _excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Self::Error> {
        Ok(Some(false))
    }

    fn link_targets(
        &self,
        _source: &FactKey,
        _link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        Ok(None)
    }

    fn link_sources(
        &self,
        _target: &FactKey,
        _held: (&ObjectTypeName, &str),
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        Ok(None)
    }
}

#[derive(Debug)]
pub struct Proposed<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
}

pub struct Authorized<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
    owned_rows: Option<Box<OwnedRowsCommitProof>>,
    _stamp: Option<Box<crate::CreatorStampProof>>,
}

#[derive(Debug)]
pub struct Checked<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
    versions: CommitVersions,
    _agg: aggregate_guard::AggregateClosed<'c>,
    _rev: reversal_guard::ReversalClosed<'c>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    receipt: CommitReceipt,
}

impl<'c, E, C, T> Proposed<'c, E, C, T> {
    #[must_use]
    pub const fn new(commit: &'c CellCommit<E, C, T>) -> Self {
        Self { commit }
    }

    pub fn authorize<X>(
        self,
        owned_rows: Option<OwnedRowsCommitProof>,
        stamp: Option<crate::CreatorStampProof>,
    ) -> Result<Authorized<'c, E, C, T>, CommitError<X>> {
        Ok(Authorized {
            commit: self.commit,
            owned_rows: owned_rows.map(Box::new),
            _stamp: stamp.map(Box::new),
        })
    }
}

impl<'c, E: 'static, C, T: Serialize> Authorized<'c, E, C, T> {
    pub fn check<V: CommitView + ?Sized>(
        self,
        model: &CommitModel<'_, '_>,
        view: &V,
    ) -> Result<Checked<'c, E, C, T>, CommitError<V::Error>> {
        ownership_guard::check(self.commit, *model, view, self.owned_rows.as_deref())?;
        let (versions, row_owners) = check_commit(self.commit, *model, view)?;
        let agg = aggregate_guard::check(self.commit, *model, view)?;
        let rev = reversal_guard::check(self.commit, *model, view, &row_owners)?;
        Ok(Checked {
            commit: self.commit,
            versions,
            _agg: agg,
            _rev: rev,
        })
    }
}

impl<'c, E, C, T> Checked<'c, E, C, T> {
    #[must_use]
    pub const fn proposal(&self) -> &'c CellCommit<E, C, T> {
        self.commit
    }

    #[must_use]
    pub const fn versions(&self) -> &CommitVersions {
        &self.versions
    }

    #[must_use]
    pub fn into_versions(self) -> CommitVersions {
        self.versions
    }

    #[must_use]
    pub fn committed(self, receipt: CommitReceipt) -> Committed {
        Committed { receipt }
    }
}

impl Committed {
    #[must_use]
    pub const fn receipt(&self) -> &CommitReceipt {
        &self.receipt
    }

    #[must_use]
    pub fn into_receipt(self) -> CommitReceipt {
        self.receipt
    }
}

fn check_fact_version<X>(
    key: &FactKey,
    expected: FactVersion,
    observed: Result<FactVersion, X>,
) -> Result<(), CommitError<X>> {
    if let Some((key, expected, actual)) =
        crate::commit_versions::compare_version(key, expected.0, observed.map(|version| version.0))
            .map_err(CommitError::Host)?
    {
        return Err(CommitError::Conflict {
            key: key.clone(),
            expected: FactVersion(expected),
            current: FactVersion(actual),
        });
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "sequential commit admission stages (CAS, links, reads, cardinality, invariants)"
)]
fn check_commit<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<(CommitVersions, row_owners::RowOwners), CommitError<V::Error>> {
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
        let canonical = model.canonical_key(&read.key);
        if !seen_facts.insert(canonical.clone()) {
            return Err(CommitError::DuplicateKey {
                key: read.key.clone(),
            });
        }
        check_fact_version(
            &read.key,
            read.expected,
            view.version(canonical.as_fact_key()),
        )?;
    }
    let mut written = Vec::with_capacity(commit.writes.len());
    let mut post_puts: Vec<&ObjectTypeName> = Vec::with_capacity(commit.writes.len());
    let mut post_rows: BTreeMap<CanonicalKey, overlay_core::RowChange> = BTreeMap::new();
    let mut has_deletes = false;
    for write in &commit.writes {
        let canonical = model.canonical_key(&write.key);
        if !seen_facts.insert(canonical.clone()) {
            return Err(CommitError::DuplicateKey {
                key: write.key.clone(),
            });
        }
        let current = view
            .version(canonical.as_fact_key())
            .map_err(CommitError::Host)?;
        if matches!(write.mutation, FactMutation::Put { .. }) {
            let live = view
                .concrete(canonical.as_fact_key())
                .map_err(CommitError::Host)?;
            if current.has_committed_deletion(live.is_some()) {
                return Err(CommitError::IdentityReuse);
            }
            check_fact_version(&write.key, write.expected, Ok(current))?;
            if let Some(concrete) = live
                && concrete != write.key.object_type
            {
                return Err(CommitError::TypeMismatch {
                    key: write.key.clone(),
                });
            }
        } else {
            check_fact_version(&write.key, write.expected, Ok(current))?;
            if view
                .concrete(canonical.as_fact_key())
                .map_err(CommitError::Host)?
                .is_some_and(|concrete| !model.is_a(&concrete, &write.key.object_type))
            {
                return Err(CommitError::TypeMismatch {
                    key: write.key.clone(),
                });
            }
            has_deletes = true;
        }
        let next = current.checked_next().ok_or(CommitError::Overflow)?;
        let change = match write.mutation {
            FactMutation::Put { .. } => {
                let slot = post_puts.len();
                post_puts.push(&write.key.object_type);
                overlay_core::RowChange::Put {
                    slot,
                    version: next.0,
                }
            }
            FactMutation::Delete => overlay_core::RowChange::Delete { version: next.0 },
        };
        post_rows.insert(canonical, change);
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
        if let Some((key, expected, actual)) = crate::commit_versions::compare_version(
            &link.key,
            link.expected.0,
            view.link_version(&canonical).map(|version| version.0),
        )
        .map_err(CommitError::Host)?
        {
            return Err(CommitError::LinkConflict {
                key: Box::new(key.clone()),
                expected: FactVersion(expected),
                current: FactVersion(actual),
            });
        }
        let next = link.expected.checked_next().ok_or(CommitError::Overflow)?;
        linked.push(WrittenLinkVersion {
            key: link.key.clone(),
            version: next,
        });
    }
    for link_read in &commit.link_reads {
        let source = model.canonical_key(&link_read.source);
        let link = link_read.link.as_str();
        let read = match &link_read.held_by {
            Some(holder) => view.link_sources(source.as_fact_key(), (holder, link)),
            None => view.link_targets(source.as_fact_key(), link),
        };
        let Some(actual) = read.map_err(CommitError::Host)? else {
            return Err(CommitError::UnsupportedLinkRead {
                source_key: link_read.source.clone(),
                link: link_read.link.clone(),
            });
        };
        let mut expected: Vec<_> = link_read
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
        if link_read.held_by.is_some() {
            expected.sort_by(|left, right| left.key.cmp(&right.key));
        }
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
    let row_owners = immutable::check_changes(commit, model, view)?;
    if !commit.links.is_empty() || has_deletes {
        check_link_cardinality(commit, model, view, &post_puts, &post_rows)?;
    }
    required_links::check(commit, model, view)?;
    check_object_invariants(commit, model, view)?;
    Ok((CommitVersions { written, linked }, row_owners))
}

#[expect(
    clippy::too_many_lines,
    reason = "checks link endpoints, target types, deleted-object dangling links, and cardinality"
)]
fn check_link_cardinality<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    post_puts: &[&ObjectTypeName],
    post_rows: &BTreeMap<CanonicalKey, overlay_core::RowChange>,
) -> Result<(), CommitError<V::Error>> {
    let mut post_changes: Vec<(LinkKey, bool)> = Vec::with_capacity(commit.links.len());
    for link in &commit.links {
        let key = model.canonical_link(&link.key);
        let is_add = matches!(link.mutation, LinkMutation::Add { .. });
        post_changes.push((key, is_add));
    }
    let resolve_type = |key: &FactKey| -> Result<Option<ObjectTypeName>, CommitError<V::Error>> {
        let canonical = model.canonical_key(key);
        match overlay_core::resolve(post_puts, post_rows.get(&canonical).copied())
            .ok_or(CommitError::Overflow)?
        {
            overlay_core::RowSource::Put { row, version } => {
                if version == 0 {
                    return Err(CommitError::Overflow);
                }
                Ok(Some(ObjectTypeName::clone(row)))
            }
            overlay_core::RowSource::Deleted { tombstone } => {
                if tombstone == 0 {
                    return Err(CommitError::Overflow);
                }
                Ok(None)
            }
            overlay_core::RowSource::Before => view
                .concrete(canonical.as_fact_key())
                .map_err(CommitError::Host),
        }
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
        let canonical = model.canonical_key(&write.key);
        let mut live: BTreeSet<LinkKey> = view
            .links_of(canonical.as_fact_key())
            .map_err(CommitError::Host)?
            .into_iter()
            .map(|existing| model.canonical_link(&existing))
            .collect();
        for (edge, is_add) in &post_changes {
            if edge.source == *canonical.as_fact_key() || edge.target == *canonical.as_fact_key() {
                match overlay_core::edge_delta(
                    overlay_core::EdgePresence::from_live(live.contains(edge)),
                    overlay_core::EdgeMutation::from_add(*is_add),
                ) {
                    overlay_core::EdgeDelta::Insert => {
                        live.insert(edge.clone());
                    }
                    overlay_core::EdgeDelta::Remove => {
                        live.remove(edge);
                    }
                    overlay_core::EdgeDelta::Keep => {}
                }
            }
        }
        if let Some(dangling) = live.into_iter().next() {
            return Err(CommitError::DanglingLink {
                key: Box::new(dangling),
                missing: write.key.clone(),
            });
        }
    }
    let mut acyclic = acyclic::AcyclicRoles::default();
    for (link, key, source_type, decl) in resolved_adds {
        let Some(owner) = model.link_owner(&source_type, &key.link) else {
            continue;
        };
        let limits = model
            .link_limits(&source_type, &key.link)
            .map_err(|interface| CommitError::InvariantModel {
                key: key.source.clone(),
                interface: interface.0,
            })?;
        if limits.one_target {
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
            let taken = view
                .has_link_target(&key.source, &key.link, &excluded)
                .map_err(CommitError::Host)?;
            one_record(taken, (&link.key, &key.source))?;
        }
        for limited in &limits.one_source_of {
            let mut added = false;
            let mut excluded = BTreeSet::new();
            for (edge, add) in &post_changes {
                if edge.link != key.link || edge.target != key.target {
                    continue;
                }
                if *add {
                    let source = resolve_type(&edge.source)?
                        .unwrap_or_else(|| edge.source.object_type.clone());
                    if !limited.iter().any(|held| model.is_a(&source, held)) {
                        continue;
                    }
                    if added {
                        return Err(CommitError::LinkCardinality {
                            key: Box::new(link.key.clone()),
                            endpoint: key.target.clone(),
                        });
                    }
                    added = true;
                }
                excluded.insert(edge.source.clone());
            }
            let taken = view
                .has_link_source(limited, &key.target, &key.link, &excluded)
                .map_err(CommitError::Host)?;
            one_record(taken, (&link.key, &key.target))?;
        }
        if decl.acyclic {
            acyclic.include(owner, key);
        }
    }
    acyclic.check(model, view, &post_changes, resolve_type)
}

fn check_object_invariants<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<(), CommitError<V::Error>> {
    for write in &commit.writes {
        let FactMutation::Put { values } = &write.mutation else {
            continue;
        };
        let object_type = &write.key.object_type;
        let effective = values_to_save(&write.key, model, view, values)?;
        for def in model.catalog.ancestry(object_type) {
            for inv in &def.invariants {
                if !inv.classification.is_integrity() {
                    continue;
                }
                let owner = InvariantOwner::Object(def.name.clone());
                let checked = check_invariant(&write.key, owner, inv, &effective);
                if checked.is_err()
                    && !(v2_row_laws::needs_only_the_record(&inv.rule)
                        && keeps_law_inputs(&write.key, model, view, inv, &effective)?)
                {
                    return checked;
                }
            }
        }
        let interfaces = model
            .catalog
            .required_interfaces(object_type)
            .map_err(|interface| CommitError::InvariantModel {
                key: write.key.clone(),
                interface: interface.0,
            })?;
        for def in interfaces {
            for inv in &def.invariants {
                if !inv.classification.is_integrity()
                    || !inv.governs(def.name.as_str())
                    || !v2_row_laws::needs_only_the_record(&inv.rule)
                {
                    continue;
                }
                let checked = check_interface_reads(&write.key, model, def, inv).and_then(|()| {
                    let owner = InvariantOwner::Interface(def.name.clone());
                    check_invariant(&write.key, owner, inv, &effective)
                });
                if checked.is_err() && !keeps_law_inputs(&write.key, model, view, inv, &effective)?
                {
                    return checked;
                }
            }
        }
    }
    Ok(())
}

fn check_invariant<X>(
    key: &FactKey,
    owner: InvariantOwner,
    inv: &Invariant,
    values: &norn_ir::RuntimeObject,
) -> Result<(), CommitError<X>> {
    match v2_row_laws::evaluate_invariant_row(&inv.rule, values) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CommitError::InvariantViolation {
            key: Box::new(key.clone()),
            owner,
            version: "3".to_owned(),
            id: inv.id.clone(),
            message: inv.message.clone(),
            outcome: Box::new(DataQualityOutcome::NotSatisfied),
        }),
        Err(reason) => Err(CommitError::EffectiveValues {
            key: key.clone(),
            reason,
        }),
    }
}

fn check_interface_reads<X>(
    key: &FactKey,
    model: CommitModel<'_, '_>,
    def: &InterfaceDef,
    inv: &Invariant,
) -> Result<(), CommitError<X>> {
    let Some(effective) = model.catalog.effective_type(&key.object_type) else {
        return Ok(());
    };
    for path in inv.rule.program.read_paths() {
        if effective
            .property(path.property.as_str())
            .is_some_and(EffectiveProperty::is_computed)
        {
            return Err(CommitError::EffectiveValues {
                key: key.clone(),
                reason: format!(
                    "{} {} reads computed property {}",
                    def.name.as_str(),
                    inv.id.as_str(),
                    path.property.as_str()
                ),
            });
        }
    }
    Ok(())
}

fn values_to_save<V: CommitView + ?Sized>(
    key: &FactKey,
    model: CommitModel<'_, '_>,
    view: &V,
    values: &norn_ir::RuntimeObject,
) -> Result<norn_ir::RuntimeObject, CommitError<V::Error>> {
    let invalid = |error: crate::EffectiveValuesError| CommitError::EffectiveValues {
        key: key.clone(),
        reason: error.to_string(),
    };
    let (effective, beyond) = model
        .catalog
        .normalized_object_values(&key.object_type, values)
        .map_err(invalid)?;
    if beyond.is_empty() {
        return Ok(effective);
    }
    let stored = stored_values(key, model, view)?;
    let changed = beyond.into_iter().find(|(property, _)| {
        stored
            .as_ref()
            .is_none_or(|stored| stored.get(property) != effective.get(property))
    });
    changed.map_or(Ok(effective), |(_, error)| Err(invalid(error)))
}

fn stored_values<V: CommitView + ?Sized>(
    key: &FactKey,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<Option<norn_ir::RuntimeObject>, CommitError<V::Error>> {
    let stored = view
        .object_values(model.canonical_key(key).as_fact_key())
        .map_err(CommitError::Host)?;
    Ok(stored.and_then(|stored| {
        let normalized = model
            .catalog
            .normalized_object_values(&key.object_type, &stored);
        normalized.ok().map(|(values, _)| values)
    }))
}

fn keeps_law_inputs<V: CommitView + ?Sized>(
    key: &FactKey,
    model: CommitModel<'_, '_>,
    view: &V,
    inv: &Invariant,
    after: &norn_ir::RuntimeObject,
) -> Result<bool, CommitError<V::Error>> {
    let Some(before) = stored_values(key, model, view)? else {
        return Ok(false);
    };
    let read = inv
        .rule
        .program
        .read_paths()
        .into_iter()
        .map(|path| path.property);
    let inputs = model.catalog.stored_inputs(&key.object_type, read);
    Ok(inputs.iter().all(|property| {
        let [held, given] = [&before, after].map(|values| {
            values
                .get(property.as_str())
                .filter(|value| **value != norn_ir::RuntimeValue::Null)
        });
        held == given
    }))
}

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
