use std::collections::BTreeSet;

use norn_ir::{FactChange, RuntimeValue};

use crate::cell_host::{
    CellCommit, CellHost, FactExpectation, FactKey, FactWrite, JsonObject, LinkReadExpectation,
    LinkWrite,
};

use super::host_failure;
use super::types::ActionRefusal;

#[doc = " The property changes and delivery a receipt-accepting transition commits."]
pub(super) struct ReceiptEffect {
    pub(super) changes: Vec<FactChange>,
    pub(super) acceptance: crate::result_reconciliation::Acceptance,
}

#[doc = " RECEIPT-EFFECT-1: resolve the input's receipt reference through the host and"]
#[doc = " turn the authenticated result into the declared property changes."]
pub(super) fn resolve_receipt_effect<H: CellHost + ?Sized>(
    host: &H,
    action_id: &str,
    effective_input: &JsonObject,
    declaration: &norn_ir::ReceiptAcceptance,
    target: &FactKey,
) -> Result<ReceiptEffect, ActionRefusal<H::Error>> {
    use crate::receipt_binding::{ReceiptReference, ReceiptRefusal};
    let refuse = |reason| ActionRefusal::ReceiptRefused { reason };
    let reference = effective_input
        .get(&declaration.reference_field)
        .ok_or_else(|| ActionRefusal::InvalidInput {
            field: declaration.reference_field.clone(),
        })?;
    let reference = ReceiptReference::parse(reference).map_err(|error| refuse(error.into()))?;
    let binding = match host.resolve_accepted_receipt(&reference, &declaration.manifest_digest) {
        Ok(Some(binding)) => binding,
        Ok(None) => return Err(refuse(ReceiptRefusal::EffectUnsupported)),
        Err(error) => return Err(error.into_refusal().map_or_else(host_failure, refuse)),
    };
    binding
        .check_commit_for_action(&declaration.manifest_digest, &target.key, action_id)
        .map_err(refuse)?;
    let (digest, result, acceptance) = binding.into_parts();
    if acceptance.requires_cell_lane || acceptance.destination.is_some() {
        return Err(refuse(ReceiptRefusal::EffectUnsupported));
    }
    let mut changes = Vec::with_capacity(declaration.result_bindings.len().saturating_add(1));
    changes.push(FactChange::Set {
        object_type: target.object_type.clone(),
        key: target.key.clone(),
        property: declaration.digest_property.clone(),
        value: RuntimeValue::String(digest.0),
    });
    for (property, member) in &declaration.result_bindings {
        let value = result
            .get(member.as_str())
            .cloned()
            .ok_or_else(|| refuse(ReceiptRefusal::ResultType))?;
        changes.push(FactChange::Set {
            object_type: target.object_type.clone(),
            key: target.key.clone(),
            property: property.clone(),
            value,
        });
    }
    Ok(ReceiptEffect {
        changes,
        acceptance,
    })
}

#[doc = " RECEIPT-EFFECT-1: the receipt's delivery joins the transition's commit, with"]
#[doc = " every reconciliation pin as a compare-and-swap read."]
pub(super) fn consume_receipt<X>(
    catalog: &crate::decision_commit::TypeCatalog<'_>,
    already_consumes: bool,
    acceptance: &crate::result_reconciliation::Acceptance,
    writes: &[FactWrite],
    reads: &mut Vec<FactExpectation>,
) -> Result<crate::cell_host::Consumed, ActionRefusal<X>> {
    if already_consumes {
        return Err(ActionRefusal::ReceiptRefused {
            reason: crate::receipt_binding::ReceiptRefusal::BindingMismatch,
        });
    }
    let model = crate::CommitModel::new(catalog);
    for pin in &acceptance.reads {
        let canonical = model.canonical(&pin.key);
        let expected = writes
            .iter()
            .find(|write| model.canonical(&write.key) == canonical)
            .map(|write| write.expected)
            .or_else(|| {
                reads
                    .iter()
                    .find(|read| model.canonical(&read.key) == canonical)
                    .map(|read| read.expected)
            });
        match expected {
            Some(version) if version != pin.expected => {
                return Err(ActionRefusal::Decision(
                    crate::decision_commit::DecisionRefusal::Stale {
                        key: pin.key.clone(),
                        expected: pin.expected,
                        current: version,
                    },
                ));
            }
            Some(_) => {}
            None => reads.push(pin.clone()),
        }
    }
    Ok(acceptance.consumed.clone())
}

#[doc = " One patched `(target, property)` and the operands its value reads."]
pub type WriteValueReads = (FactKey, String, Vec<(FactExpectation, Vec<String>)>);

#[doc = " [`ActionReferenceReads::property_reads`] split by target property: the"]
#[doc = " program-counter operands every changed property inherits and each patched"]
#[doc = " property's value operands."]
#[derive(Debug)]
pub struct ActionWriteLineage {
    pub(super) counter: Vec<(FactExpectation, Vec<String>)>,
    pub(super) values: Vec<WriteValueReads>,
}

impl ActionWriteLineage {
    #[doc = " Operands every changed property of the commit inherits."]
    #[must_use]
    pub fn counter_reads(&self) -> &[(FactExpectation, Vec<String>)] {
        &self.counter
    }

    #[doc = " Value operands of one target property, beyond the counter reads."]
    #[must_use]
    pub fn value_reads(&self) -> &[WriteValueReads] {
        &self.values
    }
}

#[doc = " Kernel-owned attribution for direct reference validation."]
#[derive(Debug)]
pub struct ActionReferenceReads {
    pub(super) reads: Vec<FactExpectation>,
    pub(super) references: Vec<FactExpectation>,
    pub(super) property_reads: Vec<(FactExpectation, Vec<String>)>,
    pub(super) lineage: Option<ActionWriteLineage>,
    pub(super) writes: Vec<FactWrite>,
    pub(super) links: Vec<LinkWrite>,
    pub(super) link_reads: Vec<LinkReadExpectation>,
    pub(super) predicate_reads: Vec<crate::cell_host::PredicateReadExpectation>,
    pub(super) event_count: usize,
    pub(super) effect_count: usize,
    pub(super) laws_digest: String,
    pub(super) cleared_link_markings: BTreeSet<String>,
    pub(super) action_call_markings: BTreeSet<String>,
}

impl ActionReferenceReads {
    #[doc = " Canonical order-independent digest of the governing law artifacts used"]
    #[doc = " when this proof was constructed."]
    pub(crate) fn governing_laws_digest<'a>(
        laws: impl IntoIterator<Item = &'a norn_ir::ArtifactEnvelope>,
    ) -> Option<String> {
        let mut digests = Vec::new();
        for artifact in laws {
            let bytes = norn_ir::canonical::canonical_json_of(artifact).ok()?;
            digests.push(norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes));
        }
        digests.sort();
        let encoded = norn_ir::canonical::canonical_json_of(&digests).ok()?;
        Some(norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&encoded))
    }

    #[doc = " Exact-version references whose existence, rather than values, was used."]
    #[must_use]
    pub fn reference_reads(&self) -> &[FactExpectation] {
        &self.references
    }

    #[doc = " Exact property operands proved by the kernel's expression analysis."]
    #[must_use]
    pub fn property_reads(&self) -> &[(FactExpectation, Vec<String>)] {
        &self.property_reads
    }

    #[doc = " The per-property split of [`Self::property_reads`], when the kernel"]
    #[doc = " proved one."]
    #[must_use]
    pub const fn write_lineage(&self) -> Option<&ActionWriteLineage> {
        self.lineage.as_ref()
    }

    #[doc = " Known classification markings that the verified caller holds"]
    #[doc = " `norn.reveal` authority for on a non-`CreateOnly` governed action"]
    #[doc = " mutating links."]
    #[must_use]
    pub fn cleared_link_markings(&self) -> &BTreeSet<String> {
        &self.cleared_link_markings
    }

    #[doc = " Extra markings that must stamp every `norn.ActionCall` record written in"]
    #[doc = " this commit (for example `confidentialOutcome` markings `L_out`)."]
    #[must_use]
    pub fn action_call_markings(&self) -> &BTreeSet<String> {
        &self.action_call_markings
    }

    pub(super) fn with_action_call_markings(mut self, markings: BTreeSet<String>) -> Self {
        self.action_call_markings = markings;
        self
    }

    #[doc = " Whether the kernel built this proof against the exact governing-law set"]
    #[doc = " the host enforces inside its commit transaction."]
    #[must_use]
    pub fn matches_governing_laws(&self, laws: &[norn_ir::ArtifactEnvelope]) -> bool {
        self.matches_governing_laws_and_settings(laws, &[])
    }

    #[doc = " Whether the kernel built this proof against the exact governing-law and"]
    #[doc = " retained-setting set."]
    #[must_use]
    pub fn matches_governing_laws_and_settings(
        &self,
        laws: &[norn_ir::ArtifactEnvelope],
        settings: &[norn_ir::ArtifactEnvelope],
    ) -> bool {
        Self::governing_laws_digest(laws.iter().chain(settings.iter()))
            .is_some_and(|digest| digest == self.laws_digest)
    }

    #[doc = " Bind the one-use proof to the kernel-prepared transaction."]
    #[must_use]
    pub fn validates<E, C, I>(&self, commit: &CellCommit<E, C, I>) -> bool {
        self.reads == commit.reads
            && self.writes == commit.writes
            && self.links == commit.links
            && self.link_reads == commit.link_reads
            && self.predicate_reads == commit.predicate_reads
            && self.event_count == commit.events.len()
            && self.effect_count == commit.effects.len()
            && commit.consumes.is_none()
    }

    #[doc = " Add ordinary CAS/lineage guards without changing any authorized output."]
    pub fn with_read_guards<E, C, I>(
        mut self,
        commit: &mut CellCommit<E, C, I>,
        guards: &[FactExpectation],
    ) -> Option<Self> {
        if !self.validates(commit) {
            return None;
        }
        for guard in guards {
            if let Some(previous) = commit.reads.iter().find(|read| read.key == guard.key) {
                if previous.expected != guard.expected {
                    return None;
                }
            } else if commit.writes.iter().any(|write| write.key == guard.key) {
                return None;
            } else {
                commit.reads.push(guard.clone());
            }
            self.references.retain(|read| read.key != guard.key);
            self.property_reads
                .retain(|(read, _)| read.key != guard.key);
            self.lineage = None;
        }
        self.reads.clone_from(&commit.reads);
        Some(self)
    }
}
