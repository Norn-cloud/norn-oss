//! Shared reference-lineage eligibility, pre-storage rule stripping, and
//! slice-type ancestry helpers for hosted and dev cell policies.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot, ResourceOperand};
use norn_ir::{ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, SliceReadPolicy};

use crate::actions::ActionPolicy;
use crate::reads::DeclaredReads;
use crate::seed::SeedError;

pub(crate) use norn_api::declared_reads::{action_declares_slice_type, type_ancestry};

/// Strip row-dependent `Resource(_)` predicates from each rule for pre-storage
/// action authorization, returning the stripped rules and a map from each
/// rule's `rule_id` to any `PrincipalAttribute` names referenced by its
/// stripped resource conditions.
pub(crate) fn strip_pre_storage_rules(
    rules: &[AccessRule],
) -> (Vec<AccessRule>, BTreeMap<String, BTreeSet<String>>) {
    let mut principal_attrs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let stripped = rules
        .iter()
        .map(|rule| {
            let mut copy = rule.clone();
            let mut attrs = BTreeSet::new();
            copy.all_of = rule
                .all_of
                .iter()
                .filter_map(|condition| match condition {
                    AccessCondition::Resource(res) => {
                        if let ResourceOperand::PrincipalAttribute(attr) = &res.value {
                            attrs.insert(attr.principal_attribute.clone());
                        }
                        None
                    }
                    AccessCondition::Role(_)
                    | AccessCondition::Rel(_)
                    | AccessCondition::Context(_)
                    | AccessCondition::Marking(_)
                    | AccessCondition::Entitlement(_) => Some(condition.clone()),
                })
                .collect();
            if !attrs.is_empty() {
                principal_attrs.insert(copy.rule_id.clone(), attrs);
            }
            copy
        })
        .collect();
    (stripped, principal_attrs)
}

/// Whether `action` qualifies for reference-lineage precision under `policy`
/// (with `allow_ungoverned` true only on the loopback dev host) and `reads`.
pub(crate) fn supports_action_reference_lineage(
    action: &ActionRoot,
    policy: Option<&ActionPolicy>,
    reads: Option<&DeclaredReads>,
    allow_ungoverned: bool,
) -> bool {
    let object_kind = match &action.effect_program {
        Some(
            ActionEffectProgram::UpsertInputObject { object_kind, .. }
            | ActionEffectProgram::FireTransition {
                object_kind,
                accept_receipt: None,
                ..
            },
        ) => object_kind.as_str(),
        Some(
            ActionEffectProgram::FireTransition {
                accept_receipt: Some(_),
                ..
            }
            | ActionEffectProgram::MutateParentWithRows { .. },
        )
        | None => return false,
    };
    let action_ok = (allow_ungoverned && action.access.is_none())
        || policy.is_some_and(|policy| policy.is_role_only(&action.action_id));
    if !action_ok {
        return false;
    }
    if action.slice_read_policy == SliceReadPolicy::ActionGoverned {
        return true;
    }
    let Some(reads) = reads else {
        return false;
    };
    reads.is_row_independent(object_kind)
        && action
            .slice
            .iter()
            .all(|entry| reads.is_row_independent(entry.object_type.as_str()))
        && action
            .aggregates
            .iter()
            .all(|entry| reads.is_row_independent(entry.object_type.as_str()))
        && action
            .create_links
            .iter()
            .all(|entry| reads.is_row_independent(entry.target_type.as_str()))
}

pub(crate) type CollectedActionPolicies<'a> = (
    Vec<(&'a ArtifactEnvelope, ActionRoot)>,
    BTreeMap<&'a str, (&'a str, AccessIr)>,
);

/// Decode action and access-policy artifacts for [`ActionPolicy::compile`].
pub(crate) fn collect_action_policies(
    artifacts: &[ArtifactEnvelope],
) -> Result<CollectedActionPolicies<'_>, SeedError> {
    let mut actions = Vec::new();
    let mut policies = BTreeMap::new();
    for artifact in artifacts {
        match artifact.kind() {
            ArtifactKind::Action => {
                let decoded = artifact
                    .payload
                    .to_json_value()
                    .decode::<ActionRoot>()
                    .map_err(|error| SeedError(format!("{}: {error}", artifact.artifact_id)))?;
                actions.push((artifact, decoded));
            }
            ArtifactKind::Policy => {
                let decoded = artifact
                    .payload
                    .to_json_value()
                    .decode::<PolicyRoot>()
                    .map_err(|error| SeedError(format!("{}: {error}", artifact.artifact_id)))?;
                if let PolicyRoot::Access(access) = decoded {
                    policies.insert(
                        artifact.artifact_id.as_str(),
                        (artifact.version.as_str(), access),
                    );
                }
            }
            ArtifactKind::Entity
            | ArtifactKind::Relation
            | ArtifactKind::Rule
            | ArtifactKind::Connector
            | ArtifactKind::Widget
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Derived
            | ArtifactKind::SourceSchema
            | ArtifactKind::Mapping
            | ArtifactKind::Law
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model => {}
        }
    }
    Ok((actions, policies))
}

fn pinned_dependency_version<'a>(
    envelope: &'a ArtifactEnvelope,
    artifact_id: &str,
) -> Option<&'a str> {
    envelope
        .dependencies
        .iter()
        .find(|dependency| dependency.artifact_id == artifact_id && dependency.required)
        .and_then(|dependency| dependency.version.as_deref())
}

/// Map each policy artifact id to the set of action ids that reference it at a matching version.
pub(crate) fn index_governed_actions<'a>(
    actions: &'a [(&'a ArtifactEnvelope, ActionRoot)],
    policies: &BTreeMap<&'a str, (&'a str, AccessIr)>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut governs: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
    for (envelope, action) in actions {
        let Some(reference) = &action.access else {
            continue;
        };
        let Some((version, _)) = policies.get(reference.artifact_id.as_str()) else {
            continue;
        };
        let pinned = reference
            .version
            .as_deref()
            .or_else(|| pinned_dependency_version(envelope, &reference.artifact_id));
        if pinned.is_some_and(|pinned| pinned != *version) {
            continue;
        }
        governs
            .entry(reference.artifact_id.as_str())
            .or_default()
            .insert(action.action_id.as_str());
    }
    governs
}
