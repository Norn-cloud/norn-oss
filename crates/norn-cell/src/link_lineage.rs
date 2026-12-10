//! Link endpoint occurrence/identity lineage and newly-created occurrence
//! propagation helpers for [`crate::write::Writer`].

use std::collections::BTreeSet;

use crate::CellError;
use crate::engine::{SqlEngine, params};
use crate::read::StoreReader;
use crate::store::{FactWriteRow, LinkChange};
use crate::system::LINK_MARKINGS;
use crate::write::Writer;

/// Host-verified link lineage passed from `SqliteCell` into one commit
/// transaction.
#[derive(Clone, Copy, Default)]
pub(crate) struct HostLinkContext<'a> {
    pub(crate) cleared_markings: Option<&'a BTreeSet<String>>,
    pub(crate) link_reads: &'a [norn_kernel::LinkReadExpectation],
}

impl<'a> HostLinkContext<'a> {
    pub(crate) const fn new(
        cleared_markings: Option<&'a BTreeSet<String>>,
        link_reads: &'a [norn_kernel::LinkReadExpectation],
    ) -> Self {
        Self {
            cleared_markings,
            link_reads,
        }
    }
}

/// Per-commit link marking state held by [`Writer`].
#[derive(Default)]
pub(crate) struct WriterLinkContext<'a> {
    pub(crate) cleared_markings: Option<&'a BTreeSet<String>>,
    pub(crate) extra_read_markings: BTreeSet<String>,
}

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
/// plus those properties, where the empty liveness property names occurrence
/// alone; `None` for occurrence plus all properties).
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
            for &prop in props.iter().filter(|prop| !prop.is_empty()) {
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

fn read_link_table_markings<E: SqlEngine>(
    conn: &E,
    world: &str,
    link_table: &str,
    source: &str,
    target: &str,
) -> Result<BTreeSet<String>, CellError> {
    let raw: Option<String> = conn.query_optional(
        &format!(
            "SELECT \"markings\" FROM \"{LINK_MARKINGS}\" WHERE \"world\" = ?1 AND \"link_table\" = ?2 AND \"source\" = ?3 AND \"target\" = ?4"
        ),
        params![world, link_table, source, target],
        |row| row.get(0),
    )?;
    let Some(raw) = raw else {
        return Ok(BTreeSet::new());
    };
    let parsed: Vec<String> = serde_json::from_str(&raw).map_err(CellError::Json)?;
    Ok(parsed.into_iter().collect())
}

/// Record live-link creation evidence and per-link classification markings
/// atomically inside [`Writer::apply_links`].
pub(crate) fn record_link_metadata<E: SqlEngine>(
    writer: &Writer<'_, E>,
    link_table: &str,
    (source, target): (&str, &str),
    creation: Option<(Option<i64>, Option<i64>)>,
    (is_add, replaces_same_edge): (bool, bool),
) -> Result<(), CellError> {
    crate::link_guard::record_link_creation(
        writer.conn,
        writer.world,
        link_table,
        source,
        target,
        creation,
    )?;
    record_link_markings(
        writer,
        link_table,
        (source, target),
        (is_add, replaces_same_edge),
    )
}

/// Persist or clear per-link classification markings on `_norn_link_markings`.
/// Observation-consuming mapping commits keep static mapping links exempt;
/// non-observation commits persist the union of previous edge markings (on
/// in-place replacement) and the commit's `link_read_markings`.
fn record_link_markings<E: SqlEngine>(
    writer: &Writer<'_, E>,
    link_table: &str,
    (source, target): (&str, &str),
    (is_add, replaces_same_edge): (bool, bool),
) -> Result<(), CellError> {
    if !is_add {
        writer.conn.execute(
            &format!(
                "DELETE FROM \"{LINK_MARKINGS}\" WHERE \"world\" = ?1 AND \"link_table\" = ?2 AND \"source\" = ?3 AND \"target\" = ?4"
            ),
            params![writer.world, link_table, source, target],
        )?;
        return Ok(());
    }
    if matches!(
        writer.batch.consumes,
        Some(crate::Consumption::Observation { .. })
    ) {
        return Ok(());
    }
    let mut labels = if replaces_same_edge {
        read_link_table_markings(writer.conn, writer.world, link_table, source, target)?
    } else {
        BTreeSet::new()
    };
    labels.extend(writer.link_read_markings.iter().cloned());
    if labels.is_empty() {
        writer.conn.execute(
            &format!(
                "DELETE FROM \"{LINK_MARKINGS}\" WHERE \"world\" = ?1 AND \"link_table\" = ?2 AND \"source\" = ?3 AND \"target\" = ?4"
            ),
            params![writer.world, link_table, source, target],
        )?;
        return Ok(());
    }
    let ordered: Vec<&str> = labels.iter().map(String::as_str).collect();
    let encoded = serde_json::to_string(&ordered).map_err(CellError::Json)?;
    writer.conn.execute(
        &format!(
            "INSERT INTO \"{LINK_MARKINGS}\" (\"world\", \"link_table\", \"source\", \"target\", \"markings\") VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (\"world\", \"link_table\", \"source\", \"target\") DO UPDATE SET \"markings\" = excluded.\"markings\""
        ),
        params![writer.world, link_table, source, target, encoded],
    )?;
    Ok(())
}

/// Collect every per-link classification marking carried by links traversed in
/// `link_reads` so downstream writes and link mutations inherit them.
pub(crate) fn traversed_link_markings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    link_reads: &[norn_kernel::LinkReadExpectation],
) -> Result<BTreeSet<String>, CellError> {
    let mut labels = BTreeSet::new();
    for read in link_reads {
        for target in &read.targets {
            labels.extend(reader.link_markings(
                world,
                target.key.source.object_type.as_str(),
                &target.key.link,
                &target.key.source.key,
                &target.key.target.key,
            )?);
        }
    }
    Ok(labels)
}

/// Resolve per-link classification markings for a kernel [`norn_kernel::LinkKey`]
/// in `MAIN_WORLD`.
pub(crate) fn link_markings_for_key<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    key: &norn_kernel::LinkKey,
) -> Result<Option<BTreeSet<String>>, CellError> {
    reader
        .link_markings(
            crate::MAIN_WORLD,
            key.source.object_type.as_str(),
            &key.link,
            &key.source.key,
            &key.target.key,
        )
        .map(Some)
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Classification markings persisted on one live link edge, or empty when
    /// the edge carries no link-level markings.
    ///
    /// # Errors
    /// Unknown link declaration or engine/decode failure.
    pub fn link_markings(
        &self,
        world: &str,
        source_type: &str,
        link: &str,
        source: &str,
        target: &str,
    ) -> Result<BTreeSet<String>, CellError> {
        let (_, table) = self.model().link(source_type, link)?;
        read_link_table_markings(self.conn, world, &table.table, source, target)
    }
}
