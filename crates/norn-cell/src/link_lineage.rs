//! Link endpoint occurrence/identity lineage and newly-created occurrence
//! propagation helpers for [`crate::write::Writer`].

use std::collections::BTreeSet;

use crate::CellError;
use crate::engine::SqlEngine;
use crate::store::{FactWriteRow, LinkChange};
use crate::write::Writer;

fn resolve_created_type<'a, E: SqlEngine>(
    writer: &'a Writer<'_, E>,
    object_type: &'a str,
    key: &str,
) -> &'a str {
    writer
        .batch
        .writes
        .iter()
        .map(FactWriteRow::target)
        .chain(writer.batch.facts.iter().map(Writer::<E>::fact_target))
        .find(|(ty, id)| *id == key && writer.model.is_a(ty, object_type))
        .map_or(object_type, |(ty, _)| ty)
}

fn resolve_live_endpoint<E: SqlEngine>(
    writer: &Writer<'_, E>,
    object_type: &str,
    key: &str,
) -> Result<Option<String>, CellError> {
    if writer.model.has_type(object_type) {
        return writer.live(object_type, key);
    }
    for def in writer.model.object_types() {
        let candidate = def.name.as_str();
        if writer.model.is_a(candidate, object_type)
            && let Some(concrete) = writer.live(candidate, key)?
        {
            return Ok(Some(concrete));
        }
    }
    Ok(None)
}

fn endpoint_lineage<E: SqlEngine>(
    writer: &Writer<'_, E>,
    object_type: &str,
    key: &str,
) -> Result<BTreeSet<String>, CellError> {
    let reader = writer.reader();
    if let Some(concrete_type) = resolve_live_endpoint(writer, object_type, key)? {
        let version = reader.version(writer.world, &concrete_type, key)?;
        if version != 0 {
            let read = norn_kernel::FactExpectation {
                key: norn_kernel::FactKey::new(&concrete_type, key),
                expected: norn_kernel::FactVersion(version),
            };
            return writer.property_lineage_markings(&read, &[]);
        }
    }
    let created_type = resolve_created_type(writer, object_type, key);
    if !writer.model.has_type(created_type) {
        return Ok(BTreeSet::new());
    }
    let mut labels = writer.model.object_markings(created_type)?;
    let identity = writer.model.identity_properties(created_type)?;
    if !identity.is_empty() {
        let prop_markings = writer.model.effective_property_markings(created_type)?;
        for property in identity {
            if let Some(markings) = prop_markings.get(&property) {
                labels.extend(markings.iter().cloned());
            }
        }
    }
    Ok(labels)
}

/// Collect object-level, occurrence, and identity key markings for every
/// endpoint referenced by this batch's link mutations without flattening
/// unrelated non-key classified properties.
pub(crate) fn endpoint_markings<E: SqlEngine>(
    writer: &Writer<'_, E>,
) -> Result<BTreeSet<String>, CellError> {
    let mut labels = BTreeSet::new();
    for change in &writer.batch.links {
        let (source_type, link, source_key, target_type, target_key) = match change {
            LinkChange::Add {
                object_type,
                link,
                source,
                target,
                target_type,
                ..
            }
            | LinkChange::Remove {
                object_type,
                link,
                source,
                target,
                target_type,
            } => (
                object_type.as_str(),
                link.as_str(),
                source.as_str(),
                target_type.as_deref(),
                target.as_str(),
            ),
        };
        let resolved_target = match target_type {
            Some(ty) => ty,
            None => writer.model.link(source_type, link)?.0.target.as_str(),
        };
        labels.extend(endpoint_lineage(writer, source_type, source_key)?);
        labels.extend(endpoint_lineage(writer, resolved_target, target_key)?);
    }
    Ok(labels)
}

/// Effective dynamic and schema markings on `key` at `version` for
/// `properties` (`Some(&[])` for occurrence only; `Some(props)` for occurrence
/// plus those properties; `None` for occurrence plus all properties).
pub(crate) fn fact_property_markings<E: SqlEngine>(
    reader: &crate::read::StoreReader<'_, E>,
    key: &norn_kernel::FactKey,
    version: norn_kernel::FactVersion,
    properties: Option<&[&str]>,
) -> Result<Option<BTreeSet<String>>, CellError> {
    let Some(mut labels) = reader.fact_occurrence_markings(
        crate::MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        Some(version.0),
    )?
    else {
        return Ok(Some(BTreeSet::from(["norn.unknown-lineage".to_owned()])));
    };
    let Some(snapshot) = reader.effective_markings(
        crate::MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        Some(version.0),
    )?
    else {
        labels.insert("norn.unknown-lineage".to_owned());
        return Ok(Some(labels));
    };
    match properties {
        Some(props) => {
            for &prop in props {
                match snapshot.get(prop) {
                    Some(markings) => labels.extend(markings.iter().cloned()),
                    None => {
                        labels.insert("norn.unknown-lineage".to_owned());
                    }
                }
            }
        }
        None => labels.extend(snapshot.values().flatten().cloned()),
    }
    Ok(Some(labels))
}

/// Propagate inherited markings onto occurrence lineage when a newly created
/// keyless row carries classified influence, so unmarked readers cannot
/// observe row existence.
pub(crate) fn apply_created_occurrence_lineage<E: SqlEngine>(
    writer: &Writer<'_, E>,
    created: bool,
    row: &crate::store::WrittenRow,
    inherited: &BTreeSet<String>,
) -> Result<(), CellError> {
    if created
        && !inherited.is_empty()
        && writer
            .model
            .identity_properties(&row.object_type)?
            .is_empty()
    {
        writer.apply_occurrence_lineage_to_version(
            &row.object_type,
            &row.key,
            row.version,
            inherited,
        )?;
    }
    Ok(())
}
