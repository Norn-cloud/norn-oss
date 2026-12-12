//! Read-only evidence for a trusted synthetic scenario. Open before executing the
//! run on its isolated cell. The harness owns run uniqueness and reviewed pins.
//! References are correlation handles, never bearer credentials or live evidence.
//! Missing, inaccessible and unverifiable evidence all return `None`.

use std::collections::BTreeSet;

use norn_cell::{MAIN_WORLD, Receipt, compute::lineage::keyed_receipt_handle};
use norn_kernel::{ACTION_CALL_TYPE, ActionCallRecord};
use serde::Serialize;

use super::{
    ActionAnswer, ActionQuery, LocalActor, LocalCell, Refusal, ScopeQuery, policy, with_authority,
};
use crate::authz::{ReadCapability, ReadRequest};

/// Reviewed before the first observation. Commits are absolute, inclusive positions.
#[derive(Clone, Serialize)]
pub struct RunPolicy {
    /// Unique synthetic execution identifier.
    pub run_ref: String,
    /// Reviewed requirements.
    pub profile_revision: String,
    /// Reviewed correlation bindings.
    pub binding_revision: String,
    /// Exact concrete object types and their outgoing link mutations.
    pub sources: BTreeSet<String>,
    /// Reviewed requirement and assertion for original mutations only.
    pub requirement_id: String,
    /// Assertion within this requirement.
    pub assertion_id: String,
    /// Installed trigger action.
    pub trigger_action: String,
    /// Installed effect action requiring an explicit causal link.
    pub effect_action: String,
    /// Required final ledger position.
    pub deadline_commit: u64,
}

impl RunPolicy {
    fn reviews(&self, ty: &str) -> bool {
        self.sources.contains(ty)
    }
}

/// A retained incarnation. A link mutation alone does not establish a live edge.
#[derive(Debug, PartialEq, Eq)]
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
        self.admit_read(scope, Some(actor)).ok()?;
        if policy.sources.is_empty()
            || policy.trigger_action == policy.effect_action
            || [
                &policy.run_ref,
                &policy.binding_revision,
                &policy.profile_revision,
                &policy.requirement_id,
                &policy.assertion_id,
                &policy.trigger_action,
                &policy.effect_action,
            ]
            .iter()
            .any(|pin| pin.trim().is_empty())
        {
            return None;
        }
        let ((head, _), snapshot) = self.prepare_read().ok()?;
        let revision = snapshot.identity()?.clone();
        let first = head.checked_add(1)?;
        if first > policy.deadline_commit {
            return None;
        }
        let scope_ref = self.reference(&("scope", &scope.org_id, &scope.environment_id))?;
        let anchor = {
            let cell = self.host.cell().ok()?;
            Self::anchor(&cell, head)?
        };
        // Batch pins must preserve the caller boundary enforced by original().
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
            policy: policy.clone(),
            revision,
            scope_ref,
            run_ref,
            first,
            anchor,
        };
        run.inspect(|_, frontier| (frontier == head).then_some(()))?;
        Some(run)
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
        let local = self.cell;
        let _epoch = local.definitions_epoch.read().ok()?;
        let (version, snapshot) = local.prepare_read().ok()?;
        if snapshot.identity()? != &self.revision {
            return None;
        }
        with_authority(Some(&self.actor), &local.policies, &snapshot, || {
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
            let sources = self.policy.sources.iter().map(String::as_str);
            for ty in sources.chain([ACTION_CALL_TYPE]) {
                if !store.model().has_type(ty)
                    || !snapshot.authorize_full_read(&self.actor, ty, local.scope(), false)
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
                        &self.actor.user_id,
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
            || !(self.first..=self.policy.deadline_commit).contains(&body.commit_seq)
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
                || record.actor != self.actor.user_id
                || !self.policy.reviews(record.object.object_type.as_str())
            {
                return None;
            }
            let (facts, links) = self.versions(cell, &receipt)?;
            Some(OriginalReceipt {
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
    fn mutation_window(
        &self,
        observed: &[(&OriginalBinding<'_>, OriginalReceipt)],
    ) -> Option<String> {
        self.inspect(|cell, head| {
            if head < self.policy.deadline_commit {
                return None;
            }
            let mut retained = BTreeSet::new();
            let mut chain = self.run_ref.clone();
            for seq in self.first..=self.policy.deadline_commit {
                let receipt = cell.owner().read().receipt_at(seq).ok()??;
                let (written, linked) = self.versions(cell, &receipt)?;
                retained.extend(written.into_iter().chain(linked).map(|v| v.evidence_ref));
                chain = self.reference(&("window", chain, seq, receipt.hash))?;
            }
            let supplied: BTreeSet<_> = observed
                .iter()
                .flat_map(|(_, r)| r.version_refs())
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
            if head != before || head > self.policy.deadline_commit {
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
                matched && error.status == 422 && error.code == "action.precondition_failed"
            })
            .and_then(|error| {
                self.inspect(|_, head| {
                    if Some(head) != before || head > self.policy.deadline_commit {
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

/// A reviewed harness binding for the same-object probe. The trigger must be
/// a fact citation in this batch. Business correlation remains pack-owned.
#[derive(Clone, Copy)]
pub struct OriginalBinding<'a> {
    /// Installed action identifier.
    pub action: &'a str,
    /// Lookup key, never projected.
    pub key: &'a str,
    /// The one reviewed fact for this call. Multi-fact calls require a
    /// separate adapter that can identify the intended rows and their links.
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
    /// Emit a synthetic completeness v1 batch for a reviewed same-object assertion.
    /// Each fact is a distinct instance. Only the opaque `subject` key is supplied.
    /// Decode against the analyzer's generated Batch contract before comparison.
    /// Coverage applies only to mutations of the exact reviewed concrete types.
    /// Never use it to infer absence of decisions, reads or external observations.
    #[must_use]
    pub fn original_batch(&self, bindings: &[OriginalBinding<'_>]) -> Option<serde_json::Value> {
        use serde_json::json;
        use std::collections::BTreeMap;

        let before = self.inspect(|_, head| Some(head))?;
        let resolved: Vec<_> = bindings
            .iter()
            .filter_map(|binding| {
                self.original(binding.action, binding.key)
                    .map(|receipt| (binding, receipt))
            })
            .collect();
        let mut complete = resolved.len() == bindings.len();
        let triggers: BTreeMap<_, _> = resolved
            .iter()
            .filter(|(candidate, _)| candidate.action == self.policy.trigger_action)
            .map(|(candidate, r)| (&candidate.fact.evidence_ref, (candidate.fact, r.commit_seq)))
            .collect();
        let mut observations = BTreeMap::new();
        for (binding, receipt) in &resolved {
            let fact = binding.fact;
            if receipt.facts.as_slice() != std::slice::from_ref(fact) {
                return None;
            }
            let effect = binding.action == self.policy.effect_action;
            if !effect && binding.trigger.is_some() {
                return None;
            }
            let trigger = binding.trigger.filter(|t| {
                triggers
                    .get(&t.evidence_ref)
                    .is_some_and(|(fact, seq)| fact == t && *seq < receipt.commit_seq)
            });
            complete &= !effect || trigger.is_some();
            let mut observation = json!({
                "action":binding.action, "instanceRef":fact.evidence_ref, "kind":"original",
                "commitRef":receipt.commit_ref, "commitSeq":receipt.commit_seq,
                "versionRefs":receipt.version_refs(), "keys":{"subject":fact.subject_ref}, "grade":"sampled"
            });
            if let Some(trigger) = trigger {
                observation
                    .as_object_mut()?
                    .insert("triggerRef".into(), json!(trigger.evidence_ref));
            }
            if let Some(previous) =
                observations.insert(&fact.evidence_ref, (binding.trigger, observation.clone()))
                && previous != (binding.trigger, observation)
            {
                return None;
            }
        }
        let witness = complete.then(|| self.mutation_window(&resolved)).flatten();
        let window_ref = match &witness {
            Some(w) => w.clone(),
            None => self.reference(&("partial", self.first, self.policy.deadline_commit))?,
        };
        let mut batch = json!({"pins":{
            "origin":"synthetic", "profileRevision":self.policy.profile_revision,
            "bindingRevision":self.policy.binding_revision, "scopeRef":self.scope_ref(),
            "runRef":self.run_ref(), "definitionRevision":self.definition_revision(),
            "windowRef":window_ref
        }, "observations":observations.into_values().map(|(_, v)| v).collect::<Vec<_>>()});
        if witness.is_some() {
            batch.as_object_mut()?.insert(
                "window".into(),
                json!({"firstCommit":self.first,"throughCommit":self.policy.deadline_commit,
                "coverage":[{"requirementId":self.policy.requirement_id, "assertionId":self.policy.assertion_id,
                    "kind":"original","causalLinksComplete":true}],
                "sources":self.policy.sources,"gapFree":true}),
            );
        }
        self.inspect(|_, head| (head == before).then_some(batch))
    }
}
