use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::ObjectTypeName;
use norn_kernel::{
    CellCommit, CommitError, FactExpectation, FactKey, FactVersion, LinkKey, LinkReadTarget,
    LinkState, PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
};
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, TYPE_COLUMN, WORLD_COLUMN,
    quote_identifier,
};

use crate::MAIN_WORLD;
use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::reactive::{DecodeBudget, ReactiveLimits};
use crate::read::{HostReader, LinkRecord, decode_row, query_projected, to_u64};
use crate::store::LinkChange;
use crate::system::{LINK_CREATION, LINK_VERSIONS};

pub(crate) fn link_state<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    key: &LinkKey,
) -> Result<LinkState, CellError> {
    reader.check_live()?;
    let (src_ty, tgt_ty) = (
        key.source.object_type.as_str(),
        key.target.object_type.as_str(),
    );
    let version = reader.link_version(
        MAIN_WORLD,
        src_ty,
        &key.link,
        &key.source.key,
        tgt_ty,
        &key.target.key,
    )?;
    let values = point_link(
        reader,
        MAIN_WORLD,
        src_ty,
        &key.link,
        &key.source.key,
        Some(tgt_ty),
        &key.target.key,
    )?
    .map(|r| r.values.into_iter().filter(|(_, v)| !v.is_null()).keyed());
    Ok(LinkState {
        version: FactVersion(version),
        values,
    })
}

pub(crate) fn record_link_creation<E: SqlEngine>(
    conn: &E,
    world: &str,
    table: &str,
    source: &str,
    target: &str,
    creation: Option<(Option<i64>, Option<i64>)>,
) -> Result<(), CellError> {
    conn.execute(&format!("DELETE FROM \"{LINK_CREATION}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"), params![world, table, source, target])?;
    if let Some((commit, version)) = creation {
        conn.execute(
            &format!("INSERT INTO \"{LINK_CREATION}\" (\"world\",\"link_table\",\"source\",\"target\",\"created_commit\",\"creation_version\") VALUES (?1,?2,?3,?4,?5,?6)"),
            params![world, table, source, target, commit, version],
        )?;
    }
    Ok(())
}

pub(crate) fn point_link<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    object_type: &str,
    link: &str,
    source: &str,
    target_type: Option<&str>,
    target: &str,
) -> Result<Option<LinkRecord>, CellError> {
    reader.check_live()?;
    let (_, table) = reader.model().link(object_type, link)?;
    if let Some(exp) = target_type
        && let Some((_, written)) = reader.link_version_row(world, &table.table, source, target)?
        && reader.canonical_type(&written) != reader.canonical_type(exp)
    {
        return Ok(None);
    }
    let mut cols = vec![(SOURCE_COLUMN, false), (TARGET_COLUMN, false)];
    cols.extend(table.columns.iter().filter_map(|c| {
        c.column
            .as_deref()
            .map(|n| (n, c.encoding == ValueEncoding::Integer))
    }));
    if table.has_overflow {
        cols.push((OVERFLOW_COLUMN, false));
    }
    let suffix = format!(
        "FROM {} WHERE {}=?1 AND {}=?2 AND {}=?3",
        quote_identifier(&table.table),
        quote_identifier(WORLD_COLUMN),
        quote_identifier(SOURCE_COLUMN),
        quote_identifier(TARGET_COLUMN),
    );
    let Some(values) = query_projected(
        reader.conn,
        &table.table,
        &cols,
        &suffix,
        params![world, source, target],
    )?
    .into_iter()
    .next() else {
        return Ok(None);
    };
    let source_type = reader
        .root_row(world, object_type, source)?
        .map_or_else(|| object_type.to_owned(), |(c, _, _)| c);
    let row = SqlRow(values);
    let stored_target: String = row.get(1)?;
    let decoded = decode_row(
        DecodeContext {
            model: reader.model(),
            owner: ValueOwner::Link {
                source_type: &source_type,
                link,
            },
        },
        &table.table,
        &table.columns,
        table.has_overflow,
        &row,
        2,
    )?;
    Ok(Some(LinkRecord {
        source: source.to_owned(),
        target: stored_target,
        values: decoded,
    }))
}

pub(crate) fn check_commit_link_slots<E, C, I, S: SqlEngine>(
    reader: &HostReader<'_, S>,
    commit: &CellCommit<E, C, I>,
) -> Result<(), CommitError<CellError>> {
    let mut seen: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for w in &commit.links {
        let Ok((_, table)) = reader
            .model()
            .link(w.key.source.object_type.as_str(), &w.key.link)
        else {
            continue;
        };
        let target_root = reader.canonical_type(w.key.target.object_type.as_str());
        if seen
            .insert(
                (
                    table.table.clone(),
                    w.key.source.key.clone(),
                    w.key.target.key.clone(),
                ),
                target_root.clone(),
            )
            .is_some_and(|p| p != target_root)
        {
            return Err(CommitError::DuplicateLink {
                key: Box::new(w.key.clone()),
            });
        }
        if let Some((_, written)) = reader
            .link_version_row(
                MAIN_WORLD,
                &table.table,
                &w.key.source.key,
                &w.key.target.key,
            )
            .map_err(CommitError::Host)?
            && reader.canonical_type(&written) != target_root
        {
            return Err(CommitError::EffectiveValues {
                key: w.key.source.clone(),
                reason: format!(
                    "link `{}` target key `{}` is already bound to `{written}`, not `{}`",
                    w.key.link,
                    w.key.target.key,
                    w.key.target.object_type.as_str()
                ),
            });
        }
    }
    Ok(())
}

pub(crate) fn check_slot_target_match<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    table: &str,
    _: &str,
    source: &str,
    target: &str,
    target_type: &str,
) -> Result<(), CellError> {
    if let Some((_, written)) = reader.link_version_row(world, table, source, target)?
        && reader.canonical_type(&written) != reader.canonical_type(target_type)
    {
        return Err(CellError::ComputeRefused(
            "link mutation target type does not match stored edge slot",
        ));
    }
    Ok(())
}

pub(crate) fn has_link_target<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    source: &FactKey,
    link: &str,
    excluded: &BTreeSet<FactKey>,
) -> Result<Option<bool>, CellError> {
    reader.check_live()?;
    let Some((src_ty, _, _)) =
        reader.root_row(MAIN_WORLD, source.object_type.as_str(), &source.key)?
    else {
        return Ok(Some(false));
    };
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
    let fetch = excluded.len().saturating_add(1).min(
        usize::try_from(limits.max_records)
            .unwrap_or(usize::MAX)
            .saturating_add(1),
    );
    let (decl, table) = reader.model().link(&src_ty, link)?;
    let Some(targets) = reader.link_targets(
        MAIN_WORLD,
        &src_ty,
        link,
        &source.key,
        fetch,
        limits.max_canonical_bytes,
    )?
    else {
        return Ok(None);
    };
    for target in &targets {
        let written = reader.link_version_row(MAIN_WORLD, &table.table, &source.key, target)?;
        let written = written.as_ref().map(|(_, written)| written.as_str());
        let kind = reader.canonical_type(written.unwrap_or(decl.target.as_str()));
        if !excluded.contains(&FactKey::new(kind, target.as_str())) {
            return Ok(Some(true));
        }
    }
    Ok((targets.len() < fetch).then_some(false))
}

fn sources_within<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    held: &str,
    limited: &[&ObjectTypeName],
) -> Result<String, CellError> {
    let model = reader.model();
    let kinds: Vec<_> = model
        .object_types()
        .filter(|def| {
            let mut above = limited.iter();
            above.any(|above| model.is_a(def.name.as_str(), above.as_str()))
        })
        .map(|def| format!("'{}'", def.name.as_str().replace('\'', "''")))
        .collect();
    let records = model.table(reader.root_type(held)?)?;
    Ok(format!(
        " AND EXISTS (SELECT 1 FROM {} AS r WHERE r.{}=l.{} AND r.{}=l.{} AND r.{} IN ({}))",
        quote_identifier(&records.table),
        quote_identifier(WORLD_COLUMN),
        quote_identifier(WORLD_COLUMN),
        quote_identifier(ID_COLUMN),
        quote_identifier(SOURCE_COLUMN),
        quote_identifier(TYPE_COLUMN),
        kinds.join(", "),
    ))
}

pub(crate) fn has_link_source<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    source_types: &[ObjectTypeName],
    target: &FactKey,
    link: &str,
    excluded: &BTreeSet<FactKey>,
) -> Result<Option<bool>, CellError> {
    reader.check_live()?;
    let Some((concrete_target, _, _)) =
        reader.root_row(MAIN_WORLD, target.object_type.as_str(), &target.key)?
    else {
        return Ok(Some(false));
    };
    let (target_root, limits) = (
        reader.canonical_type(target.object_type.as_str()),
        norn_ir::ResourceLimitProfile::norn_limits_v1().slice,
    );
    let fetch = excluded.len().saturating_add(1).min(
        usize::try_from(limits.max_records)
            .unwrap_or(usize::MAX)
            .saturating_add(1),
    );
    let (fetch_sql, mut key_bytes) = (i64::try_from(fetch).unwrap_or(i64::MAX), 0_u64);
    for table in &reader.model().schema().link_tables {
        let (held, model) = (table.source.as_str(), reader.model());
        let mut types = source_types.iter();
        let whole = types.any(|limited| model.is_a(held, limited.as_str()));
        let below = source_types.iter();
        let below: Vec<_> = below
            .filter(|limited| model.is_a(limited.as_str(), held))
            .collect();
        if table.link.as_str() != link || !whole && below.is_empty() {
            continue;
        }
        let (decl, _) = reader.model().link(table.source.as_str(), link)?;
        if !reader.model().is_a(&concrete_target, decl.target.as_str()) {
            continue;
        }
        let only = if whole {
            String::new()
        } else {
            sources_within(reader, held, &below)?
        };
        let rows = reader.conn.query(
            &format!(
                "SELECT l.{} FROM {} AS l INDEXED BY {} WHERE l.{}=?1 AND l.{}=?2{only} LIMIT ?3",
                quote_identifier(SOURCE_COLUMN),
                quote_identifier(&table.table),
                quote_identifier(&format!("{}/target", table.table)),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(TARGET_COLUMN),
            ),
            params![MAIN_WORLD, target.key, fetch_sql],
        )?;
        let (source_root, mut keys) = (
            reader.canonical_type(table.source.as_str()),
            Vec::with_capacity(rows.len()),
        );
        for vals in rows {
            let k: String = SqlRow(vals).get(0)?;
            key_bytes = key_bytes.saturating_add(u64::try_from(k.len()).unwrap_or(u64::MAX));
            if key_bytes > limits.max_canonical_bytes {
                return Ok(None);
            }
            keys.push(k);
        }
        keys.sort_unstable();
        for k in &keys {
            let matches = match reader.link_version_row(MAIN_WORLD, &table.table, k, &target.key)? {
                Some((_, w)) => reader.canonical_type(&w) == target_root,
                None => reader.canonical_type(decl.target.as_str()) == target_root,
            };
            if matches && !excluded.contains(&FactKey::new(source_root.clone(), k.as_str())) {
                return Ok(Some(true));
            }
        }
        if keys.len() >= fetch {
            return Ok(None);
        }
    }
    Ok(Some(false))
}

pub(crate) fn link_sources<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    target: &FactKey,
    (holder, link): (&ObjectTypeName, &str),
    (max_sources, max_key_bytes): (usize, u64),
) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
    reader.check_live()?;
    let named = target.object_type.as_str();
    let Some((concrete, _, _)) = reader.root_row(MAIN_WORLD, named, &target.key)? else {
        return Ok(Some(Vec::new()));
    };
    let root = reader.canonical_type(named);
    let fetch = i64::try_from(max_sources.saturating_add(1)).unwrap_or(i64::MAX);
    let (mut found, mut key_bytes) = (Vec::new(), 0_u64);
    let mut tables = reader.model().schema().link_tables.iter();
    let stored = tables.find(|table| table.link.as_str() == link && table.source == *holder);
    let Some(table) = stored else {
        return Ok(None);
    };
    let (decl, _) = reader.model().link(holder.as_str(), link)?;
    let can_be_linked = crate::review_subjects::model_is_a(
        reader.model().chain(&concrete)?,
        &reader.model().interface_aliases(&concrete),
        decl.target.as_str(),
    );
    if !can_be_linked {
        return Ok(Some(found));
    }
    let source = quote_identifier(SOURCE_COLUMN);
    let (world, end) = (
        quote_identifier(WORLD_COLUMN),
        quote_identifier(TARGET_COLUMN),
    );
    let rows = reader.conn.query(
        &format!(
            "SELECT l.{source}, v.\"version\", v.\"target_type\" FROM {held} AS l INDEXED BY {index} LEFT JOIN \"{LINK_VERSIONS}\" AS v ON v.\"world\"=l.{world} AND v.\"link_table\"=?4 AND v.\"source\"=l.{source} AND v.\"target\"=l.{end} WHERE l.{world}=?1 AND l.{end}=?2 LIMIT ?3",
            held = quote_identifier(&table.table),
            index = quote_identifier(&format!("{}/target", table.table)),
        ),
        params![MAIN_WORLD, target.key, fetch, table.table],
    )?;
    if rows.len() > max_sources {
        return Ok(None);
    }
    for values in rows {
        let row = SqlRow(values);
        let key: String = row.get(0)?;
        let (version, kind): (Option<i64>, Option<String>) = (row.get(1)?, row.get(2)?);
        key_bytes = key_bytes.saturating_add(u64::try_from(key.len()).unwrap_or(u64::MAX));
        let (Some(version), Some(kind)) = (version, kind) else {
            return Ok(None);
        };
        if key_bytes > max_key_bytes {
            return Ok(None);
        }
        if reader.canonical_type(&kind) == root {
            found.push(LinkReadTarget {
                key: LinkKey::new(
                    FactKey::new(holder.as_str(), key),
                    link,
                    FactKey::new(kind, target.key.clone()),
                ),
                version: FactVersion(to_u64(version, "link version")?),
            });
        }
    }
    found.sort_by(|left, right| left.key.source.cmp(&right.key.source));
    Ok(Some(found))
}

pub(crate) fn extend_predicate_marking_reads(
    predicate_reads: &[PredicateReadExpectation],
    marking_reads: &mut Vec<FactExpectation>,
) {
    for member in predicate_reads.iter().flat_map(|r| &r.members) {
        let exp = FactExpectation {
            key: member.key.clone(),
            expected: member.version,
        };
        if !marking_reads.contains(&exp) {
            marking_reads.push(exp);
        }
    }
}

pub(crate) fn predicate_marking_specs(
    predicate_reads: &[PredicateReadExpectation],
) -> Vec<(ObjectTypeName, Vec<String>)> {
    let mut by_type: BTreeMap<ObjectTypeName, BTreeSet<String>> = BTreeMap::new();
    for r in predicate_reads {
        let props = by_type.entry(r.predicate.object_type.clone()).or_default();
        props.extend(r.predicate.filter.keys().cloned());
        if let Some(w) = &r.predicate.window {
            props.insert(w.property.clone());
        }
    }
    by_type
        .into_iter()
        .map(|(t, p)| (t, p.into_iter().collect()))
        .collect()
}

pub(crate) fn predicate_filter_lineage_markings<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    predicate_reads: &[(ObjectTypeName, Vec<String>)],
) -> Result<BTreeSet<String>, CellError> {
    reader.check_live()?;
    let mut labels = BTreeSet::new();
    if predicate_reads.is_empty() {
        return Ok(labels);
    }
    let profile = norn_ir::ResourceLimitProfile::norn_limits_v1();
    let (scan_cap, limits) = (
        usize::try_from(profile.slice.max_records).unwrap_or(usize::MAX),
        ReactiveLimits::from_profile(&profile),
    );
    for (type_name, inspected) in predicate_reads {
        let ty = type_name.as_str();
        if !reader.model().object_types().any(|d| d.name.as_str() == ty) {
            labels.insert("norn.unknown-lineage".to_owned());
            continue;
        }
        let mut declared = BTreeSet::new();
        for def in reader
            .model()
            .object_types()
            .filter(|d| reader.model().is_a(d.name.as_str(), ty))
        {
            labels.extend(reader.model().object_markings(def.name.as_str())?);
            let pm = reader
                .model()
                .effective_property_markings(def.name.as_str())?;
            for prop in inspected {
                if let Some(d) = pm.get(prop) {
                    declared.insert(prop.as_str());
                    labels.extend(d.iter().cloned());
                }
            }
        }
        if inspected.iter().any(|p| !declared.contains(p.as_str())) {
            labels.insert("norn.unknown-lineage".to_owned());
        }
        let mut budget = DecodeBudget::new(&limits);
        let Some(records) =
            reader.list_after_with_budget(world, ty, scan_cap.saturating_add(1), &mut budget)?
        else {
            labels.insert("norn.unknown-lineage".to_owned());
            continue;
        };
        if records.len() > scan_cap {
            labels.insert("norn.unknown-lineage".to_owned());
            continue;
        }
        for rec in &records {
            let Some((snap, occ)) =
                reader.lineage_and_occurrence(world, &rec.object_type, &rec.id, None)?
            else {
                labels.insert("norn.unknown-lineage".to_owned());
                continue;
            };
            labels.extend(occ);
            if inspected.is_empty() {
                continue;
            }
            let on_row = reader
                .model()
                .effective_property_markings(&rec.object_type)?;
            for prop in inspected.iter().filter(|p| on_row.contains_key(*p)) {
                match snap.get(prop) {
                    Some(m) => labels.extend(m.iter().cloned()),
                    None => {
                        labels.insert("norn.unknown-lineage".to_owned());
                    }
                }
            }
        }
    }
    Ok(labels)
}

pub(crate) fn check_link_read_markings(
    links: &[LinkChange],
    read_markings: &BTreeSet<String>,
) -> Result<(), CellError> {
    #[cfg(test)]
    if crate::test_door::earlier_link_markings() {
        return Ok(());
    }
    if !links.is_empty() && !read_markings.is_empty() {
        return Err(CellError::ClassifiedLinkMutation);
    }
    Ok(())
}

pub(crate) fn read_predicate_for_action<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    predicate: &PredicateQuery,
    max_members: usize,
    max_bytes: u64,
    authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    load: impl FnOnce(
        &HostReader<'_, S>,
        &PredicateQuery,
        usize,
        u64,
    ) -> Result<Option<Vec<PredicateObject>>, CellError>,
) -> Result<PredicateActionRead, CellError> {
    reader.check_live()?;
    let Some(mut objects) = load(reader, predicate, usize::MAX, max_bytes)? else {
        return Ok(PredicateActionRead::Concealed);
    };
    if objects.iter().any(|o| !authorize(o)) {
        return Ok(PredicateActionRead::Concealed);
    }
    objects.truncate(max_members.saturating_add(1));
    Ok(PredicateActionRead::Admitted(objects))
}
