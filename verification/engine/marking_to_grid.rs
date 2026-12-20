#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-checker/src/ifc/flow_core.rs"]
pub(crate) mod flow_core;
#[path = "../../crates/norn-cell/src/marking_evidence.rs"]
pub(crate) mod marking_evidence;
#[path = "../../crates/norn-api/src/privacy/read_binding.rs"]
pub(crate) mod read_binding;
#[path = "../../crates/norn-cell/src/review_subjects.rs"]
pub(crate) mod review_subjects;
#[path = "../../crates/norn-api/src/privacy/row_visibility.rs"]
pub(crate) mod row_visibility;

use self::marking_evidence::{
    EvidenceKey, Slot, Snapshot, complete_read, complete_read_iff_exact_revision_and_count,
    exact_fact, occupied, read_head, same_live_record, same_revision,
};
use self::read_binding::{
    MappedReadFields, ReadCapability, ScopeFields, mapped_read_matches, policy_read_matches,
    scope_equal, scoped_read_matches,
};
use self::row_visibility::{
    Disclosure, Grant, compose, composition_is_complete, disclose, grant, release_cases,
};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ClassificationLabel {
    pub(crate) level: u8,
    pub(crate) local_only: bool,
    pub(crate) compartments: Vec<String>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RequiredLabel {
    pub(crate) id: String,
    pub(crate) catalog_id: String,
    pub(crate) label: ClassificationLabel,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ReadGrantBinding<'a> {
    pub(crate) request_scope: Option<ScopeFields<'a>>,
    pub(crate) resource_scope: ScopeFields<'a>,
    pub(crate) subject_id: &'a str,
    pub(crate) resource_type: &'a str,
    pub(crate) resource_id: &'a str,
    pub(crate) policy_capability: &'a str,
    pub(crate) policy_action: &'a str,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowBinding<'a> {
    pub(crate) requested: EvidenceKey<'a>,
    pub(crate) fact: EvidenceKey<'a>,
    pub(crate) marked: EvidenceKey<'a>,
    pub(crate) live: EvidenceKey<'a>,
    pub(crate) scope: &'a str,
    pub(crate) stored_scope: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) active_subject: &'a str,
    pub(crate) host_scope: &'a str,
    pub(crate) authz_scope: ScopeFields<'a>,
    pub(crate) population_binding: ReadGrantBinding<'a>,
    pub(crate) values_binding: ReadGrantBinding<'a>,
    pub(crate) chain: Vec<String>,
    pub(crate) aliases: Vec<&'a str>,
    pub(crate) review_subjects: Vec<String>,
    pub(crate) clearance: ClassificationLabel,
    pub(crate) reveals: Vec<String>,
    pub(crate) occurrence_labels: Vec<Option<RequiredLabel>>,
    pub(crate) identity_labels: Vec<Option<RequiredLabel>>,
    pub(crate) action_field_labels: Vec<Option<RequiredLabel>>,
}

verus! {
    pub(crate) type PublicIdentity<'a> = (&'a str, &'a str, &'a str);

    pub(crate) closed spec fn held_by_review(binding: RowBinding) -> bool {
        review_subjects::any_subject_applies(
            binding.requested.object_type@, binding.chain@, binding.aliases@, binding.review_subjects@,
        )
    }

    pub(crate) closed spec fn label_flows_spec(
        required: Option<RequiredLabel>,
        clearance: ClassificationLabel,
        reveals: Seq<String>,
    ) -> bool {
        match required {
            None => false,
            Some(entry) => entry.id@ != "norn.unknown-lineage"@
                && entry.catalog_id@ == entry.id@
                && review_subjects::chain_has(reveals, entry.id@)
                && entry.label.level <= clearance.level
                && (!entry.label.local_only || clearance.local_only)
                && flow_core::all_covered(entry.label.compartments@, clearance.compartments@),
        }
    }

    pub(crate) closed spec fn all_labels_flow_spec(
        required: Seq<Option<RequiredLabel>>,
        clearance: ClassificationLabel,
        reveals: Seq<String>,
    ) -> bool {
        forall |i: int| 0 <= i < required.len()
            ==> #[trigger] label_flows_spec(required[i], clearance, reveals)
    }

    pub(crate) closed spec fn occurrence_permitted_spec(binding: RowBinding) -> bool {
        binding.stored_scope@ == binding.host_scope@
            && all_labels_flow_spec(binding.occurrence_labels@, binding.clearance, binding.reveals@)
            && all_labels_flow_spec(binding.identity_labels@, binding.clearance, binding.reveals@)
            && (binding.live.object_type@ != "norn.ActionCall"@
                || all_labels_flow_spec(binding.action_field_labels@, binding.clearance, binding.reveals@))
    }

    pub(crate) closed spec fn request_bound_spec(
        binding: RowBinding, evidence: ReadGrantBinding, capability: ReadCapability,
    ) -> bool {
        binding.actor@ == evidence.subject_id@
            && binding.actor@ == binding.active_subject@
            && binding.requested.object_type@ == evidence.resource_type@
            && binding.requested.id@ == evidence.resource_id@
            && binding.scope@ == binding.host_scope@
            && evidence.request_scope.is_some()
            && scope_equal(evidence.request_scope.unwrap(), binding.authz_scope)
            && scope_equal(evidence.resource_scope, binding.authz_scope)
            && evidence.policy_capability@ == read_binding::capability_name(capability)
            && evidence.policy_action@ == "norn.read"@
    }

    pub(crate) closed spec fn current(binding: RowBinding, count: usize, slots: Seq<Slot>) -> bool {
        exact_fact(binding.requested, binding.fact)
            && exact_fact(binding.requested, binding.marked)
            && exact_fact(binding.requested, binding.live)
            && binding.scope@ == binding.stored_scope@
            && same_revision(binding.requested.version, slots)
            && occupied(slots) == count
    }

    #[verifier::verify]
    fn request_binding_matches(
        binding: &RowBinding, evidence: &ReadGrantBinding, capability: ReadCapability,
    ) -> (matched: bool)
        ensures matched == request_bound_spec(*binding, *evidence, capability),
    {
        let mapping = MappedReadFields {
            actor: binding.actor,
            subject_id: evidence.subject_id,
            requested_type: binding.requested.object_type,
            resource_type: evidence.resource_type,
            resource_id: evidence.resource_id,
            row: Some(read_binding::RowFields {
                object_type: binding.requested.object_type,
                id: binding.requested.id,
                scope: binding.scope,
            }),
            physical_scope: binding.host_scope,
        };
        mapped_read_matches(mapping)
            && scoped_read_matches(
                evidence.request_scope,
                evidence.resource_scope,
                binding.authz_scope,
                capability,
                evidence.policy_action,
            )
            && policy_read_matches(
                binding.active_subject,
                evidence.subject_id,
                capability,
                evidence.policy_capability,
                evidence.policy_action,
            )
    }

    #[verifier::verify]
    fn label_flows(
        required: &Option<RequiredLabel>,
        clearance: &ClassificationLabel,
        reveals: &[String],
    ) -> (permitted: bool)
        ensures permitted == label_flows_spec(*required, *clearance, reveals@),
    {
        match required {
            None => false,
            Some(entry) => entry.id.as_str() != "norn.unknown-lineage"
                && entry.catalog_id.as_str() == entry.id.as_str()
                && review_subjects::contains_exact(reveals, entry.id.as_str())
                && flow_core::flows(
                    entry.label.level,
                    entry.label.local_only,
                    &entry.label.compartments,
                    clearance.level,
                    clearance.local_only,
                    &clearance.compartments,
                ),
        }
    }

    #[verifier::verify]
    fn all_labels_flow(
        required: &[Option<RequiredLabel>],
        clearance: &ClassificationLabel,
        reveals: &[String],
    ) -> (permitted: bool)
        ensures permitted == all_labels_flow_spec(required@, *clearance, reveals@),
    {
        let mut index: usize = 0;
        while index < required.len()
            invariant
                index <= required.len(),
                forall |i: int| 0 <= i < index as int
                    ==> #[trigger] label_flows_spec(required@[i], *clearance, reveals@),
            decreases required.len() - index,
        {
            if !label_flows(&required[index], clearance, reveals) {
                proof {
                    assert(!label_flows_spec(required@[index as int], *clearance, reveals@));
                    assert(!all_labels_flow_spec(required@, *clearance, reveals@));
                }
                return false;
            }
            proof {
                assert(label_flows_spec(required@[index as int], *clearance, reveals@));
            }
            index += 1;
        }
        true
    }

    #[verifier::verify]
    fn occurrence_permitted(binding: &RowBinding) -> (permitted: bool)
        ensures permitted == occurrence_permitted_spec(*binding),
    {
        binding.stored_scope == binding.host_scope
            && all_labels_flow(&binding.occurrence_labels, &binding.clearance, &binding.reveals)
            && all_labels_flow(&binding.identity_labels, &binding.clearance, &binding.reveals)
            && (!(binding.live.object_type == "norn.ActionCall")
                || all_labels_flow(&binding.action_field_labels, &binding.clearance, &binding.reveals))
    }

    #[verifier::verify]
    fn read_all(binding: &RowBinding, count: usize, slots: &[(i64, bool)]) -> (ok: bool)
        ensures ok == (exact_fact(binding.requested, binding.fact)
            && exact_fact(binding.requested, binding.marked)
            && exact_fact(binding.requested, binding.live)
            && binding.scope@ == binding.stored_scope@
            && complete_read(binding.requested.version, count as int, slots@)),
    {
        if !same_live_record(binding.requested, binding.live, binding.scope, binding.stored_scope) {
            return false;
        }
        let snapshot = match Snapshot::bind_snapshot(binding.requested, binding.fact, binding.marked, count) {
            None => return false,
            Some(s) => s,
        };
        consume_slots(snapshot, slots)
    }

    #[verifier::verify]
    fn consume_slots(initial: Snapshot, slots: &[(i64, bool)]) -> (ok: bool)
        ensures ok == complete_read(initial.revision(), initial.slots_left(), slots@),
    {
        let ghost requested = initial.revision();
        let ghost count = initial.slots_left();
        let mut snapshot = initial;
        let mut i: usize = 0;
        assert(slots@.subrange(0, slots@.len() as int) =~= slots@);
        while i < slots.len()
            invariant
                i <= slots.len(),
                requested == initial.revision(),
                count == initial.slots_left(),
                snapshot.revision() == requested,
                complete_read(requested, count, slots@) ==
                    complete_read(requested, snapshot.slots_left(),
                        slots@.subrange(i as int, slots@.len() as int)),
            decreases slots.len() - i,
        {
            let item = slots[i];
            proof {
                let rest = slots@.subrange(i as int, slots@.len() as int);
                read_head(requested, snapshot.slots_left(), rest);
                assert(rest[0] == item);
                assert(rest.drop_first() =~= slots@.subrange(i as int + 1, slots@.len() as int));
            }
            snapshot = match snapshot.accept_slot(item.0, item.1) {
                Some(next) => next,
                None => return false,
            };
            i += 1;
        }
        proof {
            read_head(requested, snapshot.slots_left(),
                slots@.subrange(i as int, slots@.len() as int));
        }
        snapshot.is_complete()
    }

    #[verifier::verify]
    pub(crate) fn exact_grid_observations<'a, V, M>(
        binding: &RowBinding<'a>, count: usize, slots: &[(i64, bool)],
        row_population: bool, row_values: bool, source_population: bool, source_values: bool,
        value: V, markings: M,
    ) -> (result: Option<Disclosure<PublicIdentity<'a>, V, M>>)
        ensures result ==
            if !current(*binding, count, slots@) || !occurrence_permitted_spec(*binding)
                || !(row_population && request_bound_spec(*binding, binding.population_binding, ReadCapability::Population))
                || !source_population
                || (!(row_values && request_bound_spec(*binding, binding.values_binding, ReadCapability::Values)
                    && source_values) && held_by_review(*binding)) {
                None
            } else if held_by_review(*binding) {
                Some(Disclosure::Quarantined)
            } else if !(row_values && request_bound_spec(*binding, binding.values_binding, ReadCapability::Values)
                        && source_values) {
                Some(Disclosure::Withheld((binding.requested.object_type, binding.requested.id, binding.scope)))
            } else {
                Some(Disclosure::Projected((binding.requested.object_type, binding.requested.id, binding.scope), value, markings))
            },
    {
        let row_population =
            row_population && request_binding_matches(binding, &binding.population_binding, ReadCapability::Population);
        let row_values = row_values
            && request_binding_matches(binding, &binding.values_binding, ReadCapability::Values);
        proof {
            composition_is_complete(row_population, row_values, source_population, source_values);
        }
        let row = grant(row_population, row_values);
        let source = grant(source_population, source_values);
        let values = match compose(row, source) {
            Grant::Hidden => return None,
            Grant::Population => false,
            Grant::Values => true,
        };
        let identity = (binding.requested.object_type, binding.requested.id, binding.scope);
        let occurrence = occurrence_permitted(binding);
        let held = review_subjects::quarantined_for_subjects(
            binding.requested.object_type, &binding.chain, &binding.aliases, &binding.review_subjects,
        );
        let evidence = read_all(binding, count, slots);
        proof {
            complete_read_iff_exact_revision_and_count(binding.requested.version, count as int, slots@);
            release_cases(occurrence, values, evidence, held, identity, value, markings);
        }
        disclose(grant(occurrence, values), held, identity, value,
            if evidence { Some(markings) } else { None })
    }
}
