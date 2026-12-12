//! Read-only evidence for a trusted synthetic scenario. Open before executing the
//! run on its isolated cell. The harness owns run uniqueness and reviewed pins.
//! References are correlation handles, never bearer credentials or live evidence.
//! Missing, inaccessible and unverifiable evidence all return `None`.

use norn_ir::{
    RuntimeValue,
    completeness::{
        Analysis, Assertion, Batch, Binding, Coverage, Grade, Keys, Kind, Observation, Origin,
        Pins, Probe, RowMapping, RowPair, Window,
    },
};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{MAIN_WORLD, Receipt, compute::lineage::keyed_receipt_handle};
use norn_kernel::{ACTION_CALL_TYPE, ActionCallRecord};
use serde::Serialize;

use super::{
    ActionAnswer, ActionQuery, LocalActor, LocalCell, Refusal, ScopeQuery, policy, with_authority,
};
use crate::authz::{ReadCapability, ReadRequest};

/// Reviewed before the first observation. Commits are absolute, inclusive positions.
#[derive(Clone, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunPolicy {
    /// Unique synthetic execution identifier.
    pub run_ref: String,
    /// Reviewed requirements.
    pub profile_revision: String,
    /// Reviewed correlation bindings.
    pub binding_revision: String,
    /// Original-mutation assertion with an absolute deadline and exact sources.
    pub assertion: Assertion,
    /// Reviewed implementation paths and unresolved roles.
    pub binding: Binding,
    /// Optional per-row mapping, frozen before the first action. Both sides
    /// must write the parent, row and ownership link in the same commit.
    /// Parent keys must share the same reviewed business identity domain.
    pub rows: Option<RowPair>,
    /// Require the effect to be recorded by this distinct synthetic principal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub independent_effect_actor: Option<String>,
}

impl RunPolicy {
    fn reviews(&self, ty: &str) -> bool {
        self.assertion.sources.contains(ty)
    }
}

/// A retained incarnation. A link mutation alone does not establish a live edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionRef {
    /// Opaque object or edge identity.
    pub subject_ref: String,
    /// Committed version, including tombstones.
    pub version: u64,
    /// Citation for this subject, version and producing commit.
    pub evidence_ref: String,
}

/// One original action, independent of how often the request was replayed.
#[derive(Debug, PartialEq, Eq)]
pub struct OriginalReceipt {
    /// Deduplication key.
    pub commit_ref: String,
    /// Original ledger position.
    pub commit_seq: u64,
    /// Recorded actor, checked against the authorized caller.
    pub actor_ref: String,
    /// Versions written for reviewed sources.
    pub facts: Vec<VersionRef>,
    /// Edge versions written by this same commit.
    pub links: Vec<VersionRef>,
    projections: BTreeMap<String, Projection>,
}

#[derive(Debug, PartialEq, Eq)]
struct Projection {
    primary: VersionRef,
    keys: Keys,
    versions: BTreeSet<String>,
}

impl OriginalReceipt {
    /// Opaque version citations for the analyzer, independent of receipt row order.
    #[must_use]
    pub fn version_refs(&self) -> BTreeSet<&str> {
        self.facts
            .iter()
            .chain(&self.links)
            .map(|v| v.evidence_ref.as_str())
            .collect()
    }
}

/// A borrowed cell and a frozen read context. No retained side log.
pub struct Evidence<'a> {
    cell: &'a LocalCell,
    scope: ScopeQuery,
    actor: LocalActor,
    witness: Option<LocalActor>,
    policy: RunPolicy,
    revision: (u64, String),
    scope_ref: String,
    run_ref: String,
    first: u64,
    anchor: String,
}

impl LocalCell {
    /// Start a synthetic run at the current frontier. Never backdate a run.
    #[must_use]
    pub fn evidence(
        &self,
        scope: &ScopeQuery,
        actor: &LocalActor,
        policy: &RunPolicy,
    ) -> Option<Evidence<'_>> {
        self.evidence_with_witness(scope, actor, policy, None)
    }

    /// The trusted scenario supplies an independently authorized reader for a
    /// pinned effect. Neither principal borrows the other's write authority.
    /// Both must retain full access to the observed sources at the same frontier.
    #[must_use]
    pub fn evidence_with_witness(
        &self,
        scope: &ScopeQuery,
        actor: &LocalActor,
        policy: &RunPolicy,
        witness: Option<&LocalActor>,
    ) -> Option<Evidence<'_>> {
        self.admit_read(scope, Some(actor)).ok()?;
        if policy.independent_effect_actor.as_ref() != witness.map(|peer| &peer.user_id) {
            return None;
        }
        if let Some(peer) = witness {
            if peer.user_id.trim().is_empty()
                || norn_ir::canonical::nfc(peer.user_id.trim())
                    == norn_ir::canonical::nfc(actor.user_id.trim())
            {
                return None;
            }
            self.admit_read(scope, Some(peer)).ok()?;
        }
        let a = &policy.assertion;
        let roles = if let Some(pair) = &policy.rows {
            pair.trigger
                .properties
                .keys()
                .cloned()
                .chain([pair.trigger.parent_role.clone()])
                .collect()
        } else {
            BTreeSet::from(["subject".to_owned()])
        };
        if a.keys != roles
            || a.requirement_id != policy.binding.requirement_id
            || a.assertion_id != policy.binding.assertion_id
            || !matches!(
                a.analysis,
                Analysis::TransactionEffect | Analysis::Compensation | Analysis::Attribution
            )
            || policy.assertion.sources.is_empty()
            || policy.rows.as_ref().is_some_and(|pair| {
                !norn_checker::completeness::reviewed_rows(pair, &policy.assertion.sources)
            })
            || policy.assertion.trigger == policy.assertion.effect
            || [
                &policy.run_ref,
                &policy.binding_revision,
                &policy.profile_revision,
                &policy.assertion.requirement_id,
                &policy.assertion.assertion_id,
                &policy.assertion.trigger,
                &policy.assertion.effect,
            ]
            .iter()
            .any(|pin| pin.trim().is_empty())
        {
            return None;
        }
        let ((head, _), snapshot) = self.prepare_read().ok()?;
        let revision = snapshot.identity()?.clone();
        let first = head.checked_add(1)?;
        if first > policy.assertion.deadline_commit {
            return None;
        }
        let scope_ref = self.reference(&("scope", &scope.org_id, &scope.environment_id))?;
        let anchor = {
            let cell = self.host.cell().ok()?;
            Self::anchor(&cell, head)?
        };
        let run_ref = self.reference(&(
            "synthetic",
            &scope_ref,
            &actor.user_id,
            &revision,
            first,
            &anchor,
            policy,
        ))?;
        let run = Evidence {
            cell: self,
            scope: scope.clone(),
            actor: actor.clone(),
            witness: witness.cloned(),
            policy: policy.clone(),
            revision,
            scope_ref,
            run_ref,
            first,
            anchor,
        };
        run.inspect(|cell, frontier| {
            if let Some(pair) = &policy.rows {
                Self::check_collections(cell, pair)?;
            }
            (frontier == head).then_some(())
        })?;
        Some(run)
    }

    /// Check the admitted collection and row identity even for empty windows.
    fn check_collections(cell: &Cell, pair: &RowPair) -> Option<()> {
        let model = cell.owner().model();
        let mut collections = BTreeMap::new();
        for ty in model.object_types() {
            for c in &ty.owned_collections {
                collections.insert((ty.name.as_str(), c.id.as_str()), c);
            }
        }
        let row_role = |mapping: &RowMapping| {
            let collection =
                collections.get(&(mapping.parent_type.as_str(), mapping.link.as_str()))?;
            if collection.child_type.as_str() != mapping.row_type {
                return None;
            }
            let properties: BTreeMap<_, _> = model
                .effective_property_types(&mapping.row_type)
                .ok()?
                .into_iter()
                .collect();
            let mut row = None;
            for (role, id) in &mapping.properties {
                properties.get(id)?.as_ref()?;
                if id == collection.row_id_property.as_str() {
                    row = Some(role.clone());
                }
            }
            row
        };
        if row_role(&pair.trigger)? != row_role(&pair.effect)? {
            return None;
        }
        Some(())
    }

    fn anchor(cell: &Cell, head: u64) -> Option<String> {
        let store = cell.owner();
        let id = store.cell_id().ok()??;
        let receipt = store.read().receipt_at(head).ok()??;
        Some(format!("{}:{}", String::from(id), receipt.hash))
    }

    fn reference(&self, value: &impl Serialize) -> Option<String> {
        let input = String::from_utf8(norn_ir::canonical::canonical_json_of(value).ok()?).ok()?;
        Some(keyed_receipt_handle(&self.disclosure.handle_key, &input))
    }
}

type Cell = crate::host::ActionCell<norn_cell::engine::NativeEngine>;

impl Evidence<'_> {
    /// Physical organization and environment.
    #[must_use]
    pub fn scope_ref(&self) -> &str {
        &self.scope_ref
    }

    /// Scoped execution pin, including the reviewed policy and starting frontier.
    #[must_use]
    pub fn run_ref(&self) -> &str {
        &self.run_ref
    }

    /// Active admission receipt digest.
    #[must_use]
    pub fn definition_revision(&self) -> &str {
        &self.revision.1
    }

    /// First eligible position, including when a complete witness is unavailable.
    #[must_use]
    pub const fn first_commit(&self) -> u64 {
        self.first
    }

    /// Reject partial authority even for a currently empty source. Slice-only
    /// and row-conditional grants cannot justify a complete source scan.
    fn inspect<T>(&self, read: impl FnOnce(&Cell, u64) -> Option<T>) -> Option<T> {
        let peer_head = match &self.witness {
            Some(peer) => Some(self.inspect_as(peer, |_, head| Some(head))?),
            None => None,
        };
        self.inspect_as(&self.actor, |cell, head| {
            if peer_head.is_some_and(|prior| prior != head) {
                return None;
            }
            read(cell, head)
        })
    }

    fn inspect_as<T>(
        &self,
        actor: &LocalActor,
        read: impl FnOnce(&Cell, u64) -> Option<T>,
    ) -> Option<T> {
        let local = self.cell;
        let _epoch = local.definitions_epoch.read().ok()?;
        let (version, snapshot) = local.prepare_read().ok()?;
        if snapshot.identity()? != &self.revision {
            return None;
        }
        with_authority(Some(actor), &local.policies, &snapshot, || {
            let cell = local.host.cell().ok()?;
            let store = cell.owner();
            let reader = store.read();
            if reader.snapshot_version().ok()? != version
                || LocalCell::anchor(&cell, self.first.checked_sub(1)?)? != self.anchor
                || reader.stores_markings().ok()?
                || !local.host.marking_catalog(&reader).ok()?.is_empty()
            {
                return None;
            }
            if self.policy.reviews(ACTION_CALL_TYPE) {
                return None;
            }
            let sources = self.policy.assertion.sources.iter().map(String::as_str);
            for ty in sources.chain([ACTION_CALL_TYPE]) {
                if !store.model().has_type(ty)
                    || !snapshot.authorize_full_read(actor, ty, local.scope(), false)
                {
                    return None;
                }
                for capability in [
                    ReadCapability::Population,
                    ReadCapability::Values,
                    ReadCapability::Sources,
                ] {
                    let access = policy::build_read_access(
                        local.scope(),
                        &actor.user_id,
                        capability,
                        ty,
                        None,
                    );
                    if !local.host.read_permitted(&ReadRequest {
                        capability,
                        access: &access,
                    }) {
                        return None;
                    }
                }
            }
            let result = read(&cell, version.0)?;
            (reader.snapshot_version().ok()? == version).then_some(result)
        })
    }

    fn reference(&self, value: &impl Serialize) -> Option<String> {
        self.cell.reference(&(&self.run_ref, value))
    }

    fn versions(
        &self,
        cell: &Cell,
        receipt: &Receipt,
    ) -> Option<(Vec<VersionRef>, Vec<VersionRef>)> {
        let body = &receipt.body;
        if body.world != MAIN_WORLD
            || body.definitions_version != self.revision.0
            || !(self.first..=self.policy.assertion.deadline_commit).contains(&body.commit_seq)
        {
            return None;
        }
        let cite = |subject_ref: String, version| {
            let evidence_ref =
                self.reference(&("version", &receipt.hash, &subject_ref, version))?;
            Some(VersionRef {
                subject_ref,
                version,
                evidence_ref,
            })
        };
        let mut facts = Vec::new();
        let mut links = Vec::new();
        for row in &body.written {
            if self.policy.reviews(&row.object_type) {
                let proof = cell
                    .owner()
                    .read()
                    .fact_version_evidence(MAIN_WORLD, &row.object_type, &row.key, row.version)
                    .ok()?;
                if proof.receipt().hash != receipt.hash {
                    return None;
                }
                facts.push(cite(
                    self.reference(&("fact", &row.object_type, &row.key))?,
                    row.version,
                )?);
            }
        }
        for edge in &body.linked {
            if self.policy.reviews(&edge.object_type) {
                if !self.policy.reviews(&edge.target_type) {
                    return None;
                }
                let subject = self.reference(&(
                    "edge",
                    &edge.object_type,
                    &edge.source,
                    &edge.link,
                    &edge.target_type,
                    &edge.target,
                ))?;
                links.push(cite(subject, edge.version)?);
            }
        }
        Some((facts, links))
    }

    /// Select a unique reviewed row without returning stored property values
    /// or relying on receipt order. Projection rechecks the entire binding.
    #[must_use]
    pub fn select_row<'r>(
        &self,
        receipt: &'r OriginalReceipt,
        role: &str,
        value: &RuntimeValue,
    ) -> Option<&'r VersionRef> {
        let expected = self.reference(&("property", role, value))?;
        let mut rows = receipt.facts.iter().filter(|fact| {
            receipt
                .projections
                .get(&fact.evidence_ref)
                .and_then(|p| p.keys.get(role))
                == Some(&expected)
        });
        let chosen = rows.next()?;
        rows.next().is_none().then_some(chosen)
    }

    /// A mutation may be a deletion. Require the exact retained live edge.
    fn project_rows(
        &self,
        cell: &Cell,
        receipt: &Receipt,
        mapping: &RowMapping,
        facts: &[VersionRef],
        links: &[VersionRef],
    ) -> Option<BTreeMap<String, Projection>> {
        let body = &receipt.body;
        let written = || {
            body.written
                .iter()
                .filter(|r| self.policy.reviews(&r.object_type))
                .zip(facts)
        };
        let parents: BTreeMap<_, _> = written()
            .filter(|(r, _)| r.object_type == mapping.parent_type)
            .map(|(r, f)| (&r.key, f))
            .collect();
        let mut edges = BTreeMap::new();
        for (edge, link) in body
            .linked
            .iter()
            .filter(|e| self.policy.reviews(&e.object_type))
            .zip(links)
        {
            if edge.object_type == mapping.parent_type
                && edge.link == mapping.link
                && edge.target_type == mapping.row_type
                && edges.insert(&edge.target, (edge, link)).is_some()
            {
                return None;
            }
        }
        let mut result = BTreeMap::new();
        let reader = cell.owner().read();
        for (row, fact) in written().filter(|(r, _)| r.object_type == mapping.row_type) {
            let (edge, link) = edges.remove(&row.key)?;
            if reader
                .link_version(
                    MAIN_WORLD,
                    &edge.object_type,
                    &edge.link,
                    &edge.source,
                    &edge.target_type,
                    &edge.target,
                )
                .ok()?
                != edge.version
            {
                return None;
            }
            reader
                .link(
                    MAIN_WORLD,
                    &edge.object_type,
                    &edge.link,
                    &edge.source,
                    &edge.target,
                )
                .ok()??;
            let parent = *parents.get(&edge.source)?;
            let proof = reader
                .fact_version_evidence(MAIN_WORLD, &row.object_type, &row.key, row.version)
                .ok()?;
            let values = proof.snapshot().values.as_ref()?;
            let mut keys = Keys::new();
            keys.insert(
                mapping.parent_role.clone(),
                self.reference(&("parent", &mapping.parent_role, &edge.source))?,
            );
            for (role, property) in &mapping.properties {
                let value = values.get(property)?;
                match value {
                    RuntimeValue::String(text) if !text.trim().is_empty() => (),
                    RuntimeValue::Number(_) | RuntimeValue::Bool(_) => (),
                    RuntimeValue::String(_)
                    | RuntimeValue::Null
                    | RuntimeValue::Object(_)
                    | RuntimeValue::Array(_) => return None,
                }
                keys.insert(role.clone(), self.reference(&("property", role, value))?);
            }
            let versions = [fact, parent, link].map(|v| v.evidence_ref.clone()).into();
            if result
                .insert(
                    fact.evidence_ref.clone(),
                    Projection {
                        primary: fact.clone(),
                        keys,
                        versions,
                    },
                )
                .is_some()
            {
                return None;
            }
        }
        Some(result)
    }

    fn expected_actor(&self, action: &str) -> &LocalActor {
        if action == self.policy.assertion.effect {
            return self.witness.as_ref().unwrap_or(&self.actor);
        }
        &self.actor
    }

    /// Resolve a recorded action via the original call fact, never a supplied receipt string.
    #[must_use]
    pub fn original(&self, action: &str, key: &str) -> Option<OriginalReceipt> {
        self.inspect(|cell, head| {
            let receipt = crate::actions::original_receipt(cell.owner(), action, key).ok()?;
            let call_key = format!("{action}/{key}");
            let call = receipt
                .body
                .written
                .iter()
                .find(|row| row.object_type == ACTION_CALL_TYPE && row.key == call_key)?;
            let retained = cell
                .owner()
                .read()
                .object_at_version(MAIN_WORLD, ACTION_CALL_TYPE, &call_key, call.version)
                .ok()??;
            let record = ActionCallRecord::from_values(&retained.values)?;
            let commit_seq = receipt.body.commit_seq;
            if commit_seq > head
                || record.action_id != action
                || record.actor != self.expected_actor(action).user_id
                || !self.policy.reviews(record.object.object_type.as_str())
            {
                return None;
            }
            let (facts, links) = self.versions(cell, &receipt)?;
            let mapping = self.policy.rows.as_ref().and_then(|pair| {
                if action == self.policy.assertion.trigger {
                    Some(&pair.trigger)
                } else if action == self.policy.assertion.effect {
                    Some(&pair.effect)
                } else {
                    None
                }
            });
            let projections = if let Some(mapping) = mapping {
                self.project_rows(cell, &receipt, mapping, &facts, &links)?
            } else if let [fact] = facts.as_slice() {
                let keys = Keys::from([("subject".into(), fact.subject_ref.clone())]);
                let versions = facts
                    .iter()
                    .chain(&links)
                    .map(|v| v.evidence_ref.clone())
                    .collect();
                BTreeMap::from([(
                    fact.evidence_ref.clone(),
                    Projection {
                        primary: fact.clone(),
                        keys,
                        versions,
                    },
                )])
            } else {
                BTreeMap::new()
            };
            Some(OriginalReceipt {
                projections,
                commit_ref: self.reference(&("commit", &receipt.hash))?,
                commit_seq,
                actor_ref: self.reference(&("actor", &record.actor))?,
                facts,
                links,
            })
        })
    }

    /// Set equality alone establishes mutation coverage only. The caller must
    /// first validate every projected instance and its reviewed causal binding.
    fn mutation_window(&self, observed: &[Observation]) -> Option<String> {
        self.inspect(|cell, head| {
            if head < self.policy.assertion.deadline_commit {
                return None;
            }
            let mut retained = BTreeSet::new();
            let mut chain = self.run_ref.clone();
            for seq in self.first..=self.policy.assertion.deadline_commit {
                let receipt = cell.owner().read().receipt_at(seq).ok()??;
                let (written, linked) = self.versions(cell, &receipt)?;
                retained.extend(written.into_iter().chain(linked).map(|v| v.evidence_ref));
                chain = self.reference(&("window", chain, seq, receipt.hash))?;
            }
            let supplied: BTreeSet<_> = observed
                .iter()
                .flat_map(|event| event.version_refs.iter().map(String::as_str))
                .collect();
            retained
                .iter()
                .map(String::as_str)
                .eq(supplied)
                .then_some(chain)
        })
    }

    /// Capture a successful governed point read. A withheld row supplies no citation.
    #[must_use]
    pub fn read_ref(&self, ty: &str, id: &str) -> Option<String> {
        if !self.policy.reviews(ty) {
            return None;
        }
        let before = self.inspect(|_, head| Some(head))?;
        let row = self
            .cell
            .get_object(&self.scope, Some(&self.actor), ty, id)
            .ok()?;
        let version = serde_json::to_value(row).ok()?.get("version")?.as_u64()?;
        self.inspect(|_, head| {
            if head != before || head > self.policy.assertion.deadline_commit {
                return None;
            }
            self.reference(&("read", &self.actor.user_id, head, ty, id, version))
        })
    }

    /// Execute once, returning a separate refusal citation only for a disclosed
    /// failed precondition at the reviewed zero-based index with an unchanged
    /// ledger. An arbitrary 422 or a failure of another guard earns no citation.
    pub fn observe_action(
        &self,
        action: &str,
        body: &str,
        expected_precondition: usize,
    ) -> (Result<ActionAnswer, Refusal>, Option<String>) {
        let query = ActionQuery {
            org_id: self.scope.org_id.clone(),
            environment_id: self.scope.environment_id.clone(),
            version: Some(self.revision.0),
        };
        let before = self.inspect(|_, head| Some(head));
        let (result, trace) = super::explore_trace::capture(|| {
            self.cell
                .call_action(&query, Some(&self.actor), action, body)
        });
        let matched = trace
            .pointer("/decision/preconditions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|checks| {
                checks
                    .iter()
                    .any(|c| c["index"] == expected_precondition && c["satisfied"] == false)
            });
        let citation = result
            .as_ref()
            .err()
            .filter(|error| {
                self.expected_actor(action) == &self.actor
                    && matched
                    && error.status == 422
                    && error.code == "action.precondition_failed"
            })
            .and_then(|error| {
                self.inspect(|_, head| {
                    if Some(head) != before || head > self.policy.assertion.deadline_commit {
                        return None;
                    }
                    self.reference(&(
                        "refusal",
                        &self.actor.user_id,
                        head,
                        action,
                        body,
                        expected_precondition,
                        &error.code,
                        &error.reason,
                    ))
                })
            });
        (result, citation)
    }
}

/// A reviewed harness binding for one selected fact. The trigger must be
/// a fact citation in this batch. Business correlation remains pack-owned.
#[derive(Clone, Copy)]
pub struct OriginalBinding<'a> {
    /// Installed action identifier.
    pub action: &'a str,
    /// Lookup key, never projected.
    pub key: &'a str,
    /// A primary fact, never a supporting parent or edge.
    pub fact: &'a VersionRef,
    /// Explicit causal binding, never inferred from subject identity or timing.
    pub trigger: Option<&'a VersionRef>,
}

impl<'a> OriginalBinding<'a> {
    /// Select a single reviewed version. It is checked against the original
    /// receipt again at projection time.
    #[must_use]
    pub const fn new(
        action: &'a str,
        key: &'a str,
        fact: &'a VersionRef,
        trigger: Option<&'a VersionRef>,
    ) -> Self {
        Self {
            action,
            key,
            fact,
            trigger,
        }
    }
}

impl Evidence<'_> {
    /// Deliver the authorized batch and its frozen assertion together to the
    /// comparator. Unresolved actions cannot contribute a completeness witness.
    #[must_use]
    pub fn original_probe(&self, bindings: &[OriginalBinding<'_>]) -> Option<Probe> {
        let batch = self.original_batch(bindings)?;
        Some(Probe {
            pins: batch.pins.clone(),
            first_commit: self.first,
            assertions: vec![self.policy.assertion.clone()],
            bindings: vec![self.policy.binding.clone()],
            evidence: vec![batch],
        })
    }

    /// Reconcile selected facts against gap-free retained mutations. Only a
    /// complete causal projection can witness absence of an original effect.
    #[must_use]
    pub fn original_batch(&self, bindings: &[OriginalBinding<'_>]) -> Option<Batch> {
        let before = self.inspect(|_, head| Some(head))?;
        let mut receipts = BTreeMap::new();
        let mut selected = BTreeMap::new();
        let mut triggers = BTreeMap::new();
        let mut complete = true;
        for b in bindings {
            let original = receipts
                .entry((b.action, b.key))
                .or_insert_with(|| self.original(b.action, b.key));
            let Some(r) = original.as_ref() else {
                complete = false;
                continue;
            };
            let id = &b.fact.evidence_ref;
            let projection = r.projections.get(id)?;
            if &projection.primary != b.fact
                || (b.trigger.is_some() && b.action != self.policy.assertion.effect)
            {
                return None;
            }
            if b.action == self.policy.assertion.trigger {
                triggers.insert(id, (b.fact, r.commit_seq));
            }
            if let Some((prior, _)) = selected.insert(
                id,
                (
                    b.trigger,
                    Observation {
                        action: b.action.into(),
                        instance_ref: id.clone(),
                        kind: Kind::Original,
                        trigger_ref: None,
                        commit_ref: r.commit_ref.clone(),
                        commit_seq: r.commit_seq,
                        version_refs: projection.versions.clone(),
                        keys: projection.keys.clone(),
                        grade: Grade::Sampled,
                    },
                ),
            ) && prior != b.trigger
            {
                return None;
            }
        }
        let mut observations = Vec::new();
        for (cause, mut event) in selected.into_values() {
            if event.action == self.policy.assertion.effect {
                event.trigger_ref = cause
                    .filter(|t| {
                        triggers
                            .get(&t.evidence_ref)
                            .is_some_and(|(fact, seq)| fact == t && *seq < event.commit_seq)
                    })
                    .map(|t| t.evidence_ref.clone());
                complete &= event.trigger_ref.is_some();
            }
            observations.push(event);
        }
        let witness = complete
            .then(|| self.mutation_window(&observations))
            .flatten();
        let window_ref = self.reference(&("projection", &witness, &observations))?;
        let pins = Pins {
            origin: Origin::Synthetic,
            profile_revision: self.policy.profile_revision.clone(),
            binding_revision: self.policy.binding_revision.clone(),
            scope_ref: self.scope_ref.clone(),
            run_ref: self.run_ref.clone(),
            definition_revision: self.definition_revision().into(),
            window_ref,
        };
        let window = witness.map(|_| Window {
            first_commit: self.first,
            through_commit: self.policy.assertion.deadline_commit,
            coverage: vec![Coverage {
                requirement_id: self.policy.assertion.requirement_id.clone(),
                assertion_id: self.policy.assertion.assertion_id.clone(),
                kind: Kind::Original,
                causal_links_complete: true,
            }],
            sources: self.policy.assertion.sources.clone(),
            gap_free: true,
        });
        self.inspect(|_, head| {
            (head == before).then_some(Batch {
                pins,
                observations,
                window,
            })
        })
    }
}
