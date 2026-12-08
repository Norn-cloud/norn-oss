//! Classification marking collection and reveal-clearance checks for governed
//! link mutations.

use std::collections::BTreeSet;

use norn_ir::{ActionRoot, ObjectTypeName, RuntimeValue};

use crate::cell_host::{CellCommit, CellHost};
use crate::decision_commit::TypeCatalog;

/// Whether any object type in `catalog` declares classification markings (or
/// fails effective-view resolution, which fails closed).
pub(super) fn catalog_declares_markings(catalog: &TypeCatalog<'_>) -> bool {
    catalog.object_type_names().into_iter().any(|ty| {
        catalog.effective_type(&ty).is_none_or(|effective| {
            !effective.markings.is_empty()
                || effective
                    .properties
                    .iter()
                    .any(|prop| !prop.markings.is_empty())
        })
    })
}

fn collect_type_schema_markings(
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeName,
    markings: &mut BTreeSet<String>,
) {
    for ty in catalog.object_type_names() {
        if !crate::governing_laws::reaches(catalog, &ty, object_type) {
            continue;
        }
        let Some(effective) = catalog.effective_type(&ty) else {
            continue;
        };
        markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
        for prop in &effective.properties {
            markings.extend(prop.markings.iter().map(|id| id.as_str().to_owned()));
        }
    }
}

fn created_write_schema_markings<E, C, I>(
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<E, C, I>,
) -> BTreeSet<String> {
    let mut markings = BTreeSet::new();
    for write in &commit.writes {
        if write.expected.0 != 0 {
            continue;
        }
        let Some(effective) = catalog.effective_type(&write.key.object_type) else {
            continue;
        };
        markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
        if let crate::cell_host::FactMutation::Put { values } = &write.mutation {
            for prop in &effective.properties {
                if values
                    .get(prop.id.as_str())
                    .is_some_and(|val| !matches!(val, RuntimeValue::Null))
                {
                    markings.extend(prop.markings.iter().map(|id| id.as_str().to_owned()));
                }
            }
        }
    }
    markings
}

/// Collect the known classification markings that the verified caller holds
/// `norn.reveal` authority for on a governed action creating or modifying
/// links. On `CreateOnly` actions, only markings already declared on the
/// created object's schema (or non-null written properties) are eligible, so
/// unclassified creations under classified predicates still fail closed.
/// Never clears `norn.unknown-lineage` or actions without an `access` policy.
pub(super) fn cleared_link_markings_for_commit<H: CellHost + ?Sized, E, C, I>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    actor: &str,
    authorizer: &dyn super::types::ActionAuthorizer,
    commit: &CellCommit<E, C, I>,
) -> BTreeSet<String> {
    if commit.links.is_empty() || commit.consumes.is_some() || action.access.is_none() {
        return BTreeSet::new();
    }
    let mut candidates = BTreeSet::new();
    for read in &commit.reads {
        collect_type_schema_markings(catalog, &read.key.object_type, &mut candidates);
        if read.expected.0 != 0
            && let Ok(Some(marks)) = host.fact_property_markings(&read.key, read.expected, None)
        {
            candidates.extend(marks);
        }
    }
    for write in &commit.writes {
        collect_type_schema_markings(catalog, &write.key.object_type, &mut candidates);
        if write.expected.0 != 0
            && let Ok(Some(marks)) = host.fact_property_markings(&write.key, write.expected, None)
        {
            candidates.extend(marks);
        }
    }
    for link in &commit.links {
        for endpoint in [&link.key.source, &link.key.target] {
            collect_type_schema_markings(catalog, &endpoint.object_type, &mut candidates);
            if let Ok(Some(bounded)) = host.load_reference(endpoint, 65_536)
                && bounded.state.version.0 != 0
                && let Ok(Some(marks)) =
                    host.fact_property_markings(endpoint, bounded.state.version, Some(&[]))
            {
                candidates.extend(marks);
            }
        }
    }
    for read in &commit.link_reads {
        for target in &read.targets {
            match host.link_markings(&target.key) {
                Ok(crate::cell_host::LinkMarkingsLookup::Known(marks)) => {
                    candidates.extend(marks);
                }
                Ok(crate::cell_host::LinkMarkingsLookup::Unavailable) | Err(_) => {
                    if catalog_declares_markings(catalog) {
                        return BTreeSet::new();
                    }
                }
            }
        }
    }
    for read in &commit.predicate_reads {
        collect_type_schema_markings(catalog, &read.predicate.object_type, &mut candidates);
        for member in &read.members {
            if member.version.0 != 0
                && let Ok(Some(marks)) =
                    host.fact_property_markings(&member.key, member.version, None)
            {
                candidates.extend(marks);
            }
        }
    }
    let is_create_only = matches!(
        action.effect_program,
        Some(norn_ir::ActionEffectProgram::UpsertInputObject {
            write_mode: norn_ir::UpsertWriteMode::CreateOnly,
            ..
        })
    );
    candidates.remove("norn.unknown-lineage");
    let mut target_marks = if is_create_only {
        created_write_schema_markings(catalog, commit)
    } else {
        BTreeSet::new()
    };
    let ordered: Vec<String> = candidates.into_iter().collect();
    let (mut cand_bits, mut created_bits, mut clearance_bits) = (0_u64, 0_u64, 0_u64);
    let mut cleared = BTreeSet::new();
    for (idx, marking) in ordered.iter().enumerate() {
        let in_created = !is_create_only || target_marks.remove(marking);
        let actor_cleared = authorizer.reveals_marking(actor, marking);
        if let Some(bit) = u32::try_from(idx)
            .ok()
            .and_then(|shift| 1_u64.checked_shl(shift))
        {
            cand_bits |= bit;
            if in_created {
                created_bits |= bit;
            }
            if actor_cleared {
                clearance_bits |= bit;
            }
        } else if in_created && actor_cleared {
            cleared.insert(marking.clone());
        }
    }
    let kept_bits =
        super::ifc_core::create_only_cleared_markings(cand_bits, created_bits, clearance_bits);
    for (idx, marking) in ordered.into_iter().enumerate() {
        if let Some(bit) = u32::try_from(idx)
            .ok()
            .and_then(|shift| 1_u64.checked_shl(shift))
            && (kept_bits & bit) != 0_u64
        {
            cleared.insert(marking);
        }
    }
    cleared
}
