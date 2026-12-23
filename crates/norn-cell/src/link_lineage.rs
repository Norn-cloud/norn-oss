use std::collections::BTreeSet;

use crate::CellError;
use crate::engine::{SqlEngine, params};
use crate::marking_evidence::EvidenceKey;
use crate::read::HostReader;
use crate::store::{FactWriteRow, LinkChange};
use crate::system::LINK_MARKINGS;
use crate::write::Writer;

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

#[derive(Default)]
pub(crate) struct WriterLinkContext<'a> {
    pub(crate) cleared_markings: Option<&'a BTreeSet<String>>,
    pub(crate) extra_read_markings: BTreeSet<String>,
}

fn endpoint_lineage<E: SqlEngine>(
    writer: &Writer<'_, E>,
    object_type: &str,
    key: &str,
) -> Result<BTreeSet<String>, CellError> {
    let live = if writer.model.has_type(object_type) {
        writer.live(object_type, key)?
    } else {
        let mut found = None;
        for def in writer.model.object_types() {
            let cand = def.name.as_str();
            if writer.model.is_a(cand, object_type)
                && let Some(c) = writer.live(cand, key)?
            {
                found = Some(c);
                break;
            }
        }
        found
    };
    if let Some(concrete) = live {
        let version = writer.reader().version(writer.world, &concrete, key)?;
        if version != 0 {
            let read = norn_kernel::FactExpectation {
                key: norn_kernel::FactKey::new(&concrete, key),
                expected: norn_kernel::FactVersion(version),
            };
            return writer.property_lineage_markings(&read, &[]);
        }
    }
    let created = writer
        .batch
        .writes
        .iter()
        .map(FactWriteRow::target)
        .chain(writer.batch.facts.iter().map(Writer::<E>::fact_target))
        .find(|(ty, id)| *id == key && writer.model.is_a(ty, object_type))
        .map_or(object_type, |(ty, _)| ty);
    if !writer.model.has_type(created) {
        return Ok(BTreeSet::new());
    }
    let mut labels = writer.model.object_markings(created)?;
    let identity = writer.model.identity_properties(created)?;
    if !identity.is_empty() {
        let prop_markings = writer.model.effective_property_markings(created)?;
        for prop in identity {
            if let Some(m) = prop_markings.get(&prop) {
                labels.extend(m.iter().cloned());
            }
        }
    }
    Ok(labels)
}

pub(crate) fn endpoint_markings<E: SqlEngine>(
    writer: &Writer<'_, E>,
) -> Result<BTreeSet<String>, CellError> {
    let mut labels = BTreeSet::new();
    for change in &writer.batch.links {
        let (src_ty, link, src, tgt_ty, tgt) = match change {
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
        let tgt_ty = match tgt_ty {
            Some(ty) => ty,
            None => writer.model.link(src_ty, link)?.0.target.as_str(),
        };
        labels.extend(endpoint_lineage(writer, src_ty, src)?);
        labels.extend(endpoint_lineage(writer, tgt_ty, tgt)?);
    }
    Ok(labels)
}

pub(crate) fn fact_property_markings<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    key: &norn_kernel::FactKey,
    version: norn_kernel::FactVersion,
    properties: Option<&[&str]>,
) -> Result<Option<BTreeSet<String>>, CellError> {
    let unknown = || "norn.unknown-lineage".to_owned();
    let Some(mut labels) = reader.fact_occurrence_markings(
        crate::MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        Some(version.0),
    )?
    else {
        return Ok(Some(BTreeSet::from([unknown()])));
    };
    let Some(snap) = reader.effective_markings(
        crate::MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        Some(version.0),
    )?
    else {
        labels.insert(unknown());
        return Ok(Some(labels));
    };
    match properties {
        Some(props) => {
            for &prop in props.iter().filter(|p| !p.is_empty()) {
                match snap.get(prop) {
                    Some(m) => labels.extend(m.iter().cloned()),
                    None => {
                        labels.insert(unknown());
                    }
                }
            }
        }
        None => labels.extend(snap.values().flatten().cloned()),
    }
    Ok(Some(labels))
}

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
        &format!("SELECT \"markings\" FROM \"{LINK_MARKINGS}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"),
        params![world, link_table, source, target],
        |r| r.get(0),
    )?;
    raw.map_or_else(
        || Ok(BTreeSet::new()),
        |s| {
            Ok(serde_json::from_str::<Vec<String>>(&s)
                .map_err(CellError::Json)?
                .into_iter()
                .collect())
        },
    )
}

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
    let delete_sql = format!(
        "DELETE FROM \"{LINK_MARKINGS}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"
    );
    if !is_add {
        return writer.conn.execute(
            &delete_sql,
            params![writer.world, link_table, source, target],
        );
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
        return writer.conn.execute(
            &delete_sql,
            params![writer.world, link_table, source, target],
        );
    }
    let encoded = serde_json::to_string(&labels.iter().map(String::as_str).collect::<Vec<_>>())
        .map_err(CellError::Json)?;
    writer.conn.execute(
        &format!("INSERT INTO \"{LINK_MARKINGS}\" (\"world\",\"link_table\",\"source\",\"target\",\"markings\") VALUES (?1,?2,?3,?4,?5) ON CONFLICT (\"world\",\"link_table\",\"source\",\"target\") DO UPDATE SET \"markings\"=excluded.\"markings\""),
        params![writer.world, link_table, source, target, encoded],
    )
}

pub(crate) fn traversed_link_markings<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    link_reads: &[norn_kernel::LinkReadExpectation],
) -> Result<BTreeSet<String>, CellError> {
    let mut labels = BTreeSet::new();
    for t in link_reads.iter().flat_map(|r| &r.targets) {
        labels.extend(reader.link_markings(
            world,
            t.key.source.object_type.as_str(),
            &t.key.link,
            &t.key.source.key,
            &t.key.target.key,
        )?);
    }
    Ok(labels)
}

pub(crate) fn link_markings_for_key<E: SqlEngine>(
    reader: &HostReader<'_, E>,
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

impl<E: SqlEngine> HostReader<'_, E> {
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

    pub fn stores_link_markings(
        &self,
        world: &str,
        source_type: &str,
        link: &str,
    ) -> Result<bool, CellError> {
        let (_, table) = self.model().link(source_type, link)?;
        let found: Option<(String, String)> = self.conn.query_optional(
            &format!(
                "SELECT \"world\",\"link_table\" FROM \"{LINK_MARKINGS}\" WHERE \"world\"=?1 AND \"link_table\"=?2 LIMIT 1"
            ),
            params![world, table.table],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let Some((stored_world, stored_table)) = found else {
            return Ok(false);
        };
        let kept = |world, object_type| EvidenceKey {
            world,
            object_type,
            id: link,
            version: 1,
        };
        if crate::marking_evidence::same_fact(
            kept(world, &table.table),
            kept(&stored_world, &stored_table),
        ) {
            Ok(true)
        } else {
            Err(CellError::HistoricalValueUnproven(
                "stored link markings do not match the link".to_owned(),
            ))
        }
    }
}
